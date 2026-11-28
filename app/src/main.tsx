import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import "./styles.css";

// Native feel: no browser context menu except in text fields.
document.addEventListener("contextmenu", (e) => {
  const t = e.target as HTMLElement | null;
  if (!t || !t.closest("input, textarea, [contenteditable=true]")) e.preventDefault();
});

async function start() {
  if (import.meta.env.DEV && location.search.includes("mock")) {
    (await import("./devmock")).installMock();
  }
  ReactDOM.createRoot(document.getElementById("root")!).render(
    <React.StrictMode>
      <App />
    </React.StrictMode>,
  );
}
start();
