import { createContext, useCallback, useContext, useRef, useState, type ReactNode } from "react";
import { AlertTriangle, CheckCircle2, Info, X, XCircle } from "lucide-react";

export type ToastTone = "success" | "warn" | "error" | "info";

interface ToastItem {
  id: number;
  message: string;
  tone: ToastTone;
}

type ShowToastFn = (message: string, tone?: ToastTone) => void;

const ToastContext = createContext<ShowToastFn | null>(null);

export function ToastProvider({ children }: { children: ReactNode }) {
  const [items, setItems] = useState<ToastItem[]>([]);
  const seqRef = useRef(0);

  const dismiss = useCallback((id: number) => {
    setItems((prev) => prev.filter((t) => t.id !== id));
  }, []);

  const showToast = useCallback<ShowToastFn>(
    (message, tone) => {
      const resolvedTone: ToastTone =
        tone ??
        (message.startsWith("⚠")
          ? "warn"
          : /fail|error|失败|错误/i.test(message)
            ? "error"
            : "success");
      const cleanMsg = message.replace(/^⚠\s*/, "");
      const id = ++seqRef.current;
      setItems((prev) => [...prev.slice(-2), { id, message: cleanMsg, tone: resolvedTone }]);
      window.setTimeout(() => dismiss(id), resolvedTone === "error" ? 4200 : 2800);
    },
    [dismiss],
  );

  return (
    <ToastContext.Provider value={showToast}>
      {children}
      {items.length > 0 && (
        <div className="toast-stack" role="status" aria-live="polite">
          {items.map((item) => (
            <div key={item.id} className={`toast-item tone-${item.tone}`}>
              <span className="toast-icon" aria-hidden="true">
                {item.tone === "success" && <CheckCircle2 size={16} />}
                {item.tone === "warn" && <AlertTriangle size={16} />}
                {item.tone === "error" && <XCircle size={16} />}
                {item.tone === "info" && <Info size={16} />}
              </span>
              <span className="toast-msg">{item.message}</span>
              <button
                type="button"
                className="toast-close"
                aria-label="Dismiss"
                onClick={() => dismiss(item.id)}
              >
                <X size={13} />
              </button>
            </div>
          ))}
        </div>
      )}
    </ToastContext.Provider>
  );
}

export function useToast(): ShowToastFn {
  const ctx = useContext(ToastContext);
  if (!ctx) throw new Error("useToast must be used within ToastProvider");
  return ctx;
}
