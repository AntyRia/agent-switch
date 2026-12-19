import { useCallback, useEffect, useRef, useState } from "react";

/**
 * Runs `callback` on mount and every `intervalMs`, but automatically pauses
 * polling while the window/document is hidden (minimized or occluded) and
 * triggers one immediate refresh as soon as the window becomes visible again.
 */
export function useVisibilityInterval(
  callback: () => void | Promise<void>,
  intervalMs: number,
  enabled = true,
) {
  const cbRef = useRef(callback);
  cbRef.current = callback;

  useEffect(() => {
    if (!enabled) return;
    let timer: number | null = null;

    const start = () => {
      if (timer !== null) window.clearInterval(timer);
      timer = window.setInterval(() => {
        if (!document.hidden) void cbRef.current();
      }, intervalMs);
    };

    const stop = () => {
      if (timer !== null) {
        window.clearInterval(timer);
        timer = null;
      }
    };

    const onVisibility = () => {
      if (document.hidden) {
        stop();
      } else {
        void cbRef.current();
        start();
      }
    };

    if (!document.hidden) {
      start();
    }
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      stop();
      document.removeEventListener("visibilitychange", onVisibility);
    };
  }, [intervalMs, enabled]);
}

const RECENT_WS_KEY = "agent-switch-recent-workspaces";
const MAX_RECENT_WS = 5;

function readRecentWorkspaces(): string[] {
  try {
    const raw = window.localStorage.getItem(RECENT_WS_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    return parsed.filter((x): x is string => typeof x === "string" && x.trim() !== "").slice(0, MAX_RECENT_WS);
  } catch {
    return [];
  }
}

export function useRecentWorkspaces() {
  const [recents, setRecents] = useState<string[]>(readRecentWorkspaces);

  const remember = useCallback((dir: string) => {
    const clean = dir.trim();
    if (!clean) return;
    setRecents((prev) => {
      const next = [clean, ...prev.filter((p) => p.toLowerCase() !== clean.toLowerCase())].slice(
        0,
        MAX_RECENT_WS,
      );
      try {
        window.localStorage.setItem(RECENT_WS_KEY, JSON.stringify(next));
      } catch {
        // ignore
      }
      return next;
    });
  }, []);

  const remove = useCallback((dir: string) => {
    setRecents((prev) => {
      const next = prev.filter((p) => p !== dir);
      try {
        window.localStorage.setItem(RECENT_WS_KEY, JSON.stringify(next));
      } catch {
        // ignore
      }
      return next;
    });
  }, []);

  return { recents, remember, remove };
}

export function useCopyFeedback() {
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
  const timer = useRef<number | null>(null);

  useEffect(() => {
    return () => {
      if (timer.current !== null) window.clearTimeout(timer.current);
    };
  }, []);

  const copy = useCallback(async (key: string, text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      setCopiedKey(key);
      if (timer.current !== null) window.clearTimeout(timer.current);
      timer.current = window.setTimeout(() => setCopiedKey(null), 1600);
    } catch {
      // clipboard unavailable
    }
  }, []);

  return { copiedKey, copy };
}
