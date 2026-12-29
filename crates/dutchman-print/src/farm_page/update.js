"use strict";
// This app-only script reads local news. Only the service ever asks GitHub.
(() => {
  const news = document.getElementById("update-news");
  const status = document.getElementById("update-status");
  const checked = document.getElementById("update-checked");
  let latest = null;
  let dismissed = null;
  let timer;
  let stopped = false;
  const controller = new AbortController();
  try { dismissed = localStorage.getItem("dutchman-print-dismissed-update"); } catch (_) { /* Optional. */ }
  document.getElementById("update-dismiss").addEventListener("click", () => {
    dismissed = latest;
    news.hidden = true;
    try { localStorage.setItem("dutchman-print-dismissed-update", latest); } catch (_) { /* Still hidden this visit. */ }
  });
  function draw(body) {
    news.hidden = true;
    checked.textContent = "";
    latest = null;
    if (body.enabled !== true) {
      status.textContent = "Update checks are switched off.";
      return;
    }
    // Validate again at the rendering boundary. No server or release text becomes HTML.
    const version = typeof body.latest === "string" && body.latest.length <= 62 &&
      /^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$/.test(body.latest) ? body.latest : null;
    if (version) {
      latest = version;
      document.getElementById("update-title").textContent = `Dutchman Print ${version} is available`;
      document.getElementById("update-link").href = `https://github.com/dutchman-cad/print/releases/tag/v${version}`;
      news.hidden = dismissed === version;
    }
    const time = Number.isSafeInteger(body.last_checked) && body.last_checked >= 0 ?
      new Date(body.last_checked * 1000) : null;
    const hasTime = time && Number.isFinite(time.getTime());
    status.textContent = body.failed ? "Could not check for a new version" :
      version ? `Dutchman Print ${version} is available` :
      hasTime ? "This is the newest version" : "Waiting to check for a new version.";
    if (hasTime) checked.textContent = `Last checked ${time.toLocaleString()}`;
  }
  async function refresh() {
    try {
      const response = await fetch("/app/update", {
        credentials: "same-origin",
        mode: "same-origin",
        signal: AbortSignal.any([controller.signal, AbortSignal.timeout(5000)]),
      });
      if (!response.ok) throw new Error("Unavailable");
      const body = await response.json();
      if (!stopped) draw(body);
    } catch (_) {
      if (!stopped) status.textContent = "Could not check for a new version";
    }
    if (!stopped) timer = setTimeout(refresh, 60000);
  }
  function stop() {
    stopped = true;
    clearTimeout(timer);
    controller.abort();
  }
  document.addEventListener("dutchman-print-quit", stop);
  window.addEventListener("pagehide", stop);
  refresh();
})();
