"use strict";
// App-only setup: adding, changing, and removing a printer in the config. Only explicit Find
// and Check clicks read the network, and nothing here sends a command to a printer.
(() => {
  const { say, service } = Words;
  const section = document.getElementById("printer-setup");
  if (!section) return;
  const byId = (id) => document.getElementById(id);
  const result = byId("printer-result");
  const fields = byId("printer-fields");
  const restart = byId("printer-restart");
  const heading = byId("add-printer");
  const kinds = [
    ["prusalink", "PrusaLink"], ["octoprint", "OctoPrint"], ["moonraker", "Klipper / Moonraker"],
    ["snapmaker-u1", "Snapmaker U1"], ["duet", "Duet (standalone)"], ["duet-sbc", "Duet (with single-board computer)"],
    ["repetier", "Repetier-Server"], ["bambu", "Bambu Lab (LAN mode)"], ["elegoo-sdcp", "Elegoo"],
    ["snapmaker-2", "Snapmaker 2.0"], ["snapmaker-j1", "Snapmaker J1 / Artisan"],
  ];
  // The service names the field that a problem is about before the colon.
  const places = new Map([
    ["Name", "name"], ["Address", "address"], ["Kind", "kind"], ["Key", "api_key"], ["Password", "password"],
    ["Serial", "serial"], ["Access code", "access_code"], ["Certificate", "cert_sha256"],
    ["Nozzle diameter", "nozzle_diameter"], ["Printer slug", "slug"], ["Profile", "profile"],
  ]);
  let metadata;
  let reconnecting = false;
  // The saved printer that the form changes, or null for a new one.
  let editing = null;
  const inputs = new Map();
  const problems = new Map();

  const call = async (path, body) => {
    const response = await fetch(path, {
      method: "POST", headers: { "X-Dutchman-Print-App": "quit", "Content-Type": "application/json" },
      credentials: "same-origin", mode: "same-origin", signal: AbortSignal.timeout(30000),
      body: JSON.stringify(body || {}),
    });
    const reply = await response.json();
    if (!response.ok) throw new Error(reply.error || say("Print could not complete this step. Try again."));
    return reply;
  };
  const load = async () => {
    const response = await fetch("/app/printers", { credentials: "same-origin", mode: "same-origin", signal: AbortSignal.timeout(5000) });
    if (!response.ok) throw new Error(say("Cannot read the config details. Open Print again."));
    metadata = await response.json();
    if (!reconnecting) result.textContent = service(metadata.message) || "";
    restart.hidden = !metadata.pending_restart;
    drawOwn();
  };
  const unmark = (name) => {
    const problem = problems.get(name);
    if (!problem || problem.hidden) return;
    problem.hidden = true;
    problem.textContent = "";
    const input = inputs.get(name);
    input.setAttribute("aria-invalid", "false");
    input.setAttribute("aria-describedby", `${input.id}-help`);
  };
  /** Shows a message from the service or the page beside its field, or else below the form. */
  const tell = (message) => {
    for (const name of problems.keys()) unmark(name);
    const colon = message.indexOf(": ");
    const name = places.get(message.slice(0, colon));
    const input = name && !fields.hidden ? inputs.get(name) : null;
    if (!input) {
      result.textContent = service(message);
      return;
    }
    const problem = problems.get(name);
    problem.textContent = service(message.slice(colon + 2));
    problem.hidden = false;
    input.setAttribute("aria-invalid", "true");
    input.setAttribute("aria-describedby", `${problem.id} ${input.id}-help`);
    input.focus();
    input.scrollIntoView({ block: "center" });
    result.textContent = say("Look at the marked field.");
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
    const saved = editing && editing.saved.includes(name);
    const hint = document.createElement("p");
    hint.id = `${input.id}-help`; hint.className = "quiet";
    hint.textContent = saved ? say("Saved. Leave empty to keep it. {0}", help) : help;
    input.setAttribute("aria-describedby", hint.id);
    const problem = document.createElement("p");
    problem.id = `${input.id}-problem`; problem.className = "problem"; problem.hidden = true;
    problems.set(name, problem);
    input.addEventListener("input", () => unmark(name));
    if (type === "checkbox") {
      caption.className = "check"; caption.textContent = "";
      caption.append(input, label); row.append(caption, hint);
    } else row.append(caption, input, problem, hint);
    fields.append(row); inputs.set(name, input);
    return input;
  };
  const button = (label, action, place = fields) => {
    const button = document.createElement("button");
    button.type = "button"; button.textContent = label;
    button.addEventListener("click", async () => {
      button.disabled = true;
      try { await action(); } catch (error) { tell(error.message); }
      finally { button.disabled = false; }
    });
    place.append(button);
    return button;
  };
  /** 0.4 and 0,4 are the same size in every language. Anything less clear is refused. */
  const nozzle = (typed) => {
    const clear = /^[0-9]{1,3}([.,][0-9]{1,4})?$/.test(typed.trim());
    if (!clear) throw new Error("Nozzle diameter: Enter the size of the installed nozzle in millimeters, for example 0.4. It must be more than 0 and at most 10.");
    return Number(typed.trim().replace(",", "."));
  };
  const values = () => {
    const value = { revision: metadata.revision };
    if (editing) value.id = editing.id;
    for (const [name, input] of inputs) {
      if (name === "remove_simulated") value[name] = input.checked;
      else if (name === "nozzle_diameter") { if (input.value.trim() !== "") value[name] = nozzle(input.value); }
      else value[name] = input.value;
    }
    return value;
  };
  /**
   * Goes to changing one saved printer, or with null back to adding. Nothing typed or found before
   * stays, so a new printer never gets the values or the id of a saved one.
   */
  const change = (printer) => {
    editing = printer;
    fields.replaceChildren(); inputs.clear(); problems.clear(); fields.hidden = true;
    byId("printer-found").replaceChildren();
    // Searching and entering are for a new printer.
    for (const id of ["printer-setup-note", "printer-find", "printer-manual", "printer-found"]) byId(id).hidden = printer !== null;
    heading.textContent = printer ? say("Change {0}", printer.name) : say("Add your own printer");
  };
  const show = (kind = "prusalink", preset = {}) => {
    fields.replaceChildren(); inputs.clear(); problems.clear(); fields.hidden = false;
    result.textContent = "";
    const choice = field("kind", say("Kind of printer"), editing
      ? say("The kind stays. For another kind, remove this printer and add it again.")
      : say("Choose the software or printer model you use."), "text",
    kinds.map(([value, text]) => [value, say(text)]));
    choice.value = kind; choice.disabled = editing !== null;
    choice.addEventListener("change", () => show(choice.value, { name: inputs.get("name").value, address: inputs.get("address")?.value || "" }));
    field("name", say("Name"), say("Choose a name to recognize this printer in the farm.")).value = preset.name || "";
    field("address", say("Address"), say(["bambu", "elegoo-sdcp", "snapmaker-2", "snapmaker-j1"].includes(kind)
      ? "The printer's IP address, for example 192.168.1.50. Find it in the printer's network settings."
      : "The address you open in a browser, for example http://192.168.1.50. Find it in the printer's network settings.")).value = preset.address || "";
    if (["prusalink", "octoprint", "moonraker", "snapmaker-u1", "repetier"].includes(kind)) {
      const help = {
        prusalink: "On MINI: Settings > Network > PrusaLink > Current API Key. Pi setups show it in Prusa Connect Settings. Use a key or user and password.",
        octoprint: "Create an application key in Settings > Application Keys, or use the personal key in your user settings.",
        repetier: "Use a user's API key from User Profiles, with print, add and delete rights.",
      }[kind] || "Use the installed interface's authorization controls. Leave empty only when Moonraker trusts this computer.";
      field("api_key", say("API key"), say(help), "password");
    }
    if (kind === "prusalink") {
      field("username", say("User (instead of API key)"), say("MK4 and XL use maker. Pi installations use their PrusaLink login.")).value = preset.username || "";
      field("password", say("Password (with user)"), say("MK4 and XL use the API key as password. Pi setups use their PrusaLink password."), "password");
    }
    if (["duet", "duet-sbc"].includes(kind)) field("password", say("Machine password"), say("Use the password set with M551; leave empty when none is set."), "password");
    if (["duet", "duet-sbc", "repetier", "prusalink"].includes(kind)) {
      const size = field("nozzle_diameter", say("Nozzle diameter (mm)"), say("Check the installed nozzle. For PrusaLink leave empty when the printer reports its size."));
      // Not a number field: browsers drop a comma there without a word.
      size.inputMode = "decimal";
      if (Number.isFinite(preset.nozzle_diameter)) size.value = preset.nozzle_diameter.toLocaleString(Words.locale(), { useGrouping: false, maximumFractionDigits: 4 });
    }
    if (kind === "repetier") field("slug", say("Printer slug"), say("Find the slug in Repetier-Server's printer settings.")).value = preset.slug || "";
    if (kind === "bambu") {
      field("serial", say("Serial number"), say("Find it on the printer's label or device information screen. Turn on LAN mode first."), "password");
      field("access_code", say("LAN access code"), say("Find it in the printer's LAN/network settings."), "password");
      field("cert_sha256", say("Certificate SHA-256"), say("Use the printer certificate fingerprint checked independently, 64 hexadecimal digits. See Bambu LAN setup in the guide.")).value = preset.cert_sha256 || "";
      let use;
      button(say("Read printer certificate"), async () => {
        const reply = await call("/app/printers/certificate", values());
        result.textContent = `${service(reply.message)} SHA-256: ${reply.cert_sha256}`;
        if (use) use.remove();
        use = button(say("Use this certificate after checking it"), async () => {
          inputs.get("cert_sha256").value = reply.cert_sha256;
          unmark("cert_sha256");
          result.textContent = say("Certificate selected. Check the connection or save the printer.");
        });
      });
    }
    if (kind === "elegoo-sdcp") {
      const profile = field("profile", say("Printer profile"), say("Choose the model family of your printer."), "text", [["centauri", "Centauri Carbon"], ["resin", say("Resin")]]);
      if (preset.profile) profile.value = preset.profile;
    }
    if (metadata.simulated) {
      const remove = field("remove_simulated", say("Remove the simulated printer"), say(metadata.can_remove_simulated ? "Your own printer takes its place. Its finished jobs are kept in a separate folder." : "Your own printer takes its place, but this is not possible yet: the simulated printer has unfinished or queued jobs, its saved jobs cannot be read, or its settings were changed by hand."), "checkbox");
      remove.checked = metadata.can_remove_simulated; remove.disabled = !metadata.can_remove_simulated;
    }
    const note = document.createElement("p");
    note.textContent = say("Connection not checked for these settings. You can save without checking. Saving never authorizes a print.");
    fields.append(note);
    for (const input of inputs.values()) input.addEventListener("input", () => { note.textContent = say("Connection not checked for these settings. You can save without checking."); });
    const actions = document.createElement("div");
    actions.className = "wide"; fields.append(actions);
    button(say("Save printer"), async () => {
      const reply = await call("/app/printers/save", values());
      result.textContent = service(reply.message);
      change(null);
      if (reply.saved === false) return;
      restart.hidden = false;
      await startAgain();
    }, actions).className = "primary";
    button(say("Check the connection"), async () => {
      result.textContent = say("Checking the connection...");
      const reply = await call("/app/printers/check", values());
      tell(reply.message);
      note.textContent = say(reply.checked ? "Connection checked once. A fresh status and the usual confirmations are still required for any machine action." : "No successful connection check for these settings. You can still save.");
    }, actions);
    button(say("Close"), async () => { change(null); result.textContent = ""; }, actions);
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
    result.textContent = say("Print has not answered yet. Open Dutchman Print again; then read the result on its page.");
  };
  const startAgain = async () => {
    if (reconnecting) return;
    const reply = await call("/app/printers/restart");
    result.textContent = service(reply.message);
    restart.hidden = true; reconnecting = true;
    await reconnect();
  };

  /* Change and Remove on the card of each of the person's own printers. */

  const open = () => { section.hidden = false; };
  function drawOwn() {
    for (const place of document.querySelectorAll(".own[data-printer]")) {
      const printer = (metadata?.printers || []).find((candidate) => candidate.id === place.dataset.printer);
      if (!printer || place.childElementCount > 0) continue;
      ownButtons(place, printer.id, printer.name);
    }
  }
  const ownButtons = (place, id, name) => {
    const said = document.createElement("p");
    said.className = "problem"; said.hidden = true; said.setAttribute("role", "status");
    const sayHere = (message) => { said.textContent = service(message); said.hidden = message === ""; };
    const act = (label, spoken, action, parent) => {
      const control = button(label, async () => {
        sayHere("");
        try { await action(); } catch (error) { sayHere(error.message); }
      }, parent);
      control.setAttribute("aria-label", spoken);
      return control;
    };
    act(say("Change"), say("Change {0}", name), async () => {
      await load();
      const printer = metadata.printers.find((candidate) => candidate.id === id);
      if (!printer) throw new Error("This printer is no longer in the config. Reload this page, then look at your printers.");
      change(printer); open(); show(printer.kind, printer);
      heading.scrollIntoView({ block: "start" });
    }, place);
    const question = document.createElement("div");
    question.hidden = true;
    const words = document.createElement("p");
    words.textContent = say("Remove {0}? Print no longer shows this printer. Its history stays, and nothing is sent to the printer.", name);
    question.append(words);
    const remove = act(say("Remove"), say("Remove {0}", name), async () => {
      await load(); question.hidden = false; yes.focus();
    }, place);
    const yes = act(say("Yes, remove"), say("Yes, remove {0}", name), async () => {
      const reply = await call("/app/printers/remove", { id, revision: metadata.revision });
      question.hidden = true; change(null); open();
      result.textContent = service(reply.message); restart.hidden = false;
      heading.scrollIntoView({ block: "start" });
      await startAgain();
    }, question);
    button(say("Keep"), async () => { question.hidden = true; remove.focus(); }, question);
    place.append(question, said);
  };
  document.addEventListener("dutchman-print-cards", drawOwn);

  restart.addEventListener("click", () => startAgain().catch((error) => { tell(error.message); }));
  byId("printer-manual").addEventListener("click", async () => {
    try { await load(); change(null); show(); } catch (error) { tell(error.message); }
  });
  byId("printer-find").addEventListener("click", async () => {
    const find = byId("printer-find"); find.disabled = true;
    try {
      await load(); change(null);
      result.textContent = say("Looking for printers on your network...");
      const reply = await call("/app/printers/find");
      byId("printer-found").replaceChildren();
      for (const printer of reply.printers) {
        const row = document.createElement("li");
        const use = document.createElement("button"); use.type = "button";
        const known = kinds.find(([kind]) => kind === printer.kind);
        use.textContent = [printer.name, known ? say(known[1]) : printer.kind, printer.address || say("address unknown")].join(" — ");
        use.disabled = !printer.address || !known;
        use.addEventListener("click", () => show(printer.kind, printer));
        row.append(use); byId("printer-found").append(row);
      }
      result.textContent = say(reply.printers.length ? "Choose a printer, then enter its login fields." : "No printers answered. Enter the address yourself.");
    } catch (error) { tell(error.message); }
    finally { find.disabled = false; }
  });
  byId("open-setup").addEventListener("click", () => {
    open();
    // A form that changes a saved printer is not the place for a new one.
    if (editing) { change(null); result.textContent = ""; }
    heading.focus();
  });
  // Reading local metadata does not discover or contact a printer. A saved printer's news
  // must be seen, so it opens the section.
  load().then(() => { if (metadata.message || metadata.pending_restart) open(); })
    .catch((error) => { open(); tell(error.message); });
})();
