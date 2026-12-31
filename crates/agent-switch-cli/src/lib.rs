//! agent-switch CLI — profile-driven Codex / Claude multi-provider launcher.
//!
//! All profile/runtime/launch logic lives in `agent-switch-core`; this
//! crate is only the command-line layer on top of that API. Two bin targets
//! share it — `agent-switch` and the short alias `ags` (both thin shims over
//! [`run`]); the runtime argv[0] decides which name help, version and every
//! embedded hint report.

use std::io::{self, BufRead, IsTerminal, Write};
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{bail, Context, Result};
use clap::{FromArgMatches, Parser, Subcommand};

use agent_switch_core::{
    engine::Engine,
    health, lang, launcher, logging, models,
    profile::{CodexConfig, ModelConfig, Profile, ProviderConfig},
    profile_store::ProfileStore,
    runtime, sessions,
    settings::Settings,
    update, validation,
};

/// The name this binary was invoked as — "ags" for the short-alias build,
/// "agent-switch" otherwise (argv[0]'s file stem). Both bin targets share
/// this code; the runtime name decides what help, version and every
/// embedded hint report, so an `ags` user is told to run `ags update`.
pub(crate) fn invoked_name() -> &'static str {
    static NAME: OnceLock<String> = OnceLock::new();
    NAME.get_or_init(|| {
        std::env::args_os()
            .next()
            .map(PathBuf::from)
            .as_deref()
            .and_then(|p| p.file_stem())
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("agent-switch")
            .to_string()
    })
    .as_str()
}

#[derive(Parser)]
#[command(
    name = "agent-switch",
    version,
    about = "Profile-driven Codex / Claude multi-provider launcher"
)]
struct Cli {
    /// The command to run; with none, a quick-start guide is printed
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Create the config root (profiles/ + rt/); idempotent
    Init,
    /// List all provider profiles
    List,
    /// Show one provider profile (API key is masked)
    Show {
        /// Profile id
        profile: String,
    },
    /// Add a new provider profile interactively (the id is generated
    /// automatically as a UUID)
    Add,
    /// Edit a profile with $EDITOR (fallback: notepad / vi). The id field
    /// cannot be changed.
    Edit {
        /// Profile id
        profile: String,
    },
    /// Remove a profile (asks for confirmation unless --yes)
    Remove {
        /// Profile id
        profile: String,
        /// Skip the confirmation prompt (for scripts)
        #[arg(short, long)]
        yes: bool,
    },
    /// Test the provider endpoint of a profile
    Test {
        /// Profile id
        profile: String,
    },
    /// Fetch the provider's model list for a profile
    Models {
        /// Profile id
        profile: String,
    },
    /// List resumable sessions from all profile runtimes
    Sessions,
    /// Show or set a session's display name — the alias the tables and
    /// pickers lead with. Without TITLE it prints the current one; an
    /// empty TITLE (or --clear) removes it. SESSION may be a unique id
    /// prefix, since the listings show 8-char short ids.
    Title {
        /// Session id (or a unique prefix of it)
        session: String,
        /// The new title (empty clears it)
        title: Option<String>,
        /// Remove the title
        #[arg(long)]
        clear: bool,
    },
    /// Run Codex or Claude with a profile in an isolated runtime
    Run {
        /// Profile id
        profile: String,
        /// Workspace directory (default: current directory)
        workspace: Option<PathBuf>,
        /// Force proxy mode using the proxy configured in settings.toml
        #[arg(long, conflicts_with = "direct")]
        proxy: bool,
        /// Force direct connection (bypass proxy configured in settings.toml)
        #[arg(long, conflicts_with = "proxy")]
        direct: bool,
        /// Extra arguments passed to the CLI, after `--`
        #[arg(last = true, allow_hyphen_values = true)]
        extra_args: Vec<String>,
    },
    /// Log in to the official account for an "official" profile: runs
    /// `codex login` / `claude` in the profile's isolated home so the
    /// subscription credentials stay per-profile (no API key needed after)
    Login {
        /// Profile id
        profile: String,
        /// Workspace directory (default: current directory)
        workspace: Option<PathBuf>,
        /// Force proxy mode using the proxy configured in settings.toml
        #[arg(long, conflicts_with = "direct")]
        proxy: bool,
        /// Force direct connection (bypass proxy configured in settings.toml)
        #[arg(long, conflicts_with = "proxy")]
        direct: bool,
    },
    /// Show token usage and prompt cache hit rates across sessions
    Usage {
        /// Maximum number of recent sessions to display
        #[arg(short, long, default_value_t = 15)]
        limit: usize,
    },
    /// Check that the Codex/Claude CLIs and the config directories are in place
    Doctor,
    /// Delete old runtime directories (keeps the newest 20)
    Cleanup,
    /// Show the last lines of the log file (troubleshooting)
    Logs {
        /// Number of lines (default 50)
        #[arg(default_value_t = 50)]
        lines: usize,
    },
    /// Show or edit the global launch settings (dangerous mode, proxy,
    /// terminal)
    Settings {
        /// Open settings.toml in $EDITOR instead of printing the values
        #[arg(short, long)]
        edit: bool,
    },
    /// Check the official releases and self-update the CLI binary in
    /// place (`--check` only reports)
    Update {
        /// Only check and report; do not download or replace anything
        #[arg(short, long)]
        check: bool,
    },
}

/// The CLI entrypoint shared by both bin targets (`agent-switch` and the
/// short alias `ags`): remove a stale self-update leftover, parse, dispatch.
pub fn run() {
    // A Windows self-update leaves "<binary>.old" that the next launch
    // can finally delete.
    if let Ok(exe) = std::env::current_exe() {
        update::remove_stale_old(&exe);
    }
    // The alias binary (ags) reports its own name in help / version output.
    let matches = <Cli as clap::CommandFactory>::command()
        .name(invoked_name())
        .get_matches();
    let cli = match Cli::from_arg_matches(&matches) {
        Ok(cli) => cli,
        Err(error) => error.exit(),
    };
    let store = ProfileStore::new();
    // File logging for troubleshooting (silent on failure; the log file is
    // shared with the GUI's log viewer).
    logging::init(&store.root);
    // New-version notice on every launch (never blocks the command).
    if !matches!(cli.command, Some(Command::Update { .. })) {
        maybe_print_update_notice();
    }
    if let Err(err) = dispatch(cli, &store) {
        logging::error(&format!("cli error: {err:#}"));
        // The full anyhow chain: terminal and log agree on what failed.
        eprintln!("{} {err:#}", style::red("error:"));
        std::process::exit(1);
    }
}

mod interactive;
mod style;

fn dispatch(cli: Cli, store: &ProfileStore) -> Result<()> {
    // No subcommand: the interactive picker in a terminal (once profiles
    // exist), the quick-start guide otherwise — pipes, scripts and the
    // first run keep the guide.
    let Some(command) = cli.command else {
        if io::stdin().is_terminal() {
            interactive::run(store)?;
        } else {
            print_guide();
        }
        return Ok(());
    };
    match command {
        Command::Init => cmd_init(store),
        Command::List => cmd_list(store),
        Command::Show { profile } => cmd_show(store, &profile),
        Command::Add => cmd_add(store),
        Command::Edit { profile } => cmd_edit(store, &profile),
        Command::Remove { profile, yes } => cmd_remove(store, &profile, yes).map(|_| ()),
        Command::Test { profile } => cmd_test(store, &profile),
        Command::Models { profile } => cmd_models(store, &profile),
        Command::Sessions => cmd_sessions(store),
        Command::Title {
            session,
            title,
            clear,
        } => cmd_title(store, &session, title.as_deref(), clear),
        Command::Run {
            profile,
            workspace,
            proxy,
            direct,
            extra_args,
        } => {
            let mode = if proxy {
                Some(true)
            } else if direct {
                Some(false)
            } else {
                None
            };
            cmd_run(store, &profile, workspace, mode, &extra_args)
        }
        Command::Login {
            profile,
            workspace,
            proxy,
            direct,
        } => {
            let mode = if proxy {
                Some(true)
            } else if direct {
                Some(false)
            } else {
                None
            };
            cmd_login(store, &profile, workspace, mode)
        }
        Command::Usage { limit } => cmd_usage(store, limit),
        Command::Doctor => cmd_doctor(store),
        Command::Cleanup => cmd_cleanup(store),
        Command::Logs { lines } => cmd_logs(lines),
        Command::Settings { edit } => cmd_settings(edit),
        Command::Update { check } => cmd_update(check),
    }
}

/// Quick-start guide printed when the binary runs without a subcommand.
pub(crate) fn print_guide() {
    let name = invoked_name();
    println!(
        "{}",
        style::bold(&format!(
            "{name} — profile-driven Codex / Claude multi-provider launcher"
        ))
    );
    println!();
    println!("Quick start:");
    println!("  1. {name} doctor      check the local Codex / Claude CLIs");
    println!("  2. {name} add         create a provider profile (interactive)");
    println!("  3. {name} run <id>    launch that profile in an isolated runtime");
    println!();
    println!("Profiles:   list   show <id>   edit <id>   remove <id>   add");
    println!("Provider:   test <id>   models <id>");
    println!("Sessions:   sessions   title <session> [name]   usage [--limit N]");
    println!("Launch:     run <profile> [workspace] [-- <extra CLI args>]");
    println!("            login <profile>        official profiles only (subscription)");
    println!("System:     init   doctor   cleanup   logs [n]   settings [--edit]   update");
    println!();
    if name == "agent-switch" {
        println!(
            "{}",
            style::dim(
                "Tip: 'ags' is a short alias — 'ags add' works everywhere 'agent-switch add' does."
            )
        );
    }
    println!(
        "{}",
        style::dim(&format!(
            "Run '{name} <command> --help' for details on one command."
        ))
    );
}

/// Shared "profile not found" message with a pointer to `list`.
fn get_profile(store: &ProfileStore, id: &str) -> Result<Profile> {
    match store.get(id) {
        Ok(p) => Ok(p),
        Err(agent_switch_core::error::Error::ProfileNotFound(_)) => {
            bail!(
                "profile not found: {id} (run '{name} list' to see available profiles)",
                name = invoked_name()
            )
        }
        Err(e) => Err(e.into()),
    }
}

/// A profile as the user knows it: its name plus a short id prefix, so a
/// confirmation prompt never speaks in bare UUIDs.
pub(crate) fn profile_label(p: &Profile) -> String {
    if p.name.trim().is_empty() || p.name == p.id {
        return p.id.clone();
    }
    let chars: Vec<char> = p.id.chars().collect();
    let short: String = chars.iter().take(8).collect();
    let ellipsis = if chars.len() > 8 { "…" } else { "" };
    format!("\"{}\" ({short}{ellipsis})", p.name)
}

/// Friendly missing-CLI notice (spec wording + the npm install command).
fn print_cli_missing(engine: Engine) {
    match engine {
        Engine::Codex => {
            println!("Codex CLI {}.", style::red("not found"));
            println!("Please install Codex CLI first:");
            println!("  npm install -g @openai/codex");
        }
        Engine::Claude => {
            println!("Claude CLI {}.", style::red("not found"));
            println!("Please install Claude CLI first:");
            println!("  npm install -g @anthropic-ai/claude-code");
        }
    }
}

/// `init` — create the directory layout (idempotent), print created paths.
fn cmd_init(store: &ProfileStore) -> Result<()> {
    store.init()?;
    println!("Initialized agent-switch at {}", store.root.display());
    println!("  profiles: {}", store.profiles_dir().display());
    println!("  runtime:  {}", store.runtime_dir().display());
    Ok(())
}

/// `list` — ID / NAME / CLI / MODEL table with a dash underline.
pub(crate) fn cmd_list(store: &ProfileStore) -> Result<()> {
    let profiles = store.list()?;
    if profiles.is_empty() {
        println!(
            "{}",
            style::dim(&format!(
                "{} — run: {} add",
                lang::t("还没有 profile", "no profiles yet"),
                invoked_name()
            ))
        );
        return Ok(());
    }
    // Cells are capped so one long name or model id cannot push the table
    // off an 80-column terminal; `show` carries the full values. Columns
    // size on DISPLAY width — the names are often Chinese (2 columns a
    // character), and char counting would slide every column after them.
    const CELL_CAP: usize = 32;
    let mut id_w = style::width("ID");
    let mut name_w = style::width(lang::t("名称", "NAME"));
    let mut cli_w = style::width("CLI");
    for p in &profiles {
        id_w = id_w.max(style::width(&p.id));
        name_w = name_w.max(style::width(&style::truncate(&p.name, CELL_CAP)));
        cli_w = cli_w.max(style::width(p.engine().value()));
    }
    let header = format!(
        "{}  {}  {}  {}",
        style::pad(lang::t("ID", "ID"), id_w),
        style::pad(lang::t("名称", "NAME"), name_w),
        style::pad("CLI", cli_w),
        lang::t("模型", "MODEL"),
    );
    println!("{}", style::bold(&header));
    println!("{}", style::dim(&"-".repeat(style::width(&header))));
    for p in &profiles {
        println!(
            "{}  {}  {}  {}",
            style::pad(&p.id, id_w),
            style::pad(&style::truncate(&p.name, CELL_CAP), name_w),
            style::pad(p.engine().value(), cli_w),
            style::truncate(&p.model.default, CELL_CAP),
        );
    }
    Ok(())
}

/// `show` — full profile; the API key is masked, never printed in full.
pub(crate) fn cmd_show(store: &ProfileStore, id: &str) -> Result<()> {
    let p = get_profile(store, id)?;
    println!("id: {}", p.id);
    println!("name: {}", p.name);
    println!("description: {}", p.description);
    println!("cli: {}", p.engine().value());
    println!();
    println!("provider.type: {}", p.provider.provider_type);
    println!("provider.base_url: {}", p.provider.base_url);
    if let Some(env) = p.provider.api_key_env.as_deref().filter(|e| !e.is_empty()) {
        println!("provider.api_key_env: {env}");
    } else if let Some(key) = p.provider.api_key.as_deref() {
        println!("provider.api_key: {}", mask_key(key));
    } else {
        println!("provider.api_key: (not set)");
    }
    if let Some(mode) = p.provider.auth_mode.as_deref().filter(|m| !m.is_empty()) {
        println!("provider.auth_mode: {mode}");
    }
    if let Some(ca) = p
        .provider
        .ca_cert
        .as_deref()
        .filter(|c| !c.trim().is_empty())
    {
        println!("provider.ca_cert: {ca}");
    }
    if p.provider.use_proxy {
        println!("provider.use_proxy: true");
    }
    println!();
    println!("model.default: {}", p.model.default);
    if let Some(effort) = p.model.effort.as_deref().filter(|e| !e.trim().is_empty()) {
        println!("model.effort: {effort}");
    }
    // The codex provider slug only exists for codex profiles.
    if p.engine() == Engine::Codex {
        println!();
        println!("codex.provider_name: {}", p.codex.provider_name);
    }
    Ok(())
}

/// Mask an API key: first 4 + "…" + last 4 when longer than 8 chars, else "****".
fn mask_key(key: &str) -> String {
    if key.chars().count() > 8 {
        let chars: Vec<char> = key.chars().collect();
        let n = chars.len();
        let first: String = chars[..4].iter().collect();
        let last: String = chars[n - 4..].iter().collect();
        format!("{first}…{last}")
    } else {
        "****".to_string()
    }
}

/// `add` — read the fields from stdin in a fixed order (pipe-friendly).
/// Empty answers take the bracketed defaults; description is not prompted
/// and stays empty. The id is generated automatically (UUID v4) and shown
/// after creation — it is not asked for, and cannot be changed later.
///
/// An invalid answer set re-asks instead of discarding the whole run: the
/// prompts loop until the profile validates, or piped input runs out
/// (EOF), which exits with the errors printed.
pub(crate) fn cmd_add(store: &ProfileStore) -> Result<()> {
    println!(
        "{}",
        style::dim(lang::t(
            "创建新 profile——直接回车使用默认值；输入 b 返回上一级。",
            "Creating a new profile — press Enter to accept the [default]. b = back.",
        ))
    );
    let stdin = io::stdin();
    let mut lines = stdin.lock().lines();
    let mut exhausted = false;
    loop {
        let Some(profile) = read_profile_answers(&mut lines, &mut exhausted)? else {
            println!("{}", style::dim(lang::t("已取消", "aborted")));
            return Ok(());
        };
        let errors = validation::validate_profile(&profile);
        if errors.is_empty() {
            return save_new_profile(store, &profile);
        }
        println!(
            "{}",
            style::yellow(lang::t(
                "profile 无效——请检查以下各项：",
                "Invalid profile — check the values below:"
            ))
        );
        for e in &errors {
            println!("{}", style::yellow(&format!("  - {e}")));
        }
        if exhausted {
            // Piped input ran out: nothing left to re-ask.
            std::process::exit(1);
        }
        println!();
    }
}

/// One pass through the `add` prompts: every answer, the auto-generated id
/// and the assembled profile. `None` = the back escape was typed, so the
/// wizard cancels without saving.
fn read_profile_answers<'a>(
    lines: &mut io::Lines<io::StdinLock<'a>>,
    exhausted: &mut bool,
) -> Result<Option<Profile>> {
    let name = ask_line(lines, lang::t("Profile 名称：", "Profile name:"), exhausted)?;
    // The back escape: b / back / 0 / 退 at the first prompt cancels the
    // wizard (the retry loop re-offers it after a validation failure).
    if matches!(
        name.trim().to_ascii_lowercase().as_str(),
        "b" | "back" | "0" | "退" | "退出" | "返回"
    ) {
        return Ok(None);
    }
    println!(
        "{}",
        style::dim(lang::t(
            "CLI 协议：codex = OpenAI，claude = Anthropic",
            "CLI protocol: codex = OpenAI, claude = Anthropic",
        ))
    );
    let cli_raw = ask_line(
        lines,
        lang::t(
            "CLI [codex / claude]（默认 codex）：",
            "CLI [codex / claude] (default codex):",
        ),
        exhausted,
    )?;
    let cli = match cli_raw.as_str() {
        "" => "codex".to_string(),
        c => c.trim().to_ascii_lowercase(),
    };
    println!(
        "  {}",
        style::dim(lang::t(
            "供应商类型：relay = 第三方中转 API · vllm = 自建（vLLM / SGLang / llama.cpp …）· \
             official = 官方 API / 订阅登录",
            "provider types: relay = third-party relay API · vllm = self-hosted \
             (vLLM / SGLang / llama.cpp …) · official = vendor API / subscription login",
        ))
    );
    let type_raw = ask_line(
        lines,
        lang::t(
            "供应商类型 [relay / vllm / official]（默认 relay）：",
            "Provider type [relay / vllm / official] (default relay):",
        ),
        exhausted,
    )?;
    let provider_type = match type_raw.as_str() {
        "" => "relay".to_string(),
        "relay" => "relay".to_string(),
        t if t.trim().to_ascii_lowercase().starts_with("openai")
            || t.trim().to_ascii_lowercase() == "vllm" =>
        {
            "openai-compatible".to_string()
        }
        t if t.trim().to_ascii_lowercase() == "official" => "official".to_string(),
        t => t.trim().to_ascii_lowercase(),
    };
    let base_url = if provider_type == "official" {
        // Official: the vendor endpoint is built in; an empty answer keeps
        // the vendor default (recorded for display, never sent as override).
        let raw = ask_line(
            lines,
            lang::t(
                "Base URL（official：留空 = 供应商默认）：",
                "Base URL (official: leave empty for the vendor default):",
            ),
            exhausted,
        )?;
        if raw.is_empty() {
            match cli.as_str() {
                "claude" => "https://api.anthropic.com".to_string(),
                _ => "https://api.openai.com/v1".to_string(),
            }
        } else {
            raw
        }
    } else {
        ask_line(
            lines,
            lang::t(
                "Base URL（例：https://api.example.com/v1）：",
                "Base URL (e.g. https://api.example.com/v1):",
            ),
            exhausted,
        )?
    };
    let api_key = ask_line(
        lines,
        if provider_type == "official" {
            lang::t(
                "API Key（official：可选——也可用 `login` 订阅登录；留空则使用登录）：",
                "API Key (official: optional — a subscription login via `login` also works; leave empty to use login):",
            )
        } else {
            lang::t(
                "API Key（仅本地无鉴权服务可留空）：",
                "API Key (leave empty only for local servers with no auth):",
            )
        },
        exhausted,
    )?;
    let model = ask_line(
        lines,
        lang::t(
            "默认模型（例：gpt-5 / claude-sonnet-4-5）：",
            "Default model (e.g. gpt-5 / claude-sonnet-4-5):",
        ),
        exhausted,
    )?;
    // Key transport is only meaningful for the claude engine, and fixed to
    // the vendor's x-api-key convention for official providers.
    let auth_mode = if cli == "claude" && provider_type != "official" {
        let raw = ask_line(
            lines,
            lang::t(
                "Key 模式 [auth_token/api_key]（默认 auth_token）：",
                "Key mode [auth_token/api_key] (default auth_token):",
            ),
            exhausted,
        )?;
        match raw.as_str() {
            "" => None,
            m => Some(m.trim().to_ascii_lowercase()),
        }
    } else {
        None
    };

    // Auto-generated UUID id (unique; hidden in the GUI, shown here).
    let id = uuid::Uuid::new_v4().to_string();
    // The codex provider name is a stable slug derived from the display
    // name (falls back to the id when the name has no usable characters).
    let provider_name: String = name
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    let provider_name = if provider_name.is_empty() {
        id.clone()
    } else {
        provider_name
    };

    Ok(Some(Profile {
        id: id.clone(),
        name,
        description: String::new(),
        provider: ProviderConfig {
            provider_type,
            base_url,
            api_key: if api_key.is_empty() {
                None
            } else {
                Some(api_key)
            },
            api_key_env: None,
            ca_cert: None,
            auth_mode,
            use_proxy: false,
        },
        model: ModelConfig {
            default: model,
            effort: None,
            context_window: None,
            max_output_tokens: None,
            auto_compact_window: None,
            models: Vec::new(),
        },
        codex: CodexConfig { provider_name },
        cli,
    }))
}

/// Save a validated profile and print the creation summary + next steps.
fn save_new_profile(store: &ProfileStore, profile: &Profile) -> Result<()> {
    let id = profile.id.clone();
    store.init().ok();
    let path = store.save(profile, None)?;
    logging::info(&format!("created profile {id}"));
    let name = invoked_name();
    println!(
        "{} {}",
        style::green(lang::t("已创建", "Created")),
        path.display()
    );
    println!("ID: {id}");
    println!();
    println!("{}", style::bold(lang::t("下一步：", "Next steps:")));
    println!(
        "  {name} test {id}    {}",
        style::dim(lang::t("测试接口连通", "check the endpoint"))
    );
    println!(
        "  {name} run {id}     {}",
        style::dim(lang::t(
            "用该 profile 启动 CLI",
            "launch the CLI with this profile"
        ))
    );
    Ok(())
}

/// Print a prompt, then read and trim one line of stdin. EOF (piped input
/// ran out) marks the reader exhausted — the `add` retry loop stops
/// re-asking instead of spinning on defaults.
fn ask_line<'a>(
    lines: &mut io::Lines<io::StdinLock<'a>>,
    prompt: &str,
    exhausted: &mut bool,
) -> Result<String> {
    println!("{prompt}");
    io::stdout().flush().context("failed to write to stdout")?;
    let line = lines
        .next()
        .transpose()
        .context("failed to read from stdin")?;
    let Some(line) = line else {
        *exhausted = true;
        return Ok(String::new());
    };
    Ok(line.trim().to_string())
}

/// The user's editor: $EDITOR when set, else notepad (Windows) / vi.
fn current_editor() -> String {
    std::env::var("EDITOR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            if cfg!(windows) {
                "notepad".to_string()
            } else {
                "vi".to_string()
            }
        })
}

/// Edit helper that returns `Ok(true)` when valid and `Ok(false)` on validation
/// errors without terminating the process (used by the interactive picker).
pub(crate) fn edit_profile(store: &ProfileStore, id: &str) -> Result<bool> {
    // Fail early with a clear error if the profile does not exist.
    get_profile(store, id)?;
    let path = store.path_for(id);
    let editor = current_editor();
    let status = match std::process::Command::new(&editor).arg(&path).status() {
        Ok(s) => s,
        Err(e) => bail!("failed to run editor {editor}: {e}"),
    };
    if !status.success() {
        bail!("editor exited with status {status:?}; profile left unchanged");
    }
    // Re-read and validate whatever the editor saved.
    let p = match store.get(id) {
        Ok(p) => p,
        Err(e) => bail!("failed to re-read {} after editing: {e}", path.display()),
    };
    // Ids are auto-generated (UUID) and immutable: they are the file name
    // and the key for runtimes/sessions, so renaming is refused.
    if p.id != id {
        bail!(
            "the id field cannot be changed (it is auto-generated); \
             revert it to \"{id}\" and save again"
        );
    }
    let errors = validation::validate_profile(&p);
    if !errors.is_empty() {
        for e in &errors {
            eprintln!("error: {e}");
        }
        return Ok(false);
    }
    println!("{}", style::green(lang::t("已保存", "saved")));
    Ok(true)
}

/// `edit` — open the profile TOML in the user's editor, wait, re-validate.
pub(crate) fn cmd_edit(store: &ProfileStore, id: &str) -> Result<()> {
    if !edit_profile(store, id)? {
        std::process::exit(1);
    }
    Ok(())
}

/// `remove` — confirm with y/yes (case-insensitive), otherwise "aborted".
/// Returns `Ok(true)` if the profile was deleted, `Ok(false)` if cancelled.
pub(crate) fn cmd_remove(store: &ProfileStore, id: &str, yes: bool) -> Result<bool> {
    let profile = get_profile(store, id)?;
    let label = profile_label(&profile);
    if !yes {
        print!(
            "{} {}",
            lang::t(&format!("删除 {label}？"), &format!("Delete {label}?")),
            style::dim("[y/N]")
        );
        io::stdout().flush().context("failed to write to stdout")?;
        let line = io::stdin()
            .lock()
            .lines()
            .next()
            .transpose()
            .context("failed to read from stdin")?
            .unwrap_or_default()
            .trim()
            .to_lowercase();
        // "是" answers the Chinese prompt; y/yes the English one.
        if line != "y" && line != "yes" && line != "是" {
            println!("{}", style::dim(lang::t("已取消", "aborted")));
            return Ok(false);
        }
    }
    store.delete(id)?;
    println!("{} {label}", style::green(lang::t("已删除", "Deleted")));
    Ok(true)
}

/// Test helper that reports result and returns `Ok(passed)` without calling
/// `process::exit`, so the interactive picker never crashes on a failed test.
pub(crate) fn test_profile(store: &ProfileStore, id: &str) -> Result<bool> {
    let p = get_profile(store, id)?;
    let key = launcher::resolve_api_key(&p)?;
    let policy = if p.requires_proxy() {
        agent_switch_core::http::ProxyPolicy::RequireSettings
    } else {
        agent_switch_core::http::ProxyPolicy::Auto
    };
    let result = if p.is_official() && key.trim().is_empty() {
        health::test_official_subscription(store, Some(&p.id), p.engine(), &Settings::load())
    } else {
        health::test_engine_with_policy(
            p.engine(),
            &p.provider.base_url,
            &key,
            &p.model.default,
            p.provider.auth_mode.as_deref(),
            p.is_official(),
            p.provider.ca_cert.as_deref(),
            policy,
        )?
    };
    println!("Profile:  {}", p.id);
    println!("Endpoint: {}", p.provider.base_url);
    println!("Model:    {}", p.model.default);
    println!("Connection: {} {}", style::mark(result.ok), result.message);
    Ok(result.ok)
}

/// `test` — health-check the profile's endpoint with the resolved API key.
pub(crate) fn cmd_test(store: &ProfileStore, id: &str) -> Result<()> {
    if !test_profile(store, id)? {
        std::process::exit(1);
    }
    Ok(())
}

/// `models` — fetch the provider's model list with the resolved API key.
fn cmd_models(store: &ProfileStore, id: &str) -> Result<()> {
    let p = get_profile(store, id)?;
    let key = launcher::resolve_api_key(&p)?;
    let list = if p.is_official() && key.trim().is_empty() {
        models::fetch_official_models(store, Some(&p.id), p.engine(), &Settings::load())?
    } else {
        // Official claude always speaks the vendor's x-api-key convention.
        let auth_mode = if p.is_official() {
            Some("api_key")
        } else {
            p.provider.auth_mode.as_deref()
        };
        let policy = if p.requires_proxy() {
            agent_switch_core::http::ProxyPolicy::RequireSettings
        } else {
            agent_switch_core::http::ProxyPolicy::Auto
        };
        models::fetch_models_with_policy(
            p.engine(),
            &p.provider.base_url,
            &key,
            auth_mode,
            p.provider.ca_cert.as_deref(),
            policy,
        )?
    };
    if !list.ok {
        bail!("failed to fetch models: {}", list.message);
    }
    if list.models.is_empty() {
        println!(
            "no models reported by {} ({})",
            p.provider.base_url, list.message
        );
        return Ok(());
    }
    for m in &list.models {
        println!("{m}");
    }
    Ok(())
}

/// `sessions` — the conversation pool across all per-profile runtimes.
pub(crate) fn cmd_sessions(store: &ProfileStore) -> Result<()> {
    let mut pool = sessions::list_sessions(store)?;
    let activity = sessions::session_activities(store);
    // The user-side session meta (titles + pins) — the titles are the
    // names the user gave their sessions (GUI or `title`), and they lead
    // the SESSION column below. Pinned sessions float to the top (matching GUI).
    let meta = sessions::load_meta(store);
    pool.sort_by(|a, b| {
        meta.is_pinned(&b.session_id)
            .cmp(&meta.is_pinned(&a.session_id))
            .then_with(|| b.modified.cmp(&a.modified))
    });
    if pool.is_empty() {
        println!(
            "{}",
            style::dim(lang::t(
                "还没有会话——先启动一个 profile",
                "no sessions yet — launch a profile first"
            ))
        );
        return Ok(());
    }
    // NAME shows what the user called the profile; PROFILE keeps the id —
    // it is the resume handle. Cells are capped on DISPLAY columns (the
    // names and previews are often Chinese) so one long value cannot push
    // the table off the terminal; the STATE column carries the state
    // colour (see style::session_state).
    let profiles = store.list().unwrap_or_default();
    let names: std::collections::HashMap<&str, &str> = profiles
        .iter()
        .map(|p| (p.id.as_str(), p.name.as_str()))
        .collect();
    const NAME_CAP: usize = 28;
    const PREVIEW_CAP: usize = 48;
    // A titled session leads with its own name (capped so the cell keeps
    // the column width); the bare id only shows for untitled ones, and a
    // titled row keeps its 8-char short id in dim — the resume handle
    // stays reachable. " (xxxxxxxx…)" is exactly 12 columns.
    const SESSION_CAP: usize = 36;
    const TITLE_CAP: usize = SESSION_CAP - 12;
    let mut id_w = style::width(lang::t("PROFILE", "PROFILE"));
    let mut name_w = style::width(lang::t("名称", "NAME"));
    for s in &pool {
        id_w = id_w.max(style::width(&s.profile_id));
        name_w = name_w.max(style::width(&style::truncate(
            names.get(s.profile_id.as_str()).copied().unwrap_or(""),
            NAME_CAP,
        )));
    }
    let header = format!(
        "{}  {}  {}  {}  {}  {}  {}",
        style::pad(lang::t("会话", "SESSION"), 36),
        style::pad("CLI", 6),
        style::pad(lang::t("名称", "NAME"), name_w),
        style::pad(lang::t("PROFILE", "PROFILE"), id_w),
        style::pad(lang::t("状态", "STATE"), 11),
        style::pad(lang::t("最近活动", "LAST ACTIVE"), 11),
        lang::t("预览", "PREVIEW"),
    );
    println!("{}", style::bold(&header));
    println!("{}", style::dim(&"-".repeat(style::width(&header))));
    for s in &pool {
        let name = names.get(s.profile_id.as_str()).copied().unwrap_or("");
        let pin = if meta.is_pinned(&s.session_id) { "★ " } else { "" };
        let session_cell = match meta.titles.get(&s.session_id) {
            Some(title) => format!(
                "{}{} {}",
                style::yellow(pin),
                style::truncate(title, TITLE_CAP.saturating_sub(if pin.is_empty() { 0 } else { 2 })),
                style::dim(&format!("({:.8}…)", s.session_id)),
            ),
            None => format!(
                "{}{}",
                style::yellow(pin),
                style::truncate(&s.session_id, SESSION_CAP.saturating_sub(if pin.is_empty() { 0 } else { 2 }))
            ),
        };
        println!(
            "{}  {}  {}  {}  {}  {}  {}",
            style::pad(&session_cell, SESSION_CAP),
            style::pad(s.engine.value(), 6),
            style::pad(&style::truncate(name, NAME_CAP), name_w),
            style::pad(&s.profile_id, id_w),
            style::session_state(&activity.get(&s.session_id), 11),
            style::dim(&style::pad(&relative_age(s.modified), 11)),
            style::dim(&style::truncate(&s.preview, PREVIEW_CAP)),
        );
    }
    let name = invoked_name();
    println!(
        "\n{}",
        style::dim(&format!(
            "resume: {name} run <PROFILE> -- --resume <SESSION>  {}",
            lang::t("（claude）", "(claude profiles)")
        ))
    );
    println!(
        "{}",
        style::dim(&format!(
            "        {name} run <PROFILE> -- resume <SESSION>    {}",
            lang::t("（codex）", "(codex profiles)")
        ))
    );
    Ok(())
}

/// `title` — show or set a session's display name. The GUI's Sessions
/// page sets these too (the same sessions-meta.json); the `sessions`
/// table and the interactive picker lead with the title, so a named
/// session never hides behind its UUID again.
pub(crate) fn cmd_title(
    store: &ProfileStore,
    session: &str,
    title: Option<&str>,
    clear: bool,
) -> Result<()> {
    // Exact id or a unique prefix — the listings show 8-char short ids.
    let id = sessions::resolve_session_id(store, session)?;
    // --clear and an empty title both remove it; no title at all = query.
    let new = if clear { Some("") } else { title };
    let Some(new) = new else {
        let meta = sessions::load_meta(store);
        match meta.titles.get(&id) {
            Some(cur) => println!("{} {}", lang::t("标题：", "title:"), style::bold(cur)),
            None => println!(
                "{}",
                style::dim(lang::t(
                    "（这个会话还没有标题）",
                    "(this session has no title)"
                ))
            ),
        }
        println!(
            "{}",
            style::dim(&format!(
                "{} title <SESSION> <TITLE>   {}",
                invoked_name(),
                lang::t("（空标题 = 清除）", "(an empty title clears it)")
            ))
        );
        return Ok(());
    };
    sessions::set_title(store, &id, new)?;
    if new.trim().is_empty() {
        println!(
            "{} {}",
            style::green("✓"),
            lang::t("标题已清除", "title cleared")
        );
    } else {
        println!(
            "{} {} → {}",
            style::green("✓"),
            style::dim(&id),
            style::bold(new.trim())
        );
        println!(
            "{}",
            style::dim(lang::t(
                "sessions 表格与会话选择器会优先显示它",
                "the sessions table and the session picker lead with it"
            ))
        );
    }
    Ok(())
}

/// "just now" / "N m ago" / "N h ago" / "N d ago" / a date past ~60 days —
/// a bare day count that far stops being useful. Bilingual like the menus.
pub(crate) fn relative_age(modified: SystemTime) -> String {
    let secs = SystemTime::now()
        .duration_since(modified)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if secs < 60 {
        lang::t("刚刚", "just now").to_string()
    } else if secs < 3600 {
        format!("{} {}", secs / 60, lang::t("分钟前", "m ago"))
    } else if secs < 86400 {
        format!("{} {}", secs / 3600, lang::t("小时前", "h ago"))
    } else if secs < 60 * 86400 {
        format!("{} {}", secs / 86400, lang::t("天前", "d ago"))
    } else {
        let stamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_secs() - secs)
            .unwrap_or(0);
        civil_date(stamp)
    }
}

/// "YYYY-MM-DD" from unix seconds (Howard Hinnant's civil_from_days).
fn civil_date(epoch_secs: u64) -> String {
    let z = (epoch_secs / 86400) as i64 + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u64;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u64;
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

/// `run` — the core command: isolated runtime + codex with per-process env.
fn apply_proxy_override(
    settings: Settings,
    profile: &Profile,
    use_proxy: Option<bool>,
) -> Result<Settings> {
    launcher::effective_settings_for_profile(settings, profile, use_proxy).map_err(Into::into)
}

fn cmd_run(
    store: &ProfileStore,
    id: &str,
    workspace: Option<PathBuf>,
    use_proxy: Option<bool>,
    extra_args: &[String],
) -> Result<()> {
    let code = run_session_with_proxy(store, id, workspace, use_proxy, extra_args)?;
    std::process::exit(code);
}

/// The `run` body WITHOUT the process exit: returns the child's exit code.
pub(crate) fn run_session(
    store: &ProfileStore,
    id: &str,
    workspace: Option<PathBuf>,
    extra_args: &[String],
) -> Result<i32> {
    run_session_with_proxy(store, id, workspace, None, extra_args)
}

pub(crate) fn run_session_with_proxy(
    store: &ProfileStore,
    id: &str,
    workspace: Option<PathBuf>,
    use_proxy: Option<bool>,
    extra_args: &[String],
) -> Result<i32> {
    // 1. Find and validate the profile.
    let profile = get_profile(store, id)?;
    let errors = validation::validate_profile(&profile);
    if !errors.is_empty() {
        for e in &errors {
            eprintln!("error: {e}");
        }
        return Ok(1);
    }

    // CLI availability for the profile's engine (engine-specific wording +
    // the npm install command).
    let engine = profile.engine();
    if launcher::find_engine_binary(engine).is_err() {
        print_cli_missing(engine);
        return Ok(1);
    }

    let workspace = match workspace {
        Some(ws) => ws,
        None => std::env::current_dir()?,
    };
    if !workspace.is_dir() {
        bail!("workspace does not exist: {}", workspace.display());
    }

    // Banner — the fields known before any network or probe, so a slow
    // provider sync never leaves the terminal silent.
    println!("Profile:   {}", profile.name);
    println!("CLI:       {}", engine.value());
    println!("Base URL:  {}", profile.provider.base_url);
    println!("Model:     {}", profile.model.default);

    // 2a. Before a NEW conversation (not a resume) on the codex engine,
    // refresh the profile's model list from the provider — strict sync
    // (stale models removed, never blocks the launch). The refreshed list
    // feeds the generated model catalog, so the TUI's /model switcher
    // offers everything the server still serves.
    let resume_id = sessions::resume_session_id(extra_args);
    // Keep the Codex /model list fresh in the background so a slow or offline
    // relay never blocks launching the terminal (matches the GUI flow).
    if resume_id.is_none() && engine == Engine::Codex && !profile.is_official() {
        let store_bg = store.clone();
        let profile_bg = profile.clone();
        std::thread::spawn(move || {
            let _ = models::sync_profile_models(&store_bg, &profile_bg);
        });
    }
    agent_switch_core::cli_health::ensure_ready(engine)?;
    let mut effective_args = extra_args.to_vec();
    let resume_guard = if let Some(sid) = &resume_id {
        let (planned, takeover) = sessions::resume_arguments_with(store, sid, engine)?;
        // The reopen is not a silent mystery: say what the takeover stopped.
        if let Some(report) = takeover.filter(|r| !r.is_empty()) {
            println!(
                "{} — {}",
                style::yellow(lang::t(
                    "note: 停掉了上一个窗口残留的进程",
                    "note: stopped the stale process of a previous window",
                )),
                report.describe()
            );
        }
        if planned.first().is_some_and(|arg| arg == "attach") {
            effective_args = planned;
            None
        } else {
            Some(sessions::SessionOpenGuard::acquire(store, sid)?)
        }
    } else {
        None
    };

    // 2b. Create the isolated runtime, resolve the key.
    let settings = apply_proxy_override(Settings::load(), &profile, use_proxy)?;
    let mut runtime = runtime::create_runtime(store, &profile, &workspace)?;
    // If resuming a session whose transcript lives in an older/legacy home dir,
    // launch inside THAT home (matches GUI `resume_in_terminal`).
    if let Some(sid) = &resume_id {
        if let Ok(sess) = sessions::find_session(store, sid) {
            let same = std::fs::canonicalize(&sess.home)
                .ok()
                .zip(std::fs::canonicalize(&runtime.dir).ok())
                .is_some_and(|(a, b)| a == b);
            if sess.home.is_dir() && !same {
                if let Ok(rt) =
                    runtime::prepare_home_for_launch(&sess.home, engine, &profile, &workspace)
                {
                    runtime = rt;
                }
            }
        }
    }
    let key = launcher::resolve_api_key(&profile)?;

    println!("Workspace: {}", workspace.display());
    println!("Runtime:   {}", runtime.dir.display());
    if settings.dangerous_flag(engine).is_some() {
        println!("Bypass:    enabled (dangerous mode — no approval prompts)");
    }
    if let Some(proxy) = settings.proxy_url() {
        println!("Proxy:     {proxy}");
    }

    // 3. Spawn the CLI (stdio inherited), wait, report its exit code.
    let code = launcher::launch_in_runtime(
        &runtime,
        &profile,
        &settings,
        key,
        &workspace,
        &effective_args,
    )?;

    // 4. Opportunistic cleanup, quietly.
    let _ = runtime::cleanup(store);
    drop(resume_guard);
    Ok(code)
}

/// `login` — official-account login in the profile's isolated home
/// (`codex login` / the claude login screen). No provider vars and no key:
/// the subscription credential lands in the isolated home only.
fn cmd_login(
    store: &ProfileStore,
    id: &str,
    workspace: Option<PathBuf>,
    use_proxy: Option<bool>,
) -> Result<()> {
    let code = run_login_with_proxy(store, id, workspace, use_proxy)?;
    std::process::exit(code);
}

/// The `login` body WITHOUT the process exit — the interactive menu loops
/// back into it (see [`run_session`]); `cmd_login` exits with the code.
pub(crate) fn run_login(store: &ProfileStore, id: &str, workspace: Option<PathBuf>) -> Result<i32> {
    run_login_with_proxy(store, id, workspace, None)
}

pub(crate) fn run_login_with_proxy(
    store: &ProfileStore,
    id: &str,
    workspace: Option<PathBuf>,
    use_proxy: Option<bool>,
) -> Result<i32> {
    let profile = get_profile(store, id)?;
    let errors = validation::validate_profile(&profile);
    if !errors.is_empty() {
        for e in &errors {
            eprintln!("error: {e}");
        }
        return Ok(1);
    }
    if !profile.is_official() {
        bail!(
            "'{}' is not an 'official' profile — login is only for vendor accounts \
             (relay / self-hosted profiles use their API key instead; switch the \
             provider type to official first if you meant to log in to the vendor)",
            profile.id
        );
    }

    let engine = profile.engine();
    if launcher::find_engine_binary(engine).is_err() {
        print_cli_missing(engine);
        return Ok(1);
    }

    let workspace = match workspace {
        Some(ws) => ws,
        None => std::env::current_dir()?,
    };
    if !workspace.is_dir() {
        bail!("workspace does not exist: {}", workspace.display());
    }

    let runtime = runtime::create_runtime(store, &profile, &workspace)?;
    println!("Profile:   {}", profile.name);
    println!("CLI:       {}", engine.value());
    println!("Workspace: {}", workspace.display());
    println!("Runtime:   {}", runtime.dir.display());
    println!(
        "{} — finish the browser flow in the terminal that opens below.",
        match engine {
            Engine::Codex => "Opening Codex login",
            Engine::Claude => "Opening Claude (the login screen appears)",
        }
    );

    let settings = apply_proxy_override(Settings::load(), &profile, use_proxy)?;
    if let Some(proxy) = settings.proxy_url() {
        println!("Proxy:     {proxy}");
    }
    let code = launcher::login_in_runtime_with_settings(&runtime, &profile, &settings, &workspace)?;
    if code == 0 {
        println!(
            "{}",
            style::green(lang::t(
                "登录完成——该 profile 现在使用官方账号（无需 API Key）。",
                "Login complete — this profile now uses the official account (no key needed).",
            ))
        );
    }
    let _ = runtime::cleanup(store);
    Ok(code)
}

/// `doctor` — check codex + claude (in parallel) + config directories.
fn cmd_doctor(store: &ProfileStore) -> Result<()> {
    let mut ok_all = true;
    let (codex_probe, claude_probe) = std::thread::scope(|s| {
        let cx = s.spawn(|| {
            if agent_switch_core::launcher::find_engine_binary(Engine::Codex).is_ok() {
                Some(agent_switch_core::cli_health::ensure_ready(Engine::Codex))
            } else {
                None
            }
        });
        let cl = s.spawn(|| {
            if agent_switch_core::launcher::find_engine_binary(Engine::Claude).is_ok() {
                Some(agent_switch_core::cli_health::ensure_ready(Engine::Claude))
            } else {
                None
            }
        });
        (cx.join().unwrap_or(None), cl.join().unwrap_or(None))
    });

    match codex_probe {
        Some(Ok(v)) => {
            println!("Codex CLI: {} Found", style::green("✓"));
            println!("Codex Version: {v}");
        }
        Some(Err(error)) => {
            println!("Codex CLI: {} Found", style::green("✓"));
            println!(
                "{}",
                style::red(&format!("Codex installation unhealthy: {error}"))
            );
            ok_all = false;
        }
        None => {
            println!("Codex CLI {}.", style::red("not found"));
            println!();
            println!("Please install Codex CLI first:");
            println!("  npm install -g @openai/codex");
            ok_all = false;
        }
    }
    match claude_probe {
        Some(Ok(v)) => {
            println!();
            println!("Claude CLI: {} Found", style::green("✓"));
            println!("Claude Version: {v}");
        }
        Some(Err(error)) => {
            println!();
            println!("Claude CLI: {} Found", style::green("✓"));
            println!(
                "{}",
                style::red(&format!("Claude installation unhealthy: {error}"))
            );
            ok_all = false;
        }
        None => {
            println!();
            println!(
                "Claude CLI: {} not found (optional; required for claude profiles)",
                style::red("✗")
            );
            println!("  npm install -g @anthropic-ai/claude-code");
        }
    }
    println!();
    let profiles_dir = store.profiles_dir();
    let _ = store.ensure_runtime_root(); // migrate a 0.4.9 `runtime/` root
    let runtime_dir = store.runtime_dir();
    let name = invoked_name();
    if profiles_dir.is_dir() {
        println!(
            "Profile Directory: {} {}",
            style::green("✓"),
            profiles_dir.display()
        );
    } else {
        println!(
            "Profile Directory: {} missing (hint: run {name} init)",
            style::red("✗")
        );
        ok_all = false;
    }
    if runtime_dir.is_dir() {
        println!(
            "Runtime Directory: {} {}",
            style::green("✓"),
            runtime_dir.display()
        );
    } else {
        println!(
            "Runtime Directory: {} missing (hint: run {name} init)",
            style::red("✗")
        );
        ok_all = false;
    }
    if ok_all {
        Ok(())
    } else {
        bail!("some checks failed");
    }
}

/// `cleanup` — delete old runtime dirs via core, report how many.
fn cmd_cleanup(store: &ProfileStore) -> Result<()> {
    let deleted = runtime::cleanup(store);
    println!(
        "Deleted {} runtime director{}",
        deleted.len(),
        if deleted.len() == 1 { "y" } else { "ies" }
    );
    Ok(())
}

/// `logs` — tail the log file (same file the GUI's log viewer shows).
fn cmd_logs(lines: usize) -> Result<()> {
    let Some(path) = logging::path() else {
        println!("no log file available (the log directory could not be created)");
        return Ok(());
    };
    let recent = logging::recent_lines(lines);
    if recent.is_empty() {
        println!("log is empty: {}", path.display());
        return Ok(());
    }
    for line in recent {
        println!("{line}");
    }
    Ok(())
}

/// `settings` — print the global launch settings, or open settings.toml
/// in the editor with `--edit`.
fn cmd_settings(edit: bool) -> Result<()> {
    let path = Settings::path();
    if edit {
        let editor = current_editor();
        // Make sure the file exists so the editor does not start blank.
        let s = Settings::load();
        s.save().ok();
        let status = std::process::Command::new(&editor)
            .arg(&path)
            .status()
            .with_context(|| format!("failed to run editor {editor}"))?;
        if !status.success() {
            bail!("editor exited with status {status:?}; settings left unchanged");
        }
        // Validate the edited TOML so syntax typos don't silently revert to defaults.
        Settings::load_strict()
            .with_context(|| format!("invalid TOML in {}; please fix and retry", path.display()))?;
        println!("{}", style::green(lang::t("已保存", "saved")));
        return Ok(());
    }
    let s = Settings::load();
    println!("settings file: {}", path.display());
    println!(
        "dangerous_mode: {}",
        if s.dangerous_mode { "true" } else { "false" }
    );
    match s.proxy_url() {
        Some(url) => println!("proxy: {url}"),
        None => println!("proxy: (disabled — direct connection)"),
    }
    match s.terminal.trim() {
        "" => println!("terminal: (auto-detect)"),
        t => println!("terminal: {t}"),
    }
    match s.pool_dir.trim() {
        "" => println!("pool_dir: (default)"),
        d => println!("pool_dir: {d}"),
    }
    Ok(())
}

fn fmt_tokens_short(n: u64) -> String {
    if n >= 1_000_000_000 {
        format!("{:.2}B", n as f64 / 1e9)
    } else if n >= 1_000_000 {
        format!("{:.2}M", n as f64 / 1e6)
    } else if n >= 1_000 {
        format!("{:.1}K", n as f64 / 1e3)
    } else {
        n.to_string()
    }
}

/// `usage` — concise token usage & prompt-cache hit summary across sessions.
fn cmd_usage(store: &ProfileStore, limit: usize) -> Result<()> {
    let list = agent_switch_core::usage::list_usage(store);
    if list.is_empty() {
        println!(
            "{}",
            style::dim(lang::t(
                "暂无用量记录——先启动一个会话",
                "no usage data yet — launch a session first"
            ))
        );
        return Ok(());
    }
    let meta = sessions::load_meta(store);
    let profiles = store.list().unwrap_or_default();
    let names: std::collections::HashMap<&str, &str> = profiles
        .iter()
        .map(|p| (p.id.as_str(), p.name.as_str()))
        .collect();

    let total_prompt: u64 = list.iter().map(|u| u.total_prompt_tokens).sum();
    let total_cache: u64 = list.iter().map(|u| u.cache_read_tokens).sum();
    let total_out: u64 = list.iter().map(|u| u.output_tokens).sum();
    let total_turns: u64 = list.iter().map(|u| u.turns as u64).sum();
    let overall_hit = if total_prompt > 0 {
        (total_cache as f64 / total_prompt as f64) * 100.0
    } else {
        0.0
    };
    println!(
        "{}  {} sessions · {} turns · Prompt {} · Cache {} ({:.1}%) · Output {}",
        style::bold(lang::t("总计:", "Total:")),
        list.len(),
        total_turns,
        fmt_tokens_short(total_prompt),
        fmt_tokens_short(total_cache),
        overall_hit,
        fmt_tokens_short(total_out),
    );
    println!();
    let header = format!(
        "{}  {}  {}  {}  {}  {}  {}",
        style::pad(lang::t("会话", "SESSION"), 28),
        style::pad("CLI", 6),
        style::pad(lang::t("模型", "MODEL"), 22),
        style::pad("PROMPT", 9),
        style::pad("CACHE", 9),
        style::pad("HIT%", 6),
        "TURNS",
    );
    println!("{}", style::bold(&header));
    println!("{}", style::dim(&"-".repeat(style::width(&header))));
    for u in list.iter().take(limit.max(1)) {
        let label = meta
            .titles
            .get(&u.session_id)
            .map(String::as_str)
            .or_else(|| names.get(u.profile_id.as_str()).copied())
            .unwrap_or(&u.session_id);
        let hit_str = if u.cache_reported {
            format!("{:>5.1}%", u.cache_hit_rate * 100.0)
        } else {
            "    —".to_string()
        };
        println!(
            "{}  {}  {}  {}  {}  {}  {}",
            style::pad(&style::truncate(label, 28), 28),
            style::pad(&u.engine, 6),
            style::pad(&style::truncate(&u.model, 22), 22),
            style::pad(&fmt_tokens_short(u.total_prompt_tokens), 9),
            style::pad(&fmt_tokens_short(u.cache_read_tokens), 9),
            hit_str,
            u.turns,
        );
    }
    if list.len() > limit.max(1) {
        println!(
            "{}",
            style::dim(&format!(
                "… {} more sessions (use --limit to show more)",
                list.len() - limit.max(1)
            ))
        );
    }
    Ok(())
}

/// New-version notice on every launch (the user opted in: no forced
/// upgrade, but the notice must appear each time a newer version exists).
/// Never blocks the command: when a cached release exists the notice is
/// served from it instantly and a detached thread refreshes the cache for
/// the NEXT launch — only the very first launch (no cache at all) pays
/// the synchronous 2.5 s check. Set AGENT_SWITCH_NO_UPDATE_CHECK=1 to
/// disable it entirely.
fn maybe_print_update_notice() {
    if std::env::var_os("AGENT_SWITCH_NO_UPDATE_CHECK").is_some() {
        return;
    }
    let outcome = match update::cached_release() {
        Some(release) => {
            std::thread::spawn(|| {
                let _ = update::check(false, Duration::from_millis(2500));
            });
            update::CheckOutcome::Known {
                release,
                cached: true,
            }
        }
        None => update::check(false, Duration::from_millis(2500)),
    };
    if let update::CheckOutcome::Known { release, .. } = outcome {
        if update::is_newer(&release.tag_name) {
            let name = invoked_name();
            eprintln!(
                "{} {name} {} is available (you have {}) — run `{name} update`",
                style::yellow("note:"),
                release.version(),
                update::current_version(),
            );
            eprintln!();
        }
    }
}

/// The manual install command for this platform (shown when the release
/// ships no package matching this machine).
fn manual_install_command() -> &'static str {
    if cfg!(windows) {
        "irm https://raw.githubusercontent.com/AntyRia/agent-switch/main/scripts/install.ps1 | iex"
    } else {
        "curl -fsSL https://raw.githubusercontent.com/AntyRia/agent-switch/main/scripts/install.sh | sh"
    }
}

/// `update` — check the official releases and self-update the CLI binary
/// in place. `--check` only reports.
pub(crate) fn cmd_update(check_only: bool) -> Result<()> {
    println!("Current version: {}", update::current_version());
    // A forced check bypasses the cache: on a slow GitHub it can take a
    // few seconds — say so instead of leaving dead air (terminal only).
    if io::stderr().is_terminal() {
        eprintln!("{}", style::dim("Checking releases …"));
    }
    match update::check(true, Duration::from_secs(10)) {
        update::CheckOutcome::Unavailable => {
            bail!("could not reach the release API — check the network and retry");
        }
        update::CheckOutcome::Known { release, cached } => {
            println!(
                "Latest release:  {}{}",
                release.tag_name,
                if cached {
                    style::dim(" (cached)")
                } else {
                    String::new()
                }
            );
            if !update::is_newer(&release.tag_name) {
                println!(
                    "{}",
                    style::green(lang::t("已是最新版本。", "Already up to date."))
                );
                return Ok(());
            }
            if check_only {
                println!(
                    "{}",
                    style::yellow(lang::t("有可用更新。", "Update available."))
                );
                return Ok(());
            }
            struct TempDirGuard(PathBuf);
            impl Drop for TempDirGuard {
                fn drop(&mut self) {
                    let _ = std::fs::remove_dir_all(&self.0);
                }
            }
            let dir_guard = TempDirGuard(
                std::env::temp_dir().join(format!("agent-switch-update-{}", uuid::Uuid::new_v4())),
            );
            let dir = &dir_guard.0;
            std::fs::create_dir_all(dir)?;

            // Download + verify, with ONE self-healing retry: a checksum
            // mismatch right after a forced check almost always means the
            // release was re-uploaded (a re-run replaced the assets or the
            // sums file) between the check and this download. Re-check
            // once; if the release moved on, fetch the newer package
            // instead of failing on a stale one. (v0.4.21 shipped a stale
            // SHA256SUMS.txt and the update died here with "checksum
            // mismatch".)
            let mut release = release;
            let mut retries_left = 1usize;
            let zip_path;
            loop {
                let asset =
                    update::asset_for(&release, update::PackageKind::Cli).ok_or_else(|| {
                        anyhow::anyhow!(
                            "no CLI package for this platform in {} — install manually:\n  {}",
                            release.tag_name,
                            manual_install_command()
                        )
                    })?;
                let zp = dir.join(&asset.name);
                eprintln!("Downloading {} ...", asset.name);
                let mut progress = ProgressReporter::new();
                let downloaded =
                    update::download(&asset.browser_download_url, &zp, |done, total| {
                        progress.tick(done, total)
                    });
                // End the progress line whether the download succeeded or
                // not — an error must never glue itself onto a half-drawn bar.
                eprintln!();
                downloaded?;

                match update::verify_against_sums_strict(&release, &asset.name, &zp) {
                    Ok(digest) => {
                        eprintln!(
                            "{} {}",
                            style::green("SHA-256 verified:"),
                            style::dim(&digest)
                        );
                        zip_path = zp;
                        break;
                    }
                    Err(e) => {
                        if retries_left == 0 {
                            return Err(e.into());
                        }
                        retries_left -= 1;
                        eprintln!(
                            "{}",
                            style::yellow(lang::t(
                                "校验和不符——发布包可能刚被替换，重新检查并重试 …",
                                "checksum mismatch — the release may have been re-uploaded; re-checking and retrying …",
                            ))
                        );
                        match update::check(true, Duration::from_secs(10)) {
                            update::CheckOutcome::Known { release: fresh, .. } => {
                                release = fresh;
                            }
                            update::CheckOutcome::Unavailable => return Err(e.into()),
                        }
                    }
                }
            }

            // Both shims are the same program under different argv[0]s and
            // the package carries both. install_pair gives each entry its
            // OWN slot next to the running binary, so updating through the
            // alias still refreshes the long name (v0.4.23 aimed the main
            // entry at the alias file and died on the ".old" collision,
            // leaving the long name one version behind).
            let current =
                std::env::current_exe().context("cannot determine the current binary path")?;
            let alias_current = current.with_file_name(update::cli_alias_name());
            let alias_existed = alias_current.exists();
            let alias_updated = update::install_pair(&zip_path, &current)
                .context("installing the binaries failed")?;
            drop(dir_guard);

            // The first line names the MAIN slot explicitly: when the
            // update runs through the alias, `current` IS the alias file
            // and both lines would print the same path, never mentioning
            // the long name that just got refreshed next to it.
            let main_path = current
                .parent()
                .map(|d| d.join(update::main_binary_name()))
                .unwrap_or_else(|| current.clone());
            println!(
                "{} {} → {}",
                style::green(lang::t("已更新", "Updated")),
                main_path.display(),
                release.version()
            );
            if alias_updated {
                println!(
                    "{} {}",
                    if alias_existed {
                        lang::t("别名已更新", "Alias updated")
                    } else {
                        lang::t("别名已安装", "Alias installed")
                    },
                    alias_current.display()
                );
            }
            #[cfg(windows)]
            println!("(the previous binary is cleaned up on the next start)");
            Ok(())
        }
    }
}

/// One throttled progress line for the update download: a bar on a
/// terminal, a plain per-10% line when piped (a log file keeps no control
/// characters). Redraws are capped at one per 150 ms so a fast link does
/// not flicker conhost.
struct ProgressReporter {
    tty: bool,
    last_draw: Option<Instant>,
    logged_step: u64,
}

impl ProgressReporter {
    fn new() -> Self {
        Self {
            tty: io::stderr().is_terminal(),
            last_draw: None,
            logged_step: 0,
        }
    }
    fn tick(&mut self, done: u64, total: u64) {
        if total == 0 {
            // No Content-Length: a plain byte counter, throttled.
            if self.recent_draw(Duration::from_millis(500)) {
                return;
            }
            eprint!("\r  {} downloaded", human_bytes(done));
            return;
        }
        let pct = ((done.saturating_mul(100)) / total).min(100);
        if self.tty {
            if self.recent_draw(Duration::from_millis(150)) {
                return;
            }
            const WIDTH: usize = 24;
            let filled = (pct as usize * WIDTH) / 100;
            let bar = "#".repeat(filled) + &"-".repeat(WIDTH - filled);
            eprint!(
                "\r  {} {pct:>3}%  {} / {}",
                style::green(&format!("[{bar}]")),
                human_bytes(done),
                human_bytes(total)
            );
        } else if pct / 10 > self.logged_step {
            self.logged_step = pct / 10;
            eprintln!(
                "  {pct:>3}%  {} / {}",
                human_bytes(done),
                human_bytes(total)
            );
        }
    }
    /// True when the last redraw is younger than `min_gap` (and records
    /// this one otherwise).
    fn recent_draw(&mut self, min_gap: Duration) -> bool {
        let now = Instant::now();
        if let Some(last) = self.last_draw {
            if now.duration_since(last) < min_gap {
                return true;
            }
        }
        self.last_draw = Some(now);
        false
    }
}

/// "1.2 KiB" / "3.4 MiB" / "1.1 GiB" — one decimal, binary units.
fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}
