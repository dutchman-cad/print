"use strict";
// This app-only script reads local news. Only the service ever asks GitHub.
(() => {
  const news = document.getElementById("update-news");
  const status = document.getElementById("update-status");
  const checked = document.getElementById("update-checked");
  const box = document.getElementById("update-enabled");
  // Counts the clicks, so an older answer cannot undo a newer choice on the page.
  let choice = 0;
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
    box.checked = body.enabled === true;
    box.disabled = false;
    latest = null;
    if (body.enabled !== true) {
      status.textContent = Words.say("Update checks are switched off.");
      return;
    }
    // Validate again at the rendering boundary. No server or release text becomes HTML.
    const version = typeof body.latest === "string" && body.latest.length <= 62 &&
      /^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$/.test(body.latest) ? body.latest : null;
    if (version) {
      latest = version;
      document.getElementById("update-title").textContent = Words.say("Dutchman Print {0} is available", version);
      document.getElementById("update-link").href = `https://github.com/dutchman-cad/print/releases/tag/v${version}`;
      news.hidden = dismissed === version;
    }
    const time = Number.isSafeInteger(body.last_checked) && body.last_checked >= 0 ?
      new Date(body.last_checked * 1000) : null;
    const hasTime = time && Number.isFinite(time.getTime());
    status.textContent = body.failed ? Words.say("Could not check for a new version. Print tries again by itself, and printing is not affected.") :
      version ? Words.say("Dutchman Print {0} is available", version) :
      Words.say(hasTime ? "This is the newest version" : "Waiting to check for a new version.");
    if (hasTime) checked.textContent = Words.say("Last checked {0}", time.toLocaleString(Words.locale()));
  }
  async function refresh() {
    const before = choice;
    try {
      const response = await fetch("/app/update", {
        credentials: "same-origin",
        mode: "same-origin",
        signal: AbortSignal.any([controller.signal, AbortSignal.timeout(5000)]),
      });
      if (!response.ok) throw new Error("Unavailable");
      const body = await response.json();
      if (!stopped && before === choice) draw(body);
    } catch (_) {
      if (!stopped && before === choice) status.textContent = Words.say("Could not check for a new version. Print tries again by itself, and printing is not affected.");
    }
    if (!stopped) timer = setTimeout(refresh, 60000);
  }
  box.addEventListener("change", async () => {
    const enabled = box.checked;
    choice += 1;
    box.disabled = true;
    try {
      const response = await fetch("/app/update", {
        method: "POST",
        headers: { "X-Dutchman-Print-App": "quit", "Content-Type": "application/json" },
        credentials: "same-origin",
        mode: "same-origin",
        signal: AbortSignal.any([controller.signal, AbortSignal.timeout(10000)]),
        body: JSON.stringify({ enabled }),
      });
      const body = await response.json();
      if (stopped) return;
      if (response.ok) {
        draw(body);
        return;
      }
      status.textContent = Words.service(body.error) || Words.say("The update setting was not saved. Try again.");
      box.checked = !enabled;
    } catch (_) {
      if (stopped) return;
      status.textContent = Words.say("Cannot read the result. Reload the page to see the setting.");
      box.checked = !enabled;
    }
    box.disabled = false;
  });
  function stop() {
    stopped = true;
    clearTimeout(timer);
    controller.abort();
  }
  document.addEventListener("dutchman-print-quit", stop);
  window.addEventListener("pagehide", stop);
  refresh();
})();
