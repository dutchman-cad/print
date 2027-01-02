// Unit tests for the farm page's script. Run: node --test crates/dutchman-print/tests/farm_page.test.js
"use strict";
process.env.TZ = "UTC";
const test = require("node:test");
const assert = require("node:assert/strict");
const page = require("../src/farm_page/farm.js");

const NOW = Date.UTC(2026, 11, 23, 14, 5, 0);
const at = (hours) => NOW + hours * 3600 * 1000;
const say = (pieces) => pieces.map((piece) => (typeof piece === "string" ? piece : piece.name)).join("");
const printer = (fields) => ({
  id: "mini",
  name: "Shelf MINI",
  model: "MINI",
  state: "idle",
  controls: ["start", "pause", "resume", "cancel", "stop", "clear"],
  ...fields,
});

test("states and outcomes are words, and unknown ones are not guessed", () => {
  assert.equal(page.stateWords("printing"), "Printing");
  assert.equal(page.stateWords("attention"), "Needs attention");
  for (const odd of ["constructor", "__proto__", "", undefined, null, 3]) {
    assert.equal(page.stateWords(odd), "Unknown state");
    assert.equal(page.outcomeWords(odd), "Unknown outcome");
  }
  assert.equal(page.outcomeWords("ended"), "Unresolved");
  assert.equal(page.outcomeWords("unresolved_after_restart"), "Unresolved after restart");
});

test("percent rounds down and refuses what is not a number", () => {
  assert.equal(page.percent(0), 0);
  assert.equal(page.percent(0.29), 29);
  assert.equal(page.percent(0.999), 99);
  assert.equal(page.percent(1), 100);
  assert.equal(page.percent(7), 100);
  assert.equal(page.percent(-1), 0);
  for (const odd of [null, undefined, NaN, Infinity, "0.5"]) assert.equal(page.percent(odd), null);
});

test("durations are short words", () => {
  assert.equal(page.duration(0), "under 1 min");
  assert.equal(page.duration(59), "under 1 min");
  assert.equal(page.duration(60), "1 min");
  assert.equal(page.duration(3599), "1 h 0 min");
  assert.equal(page.duration(7500), "2 h 5 min");
  assert.equal(page.duration(90000), "1 d 1 h");
  for (const odd of [null, undefined, -1, NaN, "60"]) assert.equal(page.duration(odd), null);
});

test("times name the day when it is not today", () => {
  assert.equal(page.clock(at(1), NOW, "en-GB"), "15:05");
  assert.equal(page.clock(at(12), NOW, "en-GB"), "tomorrow 2:05");
  assert.equal(page.clock(at(-20), NOW, "en-GB"), "yesterday 18:05");
  assert.match(page.clock(at(72), NOW, "en-GB"), /26 Dec.*14:05/);
  assert.match(page.clock(at(24 * 20), NOW, "en-GB"), /2027.*14:05/);
  assert.equal(page.clock(NaN, NOW, "en-GB"), null);
});

test("time left gives a finish only while printing", () => {
  const printing = printer({ state: "printing", seconds_left: 7500 });
  assert.equal(page.timeLeft(printing, NOW, "en-GB"), "2 h 5 min left, done about 16:10");
  assert.equal(
    page.timeLeft({ ...printing, state: "paused" }, NOW, "en-GB"),
    "2 h 5 min left once it resumes",
  );
  assert.equal(page.timeLeft({ ...printing, state: "idle" }, NOW, "en-GB"), "");
  assert.equal(page.timeLeft({ ...printing, seconds_left: undefined }, NOW, "en-GB"), "");
  assert.equal(page.timeLeft({ ...printing, seconds_left: 1e300 }, NOW, "en-GB"), "");
});

test("temperatures appear only when reported", () => {
  assert.equal(
    page.temperatures(printer({ nozzle_temperature: 209.6, bed_temperature: 60 })),
    "Nozzle 210 °C, Bed 60 °C",
  );
  assert.equal(page.temperatures(printer({ bed_temperature: 0 })), "Bed 0 °C");
  assert.equal(page.temperatures(printer({})), "");
});

test("clearing is asked only when a person can act on it", () => {
  const waits = printer({ needs_clearing: true });
  assert.equal(page.clearingWords(waits), "Needs a bed check. Check the bed, then confirm it is clear.");
  assert.equal(
    page.clearingWords({ ...waits, needs_clearing_reason: "Stop was sent." }),
    "Needs a bed check. Stop was sent.",
  );
  assert.equal(page.clearingWords({ ...waits, state: "printing" }), "");
  assert.equal(page.clearingWords({ ...waits, controls: [] }), "");
  assert.equal(page.clearingWords(printer({ needs_clearing: false })), "");
});

test("a detail that repeats the state is left out", () => {
  assert.equal(page.detailWords(printer({ detail: "IDLE" })), "");
  assert.equal(page.detailWords(printer({ state: "offline", detail: "Timed out." })), "Timed out.");
});

test("printers that wait for a person come first, the rest keep their order", () => {
  const ids = (list) => page.printerOrder(list).map((item) => item.id);
  const list = [
    printer({ id: "a" }),
    printer({ id: "b", state: "offline" }),
    printer({ id: "c", state: "error" }),
    printer({ id: "d", state: "printing" }),
    printer({ id: "e", state: "attention" }),
  ];
  assert.deepEqual(ids(list), ["c", "e", "a", "b", "d"]);
  assert.deepEqual(list.map((item) => item.id), ["a", "b", "c", "d", "e"]);
  assert.deepEqual(ids([]), []);
});

test("the summary counts an empty farm, one printer, and 64", () => {
  assert.match(page.summary([]), /^No printers are set up\./);
  assert.equal(page.summary([printer({ needs_clearing: true })]), "1 printer: 1 needs a bed check.");
  const three = [printer({ needs_clearing: true }), printer({ needs_clearing: true }), printer({ needs_clearing: false })];
  assert.equal(page.summary(three), "3 printers: 1 idle, 2 need a bed check.");
  const many = Array.from({ length: 64 }, (_, i) =>
    printer({ id: `p${i}`, state: i < 3 ? "printing" : i === 3 ? "surprise" : "idle" }),
  );
  assert.equal(page.summary(many), "64 printers: 60 idle, 3 printing, 1 unknown.");
});

test("the page reads every 5 seconds only while something prints", () => {
  assert.equal(page.refreshDelay([]), 30000);
  assert.equal(page.refreshDelay([printer({ state: "paused" })]), 30000);
  assert.equal(page.refreshDelay([printer({}), printer({ state: "printing" })]), 5000);
});

test("queue entries say who waits for what", () => {
  const entry = { id: "e", job: "j", target: "mini", prepared: null, attempted: false };
  const words = (fields, printers, job) => say(page.waiting({ ...entry, ...fields }, printers, job));
  assert.equal(
    words({}, [printer({ state: "printing", seconds_left: 720 })]),
    "Waits for Shelf MINI, which is printing with 12 min left.",
  );
  assert.equal(words({}, [printer({ state: "paused" })]), "Waits for Shelf MINI, which is paused.");
  assert.equal(
    words({}, [printer({ needs_clearing: true })]),
    "Waits for Shelf MINI, which needs a bed check.",
  );
  assert.equal(
    words({}, [printer({ needs_clearing: false })]),
    "Waits for a person to confirm the start on Shelf MINI.",
  );
  assert.equal(
    words({}, [printer({ state: "offline" })]),
    "Waits for Shelf MINI. Its state is: offline.",
  );
  assert.equal(words({}, []), "Waits for mini, which is not in the config.");
  assert.equal(
    words({ target: "any", kind: "prusalink" }, [printer({ needs_clearing: true })]),
    "Waits for any compatible PrusaLink printer. None is idle with a cleared bed.",
  );
  assert.equal(
    words({ target: "any" }, [printer({ needs_clearing: false })]),
    "Waits for any compatible printer, and for a person to confirm the start.",
  );
  // A reviewed entry is bound to the printer of its prepared job.
  assert.equal(
    words({ target: "any", prepared: "k" }, [printer({ needs_clearing: true })], { printer: "mini" }),
    "Waits for Shelf MINI, which needs a bed check.",
  );
  assert.match(words({ attempted: true }, [printer({})]), /^Start may already have been sent to Shelf MINI\./);
});

test("the queue keeps its order and says when it is cut short", () => {
  assert.equal(page.queueSummary([]), "The queue is empty.");
  assert.match(page.queueSummary([{}]), /^1 job waits/);
  assert.match(page.queueSummary(Array(51).fill({})), /The first 50 are shown\.$/);
  assert.equal(page.lookupId({ job: "a", prepared: "b" }), "b");
  assert.equal(page.lookupId({ job: "a", prepared: null }), "a");
});

test("names from outside stay separate pieces and are never changed into markup", () => {
  const evil = "<script>alert(\"1\")</script>\u202egnp.trap'";
  const row = page.queueRow(
    { target: "mini", attempted: false, prepared: null, reason: evil },
    [printer({ name: evil, state: "printing" })],
    { name: evil, printer: "mini" },
  );
  assert.deepEqual(row[0].pieces, [{ name: evil }]);
  assert.ok(row[1].pieces.some((piece) => piece.name === evil));
  assert.ok(row[2].pieces.some((piece) => piece.name === evil));
  const record = page.historyRow({ printer: "mini", job_name: evil, outcome: "done" }, [], NOW, "en-GB");
  assert.deepEqual(record[0].pieces, [{ name: evil }, ": Done"]);
  for (const line of [...row, ...record]) {
    for (const piece of line.pieces) assert.ok(typeof piece !== "string" || !piece.includes("<"));
  }
});

test("long text is cut between characters", () => {
  assert.equal(page.text("a".repeat(400)), "a".repeat(400));
  assert.equal(page.text("😀".repeat(401)), "😀".repeat(400) + "…");
  assert.equal(page.text(5), "");
});

test("history rows give outcome, printer, end, and length", () => {
  const row = page.historyRow(
    {
      printer: "mini",
      job_name: "Bracket",
      outcome: "unresolved_after_restart",
      ended_at: "2026-12-23T13:00:00Z",
      duration_seconds: 7500,
    },
    [printer({})],
    NOW,
    "en-GB",
  );
  assert.equal(say(row[0].pieces), "Bracket: Unresolved after restart");
  assert.equal(say(row[1].pieces), "Shelf MINI, 13:00, took 2 h 5 min");
  const clear = page.historyRow({ printer: "gone", outcome: "bed_clear", ended_at: "?" }, [], NOW, "en-GB");
  assert.equal(say(clear[0].pieces), "Bed confirmed clear");
  assert.equal(say(clear[1].pieces), "gone, time not known");
});

test("a failed read says since when the picture is old", () => {
  assert.equal(page.staleWords("", NOW, NOW, "en-GB"), "");
  assert.equal(
    page.staleWords("The service does not answer.", at(-1), NOW, "en-GB"),
    "The service does not answer. What you see is old: it is from 13:05. This page keeps trying.",
  );
  assert.equal(
    page.staleWords("The service does not answer.", 0, NOW, "en-GB"),
    "The service does not answer. This page keeps trying.",
  );
  assert.equal(page.readWords(at(-1), "", NOW, "en-GB"), "Read 13:05.");
  assert.equal(page.readWords(at(-1), "x", NOW, "en-GB"), "Read 13:05, 1 h 0 min ago.");
  assert.match(page.problemWords(401, null), /Reload this page to sign in\.$/);
  assert.match(page.problemWords(500, { error: "Cannot read saved.json." }), /Cannot read saved\.json\./);
  assert.match(page.problemWords(502, null), /\(502\)/);
});

test("odd replies become an empty list", () => {
  for (const odd of [null, {}, "x", 3]) assert.deepEqual(page.listOf(odd), []);
  assert.deepEqual(page.listOf([null, 1, { id: "a" }]), [{ id: "a" }]);
});

test("the history is due when a printer starts, ends, or switches jobs", () => {
  const before = page.activity([printer({ state: "printing", job_id: "1", progress: 0.1 })]);
  assert.equal(page.activity([printer({ state: "printing", job_id: "1", progress: 0.2 })]), before);
  assert.notEqual(page.activity([printer({ state: "printing", job_id: "2" })]), before);
  assert.notEqual(page.activity([printer({})]), before);
});

/* The page itself, with just enough of a document to run it. */

class Node {
  constructor(tag) {
    Object.assign(this, { tag, nodes: [], parent: null, hidden: false, dataset: {}, on: {}, attributes: {} });
  }
  get children() {
    const list = this.nodes.filter((node) => node instanceof Node);
    return Object.assign(list, { item: (i) => list[i] || null });
  }
  get lastElementChild() {
    return this.children.at(-1);
  }
  get textContent() {
    return this.nodes.map((node) => (node instanceof Node ? node.textContent : node)).join("");
  }
  set textContent(words) {
    this.nodes = words === "" ? [] : [String(words)];
  }
  append(...nodes) {
    for (const node of nodes) this.insertBefore(node, null);
  }
  insertBefore(node, before) {
    if (node instanceof Node) {
      node.remove();
      node.parent = this;
    }
    const place = before === null ? this.nodes.length : this.nodes.indexOf(before);
    this.nodes.splice(place, 0, node);
  }
  after(node) {
    if (this.parent) this.parent.insertBefore(node, this.parent.nodes[this.parent.nodes.indexOf(this) + 1] || null);
    else this.behind = node;
  }
  remove() {
    if (this.parent) this.parent.nodes = this.parent.nodes.filter((node) => node !== this);
    this.parent = null;
  }
  replaceWith(node) {
    this.parent.insertBefore(node, this);
    this.remove();
  }
  setAttribute(name, value) {
    this.attributes[name] = value;
  }
  removeAttribute(name) {
    delete this[name];
  }
  addEventListener(name, run) {
    this.on[name] = run;
  }
  /** Shown text only. */
  get shown() {
    if (this.hidden) return "";
    return this.nodes.map((node) => (node instanceof Node ? node.shown : node)).join(" ");
  }
  all(tag) {
    return this.children.flatMap((node) => [...(node.tag === tag ? [node] : []), ...node.all(tag)]);
  }
}

async function open(t, answers, marks = {}) {
  const nodes = { "printer-list": Object.assign(new Node("ul"), { dataset: marks }) };
  const requests = [];
  const waits = new Map();
  let last = 0;
  const real = { fetch: globalThis.fetch, setTimeout, clearTimeout };
  globalThis.fetch = async (url, options) => {
    requests.push({ url, method: options.method });
    const path = url.replace("http://farmbox:8730/", "");
    if (!(path in answers)) return { ok: false, status: 404, json: async () => ({ error: "Not Found" }) };
    if (answers[path] === "down") throw new TypeError("refused");
    return { ok: true, status: 200, json: async () => structuredClone(answers[path]) };
  };
  globalThis.setTimeout = (run, ms) => {
    last += 1;
    waits.set(last, { run, ms });
    return last;
  };
  globalThis.clearTimeout = (id) => waits.delete(id);
  t.after(() => Object.assign(globalThis, real));
  const document = {
    hidden: false,
    on: {},
    createElement: (tag) => new Node(tag),
    getElementById: (id) => (nodes[id] ||= new Node("div")),
    addEventListener(name, run) {
      this.on[name] = run;
    },
    events: [],
    dispatchEvent(event) {
      this.events.push(event.type);
    },
  };
  const settle = async () => {
    for (let i = 0; i < 20; i += 1) await new Promise((done) => setImmediate(done));
  };
  page.start(document, { location: { origin: "http://farmbox:8730", pathname: "/farm" } });
  await settle();
  return {
    document,
    nodes,
    requests,
    waits: () => [...waits.values()].map((wait) => wait.ms),
    settle,
    async next() {
      const [[id, wait]] = waits;
      waits.delete(id);
      wait.run();
      await settle();
    },
  };
}

const ENTRY = "b".repeat(32);
const running = () => ({
  "api/v1/printers": [
    printer({
      state: "printing",
      job_id: "77",
      job_name: "bracket.gcode",
      tracked_job_id: "a".repeat(32),
      progress: 0.42,
      seconds_left: 720,
      nozzle_temperature: 210,
      bed_temperature: 60,
    }),
    printer({ id: "far", name: "<img src=x onerror=alert(1)>", state: "offline", detail: "Timed out." }),
  ],
  "api/v1/queue": [
    { id: "e", job: ENTRY, target: "mini", profile: null, kind: null, reason: null, prepared: null, attempted: false },
  ],
  "api/v1/history?limit=10": [
    { printer: "mini", job_name: "Gear", outcome: "done", ended_at: "2026-12-23T13:00:00Z", duration_seconds: 60 },
  ],
  [`api/v1/jobs/${ENTRY}`]: { id: ENTRY, printer: "mini", name: "Lid" },
});

test("the page shows a running print, the queue, and the history", async (t) => {
  const view = await open(t, running());
  const [first, second] = view.nodes["printer-list"].children;
  for (const words of ["Shelf MINI", "Printing", "42% done", "12 min left", "bracket.gcode", "Nozzle 210 °C"]) {
    assert.ok(first.shown.includes(words), `${words}: ${first.shown}`);
  }
  assert.ok(second.shown.includes("Offline") && second.shown.includes("Timed out."), second.shown);
  // The odd name is plain text: no element came from it.
  assert.equal(second.all("bdi")[0].textContent, "<img src=x onerror=alert(1)>");
  assert.equal(second.all("img").length, 1);
  assert.match(view.nodes["queue-list"].shown, /Lid.*Waits for .*Shelf MINI/);
  assert.match(view.nodes["history-list"].shown, /Gear.*Done/);
  const [preview] = first.all("img");
  assert.equal(preview.src, `http://farmbox:8730/api/v1/jobs/${"a".repeat(32)}/preview.png`);
  assert.equal(preview.hidden, true);
  preview.on.load();
  assert.equal(preview.hidden, false);
  assert.ok(view.requests.every((request) => request.method === "GET"));
  assert.deepEqual(view.waits(), [5000]);
});

test("the app's page keeps the id under Details and asks for no check of a simulated bed", async (t) => {
  const printer = {
    id: "try-it-out", name: "Try it out", model: "Simulated printer", state: "idle",
    needs_clearing: true, controls: ["clear"],
  };
  const answers = { "api/v1/printers": [printer], "api/v1/queue": [], [`api/v1/history?limit=10`]: [] };
  const served = await open(t, answers);
  const [plain] = served.nodes["printer-list"].children;
  assert.match(plain.shown, /Needs a bed check/);
  assert.equal(plain.all("details").length, 0);

  const app = await open(t, answers, { app: "yes", simulated: "yes" });
  const [card] = app.nodes["printer-list"].children;
  assert.doesNotMatch(card.shown, /bed check/);
  assert.equal(card.dataset.check, "no");
  assert.match(app.nodes.summary.shown, /1 idle/);
  assert.match(card.all("details")[0].shown, /Details.*Id: .*try-it-out/);
  // A demo print asks for a look at once.
  const before = app.requests.length;
  app.document.on["dutchman-print-refresh"]();
  await app.settle();
  assert.ok(app.requests.length > before);
  assert.ok(app.requests.every((request) => request.method === "GET"));

  const real = await open(t, answers, { app: "yes" });
  const shown = real.nodes["printer-list"].children[0].shown;
  assert.match(shown, /Needs a bed check.*You are asked for this when you start a print, in SolidCraft or/);
  assert.doesNotMatch(plain.shown, /You are asked/);
  // The place for Change and Remove is empty here: only printer.js can change something.
  const own = real.nodes["printer-list"].children[0].all("div").find((node) => node.className === "own");
  assert.equal(own.dataset.printer, "try-it-out");
  assert.equal(own.children.length, 0);
  assert.deepEqual([...new Set(real.document.events)], ["dutchman-print-cards"]);
  assert.deepEqual(served.document.events, []);
});
test("how to stop a print is said only while there is one", async (t) => {
  for (const [state, hidden] of [["idle", true], ["printing", false], ["paused", false], ["offline", true]]) {
    const view = await open(t, { ...running(), "api/v1/printers": [printer({ state })] }, { app: "yes" });
    assert.equal(view.nodes["stop-hint"].hidden, hidden, state);
  }
  assert.equal("stop-hint" in (await open(t, running())).nodes, false);
});
test("a simulated bed is never said to be confirmed by a person", () => {
  const row = (kind) => page.historyRow({ printer: "p", outcome: "bed_clear", printer_kind: kind }, [], NOW, "en-GB");
  assert.equal(say(row("simulated")[0].pieces), "Bed check skipped, because the bed is simulated");
  assert.equal(say(row("prusalink")[0].pieces), "Bed confirmed clear");
});
test("the last picture stays when the service stops answering, and recovers", async (t) => {
  const answers = running();
  const view = await open(t, answers);
  const card = view.nodes["printer-list"].children[0];
  for (const path of Object.keys(answers)) answers[path] = "down";
  await view.next();
  assert.match(view.nodes.notice.shown, /does not answer\. What you see is old: it is from/);
  assert.equal(view.nodes["printer-list"].children[0], card);
  assert.ok(card.shown.includes("42% done"));
  assert.equal(view.waits().length, 1);
  Object.assign(answers, running());
  await view.next();
  assert.equal(view.nodes.notice.shown, "");
  assert.equal(view.nodes["printer-list"].children[0], card);
});

test("a problem has a button that reads again at once, and only reads", async (t) => {
  const answers = running();
  const view = await open(t, answers);
  const button = view.nodes.notice.behind;
  assert.equal(button.textContent, "Try again");
  assert.equal(button.hidden, true);
  for (const path of Object.keys(answers)) answers[path] = "down";
  await view.next();
  assert.equal(button.hidden, false);
  assert.equal(view.nodes["queue-notice"].behind.hidden, true);
  Object.assign(answers, running());
  const before = view.requests.length;
  button.on.click();
  await view.settle();
  assert.ok(view.requests.length > before);
  assert.ok(view.requests.every((request) => request.method === "GET"));
  assert.equal(view.nodes.notice.shown, "");
  assert.equal(button.hidden, true);
  assert.equal(view.waits().length, 1);
  // The app was perhaps closed, so its page says how to open it again.
  const app = await open(t, { "api/v1/printers": "down", "api/v1/queue": "down" }, { app: "yes" });
  assert.match(app.nodes.notice.shown, /open Dutchman Print again from this computer's apps/);
});

test("a hidden page stops reading and reads at once when it is back", async (t) => {
  const view = await open(t, running());
  view.document.hidden = true;
  view.document.on.visibilitychange();
  assert.deepEqual(view.waits(), []);
  const before = view.requests.length;
  await view.settle();
  assert.equal(view.requests.length, before);
  view.document.hidden = false;
  view.document.on.visibilitychange();
  await view.settle();
  assert.ok(view.requests.length > before);
  assert.deepEqual(view.waits(), [5000]);
});

test("an empty farm and a long queue are shown calmly", async (t) => {
  const entry = running()["api/v1/queue"][0];
  const view = await open(t, {
    "api/v1/printers": [],
    "api/v1/queue": Array.from({ length: 200 }, (_, i) => ({ ...entry, id: `e${i}`, job: `j${i}` })),
    "api/v1/history?limit=10": [],
  });
  assert.match(view.nodes.summary.shown, /^No printers are set up\./);
  assert.equal(view.nodes["queue-list"].children.length, 50);
  assert.equal(view.nodes["history-summary"].shown, "Nothing has finished yet.");
  // Names are looked up a few at a time.
  assert.equal(view.requests.filter((request) => request.url.includes("/jobs/")).length, 10);
  assert.deepEqual(view.waits(), [30000]);
});
