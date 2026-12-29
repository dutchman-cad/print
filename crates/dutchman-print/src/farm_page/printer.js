"use strict";
// App-only setup. Only explicit Find and Check clicks read the network.
(() => {
  const section = document.getElementById("printer-setup");
  if (!section) return;
  const byId = (id) => document.getElementById(id);
  const result = byId("printer-result");
  const fields = byId("printer-fields");
  const restart = byId("printer-restart");
  const kinds = [
    ["prusalink", "PrusaLink"], ["octoprint", "OctoPrint"], ["moonraker", "Klipper / Moonraker"],
    ["snapmaker-u1", "Snapmaker U1"], ["duet", "Duet (standalone)"], ["duet-sbc", "Duet (with single-board computer)"],
    ["repetier", "Repetier-Server"], ["bambu", "Bambu Lab (LAN mode)"], ["elegoo-sdcp", "Elegoo"],
    ["snapmaker-2", "Snapmaker 2.0"], ["snapmaker-j1", "Snapmaker J1 / Artisan"],
  ];
  let metadata;
  let reconnecting = false;
  const inputs = new Map();
  const call = async (path, body) => {
    const response = await fetch(path, {
      method: "POST", headers: { "X-Dutchman-Print-App": "quit", "Content-Type": "application/json" },
      credentials: "same-origin", mode: "same-origin", signal: AbortSignal.timeout(20000),
      body: JSON.stringify(body || {}),
    });
    const reply = await response.json();
    if (!response.ok) throw new Error(reply.error || "Print could not complete this step. Try again.");
    return reply;
  };
  const load = async () => {
    const response = await fetch("/app/printers", { credentials: "same-origin", mode: "same-origin", signal: AbortSignal.timeout(5000) });
    if (!response.ok) throw new Error("Cannot read the config details. Open Print again.");
    metadata = await response.json();
    if (!reconnecting) result.textContent = metadata.message || "";
    restart.hidden = !metadata.pending_restart;
  };
  const field = (name, label, help, type = "text", options) => {
    const row = document.createElement("div");
    row.className = type === "checkbox" ? "printer-field wide" : "printer-field";
    const caption = document.createElement("label");
    caption.htmlFor = `printer-${name}`;
    caption.textContent = label;
    const input = document.createElement(options ? "select" : "input");
    input.id = caption.htmlFor;
    input.name = name;
    if (options) for (const [value, text] of options) {
      const option = document.createElement("option");
      option.value = value; option.textContent = text; input.append(option);
    }
    else { input.type = type; input.maxLength = 1024; input.autocomplete = "off"; }
    const hint = document.createElement("p");
    hint.id = `${input.id}-help`; hint.className = "quiet"; hint.textContent = help;
    input.setAttribute("aria-describedby", hint.id);
    if (type === "checkbox") {
      caption.className = "check"; caption.textContent = "";
      caption.append(input, label); row.append(caption, hint);
    } else row.append(caption, input, hint);
    fields.append(row); inputs.set(name, input);
    return input;
  };
  const button = (label, action, place = fields) => {
    const button = document.createElement("button");
    button.type = "button"; button.textContent = label;
    button.addEventListener("click", async () => {
      button.disabled = true;
      try { await action(); } catch (error) { result.textContent = error.message; }
      finally { button.disabled = false; }
    });
    place.append(button);
    return button;
  };
  const values = () => {
    const value = { revision: metadata.revision };
    for (const [name, input] of inputs) {
      if (name === "remove_simulated") value[name] = input.checked;
      else if (name === "nozzle_diameter") { if (input.value !== "") value[name] = Number(input.value); }
      else value[name] = input.value;
    }
    return value;
  };
  const show = (kind = "prusalink", preset = {}) => {
    fields.replaceChildren(); inputs.clear(); fields.hidden = false;
    const choice = field("kind", "Kind of printer", "Choose the software or printer model you use.", "text", kinds);
    choice.value = kind;
    choice.addEventListener("change", () => show(choice.value, { name: inputs.get("name").value, address: inputs.get("address")?.value || "" }));
    field("name", "Name", "Choose a name to recognize this printer in the farm.").value = preset.name || "";
    field("address", "Address", ["bambu", "elegoo-sdcp", "snapmaker-2", "snapmaker-j1"].includes(kind)
      ? "The printer's IP address, for example 192.168.1.50. Find it in the printer's network settings."
      : "The address you open in a browser, for example http://192.168.1.50. Find it in the printer's network settings.").value = preset.address || "";
    if (["prusalink", "octoprint", "moonraker", "snapmaker-u1", "repetier"].includes(kind)) {
      const help = {
        prusalink: "On MINI: Settings > Network > PrusaLink > Current API Key. Pi setups show it in Prusa Connect Settings. Use a key or user and password.",
        octoprint: "Create an application key in Settings > Application Keys, or use the personal key in your user settings.",
        repetier: "Use a user's API key from User Profiles, with print, add and delete rights.",
      }[kind] || "Use the installed interface's authorization controls. Leave empty only when Moonraker trusts this computer.";
      field("api_key", "API key", help, "password");
    }
    if (kind === "prusalink") {
      field("username", "User (instead of API key)", "MK4 and XL use maker. Pi installations use their PrusaLink login.");
      field("password", "Password (with user)", "MK4 and XL use the API key as password. Pi setups use their PrusaLink password.", "password");
    }
    if (["duet", "duet-sbc"].includes(kind)) field("password", "Machine password", "Use the password set with M551; leave empty when none is set.", "password");
    if (["duet", "duet-sbc", "repetier", "prusalink"].includes(kind)) field("nozzle_diameter", "Nozzle diameter (mm)", "Check the installed nozzle. For PrusaLink leave empty when the printer reports its size.", "number").step = "any";
    if (kind === "repetier") field("slug", "Printer slug", "Find the slug in Repetier-Server's printer settings.");
    if (kind === "bambu") {
      field("serial", "Serial number", "Find it on the printer's label or device information screen. Turn on LAN mode first.", "password");
      field("access_code", "LAN access code", "Find it in the printer's LAN/network settings.", "password");
      field("cert_sha256", "Certificate SHA-256", "Use the printer certificate fingerprint checked independently, 64 hexadecimal digits. See Bambu LAN setup in the guide.");
      button("Read printer certificate", async () => {
        const reply = await call("/app/printers/certificate", values());
        result.textContent = `${reply.message} SHA-256: ${reply.cert_sha256}`;
        button("Use this certificate after checking it", async () => {
          inputs.get("cert_sha256").value = reply.cert_sha256;
          result.textContent = "Certificate selected. Check the connection or save the printer.";
        });
      });
    }
    if (kind === "elegoo-sdcp") field("profile", "Printer profile", "Choose the model family of your printer.", "text", [["centauri", "Centauri Carbon"], ["resin", "Resin"]]);
    if (metadata.simulated) {
      const remove = field("remove_simulated", "Remove the simulated printer", metadata.can_remove_simulated ? "Your own printer takes its place. Its finished jobs are kept in a separate folder." : "Your own printer takes its place, but this is not possible yet: the simulated printer has unfinished or queued jobs, its saved jobs cannot be read, or its settings were changed by hand.", "checkbox");
      remove.checked = metadata.can_remove_simulated; remove.disabled = !metadata.can_remove_simulated;
    }
    const note = document.createElement("p");
    note.textContent = "Connection not checked for these settings. You can save without checking. Saving never authorizes a print.";
    fields.append(note);
    for (const input of inputs.values()) input.addEventListener("input", () => { note.textContent = "Connection not checked for these settings. You can save without checking."; });
    const actions = document.createElement("div");
    actions.className = "wide"; fields.append(actions);
    const check = () => button("Check the connection", async () => {
      const reply = await call("/app/printers/check", values());
      result.textContent = reply.message;
      note.textContent = reply.checked ? "Connection checked once. A fresh status and the usual confirmations are still required for any machine action." : "No successful connection check for these settings. You can still save.";
    }, actions);
    button("Save printer", async () => {
      const reply = await call("/app/printers/save", values());
      result.textContent = reply.message;
      for (const input of inputs.values()) if (input.type === "password") input.value = "";
      fields.hidden = true; restart.hidden = false;
      await startAgain();
    }, actions).className = "primary";
    check();
    inputs.get("name").focus();
  };
  const reconnect = async () => {
    // Only reads are retried. Saving and checking are never repeated.
    for (let attempt = 0; attempt < 90; attempt += 1) {
      await new Promise((resolve) => setTimeout(resolve, 1000));
      try {
        await load();
        if (metadata.message && !metadata.pending_restart) { location.reload(); return; }
      } catch (_) { /* The orderly shutdown may still be draining. */ }
    }
    reconnecting = false; restart.hidden = false;
    result.textContent = "Print has not answered yet. Open Dutchman Print again; then read the result on its page.";
  };
  const startAgain = async () => {
    if (reconnecting) return;
    const reply = await call("/app/printers/restart");
    result.textContent = reply.message;
    restart.hidden = true; reconnecting = true;
    await reconnect();
  };
  restart.addEventListener("click", () => startAgain().catch((error) => { result.textContent = error.message; }));
  byId("printer-manual").addEventListener("click", async () => {
    try { await load(); show(); } catch (error) { result.textContent = error.message; }
  });
  byId("printer-find").addEventListener("click", async () => {
    const find = byId("printer-find"); find.disabled = true;
    try {
      await load(); result.textContent = "Looking for printers on your network...";
      const reply = await call("/app/printers/find");
      byId("printer-found").replaceChildren();
      for (const printer of reply.printers) {
        const row = document.createElement("li");
        const use = document.createElement("button"); use.type = "button";
        use.textContent = `${printer.name} — ${printer.kind} — ${printer.address || "address unknown"}`;
        use.disabled = !printer.address || !kinds.some(([kind]) => kind === printer.kind);
        use.addEventListener("click", () => show(printer.kind, printer));
        row.append(use); byId("printer-found").append(row);
      }
      result.textContent = reply.printers.length ? "Choose a printer, then enter its login fields." : "No printers answered. Enter the address yourself.";
    } catch (error) { result.textContent = error.message; }
    finally { find.disabled = false; }
  });
  byId("open-setup").addEventListener("click", () => { section.hidden = false; byId("add-printer").focus(); });
  // Reading local metadata does not discover or contact a printer. A saved printer's news
  // must be seen, so it opens the section.
  load().then(() => { if (metadata.message || metadata.pending_restart) section.hidden = false; })
    .catch((error) => { section.hidden = false; result.textContent = error.message; });
})();
