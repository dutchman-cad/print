"use strict";
// Only the app session loads this file. It can quit the local service and ask for
// a demo print, which the service allows on the simulated printer only.
// Add your own printer is handled by the separate app-only printer.js form.
const demo = document.getElementById("demo-print");
if (demo) demo.addEventListener("click", async () => {
  const said = document.getElementById("demo-result");
  demo.disabled = true;
  said.textContent = Words.say("Starting...");
  try {
    const response = await fetch("/app/demo-print", {
      method: "POST",
      headers: { "X-Dutchman-Print-App": "quit" },
      credentials: "same-origin",
      mode: "same-origin",
      signal: AbortSignal.timeout(20000),
    });
    const body = await response.json();
    said.textContent = response.ok
      ? Words.say("The demo print has started. After one minute it is under Last history entries.")
      : Words.service(body.error) || Words.say("The demo print did not start. Try again.");
  } catch (_) {
    said.textContent = Words.say("Cannot read the result. Look at the simulated printer below.");
  }
  demo.disabled = false;
  document.dispatchEvent(new Event("dutchman-print-refresh"));
});
const quit = document.getElementById("quit-app");
const confirmQuit = document.getElementById("confirm-quit");
const result = document.getElementById("quit-result");
quit.addEventListener("click", () => {
  confirmQuit.hidden = false;
  document.getElementById("quit-confirm").focus();
});
document.getElementById("quit-back").addEventListener("click", () => {
  confirmQuit.hidden = true;
  quit.focus();
});
document.getElementById("quit-confirm").addEventListener("click", async () => {
  const button = document.getElementById("quit-confirm");
  button.disabled = true;
  try {
    const response = await fetch("/app/quit", {
      method: "POST",
      headers: { "X-Dutchman-Print-App": "quit" },
      credentials: "same-origin",
      mode: "same-origin",
      signal: AbortSignal.timeout(10000),
    });
    const body = await response.json();
    if (!response.ok) {
      result.textContent = Words.service(body.error) || Words.say("Cannot quit yet. Wait for any action to finish, then try again.");
      button.disabled = false;
      return;
    }
    // End polling before removing the farm, so in-flight reads cannot redraw stale status.
    document.dispatchEvent(new Event("dutchman-print-quit"));
    document.title = Words.say("Dutchman Print has quit");
    document.body.replaceChildren();
    const heading = document.createElement("h1");
    heading.textContent = Words.say("Dutchman Print has quit");
    const message = document.createElement("p");
    message.textContent = Words.say("Prints already running go on. Open Dutchman Print again to return.");
    document.body.append(heading, message);
  } catch (_) {
    result.textContent = Words.say("Cannot read the quit result. If Print has quit, open Dutchman Print again. Otherwise try Quit again after any action finishes.");
    button.disabled = false;
  }
});
