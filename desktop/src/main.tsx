import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import "./styles.css";

// Synchronously apply the saved/system theme before first paint (CSP-safe, zero FOUC).
try {
  const saved = window.localStorage.getItem("agent-switch-theme");
  const resolved =
    saved === "dark" || saved === "light"
      ? saved
      : window.matchMedia("(prefers-color-scheme: dark)").matches
        ? "dark"
        : "light";
  document.documentElement.setAttribute("data-theme", resolved);
  document.documentElement.style.colorScheme = resolved;
} catch {
  // ignore
}

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>,
);
