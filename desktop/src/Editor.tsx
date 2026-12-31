// Editor page: create (id == null) or edit an existing profile.
// Engine-aware: the CLI dropdown (codex/claude) switches the Base URL /
// model placeholders and reveals the key-mode dropdown for claude.
// Legacy provider types (openai-compatible/openai) are mapped to the new
// relay/vllm categories on load and normalized on save.

import { useCallback, useEffect, useState, type ReactNode } from "react";
import {
  AlertTriangle,
  ArrowLeft,
  Check,
  ChevronRight,
  Eye,
  EyeOff,
  KeyRound,
  Lock,
  PlugZap,
  RefreshCw,
  Settings,
  Sparkles,
} from "lucide-react";
import {
  api,
  errorMessage,
  type EffortOption,
  type ModelCapabilities,
  type ModelListResult,
  type Profile,
  type TestResult,
} from "./api";
import { useI18n } from "./i18n";

interface EditorProps {
  /** null = creating a new provider; otherwise the existing profile id.
   *  (The id is an internal, auto-generated UUID — never shown or edited.) */
  id: string | null;
  onBack: () => void;
  onGoSettings: () => void;
  /** Called after a successful save; App navigates back + shows toast. */
  onSaved: () => void;
}

interface FormState {
  id: string;
  name: string;
  description: string;
  cli: "codex" | "claude";
  provider_type: string;
  base_url: string;
  api_key: string;
  model: string;
  // Claude only: reasoning effort, injected as CLAUDE_CODE_EFFORT_LEVEL.
  // Empty = the CLI's default.
  effort: string;
  // Claude only: output cap (tokens), injected as
  // CLAUDE_CODE_MAX_OUTPUT_TOKENS. Empty = the CLI's default.
  max_output_tokens: string;
  // Auto-compact point in tokens (both engines). Empty = the CLI's default.
  auto_compact_window: string;
  // Codex only: context window (tokens) for the generated model catalog.
  // Empty = Codex's default window; auto-filled from the server's
  // max_model_len when fetching the model list.
  context_window: string;
  // Codex only: every known model id, comma/space separated (server list
  // merged with manual entries). Written into the model catalog, which is
  // what the TUI's /model switcher offers.
  model_list: string;
  // Claude only: how the key is sent ("auth_token" = Bearer, the relay
  // convention and default; "api_key" = x-api-key).
  auth_mode: "auth_token" | "api_key";
  // Hidden field: preserved from the loaded profile when editing, defaults
  // to the profile id when creating (same behavior as the CLI `add` command).
  provider_name: string;
  // Hidden field (spec §9): env var name for the API key. Preserved from the
  // loaded profile when editing; null when creating. Not editable in the GUI.
  api_key_env: string | null;
  // Extra CA bundle (PEM path) for a self-hosted HTTPS endpoint.
  ca_cert: string;
  // When true, launches and resumed sessions always use the configured global proxy.
  use_proxy: boolean;
}

type TestState =
  | { status: "idle" }
  | { status: "busy" }
  | { status: "ok"; message: string; model_count: number | null }
  | { status: "fail"; message: string };

const EMPTY_FORM: FormState = {
  id: "",
  name: "",
  description: "",
  cli: "codex",
  provider_type: "relay",
  base_url: "https://",
  api_key: "",
  model: "",
  effort: "",
  max_output_tokens: "",
  auto_compact_window: "",
  context_window: "",
  model_list: "",
  auth_mode: "auth_token",
  provider_name: "",
  api_key_env: null,
  ca_cert: "",
  use_proxy: false,
};

/** Sentinel option value: the user opted out of the fetched model list
 *  and wants a free-text model id instead. */
const MODEL_CUSTOM = "__custom__";

/** Split the model-list field into clean, de-duplicated ids
 *  (comma/semicolon/whitespace separated, both scripts' separators). */
function parseModelList(s: string): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const part of s.split(/[\s,;，；]+/)) {
    const m = part.trim();
    if (m !== "" && !seen.has(m)) {
      seen.add(m);
      out.push(m);
    }
  }
  return out;
}

/** Map a legacy provider type to the current categories. "official"
 *  passes through; a local base URL (localhost / 127.0.0.1) is assumed to
 *  be a self-hosted (vllm) deployment. */
function mapProviderType(type: string, baseUrl: string): string {
  if (type === "openai-compatible") return "vllm";
  if (type === "relay" || type === "vllm" || type === "official") return type;
  const local = /^https?:\/\/(localhost|127\.0\.0\.1)/.test(baseUrl);
  return local ? "vllm" : "relay";
}

/** Compact token count for the capability cards ("1M", "750K"). */
function shortTokens(raw: string): string {
  const n = Number(raw);
  if (!raw.trim() || !Number.isFinite(n) || n <= 0) return "";
  if (n >= 1_000_000) {
    return `${(n / 1_000_000).toFixed(n % 1_000_000 === 0 ? 0 : 1)}M`;
  }
  if (n >= 1_000) return `${Math.round(n / 1_000)}K`;
  return String(n);
}

/** Minimal inline disclosure for optional/advanced fields. */
function EdDisclosure({
  title,
  badge,
  open,
  onToggle,
  children,
}: {
  title: string;
  badge?: string;
  open: boolean;
  onToggle: () => void;
  children: ReactNode;
}) {
  return (
    <div className={`ed-disclosure${open ? " is-open" : ""}`}>
      <button type="button" className="ed-disclosure-btn" onClick={onToggle}>
        <ChevronRight size={14} className="ed-chevron" aria-hidden="true" />
        <span className="ed-disclosure-title">{title}</span>
        {badge != null && <span className="ed-disclosure-badge">{badge}</span>}
      </button>
      <div className="ed-disclosure-body">
        <div className="ed-disclosure-inner">{children}</div>
      </div>
    </div>
  );
}

export default function Editor({ id, onBack, onGoSettings, onSaved }: EditorProps) {
  const { t } = useI18n();
  const editing = id !== null;
  // Give a new draft its final id up front. A subscription login started
  // before Save uses this id for the isolated runtime, then Save reuses the
  // same id, so the credentials stored in that runtime are kept.
  const [form, setForm] = useState<FormState>(() =>
    id === null ? { ...EMPTY_FORM, id: crypto.randomUUID() } : EMPTY_FORM,
  );
  const [loading, setLoading] = useState(editing);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [showKey, setShowKey] = useState(false);
  const [test, setTest] = useState<TestState>({ status: "idle" });
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [proxyHost, setProxyHost] = useState("");
  const [proxyPort, setProxyPort] = useState(0);
  const [officialLoggedIn, setOfficialLoggedIn] = useState(false);
  const [loginBusy, setLoginBusy] = useState(false);
  const [loginPolling, setLoginPolling] = useState(false);
  // Fetched model list (null = not fetched for the current base_url/cli),
  // plus its status message. When non-empty the model field renders as a
  // <select> listing every fetched model (a datalist would filter by the
  // typed value and hide the other entries).
  const [models, setModels] = useState<string[] | null>(null);
  const [modelsBusy, setModelsBusy] = useState(false);
  // True = free-text model input instead of the fetched-list select.
  const [modelCustom, setModelCustom] = useState(false);
  const [modelsMsg, setModelsMsg] = useState<{
    kind: "ok" | "fail";
    text: string;
  } | null>(null);
  // Result line for the official-account login action.
  const [loginMsg, setLoginMsg] = useState<{
    kind: "ok" | "fail";
    text: string;
  } | null>(null);
  // Capability detection: catalog + optional provider probe.
  const [caps, setCaps] = useState<ModelCapabilities | null>(null);
  const [capsBusy, setCapsBusy] = useState(false);
  const [capsMsg, setCapsMsg] = useState<{
    kind: "ok" | "fail";
    text: string;
  } | null>(null);
  // Context window advertised by the provider's model list (vLLM).
  const [serverMaxLen, setServerMaxLen] = useState<number | null>(null);
  // Redesigned sections: advanced/optional fields stay folded away.
  const [advancedOpen, setAdvancedOpen] = useState(false);
  const [modelsOpen, setModelsOpen] = useState(false);
  const [whyOpen, setWhyOpen] = useState(false);
  // Model-specific effort picker options (from the CLI catalog or probe).
  const [effortOptions, setEffortOptions] = useState<EffortOption[]>([]);

  /** Ask the provider's model list for `max_model_len` (vLLM/SGLang and
   *  most OpenAI-compatible servers advertise it). Official profiles have
   *  no editable endpoint to ask. */
  async function discoverServerMaxLen(p: {
    engine: string;
    base_url: string;
    api_key: string;
    api_key_env: string | null;
    auth_mode: string | null;
    ca_cert: string | null;
    provider_type: string;
    use_proxy: boolean;
  }): Promise<number | null> {
    if (p.provider_type.trim().toLowerCase() === "official") return null;
    if (!p.base_url.trim()) return null;
    try {
      const r = await api.fetchModels({
        base_url: p.base_url,
        api_key: p.api_key,
        api_key_env: p.api_key_env,
        engine: p.engine,
        auth_mode: p.auth_mode,
        ca_cert: p.ca_cert,
        provider_type: p.provider_type,
        use_proxy: p.use_proxy,
      });
      return r.ok ? r.max_model_len : null;
    } catch {
      return null;
    }
  }

  // Load the existing profile when editing.
  useEffect(() => {
    if (!id) return;
    let cancelled = false;
    api
      .getProfile(id)
      .then((p) => {
        if (cancelled) return;
        const mappedType = mapProviderType(p.provider.type, p.provider.base_url);
        setForm({
          id: p.id,
          name: p.name,
          description: p.description,
          cli: p.cli === "claude" ? "claude" : "codex",
          provider_type: mappedType,
          base_url: p.provider.base_url,
          api_key: p.provider.api_key,
          model: p.model.default,
          effort: p.model.effort ?? "",
          max_output_tokens:
            p.model.max_output_tokens != null ? String(p.model.max_output_tokens) : "",
          auto_compact_window:
            p.model.auto_compact_window != null
              ? String(p.model.auto_compact_window)
              : "",
          context_window:
            p.model.context_window != null ? String(p.model.context_window) : "",
          model_list: (p.model.models ?? []).join(", "),
          auth_mode:
            p.provider.auth_mode === "api_key" ? "api_key" : "auth_token",
          provider_name: p.codex.provider_name,
          api_key_env: p.provider.api_key_env,
          ca_cert: p.provider.ca_cert ?? "",
          use_proxy: mappedType === "official" ? true : (p.provider.use_proxy ?? false),
        });
        setLoading(false);
      })
      .catch((e) => {
        if (cancelled) return;
        setLoadError(errorMessage(e));
        setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [id]);

  const refreshProxySettings = useCallback(() => {
    api
      .getSettings()
      .then((s) => {
        setProxyHost(s.proxy_host.trim());
        setProxyPort(s.proxy_port);
      })
      .catch(() => {});
  }, []);

  const refreshOfficialLoginStatus = useCallback(() => {
    if (form.provider_type !== "official" || !form.id.trim()) {
      setOfficialLoggedIn(false);
      return;
    }
    api
      .getOfficialLoginStatus(form.id.trim(), form.cli)
      .then((st) => {
        setOfficialLoggedIn(st.logged_in);
        if (st.logged_in) {
          setLoginPolling(false);
        }
      })
      .catch(() => {});
  }, [form.provider_type, form.id, form.cli]);

  useEffect(() => {
    refreshProxySettings();
    refreshOfficialLoginStatus();
    const onFocus = () => {
      refreshProxySettings();
      refreshOfficialLoginStatus();
    };
    window.addEventListener("focus", onFocus);
    return () => window.removeEventListener("focus", onFocus);
  }, [refreshProxySettings, refreshOfficialLoginStatus]);

  // After opening the login terminal, poll briefly so the status chip turns
  // green automatically as soon as browser OAuth finishes.
  useEffect(() => {
    if (!loginPolling) return;
    const interval = window.setInterval(refreshOfficialLoginStatus, 2500);
    const timeout = window.setTimeout(() => setLoginPolling(false), 120_000);
    return () => {
      window.clearInterval(interval);
      window.clearTimeout(timeout);
    };
  }, [loginPolling, refreshOfficialLoginStatus]);

  // A fetched list is only valid for the base URL + engine it came from.
  useEffect(() => {
    setModels(null);
    setModelsMsg(null);
    setModelCustom(false);
    setCaps(null);
    setServerMaxLen(null);
  }, [form.base_url, form.cli]);

  // A detection result belongs to one model; changing the id invalidates
  // the reported ladder (the saved field values stay as they are).
  useEffect(() => {
    setCaps(null);
    setCapsMsg(null);
    setEffortOptions([]);
  }, [form.model]);

  // Keyboard shortcuts: Ctrl/Cmd+S saves, Escape returns to profile list.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "s") {
        e.preventDefault();
        if (!saving && !loading) void runSave();
      } else if (e.key === "Escape" && !saving) {
        const tag = (e.target as HTMLElement | null)?.tagName;
        if (tag !== "INPUT" && tag !== "TEXTAREA" && tag !== "SELECT") {
          e.preventDefault();
          onBack();
        }
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  function set<K extends keyof FormState>(key: K, value: FormState[K]) {
    setForm((f) => ({ ...f, [key]: value }));
  }

  /** Fill profile fields from a detection result. Explicit user action only;
   *  nothing is auto-filled when a profile or model is opened. A field the
   *  probe could not determine is left untouched (manual value preserved). */
  function applyCapabilities(
    values: {
      effort: string | null;
      context_window: number | null;
      max_output_tokens: number | null;
      auto_compact_window: number | null;
    },
    options?: EffortOption[],
  ) {
    if (options !== undefined) {
      setEffortOptions(options);
    }
    setForm((f) => {
      const next = { ...f };
      if (values.effort) next.effort = values.effort;
      if (values.context_window != null) {
        next.context_window = String(values.context_window);
      }
      if (values.max_output_tokens != null) {
        next.max_output_tokens = String(values.max_output_tokens);
      }
      if (values.auto_compact_window != null) {
        next.auto_compact_window = String(values.auto_compact_window);
      }
      return next;
    });
  }

  // Model changes only update the id; capability fields stay as the user
  // left them until the explicit "detect & recommend" action.
  function chooseModel(model: string) {
    set("model", model);
  }

  /** One explicit action: probe the provider (or use the CLI catalog),
   *  then fill the recommended capability fields. */
  async function runDetect() {
    if (!form.model.trim()) {
      setCapsMsg({ kind: "fail", text: t("capNeedModel") });
      return;
    }
    const baseUrl =
      form.provider_type === "official"
        ? form.cli === "claude"
          ? "https://api.anthropic.com"
          : "https://api.openai.com/v1"
        : form.base_url.trim();
    setCapsBusy(true);
    setCapsMsg(null);
    try {
      // Self-hosted models have no local context metadata: ask the server
      // for max_model_len before detecting, so context and auto-compact are
      // not left blank.
      let maxLen = serverMaxLen;
      if (maxLen == null && form.provider_type !== "official") {
        maxLen = await discoverServerMaxLen({
          engine: form.cli,
          base_url: form.base_url,
          api_key: form.api_key,
          api_key_env: form.api_key_env,
          auth_mode: form.cli === "claude" ? form.auth_mode : null,
          ca_cert: form.ca_cert.trim() || null,
          provider_type: form.provider_type,
          use_proxy: form.use_proxy,
        });
        if (maxLen != null) setServerMaxLen(maxLen);
      }
      const result = await api.detectCapabilities({
        base_url: baseUrl,
        api_key: form.api_key,
        api_key_env: form.api_key_env,
        model: form.model.trim(),
        engine: form.cli,
        auth_mode: form.cli === "claude" ? form.auth_mode : null,
        ca_cert: form.ca_cert.trim() || null,
        provider_type: form.provider_type,
        server_max_len: maxLen,
        probe: true,
        use_proxy: isOfficial ? true : form.use_proxy,
      });
      setCaps(result);
      setEffortOptions(result.effort_options);
      applyCapabilities(
        {
          effort: result.recommended_effort,
          context_window: result.context_window,
          max_output_tokens: result.max_output_tokens,
          auto_compact_window: result.auto_compact_window,
        },
        result.effort_options,
      );
      setCapsMsg({
        kind: "ok",
        text:
          result.effort_levels.length === 0
            ? t("capNoLevels")
            : result.effort_verified
              ? t("capProbeVerified", {
                  effort: result.recommended_effort ?? "-",
                })
              : t("capProbeCatalog"),
      });
    } catch (e) {
      setCapsMsg({ kind: "fail", text: t("capFail", { err: errorMessage(e) }) });
    } finally {
      setCapsBusy(false);
    }
  }

  // Fetch the provider's model list (mimics ccswitch's "获取模型列表"):
  // populate the datalist and auto-fill the first model when the field is
  // still empty.
  async function runFetchModels() {
    if (isOfficial && !proxyConfigured) {
      setModelsMsg({ kind: "fail", text: t("officialProxyRequired") });
      return;
    }
    setModelsBusy(true);
    setModelsMsg(null);
    try {
      const r: ModelListResult = await api.fetchModels({
        base_url: effectiveBaseUrl,
        api_key: form.api_key,
        api_key_env: form.api_key_env,
        ca_cert: form.ca_cert.trim() || null,
        engine: form.cli,
        auth_mode: form.cli === "claude" ? form.auth_mode : null,
        provider_type: form.provider_type,
        profile_id: form.id.trim() || null,
        use_proxy: isOfficial ? true : form.use_proxy,
      });
      if (r.ok && r.models.length > 0) {
        setModels(r.models);
        setServerMaxLen(r.max_model_len ?? null);
        // STRICT sync (mirrors core's merge_model_list): the stored list is
        // replaced by the upstream list, so a model the provider no longer
        // serves is never offered. The current default model is always kept
        // (relays regularly omit it from /models) and `codex-auto-*` ids are
        // excluded (OpenAI built-ins, meaningless for third-party profiles).
        const current = parseModelList(form.model_list);
        const defaultModel = form.model.trim();
        const merged: string[] = [];
        if (defaultModel !== "" && !r.models.includes(defaultModel)) {
          merged.push(defaultModel);
        }
        for (const m of r.models) {
          if (m.startsWith("codex-auto-") || merged.includes(m)) continue;
          merged.push(m);
        }
        const added = merged.filter((m) => !current.includes(m)).length;
        const removed = current.filter(
          (m) => m !== defaultModel && !merged.includes(m),
        ).length;
        set("model_list", merged.join(", "));
        setModelsMsg({
          kind: "ok",
          text:
            added > 0 || removed > 0
              ? t("modelsSynced", { a: added, b: removed })
              : t("modelsFound", { n: r.models.length }),
        });
        // Selecting a model never fills capability fields: those stay empty
        // until the user runs the explicit detect action.
        if (!form.model.trim()) {
          chooseModel(r.models[0]);
          setModelCustom(false);
        } else if (!r.models.includes(form.model.trim())) {
          // Keep the already-typed model: switch to the free-text input so
          // it is not silently replaced by the list.
          setModelCustom(true);
        }
      } else if (r.ok) {
        setModelsMsg({ kind: "fail", text: t("modelsNotFound") });
      } else {
        setModelsMsg({ kind: "fail", text: r.message });
      }
    } catch (e) {
      setModelsMsg({ kind: "fail", text: errorMessage(e) });
    } finally {
      setModelsBusy(false);
    }
  }

  async function runTest() {
    setTest({ status: "busy" });
    try {
      const r: TestResult = await api.testConnection({
        base_url: effectiveBaseUrl,
        api_key: form.api_key,
        api_key_env: form.api_key_env,
        ca_cert: form.ca_cert.trim() || null,
        model: form.model.trim(),
        engine: form.cli,
        auth_mode: form.cli === "claude" ? form.auth_mode : null,
        provider_type: form.provider_type,
        profile_id: form.id.trim() || null,
        use_proxy: isOfficial ? true : form.use_proxy,
      });
      setTest(
        r.ok
          ? {
              status: "ok",
              message: r.message,
              model_count: r.model_count,
            }
          : { status: "fail", message: r.message },
      );
      if (isOfficial) {
        refreshOfficialLoginStatus();
      }
    } catch (e) {
      setTest({ status: "fail", message: errorMessage(e) });
    }
  }

  // Official-account login: runs silently in the background (no terminal
  // window), opens the browser for OAuth, and resolves with the final result.
  async function runLogin() {
    if (loginBusy) return;
    setLoginMsg(null);
    if (!proxyConfigured) {
      setLoginMsg({ kind: "fail", text: t("officialProxyRequired") });
      return;
    }
    setLoginBusy(true);
    setLoginPolling(true);
    setLoginMsg({ kind: "ok", text: t("loginInProgress") });
    try {
      const r = editing
        ? await api.loginProfile(form.id, true)
        : await api.loginDraft(
            {
              id: form.id,
              cli: form.cli,
              model: form.model.trim(),
            },
            true,
          );
      if (r.ok && r.logged_in) {
        setOfficialLoggedIn(true);
        setLoginMsg({
          kind: "ok",
          text: t(editing ? "loginSuccess" : "loginSuccessDraft"),
        });
        // Auto-fetch official models right after login succeeds so the model
        // dropdown is immediately ready with zero extra clicks.
        if (models === null && !modelsBusy) {
          void runFetchModels();
        }
      } else {
        setLoginMsg({
          kind: "fail",
          text: t("loginFail", { err: r.message }),
        });
      }
    } catch (e) {
      setLoginMsg({ kind: "fail", text: t("loginFail", { err: errorMessage(e) }) });
    } finally {
      setLoginBusy(false);
      setLoginPolling(false);
    }
  }

  async function runSave() {
    setSaveError(null);
    if (isOfficial && !proxyConfigured) {
      setSaveError(t("officialProxyRequired"));
      return;
    }
    setSaving(true);
    // The id is internal and never surfaced in the UI. A new draft already
    // received its UUID at mount (so a pre-save login could use it) and
    // keeps the same id here; fall back only if that id is unexpectedly
    // empty.
    const trimmedId = form.id.trim() || crypto.randomUUID();
    const cw = form.context_window.trim();
    // The context window is optional, but when present it must be a
    // positive integer (Claude Code reads it as CLAUDE_CODE_MAX_CONTEXT_TOKENS,
    // Codex writes it into the model catalog).
    if (cw !== "" && (!/^\d+$/.test(cw) || cw === "0")) {
      setSaveError(t("contextWindowInvalid"));
      setSaving(false);
      return;
    }
    const ac = form.auto_compact_window.trim();
    if (ac !== "" && (!/^\d+$/.test(ac) || ac === "0")) {
      setSaveError(t("autoCompactInvalid"));
      setSaving(false);
      return;
    }
    if (cw !== "" && ac !== "" && Number(ac) >= Number(cw)) {
      setSaveError(t("autoCompactTooBig"));
      setSaving(false);
      return;
    }
    const mo = form.max_output_tokens.trim();
    // The output cap is optional, but when present it must be a positive
    // integer (it travels verbatim into CLAUDE_CODE_MAX_OUTPUT_TOKENS).
    if (mo !== "" && (!/^\d+$/.test(mo) || mo === "0")) {
      setSaveError(t("maxOutputInvalid"));
      setSaving(false);
      return;
    }
    const profile: Profile = {
      id: trimmedId,
      name: form.name.trim(),
      description: form.description.trim(),
      cli: form.cli,
      provider: {
        type: form.provider_type.trim(),
        // Official: the vendor endpoint is hardcoded (the field is not
        // shown); everything else saves the typed value.
        base_url: isOfficial ? effectiveBaseUrl : form.base_url.trim(),
        api_key: form.api_key,
        api_key_env: form.api_key_env,
        ca_cert: form.ca_cert.trim() || null,
        use_proxy: isOfficial ? true : form.use_proxy,
        // Key mode is only meaningful for the claude engine; the official
        // claude always uses the vendor's x-api-key header (enforced by the
        // backend), so nothing is stored for it.
        auth_mode:
          form.cli === "claude" && form.provider_type !== "official"
            ? form.auth_mode
            : null,
      },
      model: {
        default: form.model.trim(),
        effort: form.effort.trim() !== "" ? form.effort.trim() : null,
        max_output_tokens: form.cli === "claude" && mo !== "" ? Number(mo) : null,
        context_window: cw !== "" && /^\d+$/.test(cw) ? Number(cw) : null,
        auto_compact_window:
          ac !== "" && /^\d+$/.test(ac) ? Number(ac) : null,
        // The catalog must always carry the default model, so add it to
        // the parsed list (order kept; duplicates dropped).
        models: (() => {
          const ids = parseModelList(form.model_list);
          const def = form.model.trim();
          return def !== "" && !ids.includes(def) ? [def, ...ids] : ids;
        })(),
      },
      codex: {
        // Backend validation requires a non-empty provider name; fall back
        // to the id (matches the CLI) when nothing was stored.
        provider_name: form.provider_name.trim() || trimmedId,
      },
    };
    try {
      // Creating with an id that already exists must fail, not overwrite.
      await api.saveProfile(profile, !editing);
      onSaved();
    } catch (e) {
      setSaveError(errorMessage(e));
      setSaving(false);
    }
  }

  const isClaude = form.cli === "claude";
  const isOfficial = form.provider_type === "official";
  const proxyConfigured = proxyHost !== "" && proxyPort > 0;
  const proxyAddr = proxyConfigured ? `${proxyHost}:${proxyPort}` : "";
  // Official endpoints are fixed (never editable in the form).
  const OFFICIAL_URLS = {
    codex: "https://api.openai.com/v1",
    claude: "https://api.anthropic.com",
  } as const;
  const effectiveBaseUrl = isOfficial
    ? OFFICIAL_URLS[form.cli]
    : form.base_url.trim();
  // Models the select offers once a fetch happened: the merged list
  // (fetched + saved), i.e. exactly what the model catalog will carry.
  const listOptions =
    models !== null && models.length > 0
      ? parseModelList(form.model_list)
      : [];

  if (loading) {
    return <p className="hint">{t("editorLoad")}</p>;
  }
  if (loadError) {
    return (
      <div className="panel">
        <p className="error-text">{t("editorLoadError", { err: loadError })}</p>
        <div className="button-row">
          <button type="button" className="btn secondary" onClick={onBack}>
            {t("back")}
          </button>
        </div>
      </div>
    );
  }

  const modelCount = parseModelList(form.model_list).length;
  const pickerOptions = effortOptions;
  const selectedEffort = pickerOptions.find(
    (option) => option.value === form.effort,
  );
  const ctxShort = shortTokens(form.context_window);
  const outShort = shortTokens(form.max_output_tokens);
  const compactShort = shortTokens(form.auto_compact_window);

  return (
    <div className="ed-page">
      <header className="ed-topbar">
        <div className="ed-topbar-left">
          <button
            type="button"
            className="btn ghost small ed-back-btn"
            onClick={onBack}
            title="Esc"
          >
            <ArrowLeft size={15} />
            {t("back")}
          </button>
          <span className="ed-topbar-sep" aria-hidden="true" />
          <h2 className="ed-topbar-title">
            {form.name.trim() || (editing ? t("edEyebrowEdit") : t("edEyebrowNew"))}
          </h2>
          <span className={`cli-chip ${isClaude ? "claude" : "codex"}`}>
            {isClaude ? "Claude" : "Codex"}
          </span>
          {isOfficial && (
            <span
              className={`status-chip ${
                officialLoggedIn ? "ok" : form.api_key.trim() ? "muted" : "warn"
              }`}
            >
              {officialLoggedIn && <Check size={11} />}
              {officialLoggedIn
                ? t("officialLoggedIn")
                : form.api_key.trim()
                  ? `API Key · ${t("keyConfigured")}`
                  : t("officialNotLoggedIn")}
            </span>
          )}
        </div>
        <div className="ed-topbar-actions">
          {isOfficial && (
            <button
              type="button"
              className="btn secondary small"
              onClick={runLogin}
              disabled={!proxyConfigured || loginBusy}
              title={!proxyConfigured ? t("officialProxyRequired") : t("loginHint")}
            >
              {loginBusy ? <span className="ed-spinner" /> : <KeyRound size={13} />}
              {loginBusy
                ? t("loggingIn")
                : officialLoggedIn
                  ? t("officialReloginBtn")
                  : t("loginBtn")}
            </button>
          )}
          <button
            type="button"
            className="btn secondary small"
            onClick={runTest}
            disabled={test.status === "busy"}
          >
            {test.status === "busy" ? (
              <span className="ed-spinner" />
            ) : (
              <PlugZap size={13} />
            )}
            {test.status === "busy" ? t("testing") : t("testBtn")}
          </button>
        </div>
      </header>

      <div className="ed-sheet">
        <section className="ed-section">
          <div className="ed-sec-head">
            <h3>{t("edSecBasic")}</h3>
          </div>
          <div className="ed-grid two">
            <label className="ed-field">
              <span className="ed-label">{t("fName")}</span>
              <input
                type="text"
                value={form.name}
                placeholder={t("fNamePh")}
                onChange={(e) => set("name", e.target.value)}
              />
            </label>
            <label className="ed-field">
              <span className="ed-label">{t("fDesc")}</span>
              <input
                type="text"
                value={form.description}
                placeholder={t("fDescPh")}
                onChange={(e) => set("description", e.target.value)}
              />
            </label>
          </div>
        </section>

        <section className="ed-section">
          <div className="ed-sec-head">
            <h3>{t("edSecConnection")}</h3>
          </div>
          <div className="ed-grid two">
            <label className="ed-field">
              <span className="ed-label">{t("fCli")}</span>
              <select
                value={form.cli}
                onChange={(e) => {
                  const cli = e.target.value === "claude" ? "claude" : "codex";
                  setForm((f) => ({
                    ...f,
                    cli,
                    effort: "",
                    context_window: "",
                    max_output_tokens: "",
                    auto_compact_window: "",
                  }));
                  setEffortOptions([]);
                }}
              >
                <option value="codex">Codex (OpenAI)</option>
                <option value="claude">Claude (Anthropic)</option>
              </select>
            </label>
            <label className="ed-field">
              <span className="ed-label">{t("fType")}</span>
              <select
                value={
                  form.provider_type === "vllm" ||
                  form.provider_type === "official"
                    ? form.provider_type
                    : "relay"
                }
                onChange={(e) => {
                  const v = e.target.value;
                  setForm((f) => ({
                    ...f,
                    provider_type: v,
                    use_proxy: v === "official" ? true : f.use_proxy,
                  }));
                }}
              >
                <option value="relay">{t("typeRelayOpt")}</option>
                <option value="vllm">{t("typeOpenaiCompOpt")}</option>
                <option value="official">{t("typeOfficialOpt")}</option>
              </select>
            </label>
          </div>

          {!isOfficial && (
            <label className="ed-field ed-gap">
              <span className="ed-label">{t("fBaseUrl")}</span>
              <input
                type="text"
                className="mono"
                value={form.base_url}
                placeholder={isClaude ? t("basePhClaude") : t("basePhCodex")}
                onChange={(e) => set("base_url", e.target.value)}
              />
            </label>
          )}

          <div className={`ed-grid ed-gap${isClaude && !isOfficial ? " two" : ""}`}>
            <label className="ed-field">
              <span className="ed-label">{t("fKey")}</span>
              <div className="ed-input-wrap">
                <input
                  type={showKey ? "text" : "password"}
                  className="mono"
                  value={form.api_key}
                  placeholder={isOfficial ? t("keyPhOfficial") : t("keyPh")}
                  onChange={(e) => set("api_key", e.target.value)}
                />
                <button
                  type="button"
                  className="ed-input-icon-btn"
                  onClick={() => setShowKey((s) => !s)}
                  title={showKey ? t("hideKey") : t("showKey")}
                  aria-label={showKey ? t("hideKey") : t("showKey")}
                >
                  {showKey ? <EyeOff size={14} /> : <Eye size={14} />}
                </button>
              </div>
            </label>

            {isClaude && !isOfficial && (
              <label className="ed-field">
                <span className="ed-label">{t("fAuthMode")}</span>
                <select
                  value={form.auth_mode}
                  onChange={(e) =>
                    set(
                      "auth_mode",
                      e.target.value === "api_key" ? "api_key" : "auth_token",
                    )
                  }
                >
                  <option value="auth_token">{t("authBearer")}</option>
                  <option value="api_key">{t("authApiKey")}</option>
                </select>
              </label>
            )}
          </div>

          {(isOfficial || form.use_proxy) && !proxyConfigured && (
            <div className="ed-proxy-banner warn ed-gap">
              <div className="ed-proxy-banner-copy">
                <AlertTriangle size={15} />
                <span>
                  {isOfficial ? t("officialProxyRequired") : t("proxyNotConfigured")}
                </span>
              </div>
              <button
                type="button"
                className="btn secondary small"
                onClick={onGoSettings}
              >
                <Settings size={13} />
                {t("officialNeedProxyAction")}
              </button>
            </div>
          )}

          <div className="ed-switch-row ed-gap">
            <div className="ed-switch-copy">
              <span className="ed-label ed-switch-label-inline">
                {isOfficial && <Lock size={12} />}
                {isOfficial ? t("officialProxyLockedLabel") : t("fProfileUseProxy")}
              </span>
              <span className="ed-hint">
                {isOfficial
                  ? proxyConfigured
                    ? t("officialProxyReady", { addr: proxyAddr })
                    : t("officialProxyLockedHint")
                  : t("profileUseProxyHint")}
              </span>
            </div>
            <label className="switch">
              <input
                type="checkbox"
                checked={isOfficial ? true : form.use_proxy}
                disabled={isOfficial}
                onChange={(e) => set("use_proxy", e.target.checked)}
              />
              <span className="switch-track" />
            </label>
          </div>

          <EdDisclosure
            title={t("edAdvanced")}
            badge={form.ca_cert.trim() ? "CA" : undefined}
            open={advancedOpen}
            onToggle={() => setAdvancedOpen((v) => !v)}
          >
            <label className="ed-field">
              <span className="ed-label">{t("fCaCert")}</span>
              <input
                type="text"
                className="mono"
                value={form.ca_cert}
                placeholder="/path/to/ca.pem"
                onChange={(e) => set("ca_cert", e.target.value)}
              />
              <span className="ed-hint">{t("caCertHint")}</span>
            </label>
          </EdDisclosure>
        </section>

        <section className="ed-section">
          <div className="ed-sec-head">
            <h3>{t("edSecModel")}</h3>
            <button
              type="button"
              className="btn ghost small ed-inline-action"
              onClick={runFetchModels}
              disabled={modelsBusy || !effectiveBaseUrl || (isOfficial && !proxyConfigured)}
              title={isOfficial && !proxyConfigured ? t("officialProxyRequired") : undefined}
            >
              <RefreshCw size={13} className={modelsBusy ? "ed-spin" : ""} />
              {modelsBusy ? t("fetchingModels") : t("fetchModelsBtn")}
            </button>
          </div>

          <div className="ed-field">
            <span className="ed-label">{t("fModel")}</span>
            {listOptions.length > 0 && !modelCustom ? (
              <select
                className="mono"
                value={form.model || listOptions[0]}
                onChange={(e) => {
                  if (e.target.value === MODEL_CUSTOM) {
                    setModelCustom(true);
                    return;
                  }
                  chooseModel(e.target.value);
                }}
              >
                {form.model !== "" && !listOptions.includes(form.model) && (
                  <option value={form.model}>{form.model}</option>
                )}
                {listOptions.map((m) => (
                  <option key={m} value={m}>
                    {m}
                  </option>
                ))}
                <option value={MODEL_CUSTOM}>{t("modelCustomOpt")}</option>
              </select>
            ) : (
              <div className="ed-input-action">
                <input
                  type="text"
                  className="mono"
                  value={form.model}
                  placeholder={isClaude ? t("modelPhClaude") : t("modelPhCodex")}
                  onChange={(e) => set("model", e.target.value)}
                />
                {models !== null && models.length > 0 && modelCustom && (
                  <button
                    type="button"
                    className="btn secondary small"
                    onClick={() => setModelCustom(false)}
                  >
                    {t("modelFromList")}
                  </button>
                )}
              </div>
            )}
            {modelsMsg && (
              <div className={`ed-status ${modelsMsg.kind}`}>{modelsMsg.text}</div>
            )}
          </div>

          <EdDisclosure
            title={t("fModelList")}
            badge={modelCount > 0 ? String(modelCount) : undefined}
            open={modelsOpen}
            onToggle={() => setModelsOpen((v) => !v)}
          >
            <label className="ed-field">
              <input
                type="text"
                className="mono"
                value={form.model_list}
                placeholder={t("modelListPh")}
                onChange={(e) => set("model_list", e.target.value)}
              />
            </label>
          </EdDisclosure>
        </section>

        <section className="ed-section">
          <div className="ed-sec-head">
            <div className="ed-sec-title-group">
              <h3>{t("fCapabilities")}</h3>
              {caps?.effort_verified && (
                <span className="status-chip ok">
                  <Check size={11} />
                  {t("edVerified")}
                </span>
              )}
              {caps && !caps.effort_verified && (
                <span className="status-chip muted">{caps.source}</span>
              )}
            </div>
            <button
              type="button"
              className="btn secondary small"
              onClick={() => runDetect()}
              disabled={capsBusy || !form.model.trim()}
              title={!form.model.trim() ? t("capNeedModel") : undefined}
            >
              {capsBusy ? (
                <span className="ed-spinner" />
              ) : (
                <Sparkles size={13} />
              )}
              {capsBusy ? t("capProbing") : t("capDetectApplyBtn")}
            </button>
          </div>

          <div className="ed-cap-grid" key={caps?.source ?? "catalog"}>
            <label className="ed-field">
              <div className="ed-label-row">
                <span className="ed-label">{t("edMetricEffort")}</span>
                {caps?.effort_verified && (
                  <span className="ed-label-meta ok">✓</span>
                )}
              </div>
              {pickerOptions.length > 0 ? (
                <select
                  value={form.effort}
                  onChange={(e) => set("effort", e.target.value)}
                  title={selectedEffort?.description || undefined}
                >
                  <option value="">{t("effortDefault")}</option>
                  {pickerOptions.map((option) => (
                    <option key={option.value} value={option.value}>
                      {option.label}
                    </option>
                  ))}
                  {form.effort !== "" &&
                    !pickerOptions.some(
                      (option) => option.value === form.effort,
                    ) && <option value={form.effort}>{form.effort}</option>}
                </select>
              ) : (
                <input
                  type="text"
                  className="mono"
                  value={form.effort}
                  placeholder={t("effortCustomPh")}
                  onChange={(e) => set("effort", e.target.value)}
                />
              )}
            </label>

            <label className="ed-field">
              <div className="ed-label-row">
                <span className="ed-label">{t("edMetricContext")}</span>
                {ctxShort && <span className="ed-label-meta">{ctxShort}</span>}
              </div>
              <div className="ed-input-wrap">
                <input
                  type="text"
                  inputMode="numeric"
                  className="mono"
                  value={form.context_window}
                  placeholder="—"
                  onChange={(e) => set("context_window", e.target.value)}
                />
                <span className="ed-input-suffix">tok</span>
              </div>
            </label>

            {isClaude && (
              <label className="ed-field">
                <div className="ed-label-row">
                  <span className="ed-label">{t("edMetricOutput")}</span>
                  {outShort && <span className="ed-label-meta">{outShort}</span>}
                </div>
                <div className="ed-input-wrap">
                  <input
                    type="text"
                    inputMode="numeric"
                    className="mono"
                    value={form.max_output_tokens}
                    placeholder="—"
                    onChange={(e) => set("max_output_tokens", e.target.value)}
                  />
                  <span className="ed-input-suffix">tok</span>
                </div>
              </label>
            )}

            <label className="ed-field">
              <div className="ed-label-row">
                <span className="ed-label">{t("edMetricCompact")}</span>
                {compactShort && (
                  <span className="ed-label-meta">{compactShort}</span>
                )}
              </div>
              <div className="ed-input-wrap">
                <input
                  type="text"
                  inputMode="numeric"
                  className="mono"
                  value={form.auto_compact_window}
                  placeholder="—"
                  onChange={(e) => set("auto_compact_window", e.target.value)}
                />
                <span className="ed-input-suffix">tok</span>
              </div>
            </label>
          </div>

          {selectedEffort?.description && (
            <p className="ed-hint">
              <strong>{selectedEffort.label}</strong> — {selectedEffort.description}
            </p>
          )}

          {capsMsg && (
            <div className={`ed-status ${capsMsg.kind}`}>{capsMsg.text}</div>
          )}

          {caps && caps.notes.length > 0 && (
            <EdDisclosure
              title={t("edWhy")}
              open={whyOpen}
              onToggle={() => setWhyOpen((v) => !v)}
            >
              <div className="ed-why">
                {caps.notes.map((note, index) => (
                  <p key={`${index}-${note}`}>{note}</p>
                ))}
              </div>
            </EdDisclosure>
          )}
        </section>

        <footer className="ed-footer">
          <div className="ed-footer-status">
            {saveError && (
              <span className="ed-status fail">
                {t("saveError", { err: saveError })}
              </span>
            )}
            {!saveError && test.status === "ok" && (
              <span className="ed-status ok">
                {t("testOk")}
                {test.model_count !== null &&
                  ` · ${t("modelsCount", { n: test.model_count })}`}
                {test.message ? ` · ${test.message}` : ""}
              </span>
            )}
            {!saveError && test.status === "fail" && (
              <span className="ed-status fail">
                {t("testFail", { msg: test.message })}
              </span>
            )}
            {!saveError && loginMsg && (
              <span className={`ed-status ${loginMsg.kind}`}>{loginMsg.text}</span>
            )}
          </div>
          <div className="ed-footer-actions">
            <button type="button" className="btn secondary" onClick={onBack}>
              {t("cancel")}
            </button>
            <button
              type="button"
              className="btn primary"
              onClick={runSave}
              disabled={saving || !form.name.trim() || (editing && form.id.trim() === "")}
              title="⌘S / Ctrl+S"
            >
              {saving && <span className="ed-spinner" />}
              {saving ? t("saving") : t("save")}
            </button>
          </div>
        </footer>
      </div>
    </div>
  );
}
