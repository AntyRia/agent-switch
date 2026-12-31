// Thin typed wrapper around the Tauri backend commands.
// Invoke names are the snake_case Rust fn names; JS-side ARGUMENT keys are
// camelCase of the Rust parameter names (Tauri 2 default), e.g. Rust
// `session_id: String` is passed as `{ sessionId: ... }`.

import { invoke } from "@tauri-apps/api/core";

/** "codex" (OpenAI protocol) or "claude" (Anthropic protocol). */
export type Cli = "codex" | "claude";

/** View shape returned by list_profiles(): no secrets, key presence flag. */
export interface ProfileView {
  id: string;
  name: string;
  description: string;
  model: string;
  base_url: string;
  /** "relay" | "openai-compatible" | "official" (the backend normalizes
   *  legacy "vllm"/"openai" on read, so old files surface as the new
   *  value). */
  provider_type: string;
  cli: Cli;
  has_api_key: boolean;
  /** True when an official profile has a valid subscription login in its isolated home. */
  official_logged_in: boolean;
  /** When true, launches & resumed sessions always use the global proxy. */
  use_proxy: boolean;
}

/** Full profile shape used by get_profile()/save_profile().
 *  api_key is the real string, or "" when absent. */
export interface Profile {
  id: string;
  name: string;
  description: string;
  cli: Cli;
  provider: {
    type: string;
    base_url: string;
    api_key: string;
    /** Env var name for the API key, or null when absent. Preserved on save. */
    api_key_env: string | null;
    /** Claude only: "auth_token" (Bearer) | "api_key" (x-api-key); null = default. */
    auth_mode: string | null;
    /** Extra CA bundle (PEM path) for a private-CA endpoint; null when unset. */
    ca_cert: string | null;
    /** When true, launches & resumed sessions always use the global proxy. */
    use_proxy: boolean;
  };
  model: {
    default: string;
    /** Claude only: reasoning effort (CLAUDE_CODE_EFFORT_LEVEL); null = CLI default. */
    effort: string | null;
    /** Codex only: context window in tokens; null = Codex default (272000). */
    context_window: number | null;
    /** Claude only: output cap in tokens (CLAUDE_CODE_MAX_OUTPUT_TOKENS);
     *  null = the CLI's default. Set it to a relay's response ceiling. */
    max_output_tokens: number | null;
    /** Auto-compact point in tokens (CLAUDE_CODE_AUTO_COMPACT_WINDOW /
     *  codex auto_compact_token_limit); null = CLI default. */
    auto_compact_window: number | null;
    /** Every known model id for the provider. Strictly synced from the
     *  server on every new codex launch (models the upstream no longer
     *  serves are removed, new ones added, the default model always kept)
     *  and written into the model catalog — this is what /model offers in
     *  the TUI. */
    models: string[];
  };
  codex: {
    provider_name: string;
  };
}

export interface TestResult {
  ok: boolean;
  message: string;
  model_count: number | null;
}

export interface ModelListResult {
  ok: boolean;
  message: string;
  /** Model ids in server order (empty on failure or when none reported). */
  models: string[];
  /** Context window in tokens when the server advertises one
   *  (vLLM's max_model_len); null otherwise. */
  max_model_len: number | null;
}

export interface LaunchResult {
  runtime_id: string;
  script_path: string;
  warning: string | null;
}

export interface OfficialLoginStatus {
  logged_in: boolean;
  mode: string | null;
}

export interface LoginResult {
  ok: boolean;
  logged_in: boolean;
  message: string;
}

/** One selectable reasoning level with its CLI description. */
export interface EffortOption {
  value: string;
  label: string;
  description: string;
}

/** Catalog + probe result for one model. */
export interface ModelCapabilities {
  model: string;
  /** Candidate effort values (highest last). */
  effort_levels: string[];
  /** Display options for the effort picker. */
  effort_options: EffortOption[];
  /** Highest supported value (catalog or provider-confirmed). */
  recommended_effort: string | null;
  /** True when the provider itself confirmed the ladder. */
  effort_verified: boolean;
  context_window: number | null;
  max_output_tokens: number | null;
  auto_compact_window: number | null;
  /** "catalog" | "catalog+server" | "catalog+probe" | "cli". */
  source: string;
  notes: string[];
}

/** Recommended profile fields, no network required. */
export interface ModelRecommendation {
  effort: string | null;
  effort_options: EffortOption[];
  context_window: number | null;
  max_output_tokens: number | null;
  auto_compact_window: number | null;
  notes: string[];
}

/** One resumable conversation from the per-profile session pool. */
export interface Session {
  session_id: string;
  engine: Cli;
  profile_id: string;
  /** Profile display name; falls back to profile_id when the profile
   *  was deleted (the row stays, just unresumable). */
  profile_name: string;
  /** Provider category chip ("relay"/"vllm"/…); "" when the profile is gone. */
  provider_type: string;
  cwd: string | null;
  /** First user message (flattened, capped). */
  preview: string;
  /** CLI version recorded in the transcript; used to pin the resume. */
  cli_version: string | null;
  /** Last activity, unix seconds. */
  modified: number;
  /** True while the owning profile still exists (resume possible). */
  resumable: boolean;
  /** True when the owning profile locks launches & resumes to the global proxy. */
  profile_use_proxy: boolean;
  /** Pinned by the user (floats to the top of the pool). */
  pinned: boolean;
  /** Custom display title; null when the preview is the row's label. */
  title: string | null;
  /** Active or unverified owner; background owners can be attached. */
  open: boolean;
  activity: "closed" | "starting" | "running" | "background" | "unknown";
}

/** One assistant message (Claude) / token_count event (Codex). */
export interface TurnUsage {
  /** Unix seconds; 0 when the record carried no timestamp. */
  timestamp: number;
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens: number;
  cache_creation_tokens: number;
  /** True when the gateway actually included cache fields (even if zero). */
  cache_reported: boolean;
  model: string;
}

/** Per-session token usage, deduplicated by message id in the backend. */
export interface SessionUsage {
  session_id: string;
  profile_id: string;
  engine: string;
  model: string;
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens: number;
  cache_creation_tokens: number;
  /** True when at least one turn carried cache fields. */
  cache_reported: boolean;
  /** input + cache_creation + cache_read (Claude), or input (Codex). */
  total_prompt_tokens: number;
  /** cache_read / total_prompt_tokens, 0..1. */
  cache_hit_rate: number;
  turns: number;
  modified: number;
  /** Newest turns (max 200), oldest first. */
  per_turn: TurnUsage[];
}

/** Live vLLM /metrics counters (server-side prefix cache). */
export interface ServerCacheStats {
  ok: boolean;
  message: string;
  endpoint: string;
  hits: number;
  queries: number;
  hit_rate: number;
  kv_usage: number;
  running: number;
  prompt_tokens: number;
  generation_tokens: number;
  requests: number;
  /** Tokens/s over the interval between the last two samples; null on the
   * first sample or after a counter reset. */
  prompt_throughput: number | null;
  generation_throughput: number | null;
  /** Average TTFT / inter-token latency, ms, since server start. */
  ttft_ms: number | null;
  itl_ms: number | null;
  uptime_secs: number | null;
  prompt_avg_throughput: number | null;
  generation_avg_throughput: number | null;
}

/** Result of a full-history CSV export. */
export interface CsvExport {
  path: string;
  rows: number;
  sessions: number;
}

export interface Status {
  codex_found: boolean;
  codex_version: string | null;
  claude_found: boolean;
  claude_version: string | null;
  config_dir: string;
  profiles_count: number;
  version: string;
}

/** Global launch settings (settings.toml, shared with the CLI). */
export interface SettingsData {
  /** Dangerous mode: launch CLIs with their bypass flags. */
  dangerous_mode: boolean;
  /** Proxy host ("" = disabled / direct connection). */
  proxy_host: string;
  /** Proxy port (used only when proxy_host is non-empty). */
  proxy_port: number;
  /** Pinned terminal path ("" = auto-detect). */
  terminal: string;
  /** Session pool root ("" = the default `<config_root>/rt`). */
  pool_dir: string;
  /** Where the settings file lives (shown in the UI footer). */
  path: string;
}

/** What the UI sends back on save (path is backend-managed). */
export interface SettingsDraft {
  dangerous_mode: boolean;
  proxy_host: string;
  proxy_port: number;
  terminal: string;
  /** New pool root; "" keeps the default `<config_root>/rt`. */
  pool_dir: string;
}

/** One session a pool migration would stop (confirm dialog). */
export interface OpenSession {
  session_id: string;
  activity: string;
}

/** Session pool status (settings page). */
export interface PoolStatus {
  /** The default pool root (`<config_root>/rt`). */
  default_dir: string;
  /** The configured pool root. */
  current_dir: string;
  /** True when a non-default pool path is configured. */
  custom: boolean;
  /** The current root exists on disk. */
  exists: boolean;
  /** Profile homes in the current root. */
  entries: number;
  /** Total sessions across every pool root. */
  sessions: number;
  /** Homes still left in the 0.4.9 `runtime/` directory. */
  legacy_entries: number;
  /** Sessions still open (they will be stopped by a migration). */
  open_sessions: OpenSession[];
}

/** Report of a completed pool migration. */
export interface PoolMigrationResult {
  from: string;
  to: string;
  moved: { name: string; from: string; to: string; how: string }[];
  stopped: {
    session_id: string;
    activity: string;
    processes: { pid: number; name: string }[];
  }[];
  failures: string[];
}

/** One terminal the launcher knows how to open (auto-detect order). */
export interface TerminalInfo {
  label: string;
  bin: string;
  path: string;
}

/** Latest official release info (built-in update system). */
export interface UpdateInfo {
  current: string;
  /** null when the release API was unreachable and no cache exists. */
  latest: string | null;
  has_update: boolean;
  release_url: string | null;
  /** The package this machine would download; null = no build for this
   *  platform in the release. */
  asset_name: string | null;
  /** True when the answer came from the local cache (stale after a
   *  failed network fetch) — the UI labels it accordingly. */
  cached: boolean;
}

/** Payload of the "update-progress" event (bytes). */
export interface UpdateProgress {
  done: number;
  total: number;
}

/** The tail of the log file for the log viewer. */
export interface LogsResult {
  /** null until the log file has been opened at least once. */
  path: string | null;
  lines: string[];
}

export const api = {
  listProfiles: (): Promise<ProfileView[]> => invoke("list_profiles"),
  getProfile: (id: string): Promise<Profile> => invoke("get_profile", { id }),
  // JS arg keys "p" / "create" match the Rust parameter names.
  // create=true (New profile flow) makes an existing id an error.
  saveProfile: (p: Profile, create = false): Promise<{ id: string }> =>
    invoke("save_profile", { p, create }),
  setProfileUseProxy: (id: string, useProxy: boolean): Promise<void> =>
    invoke("set_profile_use_proxy", { id, useProxy }),
  deleteProfile: (id: string): Promise<{ id: string }> =>
    invoke("delete_profile", { id }),
  // JS arg key "t" matches the Rust parameter name. The engine picks the
  // wire protocol (codex → GET /models, claude → POST /v1/messages).
  // provider_type "official" switches to vendor conventions (key optional,
  // x-api-key header for claude).
  testConnection: (t: {
    base_url: string;
    api_key: string;
    api_key_env?: string | null;
    model: string;
    engine: string;
    auth_mode: string | null;
    ca_cert?: string | null;
    provider_type: string;
    profile_id?: string | null;
    use_proxy?: boolean | null;
  }): Promise<TestResult> => invoke("test_connection", { t }),
  // JS arg key "m" matches the Rust parameter name. The engine picks the
  // endpoint (codex → GET /models, claude → GET /v1/models).
  fetchModels: (m: {
    base_url: string;
    api_key: string;
    api_key_env?: string | null;
    engine: string;
    auth_mode: string | null;
    ca_cert?: string | null;
    provider_type: string;
    profile_id?: string | null;
    use_proxy?: boolean | null;
  }): Promise<ModelListResult> => invoke("fetch_models", { m }),
  // Pure local recommendation (catalog + optional server max_model_len).
  recommendConfig: (r: {
    engine: string;
    model: string;
    server_max_len?: number | null;
  }): Promise<ModelRecommendation> => invoke("recommend_config", { r }),
  // Catalog + optional provider probe for the selected model.
  detectCapabilities: (c: {
    base_url: string;
    api_key: string;
    api_key_env?: string | null;
    model: string;
    engine: string;
    auth_mode: string | null;
    ca_cert?: string | null;
    provider_type: string;
    server_max_len?: number | null;
    probe?: boolean;
    use_proxy?: boolean | null;
  }): Promise<ModelCapabilities> => invoke("detect_capabilities", { c }),
  // useProxy: false = direct connection (no proxy env at all), true = the
  // proxy configured in settings (the backend errors when it is unset).
  launchProfile: (
    id: string,
    workspace: string | null,
    useProxy = false,
  ): Promise<LaunchResult> =>
    invoke("launch_profile", { id, workspace, useProxy }),
  // Official-account login: runs silently in the background (opens browser
  // directly, no terminal window) and returns the final login result.
  loginProfile: (id: string, useProxy?: boolean): Promise<LoginResult> =>
    invoke("login_profile", { id, useProxy }),
  // Official-account login for a not-yet-saved editor draft. The draft id
  // becomes the saved profile id, so the isolated home keeps the login.
  loginDraft: (
    draft: { id: string; cli: Cli; model: string },
    useProxy?: boolean,
  ): Promise<LoginResult> => invoke("login_draft", { draft, useProxy }),
  getOfficialLoginStatus: (
    id: string,
    cli: Cli,
  ): Promise<OfficialLoginStatus> =>
    invoke("get_official_login_status", { id, cli }),
  listSessions: (): Promise<Session[]> => invoke("list_sessions"),
  listSessionUsage: (): Promise<SessionUsage[]> => invoke("list_session_usage"),
  getServerCache: (profile_id: string): Promise<ServerCacheStats> =>
    invoke("get_server_cache", { profileId: profile_id }),
  exportUsageCsv: (path: string): Promise<CsvExport> =>
    invoke("export_usage_csv", { path }),
  // useProxy: per-resume proxy override (see launchProfile).
  resumeSession: (session_id: string, useProxy = false): Promise<LaunchResult> =>
    invoke("resume_session", { sessionId: session_id, useProxy }),
  setSessionPinned: (session_id: string, pinned: boolean): Promise<void> =>
    invoke("set_session_pinned", { sessionId: session_id, pinned }),
  setSessionTitle: (session_id: string, title: string): Promise<void> =>
    invoke("set_session_title", { sessionId: session_id, title }),
  deleteSession: (session_id: string): Promise<void> =>
    invoke("delete_session", { sessionId: session_id }),
  clearUnpinnedSessions: (): Promise<number> =>
    invoke("clear_unpinned_sessions"),
  // force=true bypasses the backend's 30s status cache (About re-check).
  getStatus: (force?: boolean): Promise<Status> => invoke("get_status", { force }),
  getSettings: (): Promise<SettingsData> => invoke("get_settings"),
  saveSettings: (s: SettingsDraft): Promise<void> => invoke("save_settings", { s }),
  // Session pool: status (path + contents) and migration to a new path
  // (stops the open agent-switch sessions first, then moves the homes).
  getPoolStatus: (): Promise<PoolStatus> => invoke("get_pool_status"),
  migratePoolTo: (path: string): Promise<PoolMigrationResult> =>
    invoke("migrate_pool_to", { path }),
  pathExists: (path: string): Promise<boolean> => invoke("path_exists", { path }),
  getLogs: (lines?: number): Promise<LogsResult> => invoke("get_logs", { lines }),
  detectTerminals: (): Promise<TerminalInfo[]> => invoke("detect_terminals"),
  // Built-in updates: force=true bypasses the backend's 6 h check cache.
  checkForUpdate: (force?: boolean): Promise<UpdateInfo> =>
    invoke("check_for_update", { force }),
  // Downloads + verifies + prepares the install; the app must then call
  // exitApp() (the detached platform installer swaps the running app and
  // relaunches it). "update-progress" events carry the download progress.
  startUpdate: (): Promise<string> => invoke("start_update"),
  exitApp: (): Promise<void> => invoke("exit_app"),
};

/** Backend errors reject with a plain string; normalize any other shape. */
export function errorMessage(e: unknown): string {
  if (typeof e === "string") return e;
  if (e instanceof Error) return e.message;
  try {
    return JSON.stringify(e);
  } catch {
    return String(e);
  }
}
