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

test("the demo print is one protected request, says what happened, and refreshes the farm", async () => {
  const view = page({ ok: true, json: async () => ({}) });
  assert.equal(view.requests.length, 0);
  await view.node("demo-print").click();
  assert.equal(view.requests.length, 1);
  const { url, options } = view.requests[0];
  assert.equal(url, "/app/demo-print");
  assert.equal(options.method, "POST");
  assert.equal(options.headers["X-Dutchman-Print-App"], "quit");
  assert.equal(options.mode, "same-origin");
  assert.match(view.node("demo-result").textContent, /has started/);
  assert.deepEqual(view.events, ["dutchman-print-refresh"]);
  assert.equal(view.node("demo-print").disabled, false);
});

test("a refused or unread demo print is said and never repeated", async () => {
  const refused = page({ ok: false, json: async () => ({ error: "Not idle." }) });
  await refused.node("demo-print").click();
  assert.equal(refused.node("demo-result").textContent, "Not idle.");
  const lost = page(new Error("synthetic disconnect"));
  await lost.node("demo-print").click();
  assert.equal(lost.requests.length, 1);
  assert.match(lost.node("demo-result").textContent, /Cannot read the result/);
});

test("an unreadable quit result is not retried automatically", async () => {
  const view = page(new Error("synthetic disconnect"));
  await view.node("quit-confirm").click();
  assert.equal(view.requests.length, 1);
  assert.match(view.node("quit-result").textContent, /Cannot read the quit result/);
  assert.equal(view.node("quit-confirm").disabled, false);
  assert.equal(view.cleared(), false);
});

{
// Synthetic DOM only; no browser or network.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const test = require('node:test');
const script = fs.readFileSync(require('node:path').join(__dirname, '../farm_page/printer.js'), 'utf8');
const inputsOf = (node) => (node.children || []).flatMap(item => [item, ...inputsOf(item)]);
function printerPage(reply = {}) {
  const nodes = new Map(), requests = [];
  function element() {
    return { value: '', type: '', hidden: false, children: [], listeners: {},
      addEventListener(name, run) { this.listeners[name] = run; },
      append(...items) { this.children.push(...items); for (const item of items) if (item.id) nodes.set(item.id, item); },
      replaceChildren() { this.children = []; }, setAttribute() {}, focus() { this.focused = true; },
    };
  }
  function node(id) { if (!nodes.has(id)) nodes.set(id, element()); return nodes.get(id); }
  vm.runInNewContext(script, {
    document: { getElementById: node, createElement: element },
    fetch: async (url, options) => { requests.push({ url, options }); return { ok: true, json: async () => ({ revision: 'abc', simulated: true, can_remove_simulated: false, printers: [], ...reply }) }; },
    AbortSignal: { timeout() {} }, setTimeout, location: { reload() {} },
  });
  return { node, nodes, requests };
}
test('opening reads only local metadata and never discovers or checks', async () => {
  const view = printerPage(); await Promise.resolve();
  assert.equal(view.requests.length, 1);
  assert.equal(view.requests[0].url, '/app/printers');
});
test('manual fields match kind, secrets are passwords, removal is off with unfinished jobs', async () => {
  const view = printerPage();
  await view.node('printer-manual').listeners.click();
  const fields = view.node('printer-fields');
  const inputs = inputsOf(fields);
  const get = name => inputs.find(input => input.name === name);
  assert.equal(get('api_key').type, 'password');
  assert.equal(get('password').type, 'password');
  assert.equal(get('serial'), undefined);
  assert.equal(get('remove_simulated').checked, false);
  assert.equal(get('remove_simulated').disabled, true);
  assert.equal(get('name').focused, true);
  assert.equal(view.requests.some(r => r.options?.method === 'POST'), false);
});
test('a finished demo makes room by default, and only real printers are offered', async () => {
  const view = printerPage({ can_remove_simulated: true });
  await view.node('printer-manual').listeners.click();
  const inputs = inputsOf(view.node('printer-fields'));
  const get = name => inputs.find(input => input.name === name);
  assert.equal(get('remove_simulated').checked, true);
  assert.equal(get('remove_simulated').disabled, false);
  assert.equal(get('kind').children.some(option => option.value === 'simulated'), false);
  assert.equal(get('nozzle_diameter').step, 'any');
});
test('saving is the main button and comes first; address help fits the kind', async () => {
  const view = printerPage();
  await view.node('printer-manual').listeners.click();
  const all = () => inputsOf(view.node('printer-fields'));
  const labels = () => all().map(item => item.textContent);
  assert.ok(labels().indexOf('Save printer') < labels().indexOf('Check the connection'));
  assert.equal(all().find(item => item.textContent === 'Save printer').className, 'primary');
  assert.match(view.node('printer-address-help').textContent, /http:/);
  const kind = all().find(item => item.name === 'kind');
  kind.value = 'bambu';
  kind.listeners.change();
  assert.doesNotMatch(view.node('printer-address-help').textContent, /http/);
});
test('the section opens on a click, or by itself for news about a saved printer', async () => {
  const quiet = printerPage();
  quiet.node('printer-setup').hidden = true;
  await new Promise(setImmediate);
  assert.equal(quiet.node('printer-setup').hidden, true);
  quiet.node('open-setup').listeners.click();
  assert.equal(quiet.node('printer-setup').hidden, false);
  assert.equal(quiet.node('add-printer').focused, true);
  const news = printerPage({ message: 'Printer added.' });
  news.node('printer-setup').hidden = true;
  await new Promise(setImmediate);
  assert.equal(news.node('printer-setup').hidden, false);
});
test('discovery is an explicit protected same-origin POST', async () => {
  const view = printerPage();
  await view.node('printer-find').listeners.click();
  const request = view.requests.find(r => r.url.endsWith('/find'));
  assert.equal(request.options.method, 'POST');
  assert.equal(request.options.headers['X-Dutchman-Print-App'], 'quit');
  assert.equal(request.options.mode, 'same-origin');
  assert.equal(request.options.credentials, 'same-origin');
  assert.equal(view.node('printer-find').disabled, false);
});

}
