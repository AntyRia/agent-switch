// Editor page: create (id == null) or edit an existing profile.
// Engine-aware: the CLI dropdown (codex/claude) switches the Base URL /
// model placeholders and reveals the key-mode dropdown for claude.
// Legacy provider types (openai-compatible/openai) are mapped to the new
// relay/vllm categories on load and normalized on save.

import { useEffect, useState, type ReactNode } from "react";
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

/** Numbered section heading used by the redesigned editor. */
function EdSectionHead({
  num,
  title,
  sub,
}: {
  num: string;
  title: string;
  sub: string;
}) {
  return (
    <div className="ed-section-head">
      <span className="ed-num">{num}</span>
      <div>
        <h3>{title}</h3>
        <p>{sub}</p>
      </div>
    </div>
  );
}

/** Animated disclosure used for advanced/optional fields. */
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
        <span>
          {title}
          {badge != null && <em>{badge}</em>}
        </span>
        <span className="ed-chevron" aria-hidden="true">
          ⌄
        </span>
      </button>
      <div className="ed-disclosure-body">
        <div className="ed-disclosure-inner">{children}</div>
      </div>
    </div>
  );
}

export default function Editor({ id, onBack, onSaved }: EditorProps) {
  const { t } = useI18n();
  const editing = id !== null;
  const [form, setForm] = useState<FormState>(EMPTY_FORM);
  const [loading, setLoading] = useState(editing);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [showKey, setShowKey] = useState(false);
  const [test, setTest] = useState<TestState>({ status: "idle" });
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);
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
        setForm({
          id: p.id,
          name: p.name,
          description: p.description,
          cli: p.cli === "claude" ? "claude" : "codex",
          provider_type: mapProviderType(p.provider.type, p.provider.base_url),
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
    } catch (e) {
      setTest({ status: "fail", message: errorMessage(e) });
    }
  }

  // Official-account login: opens a terminal in the profile's isolated home
  // (codex login / the claude login screen). The credential stays in that
  // home; the profile then launches without any key.
  async function runLogin() {
    setLoginMsg(null);
    try {
      const r = await api.loginProfile(form.id);
      setLoginMsg({
        kind: "ok",
        text: r.warning ? `⚠ ${r.warning}` : t("loginStarted"),
      });
    } catch (e) {
      setLoginMsg({ kind: "fail", text: t("loginFail", { err: errorMessage(e) }) });
    }
  }

  async function runSave() {
    setSaveError(null);
    setSaving(true);
    // The id is internal: the loaded id when editing, a fresh UUID when
    // creating (crypto.randomUUID — unique, never surfaced in the UI).
    const trimmedId = editing ? form.id.trim() : crypto.randomUUID();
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
  // The empty-state callout is only for profiles that still miss capability
  // data; a fully filled (manual or previously saved) profile opens clean.
  const capsIncomplete =
    !form.effort.trim() ||
    !form.context_window.trim() ||
    !form.auto_compact_window.trim();

  return (
    <div className="ed-page">
      <div className="ed-card">
        <header className="ed-header">
          <button type="button" className="ed-back" onClick={onBack}>
            <span aria-hidden="true">←</span>
            {t("back")}
          </button>
          <div className="ed-heading">
            <span className="ed-eyebrow">
              {editing ? t("edEyebrowEdit") : t("edEyebrowNew")}
            </span>
            <h2>{form.name.trim() || t("edUntitled")}</h2>
            <div className="ed-pills">
              <span className={`ed-pill ${isClaude ? "claude" : "codex"}`}>
                {isClaude ? "Claude" : "Codex"}
              </span>
              <span className="ed-pill">
                {isOfficial
                  ? t("typeOfficialOpt")
                  : form.provider_type === "vllm"
                    ? t("typeOpenaiCompOpt")
                    : t("typeRelayOpt")}
              </span>
              {form.model.trim() && (
                <span className="ed-pill ed-pill-model">{form.model.trim()}</span>
              )}
            </div>
          </div>
          <div className="ed-header-actions">
            <button
              type="button"
              className="btn secondary"
              onClick={runTest}
              disabled={test.status === "busy"}
            >
              {test.status === "busy" && <span className="ed-spinner" />}
              {test.status === "busy" ? t("testing") : t("testBtn")}
            </button>
            {isOfficial && editing && (
              <button
                type="button"
                className="btn secondary"
                onClick={runLogin}
                title={t("loginHint")}
              >
                {t("loginBtn")}
              </button>
            )}
          </div>
        </header>

        <div className="ed-sections">
          <section className="ed-section" style={{ animationDelay: "40ms" }}>
            <EdSectionHead
              num="01"
              title={t("edSecBasic")}
              sub={t("edSecBasicSub")}
            />
            <div className="ed-grid two">
              <label className="ed-field">
                <span>{t("fName")}</span>
                <input
                  type="text"
                  value={form.name}
                  placeholder={t("fNamePh")}
                  onChange={(e) => set("name", e.target.value)}
                />
              </label>
              <label className="ed-field">
                <span>{t("fDesc")}</span>
                <input
                  type="text"
                  value={form.description}
                  placeholder={t("fDescPh")}
                  onChange={(e) => set("description", e.target.value)}
                />
              </label>
            </div>
          </section>

          <section className="ed-section" style={{ animationDelay: "100ms" }}>
            <EdSectionHead
              num="02"
              title={t("edSecConnection")}
              sub={t("edSecConnectionSub")}
            />
            <div className="ed-grid two">
              <label className="ed-field">
                <span>{t("fCli")}</span>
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
                <span>{t("fType")}</span>
                <select
                  value={
                    form.provider_type === "vllm" ||
                    form.provider_type === "official"
                      ? form.provider_type
                      : "relay"
                  }
                  onChange={(e) => {
                    const v = e.target.value;
                    setForm((f) => ({ ...f, provider_type: v }));
                  }}
                >
                  <option value="relay">{t("typeRelayOpt")}</option>
                  <option value="vllm">{t("typeOpenaiCompOpt")}</option>
                  <option value="official">{t("typeOfficialOpt")}</option>
                </select>
                {form.provider_type === "vllm" && (
                  <span className="ed-hint">{t("typeOpenaiCompHint")}</span>
                )}
              </label>
            </div>

            {!isOfficial && (
              <label className="ed-field ed-gap">
                <span>{t("fBaseUrl")}</span>
                <input
                  type="text"
                  value={form.base_url}
                  placeholder={isClaude ? t("basePhClaude") : t("basePhCodex")}
                  onChange={(e) => set("base_url", e.target.value)}
                />
              </label>
            )}

            <label className="ed-field ed-gap">
              <span>{t("fKey")}</span>
              <div className="ed-input-action">
                <input
                  type={showKey ? "text" : "password"}
                  value={form.api_key}
                  placeholder={isOfficial ? t("keyPhOfficial") : t("keyPh")}
                  onChange={(e) => set("api_key", e.target.value)}
                />
                <button
                  type="button"
                  className="ed-input-btn"
                  onClick={() => setShowKey((s) => !s)}
                >
                  {showKey ? t("hideKey") : t("showKey")}
                </button>
              </div>
            </label>

            {isClaude && !isOfficial && (
              <label className="ed-field ed-gap">
                <span>{t("fAuthMode")}</span>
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

            <EdDisclosure
              title={t("edAdvanced")}
              open={advancedOpen}
              onToggle={() => setAdvancedOpen((v) => !v)}
            >
              <label className="ed-field">
                <span>{t("fCaCert")}</span>
                <input
                  type="text"
                  value={form.ca_cert}
                  placeholder="C:\certs\vllm-ca.pem"
                  onChange={(e) => set("ca_cert", e.target.value)}
                />
                <span className="ed-hint">{t("caCertHint")}</span>
              </label>
            </EdDisclosure>
          </section>

          <section className="ed-section" style={{ animationDelay: "160ms" }}>
            <EdSectionHead
              num="03"
              title={t("edSecModel")}
              sub={t("edSecModelSub")}
            />
            <div className="ed-field">
              <div className="ed-label-row">
                <span>{t("fModel")}</span>
                <button
                  type="button"
                  className="ed-link-btn"
                  onClick={runFetchModels}
                  disabled={modelsBusy || !effectiveBaseUrl}
                >
                  {modelsBusy && <span className="ed-spinner" />}
                  {modelsBusy ? t("fetchingModels") : t("fetchModelsBtn")}
                </button>
              </div>
              {listOptions.length > 0 && !modelCustom ? (
                <select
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
                    value={form.model}
                    placeholder={isClaude ? t("modelPhClaude") : t("modelPhCodex")}
                    onChange={(e) => set("model", e.target.value)}
                  />
                  {models !== null && models.length > 0 && modelCustom && (
                    <button
                      type="button"
                      className="ed-input-btn"
                      onClick={() => setModelCustom(false)}
                    >
                      {t("modelFromList")}
                    </button>
                  )}
                </div>
              )}
              <span className="ed-hint">
                {isClaude ? t("modelHintClaude") : t("modelHintCodex")}
              </span>
              {modelsMsg && (
                <span className={`ed-status ${modelsMsg.kind}`}>{modelsMsg.text}</span>
              )}
            </div>

            <EdDisclosure
              title={t("fModelList")}
              badge={modelCount > 0 ? t("edModelCount", { n: modelCount }) : undefined}
              open={modelsOpen}
              onToggle={() => setModelsOpen((v) => !v)}
            >
              <label className="ed-field">
                <input
                  type="text"
                  value={form.model_list}
                  placeholder={t("modelListPh")}
                  onChange={(e) => set("model_list", e.target.value)}
                />
                <span className="ed-hint">{t("modelListHint")}</span>
              </label>
            </EdDisclosure>
          </section>

          <section
            className="ed-section ed-section--cap"
            style={{ animationDelay: "220ms" }}
          >
            <div className="ed-cap-head">
              <EdSectionHead
                num="04"
                title={t("fCapabilities")}
                sub={t("edCapabilitiesSub")}
              />
              <div className="ed-cap-actions">
                <button
                  type="button"
                  className="btn primary ed-probe"
                  onClick={() => runDetect()}
                  disabled={capsBusy || !form.model.trim()}
                >
                  {capsBusy ? (
                    <span className="ed-spinner" />
                  ) : (
                    <span className="ed-spark" aria-hidden="true">
                      {"✦"}
                    </span>
                  )}
                  {capsBusy ? t("capProbing") : t("capDetectApplyBtn")}
                </button>
              </div>
            </div>

            {!caps && capsIncomplete && (
              <div className="ed-cap-callout">
                <span className="ed-cap-callout-ico" aria-hidden="true">
                  ✦
                </span>
                <div>
                  <strong>{t("capEmptyTitle")}</strong>
                  <span>{t("capEmptyHint")}</span>
                </div>
              </div>
            )}

            <div className="ed-metrics" key={caps?.source ?? "catalog"}>
              <label className="ed-metric">
                <span className="ed-metric-label">{t("edMetricEffort")}</span>
                <div className="ed-metric-value">
                  {pickerOptions.length > 0 ? (
                    <select
                      className="ed-effort-select"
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
                      className="ed-effort-input"
                      type="text"
                      value={form.effort}
                      placeholder={t("effortCustomPh")}
                      onChange={(e) => set("effort", e.target.value)}
                    />
                  )}
                </div>
                <span
                  className={`ed-metric-note${caps?.effort_verified ? " ok" : ""}`}
                >
                  {caps?.effort_verified
                    ? `✓ ${t("edVerified")}`
                    : caps
                      ? caps.source === "cli"
                        ? t("edCliSource")
                        : t("edCatalogSource")
                      : form.effort.trim()
                        ? t("edManualValue")
                        : t("edMetricUnset")}
                </span>
              </label>

              <label className="ed-metric">
                <span className="ed-metric-label">{t("edMetricContext")}</span>
                <div className="ed-metric-value">
                  <input
                    type="text"
                    inputMode="numeric"
                    value={form.context_window}
                    placeholder="—"
                    onChange={(e) => set("context_window", e.target.value)}
                  />
                  <span className="ed-unit">tok</span>
                </div>
                <span className="ed-metric-note">
                  {shortTokens(form.context_window) || t("edMetricUnset")}
                </span>
              </label>

              {isClaude && (
                <label className="ed-metric">
                  <span className="ed-metric-label">{t("edMetricOutput")}</span>
                  <div className="ed-metric-value">
                    <input
                      type="text"
                      inputMode="numeric"
                      value={form.max_output_tokens}
                      placeholder="—"
                      onChange={(e) => set("max_output_tokens", e.target.value)}
                    />
                    <span className="ed-unit">tok</span>
                  </div>
                  <span className="ed-metric-note">
                    {shortTokens(form.max_output_tokens) || t("edMetricUnset")}
                  </span>
                </label>
              )}

              <label className="ed-metric">
                <span className="ed-metric-label">{t("edMetricCompact")}</span>
                <div className="ed-metric-value">
                  <input
                    type="text"
                    inputMode="numeric"
                    value={form.auto_compact_window}
                    placeholder="—"
                    onChange={(e) => set("auto_compact_window", e.target.value)}
                  />
                  <span className="ed-unit">tok</span>
                </div>
                <span className="ed-metric-note">
                  {shortTokens(form.auto_compact_window) || t("edMetricUnset")}
                </span>
              </label>
            </div>

            {caps && pickerOptions.length === 0 && (
              <p className="ed-effort-desc">{t("effortUnknownHint")}</p>
            )}
            {caps && !form.context_window.trim() && (
              <p className="ed-effort-desc">{t("contextUnknownHint")}</p>
            )}
            {selectedEffort?.description && (
              <p className="ed-effort-desc">
                <strong>{selectedEffort.label}</strong> — {selectedEffort.description}
              </p>
            )}

            <div className="ed-chip-row">
              {caps ? (
                <span
                  className={`ed-chip${caps.source.includes("probe") ? " ok" : ""}`}
                >
                  {caps.source}
                </span>
              ) : (
                <span className="ed-chip">{t("edNotProbed")}</span>
              )}
              {caps?.effort_verified && (
                <span className="ed-chip ok">✓ {t("edVerified")}</span>
              )}
              {!form.model.trim() && (
                <span className="ed-chip warn">{t("capNeedModel")}</span>
              )}
            </div>

            {capsMsg && (
              <div className={`ed-status ${capsMsg.kind}`}>{capsMsg.text}</div>
            )}

            <EdDisclosure
              title={t("edWhy")}
              open={whyOpen}
              onToggle={() => setWhyOpen((v) => !v)}
            >
              <p className="ed-why">{t("capabilitiesHint")}</p>
              {caps?.notes.map((note, index) => (
                <p key={`${index}-${note}`} className="ed-why">
                  {note}
                </p>
              ))}
              <p className="ed-why">{t("edWhyDetail")}</p>
            </EdDisclosure>
          </section>
        </div>

        {saveError && (
          <p className="error-text ed-error">{t("saveError", { err: saveError })}</p>
        )}

        <footer className="ed-footer">
          <div className="ed-footer-status">
            {test.status === "ok" && (
              <span className="ed-status ok">
                ✓ {t("testOk")}
                {test.model_count !== null &&
                  ` · ${t("modelsCount", { n: test.model_count })}`}
                {test.message ? ` · ${test.message}` : ""}
              </span>
            )}
            {test.status === "fail" && (
              <span className="ed-status fail">
                {t("testFail", { msg: test.message })}
              </span>
            )}
            {loginMsg && (
              <span className={`ed-status ${loginMsg.kind}`}>{loginMsg.text}</span>
            )}
            {test.status === "idle" && !loginMsg && (
              <span className="ed-footer-hint">{t("edFooterHint")}</span>
            )}
          </div>
          <div className="ed-footer-actions">
            <button type="button" className="btn secondary" onClick={onBack}>
              {t("cancel")}
            </button>
            <button
              type="button"
              className="btn primary ed-save"
              onClick={runSave}
              disabled={saving || !form.name.trim() || (editing && form.id.trim() === "")}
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
