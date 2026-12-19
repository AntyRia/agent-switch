// About page: app identity, CLI health cards with copyable install commands,
// update check, data directory, and acknowledgements.

import { openUrl } from "@tauri-apps/plugin-opener";
import {
  Check,
  CheckCircle2,
  Copy,
  Download,
  ExternalLink,
  RefreshCw,
  XCircle,
} from "lucide-react";
import { type Status } from "./api";
import { useI18n, type TKey } from "./i18n";
import { useCopyFeedback } from "./ui/hooks";

interface AboutProps {
  status: Status | null;
  onRecheck: () => void;
  onCheckUpdate: () => void;
}

interface CliCardProps {
  id: string;
  name: string;
  found: boolean;
  version: string | null;
  installCmd: string;
  copiedKey: string | null;
  onCopy: (key: string, text: string) => void;
  t: (key: TKey, vars?: Record<string, string | number>) => string;
}

function CliCard({
  id,
  name,
  found,
  version,
  installCmd,
  copiedKey,
  onCopy,
  t,
}: CliCardProps) {
  const copied = copiedKey === id;
  return (
    <div className={`cli-status ${found ? "ok" : "fail"}`}>
      <div className="cli-status-head">
        <span className={`status-dot ${found ? "ok" : "fail"}`} aria-hidden="true" />
        <h3>{name}</h3>
      </div>
      {found ? (
        <p className="cli-status-state">
          <CheckCircle2 size={14} className="ok-text" />
          <span className="ok-text">{t("aboutInstalled")}</span>
          {version && <span className="mono muted">· {version}</span>}
        </p>
      ) : (
        <>
          <p className="cli-status-state">
            <XCircle size={14} className="fail-text" />
            <span className="fail-text">{t("aboutMissing")}</span>
          </p>
          <p className="hint">{t("aboutInstallHint")}</p>
          <div className="install-cmd-row">
            <pre className="install-cmd">{installCmd}</pre>
            <button
              type="button"
              className="copy-mini"
              onClick={() => onCopy(id, installCmd)}
            >
              {copied ? <Check size={12} /> : <Copy size={12} />}
              {copied ? "OK" : "Copy"}
            </button>
          </div>
        </>
      )}
    </div>
  );
}

async function openExternal(url: string) {
  try {
    await openUrl(url);
  } catch {
    window.open(url, "_blank");
  }
}

export default function AboutPage({ status, onRecheck, onCheckUpdate }: AboutProps) {
  const { t } = useI18n();
  const { copiedKey, copy } = useCopyFeedback();

  return (
    <div className="about-page">
      <div className="about-hero panel">
        <img className="about-logo" src="/app-icon.png" alt="Agent Switch" />
        <div className="about-hero-text">
          <h2>
            Agent Switch
            {status && <span className="about-version">v{status.version}</span>}
          </h2>
          <p className="hint" style={{ marginBottom: 0 }}>
            {t("aboutDesc")}
          </p>
        </div>
      </div>

      <section className="about-section">
        <div className="about-section-head">
          <h2>{t("aboutCliTitle")}</h2>
          <button type="button" className="btn secondary small" onClick={onRecheck}>
            <RefreshCw size={13} />
            {t("aboutRecheck")}
          </button>
        </div>
        {status === null ? (
          <p className="hint">{t("statusLoading")}</p>
        ) : (
          <div className="cli-grid">
            <CliCard
              id="codex"
              name={t("aboutCodexName")}
              found={status.codex_found}
              version={status.codex_version}
              installCmd="npm install -g @openai/codex"
              copiedKey={copiedKey}
              onCopy={(k, v) => void copy(k, v)}
              t={t}
            />
            <CliCard
              id="claude"
              name={t("aboutClaudeName")}
              found={status.claude_found}
              version={status.claude_version}
              installCmd="npm install -g @anthropic-ai/claude-code"
              copiedKey={copiedKey}
              onCopy={(k, v) => void copy(k, v)}
              t={t}
            />
          </div>
        )}
      </section>

      <section className="about-section">
        <div className="about-section-head">
          <h2>{t("aboutUpdateTitle")}</h2>
          <button type="button" className="btn secondary small" onClick={onCheckUpdate}>
            <Download size={13} />
            {t("updateCheck")}
          </button>
        </div>
        <p className="hint" style={{ marginBottom: 0 }}>
          {t("aboutUpdateBody")}
        </p>
      </section>

      <section className="about-section">
        <div className="about-section-head">
          <h2>{t("aboutDataTitle")}</h2>
          {status && (
            <button
              type="button"
              className="btn ghost small"
              onClick={() => void copy("configDir", status.config_dir)}
            >
              {copiedKey === "configDir" ? <Check size={13} /> : <Copy size={13} />}
              {copiedKey === "configDir" ? "Copied" : "Copy"}
            </button>
          )}
        </div>
        {status && (
          <p className="hint" style={{ marginBottom: 0 }}>
            {t("aboutDataDir")} <code className="break-all">{status.config_dir}</code>
          </p>
        )}
      </section>

      <section className="about-section">
        <h2>{t("aboutOssTitle")}</h2>
        <p className="hint">{t("aboutOssBody")}</p>
        <div className="thanks-list">
          <a
            className="thanks-row"
            href="https://github.com/AntyRia/agent-switch"
            onClick={(e) => {
              e.preventDefault();
              void openExternal("https://github.com/AntyRia/agent-switch");
            }}
          >
            <code className="mono">{t("aboutOssLink")}</code>
            <ExternalLink size={14} className="muted" />
          </a>
        </div>
      </section>

      <section className="about-section">
        <h2>{t("aboutThanksTitle")}</h2>
        <div className="thanks-list">
          <a
            className="thanks-row"
            href="https://hyperroute.cc/"
            onClick={(e) => {
              e.preventDefault();
              void openExternal("https://hyperroute.cc/");
            }}
          >
            <span>{t("aboutThanksHyperRoute")}</span>
            <ExternalLink size={14} className="muted" />
          </a>
          <a
            className="thanks-row"
            href="https://linux.do/"
            onClick={(e) => {
              e.preventDefault();
              void openExternal("https://linux.do/");
            }}
          >
            <span>{t("aboutThanksLdo")}</span>
            <ExternalLink size={14} className="muted" />
          </a>
        </div>
      </section>
    </div>
  );
}
