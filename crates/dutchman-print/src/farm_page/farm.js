"use strict";
// The farm page reads the job API and shows it. Every request goes through read(), which can
// only GET: this file must never send a change. Names from printers, files, and people are put
// on the page as text, never as markup.

const PRINTING_MS = 5000;
const QUIET_MS = 30000;
const REPLY_MS = 20000;
const QUEUE_SHOWN = 50;
const HISTORY_SHOWN = 10;
// Job names are looked up a few at a time, so a long queue cannot flood the service.
const NAMES_PER_READ = 10;
const TEXT_SHOWN = 400;
const LONGEST_SECONDS = 366 * 86400;

const STATES = new Map([
  ["idle", "Idle"],
  ["printing", "Printing"],
  ["paused", "Paused"],
  ["attention", "Needs attention"],
  ["busy", "Busy"],
  ["error", "Error"],
  ["offline", "Offline"],
]);
const OUTCOMES = new Map([
  ["done", "Done"],
  ["cancelled", "Cancelled"],
  ["failed", "Failed"],
  ["stopped", "Stopped"],
  ["ended", "Unresolved"],
  ["unresolved_after_restart", "Unresolved after restart"],
  ["bed_clear", "Bed confirmed clear"],
]);

/* Pure functions: no page, no network, no clock of their own. */

function stateWords(state) {
  return STATES.get(state) || "Unknown state";
}
function outcomeWords(outcome) {
  return OUTCOMES.get(outcome) || "Unknown outcome";
}
function listOf(value) {
  return Array.isArray(value)
    ? value.filter((item) => item !== null && typeof item === "object")
    : [];
}
function text(value) {
  if (typeof value !== "string") return "";
  const letters = Array.from(value);
  return letters.length > TEXT_SHOWN ? letters.slice(0, TEXT_SHOWN).join("") + "…" : value;
}
function isLive(printer) {
  return printer.state === "printing" || printer.state === "paused";
}
/** Whole percent, rounded down so 100% means finished; null when it is not known. */
function percent(progress) {
  if (typeof progress !== "number" || !Number.isFinite(progress)) return null;
  return Math.floor(Math.min(1, Math.max(0, progress)) * 100 + 1e-9);
}
/** The printer kinds of the config, as people write them. */
const KINDS = {
  prusalink: "PrusaLink",
  octoprint: "OctoPrint",
  moonraker: "Moonraker",
  "snapmaker-u1": "Snapmaker U1",
  "snapmaker-2": "Snapmaker 2.0",
  "snapmaker-j1": "Snapmaker J1",
  duet: "Duet",
  "duet-sbc": "Duet SBC",
  repetier: "Repetier-Server",
  bambu: "Bambu Lab",
  "elegoo-sdcp": "Elegoo",
};
function duration(seconds) {
  if (typeof seconds !== "number" || !Number.isFinite(seconds) || seconds < 0) return null;
  if (seconds < 60) return "under 1 min";
  const minutes = Math.round(seconds / 60);
  if (minutes < 60) return `${minutes} min`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${hours} h ${minutes % 60} min`;
  return `${Math.floor(hours / 24)} d ${hours % 24} h`;
}
/** Local time, with the day when it is not today. */
function clock(at, now, locale) {
  const date = new Date(at);
  if (Number.isNaN(date.getTime())) return null;
  const time = date.toLocaleTimeString(locale, { hour: "numeric", minute: "2-digit" });
  const today = new Date(now);
  const midnight = (day) => new Date(day.getFullYear(), day.getMonth(), day.getDate()).getTime();
  // Rounded, because a day with a clock change is not 24 hours long.
  const days = Math.round((midnight(date) - midnight(today)) / 86400000);
  if (days === 0) return time;
  if (days === 1) return `tomorrow ${time}`;
  if (days === -1) return `yesterday ${time}`;
  const options = { weekday: "short", day: "numeric", month: "short" };
  if (date.getFullYear() !== today.getFullYear()) options.year = "numeric";
  return `${date.toLocaleDateString(locale, options)}, ${time}`;
}
/** Time left, and when that ends counted from the moment the service said it. */
function timeLeft(printer, readAt, locale) {
  const seconds = printer.seconds_left;
  const left = isLive(printer) ? duration(seconds) : null;
  if (left === null || seconds > LONGEST_SECONDS) return "";
  if (printer.state === "paused") return `${left} left once it resumes`;
  return `${left} left, done about ${clock(readAt + seconds * 1000, readAt, locale)}`;
}
function temperatures(printer) {
  const degrees = (value) =>
    typeof value === "number" && Number.isFinite(value) ? `${Math.round(value)} °C` : null;
  const nozzle = degrees(printer.nozzle_temperature);
  const bed = degrees(printer.bed_temperature);
  return [nozzle && `Nozzle ${nozzle}`, bed && `Bed ${bed}`].filter(Boolean).join(", ");
}
/** A bed only matters to a person once the printer is not working on it. */
function needsClearing(printer) {
  return (
    printer.needs_clearing === true &&
    !isLive(printer) &&
    printer.state !== "busy" &&
    Array.isArray(printer.controls) &&
    printer.controls.includes("clear")
  );
}
function clearingWords(printer) {
  if (!needsClearing(printer)) return "";
  const reason = text(printer.needs_clearing_reason);
  return `Needs a bed check. ${reason || "Check the bed, then confirm it is clear."}`;
}
/** The printer's own words, unless they only repeat the state. */
function detailWords(printer) {
  const detail = text(printer.detail).trim();
  return detail.toLowerCase() === stateWords(printer.state).toLowerCase() ? "" : detail;
}
/** Printers that wait for a person come first; the rest keep the order of the config. */
function printerOrder(printers) {
  const rank = (printer) => (printer.state === "attention" || printer.state === "error" ? 0 : 1);
  return printers
    .map((printer, place) => ({ printer, place }))
    .sort((a, b) => rank(a.printer) - rank(b.printer) || a.place - b.place)
    .map((item) => item.printer);
}
function summary(printers) {
  if (printers.length === 0) {
    return "No printers are set up. Add one with dutchman-print init --add, then restart the service.";
  }
  const counts = [];
  for (const [state, words] of STATES) {
    // A printer whose bed needs a check cannot start yet, so it is not counted as idle.
    const count = printers.filter((printer) => printer.state === state && !needsClearing(printer)).length;
    if (count > 0) counts.push(`${count} ${words.toLowerCase()}`);
  }
  const unknown = printers.filter((printer) => !STATES.has(printer.state) && !needsClearing(printer)).length;
  if (unknown > 0) counts.push(`${unknown} unknown`);
  const checks = printers.filter(needsClearing).length;
  if (checks > 0) counts.push(`${checks} ${checks === 1 ? "needs" : "need"} a bed check`);
  const total = `${printers.length} ${printers.length === 1 ? "printer" : "printers"}`;
  return `${total}: ${counts.join(", ")}.`;
}
function refreshDelay(printers) {
  return printers.some((printer) => printer.state === "printing") ? PRINTING_MS : QUIET_MS;
}
function lookupId(entry) {
  return typeof entry.prepared === "string" ? entry.prepared : text(entry.job);
}
/**
 * What a queue entry waits for, as pieces: strings are this page's words, { name } is a name
 * from outside, which the page keeps apart so its writing direction cannot reorder the rest.
 */
function waiting(entry, printers, job) {
  const bound = typeof entry.prepared === "string" && job ? job.printer : null;
  const wanted = bound || (entry.target === "any" ? null : entry.target);
  const printer = printers.find((candidate) => candidate.id === wanted);
  const name = { name: text(printer ? printer.name : wanted) };
  if (entry.attempted === true) {
    return wanted
      ? ["Start may already have been sent to ", name, ". Check that printer. It is not sent again."]
      : ["Start may already have been sent. Check the printers. It is not sent again."];
  }
  if (!wanted) {
    const kind = text(entry.kind);
    const maker = kind ? [{ name: KINDS[kind] || kind }, " "] : [];
    const filters = [];
    if (text(entry.profile)) filters.push(" with profile ", { name: text(entry.profile) });
    const free = printers.some(
      (candidate) =>
        candidate.state === "idle" &&
        candidate.needs_clearing !== true &&
        Array.isArray(candidate.controls) &&
        candidate.controls.includes("start"),
    );
    return [
      "Waits for any compatible ",
      ...maker,
      "printer",
      ...filters,
      free ? ", and for a person to confirm the start." : ". None is idle with a cleared bed.",
    ];
  }
  if (!printer) return ["Waits for ", name, ", which is not in the config."];
  if (isLive(printer)) {
    const left = duration(printer.seconds_left);
    const doing = printer.state === "paused" ? "is paused" : "is printing";
    return ["Waits for ", name, `, which ${doing}${left ? ` with ${left} left` : ""}.`];
  }
  if (printer.state === "idle") {
    return needsClearing(printer)
      ? ["Waits for ", name, ", which needs a bed check."]
      : ["Waits for a person to confirm the start on ", name, "."];
  }
  return ["Waits for ", name, `. Its state is: ${stateWords(printer.state).toLowerCase()}.`];
}
function queueRow(entry, printers, job) {
  const known = job && text(job.name);
  const row = [
    { part: "main", pieces: [known ? { name: known } : "Job without a known name"] },
    { part: "wait", pieces: waiting(entry, printers, job) },
  ];
  if (text(entry.reason)) {
    row.push({ part: "quiet", pieces: ["Last answer: ", { name: text(entry.reason) }] });
  }
  return row;
}
function queueSummary(entries) {
  if (entries.length === 0) return "The queue is empty.";
  const count = `${entries.length} ${entries.length === 1 ? "job waits" : "jobs wait"}, first in line on top.`;
  const more = entries.length > QUEUE_SHOWN ? ` The first ${QUEUE_SHOWN} are shown.` : "";
  return `${count} Nothing starts until a person confirms it.${more}`;
}
function historyRow(record, printers, now, locale) {
  const printer = printers.find((candidate) => candidate.id === record.printer);
  const file = text(record.job_name) || text(record.file_name);
  const words = outcomeWords(record.outcome);
  const ended = typeof record.ended_at === "string" ? clock(Date.parse(record.ended_at), now, locale) : null;
  const took = duration(record.duration_seconds);
  return [
    { part: "main", pieces: file ? [{ name: file }, `: ${words}`] : [words] },
    {
      part: "quiet",
      pieces: [
        { name: text(printer ? printer.name : record.printer) },
        `, ${ended || "time not known"}${took ? `, took ${took}` : ""}`,
      ],
    },
  ];
}
/**
 * The sentence shown when a read failed: what is wrong, and since when the picture is old. It
 * stays the same while nothing changes, because screen readers speak every new version.
 */
function staleWords(problem, readAt, now, locale) {
  if (!problem) return "";
  if (!readAt) return `${problem} This page keeps trying.`;
  return `${problem} What you see is old: it is from ${clock(readAt, now, locale)}. This page keeps trying.`;
}
function readWords(readAt, problem, now, locale) {
  const age = problem ? `, ${duration(Math.max(0, (now - readAt) / 1000))} ago` : "";
  return `Read ${clock(readAt, now, locale)}${age}.`;
}
function problemWords(status, body) {
  if (status === 401) return "The service asks for its password again. Reload this page to sign in.";
  const message = body !== null && typeof body === "object" ? text(body.error) : "";
  return message
    ? `The service answered with a problem: ${message}`
    : `The service answered with an unexpected reply (${status}).`;
}
/** Changes whenever a printer starts, ends, or switches jobs, so the history is worth reading. */
function activity(printers) {
  return JSON.stringify(printers.map((printer) => [printer.id, printer.state, printer.job_id]));
}

/* The page. */

function start(document, window) {
  const find = (id) => document.getElementById(id);
  // Set by the app's page only: ids go under Details, and a simulated bed needs no check.
  const { app, simulated } = find("printer-list").dataset;
  const seen = (list) =>
    simulated ? list.map((printer) => ({ ...printer, needs_clearing: false })) : list;
  // Without a login that may be part of the address, and right behind a path of a proxy.
  const base = window.location.origin + window.location.pathname.replace(/[^/]*$/, "");
  const printers = { data: [], readAt: 0, problem: "" };
  const queue = { data: [], readAt: 0, problem: "" };
  const history = { data: [], readAt: 0, problem: "" };
  const jobs = new Map();
  const cards = new Map();
  const drawn = new WeakMap();
  let timer = 0;
  let reading = false;
  let ended = false;
  document.addEventListener("dutchman-print-quit", () => {
    ended = true;
    clearTimeout(timer);
  });
  // The app's demo print asks for a look at once, instead of at the next quiet read.
  let again = false;
  document.addEventListener("dutchman-print-refresh", () => {
    again = reading;
    refresh();
  });
  let historyTried = 0;
  let historyFor = "";

  async function read(path) {
    const abort = new AbortController();
    const limit = setTimeout(() => abort.abort(), REPLY_MS);
    try {
      let reply;
      try {
        reply = await fetch(base + path, {
          method: "GET",
          headers: { Accept: "application/json" },
          cache: "no-store",
          credentials: "same-origin",
          redirect: "error",
          signal: abort.signal,
        });
      } catch {
        return { status: 0, problem: "The service does not answer." };
      }
      let body = null;
      try {
        body = await reply.json();
      } catch {
        // An empty or broken reply is reported below.
      }
      if (!reply.ok || body === null) {
        return { status: reply.status, problem: problemWords(reply.status, body) };
      }
      return { status: reply.status, body };
    } finally {
      clearTimeout(limit);
    }
  }
  async function update(section, path) {
    const result = await read(path);
    if (result.problem) {
      section.problem = result.problem;
    } else if (!Array.isArray(result.body)) {
      section.problem = "The service sent something this page does not understand.";
    } else {
      section.data = listOf(result.body);
      section.readAt = Date.now();
      section.problem = "";
    }
  }
  async function updateNames() {
    const wanted = queue.data.slice(0, QUEUE_SHOWN).map(lookupId).filter(Boolean);
    for (const id of jobs.keys()) {
      if (!wanted.includes(id)) jobs.delete(id);
    }
    for (const id of wanted.filter((id) => !jobs.has(id)).slice(0, NAMES_PER_READ)) {
      const result = await read(`api/v1/jobs/${encodeURIComponent(id)}`);
      if (result.body && typeof result.body === "object") jobs.set(id, result.body);
      else if (result.status === 404) jobs.set(id, null);
      else return;
    }
  }

  function put(node, words) {
    // Unchanged text stays untouched, so a screen reader keeps its place.
    if (node.textContent !== words) node.textContent = words;
    if (node.hidden !== (words === "")) node.hidden = words === "";
  }
  function make(tag, part, parent) {
    const node = document.createElement(tag);
    if (part) node.className = part;
    parent.append(node);
    return node;
  }
  /** A line made of a label in this page's words and a value from outside. */
  function field(part, label, parent) {
    const line = make("p", part, parent);
    if (label) line.append(label);
    const value = make("bdi", "", line);
    return (words) => {
      put(value, words);
      line.hidden = words === "";
    };
  }
  function details(parent) {
    const box = make("details", "", parent);
    make("summary", "", box).textContent = "Details";
    return box;
  }
  function newCard(id) {
    const root = document.createElement("li");
    root.className = "card";
    const name = make("bdi", "", make("h3", "", root));
    const state = make("p", "state", root);
    const progress = make("div", "progress", root);
    const bar = make("progress", "", progress);
    bar.max = 100;
    bar.setAttribute("aria-label", "Progress");
    const card = {
      root,
      name,
      state,
      progress,
      bar,
      done: make("p", "", progress),
      left: make("p", "left", root),
      file: field("file", "File: ", root),
      clear: field("clear", "", root),
      detail: field("detail", "", root),
      temperature: make("p", "", root),
      model: field("quiet", "Model: ", root),
      id: field("quiet", "Id: ", app ? details(root) : root),
      image: make("img", "", root),
      job: "",
      live: "",
      tries: 0,
      loading: false,
    };
    card.id(id);
    card.image.alt = "Preview of the file being printed";
    card.image.hidden = true;
    card.image.addEventListener("load", () => {
      card.loading = false;
      card.image.hidden = false;
    });
    card.image.addEventListener("error", () => {
      card.loading = false;
      card.image.hidden = true;
    });
    return card;
  }
  function drawPreview(card, printer) {
    const live = isLive(printer) ? text(printer.job_id) : "";
    const job = live && typeof printer.tracked_job_id === "string" ? printer.tracked_job_id : "";
    // The service may leave the id out of a single report while it is saving.
    if (live && !job && card.live === live) return;
    if (job !== card.job) {
      card.job = job;
      card.tries = 0;
      card.loading = false;
      card.image.hidden = true;
      card.image.removeAttribute("src");
    }
    card.live = live;
    // Many jobs have no preview, so give up after a few tries.
    if (job && card.image.hidden && !card.loading && card.tries < 3) {
      card.tries += 1;
      card.loading = true;
      card.image.src = `${base}api/v1/jobs/${encodeURIComponent(job)}/preview.png`;
    }
  }
  function drawCard(card, printer) {
    card.root.dataset.state = STATES.has(printer.state) ? printer.state : "unknown";
    card.root.dataset.check = needsClearing(printer) ? "needed" : "no";
    put(card.name, text(printer.name) || text(printer.id));
    put(card.state, stateWords(printer.state));
    const done = isLive(printer) ? percent(printer.progress) : null;
    card.progress.hidden = done === null;
    if (done !== null) {
      card.bar.value = done;
      put(card.done, `${done}% done`);
    }
    put(card.left, timeLeft(printer, printers.readAt));
    card.file(isLive(printer) ? text(printer.job_name) : "");
    card.clear(clearingWords(printer));
    card.detail(detailWords(printer));
    put(card.temperature, temperatures(printer));
    card.model(text(printer.model));
    drawPreview(card, printer);
  }
  function drawPrinters() {
    const list = find("printer-list");
    const ordered = printerOrder(seen(printers.data));
    const present = new Set(ordered.map((printer) => printer.id));
    for (const [id, card] of cards) {
      if (!present.has(id)) {
        card.root.remove();
        cards.delete(id);
      }
    }
    ordered.forEach((printer, place) => {
      let card = cards.get(printer.id);
      if (!card) {
        card = newCard(text(printer.id));
        cards.set(printer.id, card);
      }
      drawCard(card, printer);
      const here = list.children.item(place);
      if (here !== card.root) list.insertBefore(card.root, here);
    });
  }
  function drawRows(list, rows) {
    rows.forEach((row, place) => {
      const key = JSON.stringify(row);
      const old = list.children.item(place);
      if (old && drawn.get(old) === key) return;
      const item = document.createElement("li");
      drawn.set(item, key);
      for (const { part, pieces } of row) {
        const line = make("p", part, item);
        for (const piece of pieces) {
          if (typeof piece === "string") line.append(piece);
          else make("bdi", "", line).textContent = piece.name;
        }
      }
      if (old) old.replaceWith(item);
      else list.append(item);
    });
    while (list.children.length > rows.length) list.lastElementChild.remove();
  }
  function draw() {
    const now = Date.now();
    put(find("notice"), staleWords(printers.problem, printers.readAt, now));
    const failed = printers.data.find((printer) => Number.isFinite(printer.last_save_failed_at));
    put(
      find("saving"),
      failed
        ? `The service could not save its state (${clock(failed.last_save_failed_at * 1000, now)}). Check the free space and write access of its data folder.`
        : "",
    );
    if (printers.readAt) {
      put(find("summary"), summary(seen(printers.data)));
      put(find("updated"), readWords(printers.readAt, printers.problem, now));
      drawPrinters();
    } else {
      put(find("summary"), printers.problem ? "The printers are not known yet." : "Reading the printers.");
    }
    // One sentence is enough when nothing answers at all.
    const same = (section) => section.problem === printers.problem;
    put(find("queue-notice"), same(queue) ? "" : staleWords(queue.problem, queue.readAt, now));
    // Without the printers, what an entry waits for would be a guess.
    if (queue.readAt && printers.readAt) {
      put(find("queue-summary"), queueSummary(queue.data));
      drawRows(
        find("queue-list"),
        queue.data.slice(0, QUEUE_SHOWN).map((entry) => queueRow(entry, printers.data, jobs.get(lookupId(entry)))),
      );
    } else {
      put(find("queue-summary"), queue.problem || printers.problem ? "The queue is not known yet." : "Reading the queue.");
    }
    put(find("history-notice"), same(history) ? "" : staleWords(history.problem, history.readAt, now));
    if (history.readAt) {
      const records = history.data.slice(0, HISTORY_SHOWN);
      put(find("history-summary"), records.length ? "Newest first." : "Nothing has finished yet.");
      drawRows(
        find("history-list"),
        records.map((record) => historyRow(record, printers.data, now)),
      );
    } else {
      put(find("history-summary"), history.problem ? "The history is not known yet." : "Reading the history.");
    }
  }

  async function refresh() {
    if (reading || ended) return;
    reading = true;
    clearTimeout(timer);
    try {
      await Promise.all([update(printers, "api/v1/printers"), update(queue, "api/v1/queue")]);
      if (ended) return;
      if (printers.problem && queue.problem) {
        // Nothing answers, so asking for more would only add waiting.
        history.problem = printers.problem;
        draw();
        return;
      }
      draw();
      // Reading the history makes the service ask its printers, so do it only when due.
      const now = activity(printers.data);
      if (now !== historyFor || history.problem || Date.now() - historyTried >= QUIET_MS) {
        historyTried = Date.now();
        await update(history, `api/v1/history?limit=${HISTORY_SHOWN}`);
        if (!history.problem) historyFor = now;
      }
      if (ended) return;
      await updateNames();
      if (ended) return;
      draw();
    } finally {
      reading = false;
      if (again) {
        again = false;
        refresh();
      } else {
        schedule();
      }
    }
  }
  function schedule() {
    clearTimeout(timer);
    if (!ended && !document.hidden) timer = setTimeout(refresh, refreshDelay(printers.data));
  }
  document.addEventListener("visibilitychange", () => {
    if (document.hidden) clearTimeout(timer);
    else refresh();
  });
  if (!document.hidden) refresh();
}

if (typeof document !== "undefined") start(document, window);
// For the tests, which run these functions without a browser.
if (typeof module !== "undefined") {
  module.exports = {
    activity,
    clearingWords,
    clock,
    detailWords,
    duration,
    historyRow,
    listOf,
    lookupId,
    needsClearing,
    outcomeWords,
    percent,
    printerOrder,
    problemWords,
    queueRow,
    queueSummary,
    readWords,
    refreshDelay,
    staleWords,
    start,
    stateWords,
    summary,
    temperatures,
    text,
    timeLeft,
    waiting,
  };
}
