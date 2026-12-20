// Built-in update dialog: confirm → download progress bar → restart.

import { useEffect, useState } from "react";
import { createPortal } from "react-dom";
import { listen } from "@tauri-apps/api/event";
import { Download, RotateCcw, Sparkles } from "lucide-react";
import {
  api,
  errorMessage,
  type UpdateInfo,
  type UpdateProgress,
} from "./api";
import { useI18n } from "./i18n";

type Phase =
  | { name: "confirm" }
  | { name: "running"; pct: number | null }
  | { name: "done" }
  | { name: "error"; message: string };

interface UpdateModalProps {
  info: UpdateInfo;
  onClose: () => void;
}

export default function UpdateModal({ info, onClose }: UpdateModalProps) {
  const { t } = useI18n();
  const [phase, setPhase] = useState<Phase>({ name: "confirm" });

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    listen<UpdateProgress>("update-progress", (e) => {
      const { done, total } = e.payload;
      setPhase(
        total > 0
          ? { name: "running", pct: Math.min(100, Math.round((done * 100) / total)) }
          : { name: "running", pct: null },
      );
    })
      .then((u) => {
        unlisten = u;
      })
      .catch(() => {});
    return () => {
      unlisten?.();
    };
  }, []);

  useEffect(() => {
    if (phase.name !== "done") return;
    const timer = window.setTimeout(() => {
      void api.exitApp().catch(() => {});
    }, 400);
    return () => window.clearTimeout(timer);
  }, [phase]);

  const busy = phase.name === "running" || phase.name === "done";

  useEffect(() => {
    if (busy) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        onClose();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [busy, onClose]);

  async function start() {
    setPhase({ name: "running", pct: 0 });
    try {
      await api.startUpdate();
      setPhase({ name: "done" });
    } catch (e) {
      setPhase({ name: "error", message: errorMessage(e) });
    }
  }

  return createPortal(
    <div
      className="modal-overlay"
      role="dialog"
      aria-modal="true"
      onClick={() => {
        if (!busy) onClose();
      }}
    >
      <div className="modal update-modal" onClick={(e) => e.stopPropagation()}>
        <div className="confirm-head">
          <div className="confirm-icon primary">
            <Sparkles size={19} />
          </div>
          <div className="confirm-copy">
            <h3>{t("updateModalTitle")}</h3>
            {phase.name === "confirm" && (
              <p className="confirm-message">
                {t("updateModalBody", { latest: info.latest ?? "" })}
              </p>
            )}
            {phase.name === "done" && (
              <p className="confirm-message">{t("updateRestart")}</p>
            )}
          </div>
        </div>

        {phase.name === "running" && (
          <>
            <div
              className="progress"
              role="progressbar"
              aria-valuenow={phase.pct ?? 100}
              aria-valuemin={0}
              aria-valuemax={100}
            >
              <div className="progress-bar" style={{ width: `${phase.pct ?? 100}%` }} />
            </div>
            <p className="hint">
              {phase.pct === null
                ? t("updateFinishing")
                : t("updateDownloading", { pct: phase.pct })}
            </p>
          </>
        )}

        {phase.name === "error" && (
          <>
            <p className="error-text" style={{ marginTop: 12 }}>
              {t("updateFail", { err: phase.message })}
            </p>
            <div className="modal-actions">
              <button type="button" className="btn secondary" onClick={onClose}>
                {t("updateLater")}
              </button>
              <button type="button" className="btn primary" onClick={() => void start()}>
                <RotateCcw size={14} />
                {t("updateRetry")}
              </button>
            </div>
          </>
        )}

        {phase.name === "confirm" && (
          <div className="modal-actions">
            <button
              type="button"
              className="btn secondary"
              onClick={onClose}
              disabled={busy}
            >
              {t("updateLater")}
            </button>
            <button
              type="button"
              className="btn primary"
              onClick={() => void start()}
              disabled={busy}
            >
              <Download size={14} />
              {t("updateNow")}
            </button>
          </div>
        )}
      </div>
    </div>,
    document.body,
  );
}
