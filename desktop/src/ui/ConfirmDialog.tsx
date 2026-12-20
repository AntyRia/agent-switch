import { createContext, useCallback, useContext, useEffect, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { AlertTriangle, HelpCircle } from "lucide-react";

export interface ConfirmOptions {
  title: string;
  message: string;
  confirmLabel?: string;
  cancelLabel?: string;
  tone?: "danger" | "primary";
}

type ConfirmFn = (opts: ConfirmOptions) => Promise<boolean>;

const ConfirmContext = createContext<ConfirmFn | null>(null);

export function ConfirmProvider({ children }: { children: ReactNode }) {
  const [req, setReq] = useState<ConfirmOptions | null>(null);
  const resolverRef = useRef<((ok: boolean) => void) | null>(null);

  const confirm = useCallback<ConfirmFn>((opts) => {
    return new Promise<boolean>((resolve) => {
      resolverRef.current?.(false);
      resolverRef.current = resolve;
      setReq(opts);
    });
  }, []);

  const settle = useCallback((ok: boolean) => {
    const r = resolverRef.current;
    resolverRef.current = null;
    setReq(null);
    r?.(ok);
  }, []);

  useEffect(() => {
    if (!req) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        settle(false);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [req, settle]);

  const isDanger = req?.tone === "danger";

  return (
    <ConfirmContext.Provider value={confirm}>
      {children}
      {req && createPortal(
        <div
          className="modal-overlay"
          role="alertdialog"
          aria-modal="true"
          onClick={() => settle(false)}
        >
          <div className="modal confirm-modal" onClick={(e) => e.stopPropagation()}>
            <div className="confirm-head">
              <div className={`confirm-icon ${isDanger ? "danger" : "primary"}`}>
                {isDanger ? <AlertTriangle size={20} /> : <HelpCircle size={20} />}
              </div>
              <div className="confirm-copy">
                <h3>{req.title}</h3>
                <p className="confirm-message">{req.message}</p>
              </div>
            </div>
            <div className="modal-actions">
              <button
                type="button"
                className="btn secondary"
                onClick={() => settle(false)}
              >
                {req.cancelLabel ?? "Cancel"}
              </button>
              <button
                type="button"
                autoFocus
                className={`btn ${isDanger ? "danger-solid" : "primary"}`}
                onClick={() => settle(true)}
              >
                {req.confirmLabel ?? "Confirm"}
              </button>
            </div>
          </div>
        </div>,
        document.body,
      )}
    </ConfirmContext.Provider>
  );
}

export function useConfirm(): ConfirmFn {
  const ctx = useContext(ConfirmContext);
  if (!ctx) throw new Error("useConfirm must be used within ConfirmProvider");
  return ctx;
}
