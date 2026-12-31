use std::path::{Path, PathBuf};

use crate::capabilities;
use crate::claude::find_claude;
use crate::codex::{find_codex, needs_cmd_wrap};
use crate::engine::Engine;
use crate::error::Result;
use crate::profile::Profile;
use crate::profile_store::ProfileStore;
use crate::runtime::{create_runtime, Runtime};
use crate::settings::Settings;
use crate::terminal;

/// Resolve the API key for a profile. Precedence (spec §9):
/// 1. the environment variable named by `api_key_env` (when set, non-empty)
/// 2. the `api_key` stored in the profile
pub fn resolve_api_key(p: &Profile) -> Result<String> {
    if let Some(env_name) = p.provider.api_key_env.as_deref().filter(|n| !n.is_empty()) {
        if let Ok(value) = std::env::var(env_name) {
            if !value.is_empty() {
                return Ok(value);
            }
        }
    }
    if let Some(key) = p.provider.api_key.as_deref().filter(|k| !k.is_empty()) {
        return Ok(key.to_string());
    }
    // No key configured (e.g. a local vLLM server): launch with an empty
    // key env var rather than failing.
    Ok(String::new())
}

/// Locate the CLI binary for an engine.
///
/// This is the **managed** binary (an immutable per-version snapshot, see
/// `cli_manager`): a CLI self-update can no longer change the executable
/// under a running profile. `find_installed_binary` is the live PATH lookup
/// the snapshot is adopted from.
pub fn find_engine_binary(engine: Engine) -> Result<PathBuf> {
    crate::cli_manager::binary_for(engine, None)
}

/// The CLI the user actually has installed right now (PATH + known dirs +
/// login shell). Used only to adopt a new managed snapshot.
pub fn find_installed_binary(engine: Engine) -> Result<PathBuf> {
    match engine {
        Engine::Codex => find_codex(),
        Engine::Claude => find_claude(),
    }
}

/// The CLI version recorded in a session transcript, when the launch is a
/// resume: Claude `--resume <id>` / `-r <id>`, Codex `resume <id>`.
fn pinned_version_for_args(store: &ProfileStore, engine: Engine, args: &[String]) -> Option<String> {
    let id = match engine {
        Engine::Claude => args
            .iter()
            .position(|arg| arg == "--resume" || arg == "-r")
            .and_then(|index| args.get(index + 1)),
        Engine::Codex => args
            .iter()
            .position(|arg| arg == "resume")
            .and_then(|index| args.get(index + 1)),
    }?;
    crate::sessions::find_session(store, id)
        .ok()
        .and_then(|session| session.cli_version)
}

/// Ambient env vars a launched CLI must never inherit.
///
/// `CLAUDE_CODE_*` / `CLAUDECODE` / `CLAUDE_PID` / `CLAUDE_EFFORT` are
/// Claude Code's nested-session markers: when present, the launched Claude
/// Code treats itself as a subprocess of another Claude Code session — it
/// turns transcript saving off and drops itself from --resume, --continue
/// and history. (That is exactly what happens when the GUI is itself
/// started from inside a Claude Code session.) Ambient `ANTHROPIC_*` /
/// `OPENAI_*` provider vars are dropped as well: the profile is the single
/// source of routing truth, and its own values are re-applied explicitly.
pub fn is_ambient_env_var(key: &str) -> bool {
    let k = key.to_ascii_uppercase();
    k.starts_with("CLAUDE_CODE_")
        || k.starts_with("CLAUDE_SESSION")
        || k == "CLAUDECODE"
        || k == "CLAUDE_PID"
        || k == "CLAUDE_EFFORT"
        || k.starts_with("ANTHROPIC_")
        || k == "OPENAI_API_KEY"
        || k == "OPENAI_BASE_URL"
}

/// The caller's environment minus the ambient session/provider vars above.
/// The profile's own vars are layered on top by the caller.
pub fn sanitized_child_env() -> Vec<(String, String)> {
    std::env::vars()
        .into_iter()
        .filter(|(k, _)| !is_ambient_env_var(k))
        .collect()
}

/// Every proxy environment variable managed per provider / per session.
/// Set in full when proxy mode is active, and explicitly cleared in Direct
/// mode so stale shell/terminal proxy variables never leak into child tools.
pub const PROXY_ENV_KEYS: &[&str] = &[
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "NO_PROXY",
    "no_proxy",
    "NODE_USE_ENV_PROXY",
    "GLOBAL_AGENT_HTTP_PROXY",
    "GLOBAL_AGENT_HTTPS_PROXY",
    "npm_config_proxy",
    "npm_config_https_proxy",
];

/// The global proxy setting (settings.toml) as env pairs for a launched
/// CLI and all of its child subprocesses (MCP servers, shell tools, Node
/// fetch, Python, curl, git, npm). Empty when no proxy is configured
/// (direct connection).
///
/// All-case spellings plus Node (`NODE_USE_ENV_PROXY=1`, `GLOBAL_AGENT_*`)
/// and npm vars are set so every HTTP stack inside the session routes
/// through the proxy, while `NO_PROXY` keeps loopback direct so local
/// vLLM / SGLang endpoints stay reachable.
pub fn proxy_env_pairs(settings: &Settings) -> Vec<(String, String)> {
    let Some(url) = settings.proxy_url() else {
        return Vec::new();
    };
    const LOOPBACK: &str = "localhost,127.0.0.1,::1";
    vec![
        ("HTTP_PROXY".into(), url.clone()),
        ("HTTPS_PROXY".into(), url.clone()),
        ("ALL_PROXY".into(), url.clone()),
        ("http_proxy".into(), url.clone()),
        ("https_proxy".into(), url.clone()),
        ("all_proxy".into(), url.clone()),
        ("NO_PROXY".into(), LOOPBACK.into()),
        ("no_proxy".into(), LOOPBACK.into()),
        ("NODE_USE_ENV_PROXY".into(), "1".into()),
        ("GLOBAL_AGENT_HTTP_PROXY".into(), url.clone()),
        ("GLOBAL_AGENT_HTTPS_PROXY".into(), url.clone()),
        ("npm_config_proxy".into(), url.clone()),
        ("npm_config_https_proxy".into(), url),
    ]
}

/// Resolve the effective `Settings` for launching/resuming `profile` with an
/// optional caller-supplied proxy override (`use_proxy`):
/// - When `profile.requires_proxy()` is true (either `profile.provider.use_proxy`
///   is enabled or `profile.is_official()`), the profile is locked to proxy mode:
///   every login, launch, and resume requires the global proxy configured in
///   `settings.toml`, and passing `Some(false)` (direct) is rejected.
/// - Otherwise:
///   - `Some(true)` requires and uses the configured global proxy;
///   - `Some(false)` forces direct connection (clears proxy for this launch);
///   - `None` keeps `settings` as-is.
pub fn effective_settings_for_profile(
    settings: Settings,
    profile: &Profile,
    use_proxy: Option<bool>,
) -> Result<Settings> {
    if profile.requires_proxy() {
        if use_proxy == Some(false) {
            let msg = if profile.is_official() {
                "official direct providers require the configured global proxy and cannot launch direct"
            } else {
                "this provider has 'use configured proxy by default' enabled — turn off the provider's proxy switch to launch direct"
            };
            return Err(crate::error::Error::Other(msg.into()));
        }
        if settings.proxy_url().is_none() {
            let msg = if profile.is_official() {
                "official direct providers require a global proxy — configure proxy host and port in Settings first"
            } else {
                "proxy not configured — set the proxy host and port in settings first"
            };
            return Err(crate::error::Error::Other(msg.into()));
        }
        return Ok(settings);
    }
    match use_proxy {
        None => Ok(settings),
        Some(true) => {
            if settings.proxy_url().is_none() {
                return Err(crate::error::Error::Other(
                    "proxy not configured — set the proxy host and port in settings first".into(),
                ));
            }
            Ok(settings)
        }
        Some(false) => Ok(Settings {
            proxy_host: String::new(),
            proxy_port: 0,
            ..settings
        }),
    }
}

/// Restart a Codex profile's managed app-server daemon when the effective
/// proxy URL changes compared to the previous launch (e.g. toggling the
/// provider's default-proxy switch). The daemon caches `HTTP_PROXY` at
/// startup; without a restart, new TUI windows would inherit the stale
/// proxy (or direct/system-proxy) route.
fn sync_codex_daemon_proxy(home: &Path, settings: &Settings) {
    const MARKER: &str = ".agent-switch-proxy";
    let marker_path = home.join(MARKER);
    let want = settings.proxy_url().unwrap_or_default();
    let prev = std::fs::read_to_string(&marker_path).ok();
    let changed = match prev {
        Some(ref s) => s.trim() != want,
        None => true,
    };
    if changed {
        crate::runtime::restart_codex_app_server_daemon(home);
        let _ = std::fs::write(&marker_path, &want);
    }
}

/// The CLI bypass-mode flag plus any caller-provided extra args, in launch
/// order (the flag comes first so it is always applied).
///
/// The flag is added only when the caller did not already supply it: both
/// CLIs abort at argument parsing with `the argument … cannot be used
/// multiple times`, and the flag can reach the command line twice — the
/// launcher appends it (dangerous mode) AND the user's own shell
/// alias/function already carries it.
fn launch_args(settings: &Settings, engine: Engine, extra_args: &[String]) -> Vec<String> {
    // attach is a terminal client for an existing backend. Its subcommand
    // parser does not take new-session permission/model flags.
    if engine == Engine::Claude && extra_args.first().is_some_and(|a| a == "attach") {
        return extra_args.to_vec();
    }
    let mut args = Vec::new();
    if let Some(flag) = settings.dangerous_flag(engine) {
        if !extra_args.iter().any(|a| a == flag) {
            args.push(flag.to_string());
        }
    }
    args.extend(extra_args.iter().cloned());
    args
}

/// Extra CA roots the launched CLI must trust, from the profile's
/// `ca_cert` (self-hosted endpoints behind a private CA). Deleted from the
/// child env when unset so a caller's own value cannot leak into a launch
/// that did not ask for it.
///
/// `NODE_EXTRA_CA_CERTS` is the one Claude Code actually reads: it is a
/// Node process, and the agent is loaded at startup — the launcher's
/// `env_clear` would drop an ambient value, so it must be set here.
/// `SSL_CERT_FILE` covers TLS stacks using the OpenSSL convention.
pub fn ca_env_pairs(profile: &Profile) -> Vec<(&'static str, String)> {
    let Some(path) = profile
        .provider
        .ca_cert
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
    else {
        return Vec::new();
    };
    vec![
        ("NODE_EXTRA_CA_CERTS", path.to_string()),
        ("SSL_CERT_FILE", path.to_string()),
    ]
}

/// The environment variable that carries the profile's key at launch.
/// Official profiles always use the vendor's own convention
/// (`OPENAI_API_KEY` / `ANTHROPIC_API_KEY`) regardless of `auth_mode`;
/// everything else follows the engine + auth_mode rules.
pub fn key_env_for(profile: &Profile) -> String {
    if profile.is_official() {
        return match profile.engine() {
            Engine::Codex => "OPENAI_API_KEY".to_string(),
            Engine::Claude => "ANTHROPIC_API_KEY".to_string(),
        };
    }
    profile
        .engine()
        .key_env(profile.provider.auth_mode.as_deref())
        .to_string()
}

/// Run the profile's CLI in the caller's terminal with an isolated config
/// home and a per-process API key. Waits for the CLI and returns its exit
/// code.
pub fn run_profile(
    store: &ProfileStore,
    profile: &Profile,
    settings: &Settings,
    workspace: &Path,
    extra_args: &[String],
) -> Result<i32> {
    let runtime = create_runtime(store, profile, workspace)?;
    let key = resolve_api_key(profile)?;
    launch_in_runtime(&runtime, profile, settings, key, workspace, extra_args)
}

/// Spawn the profile's CLI against an already-created isolated runtime,
/// with the API key injected as a per-process environment variable. Waits
/// for the CLI and returns its exit code.
pub fn launch_in_runtime(
    runtime: &Runtime,
    profile: &Profile,
    settings: &Settings,
    api_key: String,
    workspace: &Path,
    extra_args: &[String],
) -> Result<i32> {
    let engine = runtime.engine;
    crate::cli_health::ensure_ready(engine)?;
    if matches!(engine, Engine::Codex) {
        sync_codex_daemon_proxy(&runtime.home, settings);
    }
    if matches!(engine, Engine::Claude) {
        // Mark the workspace trusted in the isolated home (idempotent
        // merge; see seed_claude_home). Best effort — never blocks launch.
        let _ = crate::runtime::seed_claude_home(&runtime.home, Some(workspace));
    }
    let bin = crate::cli_manager::binary_for(
        engine,
        pinned_version_for_args(&ProfileStore::new(), engine, extra_args).as_deref(),
    )?;
    let (program, initial) = if needs_cmd_wrap(&bin) {
        (
            "cmd.exe".to_string(),
            vec!["/C".to_string(), bin.to_string_lossy().into_owned()],
        )
    } else {
        (bin.to_string_lossy().into_owned(), Vec::new())
    };
    let mut cmd = std::process::Command::new(&program);
    for arg in initial {
        cmd.arg(arg);
    }
    // The caller (CLI or GUI) may itself be running inside a Claude Code
    // session or a shell exporting provider vars. The launched CLI gets a
    // clean environment plus ONLY the profile's own vars — that is what
    // keeps transcript saving on and routing independent of the parent.
    cmd.env_clear();
    cmd.envs(sanitized_child_env());
    cmd.current_dir(workspace)
        .env(runtime.engine.home_env(), &runtime.home);
    // Official profiles WITHOUT a key run on the logged-in subscription
    // account (credentials in the isolated home). An empty key env var
    // must NOT be set in that case — it would put the CLI into API-key
    // mode with no key and shadow the login state.
    let inject_key = !(profile.is_official() && api_key.is_empty());
    match engine {
        Engine::Codex => {
            if inject_key {
                cmd.env("OPENAI_API_KEY", api_key);
            }
            cmd.env("RUST_BACKTRACE", "1");
        }
        // Anthropic protocol: base URL + model travel as env vars (the
        // isolated .claude dir holds no config at all). The small/fast
        // model is pinned to the same model so relays without a haiku do
        // not break background requests. Official profiles get NO
        // ANTHROPIC_BASE_URL: the CLI's built-in official endpoint is
        // exactly the point of the type.
        Engine::Claude => {
            if !profile.is_official() {
                cmd.env("ANTHROPIC_BASE_URL", &profile.provider.base_url);
            }
            cmd.env("ANTHROPIC_MODEL", &profile.model.default)
                .env("ANTHROPIC_SMALL_FAST_MODEL", &profile.model.default)
                // Belt-and-braces: force transcript persistence even if a
                // nested-session marker slips through (requires Claude
                // Code >= 2.1.172).
                .env("CLAUDE_CODE_FORCE_SESSION_PERSISTENCE", "1");
            if inject_key {
                cmd.env(key_env_for(profile).as_str(), api_key.as_str());
            }
            // Optional per-profile reasoning effort (see ModelConfig.effort).
            if let Some(effort) = profile
                .model
                .effort
                .as_deref()
                .filter(|e| !e.trim().is_empty())
            {
                cmd.env("CLAUDE_CODE_EFFORT_LEVEL", effort);
            }
            // Optional per-profile output cap: a relay whose ceiling is
            // below what Claude Code requests ends the reply early and
            // Claude Code errors; the cap tells it the ceiling up front
            // (see ModelConfig.max_output_tokens). Empty fields fall back to
            // the model catalog so CLI launches do not revert to the 64K
            // default.
            let (output_cap, context_window, compact_window) =
                effective_claude_limits(profile);
            if let Some(cap) = output_cap {
                cmd.env("CLAUDE_CODE_MAX_OUTPUT_TOKENS", cap.to_string());
            }
            // Context window + auto-compact point. A gateway alias is not
            // recognized by Claude Code, so without these it assumes a
            // default window (and compacts far too early or too late).
            if let Some(window) = context_window {
                cmd.env("CLAUDE_CODE_MAX_CONTEXT_TOKENS", window.to_string());
            }
            if let Some(compact) = compact_window {
                cmd.env("CLAUDE_CODE_AUTO_COMPACT_WINDOW", compact.to_string());
            }
            // Agent Switch owns CLI versions now (see `cli_manager`): the
            // launched Claude must never replace its own snapshot, because
            // a half-finished auto-update is exactly what strands every
            // running profile on a placeholder binary.
            cmd.env("DISABLE_AUTOUPDATER", "1");
        }
    }
    let proxy_pairs = proxy_env_pairs(settings);
    if proxy_pairs.is_empty() {
        for k in PROXY_ENV_KEYS {
            cmd.env_remove(k);
        }
    } else {
        for (k, v) in proxy_pairs {
            cmd.env(k, v);
        }
    }
    for (k, v) in ca_env_pairs(profile) {
        cmd.env(k, v);
    }
    for arg in launch_args(settings, engine, extra_args) {
        cmd.arg(arg);
    }
    crate::logging::info(&format!(
        "launched {} '{}' in workspace {}",
        runtime.engine.binary(),
        profile.id,
        workspace.display()
    ));
    let status = cmd.status()?;
    Ok(status.code().unwrap_or(1))
}

/// Limits used for a Claude launch. Explicit profile values always win; an
/// empty field falls back to the model catalog (e.g. `deepseek-flash[1m]` →
/// 1M context, 128K output, 840K compact). This is what makes the CLI launch
/// work when the editor was never filled — without it Claude Code defaults to
/// a 64000-token output ceiling and the session dies with the 64K error.
fn effective_claude_limits(profile: &Profile) -> (Option<u32>, Option<u32>, Option<u32>) {
    let (mut output, mut context, mut compact) = (
        profile.model.max_output_tokens,
        profile.model.context_window,
        profile.model.auto_compact_window,
    );
    if output.is_none() || context.is_none() || compact.is_none() {
        let rec = capabilities::recommend(Engine::Claude, &profile.model.default, None);
        output = output.or(rec.max_output_tokens);
        context = context.or(rec.context_window);
        compact = compact.or(rec.auto_compact_window);
    }
    (output, context, compact)
}

/// Result of preparing a terminal launch (used by the GUI).
pub struct TerminalLaunch {
    pub runtime_id: String,
    pub script_path: PathBuf,
    pub runtime: Runtime,
    /// Secret (name, value) env pairs injected into the terminal process at
    /// launch time. Kept in-process only, never written to the start script
    /// (spec §9); hand them to `open_in_system_terminal`.
    pub env: Vec<(String, String)>,
}

/// Non-secret runtime env a start script may write to disk: the isolated
/// config home, and for Claude the base URL + model (the key is NOT one of
/// these — it is injected per process at launch, spec §9). A profile's
/// `ca_cert` is a path, not a secret, so it travels with the script too.
fn non_secret_env(runtime: &Runtime, profile: &Profile) -> Vec<(&'static str, String)> {
    let mut v = match runtime.engine {
        Engine::Codex => vec![
            (
                Engine::Codex.home_env(),
                runtime.home.to_string_lossy().into_owned(),
            ),
            // A Codex panic exits 101 with the backtrace on stderr; without
            // this the backtrace is one frame deep and hard to act on. The
            // terminal window stays open (-NoExit), so it is readable.
            ("RUST_BACKTRACE", "1".to_string()),
        ],
        Engine::Claude => {
            let mut v = vec![(
                Engine::Claude.home_env(),
                runtime.home.to_string_lossy().into_owned(),
            )];
            // Official profiles keep the CLI's built-in official endpoint:
            // no ANTHROPIC_BASE_URL override.
            if !profile.is_official() {
                v.push(("ANTHROPIC_BASE_URL", profile.provider.base_url.clone()));
            }
            v.extend([
                ("ANTHROPIC_MODEL", profile.model.default.clone()),
                ("ANTHROPIC_SMALL_FAST_MODEL", profile.model.default.clone()),
                // Forces transcript persistence even if the terminal the
                // user launches from still carries nested-session markers.
                ("CLAUDE_CODE_FORCE_SESSION_PERSISTENCE", "1".to_string()),
                // Agent Switch pins CLI versions (see `cli_manager`); the
                // CLI must not replace its own binary mid-flight.
                ("DISABLE_AUTOUPDATER", "1".to_string()),
            ]);
            if let Some(effort) = profile
                .model
                .effort
                .as_deref()
                .filter(|e| !e.trim().is_empty())
            {
                v.push(("CLAUDE_CODE_EFFORT_LEVEL", effort.to_string()));
            }
            let (output_cap, context_window, compact_window) =
                effective_claude_limits(profile);
            if let Some(cap) = output_cap {
                v.push(("CLAUDE_CODE_MAX_OUTPUT_TOKENS", cap.to_string()));
            }
            if let Some(window) = context_window {
                v.push(("CLAUDE_CODE_MAX_CONTEXT_TOKENS", window.to_string()));
            }
            if let Some(compact) = compact_window {
                v.push(("CLAUDE_CODE_AUTO_COMPACT_WINDOW", compact.to_string()));
            }
            v
        }
    };
    v.extend(ca_env_pairs(profile));
    v
}

/// True when both dirs exist and canonicalize to the same path (the pool
/// root may be a junction, so compare canonical forms, not strings).
fn same_dir(a: &Path, b: &Path) -> bool {
    std::fs::canonicalize(a)
        .ok()
        .zip(std::fs::canonicalize(b).ok())
        .is_some_and(|(x, y)| x == y)
}

/// Create the isolated runtime plus a start script a system terminal can run.
///
/// `script_stem` names the generated script (`<stem>.ps1` / `<stem>.sh` in
/// the runtime dir). Fresh launches use `start`; session resumes use
/// `resume-<session-id>`. Ownership is detected from the agent process and
/// its live registry; script names are only for identifying launch artifacts.
pub fn prepare_terminal_launch(
    store: &ProfileStore,
    profile: &Profile,
    settings: &Settings,
    workspace: &Path,
    extra_args: &[String],
    script_stem: &str,
) -> Result<TerminalLaunch> {
    crate::cli_health::ensure_ready(profile.engine())?;
    prepare_terminal_launch_impl(
        store,
        profile,
        settings,
        workspace,
        extra_args,
        script_stem,
        None,
    )
}

/// Like [`prepare_terminal_launch`], but the launch happens inside `home`
/// — the pool-root dir that actually contains the session transcript —
/// instead of the profile's current home (used for session resume/attach:
/// a transcript still sitting in a 0.4.9 `runtime/` leftover or a
/// pre-0.4.10 dir name must be resumed THERE, or the CLI cannot find the
/// conversation). If the dir no longer exists (the home migrated since)
/// the profile's current home is used.
pub fn prepare_terminal_launch_with_home(
    store: &ProfileStore,
    profile: &Profile,
    settings: &Settings,
    workspace: &Path,
    extra_args: &[String],
    script_stem: &str,
    home: &Path,
) -> Result<TerminalLaunch> {
    crate::cli_health::ensure_ready(profile.engine())?;
    prepare_terminal_launch_impl(
        store,
        profile,
        settings,
        workspace,
        extra_args,
        script_stem,
        Some(home),
    )
}

// Script generation is tested without installed CLIs or real user config;
// the public entrypoint always performs the bounded executable health check.
fn prepare_terminal_launch_impl(
    store: &ProfileStore,
    profile: &Profile,
    settings: &Settings,
    workspace: &Path,
    extra_args: &[String],
    script_stem: &str,
    home_override: Option<&Path>,
) -> Result<TerminalLaunch> {
    let mut runtime = create_runtime(store, profile, workspace)?;
    // The transcript may still live in a different home (a 0.4.9 `runtime/`
    // leftover a running session keeps locked, or a pre-0.4.10 as-is dir):
    // launch THERE so `--resume` / `resume` / `attach` find it. A home that
    // migrated since the session was listed (create_runtime does the move
    // best-effort) falls back to the current home.
    if let Some(home_dir) = home_override {
        if home_dir.is_dir() && !same_dir(home_dir, &runtime.dir) {
            runtime = crate::runtime::prepare_home_for_launch(
                home_dir,
                profile.engine(),
                profile,
                workspace,
            )?;
        }
    }
    if matches!(runtime.engine, Engine::Codex) {
        sync_codex_daemon_proxy(&runtime.home, settings);
    }
    if matches!(runtime.engine, Engine::Claude) {
        // Best effort: pre-seed the isolated home so the first launch
        // skips onboarding (theme picker, per-project trust dialog).
        let _ = crate::runtime::seed_claude_home(&runtime.home, Some(workspace));
    }
    let key = resolve_api_key(profile)?;
    let runtime_id = runtime
        .dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();

    let env = non_secret_env(&runtime, profile);
    let all_args = launch_args(settings, runtime.engine, extra_args);
    let pinned = pinned_version_for_args(store, runtime.engine, &all_args);
    let proxy_pairs = proxy_env_pairs(settings);
    // The API key is injected into the terminal process by
    // open_in_system_terminal at launch; it must never be written to the
    // script file (spec §9). Non-secret proxy env vars ARE written into the
    // start script (and cleared there in direct mode) so single-instance
    // terminals like Windows Terminal (`wt.exe`) never drop them and every
    // child process in the session inherits the exact proxy setting.
    let script_path = write_start_script(
        &runtime.dir,
        script_stem,
        &env,
        &proxy_pairs,
        runtime.engine,
        &all_args,
        workspace,
        pinned.as_deref(),
    )?;

    // Secret/injected env pairs: the API key first, then the global proxy
    // pairs (also mirrored on the terminal process env).
    // Official profiles without a key inject NO key var at all — the
    // logged-in subscription account in the isolated home is the
    // credential, and an empty key var would shadow it (API-key mode with
    // no key).
    let mut launch_env: Vec<(String, String)> = Vec::new();
    if !(profile.is_official() && key.is_empty()) {
        launch_env.push((key_env_for(profile), key));
    }
    launch_env.extend(proxy_pairs);
    crate::logging::info(&format!(
        "prepared terminal launch for profile '{}' (script {})",
        profile.id,
        script_path.display()
    ));
    Ok(TerminalLaunch {
        runtime_id,
        script_path,
        runtime,
        env: launch_env,
    })
}

/// Prepare and open a session terminal in one core operation. The startup
/// guard rolls back every preparation/spawn error; after spawn the script
/// releases its own lock when the CLI exits, including immediate failures.
pub fn resume_in_terminal(
    store: &ProfileStore,
    session: &crate::sessions::Session,
    settings: &Settings,
) -> Result<(TerminalLaunch, terminal::TerminalOutcome)> {
    use crate::sessions::{resume_arguments, SessionOpenGuard};
    let args = resume_arguments(store, &session.session_id, session.engine)?;
    let attaching = args.first().is_some_and(|arg| arg == "attach");
    let guard = if attaching {
        None
    } else {
        Some(SessionOpenGuard::acquire(store, &session.session_id)?)
    };
    let workspace = match session.cwd.as_deref().map(Path::new).filter(|p| p.is_dir()) {
        Some(path) => path.to_path_buf(),
        None => std::env::current_dir()?,
    };
    let stem = format!(
        "{}-{}",
        if attaching { "attach" } else { "resume" },
        session.session_id
    );
    // Launch in the home dir that actually contains the transcript
    // (`session.home`) — for an old session that is a legacy/leftover home,
    // not the profile's current one.
    let launch = prepare_terminal_launch_with_home(
        store,
        &store.get(&session.profile_id)?,
        settings,
        &workspace,
        &args,
        &stem,
        &session.home,
    )?;
    if let Some(guard) = &guard {
        guard.wrap_script(&launch.script_path)?;
    }
    let outcome = open_in_system_terminal(
        &launch.script_path,
        &workspace,
        &launch.env,
        &settings.terminal,
    )?;
    if let Some(guard) = guard {
        guard.retain();
    }
    Ok((launch, outcome))
}

/// Write the platform start script (`<stem>.ps1` / `<stem>.sh`) into
/// `dir`: the (non-secret) env assignments, a change into `workspace`, and
/// the CLI command line.
///
/// The binary is invoked by its FULL resolved path (quoted), not the bare
/// name: a bare `codex`/`claude` goes through the user's shell
/// aliases/functions first — e.g. a PowerShell profile wrapper that
/// already appends a bypass flag — which duplicates the argument and
/// makes the CLI abort (`… cannot be used multiple times`). A quoted full
/// path skips name resolution entirely. If the binary cannot be resolved
/// (should not happen: the GUI checks status first, the CLI pre-checks)
/// the bare name is used so the launch still fails with the usual
/// "command not found" at run time.
fn write_start_script(
    dir: &Path,
    stem: &str,
    env: &[(&'static str, String)],
    proxy_pairs: &[(String, String)],
    engine: Engine,
    args: &[String],
    workspace: &Path,
    cli_version: Option<&str>,
) -> Result<PathBuf> {
    let quoted_args: Vec<String> = if cfg!(windows) {
        args.iter().map(|a| format!("'{}'", ps_quote(a))).collect()
    } else {
        args.iter().map(|a| format!("'{}'", sh_quote(a))).collect()
    };
    let arg_suffix = if quoted_args.is_empty() {
        String::new()
    } else {
        format!(" {}", quoted_args.join(" "))
    };
    let bin = match crate::cli_manager::binary_for(engine, cli_version) {
        Ok(p) => p.to_string_lossy().into_owned(),
        Err(_) => engine.binary().to_string(),
    };

    if cfg!(windows) {
        let mut s = String::new();
        for (k, v) in env {
            s.push_str(&format!("$env:{k} = '{}'\n", ps_quote(v)));
        }
        if proxy_pairs.is_empty() {
            for k in PROXY_ENV_KEYS {
                s.push_str(&format!(
                    "Remove-Item -Path 'Env:{k}' -ErrorAction SilentlyContinue\n"
                ));
            }
        } else {
            for (k, v) in proxy_pairs {
                s.push_str(&format!("$env:{k} = '{}'\n", ps_quote(v)));
            }
        }
        s.push_str(&format!(
            "Set-Location -LiteralPath '{}'\n",
            ps_quote(workspace.to_string_lossy().as_ref())
        ));
        // `&` (call operator) is required for a quoted command path.
        s.push_str(&format!("& '{}'{}\n", ps_quote(&bin), arg_suffix));
        let path = dir.join(format!("{stem}.ps1"));
        // Windows PowerShell 5.1 decodes a BOM-less .ps1 using the system
        // ANSI codepage (GBK on a Chinese Windows), which turns a non-ASCII
        // workspace path into mojibake and makes Set-Location fail. The
        // UTF-8 BOM forces UTF-8 decoding; PowerShell 7 reads it the same.
        std::fs::write(&path, format!("\u{feff}{s}"))?;
        Ok(path)
    } else {
        let mut s = String::from("#!/bin/sh\n");
        for (k, v) in env {
            s.push_str(&format!("export {k}='{}'\n", sh_quote(v)));
        }
        if proxy_pairs.is_empty() {
            for k in PROXY_ENV_KEYS {
                s.push_str(&format!("unset {k}\n"));
            }
        } else {
            for (k, v) in proxy_pairs {
                s.push_str(&format!("export {k}='{}'\n", sh_quote(v)));
            }
        }
        s.push_str(&format!(
            "cd '{}' || exit 1\n",
            sh_quote(workspace.to_string_lossy().as_ref())
        ));
        s.push_str(&format!("exec '{}'{}\n", sh_quote(&bin), arg_suffix));
        let path = dir.join(format!("{stem}.sh"));
        std::fs::write(&path, s)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
        }
        Ok(path)
    }
}

/// The CLI arguments that drive the interactive terminal login flow.
pub fn login_args(engine: Engine) -> Vec<String> {
    match engine {
        Engine::Codex => vec!["login".to_string()],
        Engine::Claude => Vec::new(),
    }
}

/// The CLI arguments that drive the headless background OAuth login flow
/// (opens the browser directly, handles the localhost OAuth callback, writes
/// credentials into the isolated home, and exits without needing a terminal).
pub fn background_login_args(engine: Engine) -> Vec<String> {
    match engine {
        Engine::Codex => vec!["login".to_string()],
        Engine::Claude => vec!["auth".to_string(), "login".to_string()],
    }
}

/// Outcome of a headless background official-account login.
#[derive(Debug, Clone)]
pub struct LoginOutcome {
    pub ok: bool,
    pub logged_in: bool,
    pub message: String,
}

fn login_cancel_registry(
) -> &'static std::sync::Mutex<std::collections::HashMap<String, std::sync::Arc<std::sync::atomic::AtomicBool>>> {
    static REG: std::sync::OnceLock<
        std::sync::Mutex<
            std::collections::HashMap<String, std::sync::Arc<std::sync::atomic::AtomicBool>>,
        >,
    > = std::sync::OnceLock::new();
    REG.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// Strip basic ANSI escape sequences so CLI stderr lines render cleanly in GUI.
fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for ch in chars.by_ref() {
                if ch.is_ascii_alphabetic() {
                    break;
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// Run the official-account OAuth login silently in the background (no black
/// console window on Windows): the CLI opens the user's browser directly,
/// completes the OAuth callback through the configured proxy, saves credentials
/// into the profile's isolated home, and exits. Returns the final result.
pub fn run_background_login(
    store: &ProfileStore,
    profile: &Profile,
    settings: &Settings,
    workspace: &Path,
) -> Result<LoginOutcome> {
    use std::io::Read;
    use std::process::Stdio;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    let engine = profile.engine();
    crate::cli_health::ensure_ready(engine)?;
    let runtime = create_runtime(store, profile, workspace)?;
    if matches!(engine, Engine::Codex) {
        sync_codex_daemon_proxy(&runtime.home, settings);
    } else {
        let _ = crate::runtime::seed_claude_home(&runtime.home, None);
    }
    let bin = find_engine_binary(engine)?;

    // Cancel any previous in-flight login for the same profile so retries
    // never collide on the localhost OAuth callback port.
    let cancel = Arc::new(AtomicBool::new(false));
    if let Ok(mut reg) = login_cancel_registry().lock() {
        if let Some(prev) = reg.insert(profile.id.clone(), Arc::clone(&cancel)) {
            prev.store(true, Ordering::Relaxed);
        }
    }

    // cli_health::command handles Windows .cmd wrapping AND sets CREATE_NO_WINDOW
    // (0x08000000) so no black console window ever flashes on Windows.
    let mut cmd = crate::cli_health::command(&bin);
    cmd.env_clear();
    cmd.envs(sanitized_child_env());
    crate::resolve::prepend_bin_dir_to_path(&mut cmd, &bin);
    cmd.current_dir(workspace)
        .env(engine.home_env(), &runtime.home)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let proxy_pairs = proxy_env_pairs(settings);
    if proxy_pairs.is_empty() {
        for k in PROXY_ENV_KEYS {
            cmd.env_remove(k);
        }
    } else {
        for (k, v) in proxy_pairs {
            cmd.env(k, v);
        }
    }
    for arg in background_login_args(engine) {
        cmd.arg(arg);
    }

    crate::logging::info(&format!(
        "background official login started for '{}' (home {})",
        profile.id,
        runtime.home.display()
    ));

    let mut child = cmd.spawn()?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let out_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(r) = stdout {
            let _ = r.take(512 * 1024).read_to_end(&mut buf);
        }
        String::from_utf8_lossy(&buf).into_owned()
    });
    let err_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(r) = stderr {
            let _ = r.take(512 * 1024).read_to_end(&mut buf);
        }
        String::from_utf8_lossy(&buf).into_owned()
    });

    const LOGIN_TIMEOUT: Duration = Duration::from_secs(300);
    let deadline = Instant::now() + LOGIN_TIMEOUT;
    let mut timed_out = false;
    let mut cancelled = false;
    let exit_status = loop {
        if cancel.load(Ordering::Relaxed) {
            cancelled = true;
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        if let Some(status) = child.try_wait()? {
            break Some(status);
        }
        if Instant::now() >= deadline {
            timed_out = true;
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(150));
    };

    if let Ok(mut reg) = login_cancel_registry().lock() {
        if reg
            .get(&profile.id)
            .is_some_and(|cur| Arc::ptr_eq(cur, &cancel))
        {
            reg.remove(&profile.id);
        }
    }

    let out_text = out_handle.join().unwrap_or_default();
    let err_text = err_handle.join().unwrap_or_default();

    if cancelled {
        return Ok(LoginOutcome {
            ok: false,
            logged_in: false,
            message: "login superseded by a newer login attempt".to_string(),
        });
    }
    if timed_out {
        return Ok(LoginOutcome {
            ok: false,
            logged_in: false,
            message: "login timed out after 5 minutes — please try again".to_string(),
        });
    }

    let auth = crate::runtime::official_auth_status(store, &profile.id, engine);
    if auth.logged_in {
        crate::logging::info(&format!(
            "background official login succeeded for '{}'",
            profile.id
        ));
        return Ok(LoginOutcome {
            ok: true,
            logged_in: true,
            message: "official account signed in".to_string(),
        });
    }

    let combined = format!("{}\n{}", strip_ansi(&err_text), strip_ansi(&out_text));
    let snippet = combined
        .lines()
        .map(str::trim)
        .filter(|l| {
            !l.is_empty()
                && !l.starts_with("http://")
                && !l.starts_with("https://")
                && !l.starts_with("Starting local login server")
                && !l.starts_with("If your browser did not open")
                && !l.starts_with("If the browser didn't open")
                && !l.starts_with("Opening browser")
                && !l.starts_with("Paste code here")
        })
        .last()
        .unwrap_or("")
        .chars()
        .take(220)
        .collect::<String>();

    let message = if !snippet.is_empty() {
        snippet
    } else if let Some(st) = exit_status {
        format!("login did not complete (exit {st})")
    } else {
        "login did not complete".to_string()
    };
    crate::logging::warn(&format!(
        "background official login failed for '{}': {message}",
        profile.id
    ));
    Ok(LoginOutcome {
        ok: false,
        logged_in: false,
        message,
    })
}

/// Placeholder models used only while logging in to a brand-new official
/// draft. `prepare_home_for_launch` writes a Codex `config.toml` from the
/// profile, so the login runtime needs a non-empty model; the saved profile
/// still requires the user to choose a real default model before it can be
/// saved or launched.
const DRAFT_LOGIN_CODEX_MODEL: &str = "gpt-5.6";
const DRAFT_LOGIN_CLAUDE_MODEL: &str = "claude-sonnet-4-5";

/// Build the in-memory `official` profile used for signing in before a new
/// editor draft has been saved. The caller passes the draft's final id, so
/// the isolated home (and the subscription credentials written into it) is
/// reused unchanged when the profile is eventually saved and launched.
///
/// No API key is carried: login must hit the vendor with a clean
/// environment and leave the subscription credential in the isolated home.
pub fn official_login_draft(id: &str, engine: Engine, model: &str) -> Profile {
    let (base_url, fallback_model) = match engine {
        Engine::Codex => ("https://api.openai.com/v1", DRAFT_LOGIN_CODEX_MODEL),
        Engine::Claude => ("https://api.anthropic.com", DRAFT_LOGIN_CLAUDE_MODEL),
    };
    let default_model = match model.trim() {
        "" => fallback_model.to_string(),
        trimmed => trimmed.to_string(),
    };
    Profile {
        id: id.to_string(),
        name: id.to_string(),
        description: String::new(),
        provider: crate::profile::ProviderConfig {
            provider_type: "official".to_string(),
            base_url: base_url.to_string(),
            api_key: None,
            api_key_env: None,
            auth_mode: None,
            ca_cert: None,
            use_proxy: true,
        },
        model: crate::profile::ModelConfig {
            default: default_model,
            effort: None,
            context_window: None,
            max_output_tokens: None,
            auto_compact_window: None,
            models: Vec::new(),
        },
        codex: crate::profile::CodexConfig {
            provider_name: id.to_string(),
        },
        cli: engine.value().to_string(),
    }
}

/// Run the official-account login flow in the caller's own terminal (the
/// CLI `login` command): isolated home, NO provider vars at all (a login
/// must hit the official endpoint with a clean environment), stdio
/// inherited so the interactive browser flow stays visible. Waits for the
/// CLI and returns its exit code.
pub fn login_in_runtime(runtime: &Runtime, profile: &Profile, workspace: &Path) -> Result<i32> {
    login_in_runtime_with_settings(runtime, profile, &Settings::load(), workspace)
}

pub fn login_in_runtime_with_settings(
    runtime: &Runtime,
    profile: &Profile,
    settings: &Settings,
    workspace: &Path,
) -> Result<i32> {
    let engine = runtime.engine;
    crate::cli_health::ensure_ready(engine)?;
    if matches!(engine, Engine::Codex) {
        sync_codex_daemon_proxy(&runtime.home, settings);
    }
    if matches!(engine, Engine::Claude) {
        // Best effort: pre-seed so only the login screen appears.
        let _ = crate::runtime::seed_claude_home(&runtime.home, None);
    }
    let bin = find_engine_binary(engine)?;
    let (program, initial) = if needs_cmd_wrap(&bin) {
        (
            "cmd.exe".to_string(),
            vec!["/C".to_string(), bin.to_string_lossy().into_owned()],
        )
    } else {
        (bin.to_string_lossy().into_owned(), Vec::new())
    };
    let mut cmd = std::process::Command::new(&program);
    for arg in initial {
        cmd.arg(arg);
    }
    cmd.env_clear();
    cmd.envs(sanitized_child_env());
    cmd.current_dir(workspace)
        .env(engine.home_env(), &runtime.home);
    // Forward configured proxy so official OAuth login works behind a local
    // proxy; clear ambient proxy vars when running direct.
    let proxy_pairs = proxy_env_pairs(settings);
    if proxy_pairs.is_empty() {
        for k in PROXY_ENV_KEYS {
            cmd.env_remove(k);
        }
    } else {
        for (k, v) in proxy_pairs {
            cmd.env(k, v);
        }
    }
    for arg in login_args(engine) {
        cmd.arg(arg);
    }
    crate::logging::info(&format!(
        "login flow for '{}' (home {})",
        profile.id,
        runtime.home.display()
    ));
    let status = cmd.status()?;
    Ok(status.code().unwrap_or(1))
}

/// Prepare a terminal launch for the official-account login flow (the GUI
/// login button): a start script carrying ONLY the isolated-home env — no
/// provider vars, no key — running `codex login` / `claude`. Returns a
/// `TerminalLaunch` with an EMPTY secret list (there is nothing secret to
/// inject for a login).
pub fn prepare_login(
    store: &ProfileStore,
    profile: &Profile,
    workspace: &Path,
) -> Result<TerminalLaunch> {
    let settings = store.settings();
    prepare_login_with_settings(store, profile, &settings, workspace)
}

pub fn prepare_login_with_settings(
    store: &ProfileStore,
    profile: &Profile,
    settings: &Settings,
    workspace: &Path,
) -> Result<TerminalLaunch> {
    let runtime = create_runtime(store, profile, workspace)?;
    if matches!(runtime.engine, Engine::Codex) {
        sync_codex_daemon_proxy(&runtime.home, settings);
    }
    let runtime_id = runtime
        .dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let env: Vec<(&'static str, String)> = vec![(
        runtime.engine.home_env(),
        runtime.home.to_string_lossy().into_owned(),
    )];
    let proxy_pairs = proxy_env_pairs(settings);
    let script_path = write_start_script(
        &runtime.dir,
        "login",
        &env,
        &proxy_pairs,
        runtime.engine,
        &login_args(runtime.engine),
        workspace,
        None,
    )?;
    crate::logging::info(&format!(
        "prepared login for profile '{}' (script {})",
        profile.id,
        script_path.display()
    ));
    // Forward configured proxy so official OAuth login works behind a local proxy
    // (both in the script for single-instance terminals like wt.exe and on env).
    Ok(TerminalLaunch {
        runtime_id,
        script_path,
        runtime,
        env: proxy_pairs,
    })
}

/// Open the start script in the user's terminal (see `terminal` for the
/// per-OS recipes and the auto-detect / pinned-terminal logic). The secret
/// env pairs (name, value) are injected into the terminal process (env or
/// launch command) so they never land in the start script on disk
/// (spec §9).
///
/// `terminal_override` is the user's pinned terminal path ("" = auto-detect
/// the first available terminal).
pub fn open_in_system_terminal(
    script: &Path,
    workspace: &Path,
    env: &[(String, String)],
    terminal_override: &str,
) -> Result<terminal::TerminalOutcome> {
    terminal::open_in_terminal(script, workspace, env, terminal_override)
}

/// PowerShell single-quote escaping: double the quote.
fn ps_quote(s: &str) -> String {
    s.replace('\'', "''")
}

/// Shell single-quote escaping: `'` -> `'\''`.
fn sh_quote(s: &str) -> String {
    s.replace('\'', "'\\''")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::{CodexConfig, ModelConfig, ProviderConfig};

    fn profile(
        cli: &str,
        api_key: Option<String>,
        api_key_env: Option<String>,
        auth_mode: Option<String>,
    ) -> Profile {
        Profile {
            id: "t".into(),
            name: "T".into(),
            description: String::new(),
            provider: ProviderConfig {
                provider_type: if cli == "claude" {
                    "relay".into()
                } else {
                    "openai-compatible".into()
                },
                base_url: if cli == "claude" {
                    "https://relay.example.com".into()
                } else {
                    "http://127.0.0.1/v1".into()
                },
                api_key,
                api_key_env,
                auth_mode,
                ca_cert: None,
                use_proxy: false,
            },
            model: ModelConfig {
                default: if cli == "claude" {
                    "claude-sonnet-4-5".into()
                } else {
                    "gpt-5.6".into()
                },
                effort: None,
                context_window: None,
                max_output_tokens: None,
                auto_compact_window: None,
                models: Vec::new(),
            },
            codex: CodexConfig {
                provider_name: "t".into(),
            },
            cli: cli.into(),
        }
    }

    #[test]
    fn effective_settings_enforces_profile_use_proxy() {
        let mut p = profile("codex", None, None, None);
        let with_proxy = Settings {
            proxy_host: "127.0.0.1".into(),
            proxy_port: 7891,
            ..Settings::default()
        };
        let without_proxy = Settings::default();

        // When profile.use_proxy is false, callers can freely pick proxy or direct.
        assert!(effective_settings_for_profile(with_proxy.clone(), &p, Some(false))
            .unwrap()
            .proxy_url()
            .is_none());
        assert_eq!(
            effective_settings_for_profile(with_proxy.clone(), &p, Some(true))
                .unwrap()
                .proxy_url()
                .as_deref(),
            Some("http://127.0.0.1:7891")
        );

        // When profile.use_proxy is true, proxy is always enforced and direct is refused.
        p.provider.use_proxy = true;
        assert_eq!(
            effective_settings_for_profile(with_proxy.clone(), &p, None)
                .unwrap()
                .proxy_url()
                .as_deref(),
            Some("http://127.0.0.1:7891")
        );
        assert_eq!(
            effective_settings_for_profile(with_proxy.clone(), &p, Some(true))
                .unwrap()
                .proxy_url()
                .as_deref(),
            Some("http://127.0.0.1:7891")
        );
        assert!(effective_settings_for_profile(with_proxy, &p, Some(false)).is_err());
        assert!(effective_settings_for_profile(without_proxy, &p, None).is_err());
    }

    #[test]
    fn background_attach_has_no_new_session_flags() {
        let settings = Settings {
            dangerous_mode: true,
            ..Settings::default()
        };
        let args = vec!["attach".into(), "background-id".into()];
        assert_eq!(launch_args(&settings, Engine::Claude, &args), args);
    }

    #[test]
    fn stored_key_used_when_no_env() {
        let p = profile("codex", Some("stored-key".into()), None, None);
        assert_eq!(resolve_api_key(&p).unwrap(), "stored-key");
    }

    #[test]
    fn env_var_wins_over_stored_key() {
        std::env::set_var("AS_TEST_KEY_A6F1", "from-env");
        let p = profile(
            "codex",
            Some("stored-key".into()),
            Some("AS_TEST_KEY_A6F1".into()),
            None,
        );
        assert_eq!(resolve_api_key(&p).unwrap(), "from-env");
        std::env::remove_var("AS_TEST_KEY_A6F1");
        assert_eq!(resolve_api_key(&p).unwrap(), "stored-key");
    }

    #[test]
    fn missing_key_resolves_to_empty() {
        // A profile with no key at all (local server) resolves to "".
        let p = profile("codex", None, None, None);
        assert_eq!(resolve_api_key(&p).unwrap(), "");
        // Same when the named env var is unset.
        let p = profile(
            "codex",
            None,
            Some("AS_TEST_KEY_DOES_NOT_EXIST_X9".into()),
            None,
        );
        assert_eq!(resolve_api_key(&p).unwrap(), "");
    }

    #[test]
    fn start_script_never_contains_key() {
        // Spec §9: the key is injected into the terminal process at launch
        // time and must never be written to the start script on disk.
        let dir = std::env::temp_dir().join(format!(
            "as-script-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let store = ProfileStore { root: dir.clone() };
        let p = profile("codex", Some("sk-script-secret".into()), None, None);
        let launch = prepare_terminal_launch_impl(
            &store,
            &p,
            &Settings::default(),
            &dir,
            &[],
            "start",
            None,
        )
        .unwrap();
        let content = std::fs::read_to_string(&launch.script_path).unwrap();
        assert!(!content.contains("sk-script-secret"));
        // The key is still available in-process for terminal injection.
        assert_eq!(
            launch.env,
            vec![("OPENAI_API_KEY".to_string(), "sk-script-secret".to_string())]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(windows)]
    fn windows_start_script_is_utf8_with_bom() {
        // Windows PowerShell 5.1 reads a BOM-less .ps1 as the system ANSI
        // codepage (GBK on a Chinese Windows), mangling a non-ASCII
        // workspace path into mojibake and failing Set-Location. The script
        // must carry a UTF-8 BOM so the path round-trips correctly.
        let dir = std::env::temp_dir().join(format!(
            "as-script-bom-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let store = ProfileStore { root: dir.clone() };
        let p = profile("codex", Some("sk-bom".into()), None, None);
        let launch = prepare_terminal_launch_impl(
            &store,
            &p,
            &Settings::default(),
            &dir,
            &[],
            "start",
            None,
        )
        .unwrap();
        let bytes = std::fs::read(&launch.script_path).unwrap();
        assert!(
            bytes.starts_with(b"\xef\xbb\xbf"),
            "start.ps1 must begin with a UTF-8 BOM (Windows PowerShell 5.1 would otherwise decode it as the ANSI codepage)"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn claude_start_script_sets_anthropic_env_and_never_contains_key() {
        let dir = std::env::temp_dir().join(format!(
            "as-script-claude-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let store = ProfileStore { root: dir.clone() };
        let p = profile(
            "claude",
            Some("sk-claude-secret".into()),
            None,
            Some("auth_token".into()),
        );
        let launch = prepare_terminal_launch_impl(
            &store,
            &p,
            &Settings::default(),
            &dir,
            &[],
            "start",
            None,
        )
        .unwrap();
        let content = std::fs::read_to_string(&launch.script_path).unwrap();
        // Non-secret runtime env is written to the script (both ps1 and sh
        // spell the variable names the same way).
        assert!(content.contains("CLAUDE_CONFIG_DIR"));
        assert!(content.contains("ANTHROPIC_BASE_URL"));
        assert!(content.contains("ANTHROPIC_MODEL"));
        assert!(content.contains("ANTHROPIC_SMALL_FAST_MODEL"));
        assert!(!content.contains("sk-claude-secret"));
        // The secret env pair uses the auth-token variable by default.
        assert_eq!(
            launch.env,
            vec![(
                "ANTHROPIC_AUTH_TOKEN".to_string(),
                "sk-claude-secret".to_string()
            )]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn launch_with_home_override_runs_in_that_home() {
        let dir = std::env::temp_dir().join(format!(
            "as-launch-home-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let store = ProfileStore { root: dir.clone() };
        let p = profile(
            "claude",
            Some("sk-home-override".into()),
            None,
            Some("auth_token".into()),
        );
        // The transcript still lives in a home that is NOT the profile's
        // current one (a 0.4.9 `runtime/` leftover a running session kept
        // locked — or a pre-0.4.10 as-is dir name).
        let other = store.runtime_dir().join("orphan-home");
        std::fs::create_dir_all(other.join(".claude")).unwrap();

        // The private impl (not the public wrapper): the home-override
        // logic is what this test covers, and `ensure_ready` would need an
        // installed CLI, which CI runners do not have.
        let launch = prepare_terminal_launch_impl(
            &store,
            &p,
            &Settings::default(),
            &dir,
            &["--resume".to_string(), "sess".to_string()],
            "resume-sess",
            Some(&other),
        )
        .unwrap();
        // Launched inside the override home, not the profile's current one.
        assert_eq!(launch.runtime.dir, other);
        assert_eq!(launch.runtime.home, other.join(".claude"));
        let content = std::fs::read_to_string(&launch.script_path).unwrap();
        assert!(content.contains("CLAUDE_CONFIG_DIR"));
        assert!(
            content.contains("orphan-home"),
            "the script must point at the override home: {content}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn launch_with_home_override_same_as_current_keeps_current() {
        let dir = std::env::temp_dir().join(format!(
            "as-launch-same-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let store = ProfileStore { root: dir.clone() };
        let p = profile(
            "claude",
            Some("sk-same".into()),
            None,
            Some("auth_token".into()),
        );
        // The override is the profile's own current home (the common case:
        // a session listed from the active root) — the normal path applies.
        let current = store.runtime_dir().join("t"); // profile id "t"
        std::fs::create_dir_all(&current).unwrap();

        let launch = prepare_terminal_launch_impl(
            &store,
            &p,
            &Settings::default(),
            &dir,
            &["--resume".to_string(), "sess".to_string()],
            "resume-sess",
            Some(&current),
        )
        .unwrap();
        assert_eq!(launch.runtime.dir, current);
        assert_eq!(launch.runtime.home, current.join(".claude"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn launch_with_home_override_gone_falls_back_to_current() {
        let dir = std::env::temp_dir().join(format!(
            "as-launch-gone-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let store = ProfileStore { root: dir.clone() };
        let p = profile(
            "claude",
            Some("sk-gone".into()),
            None,
            Some("auth_token".into()),
        );
        // The listed home migrated away since the session was read: the
        // transcript now lives in the current home, so launch there.
        let gone = store.runtime_dir().join("moved-away");

        let launch = prepare_terminal_launch_impl(
            &store,
            &p,
            &Settings::default(),
            &dir,
            &["--resume".to_string(), "sess".to_string()],
            "resume-sess",
            Some(&gone),
        )
        .unwrap();
        assert_eq!(launch.runtime.dir, store.runtime_dir().join("t"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn start_script_carries_resume_args_and_never_contains_key() {
        // The session pool's resume flow passes the engine's resume args as
        // extra_args; they must land in the start script verbatim.
        let dir = std::env::temp_dir().join(format!(
            "as-script-resume-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let store = ProfileStore { root: dir.clone() };
        // claude → `claude --resume <id>`
        let p = profile("claude", Some("sk-resume-secret".into()), None, None);
        let launch = prepare_terminal_launch_impl(
            &store,
            &p,
            &Settings::default(),
            &dir,
            &[
                "--resume".to_string(),
                "aaaa1111-2222-3333-4444-555566667777".to_string(),
            ],
            "start",
            None,
        )
        .unwrap();
        let content = std::fs::read_to_string(&launch.script_path).unwrap();
        assert!(content.contains("--resume"));
        assert!(content.contains("aaaa1111-2222-3333-4444-555566667777"));
        assert!(!content.contains("sk-resume-secret"));
        // codex → `codex resume <id>`
        let pc = profile("codex", None, None, None);
        let launch = prepare_terminal_launch_impl(
            &store,
            &pc,
            &Settings::default(),
            &dir,
            &[
                "resume".to_string(),
                "bbbb2222-3333-4444-5555-666677778888".to_string(),
            ],
            "start",
            None,
        )
        .unwrap();
        let content = std::fs::read_to_string(&launch.script_path).unwrap();
        assert!(content.contains("resume"));
        assert!(content.contains("bbbb2222-3333-4444-5555-666677778888"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ambient_session_and_provider_vars_are_recognized() {
        for k in [
            "CLAUDE_CODE_CHILD_SESSION",
            "CLAUDECODE",
            "CLAUDE_PID",
            "CLAUDE_EFFORT",
            "CLAUDE_CODE_SESSION_ID",
            "CLAUDE_SESSION_ANY",
            "ANTHROPIC_BASE_URL",
            "ANTHROPIC_AUTH_TOKEN",
            "anthropic_model", // case-insensitive on Windows
            "OPENAI_API_KEY",
            "OPENAI_BASE_URL",
        ] {
            assert!(is_ambient_env_var(k), "{k} should be stripped");
        }
        for k in [
            "PATH",
            "USERPROFILE",
            "HOME",
            "TERM",
            "ANTHROPICISH",
            "MY_OPENAI_KEY",
            "CODEX_SOMETHING_ELSE",
        ] {
            assert!(!is_ambient_env_var(k), "{k} should be kept");
        }
    }

    #[test]
    fn sanitized_child_env_drops_markers_but_keeps_path() {
        std::env::set_var("CLAUDE_CODE_CHILD_SESSION", "1");
        std::env::set_var("ANTHROPIC_AUTH_TOKEN", "must-not-leak");
        let vars = sanitized_child_env();
        let keys: std::collections::HashSet<String> =
            vars.iter().map(|(k, _)| k.to_ascii_uppercase()).collect();
        assert!(!keys.contains("CLAUDE_CODE_CHILD_SESSION"));
        assert!(!keys.contains("ANTHROPIC_AUTH_TOKEN"));
        // PATH must survive — the child needs it to find its binary.
        assert!(keys.contains("PATH"));
        std::env::remove_var("CLAUDE_CODE_CHILD_SESSION");
        std::env::remove_var("ANTHROPIC_AUTH_TOKEN");
    }

    #[test]
    fn claude_start_script_carries_the_output_cap() {
        let dir = std::env::temp_dir().join(format!(
            "as-script-cap-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let store = ProfileStore { root: dir.clone() };
        let mut p = profile("claude", Some("sk-cap".into()), None, None);
        p.model.max_output_tokens = Some(32000);
        let launch = prepare_terminal_launch_impl(
            &store,
            &p,
            &Settings::default(),
            &dir,
            &[],
            "start",
            None,
        )
        .unwrap();
        let content = std::fs::read_to_string(&launch.script_path).unwrap();
        assert!(content.contains("CLAUDE_CODE_MAX_OUTPUT_TOKENS"));
        assert!(content.contains("32000"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_claude_profile_falls_back_to_catalog_limits() {
        let dir = std::env::temp_dir().join(format!(
            "as-script-fallback-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let store = ProfileStore { root: dir.clone() };
        let mut p = profile("claude", Some("sk-fallback".into()), None, None);
        p.model.default = "deepseek-flash[1m]".into();
        let launch = prepare_terminal_launch_impl(
            &store,
            &p,
            &Settings::default(),
            &dir,
            &[],
            "start",
            None,
        )
        .unwrap();
        let content = std::fs::read_to_string(&launch.script_path).unwrap();
        assert!(content.contains("CLAUDE_CODE_MAX_OUTPUT_TOKENS"));
        assert!(content.contains("128000"));
        assert!(content.contains("CLAUDE_CODE_MAX_CONTEXT_TOKENS"));
        assert!(content.contains("1000000"));
        assert!(content.contains("CLAUDE_CODE_AUTO_COMPACT_WINDOW"));
        assert!(content.contains("840000"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn claude_start_script_forces_session_persistence() {
        let dir = std::env::temp_dir().join(format!(
            "as-script-force-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let store = ProfileStore { root: dir.clone() };
        let p = profile("claude", Some("sk-force".into()), None, None);
        let launch = prepare_terminal_launch_impl(
            &store,
            &p,
            &Settings::default(),
            &dir,
            &[],
            "start",
            None,
        )
        .unwrap();
        let content = std::fs::read_to_string(&launch.script_path).unwrap();
        assert!(content.contains("CLAUDE_CODE_FORCE_SESSION_PERSISTENCE"));
        assert!(content.contains("= '1'") || content.contains("='1'") || content.contains("=1"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn claude_api_key_auth_mode_selects_x_api_key_env() {
        let dir = std::env::temp_dir().join(format!(
            "as-script-claude2-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let store = ProfileStore { root: dir.clone() };
        let p = profile(
            "claude",
            Some("sk-claude-2".into()),
            None,
            Some("api_key".into()),
        );
        let launch = prepare_terminal_launch_impl(
            &store,
            &p,
            &Settings::default(),
            &dir,
            &[],
            "start",
            None,
        )
        .unwrap();
        assert_eq!(
            launch.env,
            vec![("ANTHROPIC_API_KEY".to_string(), "sk-claude-2".to_string())]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn proxy_env_pairs_follow_the_settings() {
        assert!(proxy_env_pairs(&Settings::default()).is_empty());
        let mut s = Settings::default();
        s.proxy_host = "10.0.0.1".into();
        s.proxy_port = 8080;
        let pairs = proxy_env_pairs(&s);
        let flat = pairs
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(flat.contains("HTTP_PROXY=http://10.0.0.1:8080"));
        assert!(flat.contains("ALL_PROXY=http://10.0.0.1:8080"));
        assert!(flat.contains("all_proxy=http://10.0.0.1:8080"));
        // Loopback stays direct so a local vLLM keeps working.
        assert!(flat.contains("NO_PROXY=localhost,127.0.0.1,::1"));
        assert!(flat.contains("no_proxy=localhost,127.0.0.1,::1"));
        assert!(flat.contains("NODE_USE_ENV_PROXY=1"));
        assert!(flat.contains("npm_config_https_proxy=http://10.0.0.1:8080"));
    }

    #[test]
    fn settings_lands_in_terminal_launch() {
        let dir = std::env::temp_dir().join(format!(
            "as-script-settings-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let store = ProfileStore { root: dir.clone() };
        let mut s = Settings::default();
        s.dangerous_mode = true;
        s.proxy_host = "127.0.0.1".into();
        s.proxy_port = 7897;
        let p = profile("codex", Some("sk-settings-secret".into()), None, None);
        let launch =
            prepare_terminal_launch_impl(&store, &p, &s, &dir, &[], "start", None).unwrap();
        let content = std::fs::read_to_string(&launch.script_path).unwrap();
        // The bypass flag and non-secret proxy env are baked into the
        // generated script so single-instance terminals (wt.exe) and every
        // child subprocess in the session inherit them; the API key NEVER
        // touches the script on disk (spec §9).
        assert!(content.contains("--dangerously-bypass-approvals-and-sandbox"));
        let has = |kv: &[(String, String)], k: &str| kv.iter().any(|(kk, _)| kk == k);
        assert!(has(&launch.env, "OPENAI_API_KEY"));
        assert!(has(&launch.env, "HTTP_PROXY"));
        assert!(has(&launch.env, "NO_PROXY"));
        assert!(has(&launch.env, "NODE_USE_ENV_PROXY"));
        assert!(!content.contains("sk-settings-secret"));
        assert!(content.contains("HTTP_PROXY"));
        assert!(content.contains("HTTPS_PROXY"));
        assert!(content.contains("NODE_USE_ENV_PROXY"));
        // Default (direct) settings: no flag, no proxy in env, and ambient
        // proxy vars are explicitly cleared in the script.
        let launch = prepare_terminal_launch_impl(
            &store,
            &p,
            &Settings::default(),
            &dir,
            &[],
            "start2",
            None,
        )
        .unwrap();
        let content = std::fs::read_to_string(&launch.script_path).unwrap();
        assert!(!content.contains("--dangerously"));
        assert!(
            content.contains("unset HTTP_PROXY")
                || content.contains("Remove-Item -Path 'Env:HTTP_PROXY'")
        );
        assert_eq!(launch.env.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dangerous_flag_is_never_duplicated() {
        // The bypass flag can reach the command line twice: the launcher
        // appends it (dangerous mode) AND the caller's own args already
        // carry it (a user shell alias/function wrapper, or
        // `agent-switch run <id> -- <flag>`). Both CLIs abort at argument
        // parsing with "cannot be used multiple times" — so it must be
        // deduplicated.
        let dir = std::env::temp_dir().join(format!(
            "as-flag-dup-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let store = ProfileStore { root: dir.clone() };
        let mut s = Settings::default();
        s.dangerous_mode = true;
        // codex: caller already passed the flag → exactly one occurrence.
        let flag = "--dangerously-bypass-approvals-and-sandbox".to_string();
        let p = profile("codex", Some("sk-dup".into()), None, None);
        let launch =
            prepare_terminal_launch_impl(&store, &p, &s, &dir, &[flag.clone()], "start", None)
                .unwrap();
        let content = std::fs::read_to_string(&launch.script_path).unwrap();
        assert_eq!(
            content.matches(&flag).count(),
            1,
            "flag duplicated in script:\n{content}"
        );
        // No caller args → the launcher adds it, still exactly once.
        let launch =
            prepare_terminal_launch_impl(&store, &p, &s, &dir, &[], "start2", None).unwrap();
        let content = std::fs::read_to_string(&launch.script_path).unwrap();
        assert_eq!(content.matches(&flag).count(), 1);
        // claude flag, same rule.
        let p = profile("claude", Some("sk-dup2".into()), None, None);
        let cflag = "--dangerously-skip-permissions".to_string();
        let launch =
            prepare_terminal_launch_impl(&store, &p, &s, &dir, &[cflag.clone()], "start3", None)
                .unwrap();
        let content = std::fs::read_to_string(&launch.script_path).unwrap();
        assert_eq!(content.matches(&cflag).count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn official_claude_launch_skips_base_url_and_key_when_keyless() {
        // Official profile WITHOUT a key: no ANTHROPIC_BASE_URL (the CLI's
        // built-in official endpoint is the point) and NO key env pair —
        // the subscription login stored in the isolated home is the
        // credential; an empty key var would shadow it (API-key mode with
        // no key).
        let dir = std::env::temp_dir().join(format!(
            "as-official-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let store = ProfileStore { root: dir.clone() };
        let mut p = profile("claude", None, None, None);
        p.provider.provider_type = "official".into();
        let launch = prepare_terminal_launch_impl(
            &store,
            &p,
            &Settings::default(),
            &dir,
            &[],
            "start",
            None,
        )
        .unwrap();
        let content = std::fs::read_to_string(&launch.script_path).unwrap();
        assert!(content.contains("CLAUDE_CONFIG_DIR"));
        assert!(!content.contains("ANTHROPIC_BASE_URL"));
        assert!(content.contains("ANTHROPIC_MODEL"));
        assert!(launch.env.is_empty(), "no key pair for keyless official");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn official_profiles_use_the_vendor_key_env() {
        // claude official + key → ANTHROPIC_API_KEY (the vendor convention,
        // never the relay's auth-token variable — regardless of auth_mode).
        let dir = std::env::temp_dir().join(format!(
            "as-official-key-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let store = ProfileStore { root: dir.clone() };
        let mut p = profile(
            "claude",
            Some("sk-official".into()),
            None,
            Some("auth_token".into()),
        );
        p.provider.provider_type = "official".into();
        let launch = prepare_terminal_launch_impl(
            &store,
            &p,
            &Settings::default(),
            &dir,
            &[],
            "start",
            None,
        )
        .unwrap();
        assert_eq!(
            launch.env,
            vec![("ANTHROPIC_API_KEY".to_string(), "sk-official".to_string())]
        );
        let content = std::fs::read_to_string(&launch.script_path).unwrap();
        assert!(!content.contains("ANTHROPIC_BASE_URL"));
        // codex official + key → OPENAI_API_KEY.
        let mut pc = profile("codex", Some("sk-official".into()), None, None);
        pc.provider.provider_type = "official".into();
        let launch = prepare_terminal_launch_impl(
            &store,
            &pc,
            &Settings::default(),
            &dir,
            &[],
            "start2",
            None,
        )
        .unwrap();
        assert_eq!(
            launch.env,
            vec![("OPENAI_API_KEY".to_string(), "sk-official".to_string())]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prepare_login_script_carries_only_the_isolated_home() {
        let dir = std::env::temp_dir().join(format!(
            "as-login-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let store = ProfileStore { root: dir.clone() };
        let mut p = profile("claude", None, None, None);
        p.provider.provider_type = "official".into();
        let launch = prepare_login(&store, &p, &dir).unwrap();
        let content = std::fs::read_to_string(&launch.script_path).unwrap();
        // Only the isolated-home env: no provider vars, no key, no flag —
        // a login must hit the official endpoint with a clean environment.
        assert!(content.contains("CLAUDE_CONFIG_DIR"));
        assert!(!content.contains("ANTHROPIC_BASE_URL"));
        assert!(!content.contains("ANTHROPIC_MODEL"));
        assert!(!content.contains("--dangerously"));
        // Nothing secret to inject for a login.
        assert!(launch.env.is_empty());
        // codex login runs the `login` subcommand.
        let pc = profile("codex", None, None, None);
        let launch = prepare_login(&store, &pc, &dir).unwrap();
        let content = std::fs::read_to_string(&launch.script_path).unwrap();
        assert!(content.contains("login"));
        assert!(!content.contains("OPENAI_API_KEY"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn effective_settings_enforces_proxy_for_official_profiles() {
        let mut p = profile("codex", None, None, None);
        p.provider.provider_type = "official".into();
        p.provider.use_proxy = false; // even legacy official TOMLs without use_proxy
        let with_proxy = Settings {
            proxy_host: "127.0.0.1".into(),
            proxy_port: 7897,
            ..Settings::default()
        };
        let without_proxy = Settings::default();

        assert!(effective_settings_for_profile(without_proxy, &p, None).is_err());
        assert!(effective_settings_for_profile(with_proxy.clone(), &p, Some(false)).is_err());
        assert_eq!(
            effective_settings_for_profile(with_proxy, &p, None)
                .unwrap()
                .proxy_url()
                .as_deref(),
            Some("http://127.0.0.1:7897")
        );
    }

    #[test]
    fn official_login_draft_fills_vendor_defaults_without_a_key() {
        let codex = official_login_draft("draft-login-codex", Engine::Codex, "  ");
        assert!(codex.is_official());
        assert!(codex.provider.use_proxy);
        assert_eq!(codex.cli, "codex");
        assert_eq!(codex.model.default, "gpt-5.6");
        assert_eq!(codex.provider.base_url, "https://api.openai.com/v1");
        assert!(codex.provider.api_key.is_none());

        let claude = official_login_draft("draft-login-claude", Engine::Claude, " claude-opus-5 ");
        assert!(claude.is_official());
        assert!(claude.provider.use_proxy);
        assert_eq!(claude.cli, "claude");
        assert_eq!(claude.model.default, "claude-opus-5");
        assert_eq!(claude.provider.base_url, "https://api.anthropic.com");
        assert!(claude.provider.api_key.is_none());
    }

    #[test]
    fn draft_official_login_writes_a_valid_codex_home_config() {
        let dir = std::env::temp_dir().join(format!(
            "as-draft-login-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let store = ProfileStore { root: dir.clone() };
        let profile = official_login_draft("draft-login-id", Engine::Codex, "");
        let launch = prepare_login(&store, &profile, &dir).unwrap();
        let config = std::fs::read_to_string(launch.runtime.home.join("config.toml")).unwrap();
        assert!(config.contains("model = \"gpt-5.6\""));
        assert!(config.contains("cli_auth_credentials_store = \"file\""));
        assert!(config.contains("model_catalog_json"));
        assert!(!config.contains("OPENAI_API_KEY"));
        assert_eq!(
            launch.runtime.dir,
            dir.join("rt")
                .join(crate::runtime::compact_home_name("draft-login-id"))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn background_login_args_and_ansi_strip() {
        assert_eq!(background_login_args(Engine::Codex), vec!["login"]);
        assert_eq!(
            background_login_args(Engine::Claude),
            vec!["auth", "login"]
        );
        assert_eq!(strip_ansi("\x1b[31mError:\x1b[0m bad proxy"), "Error: bad proxy");
    }
}
