// Settings page: global launch settings (settings.toml, shared with CLI) —
// dangerous mode toggle switch, proxy host/port, terminal picker, session pool
// migration (with ConfirmDialog), and searchable live log tail viewer.

import { useCallback, useEffect, useMemo, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import {
  Check,
  Copy,
  FileText,
  FolderOpen,
  FolderSync,
  Globe,
  RefreshCw,
  Save,
  Search,
  ShieldAlert,
  Terminal,
  X,
} from "lucide-react";
import {
  api,
  errorMessage,
  type LogsResult,
  type PoolMigrationResult,
  type PoolStatus,
  type SettingsData,
  type SettingsDraft,
  type TerminalInfo,
} from "./api";
import { useI18n } from "./i18n";
import { useConfirm } from "./ui/ConfirmDialog";
import { useToast } from "./ui/Toast";
import { useCopyFeedback } from "./ui/hooks";

const LOG_LINES = 200;

type ChipTone = "ok" | "warn" | "err" | "muted";
type ItemKey = "dangerous" | "proxy" | "terminal" | "pool";
interface ItemState {
  busy: boolean;
  ok: boolean;
  error: string | null;
}

function StatusChip({ tone, text }: { tone: ChipTone; text: string }) {
  return <span className={`status-chip ${tone}`}>{text}</span>;
}

function ItemActions(props: {
  label: string;
  busyLabel?: string;
  state: ItemState;
  disabled?: boolean;
  onSave: () => void;
}) {
  const { t } = useI18n();
  return (
    <>
      <div className="settings-item-actions">
        <button
          type="button"
          className="btn primary small"
          onClick={props.onSave}
          disabled={props.state.busy || props.disabled}
        >
          {props.state.ok ? <Check size={13} /> : <Save size={13} />}
          {props.state.busy
            ? (props.busyLabel ?? t("saving"))
            : props.state.ok
              ? t("savedFlash")
              : props.label}
        </button>
      </div>
      {props.state.error && <p className="error-text">{props.state.error}</p>}
    </>
  );
}

export default function SettingsPage() {
  const { t, lang } = useI18n();
  const confirm = useConfirm();
  const showToast = useToast();
  const { copiedKey, copy } = useCopyFeedback();

  const [data, setData] = useState<SettingsData | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [dangerous, setDangerous] = useState(false);
  const [proxyHost, setProxyHost] = useState("");
  const [proxyPort, setProxyPort] = useState("");
  const [terminalMode, setTerminalMode] = useState<"auto" | "custom">("auto");
  const [terminalPath, setTerminalPath] = useState("");
  const [terminalPathOk, setTerminalPathOk] = useState(true);
  const [poolPath, setPoolPath] = useState("");
  const [terminals, setTerminals] = useState<TerminalInfo[]>([]);
  const [poolStatus, setPoolStatus] = useState<PoolStatus | null>(null);
  const [poolReport, setPoolReport] = useState<PoolMigrationResult | null>(null);
  const [items, setItems] = useState<Record<ItemKey, ItemState>>({
    dangerous: { busy: false, ok: false, error: null },
    proxy: { busy: false, ok: false, error: null },
    terminal: { busy: false, ok: false, error: null },
    pool: { busy: false, ok: false, error: null },
  });
  const [logs, setLogs] = useState<LogsResult | null>(null);
  const [logError, setLogError] = useState<string | null>(null);
  const [logQuery, setLogQuery] = useState("");

  const patchItem = useCallback(
    (key: ItemKey, patch: Partial<ItemState>) => {
      setItems((s) => ({ ...s, [key]: { ...s[key], ...patch } }));
    },
    [],
  );

  const loadLogs = useCallback(async () => {
    try {
      setLogs(await api.getLogs(LOG_LINES));
      setLogError(null);
    } catch (e) {
      setLogError(errorMessage(e));
    }
  }, []);

  const refreshPool = useCallback(async () => {
    try {
      setPoolStatus(await api.getPoolStatus());
    } catch {
      // non-fatal
    }
  }, []);

  useEffect(() => {
    let cancelled = false;
    Promise.all([api.getSettings(), api.detectTerminals(), api.getPoolStatus()])
      .then(([s, terms, pool]) => {
        if (cancelled) return;
        setData(s);
        setDangerous(s.dangerous_mode);
        setProxyHost(s.proxy_host);
        setProxyPort(s.proxy_port !== 0 ? String(s.proxy_port) : "");
        setTerminalMode(s.terminal ? "custom" : "auto");
        setTerminalPath(s.terminal);
        setPoolPath(s.pool_dir);
        setTerminals(terms);
        setPoolStatus(pool);
        if (s.terminal !== "") {
          api
            .pathExists(s.terminal)
            .then((ok) => {
              if (!cancelled) setTerminalPathOk(ok);
            })
            .catch(() => undefined);
        } else {
          setTerminalPathOk(true);
        }
      })
      .catch((e) => {
        if (!cancelled) setLoadError(errorMessage(e));
      });
    void loadLogs();
    return () => {
      cancelled = true;
    };
  }, [loadLogs]);

  const fullDraft = useCallback(
    (patch: Partial<SettingsDraft>): SettingsDraft => ({
      dangerous_mode: data?.dangerous_mode ?? false,
      proxy_host: data?.proxy_host ?? "",
      proxy_port: data?.proxy_port ?? 0,
      terminal: data?.terminal ?? "",
      pool_dir: data?.pool_dir ?? "",
      ...patch,
    }),
    [data],
  );

  async function pickTerminal() {
    try {
      const picked = await open({
        directory: false,
        multiple: false,
        title: t("pickTerminal"),
      });
      if (typeof picked === "string" && picked !== "") {
        setTerminalPath(picked);
        setTerminalMode("custom");
        setTerminalPathOk(true);
        patchItem("terminal", { ok: false, error: null });
      }
    } catch {
      // Dialog unavailable
    }
  }

  async function pickPoolDir() {
    try {
      const picked = await open({
        directory: true,
        multiple: false,
        title: t("poolTitle"),
      });
      if (typeof picked === "string" && picked !== "") {
        setPoolPath(picked);
        patchItem("pool", { ok: false, error: null });
      }
    } catch {
      // Dialog unavailable
    }
  }

  async function saveDangerous(nextVal?: boolean) {
    const val = nextVal ?? dangerous;
    patchItem("dangerous", { busy: true, ok: false, error: null });
    try {
      await api.saveSettings(fullDraft({ dangerous_mode: val }));
      setData((d) => d && { ...d, dangerous_mode: val });
      patchItem("dangerous", { busy: false, ok: true });
      showToast(t("savedFlash"), "success");
    } catch (e) {
      setDangerous(data?.dangerous_mode ?? false);
      patchItem("dangerous", {
        busy: false,
        error: t("settingsSaveFail", { err: errorMessage(e) }),
      });
    }
  }

  async function saveProxy() {
    const host = proxyHost.trim();
    let port = 0;
    if (host !== "") {
      if (!/^\d+$/.test(proxyPort.trim()) || Number(proxyPort.trim()) <= 0 || Number(proxyPort.trim()) > 65535) {
        patchItem("proxy", { ok: false, error: t("proxyPortInvalid") });
        return;
      }
      port = Number(proxyPort.trim());
    }
    patchItem("proxy", { busy: true, ok: false, error: null });
    try {
      await api.saveSettings(fullDraft({ proxy_host: host, proxy_port: port }));
      setData((d) => d && { ...d, proxy_host: host, proxy_port: port });
      setProxyHost(host);
      setProxyPort(port !== 0 ? String(port) : "");
      patchItem("proxy", { busy: false, ok: true });
      showToast(t("savedFlash"), "success");
    } catch (e) {
      patchItem("proxy", {
        busy: false,
        error: t("settingsSaveFail", { err: errorMessage(e) }),
      });
    }
  }

  async function saveTerminal() {
    const rawPath = terminalPath.trim().replace(/^["']|["']$/g, "").trim();
    const path = terminalMode === "custom" ? rawPath : "";
    if (terminalMode === "custom") {
      if (path === "") {
        setTerminalPathOk(false);
        patchItem("terminal", { ok: false, error: t("terminalStatusBad") });
        return;
      }
      const ok = await api.pathExists(path);
      setTerminalPathOk(ok);
      if (!ok) {
        patchItem("terminal", { ok: false, error: t("terminalStatusBad") });
        return;
      }
    }
    patchItem("terminal", { busy: true, ok: false, error: null });
    try {
      await api.saveSettings(fullDraft({ terminal: path }));
      setData((d) => d && { ...d, terminal: path });
      setTerminalPath(path);
      patchItem("terminal", { busy: false, ok: true });
      showToast(t("savedFlash"), "success");
    } catch (e) {
      patchItem("terminal", {
        busy: false,
        error: t("settingsSaveFail", { err: errorMessage(e) }),
      });
    }
  }

  async function savePool() {
    const p = poolPath.trim();
    const current = data?.pool_dir ?? "";
    if (p === current) {
      patchItem("pool", { ok: false, error: t("poolNoChange") });
      return;
    }
    const defaultDir = poolStatus?.default_dir ?? "";
    const target =
      p === "" || (defaultDir !== "" && p.toLowerCase() === defaultDir.toLowerCase())
        ? defaultDir
        : p;
    if (target === "") {
      patchItem("pool", { ok: false, error: t("poolMigrateFail", { err: "—" }) });
      return;
    }
    const openSessions = poolStatus?.open_sessions ?? [];
    const listed = openSessions
      .slice(0, 5)
      .map((s) => `${s.session_id.slice(0, 8)} (${s.activity})`)
      .join(", ");
    const more =
      openSessions.length > 5
        ? lang === "zh"
          ? ` … 还有 ${openSessions.length - 5} 个`
          : ` … and ${openSessions.length - 5} more`
        : "";
    const ok = await confirm({
      title: t("poolTitle"),
      message: t("poolMigrateConfirm", {
        path: target,
        n: openSessions.length,
        list: openSessions.length > 0 ? listed + more : "—",
      }),
      confirmLabel: t("poolSave"),
      cancelLabel: t("cancel"),
      tone: openSessions.length > 0 ? "danger" : "primary",
    });
    if (!ok) return;

    patchItem("pool", { busy: true, ok: false, error: null });
    setPoolReport(null);
    try {
      const result = await api.migratePoolTo(target);
      setPoolReport(result);
      const s = await api.getSettings();
      setData(s);
      setPoolPath(s.pool_dir);
      await refreshPool();
      if (result.failures.length > 0) {
        patchItem("pool", {
          busy: false,
          error: t("poolFailures", { n: result.failures.length }),
        });
      } else {
        patchItem("pool", { busy: false, ok: true });
        showToast(t("poolMigrated", { n: result.moved.length }), "success");
      }
    } catch (e) {
      patchItem("pool", {
        busy: false,
        error: t("poolMigrateFail", { err: errorMessage(e) }),
      });
    }
  }

  const filteredLogLines = useMemo(() => {
    const lines = logs?.lines ?? [];
    const q = logQuery.trim().toLowerCase();
    if (!q) return lines;
    return lines.filter((l) => l.toLowerCase().includes(q));
  }, [logs, logQuery]);

  if (loadError) {
    return (
      <div className="panel">
        <p className="error-text">{t("settingsLoadFail", { err: loadError })}</p>
      </div>
    );
  }

  const stoppedProcesses = poolReport
    ? poolReport.stopped.reduce((n, s) => n + s.processes.length, 0)
    : 0;
  const stoppedSessions = poolReport
    ? poolReport.stopped.filter((s) => s.session_id !== "").length
    : 0;

  const terminalStatus =
    terminalMode === "auto"
      ? { tone: "muted" as ChipTone, text: t("terminalStatusAuto", { n: terminals.length }) }
      : terminalPath === ""
        ? { tone: "muted" as ChipTone, text: t("terminalStatusBad") }
        : terminalPathOk
          ? { tone: "ok" as ChipTone, text: t("terminalStatusOk") }
          : { tone: "err" as ChipTone, text: t("terminalStatusBad") };

  const poolStatusChip: { tone: ChipTone; text: string } = poolStatus
    ? !poolStatus.exists
      ? { tone: "warn", text: t("poolStatusMissing") }
      : poolStatus.custom
        ? { tone: "ok", text: t("poolStatusCustom") }
        : { tone: "muted", text: t("poolStatusDefault") }
    : { tone: "muted", text: "…" };

  return (
    <div className="settings-grid">
      <div className="page-header" style={{ marginBottom: 4 }}>
        <div className="page-header-copy">
          <h2>{t("settingsTitle")}</h2>
          {data && (
            <p className="mono" style={{ fontSize: 11.5 }}>
              {data.path}
            </p>
          )}
        </div>
      </div>

      {/* Run & Network */}
      <section className="panel settings-section">
        <div className="settings-section-head">
          <span className="settings-section-icon">
            <ShieldAlert size={15} />
          </span>
          <h3>{t("settingsRunTitle")}</h3>
        </div>

        <div className="settings-item">
          <div className="settings-switch-row">
            <div className="settings-switch-copy">
              <div className="settings-switch-title">
                <span>{t("fDangerous")}</span>
                {data && (
                  <StatusChip
                    tone={data.dangerous_mode ? "ok" : "muted"}
                    text={data.dangerous_mode ? t("statusOn") : t("statusOff")}
                  />
                )}
              </div>
              <p className="hint" style={{ margin: 0 }}>{t("dangerousHint")}</p>
            </div>
            <label className="switch">
              <input
                type="checkbox"
                checked={dangerous}
                disabled={data === null || items.dangerous.busy}
                onChange={(e) => {
                  const next = e.target.checked;
                  setDangerous(next);
                  void saveDangerous(next);
                }}
              />
              <span className="switch-track" />
            </label>
          </div>
          {items.dangerous.error && (
            <p className="error-text">{items.dangerous.error}</p>
          )}
        </div>

        <div className="settings-item">
          <div className="field-label-row">
            <span style={{ display: "inline-flex", alignItems: "center", gap: 6, fontWeight: 600 }}>
              <Globe size={14} className="muted" />
              {t("fProxyHost")}
            </span>
            {data && (
              <StatusChip
                tone={data.proxy_host !== "" ? "ok" : "muted"}
                text={
                  data.proxy_host !== ""
                    ? t("proxyStatusOn", { host: data.proxy_host, port: data.proxy_port })
                    : t("proxyStatusOff")
                }
              />
            )}
          </div>
          <div className="settings-two-col">
            <input
              type="text"
              className="mono"
              value={proxyHost}
              placeholder={t("proxyHostPh")}
              onChange={(e) => {
                setProxyHost(e.target.value);
                patchItem("proxy", { ok: false, error: null });
              }}
              onKeyDown={(e) => {
                if (e.key === "Enter") void saveProxy();
              }}
            />
            <input
              type="text"
              className="mono"
              value={proxyPort}
              placeholder={t("proxyPh")}
              onChange={(e) => {
                setProxyPort(e.target.value);
                patchItem("proxy", { ok: false, error: null });
              }}
              onKeyDown={(e) => {
                if (e.key === "Enter") void saveProxy();
              }}
            />
          </div>
          <p className="hint" style={{ margin: 0 }}>{t("proxyHint")}</p>
          <ItemActions
            label={t("saveChanges")}
            state={items.proxy}
            disabled={data === null}
            onSave={() => void saveProxy()}
          />
        </div>
      </section>

      {/* Terminal */}
      <section className="panel settings-section">
        <div className="settings-section-head">
          <span className="settings-section-icon">
            <Terminal size={15} />
          </span>
          <h3>{t("settingsTerminalTitle")}</h3>
          <div style={{ marginLeft: "auto" }}>
            <StatusChip tone={terminalStatus.tone} text={terminalStatus.text} />
          </div>
        </div>

        <div className="radio-row">
          <label>
            <input
              type="radio"
              name="terminal-mode"
              checked={terminalMode === "auto"}
              onChange={() => {
                setTerminalMode("auto");
                patchItem("terminal", { ok: false, error: null });
              }}
            />
            <span>{t("terminalAuto")}</span>
          </label>
          <label>
            <input
              type="radio"
              name="terminal-mode"
              checked={terminalMode === "custom"}
              onChange={() => {
                setTerminalMode("custom");
                patchItem("terminal", { ok: false, error: null });
              }}
            />
            <span>{t("terminalCustom")}</span>
          </label>
        </div>

        {terminalMode === "auto" ? (
          <p className="hint" style={{ margin: 0 }}>
            {terminals.length > 0
              ? t("terminalAutoHint", {
                  list: terminals.map((x) => x.label).join(lang === "zh" ? "、" : ", "),
                })
              : t("noTerminals")}
          </p>
        ) : (
          <div className="key-row">
            <input
              type="text"
              className="mono"
              value={terminalPath}
              placeholder={t("terminalPh")}
              onChange={(e) => {
                setTerminalPath(e.target.value);
                setTerminalPathOk(true);
                patchItem("terminal", { ok: false, error: null });
              }}
              onKeyDown={(e) => {
                if (e.key === "Enter") void saveTerminal();
              }}
            />
            <button
              type="button"
              className="btn secondary small"
              onClick={() => void pickTerminal()}
            >
              <FolderOpen size={14} />
              {t("pickTerminal")}
            </button>
          </div>
        )}
        <p className="hint" style={{ margin: 0 }}>{t("terminalHint")}</p>
        <ItemActions
          label={t("saveChanges")}
          state={items.terminal}
          disabled={data === null}
          onSave={() => void saveTerminal()}
        />
      </section>

      {/* Session Pool */}
      <section className="panel settings-section">
        <div className="settings-section-head">
          <span className="settings-section-icon">
            <FolderSync size={15} />
          </span>
          <h3>{t("poolTitle")}</h3>
          <div style={{ marginLeft: "auto" }}>
            <StatusChip tone={poolStatusChip.tone} text={poolStatusChip.text} />
          </div>
        </div>

        {poolStatus && (
          <div className="pool-current">
            <span className="pool-current-label">{t("poolCurrentLabel")}</span>
            <code className="mono break-all">{poolStatus.current_dir}</code>
            <StatusChip
              tone="muted"
              text={t("poolContents", { homes: poolStatus.entries, sessions: poolStatus.sessions })}
            />
            {poolStatus.legacy_entries > 0 && (
              <StatusChip tone="warn" text={t("poolLegacy", { n: poolStatus.legacy_entries })} />
            )}
            {poolStatus.open_sessions.length > 0 && (
              <StatusChip tone="warn" text={t("poolOpen", { n: poolStatus.open_sessions.length })} />
            )}
          </div>
        )}

        <div className="settings-item">
          <div className="key-row">
            <input
              type="text"
              className="mono"
              value={poolPath}
              placeholder={poolStatus?.default_dir ?? t("poolStatusDefault")}
              onChange={(e) => {
                setPoolPath(e.target.value);
                patchItem("pool", { ok: false, error: null });
              }}
              onKeyDown={(e) => {
                if (e.key === "Enter") void savePool();
              }}
            />
            <button
              type="button"
              className="btn secondary small"
              onClick={() => void pickPoolDir()}
            >
              <FolderOpen size={14} />
              {t("pickDir")}
            </button>
          </div>
          <p className="hint" style={{ margin: 0 }}>{t("poolHint")}</p>
          {poolReport && (
            <div className={`migrate-report${poolReport.failures.length > 0 ? " err" : ""}`}>
              <div>✓ {t("poolMigrated", { n: poolReport.moved.length })}</div>
              {stoppedProcesses > 0 && (
                <div>
                  {t("poolStopped", { n: stoppedProcesses, sessions: stoppedSessions })}
                </div>
              )}
              {poolReport.failures.map((f) => (
                <div key={f} className="mono break-all">
                  · {f}
                </div>
              ))}
            </div>
          )}
          <ItemActions
            label={t("poolSave")}
            busyLabel={t("poolMigrating")}
            state={items.pool}
            disabled={data === null}
            onSave={() => void savePool()}
          />
        </div>
      </section>

      {/* Logs */}
      <section className="panel settings-section">
        <div className="settings-log-head">
          <div style={{ display: "inline-flex", alignItems: "center", gap: 9 }}>
            <span className="settings-section-icon">
              <FileText size={15} />
            </span>
            <h3>{t("settingsLogTitle")}</h3>
          </div>
          <div className="settings-log-tools">
            <div className="search-box" style={{ minWidth: 180 }}>
              <span className="search-box-icon" aria-hidden="true">
                <Search size={13} />
              </span>
              <input
                type="search"
                placeholder={lang === "zh" ? "过滤日志…" : "Filter logs…"}
                value={logQuery}
                onChange={(e) => setLogQuery(e.target.value)}
              />
              {logQuery && (
                <button
                  type="button"
                  className="search-box-clear"
                  onClick={() => setLogQuery("")}
                >
                  <X size={12} />
                </button>
              )}
            </div>
            {logs && logs.lines.length > 0 && (
              <button
                type="button"
                className="btn secondary small"
                onClick={() => void copy("logs", filteredLogLines.join("\n"))}
              >
                {copiedKey === "logs" ? <Check size={13} /> : <Copy size={13} />}
                {copiedKey === "logs" ? "OK" : lang === "zh" ? "复制" : "Copy"}
              </button>
            )}
            <button
              type="button"
              className="btn secondary small"
              onClick={() => void loadLogs()}
            >
              <RefreshCw size={13} />
              {t("logRefresh")}
            </button>
          </div>
        </div>
        {logError && (
          <p className="error-text">{t("settingsLogLoadFail", { err: logError })}</p>
        )}
        {logs && (
          <>
            <p className="hint" style={{ margin: 0 }}>
              {t("logPathLabel")}: <code className="mono break-all">{logs.path ?? "—"}</code>
            </p>
            <pre className="log-box">
              {filteredLogLines.length > 0
                ? filteredLogLines.join("\n")
                : t("logEmpty")}
            </pre>
          </>
        )}
      </section>
    </div>
  );
}
