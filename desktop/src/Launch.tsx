// Launch modal: workspace selector with Recent Workspaces memory + proxy toggle.

import { useEffect, useState } from "react";
import { createPortal } from "react-dom";
import { open } from "@tauri-apps/plugin-dialog";
import { Clock, FolderOpen, Lock, Play, RefreshCw, Settings, X } from "lucide-react";
import {
  api,
  errorMessage,
  type LaunchResult,
  type ProfileView,
  type SettingsData,
} from "./api";
import { useI18n } from "./i18n";
import { useRecentWorkspaces } from "./ui/hooks";

interface LaunchModalProps {
  profile: ProfileView;
  cliFound: boolean;
  onRecheck: () => void;
  onLaunched: (r: LaunchResult) => void;
  onGoSettings: () => void;
  onClose: () => void;
}

function shortFolderLabel(path: string): string {
  const parts = path.replace(/\\/g, "/").replace(/\/+$/, "").split("/");
  if (parts.length <= 2) return path;
  return `…/${parts.slice(-2).join("/")}`;
}

export default function LaunchModal({
  profile,
  cliFound,
  onRecheck,
  onLaunched,
  onGoSettings,
  onClose,
}: LaunchModalProps) {
  const { t, lang } = useI18n();
  const { recents, remember } = useRecentWorkspaces();
  const proxyLocked = profile.use_proxy;
  const [workspace, setWorkspace] = useState(recents[0] ?? "");
  const [useProxy, setUseProxy] = useState(profile.use_proxy);
  const effectiveUseProxy = proxyLocked ? true : useProxy;
  const [settings, setSettings] = useState<SettingsData | null>(null);
  const [launching, setLaunching] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const isClaude = profile.cli === "claude";

  useEffect(() => {
    api
      .getSettings()
      .then(setSettings)
      .catch(() => setSettings(null));
  }, []);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !launching) {
        e.preventDefault();
        onClose();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [launching, onClose]);

  const proxyConfigured =
    !!settings && settings.proxy_host.trim() !== "" && settings.proxy_port > 0;

  async function pickDir() {
    try {
      const dir = await open({
        directory: true,
        multiple: false,
        defaultPath: workspace.trim() || undefined,
      });
      if (typeof dir === "string") setWorkspace(dir);
    } catch (e) {
      setError(errorMessage(e));
    }
  }

  async function runLaunch() {
    if (launching || !cliFound || (effectiveUseProxy && !proxyConfigured)) return;
    setLaunching(true);
    setError(null);
    try {
      const ws = workspace.trim();
      if (ws) remember(ws);
      const r = await api.launchProfile(
        profile.id,
        ws === "" ? null : ws,
        effectiveUseProxy,
      );
      onLaunched(r);
    } catch (e) {
      setError(errorMessage(e));
      setLaunching(false);
    }
  }

  return createPortal(
    <div className="modal-overlay" role="dialog" aria-modal="true" onClick={onClose}>
      <div className="modal" onClick={(e) => e.stopPropagation()}>
        <div className="modal-head">
          <div>
            <h3>{isClaude ? t("launchTitleClaude") : t("launchTitleCodex")}</h3>
            <p className="launch-profile-line" style={{ marginTop: 6, marginBottom: 0 }}>
              <span className={`cli-chip ${isClaude ? "claude" : "codex"}`}>
                {isClaude ? "Claude" : "Codex"}
              </span>
              <strong>{profile.name}</strong>
              <span className="mono muted">{profile.model}</span>
            </p>
          </div>
          <button
            type="button"
            className="icon-btn"
            aria-label={t("cancel")}
            onClick={onClose}
            disabled={launching}
          >
            <X size={15} />
          </button>
        </div>

        <label className="field">
          <span>{t("fWorkspace")}</span>
          <div className="key-row">
            <input
              type="text"
              value={workspace}
              onChange={(e) => setWorkspace(e.target.value)}
              placeholder={t("wsPh")}
              onKeyDown={(e) => {
                if (e.key === "Enter") void runLaunch();
              }}
            />
            <button
              type="button"
              className="btn secondary small"
              onClick={() => void pickDir()}
            >
              <FolderOpen size={14} />
              {t("pickDir")}
            </button>
          </div>
          {workspace !== "" && (
            <span className="hint" style={{ margin: 0 }}>
              <button
                type="button"
                className="btn link"
                onClick={() => setWorkspace("")}
              >
                {t("clearWs")}
              </button>
            </span>
          )}
          {recents.length > 0 && (
            <div className="recent-ws">
              <span className="recent-ws-label">
                <Clock size={11} />
                {lang === "zh" ? "最近工作区" : "Recent workspaces"}
              </span>
              <div className="recent-ws-chips">
                {recents.map((dir) => (
                  <button
                    key={dir}
                    type="button"
                    className={`ws-chip${workspace === dir ? " active" : ""}`}
                    title={dir}
                    onClick={() => setWorkspace(dir)}
                  >
                    <span>{shortFolderLabel(dir)}</span>
                  </button>
                ))}
              </div>
            </div>
          )}
        </label>

        <div className="field">
          <span>{t("fConnMode")}</span>
          <div
            className={`proxy-seg${proxyLocked ? " proxy-seg--locked" : ""}`}
            role="group"
            title={proxyLocked ? t("launchProxyLockedHint") : t("connModeTip")}
          >
            <button
              type="button"
              className={effectiveUseProxy ? "" : "on"}
              disabled={proxyLocked}
              onClick={() => setUseProxy(false)}
            >
              {t("connDirect")}
            </button>
            <button
              type="button"
              className={effectiveUseProxy ? "on" : ""}
              disabled={proxyLocked}
              onClick={() => setUseProxy(true)}
            >
              {proxyLocked && <Lock size={12} />}
              {t("connProxy")}
            </button>
          </div>
          {effectiveUseProxy ? (
            proxyConfigured ? (
              <>
                <span className="proxy-mode-hint mono">
                  {t("proxyVia", {
                    host: settings!.proxy_host.trim(),
                    port: settings!.proxy_port,
                  })}
                </span>
                {proxyLocked && (
                  <span className="proxy-mode-hint">{t("launchProxyLockedHint")}</span>
                )}
              </>
            ) : (
              <div className="proxy-warn">
                <span>{t("proxyNotConfigured")}</span>
                <button
                  type="button"
                  className="btn secondary small"
                  onClick={onGoSettings}
                >
                  <Settings size={13} />
                  {t("goSettings")}
                </button>
              </div>
            )
          ) : (
            <span className="proxy-mode-hint">{t("connDirectHint")}</span>
          )}
        </div>

        {!cliFound && (
          <div className="cli-missing-box">
            <p className="fail-text">
              {t("launchCliMissing", { cli: isClaude ? "Claude" : "Codex" })}
            </p>
            <pre className="install-cmd">
              {isClaude
                ? "npm install -g @anthropic-ai/claude-code"
                : "npm install -g @openai/codex"}
            </pre>
            <button
              type="button"
              className="btn secondary small"
              onClick={onRecheck}
            >
              <RefreshCw size={13} />
              {t("aboutRecheck")}
            </button>
          </div>
        )}

        {error && <p className="error-text">{t("launchFailed", { err: error })}</p>}

        <div className="button-row">
          <button
            type="button"
            className="btn secondary"
            onClick={onClose}
            disabled={launching}
          >
            {t("cancel")}
          </button>
          <button
            type="button"
            className="btn primary"
            title={
              !cliFound
                ? t("launchCliMissing", { cli: isClaude ? "Claude" : "Codex" })
                : effectiveUseProxy && !proxyConfigured
                  ? t("proxyNotConfigured")
                  : undefined
            }
            onClick={() => void runLaunch()}
            disabled={launching || !cliFound || (effectiveUseProxy && !proxyConfigured)}
          >
            <Play size={14} />
            {launching
              ? t("launching")
              : isClaude
                ? t("launchBtnClaude")
                : t("launchBtnCodex")}
          </button>
        </div>
      </div>
    </div>,
    document.body,
  );
}
