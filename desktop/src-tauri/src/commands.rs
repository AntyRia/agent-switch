//! Tauri invoke handlers (Profile Manager + Launcher + Settings) and the
//! profiles file watcher. All commands follow the exact frontend<->backend
//! contract:
//!
//! - list_profiles()  -> Vec<ProfileView>
//! - get_profile(id)  -> Profile  (real api_key, "" when absent)
//! - save_profile(p)  -> { id }
//! - delete_profile(id) -> { id }
//! - test_connection({ base_url, api_key, model, engine, auth_mode,
//!     provider_type }) -> { ok, message, model_count }
//!     (provider_type "official": keyless = "login not testable here" ok;
//!      claude always uses the vendor's x-api-key header)
//! - fetch_models({ base_url, api_key, engine, auth_mode, provider_type })
//!     -> { ok, message, models: [id, ...] }
//! - launch_profile(id, workspace, useProxy?) -> { runtime_id, script_path,
//!     warning }
//!     (use_proxy: None = follow the global proxy setting, Some(true) =
//!      require a configured proxy, Some(false) = direct connection;
//!      codex: the profile's model list is auto-synced from the server
//!      first — strict replace; a sync failure / terminal fallback is
//!      surfaced via `warning`)
//! - login_profile(id) -> { runtime_id, script_path, warning }
//!     (official login: terminal with ONLY the isolated-home env)
//! - list_sessions()  -> Vec<SessionView>
//!     (session_id, engine, profile_id, profile_name, provider_type,
//!      cwd, preview, modified [unix secs], resumable, pinned, title,
//!      open)
//! - resume_session(session_id, useProxy?) -> { runtime_id, script_path,
//!     warning }
//!     (errors when the session is still open in a running terminal;
//!      use_proxy overrides the global proxy setting for this launch)
//! - get_status(force?) -> { codex_found, codex_version, claude_found,
//!     claude_version, config_dir, profiles_count, version }
//!     (the expensive CLI version probes are cached ~30 s per process;
//!      pass force=true to bypass the cache)
//! - get_settings()   -> SettingsOut
//! - save_settings(s) -> ()
//! - get_logs(lines?) -> { path, lines: [str, ...] }
//! - detect_terminals() -> Vec<{ label, bin, path }>
//!
//! Event: "profiles://changed" is emitted (debounced ~400 ms) when a
//! profile .toml file is created, modified or deleted.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

static LAUNCH_SEQ: AtomicU64 = AtomicU64::new(0);

async fn blocking<F, T>(f: F) -> Result<T, String>
where
    F: FnOnce() -> Result<T, String> + Send + 'static,
    T: Send + 'static,
{
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| format!("background task failed: {e}"))?
}

fn deserialize_maybe_string<'de, D>(deserializer: D) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Some(Option::<String>::deserialize(deserializer)?))
}

use serde::{Deserialize, Serialize};
use tauri::Emitter;

use agent_switch_core::claude;
use agent_switch_core::codex;
use agent_switch_core::engine::Engine;
use agent_switch_core::health;
use agent_switch_core::launcher;
use agent_switch_core::logging;
use agent_switch_core::profile::Profile;
use agent_switch_core::profile_store::{config_root, ProfileStore};
use agent_switch_core::resolve;
use agent_switch_core::settings::Settings;
use agent_switch_core::terminal;
use notify::Watcher;

/// View shape for list_profiles(): no secrets, key presence as a flag.
#[derive(Debug, Serialize)]
pub struct ProfileView {
    pub id: String,
    pub name: String,
    pub description: String,
    pub model: String,
    pub base_url: String,
    pub provider_type: String,
    /// "codex" or "claude" (legacy profiles normalize to "codex").
    pub cli: String,
    pub has_api_key: bool,
    /// True when an official profile has a valid subscription login stored in
    /// its isolated runtime home.
    pub official_logged_in: bool,
    /// When true, launches and session resumes for this provider always use
    /// the global configured proxy and lock per-session proxy switching.
    pub use_proxy: bool,
}

/// Full profile per contract; api_key is the real string ("" when absent).
#[derive(Debug, Serialize)]
pub struct ProfileOut {
    pub id: String,
    pub name: String,
    pub description: String,
    /// "codex" or "claude" (legacy profiles normalize to "codex").
    pub cli: String,
    pub provider: ProviderOut,
    pub model: ModelOut,
    pub codex: CodexOut,
}

#[derive(Debug, Serialize)]
pub struct ProviderOut {
    #[serde(rename = "type")]
    pub provider_type: String,
    pub base_url: String,
    pub api_key: String,
    /// Env var name holding the API key (spec §9); null when absent.
    pub api_key_env: Option<String>,
    /// Claude only: "auth_token" (Bearer) or "api_key" (x-api-key);
    /// null when unset (launch defaults to auth_token).
    pub auth_mode: Option<String>,
    /// Extra CA bundle the CLI must trust (self-hosted HTTPS); null when unset.
    pub ca_cert: Option<String>,
    /// When true, launches & resumed sessions always use the global proxy.
    pub use_proxy: bool,
}

#[derive(Debug, Serialize)]
pub struct ModelOut {
    pub default: String,
    pub effort: Option<String>,
    /// Codex only: context window in tokens (null when unset).
    pub context_window: Option<u32>,
    /// Optional output cap in tokens (null when unset) — the relay
    /// ceiling Claude Code should respect.
    pub max_output_tokens: Option<u32>,
    /// Auto-compact point in tokens (null when unset). Claude:
    /// CLAUDE_CODE_AUTO_COMPACT_WINDOW; Codex: catalog
    /// auto_compact_token_limit.
    pub auto_compact_window: Option<u32>,
    /// Every known model id for the provider (server list merged with
    /// manual entries). Written into the codex model catalog, so this is
    /// what the TUI's /model switcher offers.
    pub models: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct CodexOut {
    pub provider_name: String,
}

/// Profile input per contract (same shape as ProfileOut).
#[derive(Debug, Deserialize)]
pub struct ProfileIn {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// Absent from older frontends → defaults to codex.
    #[serde(default)]
    pub cli: String,
    pub provider: ProviderIn,
    pub model: ModelIn,
    #[serde(default)]
    pub codex: CodexIn,
}

#[derive(Debug, Deserialize)]
pub struct ProviderIn {
    #[serde(rename = "type")]
    pub provider_type: String,
    pub base_url: String,
    #[serde(default)]
    pub api_key: Option<String>,
    /// Env var name holding the API key (spec §9); must round-trip on save.
    #[serde(default)]
    pub api_key_env: Option<String>,
    /// Claude only; round-trips on save.
    #[serde(default)]
    pub auth_mode: Option<String>,
    /// Extra CA bundle the CLI must trust (self-hosted HTTPS).
    /// `None` = field omitted by a legacy frontend (preserve stored value);
    /// `Some(None)` / `Some(Some(""))` = user explicitly cleared it.
    #[serde(default, deserialize_with = "deserialize_maybe_string")]
    pub ca_cert: Option<Option<String>>,
    /// None = omitted by a legacy frontend (preserve stored value on edit).
    #[serde(default)]
    pub use_proxy: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct ModelIn {
    pub default: String,
    #[serde(default)]
    pub effort: Option<String>,
    /// Codex only: context window in tokens; absent/null when unset.
    #[serde(default)]
    pub context_window: Option<u32>,
    /// Optional output cap in tokens; absent/null when unset.
    #[serde(default)]
    pub max_output_tokens: Option<u32>,
    /// Auto-compact point in tokens; absent/null when unset.
    #[serde(default)]
    pub auto_compact_window: Option<u32>,
    /// Every known model id (absent from older frontends → empty).
    #[serde(default)]
    pub models: Vec<String>,
}

#[derive(Debug, Deserialize, Default)]
pub struct CodexIn {
    #[serde(default)]
    pub provider_name: String,
}

#[derive(Debug, Deserialize)]
pub struct TestInput {
    pub base_url: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub api_key_env: Option<String>,
    #[serde(default)]
    pub model: String,
    /// "codex" (OpenAI /models) or "claude" (Anthropic /v1/messages);
    /// absent from older frontends → codex.
    #[serde(default)]
    pub engine: String,
    #[serde(default)]
    pub auth_mode: Option<String>,
    /// "official" → vendor conventions (key optional, x-api-key header).
    #[serde(default)]
    pub provider_type: String,
    /// Extra CA bundle for a self-hosted HTTPS endpoint (private CA).
    #[serde(default)]
    pub ca_cert: Option<String>,
    /// Optional profile/draft id so keyless official profiles can inspect
    /// subscription login status in their isolated home.
    #[serde(default)]
    pub profile_id: Option<String>,
    /// When true, enforce and route through the configured global proxy.
    #[serde(default)]
    pub use_proxy: Option<bool>,
}

#[derive(Debug, Serialize)]
pub struct TestOut {
    pub ok: bool,
    pub message: String,
    pub model_count: Option<u32>,
}

/// Model-list fetch for the GIVEN fields (same shape as TestInput without
/// the model — the point is to discover model ids).
#[derive(Debug, Deserialize)]
pub struct ModelsInput {
    pub base_url: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub api_key_env: Option<String>,
    #[serde(default)]
    pub engine: String,
    #[serde(default)]
    pub auth_mode: Option<String>,
    /// "official" → the vendor's x-api-key convention is forced (claude).
    #[serde(default)]
    pub provider_type: String,
    /// Extra CA bundle for a self-hosted HTTPS endpoint (private CA).
    #[serde(default)]
    pub ca_cert: Option<String>,
    /// Optional profile/draft id so keyless official profiles can fetch
    /// models using their isolated subscription login.
    #[serde(default)]
    pub profile_id: Option<String>,
    /// When true, enforce and route through the configured global proxy.
    #[serde(default)]
    pub use_proxy: Option<bool>,
}

#[derive(Debug, Serialize)]
pub struct ModelsOut {
    pub ok: bool,
    pub message: String,
    pub models: Vec<String>,
    /// Context window in tokens when the server advertises one
    /// (vLLM's `max_model_len`); null otherwise.
    pub max_model_len: Option<u32>,
}

#[derive(Debug, Serialize)]
pub struct IdOut {
    pub id: String,
}

#[derive(Debug, Serialize)]
pub struct LaunchOut {
    pub runtime_id: String,
    pub script_path: String,
    pub warning: Option<String>,
}

/// Input for logging in to a new official profile before the editor saves
/// it. `id` is the draft id the editor will eventually persist, so the
/// isolated runtime (and its subscription credential) carries over to the
/// saved profile.
#[derive(Debug, Deserialize)]
pub struct LoginDraftIn {
    pub id: String,
    #[serde(default)]
    pub cli: String,
    #[serde(default)]
    pub model: String,
}

/// Official subscription-login status for a saved profile or unsaved draft.
#[derive(Debug, Serialize)]
pub struct OfficialLoginStatusOut {
    pub logged_in: bool,
    pub mode: Option<String>,
}

/// Final result of a background official-account OAuth login (no terminal window).
#[derive(Debug, Serialize)]
pub struct LoginOut {
    pub ok: bool,
    pub logged_in: bool,
    pub message: String,
}

/// One resumable conversation from the per-profile session pool.
#[derive(Debug, Serialize)]
pub struct SessionView {
    pub session_id: String,
    /// "codex" or "claude".
    pub engine: String,
    pub profile_id: String,
    /// Profile display name; falls back to profile_id when the profile
    /// was deleted (the session row stays, just unresumable).
    pub profile_name: String,
    /// Provider category chip ("relay" / "vllm" / …); "" when the profile
    /// no longer exists.
    pub provider_type: String,
    pub cwd: Option<String>,
    pub preview: String,
    /// CLI version recorded in the transcript (pinned for resume).
    pub cli_version: Option<String>,
    /// Last activity, unix seconds.
    pub modified: u64,
    /// True while the owning profile still exists (resume possible).
    pub resumable: bool,
    /// True when the owning profile has "use configured proxy by default" on
    /// (locks the session's direct/proxy toggle to proxy mode).
    pub profile_use_proxy: bool,
    /// Pinned by the user (floats to the top of the pool).
    pub pinned: bool,
    /// Custom display title; null when the preview is the row's label.
    pub title: Option<String>,
    /// True while a launched terminal still runs this session (the
    /// session can only be resumed again after it is closed).
    pub open: bool,
    /// closed / starting / running / background / unknown.
    pub activity: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct StatusOut {
    pub codex_found: bool,
    pub codex_version: Option<String>,
    pub claude_found: bool,
    pub claude_version: Option<String>,
    pub config_dir: String,
    pub profiles_count: u64,
    /// App version (About page).
    pub version: String,
}

/// Global launch settings (settings.toml), shared by the CLI and the GUI.
#[derive(Debug, Clone, Serialize)]
pub struct SettingsOut {
    /// Dangerous mode: launch CLIs with their bypass flags.
    pub dangerous_mode: bool,
    /// Proxy host ("" = disabled / direct connection).
    pub proxy_host: String,
    /// Proxy port (used only when proxy_host is non-empty).
    pub proxy_port: u16,
    /// Pinned terminal path ("" = auto-detect).
    pub terminal: String,
    /// Session pool root ("" = the default `<config_root>/rt`).
    pub pool_dir: String,
    /// Where the settings file lives (shown in the UI footer).
    pub path: String,
}

#[derive(Debug, Deserialize)]
pub struct SettingsIn {
    pub dangerous_mode: bool,
    #[serde(default)]
    pub proxy_host: String,
    #[serde(default)]
    pub proxy_port: u16,
    #[serde(default)]
    pub terminal: String,
    #[serde(default)]
    pub pool_dir: String,
}

/// One terminal the launcher knows how to open.
#[derive(Debug, Clone, Serialize)]
pub struct TerminalOut {
    pub label: String,
    pub bin: String,
    pub path: String,
}

/// The tail of the log file for the GUI log viewer.
#[derive(Debug, Serialize)]
pub struct LogsOut {
    /// Null before the log file could be opened.
    pub path: Option<String>,
    pub lines: Vec<String>,
}

/// Convert a stored profile into the contract `Profile` output shape.
fn profile_out(p: &Profile) -> ProfileOut {
    ProfileOut {
        id: p.id.clone(),
        name: p.name.clone(),
        description: p.description.clone(),
        cli: p.engine().value().to_string(),
        provider: ProviderOut {
            provider_type: p.provider.provider_type.clone(),
            base_url: p.provider.base_url.clone(),
            api_key: p.provider.api_key.clone().unwrap_or_default(),
            api_key_env: p.provider.api_key_env.clone().filter(|k| !k.is_empty()),
            auth_mode: p.provider.auth_mode.clone().filter(|k| !k.is_empty()),
            ca_cert: p.provider.ca_cert.clone().filter(|k| !k.trim().is_empty()),
            use_proxy: p.requires_proxy(),
        },
        model: ModelOut {
            default: p.model.default.clone(),
            effort: p.model.effort.clone(),
            context_window: p.model.context_window,
            max_output_tokens: p.model.max_output_tokens,
            auto_compact_window: p.model.auto_compact_window,
            models: p.model.models.clone(),
        },
        codex: CodexOut {
            provider_name: p.codex.provider_name.clone(),
        },
    }
}

/// Convert the contract input shape into a core Profile. An empty api_key
/// string means "absent" (stored as None); an empty cli means "codex"
/// (legacy frontends).
fn profile_in(p: ProfileIn) -> Profile {
    Profile {
        id: p.id,
        name: p.name,
        description: p.description,
        provider: agent_switch_core::profile::ProviderConfig {
            provider_type: p.provider.provider_type,
            base_url: p.provider.base_url,
            api_key: p.provider.api_key.filter(|k| !k.is_empty()),
            // Round-trip the env var name (spec §9); empty string means absent.
            api_key_env: p.provider.api_key_env.filter(|k| !k.is_empty()),
            auth_mode: p
                .provider
                .auth_mode
                .filter(|k| !k.trim().is_empty())
                .map(|k| k.trim().to_ascii_lowercase()),
            ca_cert: p
                .provider
                .ca_cert
                .flatten()
                .filter(|k| !k.trim().is_empty()),
            use_proxy: p.provider.use_proxy.unwrap_or(false),
        },
        model: agent_switch_core::profile::ModelConfig {
            default: p.model.default,
            effort: p
                .model
                .effort
                .filter(|e| !e.trim().is_empty())
                .map(|e| e.trim().to_string()),
            context_window: p.model.context_window,
            max_output_tokens: p.model.max_output_tokens,
            auto_compact_window: p.model.auto_compact_window,
            // Trim entries, drop empties and duplicates (order kept);
            // the stored profile should stay as clean as the input.
            models: {
                let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
                p.model
                    .models
                    .into_iter()
                    .map(|m| m.trim().to_string())
                    .filter(|m| !m.is_empty() && seen.insert(m.clone()))
                    .collect()
            },
        },
        codex: agent_switch_core::profile::CodexConfig {
            provider_name: p.codex.provider_name,
        },
        cli: if p.cli.trim().is_empty() {
            "codex".to_string()
        } else {
            p.cli.trim().to_ascii_lowercase()
        },
    }
}

/// All parseable profiles, sorted by id.
#[tauri::command]
pub async fn list_profiles() -> Result<Vec<ProfileView>, String> {
    blocking(|| {
        let store = ProfileStore::new();
        let profiles = store.list().map_err(|e| e.to_string())?;
        Ok(profiles
            .iter()
            .map(|p| {
                let official_logged_in = if p.is_official() {
                    agent_switch_core::runtime::official_auth_status(&store, &p.id, p.engine())
                        .logged_in
                } else {
                    false
                };
                ProfileView {
                    id: p.id.clone(),
                    name: p.name.clone(),
                    description: p.description.clone(),
                    model: p.model.default.clone(),
                    base_url: p.provider.base_url.clone(),
                    provider_type: p.provider.provider_type.clone(),
                    cli: p.engine().value().to_string(),
                    has_api_key: p
                        .provider
                        .api_key
                        .as_deref()
                        .map(|k| !k.is_empty())
                        .unwrap_or(false)
                        || p.provider
                            .api_key_env
                            .as_deref()
                            .map(|k| !k.is_empty())
                            .unwrap_or(false),
                    official_logged_in,
                    use_proxy: p.requires_proxy(),
                }
            })
            .collect())
    })
    .await
}

/// One full profile (real api_key, "" when absent).
#[tauri::command]
pub async fn get_profile(id: String) -> Result<ProfileOut, String> {
    blocking(move || {
        let p = ProfileStore::new().get(&id).map_err(|e| e.to_string())?;
        Ok(profile_out(&p))
    })
    .await
}

/// Validate and persist a profile. If the id already exists the file is
/// updated in place, otherwise a new profile is created. When `create` is
/// true (the GUI "New profile" flow) an existing id is an error instead of
/// a silent overwrite.
#[tauri::command]
pub async fn save_profile(p: ProfileIn, create: Option<bool>) -> Result<IdOut, String> {
    blocking(move || {
        let store = ProfileStore::new();
        let ca_cert_omitted = p.provider.ca_cert.is_none();
        let use_proxy_omitted = p.provider.use_proxy.is_none();
        let mut profile = profile_in(p);
        // Only preserve existing ca_cert / use_proxy when a legacy frontend
        // omitted the field entirely; an explicit value overwrites it.
        if ca_cert_omitted || use_proxy_omitted {
            if let Ok(existing) = store.get(&profile.id) {
                if ca_cert_omitted {
                    profile.provider.ca_cert = existing.provider.ca_cert;
                }
                if use_proxy_omitted {
                    profile.provider.use_proxy = existing.provider.use_proxy;
                }
            }
        }
        // Official vendor-direct providers always require the global proxy.
        if profile.is_official() {
            profile.provider.use_proxy = true;
        }
        let id = profile.id.clone();
        ProfileStore::validate_id(&id).map_err(|e| e.to_string())?;
        if create.unwrap_or(false) && store.path_for(&id).exists() {
            return Err(format!("profile already exists: {id}"));
        }
        let old = if store.path_for(&id).exists() {
            Some(id.as_str())
        } else {
            None
        };
        store.save(&profile, old).map_err(|e| e.to_string())?;
        Ok(IdOut { id })
    })
    .await
}

/// Toggle a profile's "use configured proxy by default" setting in place
/// (used directly from provider cards without round-tripping API keys).
#[tauri::command]
pub async fn set_profile_use_proxy(id: String, use_proxy: bool) -> Result<(), String> {
    blocking(move || {
        let store = ProfileStore::new();
        ProfileStore::validate_id(&id).map_err(|e| e.to_string())?;
        let mut profile = store.get(&id).map_err(|e| e.to_string())?;
        if profile.is_official() && !use_proxy {
            return Err(
                "official direct providers require the configured global proxy and cannot disable it"
                    .to_string(),
            );
        }
        if profile.provider.use_proxy == use_proxy {
            return Ok(());
        }
        profile.provider.use_proxy = use_proxy;
        store
            .save(&profile, Some(&id))
            .map_err(|e| e.to_string())?;
        logging::info(&format!(
            "profile '{}' default proxy {}",
            id,
            if use_proxy { "enabled" } else { "disabled" }
        ));
        Ok(())
    })
    .await
}

/// Delete a profile by id.
#[tauri::command]
pub async fn delete_profile(id: String) -> Result<IdOut, String> {
    blocking(move || {
        ProfileStore::new().delete(&id).map_err(|e| e.to_string())?;
        Ok(IdOut { id })
    })
    .await
}

fn resolve_editor_key(literal: &str, env_name: Option<&str>) -> String {
    env_name
        .and_then(|name| std::env::var(name).ok())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| literal.to_string())
}

/// Health-check the GIVEN fields (not a stored profile). The engine picks
/// the wire protocol: codex → GET <base_url>/models, claude → POST
/// <base_url>/v1/messages with a 1-token request.
#[tauri::command]
pub async fn test_connection(t: TestInput) -> Result<TestOut, String> {
    blocking(move || {
        let key = resolve_editor_key(&t.api_key, t.api_key_env.as_deref());
        let engine = Engine::parse(&t.engine);
        let official = t.provider_type.trim().eq_ignore_ascii_case("official");
        if official {
            let settings = Settings::load();
            if settings.proxy_url().is_none() {
                return Ok(TestOut {
                    ok: false,
                    message: "official direct providers require a global proxy — configure proxy host and port in Settings first".to_string(),
                    model_count: None,
                });
            }
            if key.trim().is_empty() {
                let store = ProfileStore::new();
                let r = health::test_official_subscription(
                    &store,
                    t.profile_id.as_deref(),
                    engine,
                    &settings,
                );
                return Ok(TestOut {
                    ok: r.ok,
                    message: r.message,
                    model_count: r.model_count,
                });
            }
        }
        let policy = if official || t.use_proxy == Some(true) {
            agent_switch_core::http::ProxyPolicy::RequireSettings
        } else {
            agent_switch_core::http::ProxyPolicy::Auto
        };
        let r = health::test_engine_with_policy(
            engine,
            &t.base_url,
            &key,
            &t.model,
            t.auth_mode.as_deref(),
            official,
            t.ca_cert.as_deref(),
            policy,
        )
        .map_err(|e| e.to_string())?;
        Ok(TestOut {
            ok: r.ok,
            message: r.message,
            model_count: r.model_count,
        })
    })
    .await
}

/// Fetch the provider's model list for the GIVEN fields. The engine picks
/// the endpoint: codex → GET <base>/models, claude → GET <base>/v1/models
/// (each falls back to the other URL convention). Keyless official profiles
/// query their official account / CLI catalog via the configured global proxy.
#[tauri::command]
pub async fn fetch_models(m: ModelsInput) -> Result<ModelsOut, String> {
    blocking(move || {
        let key = resolve_editor_key(&m.api_key, m.api_key_env.as_deref());
        let engine = Engine::parse(&m.engine);
        let official = m.provider_type.trim().eq_ignore_ascii_case("official");
        if official {
            let settings = Settings::load();
            if settings.proxy_url().is_none() {
                return Ok(ModelsOut {
                    ok: false,
                    message: "official direct providers require a global proxy — configure proxy host and port in Settings first".to_string(),
                    max_model_len: None,
                    models: vec![],
                });
            }
            if key.trim().is_empty() {
                let store = ProfileStore::new();
                let r = agent_switch_core::models::fetch_official_models(
                    &store,
                    m.profile_id.as_deref(),
                    engine,
                    &settings,
                )
                .map_err(|e| e.to_string())?;
                return Ok(ModelsOut {
                    ok: r.ok,
                    message: r.message,
                    max_model_len: r.max_model_len,
                    models: r.models,
                });
            }
        }
        // Official claude always speaks the vendor's x-api-key convention.
        let auth_mode = if official {
            Some("api_key")
        } else {
            m.auth_mode.as_deref()
        };
        let policy = if official || m.use_proxy == Some(true) {
            agent_switch_core::http::ProxyPolicy::RequireSettings
        } else {
            agent_switch_core::http::ProxyPolicy::Auto
        };
        let r = agent_switch_core::models::fetch_models_with_policy(
            engine,
            &m.base_url,
            &key,
            auth_mode,
            m.ca_cert.as_deref(),
            policy,
        )
        .map_err(|e| e.to_string())?;
        Ok(ModelsOut {
            ok: r.ok,
            message: r.message,
            max_model_len: r.max_model_len,
            models: r.models,
        })
    })
    .await
}

/// Fields for a no-network recommendation (catalog + optional server hint).
#[derive(Debug, Deserialize)]
pub struct RecommendInput {
    #[serde(default)]
    pub engine: String,
    pub model: String,
    /// Context window the server advertised (`max_model_len`), if any.
    #[serde(default)]
    pub server_max_len: Option<u32>,
}

/// Fields for the "detect capabilities" action. Mirrors the editor's
/// connection inputs plus `probe` (true = send the tiny effort probes).
#[derive(Debug, Deserialize)]
pub struct CapabilitiesInput {
    pub base_url: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub api_key_env: Option<String>,
    pub model: String,
    #[serde(default)]
    pub engine: String,
    #[serde(default)]
    pub auth_mode: Option<String>,
    #[serde(default)]
    pub provider_type: String,
    #[serde(default)]
    pub ca_cert: Option<String>,
    #[serde(default)]
    pub server_max_len: Option<u32>,
    #[serde(default)]
    pub probe: Option<bool>,
    /// When true, enforce and route through the configured global proxy.
    #[serde(default)]
    pub use_proxy: Option<bool>,
}

/// Recommended profile fields (highest effort, full context, output ceiling
/// and a safe auto-compact point). Pure local logic, no network.
#[tauri::command]
pub async fn recommend_config(
    r: RecommendInput,
) -> Result<agent_switch_core::capabilities::Recommendation, String> {
    blocking(move || {
        Ok(agent_switch_core::capabilities::recommend(
            Engine::parse(&r.engine),
            r.model.trim(),
            r.server_max_len,
        ))
    })
    .await
}

/// Catalog + (optional) provider probe for the selected model.
#[tauri::command]
pub async fn detect_capabilities(
    c: CapabilitiesInput,
) -> Result<agent_switch_core::capabilities::Capabilities, String> {
    blocking(move || {
        let key = resolve_editor_key(&c.api_key, c.api_key_env.as_deref());
        let engine = Engine::parse(&c.engine);
        let official = c.provider_type.trim().eq_ignore_ascii_case("official");
        let proxy_policy = if official || c.use_proxy == Some(true) {
            agent_switch_core::http::ProxyPolicy::RequireSettings
        } else {
            agent_switch_core::http::ProxyPolicy::Auto
        };
        let input = agent_switch_core::capabilities::ProbeInput {
            engine,
            base_url: &c.base_url,
            api_key: &key,
            model: c.model.trim(),
            auth_mode: c.auth_mode.as_deref(),
            official,
            ca_cert: c.ca_cert.as_deref(),
            server_max_len: c.server_max_len,
            proxy_policy,
        };
        agent_switch_core::capabilities::detect(&input, c.probe.unwrap_or(true))
            .map_err(|e| e.to_string())
    })
    .await
}

/// The global launch settings with the caller's per-launch proxy choice
/// applied on top:
/// - `None` — follow the global setting (legacy behavior: proxy env only
///   when one is configured);
/// - `Some(true)` — require the configured proxy (an error otherwise, so a
///   "use proxy" launch never silently goes direct);
/// - `Some(false)` — direct connection: force the proxy off for this launch
///   only, the stored settings are not modified.
fn settings_for_launch(
    settings: Settings,
    profile: &Profile,
    use_proxy: Option<bool>,
) -> Result<Settings, String> {
    launcher::effective_settings_for_profile(settings, profile, use_proxy)
        .map_err(|e| e.to_string())
}

/// Prepare an isolated runtime + start script, then open it in the user's
/// system terminal. A terminal-open failure does not fail the command:
/// the payload is still returned with `warning` set.
#[tauri::command]
pub async fn launch_profile(
    id: String,
    workspace: Option<String>,
    use_proxy: Option<bool>,
) -> Result<LaunchOut, String> {
    blocking(move || {
        let store = ProfileStore::new();
        let profile = store.get(&id).map_err(|e| e.to_string())?;
        let workspace: PathBuf = match workspace {
            Some(w) => PathBuf::from(w),
            None => std::env::current_dir().map_err(|e| e.to_string())?,
        };
        let settings = settings_for_launch(Settings::load(), &profile, use_proxy)?;
        if profile.engine() == Engine::Codex && !profile.is_official() {
            let store_bg = store.clone();
            let profile_bg = profile.clone();
            let sync_policy = if settings.proxy_url().is_some() {
                agent_switch_core::http::ProxyPolicy::RequireSettings
            } else {
                agent_switch_core::http::ProxyPolicy::Direct
            };
            std::thread::spawn(move || {
                let _ = agent_switch_core::models::sync_profile_models_with_policy(
                    &store_bg,
                    &profile_bg,
                    sync_policy,
                );
            });
        }
        // Unique script stem prevents two rapid launches of the same profile
        // from overwriting each other's start script before PowerShell reads it.
        let seq = LAUNCH_SEQ.fetch_add(1, Ordering::Relaxed);
        let stem = format!("start-{}-{seq}", std::process::id());
        let launch = launcher::prepare_terminal_launch(
            &store, &profile, &settings, &workspace, &[], &stem,
        )
        .map_err(|e| e.to_string())?;
        let warning = match launcher::open_in_system_terminal(
            &launch.script_path,
            &workspace,
            &launch.env,
            &settings.terminal,
        ) {
            Ok(outcome) if outcome.used_fallback => Some(format!(
                "configured terminal unavailable; opened in '{}' instead",
                outcome.label
            )),
            Ok(_) => None,
            Err(e) => Some(e.to_string()),
        };
        Ok(LaunchOut {
            runtime_id: launch.runtime_id,
            script_path: launch.script_path.to_string_lossy().into_owned(),
            warning,
        })
    })
    .await
}

/// Run the official-account OAuth login silently in the background (no
/// terminal window) through the configured global proxy and return the final
/// login result. Shared by saved-profile login and pre-save official drafts.
fn run_official_login_background(
    store: &ProfileStore,
    profile: &Profile,
    use_proxy: Option<bool>,
) -> Result<LoginOut, String> {
    let workspace = std::env::current_dir().map_err(|e| e.to_string())?;
    let settings = settings_for_launch(Settings::load(), profile, use_proxy)?;
    let outcome = launcher::run_background_login(store, profile, &settings, &workspace)
        .map_err(|e| e.to_string())?;
    Ok(LoginOut {
        ok: outcome.ok,
        logged_in: outcome.logged_in,
        message: outcome.message,
    })
}

/// Official-account login for a profile: runs `codex login` / `claude auth login`
/// silently in the background (browser opens directly, no console window on
/// Windows) through the configured global proxy and returns the final result.
#[tauri::command]
pub async fn login_profile(id: String, use_proxy: Option<bool>) -> Result<LoginOut, String> {
    blocking(move || {
        let store = ProfileStore::new();
        let profile = store.get(&id).map_err(|e| e.to_string())?;
        run_official_login_background(&store, &profile, use_proxy)
    })
    .await
}

/// Official-account login for a new editor draft, before the profile file
/// exists. Uses the draft's eventual id so the isolated home and its login
/// credential are reused after Save.
#[tauri::command]
pub async fn login_draft(
    draft: LoginDraftIn,
    use_proxy: Option<bool>,
) -> Result<LoginOut, String> {
    blocking(move || {
        let store = ProfileStore::new();
        ProfileStore::validate_id(&draft.id).map_err(|e| e.to_string())?;
        if store.path_for(&draft.id).exists() {
            return Err(format!(
                "profile already exists: {} — use login_profile for saved profiles",
                draft.id
            ));
        }
        let engine = match draft.cli.trim().to_ascii_lowercase().as_str() {
            "" | "codex" => Engine::Codex,
            "claude" => Engine::Claude,
            other => {
                return Err(format!(
                    "cli must be \"codex\" or \"claude\" for official login, got {other:?}"
                ));
            }
        };
        let profile = launcher::official_login_draft(&draft.id, engine, &draft.model);
        run_official_login_background(&store, &profile, use_proxy)
    })
    .await
}

/// Check whether a saved profile or unsaved editor draft has an active
/// official subscription login stored in its isolated home.
#[tauri::command]
pub async fn get_official_login_status(
    id: String,
    cli: String,
) -> Result<OfficialLoginStatusOut, String> {
    blocking(move || {
        let store = ProfileStore::new();
        let engine = Engine::parse(&cli);
        let st = agent_switch_core::runtime::official_auth_status(&store, &id, engine);
        Ok(OfficialLoginStatusOut {
            logged_in: st.logged_in,
            mode: st.mode,
        })
    })
    .await
}

/// The conversation pool: every session found in the per-profile `rt/`
/// homes, newest first, enriched with the owning profile's name and
/// provider type (chip data for the UI).
#[tauri::command]
pub async fn list_sessions() -> Result<Vec<SessionView>, String> {
    blocking(|| {
        let store = ProfileStore::new();
        let profiles = store.list().unwrap_or_default();
        let by_id: std::collections::HashMap<&str, &Profile> =
            profiles.iter().map(|p| (p.id.as_str(), p)).collect();
        let pool =
            agent_switch_core::sessions::list_sessions(&store).map_err(|e| e.to_string())?;
        let meta = agent_switch_core::sessions::load_meta(&store);
        // Sessions still running in a terminal (also prunes dead locks).
        let activity = agent_switch_core::sessions::session_activities(&store);
        Ok(pool
            .into_iter()
            .map(|s| {
                let p = by_id.get(s.profile_id.as_str()).copied();
                SessionView {
                    session_id: s.session_id.clone(),
                    engine: s.engine.value().to_string(),
                    profile_id: s.profile_id.clone(),
                    profile_name: p
                        .map(|p| p.name.clone())
                        .unwrap_or_else(|| s.profile_id.clone()),
                    provider_type: p
                        .map(|p| p.provider.provider_type.clone())
                        .unwrap_or_default(),
                    cwd: s.cwd,
                    preview: s.preview,
                    cli_version: s.cli_version,
                    modified: s
                        .modified
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(0),
                    resumable: p.is_some(),
                    profile_use_proxy: p.map(|p| p.requires_proxy()).unwrap_or(false),
                    pinned: meta.is_pinned(&s.session_id),
                    title: meta.titles.get(&s.session_id).cloned(),
                    open: activity.get(&s.session_id).is_open(),
                    activity: activity.get(&s.session_id).label().to_string(),
                }
            })
            .collect())
    })
    .await
}

/// Token usage per session (Claude transcript + Codex rollout parsers).
/// The scan reads multi-megabyte transcripts, so run it off the async
/// runtime; the core module caches by (path, mtime, size).
#[tauri::command]
pub async fn list_session_usage() -> Result<Vec<agent_switch_core::usage::SessionUsage>, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let store = ProfileStore::new();
        agent_switch_core::usage::list_usage(&store)
    })
    .await
    .map_err(|e| e.to_string())
}

/// Live vLLM prefix-cache counters for one profile's /metrics endpoint.
#[tauri::command]
pub async fn get_server_cache(
    profile_id: String,
) -> Result<agent_switch_core::usage::ServerCacheStats, String> {
    blocking(move || {
        let profile = ProfileStore::new()
            .get(&profile_id)
            .map_err(|e| e.to_string())?;
        let key = profile.provider.api_key.clone().or_else(|| {
            profile
                .provider
                .api_key_env
                .as_ref()
                .and_then(|name| std::env::var(name).ok())
        });
        let policy = if profile.requires_proxy() {
            agent_switch_core::http::ProxyPolicy::RequireSettings
        } else {
            agent_switch_core::http::ProxyPolicy::Auto
        };
        Ok(agent_switch_core::usage::fetch_server_cache_with_policy(
            &profile.provider.base_url,
            key.as_deref(),
            profile.provider.ca_cert.as_deref(),
            policy,
        ))
    })
    .await
}

/// Export every assistant request across all sessions as CSV. The user
/// picks the destination with the dialog plugin; the backend writes it.
#[tauri::command]
pub async fn export_usage_csv(path: String) -> Result<agent_switch_core::usage::CsvExport, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let store = ProfileStore::new();
        agent_switch_core::usage::export_csv(&store, std::path::Path::new(&path))
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}

/// Pin or unpin a pool session (persisted in sessions-meta.json).
#[tauri::command]
pub async fn set_session_pinned(session_id: String, pinned: bool) -> Result<(), String> {
    blocking(move || {
        let store = ProfileStore::new();
        agent_switch_core::sessions::find_session(&store, &session_id)
            .map_err(|e| e.to_string())?;
        agent_switch_core::sessions::set_pinned(&store, &session_id, pinned)
            .map_err(|e| e.to_string())
    })
    .await
}

/// Set a session's custom title; an empty title clears it.
#[tauri::command]
pub async fn set_session_title(session_id: String, title: String) -> Result<(), String> {
    blocking(move || {
        let store = ProfileStore::new();
        agent_switch_core::sessions::find_session(&store, &session_id)
            .map_err(|e| e.to_string())?;
        agent_switch_core::sessions::set_title(&store, &session_id, &title)
            .map_err(|e| e.to_string())
    })
    .await
}

/// Delete a session: removes its transcript file(s) from the profile home
/// and its pin/title meta. Nothing outside `rt/` is ever touched.
#[tauri::command]
pub async fn delete_session(session_id: String) -> Result<(), String> {
    blocking(move || {
        let store = ProfileStore::new();
        agent_switch_core::sessions::find_session(&store, &session_id)
            .map_err(|e| e.to_string())?;
        agent_switch_core::sessions::delete_session(&store, &session_id)
            .map_err(|e| e.to_string())?;
        Ok(())
    })
    .await
}

/// One-click cleanup: delete every pool session that is neither pinned nor
/// currently open. Returns how many sessions were removed.
#[tauri::command]
pub async fn clear_unpinned_sessions() -> Result<usize, String> {
    blocking(|| {
        let store = ProfileStore::new();
        agent_switch_core::sessions::clear_unpinned_sessions(&store).map_err(|e| e.to_string())
    })
    .await
}

/// Resume a session from the pool.
#[tauri::command]
pub async fn resume_session(
    session_id: String,
    use_proxy: Option<bool>,
) -> Result<LaunchOut, String> {
    blocking(move || {
        let store = ProfileStore::new();
        let session = agent_switch_core::sessions::find_session(&store, &session_id)
            .map_err(|e| e.to_string())?;
        let profile = store.get(&session.profile_id).map_err(|e| e.to_string())?;
        let settings = settings_for_launch(Settings::load(), &profile, use_proxy)?;
        let (launch, outcome) = launcher::resume_in_terminal(&store, &session, &settings)
            .map_err(|e| e.to_string())?;
        Ok(LaunchOut {
            runtime_id: launch.runtime_id,
            script_path: launch.script_path.to_string_lossy().into_owned(),
            warning: outcome.used_fallback.then(|| {
                format!(
                    "configured terminal unavailable; opened in '{}' instead",
                    outcome.label
                )
            }),
        })
    })
    .await
}

/// App/environment status for the UI header (both CLIs checked).
///
/// The CLI version probes spawn a node process each, so they are cached
/// per process for `STATUS_TTL`; the cheap fields (config dir, profile
/// count) are refreshed on every call. `force=true` bypasses the cache.
const STATUS_TTL: Duration = Duration::from_secs(30);
static STATUS_CACHE: Mutex<Option<(Instant, StatusOut)>> = Mutex::new(None);

#[tauri::command]
pub async fn get_status(force: Option<bool>) -> Result<StatusOut, String> {
    blocking(move || {
    let force = force.unwrap_or(false);
    if force {
        // A forced refresh (the "re-detect" button after installing a
        // missing CLI) must also drop the resolver's cached "not found"
        // answers — otherwise a just-installed CLI keeps reporting as
        // missing for up to the resolver's negative TTL.
        resolve::clear_binary_cache();
    }
    // Cache read: hold the lock only long enough to peek at the entry, then
    // drop it before the expensive probes so a concurrent get_status is never
    // parked behind a node spawn.
    if !force {
        if let Some((fresh, s)) = STATUS_CACHE.lock().ok().and_then(|g| {
            g.as_ref()
                .map(|(t, s)| (t.elapsed() < STATUS_TTL, s.clone()))
        }) {
            if fresh {
                // Cheap fields stay fresh; only the version probes are cached.
                let profiles_count = ProfileStore::new()
                    .list()
                    .map(|v| v.len() as u64)
                    .unwrap_or(0);
                return Ok(StatusOut {
                    profiles_count,
                    ..s
                });
            }
        }
    }
    // Probe both CLIs in parallel: each version probe spawns a node process
    // (and re-runs the cached resolver), so running codex and claude on
    // scoped threads concurrently halves an uncached read instead of summing
    // the two spawns. The status-cache lock is not held while they run.
    let (codex_found, codex_version, claude_found, claude_version) = std::thread::scope(|s| {
        let codex = s.spawn(|| {
            let version = codex::codex_version();
            (version.is_some(), version)
        });
        let claude = s.spawn(|| {
            let version = claude::claude_version();
            (version.is_some(), version)
        });
        let (codex_found, codex_version) = codex.join().unwrap_or((false, None));
        let (claude_found, claude_version) = claude.join().unwrap_or((false, None));
        (codex_found, codex_version, claude_found, claude_version)
    });
    let config_dir = config_root().to_string_lossy().into_owned();
    let profiles_count = ProfileStore::new()
        .list()
        .map(|v| v.len() as u64)
        .unwrap_or(0);
    let out = StatusOut {
        codex_found,
        codex_version,
        claude_found,
        claude_version,
        config_dir,
        profiles_count,
        version: env!("CARGO_PKG_VERSION").to_string(),
    };
    // Cache write: re-lock briefly to publish the fresh probes.
    if let Ok(mut cache) = STATUS_CACHE.lock() {
        *cache = Some((Instant::now(), out.clone()));
    }
    Ok(out)
    })
    .await
}

/// Read the global launch settings.
#[tauri::command]
pub async fn get_settings() -> Result<SettingsOut, String> {
    let s = Settings::load();
    Ok(SettingsOut {
        path: Settings::path().to_string_lossy().into_owned(),
        dangerous_mode: s.dangerous_mode,
        proxy_host: s.proxy_host,
        proxy_port: s.proxy_port,
        terminal: s.terminal,
        pool_dir: s.pool_dir,
    })
}

/// Persist the global launch settings (atomic write in core).
#[tauri::command]
pub async fn save_settings(s: SettingsIn) -> Result<(), String> {
    let terminal = s
        .terminal
        .trim()
        .trim_matches('"')
        .trim_matches('\'')
        .trim()
        .to_string();
    let settings = Settings {
        dangerous_mode: s.dangerous_mode,
        proxy_host: s.proxy_host.trim().to_string(),
        proxy_port: s.proxy_port,
        terminal,
        pool_dir: s.pool_dir.trim().to_string(),
    };
    settings.save().map_err(|e| e.to_string())?;
    logging::info(&format!(
        "settings updated: dangerous_mode={}, proxy={}, terminal={}, pool_dir={}",
        settings.dangerous_mode,
        settings.proxy_url().unwrap_or_else(|| "disabled".into()),
        if settings.terminal.is_empty() {
            "auto-detect".to_string()
        } else {
            settings.terminal.clone()
        },
        if settings.pool_dir.is_empty() {
            "default".to_string()
        } else {
            settings.pool_dir.clone()
        },
    ));
    Ok(())
}

/// One open session a pool migration will stop (shown in the confirm
/// dialog before the user commits to the new path).
#[derive(Debug, Clone, Serialize)]
pub struct OpenSessionOut {
    pub session_id: String,
    pub activity: String,
}

/// Where the session pool lives right now and what is in it: the status
/// chips on the settings page read this (pool entries, total sessions,
/// leftovers in the 0.4.9 `runtime/` dir, open sessions).
#[derive(Debug, Clone, Serialize)]
pub struct PoolStatusOut {
    /// The default pool root (`<config_root>/rt`).
    pub default_dir: String,
    /// The configured pool root (default when `pool_dir` is empty).
    pub current_dir: String,
    /// True when the user picked a non-default pool path.
    pub custom: bool,
    /// The current root exists on disk.
    pub exists: bool,
    /// Profile homes in the current root.
    pub entries: u64,
    /// Total sessions found in every pool root.
    pub sessions: u64,
    /// Homes still left in the 0.4.9 `runtime/` directory.
    pub legacy_entries: u64,
    /// Sessions still open (running/starting/background/unknown).
    pub open_sessions: Vec<OpenSessionOut>,
}

/// Session pool status for the settings page.
#[tauri::command]
pub async fn get_pool_status() -> Result<PoolStatusOut, String> {
    blocking(|| {
    let store = ProfileStore::new();
    let count_dirs = |dir: &std::path::Path| -> u64 {
        std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().is_dir())
            .count() as u64
    };
    let current = store.runtime_dir();
    let legacy = store.root.join("runtime");
    let legacy_is_other = legacy.is_dir()
        && std::fs::canonicalize(&legacy).ok() != std::fs::canonicalize(&current).ok();
    Ok(PoolStatusOut {
        default_dir: store.default_runtime_dir().display().to_string(),
        current_dir: current.display().to_string(),
        custom: !store.settings().pool_dir.trim().is_empty(),
        exists: current.is_dir(),
        entries: if current.is_dir() {
            count_dirs(&current)
        } else {
            0
        },
        sessions: agent_switch_core::sessions::list_sessions(&store)
            .map(|pool| pool.len() as u64)
            .unwrap_or(0),
        legacy_entries: if legacy_is_other {
            count_dirs(&legacy)
        } else {
            0
        },
        open_sessions: {
            let activity = agent_switch_core::sessions::session_activities(&store);
            let mut open: Vec<OpenSessionOut> = activity
                .open_ids()
                .into_iter()
                .map(|id| OpenSessionOut {
                    activity: activity.get(&id).label().to_string(),
                    session_id: id,
                })
                .collect();
            open.sort_by(|a, b| a.session_id.cmp(&b.session_id));
            open
        },
    })
    })
    .await
}

/// Move the session pool to `path`: persist the new pool path, stop every
/// open agent-switch session (agents + their terminal hosts + daemons
/// holding the homes), then move every home into the new root. The report
/// lists what moved, what was stopped and what failed.
#[tauri::command]
pub async fn migrate_pool_to(
    path: String,
) -> Result<agent_switch_core::pool::PoolMigration, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let store = ProfileStore::new();
        let to = path.trim().to_string();
        if to.is_empty() {
            return Err("pool path is empty".into());
        }
        // Remember the old primary root (a previous custom pool dir, or the
        // default `rt`): after the settings are saved it is no longer a
        // pool root, so pass it along for the migration.
        let previous_pool_dir = Settings::load().pool_dir.trim().to_string();
        let mut settings = Settings::load();
        // The default root is addressed as "" (the status chips read that).
        settings.pool_dir =
            if to.eq_ignore_ascii_case(&store.default_runtime_dir().to_string_lossy()) {
                String::new()
            } else {
                to.clone()
            };
        settings.save().map_err(|e| e.to_string())?;

        let mut extra: Vec<std::path::PathBuf> = Vec::new();
        if !previous_pool_dir.is_empty() {
            extra.push(std::path::PathBuf::from(previous_pool_dir));
        }
        extra.push(store.default_runtime_dir());

        // Every source root, canonicalized and de-duplicated.
        let mut all: Vec<std::path::PathBuf> = store.pool_roots();
        all.extend(extra.clone());
        let mut sources: Vec<std::path::PathBuf> = Vec::new();
        for root in all {
            if let Ok(c) = std::fs::canonicalize(&root) {
                if !sources.contains(&c) {
                    sources.push(c);
                }
            }
        }
        let homes: Vec<std::path::PathBuf> = sources
            .iter()
            .flat_map(|r| {
                std::fs::read_dir(r)
                    .into_iter()
                    .flatten()
                    .filter_map(|e| e.ok())
                    .map(|e| e.path())
            })
            .filter(|p| p.is_dir())
            .collect();

        let stopped = agent_switch_core::pool::stop_pool_sessions(&store, &homes);
        let stopped_count = stopped.iter().map(|s| s.processes.len()).sum::<usize>();
        // Give the OS a moment to release handles before the move starts.
        std::thread::sleep(std::time::Duration::from_millis(500));

        let mut result =
            agent_switch_core::pool::migrate_pool_homes(&store, std::path::Path::new(&to), &extra)
                .map_err(|e| e.to_string())?;
        result.stopped = stopped;
        logging::info(&format!(
            "pool migrated from {} to {}: {} home(s) moved, {} process(es) stopped, {} failure(s)",
            result.from,
            result.to,
            result.moved.len(),
            stopped_count,
            result.failures.len()
        ));
        Ok(result)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Whether a path exists on disk (file or directory — supports both Windows/
/// Linux terminal executables like `wt.exe` and macOS `.app` bundles / pool dirs).
#[tauri::command]
pub async fn path_exists(path: String) -> bool {
    blocking(move || {
        let p = path.trim();
        Ok(!p.is_empty() && std::path::Path::new(p).exists())
    })
    .await
    .unwrap_or(false)
}

/// Tail of the log file (same file the CLI `logs` command shows).
#[tauri::command]
pub async fn get_logs(lines: Option<usize>) -> Result<LogsOut, String> {
    blocking(move || {
        let path = logging::path().map(|p| p.to_string_lossy().into_owned());
        Ok(LogsOut {
            path,
            lines: logging::recent_lines(lines.unwrap_or(200)),
        })
    })
    .await
}

/// All known terminals found on this machine, in auto-detect order.
#[tauri::command]
pub async fn detect_terminals() -> Result<Vec<TerminalOut>, String> {
    blocking(|| {
        Ok(terminal::detect_terminals()
            .into_iter()
            .map(|t| TerminalOut {
                label: t.label,
                bin: t.bin,
                path: t.path,
            })
            .collect())
    })
    .await
}

/// ---------- Built-in updates ----------
///
/// The update channel lives in agent_switch_core::update (shared with the
/// CLI): check the official GitHub releases, download the package for this
/// platform, verify it against SHA256SUMS.txt, then install it. The GUI
/// update swaps the whole app bundle/install and relaunches it; the user's
/// profiles, sessions and settings are never touched.

/// What the update UI needs to know about the latest official release.
#[derive(Debug, Serialize)]
pub struct UpdateInfo {
    /// The running app's version.
    pub current: String,
    /// The latest non-prerelease version; null when the release API was
    /// unreachable and no cached answer exists.
    pub latest: Option<String>,
    /// True when `latest` is strictly newer than `current`.
    pub has_update: bool,
    /// The release page (opens in the browser for manual installs).
    pub release_url: Option<String>,
    /// The package this machine would download; null when the release
    /// ships no build for this platform.
    pub asset_name: Option<String>,
    /// True when the answer came from the local cache (possibly stale
    /// after a failed network fetch) — the UI says so instead of
    /// presenting a cached version as a fresh check result.
    pub cached: bool,
}

/// Check the official releases for a newer version. `force=true` bypasses
/// the 6 h cache (the "check now" button); a plain launch check uses the
/// cache so it costs no network most of the time. Sync on purpose: it runs
/// on Tauri's command thread pool and must not block the UI thread.
#[tauri::command]
pub async fn check_for_update(force: Option<bool>) -> Result<UpdateInfo, String> {
    blocking(move || {
    let force = force.unwrap_or(false);
    match agent_switch_core::update::check(force, std::time::Duration::from_secs(10)) {
        agent_switch_core::update::CheckOutcome::Known { release, cached } => {
            let has_update = agent_switch_core::update::is_newer(&release.tag_name);
            let release_url = release.html_url.clone();
            Ok(UpdateInfo {
                current: agent_switch_core::update::current_version().to_string(),
                latest: Some(release.version().to_string()),
                has_update,
                release_url: Some(release_url),
                asset_name: agent_switch_core::update::asset_for(
                    &release,
                    agent_switch_core::update::PackageKind::Gui,
                )
                .map(|a| a.name),
                cached,
            })
        }
        agent_switch_core::update::CheckOutcome::Unavailable => Ok(UpdateInfo {
            current: agent_switch_core::update::current_version().to_string(),
            latest: None,
            has_update: false,
            release_url: None,
            asset_name: None,
            cached: true,
        }),
    }
    })
    .await
}

/// Download + verify + install the latest version. Emits
/// "update-progress" events { done, total } (bytes) while downloading.
///
/// On macOS the app must EXIT after this returns: a detached script does
/// the bundle swap (wait for exit → rm old → copy new → relaunch). On
/// Windows a delayed NSIS installer is spawned and the app must exit too.
/// The frontend calls exit_app() on success.
#[tauri::command]
pub async fn start_update(app: tauri::AppHandle) -> Result<String, String> {
    blocking(move || {
    let release = match agent_switch_core::update::check(true, std::time::Duration::from_secs(10)) {
        agent_switch_core::update::CheckOutcome::Known { release, .. } => release,
        agent_switch_core::update::CheckOutcome::Unavailable => {
            return Err("could not reach the release API — check the network and retry".into())
        }
    };
    if !agent_switch_core::update::is_newer(&release.tag_name) {
        return Err("already on the latest version".into());
    }
    let ns = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "agent-switch-gui-update-{}-{ns}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;

    // Download + verify, with ONE self-healing retry: a checksum mismatch
    // right after a fresh check almost always means the release was
    // re-uploaded (a re-run replaced the assets or the sums file) between
    // the check above and this download. Re-check once; if the release
    // moved on, download the newer package instead of failing on a stale
    // one. (v0.4.21 shipped a stale SHA256SUMS.txt and the update died
    // here with "checksum mismatch".)
    let mut release = release;
    let mut retries_left = 1usize;
    let file;
    loop {
        let asset = agent_switch_core::update::asset_for(
            &release,
            agent_switch_core::update::PackageKind::Gui,
        )
        .ok_or_else(|| {
            format!(
                "no packaged build for this platform in {} — download manually: {}",
                release.tag_name,
                agent_switch_core::update::RELEASES_URL
            )
        })?;
        let f = dir.join(&asset.name);
        let progress_app = app.clone();
        agent_switch_core::update::download(&asset.browser_download_url, &f, move |done, total| {
            let _ = progress_app.emit(
                "update-progress",
                serde_json::json!({ "done": done, "total": total }),
            );
        })
        .map_err(|e| e.to_string())?;
        match agent_switch_core::update::verify_against_sums_strict(&release, &asset.name, &f) {
            Ok(digest) => {
                logging::info(&format!("update: SHA-256 verified ({digest})"));
                file = f;
                break;
            }
            Err(e) => {
                if retries_left == 0 {
                    let _ = std::fs::remove_dir_all(&dir);
                    return Err(e.to_string());
                }
                retries_left -= 1;
                logging::warn(&format!(
                    "update: checksum mismatch ({e}) — re-checking the release and retrying"
                ));
                match agent_switch_core::update::check(true, std::time::Duration::from_secs(10)) {
                    agent_switch_core::update::CheckOutcome::Known { release: fresh, .. } => {
                        release = fresh;
                    }
                    agent_switch_core::update::CheckOutcome::Unavailable => {
                        return Err(e.to_string())
                    }
                }
            }
        }
    }

    #[cfg(target_os = "macos")]
    {
        let bundle = agent_switch_core::update::macos_bundle().ok_or(
            "running outside a packaged .app (dev build) — get the DMG from the release page",
        )?;
        agent_switch_core::update::spawn_macos_updater(std::process::id(), &bundle, &file)
            .map_err(|e| format!("failed to start the updater: {e}"))?;
        return Ok("update ready — restarting".into());
    }
    #[cfg(windows)]
    {
        agent_switch_core::update::spawn_windows_installer(&file)
            .map_err(|e| format!("failed to start the installer: {e}"))?;
        return Ok("update ready — restarting".into());
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = std::fs::remove_dir_all(&dir);
        Err(format!(
            "no packaged build for this platform in {} — update manually:\ncurl -fsSL https://raw.githubusercontent.com/AntyRia/agent-switch/main/scripts/install.sh | sh",
            release.tag_name
        ))
    }
    })
    .await
}

/// Quit the app (the update flow calls it right after start_update, so the
/// detached platform installer can replace the running files).
#[tauri::command]
pub fn exit_app(app: tauri::AppHandle) {
    app.exit(0);
}

/// True for create/modify/delete events touching a .toml file.
fn is_toml_change(event: &notify::Event) -> bool {
    let kind_matches = matches!(
        event.kind,
        notify::EventKind::Create(_) | notify::EventKind::Modify(_) | notify::EventKind::Remove(_)
    );
    kind_matches
        && event
            .paths
            .iter()
            .any(|p| p.extension().and_then(|e| e.to_str()) == Some("toml"))
}

/// Spawn the profiles watcher: notify::RecommendedWatcher on
/// <config_root>/profiles/ (created if missing), debounced ~400 ms, then
/// emit "profiles://changed" to all windows.
pub fn spawn_profile_watcher(app_handle: tauri::AppHandle) {
    let profiles_dir = config_root().join("profiles");
    std::thread::spawn(move || {
        if let Err(e) = run_watcher(app_handle, &profiles_dir) {
            eprintln!("profile watcher failed: {e}");
        }
    });
}

fn run_watcher(
    app_handle: tauri::AppHandle,
    profiles_dir: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    std::fs::create_dir_all(profiles_dir)?;
    let (tx, rx) = std::sync::mpsc::channel();
    let mut watcher = notify::RecommendedWatcher::new(tx, notify::Config::default())?;
    watcher.watch(profiles_dir, notify::RecursiveMode::NonRecursive)?;

    let debounce = Duration::from_millis(400);
    let tick = Duration::from_millis(100);
    let mut dirty = false;
    let mut last = Instant::now();
    loop {
        match rx.recv_timeout(tick) {
            Ok(Ok(event)) if is_toml_change(&event) => {
                dirty = true;
                last = Instant::now();
            }
            // Non-toml paths, watch errors, timeouts: just keep ticking.
            Ok(_) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
        if dirty && last.elapsed() >= debounce {
            dirty = false;
            last = Instant::now();
            let _ = app_handle.emit(
                "profiles://changed",
                serde_json::json!({ "source": "watcher" }),
            );
        }
    }
    Ok(())
}
