// Bilingual UI strings (Chinese / English) with a one-click top-right
// toggle. Plain string dictionary — no i18n framework (spec: keep it
// simple). The choice persists in localStorage and defaults to zh.

import {
  createContext,
  useContext,
  useState,
  type ReactNode,
} from "react";

export type Lang = "zh" | "en";

// English is the reference shape; ZH must cover every key (type-checked).
const EN = {
  // App shell
  topbarSub: "Codex / Claude provider manager",
  langToggleTitle: "Switch language",
  navProfiles: "Providers",
  navSessions: "Sessions",
  navAbout: "About",
  // About page
  aboutDesc:
    "Launch Codex / Claude in isolated per-profile runtimes: independent routing, resumable sessions, and keys kept out of generated runtime files.",
  aboutCliTitle: "CLI environment",
  aboutRecheck: "Re-check",
  aboutInstalled: "installed",
  aboutMissing: "not found on this machine",
  aboutInstallHint: "Install it, then click Re-check:",
  aboutCodexName: "Codex CLI (OpenAI protocol)",
  aboutClaudeName: "Claude CLI (Anthropic protocol)",
  aboutDataTitle: "Data location",
  aboutDataDir: "Provider & session data live in",
  // List view
  profilesTitle: "Providers",
  addBtn: "Add",
  listError: "Failed to load providers: {err}",
  emptyState: "No providers yet.",
  emptyHint: 'Run agent-switch add from the CLI, or click Add.',
  cardModel: "model",
  cardBaseUrl: "base_url",
  cardProvider: "provider",
  cardCli: "cli",
  cardApiKey: "api key",
  cardAuth: "auth",
  officialLoggedIn: "Signed in (official)",
  officialNotLoggedIn: "Not signed in",
  officialProxyRequired:
    "Official direct requires a global proxy — configure proxy host and port in Settings first.",
  officialProxyLockedLabel: "Proxy required",
  officialProxyLockedHint:
    "Official direct providers must always route through the global proxy configured in Settings.",
  officialProxyReady: "Global proxy ready ({addr})",
  officialNeedProxyAction: "Configure proxy",
  officialNeedProxyCard: "Proxy missing",
  officialReloginBtn: "Re-login",
  officialLoginCardTitle: "Official account signed in — click to re-login",
  cardUseProxy: "Default proxy",
  cardUseProxyHint: "Always use the configured global proxy on launch & resume",
  cardUseProxyNeedConfig:
    "Default proxy enabled — configure proxy host and port in Settings first.",
  cardUseProxyFail: "Failed to update proxy setting: {err}",
  fProfileUseProxy: "Use configured proxy by default",
  profileUseProxyHint:
    "When enabled, launches and resumed sessions always use the global proxy; per-session switching is locked until turned off here.",
  launchProxyLockedHint:
    "Locked to proxy by this provider — turn off Default proxy on the provider to launch direct.",
  sessionProxyLockedTip:
    "Locked to proxy by provider — turn off Default proxy on the provider to switch",
  keyConfigured: "configured",
  keyMissing: "missing",
  launchBtn: "Launch",
  editBtn: "Edit",
  deleteBtn: "Delete",
  confirmDelete: 'Delete provider "{name}"?\nThis removes its TOML file.',
  toastDeleted: "deleted {name}",
  toastDeleteFailed: "delete failed: {err}",
  toastSaved: "saved",
  statusLoading: "loading status…",
  profilesCount: "{n} providers",
  // Provider categories
  typeRelay: "relay",
  typeOpenaiComp: "OpenAI Compatible (self-hosted)",
  typeOfficial: "Official (vendor direct)",
  typeRelayOpt: "Relay",
  typeOpenaiCompOpt: "Self-hosted (vLLM / SGLang / Ollama)",
  typeOfficialOpt: "Official (OpenAI / Anthropic)",
  typeOpenaiCompHint:
    "Works with any OpenAI-protocol endpoint: vLLM, SGLang, llama.cpp, Ollama, or other self-hosted inference.",
  typeOfficialHint:
    "Direct to the vendor API — the official endpoint is built in and never overridden. Key is optional: leave it empty and use the Login action to sign in with a subscription account (Codex OAuth / Claude Pro/Max). The account stays inside this provider's isolated home.",
  // Editor
  editorLoad: "Loading provider…",
  editorLoadError: "Failed to load provider: {err}",
  back: "Back",
  editTitle: "Edit provider: {name}",
  newTitle: "New provider",
  fName: "Display Name",
  fNamePh: "My Provider A",
  fDesc: "Description",
  fDescPh: "Optional notes",
  fCli: "CLI / Protocol",
  fType: "Provider Type",
  fBaseUrl: "Base URL",
  basePhCodex: "https://api.example.com/v1",
  basePhClaude: "https://your-relay.example.com (no /v1)",
  fKey: "API Key",
  keyPh: "sk-…",
  showKey: "Show",
  hideKey: "Hide",
  fModel: "Default Model",
  modelPhCodex: "gpt-5.6",
  modelPhClaude: "claude-sonnet-4-5",
  fetchModelsBtn: "Fetch model list",
  fetchingModels: "Fetching…",
  modelsFound: "Found {n} models",
  modelsNotFound: "no models reported by the server",
  modelsSynced: "Model list synced: {a} added, {b} removed",
  fModelList: "Model List",
  modelListPh: "gpt-5.6-sol, gpt-6 … (comma/space separated, editable)",
  modelListHint:
    "Synced strictly from the server on every fetch: models the upstream no longer offers are removed, new ones are added (the default model is always kept). Written to the model catalog — switch with /model in the TUI.",
  modelCustomOpt: "Custom… (type a model id)",
  modelFromList: "Choose from the fetched list",
  modelHintCodex: "Stored as model in the generated Codex config.toml.",
  modelHintClaude: "Injected as ANTHROPIC_MODEL at launch.",
  fContextWindow: "Context Window (tokens, optional)",
  contextWindowPh: "auto-fills from the server's max_model_len",
  contextWindowHint:
    "Context window in tokens. Claude: injected as CLAUDE_CODE_MAX_CONTEXT_TOKENS (needed for gateway aliases); Codex: written into the generated model catalog. Auto-filled when the provider advertises max_model_len.",
  contextWindowInvalid: "Context window must be a positive integer.",
  fEffort: "Reasoning effort (optional)",
  effortPh: "e.g. xhigh, medium, low",
  effortHint:
    "Claude: injected as CLAUDE_CODE_EFFORT_LEVEL. Use the highest level the model supports (max on 5th-gen); detection fills the real ladder.",
  effortHintCodex:
    "Written as model_reasoning_effort in the generated Codex config. The TUI picker's own choice still wins after launch.",
  fMaxOutput: "Max output tokens (optional)",
  maxOutputPh: "e.g. 128000",
  maxOutputHint:
    "Claude only — the model/relay ceiling for one response, injected as CLAUDE_CODE_MAX_OUTPUT_TOKENS. 128000 is the 5th-gen maximum; Claude Code lowers it to a model's own cap.",
  maxOutputInvalid: "Max output tokens must be a positive integer.",
  fAutoCompact: "Auto-compact window (tokens, optional)",
  autoCompactPh: "e.g. 750000 — leaves room for max output",
  autoCompactHint:
    "Claude: CLAUDE_CODE_AUTO_COMPACT_WINDOW; Codex: auto_compact_token_limit. Keep it below the context window so compaction happens before the provider's limit.",
  autoCompactInvalid: "Auto-compact window must be a positive integer.",
  autoCompactTooBig: "Auto-compact window must be below the context window.",
  fCapabilities: "Model capabilities",
  capabilitiesHint:
    "Detect the model's effort ladder, context window, output ceiling and a safe auto-compact point. \"Detect effort levels\" sends one 16-token request per candidate; \"Use recommended config\" only reads the local catalog and the server's advertised max_model_len.",
  capProbeBtn: "Detect effort levels",
  capProbing: "Detecting…",
  capRecommendBtn: "Use recommended config",
  capRecommending: "Applying…",
  capProbeVerified: "Provider confirmed effort: {effort}",
  capProbeCatalog:
    "Provider did not validate effort; using the local model catalog.",
  capRecommendOk: "Recommended values applied.",
  capFail: "Detection failed: {err}",
  capNeedModel: "Enter a model id first.",
  edEyebrowNew: "New provider",
  edEyebrowEdit: "Edit provider",
  edUntitled: "Untitled provider",
  edSecBasic: "Basics",
  edSecBasicSub: "Name and note — only shown in the provider list",
  edSecConnection: "Connection",
  edSecConnectionSub: "Protocol, endpoint and authentication",
  edSecModel: "Model",
  edSecModelSub: "Used at launch and written into the model catalog",
  edCapabilitiesSub: "Effort, context window and compaction budget",
  edAdvanced: "Advanced options",
  edWhy: "Why these values?",
  edWhyDetail:
    "Effort is the deepest level the provider accepts. Context is the model's own window; auto-compact stays below it and leaves room for the output ceiling.",
  edMetricEffort: "Effort",
  edMetricContext: "Context",
  edMetricOutput: "Max output",
  edMetricCompact: "Auto-compact",
  edNotSet: "Not set",
  edMetricUnset: "not set",
  edVerified: "verified by provider",
  edCatalogSource: "from local catalog",
  edNotProbed: "not probed",
  edManualValue: "manual value",
  edCliSource: "from installed Codex CLI",
  effortDefault: "Default (not set)",
  effortCustomPh: "Default",
  effortUnknownHint:
    "This model declares no reasoning levels. Leave it empty for the provider default, or type a value manually; detection only confirms what the provider validates.",
  contextUnknownHint:
    "No context window yet. Click “Detect & recommend” (or type it) so auto-compact can be computed.",
  capDetectApplyBtn: "Auto-detect",
  capEmptyTitle: "Capabilities not detected yet",
  capEmptyHint:
    "Click “Detect & recommend” to fill reasoning levels, context window and the compact budget automatically. You can also type values manually.",
  capNoLevels:
    "No declared effort levels; context/compact were filled from detection. Type an effort manually if needed.",
  edModelCount: "{n} models",
  edFooterHint: "Changes apply only after you save.",
  fCaCert: "CA certificate (optional)",
  caCertHint:
    "PEM path for a self-hosted HTTPS endpoint whose certificate uses a private CA.",
  fAuthMode: "Key mode",
  authBearer: "Bearer — ANTHROPIC_AUTH_TOKEN",
  authApiKey: "x-api-key — ANTHROPIC_API_KEY",
  keyPhOfficial: "optional — or sign in with a subscription via Login",
  loginBtn: "Log in (official account)",
  loggingIn: "Signing in…",
  loginInProgress: "Browser opened — finish signing in there…",
  loginSuccess: "✓ Signed in to official account",
  loginSuccessDraft: "✓ Signed in — click Save to keep this provider.",
  loginStarted: "Browser opened — finish signing in there.",
  loginStartedDraft:
    "Browser opened — finish signing in there, then click Save to keep this provider.",
  loginFail: "Login failed: {err}",
  loginHint:
    "Signs in via browser in the background inside this provider's isolated home (no terminal window). Credentials stay isolated from other providers and global ~/.codex / ~/.claude.",
  testBtn: "Test Connection",
  testing: "Testing…",
  testOk: "✓ Success",
  modelsCount: "{n} models",
  testFail: "✗ Failed — {msg}",
  saveError: "Save failed: {err}",
  cancel: "Cancel",
  save: "Save",
  saving: "Saving…",
  // Launch page
  launchTitleCodex: "Launch Codex",
  launchTitleClaude: "Launch Claude",
  fWorkspace: "Workspace",
  wsPh: "leave empty for current directory",
  pickDir: "Browse…",
  clearWs: "Clear",
  launchBtnCodex: "Launch Codex",
  launchBtnClaude: "Launch Claude",
  launching: "Launching…",
  launchFailed: "Launch failed: {err}",
  launchCliMissing:
    "The {cli} CLI is unavailable or its installation is damaged. Check free disk space, install or repair it, then press Re-check.",
  launchStartedCodex: "Codex started in a new terminal window.",
  launchStartedClaude: "Claude started in a new terminal window.",
  // Connection mode (launch modal + session pool)
  fConnMode: "Connection",
  connModeTip:
    "Connection mode: direct, or via the proxy configured in Settings",
  connDirect: "Direct",
  connProxy: "Proxy",
  connDirectHint: "All traffic goes direct, no proxy.",
  proxyVia: "via {host}:{port}",
  proxyNotConfigured:
    "No proxy configured yet — set the proxy host and port in Settings first.",
  goSettings: "Go to Settings",
  backToList: "Back to providers",
  // Sessions pool page
  sessionsTitle: "Session pool",
  sessionsEmpty: "No sessions yet.",
  sessionsEmptyHint: "Launch a provider once — its conversations will show up here.",
  sessionRefresh: "Refresh",
  sessionResume: "Resume",
  sessionProxyTip: "Connection mode for resuming this session",
  sessionProxyNeedConfig: "No proxy configured — set one in Settings first",
  sessionAttach: "Attach background session",
  sessionAttached: "Opened a terminal to attach to the existing background session.",
  sessionStarting: "Starting",
  sessionUnknown: "Unable to verify status",
  resuming: "Resuming…",
  sessionOpen: "Open",
  sessionAlreadyOpen: "Session already open — close the running terminal first.",
  sessionResumed: "Opened a terminal to resume the session. Check the terminal for startup errors.",
  sessionResumeFail: "Resume failed: {err}",
  sessionNoProfile: "Provider deleted — cannot resume",
  sessionCwd: "workspace",
  sessionSearchPh: "Search by title…",
  sessionPin: "Pin to top",
  sessionUnpin: "Unpin",
  sessionRename: "Set title",
  sessionTitlePh: "Session title",
  sessionRenameOpenHint:
    "Only changes the AGS display name; the running transcript is not rewritten.",
  sessionDelete: "Delete session",
  confirmDeleteSession:
    'Delete session "{id}"?\nThis removes its transcript file.',
  sessionDeleteFail: "Delete failed: {err}",
  clearUnpinnedBtn: "Clear unpinned",
  clearingUnpinned: "Clearing…",
  confirmClearUnpinned:
    "Delete all {n} unpinned session(s)? Pinned and currently open sessions are kept.",
  clearUnpinnedDone: "Cleared {n} unpinned session(s).",
  clearUnpinnedNone: "Nothing to clear — every session is pinned or open.",
  clearUnpinnedFail: "Clear failed: {err}",
  pinFail: "Pin action failed: {err}",
  titleFail: "Failed to set title: {err}",
  sessionsFiltered: "showing {a} of {b} sessions",
  noSearchResults: "No sessions match \"{q}\".",
  pageOf: "Page {a} / {b}",
  prevPage: "← Prev",
  nextPage: "Next →",
  relJustNow: "just now",
  relMinAgo: "{n} min ago",
  relHourAgo: "{n} h ago",
  relDayAgo: "{n} d ago",
  // Settings page
  navSettings: "Settings",
  settingsTitle: "Settings",
  settingsRunTitle: "Run configuration",
  fDangerous: "Start in dangerous mode (bypass all approvals & sandbox)",
  dangerousHint:
    "When enabled, every launch — including session resume — runs with the bypass flag (codex --dangerously-bypass-approvals-and-sandbox / claude --dangerously-skip-permissions). No approval prompts at all. Use only in trusted environments.",
  fProxyHost: "Proxy host (IP / domain)",
  proxyHostPh: "e.g. 127.0.0.1 — empty means direct connection",
  fProxyPort: "Proxy port",
  proxyPh: "7897",
  proxyHint:
    "When set, every launched Codex / Claude routes all traffic through this HTTP proxy (no direct connections) — the connection test, the model-list fetch and the update download do the same. localhost and 127.0.0.1 always bypass it, so self-hosted vLLM / SGLang still work.",
  proxyPortInvalid: "Proxy port must be a number between 1 and 65535.",
  settingsTerminalTitle: "Terminal",
  terminalAuto: "Auto-detect (recommended)",
  terminalAutoHint: "Detected on this machine: {list}",
  noTerminals: "None detected — pin a custom path below.",
  terminalCustom: "Custom path",
  terminalPh: "Full path to the terminal executable",
  pickTerminal: "Choose terminal…",
  terminalHint:
    "The start script opens in this terminal. If a pinned terminal stops existing, the app falls back to auto-detection and tells you.",
  settingsLogTitle: "Logs",
  logRefresh: "Refresh",
  logEmpty: "No log entries yet.",
  logPathLabel: "file",
  settingsSave: "Save settings",
  settingsSaving: "Saving…",
  settingsSaved: "Settings saved.",
  settingsSaveFail: "Save settings failed: {err}",
  settingsLoadFail: "Load settings failed: {err}",
  settingsLogLoadFail: "Load logs failed: {err}",
  // Settings page — per-item editing
  saveChanges: "Save changes",
  savedFlash: "Saved",
  editHint: "Click to edit — Enter saves, Esc cancels",
  statusOn: "on",
  statusOff: "off",
  proxyStatusOn: "enabled — traffic via {host}:{port}",
  proxyStatusOff: "disabled — direct connection",
  terminalStatusAuto: "auto-detect — {n} terminal(s) on this machine",
  terminalStatusOk: "available",
  terminalStatusBad: "path not found",
  // Settings page — session pool
  poolTitle: "Session pool",
  poolPathLabel: "Pool location",
  poolCurrentLabel: "current",
  poolContents: "{homes} provider home(s) · {sessions} session(s)",
  poolHint:
    "Every provider runs in an isolated home inside this folder. Changing the location stops all open agent-switch sessions, then moves every home to the new folder — transcripts are kept.",
  poolStatusDefault: "default location",
  poolStatusCustom: "custom location",
  poolStatusMissing: "folder does not exist yet",
  poolLegacy: "{n} home(s) left in the old runtime/ folder",
  poolOpen: "{n} session(s) open now",
  poolSave: "Save & migrate",
  poolMigrating: "Migrating…",
  poolMigrateConfirm:
    "Migrate the session pool to\n{path}?\n\n{n} open session(s) will be stopped:\n{list}",
  poolNoChange: "The path has not changed.",
  poolMigrated: "Migrated {n} home(s) to the new location.",
  poolStopped: "Stopped {n} process(es) across {sessions} session(s).",
  poolFailures: "{n} item(s) could not be moved:",
  poolMigrateFail: "Migration failed: {err}",
  // About page — open-source declaration
  aboutOssTitle: "Open source",
  aboutOssBody:
    "Agent Switch is free & open source: you can use, modify and share it. Source code, issues and releases live on GitHub:",
  aboutOssLink: "github.com/AntyRia/agent-switch",
  // About page — acknowledgements
  aboutThanksTitle: "Acknowledgments",
  aboutThanksLdo:
    "linux.do — an open technical community; thank you for the discussions and feedback.",
  aboutThanksHyperRoute:
    "HyperRoute — model relay (GPT / Claude) that works out of the box; thank you for the support.",
  // Built-in updates
  aboutUpdateTitle: "Updates",
  aboutUpdateBody:
    "Agent Switch checks the official GitHub releases for new versions. An update replaces the app itself only — your providers, sessions and keys are kept.",
  updateCheck: "Check for updates",
  updateChecking: "Checking…",
  updateLatest: "You are on the latest version (v{v}).",
  updateLatestCached:
    "Latest version is v{v} (cached result — the network check failed, so this may be outdated).",
  updateUnreachable: "Could not reach the update server — try again later.",
  updateCheckFail: "Update check failed: {err}",
  updateModalTitle: "New version available",
  updateModalBody:
    "Agent Switch v{latest} has been published. Update now? Your providers, sessions and keys are not touched.",
  updateLater: "Later",
  updateNow: "Update now",
  updateRetry: "Retry",
  updateDownloading: "Downloading update… {pct}%",
  updateFinishing: "Verifying and preparing restart…",
  updateRestart: "Update complete — restarting…",
  updateFail: "Update failed: {err}",
} as const;

export type TKey = keyof typeof EN;

const ZH: Record<TKey, string> = {
  // App shell
  topbarSub: "Codex / Claude 供应商配置管理",
  langToggleTitle: "切换语言",
  navProfiles: "配置供应商",
  navSessions: "会话池",
  navAbout: "关于",
  // About page
  aboutDesc:
    "以独立的隔离环境启动 Codex / Claude：路由互相独立、会话可恢复，密钥不会写入生成的运行时文件。",
  aboutCliTitle: "CLI 环境",
  aboutRecheck: "重新检测",
  aboutInstalled: "已安装",
  aboutMissing: "未检测到",
  aboutInstallHint: "请先安装，然后点「重新检测」：",
  aboutCodexName: "Codex CLI（OpenAI 协议）",
  aboutClaudeName: "Claude CLI（Anthropic 协议）",
  aboutDataTitle: "数据存储",
  aboutDataDir: "供应商与会话数据位于",
  // List view
  profilesTitle: "配置供应商",
  addBtn: "新建",
  listError: "加载供应商失败：{err}",
  emptyState: "还没有供应商。",
  emptyHint: "在终端运行 agent-switch add，或点击新建。",
  cardModel: "模型",
  cardBaseUrl: "接口地址",
  cardProvider: "类型",
  cardCli: "CLI",
  cardApiKey: "API Key",
  cardAuth: "认证状态",
  officialLoggedIn: "已登录（官方账号）",
  officialNotLoggedIn: "未登录",
  officialProxyRequired:
    "官方直连必须先配置全局代理——请先前往「设置」填写代理地址与端口后再登录、获取模型或保存。",
  officialProxyLockedLabel: "强制使用代理",
  officialProxyLockedHint:
    "官方直连必须走「设置」中配置的全局代理，不支持直连。",
  officialProxyReady: "全局代理已就绪（{addr}）",
  officialNeedProxyAction: "去配置代理",
  officialNeedProxyCard: "未配代理",
  officialReloginBtn: "重新登录",
  officialLoginCardTitle: "官方账号已登录——点击可重新登录",
  cardUseProxy: "默认使用代理",
  cardUseProxyHint: "开启后该供应商的启动与恢复会话将固定走已配置的全局代理",
  cardUseProxyNeedConfig:
    "已开启默认使用代理，请先在「设置」页填写全局代理地址与端口。",
  cardUseProxyFail: "更新代理开关失败：{err}",
  fProfileUseProxy: "默认使用已配置的代理",
  profileUseProxyHint:
    "开启后，该供应商的启动与恢复会话将固定走全局代理，会话池内不可单独切换，关闭此开关后恢复可切换。",
  launchProxyLockedHint:
    "已在供应商中开启「默认使用代理」，如需直连请先关闭供应商里的开关。",
  sessionProxyLockedTip:
    "已在供应商中开启「默认使用代理」，关闭供应商里的开关后可切换",
  keyConfigured: "已配置",
  keyMissing: "缺失",
  launchBtn: "启动",
  editBtn: "编辑",
  deleteBtn: "删除",
  confirmDelete: "删除供应商 “{name}”？\n将移除其 TOML 文件。",
  toastDeleted: "已删除 {name}",
  toastDeleteFailed: "删除失败：{err}",
  toastSaved: "已保存",
  statusLoading: "正在加载状态…",
  profilesCount: "{n} 个供应商",
  // Provider categories
  typeRelay: "中转站",
  typeOpenaiComp: "OpenAI 兼容（自部署）",
  typeOfficial: "官方直连",
  typeRelayOpt: "中转站",
  typeOpenaiCompOpt: "自部署（vLLM / SGLang / Ollama）",
  typeOfficialOpt: "官方直连（OpenAI / Anthropic）",
  typeOpenaiCompHint:
    "兼容任意 OpenAI 协议端点：vLLM、SGLang、llama.cpp、Ollama 等本地或自部署推理服务。",
  typeOfficialHint:
    "直连官方 API——内置官方端点，从不覆盖接口地址。Key 可选：留空后用「登录」以订阅账号登录（Codex OAuth / Claude Pro/Max）。账号只保存在该供应商的隔离目录内。",
  // Editor
  editorLoad: "正在加载供应商…",
  editorLoadError: "加载供应商失败：{err}",
  back: "返回",
  editTitle: "编辑供应商：{name}",
  newTitle: "新建供应商",
  fName: "显示名称",
  fNamePh: "我的服务商 A",
  fDesc: "备注",
  fDescPh: "可选备注",
  fCli: "CLI / 协议",
  fType: "Provider 类型",
  fBaseUrl: "Base URL",
  basePhCodex: "https://api.example.com/v1",
  basePhClaude: "https://你的中转站.example.com（不带 /v1）",
  fKey: "API Key",
  keyPh: "sk-…",
  showKey: "显示",
  hideKey: "隐藏",
  fModel: "默认模型",
  modelPhCodex: "gpt-5.6",
  modelPhClaude: "claude-sonnet-4-5",
  fetchModelsBtn: "获取模型列表",
  fetchingModels: "获取中…",
  modelsFound: "找到 {n} 个模型",
  modelsNotFound: "服务器未返回模型",
  modelsSynced: "模型列表已同步：新增 {a} 个，移除 {b} 个",
  fModelList: "模型列表",
  modelListPh: "gpt-5.6-sol、gpt-6 …（逗号/空格分隔，可手动补充）",
  modelListHint:
    "每次获取时与服务器严格同步：上游已下线的模型会被删除，新模型会新增（默认模型始终保留），并写入模型目录——TUI 内 /model 可切换。",
  modelCustomOpt: "自定义…（输入模型 ID）",
  modelFromList: "从获取的列表中选择",
  modelHintCodex: "将写入生成的 Codex config.toml（model 字段）。",
  modelHintClaude: "启动时作为 ANTHROPIC_MODEL 环境变量注入。",
  fContextWindow: "上下文窗口（token，可选）",
  contextWindowPh: "获取模型列表时自动填入",
  contextWindowHint:
    "上下文窗口（token）。Claude 注入 CLAUDE_CODE_MAX_CONTEXT_TOKENS（中转别名必需）；Codex 写入生成的模型目录。服务器上报 max_model_len 时自动填入。",
  contextWindowInvalid: "上下文窗口必须是正整数。",
  fEffort: "推理强度（可选）",
  effortPh: "如 xhigh / medium / low",
  effortHint:
    "Claude 注入 CLAUDE_CODE_EFFORT_LEVEL。填该模型支持的最高档（第五代用 max）；探测会填入真实可用档位。",
  effortHintCodex:
    "写入生成的 Codex config.toml（model_reasoning_effort）。启动后 TUI 里手动选的档位仍然优先。",
  fMaxOutput: "输出上限（可选）",
  maxOutputPh: "如 128000",
  maxOutputHint:
    "仅 Claude——模型/中转站单次响应的上限，注入为 CLAUDE_CODE_MAX_OUTPUT_TOKENS。第五代上限 128000；模型本身上限更低时 Claude Code 会自动下调。",
  maxOutputInvalid: "输出上限必须是正整数。",
  fAutoCompact: "自动压缩窗口（token，可选）",
  autoCompactPh: "如 750000——给输出上限留出空间",
  autoCompactHint:
    "Claude 注入 CLAUDE_CODE_AUTO_COMPACT_WINDOW；Codex 写入 auto_compact_token_limit。必须小于上下文窗口，才能在撞到提供商上限前自动压缩。",
  autoCompactInvalid: "自动压缩窗口必须是正整数。",
  autoCompactTooBig: "自动压缩窗口必须小于上下文窗口。",
  fCapabilities: "模型能力",
  capabilitiesHint:
    "自动探测该模型的思考档位、上下文窗口、输出上限和安全的自动压缩点。「探测思考档位」会按候选档位各发一次 16 token 请求；「使用推荐配置」只读本地模型目录和服务器上报的 max_model_len。",
  capProbeBtn: "探测思考档位",
  capProbing: "探测中…",
  capRecommendBtn: "使用推荐配置",
  capRecommending: "应用中…",
  capProbeVerified: "提供商已确认思考档位：{effort}",
  capProbeCatalog: "提供商不校验 effort，按本地模型目录推荐。",
  capRecommendOk: "已应用推荐配置。",
  capFail: "探测失败：{err}",
  capNeedModel: "请先填写模型 ID。",
  edEyebrowNew: "新建供应商",
  edEyebrowEdit: "编辑供应商",
  edUntitled: "未命名供应商",
  edSecBasic: "基本信息",
  edSecBasicSub: "名称与备注——只影响列表显示",
  edSecConnection: "连接配置",
  edSecConnectionSub: "协议、端点与鉴权",
  edSecModel: "模型",
  edSecModelSub: "启动时使用，并写入模型目录",
  edCapabilitiesSub: "思考强度、上下文窗口与压缩预算",
  edAdvanced: "高级选项",
  edWhy: "为什么是这些值？",
  edWhyDetail:
    "思考强度取提供商接受的最高档；上下文使用模型真实窗口；自动压缩必须低于它，并为输出上限留出空间。",
  edMetricEffort: "思考强度",
  edMetricContext: "上下文窗口",
  edMetricOutput: "单次输出",
  edMetricCompact: "自动压缩",
  edNotSet: "未设置",
  edMetricUnset: "未设置",
  edVerified: "提供商已确认",
  edCatalogSource: "本地目录推荐",
  edNotProbed: "未探测",
  edManualValue: "手动设置",
  edCliSource: "来自已安装的 Codex CLI",
  effortDefault: "默认（不设置）",
  effortCustomPh: "默认",
  effortUnknownHint:
    "该模型没有声明思考档位。留空表示使用提供商默认；也可以手动输入。探测只确认提供商标明支持的档位。",
  contextUnknownHint:
    "还没拿到上下文窗口。点「探测并推荐」或手动填写后，才会计算自动压缩。",
  capDetectApplyBtn: "自动探测",
  capEmptyTitle: "模型能力尚未检测",
  capEmptyHint:
    "点「探测并推荐」自动填入思考档位、上下文窗口和压缩预算；也可以直接手动填写。",
  capNoLevels:
    "该模型没有声明思考档位；上下文/压缩已按探测结果填入，需要时请手动填写思考强度。",
  edModelCount: "{n} 个模型",
  edFooterHint: "修改只有保存后才会生效。",
  fCaCert: "CA 证书（可选）",
  caCertHint: "自建 HTTPS 且使用私有 CA 时，填 PEM 路径。",
  fAuthMode: "Key 传递方式",
  authBearer: "Bearer — ANTHROPIC_AUTH_TOKEN",
  authApiKey: "x-api-key — ANTHROPIC_API_KEY",
  keyPhOfficial: "可选——也可用下方「登录」以订阅账号登录",
  loginBtn: "登录（官方账号）",
  loggingIn: "登录中…",
  loginInProgress: "已打开浏览器——请在浏览器中完成授权登录…",
  loginSuccess: "✓ 官方账号登录成功",
  loginSuccessDraft: "✓ 官方账号登录成功——点击「保存」即可保留此供应商。",
  loginStarted: "已打开浏览器——请在浏览器中完成授权登录。",
  loginStartedDraft:
    "已打开浏览器——请在浏览器中完成授权登录，完成后点击「保存」即可保留登录状态。",
  loginFail: "登录失败：{err}",
  loginHint:
    "在后台静默拉起浏览器完成官方授权登录（不弹出终端黑框）。账号凭据仅保存在该供应商的隔离目录，不影响其他供应商与全局 ~/.codex / ~/.claude。",
  testBtn: "测试连接",
  testing: "测试中…",
  testOk: "✓ 成功",
  modelsCount: "{n} 个模型",
  testFail: "✗ 失败 — {msg}",
  saveError: "保存失败：{err}",
  cancel: "取消",
  save: "保存",
  saving: "保存中…",
  // Launch page
  launchTitleCodex: "启动 Codex",
  launchTitleClaude: "启动 Claude",
  fWorkspace: "工作目录",
  wsPh: "留空则使用当前目录",
  pickDir: "选择目录…",
  clearWs: "清空",
  launchBtnCodex: "启动 Codex",
  launchBtnClaude: "启动 Claude",
  launching: "启动中…",
  launchFailed: "启动失败：{err}",
  launchCliMissing:
    "{cli} CLI 不可用或安装损坏。请检查磁盘空间，安装或修复后点击「重新检测」：",
  launchStartedCodex: "已在新终端窗口中启动 Codex。",
  launchStartedClaude: "已在新终端窗口中启动 Claude。",
  // 连接方式（启动弹窗 + 会话池）
  fConnMode: "连接方式",
  connModeTip: "连接方式：直连，或走「设置」中配置的代理",
  connDirect: "直连",
  connProxy: "代理",
  connDirectHint: "全部流量直连，不走代理。",
  proxyVia: "经 {host}:{port} 代理",
  proxyNotConfigured: "尚未配置代理——请先在「设置」页填写代理地址与端口。",
  goSettings: "去配置",
  backToList: "返回供应商列表",
  // Sessions pool page
  sessionsTitle: "会话池",
  sessionsEmpty: "还没有历史会话。",
  sessionsEmptyHint: "先启动一次供应商，其对话记录会出现在这里。",
  sessionRefresh: "刷新",
  sessionResume: "恢复",
  sessionProxyTip: "恢复该会话时的连接方式",
  sessionProxyNeedConfig: "尚未配置代理——请先在「设置」页配置",
  sessionAttach: "连接后台会话",
  sessionAttached: "已打开终端，连接原后台会话。",
  sessionStarting: "正在启动",
  sessionUnknown: "状态待确认",
  resuming: "恢复中…",
  sessionOpen: "已打开",
  sessionAlreadyOpen: "该会话已打开，请先关闭正在运行的终端再恢复。",
  sessionResumed: "已打开终端恢复会话，请查看终端中的启动结果。",
  sessionResumeFail: "恢复失败：{err}",
  sessionNoProfile: "供应商已删除，无法恢复",
  sessionCwd: "工作目录",
  sessionSearchPh: "按标题搜索…",
  sessionPin: "置顶",
  sessionUnpin: "取消置顶",
  sessionRename: "设置标题",
  sessionTitlePh: "会话标题",
  sessionRenameOpenHint:
    "只修改 AGS 显示名，不会重写运行中的会话文件。",
  sessionDelete: "删除会话",
  confirmDeleteSession: "删除会话 “{id}”？\n将移除其转录文件。",
  sessionDeleteFail: "删除失败：{err}",
  clearUnpinnedBtn: "一键清除非置顶",
  clearingUnpinned: "清除中…",
  confirmClearUnpinned:
    "将删除全部 {n} 个未置顶会话？已置顶与正在运行的会话会被保留。",
  clearUnpinnedDone: "已清除 {n} 个未置顶会话。",
  clearUnpinnedNone: "没有可清除的会话——所有会话均已置顶或正在运行。",
  clearUnpinnedFail: "清除失败：{err}",
  pinFail: "置顶操作失败：{err}",
  titleFail: "设置标题失败：{err}",
  sessionsFiltered: "显示 {a} / {b} 个会话",
  noSearchResults: "没有匹配 “{q}” 的会话。",
  pageOf: "第 {a} / {b} 页",
  prevPage: "← 上一页",
  nextPage: "下一页 →",
  relJustNow: "刚刚",
  relMinAgo: "{n} 分钟前",
  relHourAgo: "{n} 小时前",
  relDayAgo: "{n} 天前",
  // 设置页
  navSettings: "设置",
  settingsTitle: "设置",
  settingsRunTitle: "运行配置",
  fDangerous: "默认以无视风险模式运行（绕过所有审批与沙箱）",
  dangerousHint:
    "勾选后，所有启动（包括恢复会话）都会附加绕过参数（codex --dangerously-bypass-approvals-and-sandbox / claude --dangerously-skip-permissions），不再弹出任何审批提示。请仅在可信环境中使用。",
  fProxyHost: "代理地址（IP / 域名）",
  proxyHostPh: "如 127.0.0.1 —— 留空表示直连",
  fProxyPort: "代理端口",
  proxyPh: "7897",
  proxyHint:
    "设置后，启动的 Codex / Claude 全部流量走该 HTTP 代理（无法直连）；连接测试、获取模型列表与更新下载同样走该代理。localhost 与 127.0.0.1 始终豁免，自部署的 vLLM / SGLang 不受影响。",
  proxyPortInvalid: "代理端口必须是 1–65535 之间的数字。",
  settingsTerminalTitle: "终端",
  terminalAuto: "自动检测（推荐）",
  terminalAutoHint: "本机已检测到：{list}",
  noTerminals: "未检测到——请在下方手动指定路径。",
  terminalCustom: "自定义路径",
  terminalPh: "终端可执行文件的完整路径",
  pickTerminal: "选择终端…",
  terminalHint:
    "启动脚本将在此终端中打开。若固定的终端失效，会自动回退到自动检测并提示你。",
  settingsLogTitle: "日志",
  logRefresh: "刷新",
  logEmpty: "暂无日志。",
  logPathLabel: "文件",
  settingsSave: "保存设置",
  settingsSaving: "保存中…",
  settingsSaved: "设置已保存。",
  settingsSaveFail: "保存设置失败：{err}",
  settingsLoadFail: "加载设置失败：{err}",
  settingsLogLoadFail: "加载日志失败：{err}",
  // 设置页——逐项保存
  saveChanges: "保存修改",
  savedFlash: "已保存",
  editHint: "点击编辑——Enter 保存，Esc 取消",
  statusOn: "已开启",
  statusOff: "未开启",
  proxyStatusOn: "已启用——流量经 {host}:{port} 代理",
  proxyStatusOff: "未启用——直连",
  terminalStatusAuto: "自动检测——本机有 {n} 个终端",
  terminalStatusOk: "可用",
  terminalStatusBad: "路径不存在",
  // 设置页——会话池
  poolTitle: "会话池",
  poolPathLabel: "会话池存储路径",
  poolCurrentLabel: "当前",
  poolContents: "{homes} 个隔离目录 · {sessions} 个会话",
  poolHint:
    "每个供应商都在此文件夹内的独立隔离目录中运行。修改位置会先停止所有由 Agent Switch 启动的正在运行的会话，然后把全部隔离目录迁移到新位置——历史记录全部保留。",
  poolStatusDefault: "默认位置",
  poolStatusCustom: "自定义位置",
  poolStatusMissing: "目录尚不存在",
  poolLegacy: "旧 runtime/ 文件夹中还有 {n} 个目录",
  poolOpen: "当前有 {n} 个会话在运行",
  poolSave: "保存并迁移",
  poolMigrating: "迁移中…",
  poolMigrateConfirm:
    "将把会话池迁移到\n{path}？\n\n{n} 个正在运行的会话将被停止：\n{list}",
  poolNoChange: "路径没有变化。",
  poolMigrated: "已将 {n} 个隔离目录迁移到新位置。",
  poolStopped: "已停止 {n} 个进程（涉及 {sessions} 个会话）。",
  poolFailures: "有 {n} 项无法迁移：",
  poolMigrateFail: "迁移失败：{err}",
  // 关于页——开源声明
  aboutOssTitle: "开源声明",
  aboutOssBody:
    "Agent Switch 免费开源：可自由使用、修改与分享。源代码、问题反馈与版本发布均在 GitHub：",
  aboutOssLink: "github.com/AntyRia/agent-switch",
  // 关于页——特别鸣谢
  aboutThanksTitle: "特别鸣谢",
  aboutThanksLdo:
    "linux.do —— 开放的开源技术社区，感谢大家一直以来的讨论与反馈。",
  aboutThanksHyperRoute:
    "HyperRoute · 超路由 —— 开箱即用的模型中转（GPT / Claude），感谢支持。",
  // 内置更新
  aboutUpdateTitle: "版本更新",
  aboutUpdateBody:
    "Agent Switch 会检查 GitHub 官方发布的新版本。更新只替换应用本身——你的供应商、会话与密钥全部保留。",
  updateCheck: "检查更新",
  updateChecking: "检查中…",
  updateLatest: "当前已是最新版本（v{v}）。",
  updateLatestCached:
    "最新版本为 v{v}（缓存结果——本次网络检查失败，信息可能不是最新的）。",
  updateUnreachable: "无法连接更新服务，请稍后再试。",
  updateCheckFail: "检查更新失败：{err}",
  updateModalTitle: "发现新版本",
  updateModalBody:
    "Agent Switch v{latest} 已发布。现在更新吗？你的供应商、会话与密钥不受影响。",
  updateLater: "稍后",
  updateNow: "立即更新",
  updateRetry: "重试",
  updateDownloading: "正在下载更新… {pct}%",
  updateFinishing: "正在校验并准备重启…",
  updateRestart: "更新完成，正在重启…",
  updateFail: "更新失败：{err}",
};

interface I18nValue {
  lang: Lang;
  /** Translate a key, substituting {placeholders} from vars. */
  t: (key: TKey, vars?: Record<string, string | number>) => string;
  /** Switch language (persisted to localStorage). */
  toggle: () => void;
}

const I18nContext = createContext<I18nValue | null>(null);

const STORAGE_KEY = "agent-switch-lang";

function loadLang(): Lang {
  try {
    const saved = window.localStorage.getItem(STORAGE_KEY);
    return saved === "en" || saved === "zh" ? saved : "zh";
  } catch {
    return "zh";
  }
}

export function I18nProvider({ children }: { children: ReactNode }) {
  const [lang, setLang] = useState<Lang>(loadLang);

  function toggle() {
    setLang((l) => {
      const next: Lang = l === "zh" ? "en" : "zh";
      try {
        window.localStorage.setItem(STORAGE_KEY, next);
      } catch {
        // localStorage unavailable: the toggle still works in-memory.
      }
      return next;
    });
  }

  function t(key: TKey, vars?: Record<string, string | number>): string {
    let s = (lang === "zh" ? ZH : EN)[key];
    if (vars) {
      for (const [k, v] of Object.entries(vars)) {
        s = s.split(`{${k}}`).join(String(v));
      }
    }
    return s;
  }

  return (
    <I18nContext.Provider value={{ lang, t, toggle }}>
      {children}
    </I18nContext.Provider>
  );
}

/** Current language + translator; must be used inside I18nProvider. */
export function useI18n(): I18nValue {
  const ctx = useContext(I18nContext);
  if (!ctx) throw new Error("useI18n must be used inside I18nProvider");
  return ctx;
}
