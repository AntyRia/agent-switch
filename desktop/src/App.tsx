// Agent Switch — root shell with left sidebar, unified Light/Dark theme,
// stacked toasts, and custom confirmation dialogs.

import { useCallback, useEffect, useMemo, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import {
  BarChart3,
  Globe,
  Info,
  KeyRound,
  Layers,
  Monitor,
  Moon,
  Pencil,
  Play,
  Plus,
  Search,
  Settings as SettingsIcon,
  Sun,
  Terminal,
  Trash2,
  X,
} from "lucide-react";
import {
  api,
  errorMessage,
  type ProfileView,
  type Status,
  type UpdateInfo,
} from "./api";
import AboutPage from "./About";
import Editor from "./Editor";
import LaunchModal from "./Launch";
import SessionsPage from "./Sessions";
import UsagePage from "./Usage";
import SettingsPage from "./Settings";
import UpdateModal from "./UpdateModal";
import { I18nProvider, useI18n, type TKey } from "./i18n";
import { ThemeProvider, useTheme } from "./ui/ThemeContext";
import { ConfirmProvider, useConfirm } from "./ui/ConfirmDialog";
import { ToastProvider, useToast } from "./ui/Toast";

type View =
  | { name: "list" }
  | { name: "editor"; id: string | null }
  | { name: "sessions" }
  | { name: "usage" }
  | { name: "settings" }
  | { name: "about" };

export default function App() {
  return (
    <ThemeProvider>
      <I18nProvider>
        <ToastProvider>
          <ConfirmProvider>
            <AppInner />
          </ConfirmProvider>
        </ToastProvider>
      </I18nProvider>
    </ThemeProvider>
  );
}

function typeLabel(
  p: ProfileView,
  t: (key: TKey, vars?: Record<string, string | number>) => string,
): string {
  const v = p.provider_type;
  if (v === "relay") return t("typeRelay");
  if (v === "official") return t("typeOfficial");
  if (v === "vllm" || v === "openai" || v === "openai-compatible") {
    return t("typeOpenaiComp");
  }
  return v;
}

const UPDATE_DISMISS_KEY = "agent-switch-update-dismissed";

function AppInner() {
  const { t, lang, toggle } = useI18n();
  const { mode: themeMode, setMode: setThemeMode } = useTheme();
  const showToast = useToast();
  const confirm = useConfirm();

  const [view, setView] = useState<View>({ name: "list" });
  const [profiles, setProfiles] = useState<ProfileView[]>([]);
  const [proxyConfigured, setProxyConfigured] = useState(false);
  const [status, setStatus] = useState<Status | null>(null);
  const [listError, setListError] = useState<string | null>(null);
  const [launchingProfile, setLaunchingProfile] = useState<ProfileView | null>(null);
  const [updateInfo, setUpdateInfo] = useState<UpdateInfo | null>(null);

  const refresh = useCallback(async () => {
    try {
      setProfiles(await api.listProfiles());
      setListError(null);
    } catch (e) {
      setListError(errorMessage(e));
    }
    try {
      setStatus(await api.getStatus());
    } catch {
      // Keep previous status on failure.
    }
    try {
      const s = await api.getSettings();
      setProxyConfigured(s.proxy_host.trim() !== "" && s.proxy_port > 0);
    } catch {
      // Keep previous proxyConfigured on failure.
    }
  }, []);

  const recheckStatus = useCallback(async () => {
    try {
      setStatus(await api.getStatus(true));
      showToast(lang === "zh" ? "CLI 状态已刷新" : "CLI status refreshed", "info");
    } catch {
      // Keep previous status.
    }
  }, [lang, showToast]);

  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    listen("profiles://changed", () => {
      void refresh();
    })
      .then((u) => {
        if (cancelled) {
          u();
          return;
        }
        unlisten = u;
      })
      .catch(() => {});
    void refresh();
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [refresh]);

  useEffect(() => {
    if (view.name !== "list") return;
    api
      .getSettings()
      .then((s) =>
        setProxyConfigured(s.proxy_host.trim() !== "" && s.proxy_port > 0),
      )
      .catch(() => {});
  }, [view.name]);

  useEffect(() => {
    api
      .checkForUpdate(false)
      .then((i) => {
        if (!i.latest || !i.has_update) return;
        let dismissed: string | null = null;
        try {
          dismissed = window.localStorage.getItem(UPDATE_DISMISS_KEY);
        } catch {
          // ignore
        }
        if (dismissed !== i.latest) setUpdateInfo(i);
      })
      .catch(() => {});
  }, []);

  function closeUpdateModal() {
    if (updateInfo?.latest) {
      try {
        window.localStorage.setItem(UPDATE_DISMISS_KEY, updateInfo.latest);
      } catch {
        // ignore
      }
    }
    setUpdateInfo(null);
  }

  async function checkForUpdatesNow() {
    try {
      const i = await api.checkForUpdate(true);
      if (i.has_update && i.latest) {
        setUpdateInfo(i);
      } else if (i.latest) {
        showToast(
          i.cached
            ? t("updateLatestCached", { v: i.latest })
            : t("updateLatest", { v: i.latest }),
          "info",
        );
      } else {
        showToast(t("updateUnreachable"), "warn");
      }
    } catch (e) {
      showToast(t("updateCheckFail", { err: errorMessage(e) }), "error");
    }
  }

  async function handleDelete(p: ProfileView) {
    const ok = await confirm({
      title: lang === "zh" ? "删除配置" : "Delete Profile",
      message: t("confirmDelete", { name: p.name }),
      confirmLabel: t("deleteBtn"),
      cancelLabel: t("cancel"),
      tone: "danger",
    });
    if (!ok) return;
    // Optimistic removal
    const prev = profiles;
    setProfiles((list) => list.filter((item) => item.id !== p.id));
    try {
      await api.deleteProfile(p.id);
      showToast(t("toastDeleted", { name: p.name }), "success");
      void refresh();
    } catch (e) {
      setProfiles(prev);
      showToast(t("toastDeleteFailed", { err: errorMessage(e) }), "error");
    }
  }

  async function handleLogin(p: ProfileView) {
    try {
      const r = await api.loginProfile(p.id, p.use_proxy ? true : undefined);
      showToast(
        r.warning ? `⚠ ${r.warning}` : t("loginStarted"),
        r.warning ? "warn" : "success",
      );
    } catch (e) {
      showToast(t("loginFail", { err: errorMessage(e) }), "error");
    }
  }

  async function handleToggleUseProxy(p: ProfileView, next: boolean) {
    const prev = profiles;
    setProfiles((list) =>
      list.map((item) =>
        item.id === p.id ? { ...item, use_proxy: next } : item,
      ),
    );
    try {
      await api.setProfileUseProxy(p.id, next);
      if (next && !proxyConfigured) {
        showToast(t("cardUseProxyNeedConfig"), "warn");
      }
    } catch (e) {
      setProfiles(prev);
      showToast(t("cardUseProxyFail", { err: errorMessage(e) }), "error");
    }
  }

  const goBack = () => setView({ name: "list" });
  const isProfilesActive = view.name === "list" || view.name === "editor";

  return (
    <div className="app-shell">
      <aside className="sidebar" aria-label="Main navigation">
        <button
          type="button"
          className="sidebar-brand"
          onClick={goBack}
          title={t("backToList")}
        >
          <img className="sidebar-logo" src="/app-icon.png" alt="Agent Switch" />
          <div className="sidebar-brand-copy">
            <span className="sidebar-brand-title">Agent Switch</span>
            <span className="sidebar-brand-ver">
              {status ? `v${status.version}` : "…"}
            </span>
          </div>
        </button>

        <nav className="sidebar-nav">
          <button
            type="button"
            className={`nav-item${isProfilesActive ? " active" : ""}`}
            onClick={() => setView({ name: "list" })}
            title={t("navProfiles")}
          >
            <Layers size={16} />
            <span className="nav-item-label">{t("navProfiles")}</span>
            <span className="nav-badge">{profiles.length}</span>
          </button>

          <button
            type="button"
            className={`nav-item${view.name === "sessions" ? " active" : ""}`}
            onClick={() => setView({ name: "sessions" })}
            title={t("navSessions")}
          >
            <Terminal size={16} />
            <span className="nav-item-label">{t("navSessions")}</span>
          </button>

          <button
            type="button"
            className={`nav-item${view.name === "usage" ? " active" : ""}`}
            onClick={() => setView({ name: "usage" })}
            title={lang === "zh" ? "用量分析" : "Usage"}
          >
            <BarChart3 size={16} />
            <span className="nav-item-label">
              {lang === "zh" ? "用量分析" : "Usage"}
            </span>
          </button>

          <button
            type="button"
            className={`nav-item${view.name === "settings" ? " active" : ""}`}
            onClick={() => setView({ name: "settings" })}
            title={t("navSettings")}
          >
            <SettingsIcon size={16} />
            <span className="nav-item-label">{t("navSettings")}</span>
          </button>

          <button
            type="button"
            className={`nav-item${view.name === "about" ? " active" : ""}`}
            onClick={() => setView({ name: "about" })}
            title={t("navAbout")}
          >
            <Info size={16} />
            <span className="nav-item-label">{t("navAbout")}</span>
          </button>
        </nav>

        <div className="sidebar-foot">
          <button
            type="button"
            className="cli-dock"
            onClick={() => setView({ name: "about" })}
            title={
              status
                ? `Codex: ${status.codex_version ?? "missing"} | Claude: ${status.claude_version ?? "missing"}`
                : t("statusLoading")
            }
          >
            <div className="cli-dock-row">
              <span className="cli-dock-name">
                <span
                  className={`status-dot ${
                    status === null ? "loading" : status.codex_found ? "ok" : "fail"
                  }`}
                />
                <span>Codex</span>
              </span>
              <span className="cli-dock-ver">
                {status === null
                  ? "…"
                  : (status.codex_version?.replace(/^codex-cli\s+/i, "") ?? "—")}
              </span>
            </div>
            <div className="cli-dock-row">
              <span className="cli-dock-name">
                <span
                  className={`status-dot ${
                    status === null ? "loading" : status.claude_found ? "ok" : "fail"
                  }`}
                />
                <span>Claude</span>
              </span>
              <span className="cli-dock-ver">
                {status === null
                  ? "…"
                  : (status.claude_version?.replace(/\s*\(Claude Code\)$/i, "") ?? "—")}
              </span>
            </div>
          </button>

          <div className="sidebar-controls">
            <div
              className="theme-seg"
              role="group"
              aria-label={lang === "zh" ? "主题切换" : "Theme"}
            >
              <button
                type="button"
                className={themeMode === "light" ? "active" : ""}
                onClick={() => setThemeMode("light")}
                title={lang === "zh" ? "浅色" : "Light"}
              >
                <Sun size={13} />
              </button>
              <button
                type="button"
                className={themeMode === "dark" ? "active" : ""}
                onClick={() => setThemeMode("dark")}
                title={lang === "zh" ? "深色" : "Dark"}
              >
                <Moon size={13} />
              </button>
              <button
                type="button"
                className={themeMode === "system" ? "active" : ""}
                onClick={() => setThemeMode("system")}
                title={lang === "zh" ? "跟随系统" : "System"}
              >
                <Monitor size={13} />
              </button>
            </div>
            <button
              type="button"
              className="lang-btn"
              onClick={toggle}
              title={t("langToggleTitle")}
            >
              {lang === "zh" ? "EN" : "中文"}
            </button>
          </div>
        </div>
      </aside>

      <div className="main-viewport">
        <main
          key={view.name === "editor" ? `editor-${view.id ?? "new"}` : view.name}
          className={"content" + (view.name === "usage" ? " content-wide" : "")}
        >
          {view.name === "list" && (
            <ListView
              profiles={profiles}
              proxyConfigured={proxyConfigured}
              error={listError}
              onAdd={() => setView({ name: "editor", id: null })}
              onEdit={(id) => setView({ name: "editor", id })}
              onLaunch={(p) => setLaunchingProfile(p)}
              onLogin={handleLogin}
              onToggleUseProxy={handleToggleUseProxy}
              onDelete={handleDelete}
            />
          )}

          {view.name === "editor" && (
            <Editor
              id={view.id}
              onBack={goBack}
              onSaved={() => {
                showToast(t("toastSaved"), "success");
                goBack();
                void refresh();
              }}
            />
          )}

          {view.name === "sessions" && <SessionsPage status={status} />}

          {view.name === "usage" && <UsagePage profiles={profiles} />}

          {view.name === "settings" && <SettingsPage />}

          {view.name === "about" && (
            <AboutPage
              status={status}
              onRecheck={() => void recheckStatus()}
              onCheckUpdate={() => void checkForUpdatesNow()}
            />
          )}
        </main>
      </div>

      {launchingProfile && (
        <LaunchModal
          profile={launchingProfile}
          cliFound={
            launchingProfile.cli === "claude"
              ? status?.claude_found ?? false
              : status?.codex_found ?? false
          }
          onRecheck={() => void recheckStatus()}
          onGoSettings={() => {
            setLaunchingProfile(null);
            setView({ name: "settings" });
          }}
          onClose={() => setLaunchingProfile(null)}
          onLaunched={(r) => {
            const started =
              launchingProfile.cli === "claude"
                ? t("launchStartedClaude")
                : t("launchStartedCodex");
            setLaunchingProfile(null);
            showToast(
              r.warning ? `⚠ ${r.warning}` : started,
              r.warning ? "warn" : "success",
            );
          }}
        />
      )}

      {updateInfo && (
        <UpdateModal info={updateInfo} onClose={closeUpdateModal} />
      )}
    </div>
  );
}

interface ListViewProps {
  profiles: ProfileView[];
  proxyConfigured: boolean;
  error: string | null;
  onAdd: () => void;
  onEdit: (id: string) => void;
  onLaunch: (p: ProfileView) => void;
  onLogin: (p: ProfileView) => void;
  onToggleUseProxy: (p: ProfileView, next: boolean) => void;
  onDelete: (p: ProfileView) => void;
}

function ListView({
  profiles,
  proxyConfigured,
  error,
  onAdd,
  onEdit,
  onLaunch,
  onLogin,
  onToggleUseProxy,
  onDelete,
}: ListViewProps) {
  const { t, lang } = useI18n();
  const [engineFilter, setEngineFilter] = useState<"all" | "claude" | "codex">("all");
  const [search, setSearch] = useState("");

  const filtered = useMemo(() => {
    const q = search.trim().toLowerCase();
    return profiles.filter((p) => {
      if (engineFilter !== "all" && p.cli !== engineFilter) return false;
      if (!q) return true;
      return (
        p.name.toLowerCase().includes(q) ||
        p.model.toLowerCase().includes(q) ||
        p.base_url.toLowerCase().includes(q) ||
        p.description.toLowerCase().includes(q)
      );
    });
  }, [profiles, engineFilter, search]);

  const counts = useMemo(() => {
    let claude = 0;
    let codex = 0;
    for (const p of profiles) {
      if (p.cli === "claude") claude++;
      else codex++;
    }
    return { all: profiles.length, claude, codex };
  }, [profiles]);

  return (
    <div className="list-page">
      <div className="page-header">
        <div className="page-header-copy">
          <h2>{t("profilesTitle")}</h2>
          <p>{t("topbarSub")}</p>
        </div>
        <div className="page-toolbar">
          <button type="button" className="btn primary" onClick={onAdd}>
            <Plus size={15} />
            {t("addBtn")}
          </button>
        </div>
      </div>

      {profiles.length > 0 && (
        <div className="sub-toolbar">
          <div className="filter-pills" role="group">
            <button
              type="button"
              className={engineFilter === "all" ? "active" : ""}
              onClick={() => setEngineFilter("all")}
            >
              {lang === "zh" ? `全部 (${counts.all})` : `All (${counts.all})`}
            </button>
            <button
              type="button"
              className={engineFilter === "claude" ? "active" : ""}
              onClick={() => setEngineFilter("claude")}
            >
              Claude ({counts.claude})
            </button>
            <button
              type="button"
              className={engineFilter === "codex" ? "active" : ""}
              onClick={() => setEngineFilter("codex")}
            >
              Codex ({counts.codex})
            </button>
          </div>
          <div className="search-box">
            <span className="search-box-icon" aria-hidden="true">
              <Search size={14} />
            </span>
            <input
              type="search"
              placeholder={
                lang === "zh" ? "搜索名称、模型或接口地址…" : "Filter by name, model, or URL…"
              }
              value={search}
              onChange={(e) => setSearch(e.target.value)}
            />
            {search && (
              <button
                type="button"
                className="search-box-clear"
                aria-label="Clear"
                onClick={() => setSearch("")}
              >
                <X size={12} />
              </button>
            )}
          </div>
        </div>
      )}

      {error && <p className="error-text">{t("listError", { err: error })}</p>}

      {profiles.length === 0 && !error && (
        <div className="empty-state">
          <div className="empty-state-icon">
            <Layers size={22} />
          </div>
          <strong>{t("emptyState")}</strong>
          <p className="hint">{t("emptyHint")}</p>
          <button
            type="button"
            className="btn primary small"
            style={{ marginTop: 12 }}
            onClick={onAdd}
          >
            <Plus size={14} />
            {t("addBtn")}
          </button>
        </div>
      )}

      {profiles.length > 0 && filtered.length === 0 && (
        <div className="empty-state">
          <div className="empty-state-icon">
            <Search size={20} />
          </div>
          <p>{t("noSearchResults", { q: search.trim() || engineFilter })}</p>
          <button
            type="button"
            className="btn secondary small"
            style={{ marginTop: 10 }}
            onClick={() => {
              setSearch("");
              setEngineFilter("all");
            }}
          >
            {lang === "zh" ? "清除筛选" : "Reset filters"}
          </button>
        </div>
      )}

      <div className="card-grid">
        {filtered.map((p) => (
          <div key={p.id} className={`profile-card ${p.cli}`}>
            <div className="card-head">
              <div className="card-title-group">
                <h3 title={p.name}>{p.name}</h3>
                {p.description && (
                  <p className="card-desc" title={p.description}>
                    {p.description}
                  </p>
                )}
              </div>
              <span className={`cli-chip ${p.cli === "claude" ? "claude" : "codex"}`}>
                {p.cli === "claude" ? "Claude" : "Codex"}
              </span>
            </div>

            <dl className="card-meta">
              <dt>{t("cardModel")}</dt>
              <dd className="mono" title={p.model}>{p.model}</dd>
              <dt>{t("cardBaseUrl")}</dt>
              <dd className="mono" title={p.base_url}>{p.base_url}</dd>
              <dt>{t("cardProvider")}</dt>
              <dd>{typeLabel(p, t)}</dd>
              <dt>{t("cardApiKey")}</dt>
              <dd className={p.has_api_key ? "ok-text" : "fail-text"}>
                {p.has_api_key ? t("keyConfigured") : t("keyMissing")}
              </dd>
            </dl>

            <div className="card-proxy-row" title={t("cardUseProxyHint")}>
              <span className="card-proxy-label">
                <Globe size={13} />
                <span>{t("cardUseProxy")}</span>
                {p.use_proxy && !proxyConfigured && (
                  <span className="card-proxy-warn" title={t("proxyNotConfigured")}>
                    !
                  </span>
                )}
              </span>
              <label className="switch switch-sm">
                <input
                  type="checkbox"
                  checked={p.use_proxy}
                  onChange={(e) => onToggleUseProxy(p, e.target.checked)}
                />
                <span className="switch-track" />
              </label>
            </div>

            <div className="card-actions">
              <button
                type="button"
                className="btn primary small"
                onClick={() => onLaunch(p)}
              >
                <Play size={13} />
                {t("launchBtn")}
              </button>
              {p.provider_type === "official" && (
                <button
                  type="button"
                  className="icon-btn"
                  onClick={() => onLogin(p)}
                  title={t("loginHint")}
                >
                  <KeyRound size={14} />
                </button>
              )}
              <button
                type="button"
                className="icon-btn"
                onClick={() => onEdit(p.id)}
                title={t("editBtn")}
              >
                <Pencil size={14} />
              </button>
              <button
                type="button"
                className="icon-btn danger"
                onClick={() => onDelete(p)}
                title={t("deleteBtn")}
              >
                <Trash2 size={14} />
              </button>
            </div>
          </div>
        ))}
      </div>
    </div>
  );
}
