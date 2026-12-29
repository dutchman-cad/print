// Synthetic DOM and replies only. No browser or network is opened.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const test = require("node:test");
const vm = require("node:vm");
const script = fs.readFileSync(path.join(__dirname, "../farm_page/app.js"), "utf8");

function page(reply) {
  const nodes = new Map();
  const requests = [];
  const events = [];
  let cleared = false;
  const node = (id) => {
    if (!nodes.has(id)) nodes.set(id, {
      hidden: true,
      disabled: false,
      textContent: "",
      addEventListener(_, run) { this.click = run; },
      focus() { this.focused = true; },
    });
    return nodes.get(id);
  };
  const document = {
    getElementById: node,
    createElement: () => ({ textContent: "" }),
    dispatchEvent: (event) => events.push(event.type),
    body: {
      replaceChildren() { cleared = true; },
      append(...elements) { this.elements = elements; },
    },
  };
  vm.runInNewContext(script, {
    document,
    fetch: async (url, options) => {
      requests.push({ url, options });
      if (reply instanceof Error) throw reply;
      return reply;
    },
    AbortSignal: { timeout: () => undefined },
    Event: class { constructor(type) { this.type = type; } },
  });
  return { node, document, requests, events, cleared: () => cleared };
}

test("opening and backing out send nothing; confirm has keyboard focus", () => {
  const view = page();
  assert.equal(view.requests.length, 0);
  view.node("quit-app").click();
  assert.equal(view.node("confirm-quit").hidden, false);
  assert.equal(view.node("quit-confirm").focused, true);
  view.node("quit-back").click();
  assert.equal(view.node("confirm-quit").hidden, true);
  assert.equal(view.node("quit-app").focused, true);
  assert.equal(view.requests.length, 0);
});

test("confirm sends only the local protected quit and retires stale farm status", async () => {
  const view = page({ ok: true, json: async () => ({ message: "Quit" }) });
  await view.node("quit-confirm").click();
  assert.equal(view.requests.length, 1);
  const { url, options } = view.requests[0];
  assert.equal(url, "/app/quit");
  assert.equal(options.method, "POST");
  assert.equal(options.headers["X-Dutchman-Print-App"], "quit");
  assert.equal(options.mode, "same-origin");
  assert.equal(options.credentials, "same-origin");
  assert.deepEqual(view.events, ["dutchman-print-quit"]);
  assert.equal(view.cleared(), true);
  assert.equal(view.document.title, "Dutchman Print has quit");
  assert.match(view.document.body.elements[1].textContent, /Prints already running go on/);
  assert.match(view.document.body.elements[1].textContent, /Open Dutchman Print again/);
});

test("an action still in progress leaves the farm visible and allows another quit", async () => {
  const message = "An action is still in progress. Wait for its result, then quit Dutchman Print again.";
  const view = page({ ok: false, json: async () => ({ error: message }) });
  await view.node("quit-confirm").click();
  assert.equal(view.node("quit-result").textContent, message);
  assert.equal(view.node("quit-confirm").disabled, false);
  assert.equal(view.cleared(), false);
  assert.deepEqual(view.events, []);
});

test("an unreadable quit result is not retried automatically", async () => {
  const view = page(new Error("synthetic disconnect"));
  await view.node("quit-confirm").click();
  assert.equal(view.requests.length, 1);
  assert.match(view.node("quit-result").textContent, /Cannot read the quit result/);
  assert.equal(view.node("quit-confirm").disabled, false);
  assert.equal(view.cleared(), false);
});
