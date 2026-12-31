// Sessions pool — visibility-aware live refresh, optimistic pin/rename/delete,
// engine/status filters, Lucide icons, and non-blocking confirm dialogs.

import { useCallback, useEffect, useMemo, useState } from "react";
import {
  ChevronLeft,
  ChevronRight,
  Link2,
  Lock,
  Pencil,
  Pin,
  Play,
  RefreshCw,
  Search,
  Terminal,
  Trash2,
  X,
} from "lucide-react";
import {
  api,
  errorMessage,
  type Session,
  type SettingsData,
  type Status,
} from "./api";
import { useI18n, type TKey } from "./i18n";
import { useConfirm } from "./ui/ConfirmDialog";
import { useToast } from "./ui/Toast";
import { useVisibilityInterval } from "./ui/hooks";

const PAGE_SIZE = 10;
type SessionFilter = "all" | "pinned" | "running" | "claude" | "codex";

function providerLabel(
  v: string,
  t: (key: TKey, vars?: Record<string, string | number>) => string,
): string {
  if (v === "relay") return t("typeRelay");
  if (v === "official") return t("typeOfficial");
  if (v === "vllm" || v === "openai" || v === "openai-compatible") {
    return t("typeOpenaiComp");
  }
  return v || "—";
}

function relativeTime(
  modified: number,
  t: (key: TKey, vars?: Record<string, string | number>) => string,
): string {
  const secs = Math.max(0, Math.floor(Date.now() / 1000) - modified);
  if (secs < 60) return t("relJustNow");
  const mins = Math.floor(secs / 60);
  if (mins < 60) return t("relMinAgo", { n: mins });
  const hours = Math.floor(mins / 60);
  if (hours < 24) return t("relHourAgo", { n: hours });
  const days = Math.floor(hours / 24);
  if (days < 30) return t("relDayAgo", { n: days });
  return new Date(modified * 1000).toISOString().slice(0, 10);
}

interface ActionResult {
  sessionId: string;
  ok: boolean;
  text: string;
}

interface SessionsPageProps {
  status: Status | null;
}

export default function SessionsPage({ status }: SessionsPageProps) {
  const { t, lang } = useI18n();
  const confirm = useConfirm();
  const showToast = useToast();

  const [sessions, setSessions] = useState<Session[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [refreshing, setRefreshing] = useState(false);
  const [result, setResult] = useState<ActionResult | null>(null);
  const [search, setSearch] = useState("");
  const [filter, setFilter] = useState<SessionFilter>("all");
  const [page, setPage] = useState(1);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [titleDraft, setTitleDraft] = useState("");
  const [clearing, setClearing] = useState(false);
  const [proxyMode, setProxyMode] = useState<Record<string, boolean>>({});
  const [proxySettings, setProxySettings] = useState<SettingsData | null>(null);

  useEffect(() => {
    api
      .getSettings()
      .then(setProxySettings)
      .catch(() => setProxySettings(null));
  }, []);

  const proxyConfigured =
    !!proxySettings &&
    proxySettings.proxy_host.trim() !== "" &&
    proxySettings.proxy_port > 0;

  const load = useCallback(async (manual = false) => {
    if (manual) setRefreshing(true);
    try {
      setSessions(await api.listSessions());
      setError(null);
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      if (manual) setRefreshing(false);
    }
  }, []);

  useEffect(() => {
    void load(false);
  }, [load]);

  // Pause 4 s polling when the window is hidden/minimized; auto-refresh on return.
  useVisibilityInterval(() => void load(false), 4000);

  function cliMissing(engine: string): boolean {
    if (!status) return false;
    return engine === "claude" ? !status.claude_found : !status.codex_found;
  }

  async function resume(s: Session) {
    if (s.open && s.activity !== "background") {
      setResult({ sessionId: s.session_id, ok: false, text: t("sessionAlreadyOpen") });
      return;
    }
    if (cliMissing(s.engine)) {
      setResult({
        sessionId: s.session_id,
        ok: false,
        text: t("launchCliMissing", {
          cli: s.engine === "claude" ? "Claude" : "Codex",
        }),
      });
      return;
    }
    const useProxy = s.profile_use_proxy || proxyMode[s.session_id] === true;
    if (useProxy && !proxyConfigured) {
      setResult({
        sessionId: s.session_id,
        ok: false,
        text: t("sessionProxyNeedConfig"),
      });
      return;
    }
    setBusy(s.session_id);
    setResult(null);
    try {
      const launch = await api.resumeSession(s.session_id, useProxy);
      const msg =
        launch.warning ??
        t(s.activity === "background" ? "sessionAttached" : "sessionResumed");
      setResult({ sessionId: s.session_id, ok: !launch.warning, text: msg });
      showToast(msg, launch.warning ? "warn" : "success");
      await load(false);
    } catch (e) {
      const msg = t("sessionResumeFail", { err: errorMessage(e) });
      setResult({ sessionId: s.session_id, ok: false, text: msg });
      showToast(msg, "error");
    } finally {
      setBusy(null);
    }
  }

  async function togglePin(s: Session) {
    const nextPinned = !s.pinned;
    // Optimistic update for instant 0ms response
    const prev = sessions;
    setSessions((list) =>
      list
        ? list.map((row) =>
            row.session_id === s.session_id ? { ...row, pinned: nextPinned } : row,
          )
        : list,
    );
    try {
      await api.setSessionPinned(s.session_id, nextPinned);
    } catch (e) {
      setSessions(prev);
      setResult({
        sessionId: s.session_id,
        ok: false,
        text: t("pinFail", { err: errorMessage(e) }),
      });
    }
  }

  function startRename(s: Session) {
    setEditingId(s.session_id);
    setTitleDraft(s.title ?? "");
  }

  async function saveTitle(s: Session) {
    setBusy(s.session_id);
    const nextTitle = titleDraft.trim() || null;
    const prev = sessions;
    setSessions((list) =>
      list
        ? list.map((row) =>
            row.session_id === s.session_id ? { ...row, title: nextTitle } : row,
          )
        : list,
    );
    setEditingId(null);
    try {
      await api.setSessionTitle(s.session_id, titleDraft);
    } catch (e) {
      setSessions(prev);
      setResult({
        sessionId: s.session_id,
        ok: false,
        text: t("titleFail", { err: errorMessage(e) }),
      });
    } finally {
      setBusy(null);
    }
  }

  async function remove(s: Session) {
    const ok = await confirm({
      title: lang === "zh" ? "删除会话" : "Delete Session",
      message: t("confirmDeleteSession", { id: s.title || s.session_id }),
      confirmLabel: t("deleteBtn"),
      cancelLabel: t("cancel"),
      tone: "danger",
    });
    if (!ok) return;
    setBusy(s.session_id);
    const prev = sessions;
    setSessions((list) =>
      list ? list.filter((row) => row.session_id !== s.session_id) : list,
    );
    setEditingId(null);
    try {
      await api.deleteSession(s.session_id);
      showToast(lang === "zh" ? "会话已删除" : "Session deleted", "success");
    } catch (e) {
      setSessions(prev);
      setResult({
        sessionId: s.session_id,
        ok: false,
        text: t("sessionDeleteFail", { err: errorMessage(e) }),
      });
    } finally {
      setBusy(null);
    }
  }

  async function clearUnpinned() {
    const deletable = (sessions ?? []).filter((s) => !s.pinned && !s.open).length;
    if (deletable === 0) {
      showToast(t("clearUnpinnedNone"), "info");
      return;
    }
    const ok = await confirm({
      title: t("clearUnpinnedBtn"),
      message: t("confirmClearUnpinned", { n: deletable }),
      confirmLabel: t("clearUnpinnedBtn"),
      cancelLabel: t("cancel"),
      tone: "danger",
    });
    if (!ok) return;
    setClearing(true);
    try {
      const n = await api.clearUnpinnedSessions();
      showToast(
        n > 0 ? t("clearUnpinnedDone", { n }) : t("clearUnpinnedNone"),
        "success",
      );
      await load(false);
    } catch (e) {
      showToast(t("clearUnpinnedFail", { err: errorMessage(e) }), "error");
    } finally {
      setClearing(false);
    }
  }

  const all = sessions ?? [];
  const counts = useMemo(() => {
    let pinned = 0;
    let running = 0;
    let claude = 0;
    let codex = 0;
    for (const s of all) {
      if (s.pinned) pinned++;
      if (s.open) running++;
      if (s.engine === "claude") claude++;
      else codex++;
    }
    return { all: all.length, pinned, running, claude, codex };
  }, [all]);

  const sorted = useMemo(() => {
    const q = search.trim().toLowerCase();
    const filtered = all.filter((s) => {
      if (filter === "pinned" && !s.pinned) return false;
      if (filter === "running" && !s.open) return false;
      if (filter === "claude" && s.engine !== "claude") return false;
      if (filter === "codex" && s.engine !== "codex") return false;
      if (!q) return true;
      const label = (s.title ?? s.preview).toLowerCase();
      return (
        label.includes(q) ||
        s.session_id.toLowerCase().includes(q) ||
        s.profile_name.toLowerCase().includes(q) ||
        (s.cwd?.toLowerCase().includes(q) ?? false)
      );
    });
    return [...filtered].sort(
      (a, b) => Number(b.pinned) - Number(a.pinned) || b.modified - a.modified,
    );
  }, [all, filter, search]);

  const pages = Math.max(1, Math.ceil(sorted.length / PAGE_SIZE));
  const clampedPage = Math.min(page, pages);
  const visible = sorted.slice(
    (clampedPage - 1) * PAGE_SIZE,
    clampedPage * PAGE_SIZE,
  );

  return (
    <div className="list-page">
      <div className="page-header">
        <div className="page-header-copy">
          <h2>{t("sessionsTitle")}</h2>
          <p>
            {lang === "zh"
              ? `共 ${counts.all} 个历史会话${counts.running > 0 ? ` · ${counts.running} 个运行中` : ""}`
              : `${counts.all} sessions${counts.running > 0 ? ` · ${counts.running} active` : ""}`}
          </p>
        </div>
        <div className="page-toolbar">
          <button
            type="button"
            className="btn secondary small"
            onClick={() => void load(true)}
            disabled={refreshing}
          >
            <RefreshCw size={14} className={refreshing ? "ed-spin" : ""} />
            {t("sessionRefresh")}
          </button>
          <button
            type="button"
            className="btn danger small"
            disabled={clearing || sessions === null || sessions.length === 0}
            onClick={() => void clearUnpinned()}
          >
            <Trash2 size={14} />
            {clearing ? t("clearingUnpinned") : t("clearUnpinnedBtn")}
          </button>
        </div>
      </div>

      {all.length > 0 && (
        <div className="sub-toolbar">
          <div className="filter-pills" role="group">
            <button
              type="button"
              className={filter === "all" ? "active" : ""}
              onClick={() => {
                setFilter("all");
                setPage(1);
              }}
            >
              {lang === "zh" ? `全部 (${counts.all})` : `All (${counts.all})`}
            </button>
            <button
              type="button"
              className={filter === "pinned" ? "active" : ""}
              onClick={() => {
                setFilter("pinned");
                setPage(1);
              }}
            >
              {lang === "zh" ? `置顶 (${counts.pinned})` : `Pinned (${counts.pinned})`}
            </button>
            <button
              type="button"
              className={filter === "running" ? "active" : ""}
              onClick={() => {
                setFilter("running");
                setPage(1);
              }}
            >
              {lang === "zh" ? `运行中 (${counts.running})` : `Active (${counts.running})`}
            </button>
            <button
              type="button"
              className={filter === "claude" ? "active" : ""}
              onClick={() => {
                setFilter("claude");
                setPage(1);
              }}
            >
              Claude ({counts.claude})
            </button>
            <button
              type="button"
              className={filter === "codex" ? "active" : ""}
              onClick={() => {
                setFilter("codex");
                setPage(1);
              }}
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
              placeholder={t("sessionSearchPh")}
              value={search}
              onChange={(e) => {
                setSearch(e.target.value);
                setPage(1);
              }}
            />
            {search && (
              <button
                type="button"
                className="search-box-clear"
                aria-label="Clear"
                onClick={() => {
                  setSearch("");
                  setPage(1);
                }}
              >
                <X size={12} />
              </button>
            )}
          </div>
        </div>
      )}

      {error && <p className="error-text">{error}</p>}

      {sessions === null && (
        <div className="usage-skeleton">
          {[0, 1, 2, 3].map((i) => (
            <div key={i} className="usage-skeleton-row" style={{ height: 76 }} />
          ))}
        </div>
      )}

      {sessions !== null && all.length === 0 && !error && (
        <div className="empty-state">
          <div className="empty-state-icon">
            <Terminal size={22} />
          </div>
          <strong>{t("sessionsEmpty")}</strong>
          <p className="hint">{t("sessionsEmptyHint")}</p>
        </div>
      )}

      {sessions !== null && all.length > 0 && visible.length === 0 && (
        <div className="empty-state">
          <div className="empty-state-icon">
            <Search size={20} />
          </div>
          <p>{t("noSearchResults", { q: search.trim() || filter })}</p>
        </div>
      )}

      <div className="session-list">
        {visible.map((s) => (
          <div
            key={`${s.profile_id}:${s.engine}:${s.session_id}`}
            className={`session-row${s.pinned ? " pinned" : ""}`}
          >
            <div className="session-main">
              <div className="session-chips">
                <span className={`cli-chip ${s.engine === "claude" ? "claude" : "codex"}`}>
                  {s.engine === "claude" ? "Claude" : "Codex"}
                </span>
                <span className="badge">
                  {s.profile_name}
                  {s.provider_type ? ` · ${providerLabel(s.provider_type, t)}` : ""}
                </span>
                {s.open && (
                  <span className="open-chip" title={t("sessionAlreadyOpen")}>
                    {t("sessionOpen")}
                  </span>
                )}
              </div>
              {editingId === s.session_id ? (
                <div className="session-title-edit">
                  <input
                    autoFocus
                    value={titleDraft}
                    placeholder={t("sessionTitlePh")}
                    onChange={(e) => setTitleDraft(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") void saveTitle(s);
                      if (e.key === "Escape") setEditingId(null);
                    }}
                  />
                  <button
                    type="button"
                    className="btn primary small"
                    disabled={busy === s.session_id}
                    onClick={() => void saveTitle(s)}
                  >
                    {t("save")}
                  </button>
                  <button
                    type="button"
                    className="btn secondary small"
                    onClick={() => setEditingId(null)}
                  >
                    {t("cancel")}
                  </button>
                </div>
              ) : (
                <p className="session-title">{s.title || s.preview || "…"}</p>
              )}
              {editingId === s.session_id && s.open && (
                <p className="session-title-note">{t("sessionRenameOpenHint")}</p>
              )}
              {s.cwd && (
                <p className="session-cwd mono" title={s.cwd}>
                  <span className="muted">{t("sessionCwd")} </span>
                  {s.cwd}
                </p>
              )}
            </div>

            <div className="session-side">
              <div className="session-side-top">
                <span className="session-time">{relativeTime(s.modified, t)}</span>
                <div className="session-actions">
                  <button
                    type="button"
                    className={`icon-btn${s.pinned ? " active" : ""}`}
                    title={s.pinned ? t("sessionUnpin") : t("sessionPin")}
                    disabled={busy === s.session_id}
                    onClick={() => void togglePin(s)}
                  >
                    <Pin size={14} />
                  </button>
                  <button
                    type="button"
                    className="icon-btn"
                    title={s.open ? t("sessionRenameOpenHint") : t("sessionRename")}
                    onClick={() => startRename(s)}
                  >
                    <Pencil size={14} />
                  </button>
                  <button
                    type="button"
                    className="icon-btn danger"
                    title={t("sessionDelete")}
                    disabled={busy === s.session_id || s.open}
                    onClick={() => void remove(s)}
                  >
                    <Trash2 size={14} />
                  </button>
                </div>
              </div>

              {s.resumable ? (
                <div className="session-launch-row">
                  <div
                    className={`proxy-seg${s.profile_use_proxy ? " proxy-seg--locked" : ""}`}
                    role="group"
                    title={
                      s.profile_use_proxy
                        ? t("sessionProxyLockedTip")
                        : t("sessionProxyTip")
                    }
                  >
                    <button
                      type="button"
                      className={
                        s.profile_use_proxy || proxyMode[s.session_id] === true
                          ? ""
                          : "on"
                      }
                      disabled={busy === s.session_id || s.profile_use_proxy}
                      onClick={() =>
                        setProxyMode((m) => ({ ...m, [s.session_id]: false }))
                      }
                    >
                      {t("connDirect")}
                    </button>
                    <button
                      type="button"
                      className={
                        s.profile_use_proxy || proxyMode[s.session_id] === true
                          ? "on"
                          : ""
                      }
                      disabled={
                        busy === s.session_id ||
                        s.profile_use_proxy ||
                        !proxyConfigured
                      }
                      title={
                        s.profile_use_proxy
                          ? t("sessionProxyLockedTip")
                          : !proxyConfigured
                            ? t("sessionProxyNeedConfig")
                            : undefined
                      }
                      onClick={() =>
                        setProxyMode((m) => ({ ...m, [s.session_id]: true }))
                      }
                    >
                      {s.profile_use_proxy && <Lock size={11} />}
                      {t("connProxy")}
                    </button>
                  </div>
                  <button
                    type="button"
                    className="btn primary small"
                    disabled={
                      busy === s.session_id ||
                      (s.open && s.activity !== "background") ||
                      cliMissing(s.engine) ||
                      (s.profile_use_proxy && !proxyConfigured)
                    }
                    title={
                      cliMissing(s.engine)
                        ? t("launchCliMissing", {
                            cli: s.engine === "claude" ? "Claude" : "Codex",
                          })
                        : s.profile_use_proxy && !proxyConfigured
                          ? t("sessionProxyNeedConfig")
                          : undefined
                    }
                    onClick={() => void resume(s)}
                  >
                    {s.activity === "background" ? <Link2 size={13} /> : <Play size={13} />}
                    {busy === s.session_id
                      ? t("resuming")
                      : s.activity === "background"
                        ? t("sessionAttach")
                        : s.activity === "starting"
                          ? t("sessionStarting")
                          : s.activity === "unknown"
                            ? t("sessionUnknown")
                            : s.open
                              ? t("sessionOpen")
                              : t("sessionResume")}
                  </button>
                </div>
              ) : (
                <span className="muted">{t("sessionNoProfile")}</span>
              )}
            </div>

            {result && result.sessionId === s.session_id && (
              <p className={`session-result ${result.ok ? "ok-text" : "error-text"}`}>
                {result.text}
              </p>
            )}
          </div>
        ))}
      </div>

      {sessions !== null && all.length > 0 && pages > 1 && (
        <div className="pager">
          <button
            type="button"
            className="btn secondary small"
            disabled={clampedPage <= 1}
            onClick={() => setPage(clampedPage - 1)}
          >
            <ChevronLeft size={14} />
            {t("prevPage")}
          </button>
          <span className="muted">{t("pageOf", { a: clampedPage, b: pages })}</span>
          <button
            type="button"
            className="btn secondary small"
            disabled={clampedPage >= pages}
            onClick={() => setPage(clampedPage + 1)}
          >
            {t("nextPage")}
            <ChevronRight size={14} />
          </button>
        </div>
      )}
    </div>
  );
}
