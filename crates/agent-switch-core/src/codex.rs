use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::profile::Profile;

/// Standard Codex agent instructions — the `base_instructions` shared by
/// every model in Codex 0.148's built-in catalog. Custom model-catalog
/// entries REQUIRE this field (Codex rejects the file when it is missing),
/// so profiles reuse the stock template.
const STANDARD_BASE_INSTRUCTIONS: &str = include_str!("codex_prompt.txt");

/// Context window (tokens) used when the profile does not set one — the
/// same window Codex falls back to for unknown models.
const DEFAULT_CONTEXT_WINDOW: u32 = 272_000;

/// Reasoning-effort values a profile may pin through `[model] effort`.
const EFFORT_LADDER: [&str; 8] = [
    "none",
    "low",
    "medium",
    "high",
    "xhigh",
    "persistent",
    "max",
    "ultra",
];

/// One reasoning level exactly as Codex's own model catalog describes it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogReasoningLevel {
    pub effort: String,
    #[serde(default)]
    pub description: String,
}

/// One entry of `codex debug models` (only the fields Agent Switch uses).
#[derive(Debug, Clone, Deserialize)]
pub struct CatalogModel {
    pub slug: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub context_window: Option<u32>,
    #[serde(default)]
    pub max_context_window: Option<u32>,
    #[serde(default)]
    pub effective_context_window_percent: Option<u32>,
    #[serde(default)]
    pub default_reasoning_level: Option<String>,
    #[serde(default)]
    pub supported_reasoning_levels: Vec<CatalogReasoningLevel>,
    #[serde(default)]
    pub multi_agent_reasoning_effort: Option<String>,
    #[serde(default)]
    pub multi_agent_version: Option<String>,
    #[serde(default)]
    pub visibility: Option<String>,
    #[serde(default)]
    pub priority: Option<i32>,
}

/// The CLI's raw model catalog, read once per process from
/// `codex debug models`. This is the authoritative source for per-model
/// reasoning levels (including `persistent`), context windows and defaults;
/// guessing them from an API probe is how the editor previously offered the
/// wrong ladder.
static CLI_CATALOG: OnceLock<Option<Vec<CatalogModel>>> = OnceLock::new();

pub fn cli_catalog() -> Option<&'static [CatalogModel]> {
    CLI_CATALOG.get_or_init(load_cli_catalog).as_deref()
}

fn load_cli_catalog() -> Option<Vec<CatalogModel>> {
    // Unit tests must stay offline and independent of the installed CLI.
    if cfg!(test) {
        return None;
    }
    let binary = crate::cli_manager::binary_for(crate::engine::Engine::Codex, None).ok()?;
    // An empty CODEX_HOME makes `debug models` dump the CLI's built-in
    // catalog instead of whatever config the caller's environment carries.
    let home = crate::profile_store::config_root().join("cli-catalog-home");
    let _ = std::fs::create_dir_all(&home);
    let mut command = crate::cli_health::command(&binary);
    command
        .env("CODEX_HOME", &home)
        .args(["debug", "models"]);
    let output = crate::cli_health::output(command, Duration::from_secs(30)).ok()?;
    parse_debug_models_json(&output)
}

/// Parse the JSON payload printed by `codex debug models`.
fn parse_debug_models_json(output: &str) -> Option<Vec<CatalogModel>> {
    let start = output.find('{')?;
    let value: serde_json::Value = serde_json::from_str(&output[start..]).ok()?;
    let models = value.get("models")?.as_array()?;
    let parsed: Vec<CatalogModel> = models
        .iter()
        .filter_map(|model| serde_json::from_value(model.clone()).ok())
        .collect();
    if parsed.is_empty() {
        None
    } else {
        Some(parsed)
    }
}

/// Extract visible, non-internal model slugs from a Codex catalog in priority
/// order (lowest `priority` first), deduplicated.
pub fn visible_catalog_slugs(models: &[CatalogModel]) -> Vec<String> {
    let mut ranked: Vec<(i32, usize, &str)> = models
        .iter()
        .enumerate()
        .filter(|(_, m)| {
            let slug = m.slug.trim();
            if slug.is_empty() || slug.starts_with("codex-auto-") {
                return false;
            }
            !m.visibility
                .as_deref()
                .is_some_and(|v| v.eq_ignore_ascii_case("hide"))
        })
        .map(|(idx, m)| (m.priority.unwrap_or(i32::MAX), idx, m.slug.trim()))
        .collect();
    ranked.sort_by_key(|(prio, idx, _)| (*prio, *idx));
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::with_capacity(ranked.len());
    for (_, _, slug) in ranked {
        if seen.insert(slug) {
            out.push(slug.to_string());
        }
    }
    out
}

/// Load official Codex models using a clean, catalog-free temporary `CODEX_HOME`
/// seeded ONLY with `auth.json` (so the profile's own `model-catalog.json`
/// override never hides upstream/built-in models) and routed through the
/// configured proxy. Falls back to the installed CLI's built-in catalog when
/// the live account query yields nothing.
pub fn official_models_for_home(
    codex_home: Option<&Path>,
    settings: &crate::settings::Settings,
) -> (Vec<String>, bool) {
    if cfg!(test) {
        return (Vec::new(), false);
    }
    if let Some(home) = codex_home {
        let auth_src = home.join("auth.json");
        if auth_src.is_file() {
            if let Ok(binary) = crate::cli_manager::binary_for(crate::engine::Engine::Codex, None) {
                let temp = std::env::temp_dir().join(format!(
                    "as-codex-models-{}-{}",
                    std::process::id(),
                    uuid::Uuid::new_v4()
                ));
                if std::fs::create_dir_all(&temp).is_ok() {
                    let copied = std::fs::copy(&auth_src, temp.join("auth.json")).is_ok();
                    let fetched = if copied {
                        let mut command = crate::cli_health::command(&binary);
                        command
                            .env("CODEX_HOME", &temp)
                            .args(["debug", "models"]);
                        for (k, v) in crate::launcher::proxy_env_pairs(settings) {
                            command.env(k, v);
                        }
                        crate::cli_health::output(command, Duration::from_secs(30))
                            .ok()
                            .and_then(|out| parse_debug_models_json(&out))
                            .map(|models| visible_catalog_slugs(&models))
                            .unwrap_or_default()
                    } else {
                        Vec::new()
                    };
                    let _ = std::fs::remove_dir_all(&temp);
                    if !fetched.is_empty() {
                        return (fetched, true);
                    }
                }
            }
        }
    }
    let fallback = cli_catalog()
        .map(visible_catalog_slugs)
        .unwrap_or_default();
    (fallback, false)
}

/// The CLI's entry for `model`, matched case-insensitively.
pub fn catalog_model(model: &str) -> Option<&'static CatalogModel> {
    let wanted = model.trim();
    cli_catalog()?
        .iter()
        .find(|entry| entry.slug.eq_ignore_ascii_case(wanted))
}

/// Fallback ladder for models the CLI does not know: the stock GPT ladder
/// (including `persistent`, which current Codex exposes).
fn fallback_reasoning_levels() -> Vec<CatalogReasoningLevel> {
    [
        ("low", "Fast responses with lighter reasoning"),
        (
            "medium",
            "Balances speed and reasoning depth for everyday tasks",
        ),
        ("high", "Greater reasoning depth for complex problems"),
        ("xhigh", "Extra high reasoning depth for complex problems"),
        ("persistent", "Keep working on long-running tasks"),
        ("max", "Maximum reasoning depth for the hardest problems"),
        (
            "ultra",
            "Maximum reasoning with automatic task delegation",
        ),
    ]
    .into_iter()
    .map(|(effort, description)| CatalogReasoningLevel {
        effort: effort.to_string(),
        description: description.to_string(),
    })
    .collect()
}

/// The `model_reasoning_effort = "..."` line for a profile that pins an
/// effort, or an empty string when it does not (or pins an unknown value).
fn effort_config_line(effort: Option<&str>) -> String {
    match effort.map(str::trim).filter(|e| EFFORT_LADDER.contains(e)) {
        Some(e) => format!(
            "model_reasoning_effort = {}\n",
            toml::Value::String(e.to_string())
        ),
        None => String::new(),
    }
}

/// Render the isolated Codex `config.toml` for a profile.
/// The API key is NEVER written here — it is injected per process at launch.
///
/// `catalog_path` is the absolute path of the model-catalog JSON (written
/// next to this file by `create_runtime`). Top-level keys must precede any
/// `[table]` header — TOML would otherwise file them under the table.
///
/// On Windows, `[windows] sandbox = "unelevated"` is pinned: without it,
/// Codex shows an interactive "Set up the Codex agent sandbox" prompt at
/// EVERY launch (the level is read from this config on each start, and the
/// "default" option requires Administrator permissions). The unelevated
/// restricted-token sandbox is the only mode that works for unattended
/// launches from the GUI/CLI.
pub fn generate_codex_config(p: &Profile, catalog_path: &Path) -> String {
    let q = |s: &str| toml::Value::String(s.to_string()).to_string();
    // The generated catalog's default level is `none`, which some relays
    // reject outright (GPT-6.2 accepts low..max only — the request fails
    // with `reasoning.effort: none is not supported`). A profile-level
    // `[model] effort` therefore seeds the config; the TUI picker's own
    // choice still wins, see `with_model_reasoning_effort`.
    let effort = effort_config_line(p.model.effort.as_deref());
    if p.is_official() {
        // Official (OpenAI) direct connection: use Codex's BUILT-IN
        // `openai` provider — no `model_provider` override, no
        // [model_providers.*] table, no base_url. Credentials come from
        // the per-process OPENAI_API_KEY (when the profile carries one) or
        // the subscription login stored in the isolated home; pin the file
        // store so that login never leaks into the OS keyring (a keyring
        // entry is machine-wide and would be shared across profiles).
        let windows_section = if cfg!(target_os = "windows") {
            "\n[windows]\n# Pin the Windows sandbox mode so Codex does not show an interactive\n# sandbox-setup prompt at every launch.\nsandbox = \"unelevated\"\n"
        } else {
            ""
        };
        return format!(
            "model = {}\n{effort}model_catalog_json = {}\n# The startup update check pops a blocking dialog whose DEFAULT action is\n# `npm install -g @openai/codex` — wrong for a profile-managed runtime.\ncheck_for_update_on_startup = false\n# Store `codex login` credentials in this isolated home (file), not the OS\n# keyring: a keyring entry is machine-wide and would leak across profiles.\ncli_auth_credentials_store = \"file\"\n\n[features]\nplugins = false\n{windows_section}",
            q(&p.model.default),
            q(catalog_path.to_string_lossy().as_ref()),
        );
    }
    let name = &p.codex.provider_name;
    // Codex >= 0.148 removed `wire_api = "chat"` support entirely; every
    // provider type must use the Responses wire API.
    let windows_section = if cfg!(target_os = "windows") {
        "\n[windows]\n# Pin the Windows sandbox mode so Codex does not show an interactive\n# sandbox-setup prompt at every launch. \"unelevated\" (restricted-token\n# sandbox) needs no Administrator permissions — required for launches\n# from the GUI/CLI.\nsandbox = \"unelevated\"\n"
    } else {
        ""
    };
    format!(
        "model = {}\n{effort}model_provider = {}\nmodel_catalog_json = {}\n# The startup update check pops a blocking dialog whose DEFAULT action is\n# `npm install -g @openai/codex` (upgrades the user's global install) —\n# wrong for a profile-managed runtime, where the user controls the Codex\n# install themselves. Version stays visible via `agent-switch doctor`.\ncheck_for_update_on_startup = false\n\n[features]\n# The curated-plugin sync (a 5k-file OpenAI GitHub repo, fetched at every\n# startup) is useless without a ChatGPT login and is a known flaky point\n# on restricted networks — disable it for third-party profiles.\nplugins = false\n\n[model_providers.{name}]\nname = {}\nbase_url = {}\nenv_key = \"OPENAI_API_KEY\"\nwire_api = \"responses\"\n{windows_section}",
        q(&p.model.default),
        q(name),
        q(catalog_path.to_string_lossy().as_ref()),
        q(&p.name),
        q(&p.provider.base_url),
    )
}

/// Mirror of codex's `project_trust_key` (config crate): the
/// canonicalized path as the `[projects]` trust-map key, lowercased on
/// Windows (the trust lookup is case-insensitive there).
fn project_trust_key(path: &Path) -> String {
    let lower = |s: String| {
        if cfg!(target_os = "windows") {
            s.to_ascii_lowercase()
        } else {
            s
        }
    };
    match std::fs::canonicalize(path) {
        Ok(c) => lower(c.to_string_lossy().into_owned()),
        Err(_) => lower(path.to_string_lossy().into_owned()),
    }
}

/// Append Codex's per-directory trust state (the `[projects]` table) to
/// the freshly generated config.
///
/// Codex persists trust answers into this very `config.toml`
/// (`[projects."<key>"] trust_level = "trusted"`); the every-launch
/// rewrite would wipe them and re-ask the trust prompt on every start.
/// So the rewrite:
/// - carries over the entries Codex wrote in earlier launches, and
/// - marks the launch workspace as trusted — the same per-launch
///   workspace seeding the Claude path does (`seed_claude_home`): the
///   user explicitly launched this profile in this directory.
pub fn with_project_trust(config: String, existing: Option<&str>, workspace: &Path) -> String {
    let mut projects: toml::map::Map<String, toml::Value> = toml::map::Map::new();
    if let Some(raw) = existing {
        if let Ok(doc) = raw.parse::<toml::Value>() {
            if let Some(t) = doc.get("projects").and_then(|v| v.as_table()) {
                for (k, v) in t {
                    projects.insert(k.clone(), v.clone());
                }
            }
        }
    }
    let entry = toml::map::Map::from_iter([(
        "trust_level".to_string(),
        toml::Value::String("trusted".to_string()),
    )]);
    projects.insert(project_trust_key(workspace), toml::Value::Table(entry));
    let mut root = toml::map::Map::new();
    root.insert("projects".to_string(), toml::Value::Table(projects));
    match toml::to_string(&toml::Value::Table(root)) {
        Ok(section) => format!("{config}\n{section}"),
        // Unreachable for this shape; never block the launch on it.
        Err(_) => config,
    }
}

/// Carry Codex's persisted model reasoning-effort selection over the
/// every-launch config rewrite.
///
/// When the user picks an effort (model strength) in the TUI, Codex
/// writes `model_reasoning_effort` into `config.toml` next to the
/// `[projects]` trust table. The rewrite regenerates only the
/// profile-owned keys, so without this the user's choice would be
/// silently reverted on the next launch. Only values the generated
/// catalog's ladder offers are carried — a stale or future key (e.g.
/// `default`) is dropped so it can never make Codex fail to parse the
/// config.
///
/// The picker choice REPLACES a profile-pinned default rather than being
/// appended: two `model_reasoning_effort` keys in one TOML document would
/// make Codex reject the whole file.
pub fn with_model_reasoning_effort(config: String, existing: Option<&str>) -> String {
    let Some(value) = existing
        .and_then(|raw| raw.parse::<toml::Value>().ok())
        .and_then(|doc| {
            doc.get("model_reasoning_effort")?
                .as_str()
                .map(str::to_string)
        })
    else {
        return config;
    };
    if !EFFORT_LADDER.contains(&value.as_str()) {
        return config;
    }
    let line = format!("model_reasoning_effort = {}", toml::Value::String(value));
    // Top-level keys must precede the first [table] header.
    let mut out: Vec<String> = Vec::new();
    let mut written = false;
    for l in config.lines() {
        if l.trim_start().starts_with("model_reasoning_effort") {
            if !written {
                out.push(line.clone());
                written = true;
            }
            continue;
        }
        if !written && l.starts_with('[') {
            out.push(line.clone());
            written = true;
        }
        out.push(l.to_string());
    }
    if !written {
        out.push(line);
    }
    let mut s = out.join("\n");
    if config.ends_with('\n') {
        s.push('\n');
    }
    s
}

/// Every model id the profile declares: the default model first, then the
/// profile's `models` list (deduplicated, order preserved). The catalog
/// may still drop `codex-auto-*` ids (see `render_model_catalog`).
pub fn profile_model_ids(p: &Profile) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let default = p.model.default.trim();
    if !default.is_empty() {
        out.push(default.to_string());
    }
    for m in &p.model.models {
        let m = m.trim();
        if !m.is_empty() && !out.iter().any(|x| x == m) {
            out.push(m.to_string());
        }
    }
    out
}

/// Render the profile's Codex model-catalog JSON (the file pointed to by
/// `model_catalog_json`) — one entry per known model (see
/// `profile_model_ids`).
///
/// A `model_catalog_json` file REPLACES Codex's built-in model list
/// (verified on 0.148: only the file's entries remain in the merged
/// catalog). The catalog therefore both
/// (a) gives every profile model real metadata — correct context window,
///     no reasoning params — eliminating the "Model metadata ... not
///     found. Defaulting to fallback metadata" warning,
/// (b) removes the built-in OpenAI models, so the TUI stops pushing their
///     marketing tips (the GPT-5.6 Sol `availability_nux`) at a
///     third-party profile, and
/// (c) makes the TUI's /model switcher offer all of the profile's models.
///
/// Two picker behaviors are deliberately shaped here (verified against
/// the codex 0.148 TUI source, `chatwidget/model_popups.rs`):
/// - ids starting with `codex-auto-` are DROPPED from the catalog: with
///   even one such model present, the TUI treats them as built-in "auto
///   modes" and turns /model into a two-tier menu (auto modes + an
///   "All models" indirection) instead of one flat list. Relays serve
///   such ids (e.g. `codex-auto-review`) although they have no meaning
///   for a third-party profile.
/// - every entry carries the full reasoning-level set
///   (none + the standard GPT ladder low → ultra, with the stock
///   descriptions): the TUI's /model picker shows the model's
///   supported efforts and opens a reasoning sub-popup after the model
///   choice, so the user can pick the model strength. With exactly one
///   level the picker offers nothing to choose (and with an empty list
///   it re-opens the sub-popup on every selection, so the picker
///   appears stuck — the model is actually changed behind it).
///   `default_reasoning_level` stays `none`: a relay that does not
///   speak the `reasoning` parameter keeps working, and the user's
///   explicit choice (persisted by Codex into `config.toml`) is
///   honoured and carried over — see `with_model_reasoning_effort`.
///
/// Entry schema notes (empirically verified against codex 0.148):
/// - `base_instructions` is REQUIRED (a string) — missing/null aborts
///   the whole file with "expected string or map".
/// - `web_search_tool_type` must be a non-null enum value ("text").
/// - `tool_mode` / `use_responses_lite` stay null/false: the built-in
///   GPT-5.6 entries use code-mode values that would change the tool
///   protocol on third-party servers.
pub fn render_model_catalog(p: &Profile) -> String {
    let entries: Vec<serde_json::Value> = profile_model_ids(p)
        .iter()
        .filter(|m| !m.starts_with("codex-auto-"))
        .map(|model| {
            let cli = catalog_model(model);
            let window = p
                .model
                .context_window
                .or_else(|| cli.and_then(|c| c.max_context_window))
                .or_else(|| cli.and_then(|c| c.context_window))
                .unwrap_or(DEFAULT_CONTEXT_WINDOW);
            let max_window = cli.and_then(|c| c.max_context_window).unwrap_or(window);
            let default_level = cli
                .and_then(|c| c.default_reasoning_level.clone())
                .unwrap_or_else(|| "low".to_string());
            let levels = cli
                .map(|c| c.supported_reasoning_levels.clone())
                .filter(|levels| !levels.is_empty())
                .unwrap_or_else(fallback_reasoning_levels);
            let effective_percent = cli
                .and_then(|c| c.effective_context_window_percent)
                .unwrap_or(95);
            let display_name = cli
                .and_then(|c| c.display_name.clone())
                .unwrap_or_else(|| model.clone());
            let description = cli
                .and_then(|c| c.description.clone())
                .unwrap_or_else(|| "Profile model managed by Agent Switch.".to_string());
            let multi_agent_effort = cli.and_then(|c| c.multi_agent_reasoning_effort.clone());
            let multi_agent_version = cli.and_then(|c| c.multi_agent_version.clone());
            serde_json::json!({
                "slug": model,
                "display_name": display_name,
                "description": description,
                "base_instructions": STANDARD_BASE_INSTRUCTIONS,
                "default_reasoning_level": default_level,
                "supported_reasoning_levels": levels,
                "shell_type": "shell_command",
                "visibility": "list",
                "supported_in_api": true,
                "priority": 50,
                "additional_speed_tiers": [],
                "service_tiers": [],
                "availability_nux": null,
                "upgrade": null,
                "model_messages": null,
                "include_skills_usage_instructions": false,
                "include_plugin_usage_instructions": false,
                "include_apps_usage_instructions": false,
                "default_reasoning_summary": "none",
                "support_verbosity": false,
                "default_verbosity": "low",
                "apply_patch_tool_type": "freeform",
                "web_search_tool_type": "text",
                "truncation_policy": { "mode": "tokens", "limit": 10000 },
                "supports_image_detail_original": false,
                "context_window": window,
                "max_context_window": max_window,
                "comp_hash": null,
                "effective_context_window_percent": effective_percent,
                "experimental_supported_tools": [],
                "input_modalities": ["text"],
                "supports_search_tool": false,
                "use_responses_lite": false,
                "node_repl_auto_review_required": false,
                "node_repl_disabled": false,
                "tool_mode": null,
                "multi_agent_version": multi_agent_version,
                "multi_agent_reasoning_effort": multi_agent_effort,
                "prefer_websockets": false,
                "auto_review_model_override": null,
                "auto_compact_token_limit": p.model.auto_compact_window,
                "supports_reasoning_summaries": false
            })
        })
        .collect();
    // A concrete serde_json::Value always serializes; this cannot fail.
    serde_json::to_string(&serde_json::json!({ "models": entries }))
        .expect("serializing a json! Value cannot fail")
}

/// Locate the codex executable (process PATH, then well-known install
/// locations, then the login shell's PATH — see `resolve`).
pub fn find_codex() -> Result<PathBuf> {
    crate::resolve::resolve_binary("codex").ok_or(Error::CodexNotFound)
}

/// Windows cannot exec .cmd/.bat directly — they need a cmd.exe wrapper.
pub fn needs_cmd_wrap(path: &Path) -> bool {
    cfg!(windows)
        && path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| {
                let e = e.to_ascii_lowercase();
                e == "cmd" || e == "bat"
            })
            .unwrap_or(false)
}

/// `codex --version` from the managed snapshot when one exists, otherwise
/// the live install. Deliberately non-adopting: the About/status probe must
/// stay cheap at app startup (the first profile launch adopts the snapshot).
pub fn codex_version() -> Option<String> {
    let path = crate::cli_manager::current(crate::engine::Engine::Codex)
        .or_else(|| find_codex().ok())?;
    crate::cli_health::version(crate::engine::Engine::Codex, &path).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::{CodexConfig, ModelConfig, ProviderConfig};

    fn sample() -> Profile {
        Profile {
            id: "relay-a".into(),
            name: "GPT Relay A".into(),
            description: "Primary cloud relay".into(),
            provider: ProviderConfig {
                provider_type: "openai-compatible".into(),
                base_url: "https://example.com/v1".into(),
                api_key: Some("sk-super-secret-key-123".into()),
                api_key_env: None,
                ca_cert: None,
                auth_mode: None,
                use_proxy: false,
            },
            model: ModelConfig {
                default: "gpt-5.6".into(),
                effort: None,
                context_window: None,
                max_output_tokens: None,
                auto_compact_window: None,
                models: Vec::new(),
            },
            codex: CodexConfig {
                provider_name: "relay-a".into(),
            },
            cli: String::new(),
        }
    }

    #[test]
    fn config_shape_is_correct() {
        let cfg = generate_codex_config(
            &sample(),
            Path::new("/rt/relay-a/.codex/model-catalog.json"),
        );
        assert!(cfg.contains("model = \"gpt-5.6\""));
        assert!(cfg.contains("model_provider = \"relay-a\""));
        assert!(cfg.contains("[model_providers.relay-a]"));
        assert!(cfg.contains("name = \"GPT Relay A\""));
        assert!(cfg.contains("base_url = \"https://example.com/v1\""));
        assert!(cfg.contains("env_key = \"OPENAI_API_KEY\""));
        assert!(cfg.contains("wire_api = \"responses\""));
        // The catalog pointer must be a TOP-LEVEL key: if it lands after a
        // [table] header, TOML files it under that table and Codex ignores
        // it silently (verified against codex 0.148).
        let catalog_line = cfg
            .lines()
            .position(|l| l.starts_with("model_catalog_json = "))
            .unwrap();
        let first_table = cfg.lines().position(|l| l.starts_with('[')).unwrap();
        assert!(catalog_line < first_table);
        assert!(cfg.contains("model_catalog_json = \"/rt/relay-a/.codex/model-catalog.json\""));
        // The curated-plugin sync is disabled for third-party profiles.
        assert!(cfg.contains("[features]"));
        assert!(cfg.contains("plugins = false"));
    }

    #[test]
    fn config_never_contains_the_api_key() {
        let cfg = generate_codex_config(
            &sample(),
            Path::new("/rt/relay-a/.codex/model-catalog.json"),
        );
        assert!(!cfg.contains("sk-super-secret-key-123"));
    }

    #[test]
    fn all_provider_types_use_responses_wire_api() {
        // The sample is openai-compatible; also check the openai type.
        let cfg = generate_codex_config(&sample(), Path::new("/rt/x/model-catalog.json"));
        assert!(cfg.contains("wire_api = \"responses\""));
        assert!(!cfg.contains("wire_api = \"chat\""));
        let mut p = sample();
        p.provider.provider_type = "openai".into();
        let cfg = generate_codex_config(&p, Path::new("/rt/x/model-catalog.json"));
        assert!(cfg.contains("wire_api = \"responses\""));
    }

    #[test]
    fn official_config_uses_builtin_provider_and_file_credentials() {
        let mut p = sample();
        p.provider.provider_type = "official".into();
        let cfg = generate_codex_config(&p, Path::new("/rt/relay-a/.codex/model-catalog.json"));
        // No custom provider: the built-in `openai` provider (no
        // model_provider line, no [model_providers.*] table, no base_url).
        assert!(!cfg.contains("model_provider"));
        assert!(!cfg.contains("[model_providers."));
        assert!(!cfg.contains("base_url"));
        // Login credentials stay in the isolated home, never the keyring.
        assert!(cfg.contains("cli_auth_credentials_store = \"file\""));
        // The catalog + model are still wired up.
        assert!(cfg.contains("model = \"gpt-5.6\""));
        assert!(cfg.contains("model_catalog_json = \"/rt/relay-a/.codex/model-catalog.json\""));
        // No key on disk, ever.
        assert!(!cfg.contains("sk-super-secret-key-123"));
    }

    #[test]
    fn startup_update_check_is_disabled() {
        let cfg = generate_codex_config(&sample(), Path::new("/rt/x/model-catalog.json"));
        // The startup update dialog's default action upgrades the user's
        // GLOBAL codex install — never acceptable from a profile launch.
        assert!(cfg.contains("check_for_update_on_startup = false"));
    }

    #[test]
    fn project_trust_preserves_existing_and_marks_workspace() {
        let ws = std::env::temp_dir().join("agent-switch-trust-test");
        let existing = r#"model = "old"
[projects."C:\\Users\\dev\\other"]
trust_level = "trusted"
"#;
        let cfg = generate_codex_config(&sample(), Path::new("/rt/x/model-catalog.json"));
        let cfg = with_project_trust(cfg, Some(existing), &ws);
        // Previous answers survive the rewrite…
        assert!(cfg.contains("[projects."));
        assert!(cfg.contains("trust_level = \"trusted\""));
        let doc: toml::Value = cfg.parse().unwrap();
        let projects = doc["projects"].as_table().unwrap();
        // …and the launch workspace is present with a trusted entry.
        assert!(projects.iter().any(|(k, v)| k != r"C:\Users\dev\other"
            && v["trust_level"] == toml::Value::String("trusted".into())));
        // The managed top-level keys still come first (TOML table order).
        assert!(cfg.starts_with("model = "));
    }

    #[test]
    fn project_trust_without_existing_config() {
        let ws = std::env::temp_dir();
        let cfg = generate_codex_config(&sample(), Path::new("/rt/x/model-catalog.json"));
        let cfg = with_project_trust(cfg, None, &ws);
        let doc: toml::Value = cfg.parse().unwrap();
        let projects = doc["projects"].as_table().unwrap();
        assert!(projects
            .iter()
            .any(|(_, v)| v["trust_level"] == toml::Value::String("trusted".into())));
    }

    #[test]
    fn effort_carryover_preserves_the_user_choice_in_toml_position() {
        let cfg = generate_codex_config(&sample(), Path::new("/rt/x/model-catalog.json"));
        let cfg = with_model_reasoning_effort(cfg, Some("model_reasoning_effort = \"high\"\n"));
        // The key stays TOP-LEVEL (before the first [table])…
        let effort_line = cfg
            .lines()
            .position(|l| l.starts_with("model_reasoning_effort = "))
            .unwrap();
        let first_table = cfg.lines().position(|l| l.starts_with('[')).unwrap();
        assert!(effort_line < first_table);
        // …and carries the user's value verbatim.
        assert!(cfg.contains("model_reasoning_effort = \"high\""));
        // The whole file still parses as TOML.
        let doc: toml::Value = cfg.parse().unwrap();
        assert_eq!(
            doc["model_reasoning_effort"],
            toml::Value::String("high".into())
        );
    }

    #[test]
    fn effort_carryover_drops_unknown_values() {
        let cfg = generate_codex_config(&sample(), Path::new("/rt/x/model-catalog.json"));
        // `default` is the TUI display for an unset effort, not a config
        // value — a stale one must not reach the file.
        let cfg = with_model_reasoning_effort(cfg, Some("model_reasoning_effort = \"default\"\n"));
        assert!(!cfg.contains("model_reasoning_effort"));
        // No existing config at all: untouched.
        let cfg = with_model_reasoning_effort(cfg, None);
        assert!(!cfg.contains("model_reasoning_effort"));
        // A parseable existing config without the key: untouched.
        let cfg = with_model_reasoning_effort(cfg, Some("model = \"gpt-6.1-sol\"\n"));
        assert!(!cfg.contains("model_reasoning_effort"));
    }

    #[test]
    fn profile_effort_pins_the_codex_config() {
        // A profile that pins an effort must send it: the catalog default
        // (`none`) is rejected by relays that only accept low..max, which
        // made every fresh GPT-6.2 session fail with
        // `reasoning.effort: none is not supported`.
        let mut p = sample();
        p.model.effort = Some("xhigh".into());
        let cfg = generate_codex_config(&p, Path::new("/rt/x/model-catalog.json"));
        let doc: toml::Value = cfg.parse().unwrap();
        assert_eq!(
            doc["model_reasoning_effort"],
            toml::Value::String("xhigh".into())
        );
        // Top-level key, before the first [table].
        let effort_line = cfg
            .lines()
            .position(|l| l.starts_with("model_reasoning_effort = "))
            .unwrap();
        let first_table = cfg.lines().position(|l| l.starts_with('[')).unwrap();
        assert!(effort_line < first_table);
        // Unknown values never reach the file.
        p.model.effort = Some("default".into());
        let cfg = generate_codex_config(&p, Path::new("/rt/x/model-catalog.json"));
        assert!(!cfg.contains("model_reasoning_effort"));
    }

    #[test]
    fn picker_choice_replaces_the_profile_effort() {
        let mut p = sample();
        p.model.effort = Some("xhigh".into());
        let cfg = generate_codex_config(&p, Path::new("/rt/x/model-catalog.json"));
        let cfg = with_model_reasoning_effort(cfg, Some("model_reasoning_effort = \"low\"\n"));
        // Exactly one key — a duplicate would make Codex reject the file.
        assert_eq!(cfg.matches("model_reasoning_effort = ").count(), 1);
        let doc: toml::Value = cfg.parse().unwrap();
        assert_eq!(
            doc["model_reasoning_effort"],
            toml::Value::String("low".into())
        );
    }

    #[test]
    fn windows_sandbox_mode_is_pinned_on_windows() {
        let cfg = generate_codex_config(&sample(), Path::new("/rt/x/model-catalog.json"));
        if cfg!(target_os = "windows") {
            // Unattended launches must not hit the interactive
            // sandbox-setup prompt (it blocks the TUI at every start).
            assert!(cfg.contains("[windows]"));
            assert!(cfg.contains("sandbox = \"unelevated\""));
        } else {
            assert!(!cfg.contains("[windows]"));
        }
    }

    #[test]
    fn catalog_covers_the_profile_model_with_stock_template() {
        let json = render_model_catalog(&sample());
        let doc: serde_json::Value = serde_json::from_str(&json).unwrap();
        let entry = &doc["models"][0];
        assert_eq!(entry["slug"], "gpt-5.6");
        assert_eq!(entry["context_window"], DEFAULT_CONTEXT_WINDOW);
        assert_eq!(entry["max_context_window"], DEFAULT_CONTEXT_WINDOW);
        // Both schema traps that make Codex reject the file silently or
        // with "expected string or map".
        assert!(entry["base_instructions"].as_str().unwrap().len() > 1000);
        assert_eq!(entry["web_search_tool_type"], "text");
        // No code-mode tooling for third-party servers.
        assert_eq!(entry["tool_mode"], serde_json::json!(null));
        assert_eq!(entry["use_responses_lite"], serde_json::json!(false));
        // The fallback catalog mirrors Codex's stock GPT ladder (including
        // `persistent`) and defaults to `low`, like the CLI's own catalog.
        assert_eq!(entry["default_reasoning_level"], "low");
        let levels = entry["supported_reasoning_levels"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| l["effort"].as_str().unwrap().to_string())
            .collect::<Vec<_>>();
        assert_eq!(
            levels,
            vec!["low", "medium", "high", "xhigh", "persistent", "max", "ultra"]
        );
    }

    #[test]
    fn catalog_drops_codex_auto_models() {
        // Relays list `codex-auto-*` ids (OpenAI "auto modes"); in the
        // TUI they turn /model into a two-tier "All models" menu, so the
        // catalog must not carry them even when the profile does.
        let mut p = sample();
        p.model.models = vec![
            "gpt-5.6-sol".into(),
            "codex-auto-review".into(),
            "codex-auto-fast".into(),
            "gpt-6".into(),
        ];
        // profile_model_ids still reports everything the profile
        // declares (the profile file is the source of truth)…
        assert_eq!(
            profile_model_ids(&p),
            vec![
                "gpt-5.6",
                "gpt-5.6-sol",
                "codex-auto-review",
                "codex-auto-fast",
                "gpt-6"
            ]
        );
        // …but the catalog drops the auto ids: the TUI shows one flat
        // list of the remaining models.
        let json = render_model_catalog(&p);
        let doc: serde_json::Value = serde_json::from_str(&json).unwrap();
        let slugs: Vec<&str> = doc["models"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["slug"].as_str().unwrap())
            .collect();
        assert_eq!(slugs, vec!["gpt-5.6", "gpt-5.6-sol", "gpt-6"]);
        assert!(!json.contains("codex-auto-"));
    }

    #[test]
    fn catalog_uses_the_profile_context_window_when_set() {
        let mut p = sample();
        p.model.context_window = Some(262_144);
        let json = render_model_catalog(&p);
        let doc: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(doc["models"][0]["context_window"], 262_144);
        assert_eq!(doc["models"][0]["max_context_window"], 262_144);
    }

    #[test]
    fn catalog_lists_every_profile_model_default_first() {
        // Relays serve models their /models endpoint never lists, so the
        // user keeps a hand-maintained `models` list; the catalog must
        // carry all of them (that is what /model offers in the TUI).
        let mut p = sample();
        p.model.models = vec![
            "gpt-5.6-sol".into(),
            "gpt-5.6".into(),   // duplicate of the default: dropped
            "  gpt-6  ".into(), // whitespace: trimmed
            "   ".into(),       // empty: dropped
        ];
        assert_eq!(
            profile_model_ids(&p),
            vec!["gpt-5.6", "gpt-5.6-sol", "gpt-6"]
        );
        let json = render_model_catalog(&p);
        let doc: serde_json::Value = serde_json::from_str(&json).unwrap();
        let slugs: Vec<&str> = doc["models"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["slug"].as_str().unwrap())
            .collect();
        assert_eq!(slugs, vec!["gpt-5.6", "gpt-5.6-sol", "gpt-6"]);
        // Every entry carries the required fields.
        for e in doc["models"].as_array().unwrap() {
            assert!(e["base_instructions"].as_str().unwrap().len() > 1000);
            assert_eq!(e["web_search_tool_type"], "text");
        }
    }

    #[test]
    fn visible_catalog_slugs_filters_hidden_and_sorts_by_priority() {
        let raw = r#"{"models":[
            {"slug":"gpt-6-sol","visibility":"list","priority":7},
            {"slug":"codex-auto-review","visibility":"list","priority":1},
            {"slug":"gpt-daybreak-hidden","visibility":"hide","priority":2},
            {"slug":"gpt-6.3-astra","visibility":"list","priority":1},
            {"slug":"gpt-6.2-sol","visibility":"list","priority":2},
            {"slug":"gpt-6.3-astra","visibility":"list","priority":9}
        ]}"#;
        let parsed = parse_debug_models_json(raw).unwrap();
        assert_eq!(
            visible_catalog_slugs(&parsed),
            vec!["gpt-6.3-astra", "gpt-6.2-sol", "gpt-6-sol"]
        );
    }
}
