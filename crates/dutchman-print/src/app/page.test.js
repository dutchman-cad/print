// Synthetic DOM and replies only. No browser or network is opened.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const test = require("node:test");
const vm = require("node:vm");
const script = fs.readFileSync(path.join(__dirname, "../farm_page/app.js"), "utf8");
const words = fs.readFileSync(path.join(__dirname, "../farm_page/words.js"), "utf8");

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
  vm.runInNewContext(`${words}\n${script}`, {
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
const printerWords = fs.readFileSync(require('node:path').join(__dirname, '../farm_page/words.js'), 'utf8');
const inputsOf = (node) => (node.children || []).flatMap(item => [item, ...inputsOf(item)]);
function printerPage(reply = {}, { languages = ['en'], answers = {}, places = [] } = {}) {
  const nodes = new Map(), requests = [], reloads = [];
  function element() {
    return { value: '', type: '', hidden: false, children: [], listeners: {},
      addEventListener(name, run) {
        const before = this.listeners[name];
        this.listeners[name] = before ? () => { before(); return run(); } : run;
      },
      append(...items) { this.children.push(...items); for (const item of items) if (item.id) nodes.set(item.id, item); },
      replaceChildren() { this.children = []; }, focus() { this.focused = true; }, remove() { this.removed = true; },
      attributes: {}, setAttribute(name, value) { this.attributes[name] = value; }, scrollIntoView() { this.seen = true; },
      get childElementCount() { return this.children.length; }, dataset: {},
    };
  }
  function node(id) { if (!nodes.has(id)) nodes.set(id, element()); return nodes.get(id); }
  const own = places.map(id => Object.assign(element(), { dataset: { printer: id } }));
  vm.runInNewContext(`${printerWords}\n${script}`, {
    document: {
      getElementById: node, createElement: element, querySelectorAll: () => own, addEventListener() {},
      documentElement: { childNodes: [] },
    },
    navigator: { languages },
    fetch: async (url, options) => {
      requests.push({ url, options });
      const answer = answers[url.split('/').pop()];
      if (answer?.error) return { ok: false, json: async () => answer };
      return { ok: true, json: async () => ({ revision: 'abc', simulated: true, can_remove_simulated: false, printers: [], ...reply, ...(options.method === 'POST' ? answer : {}) }) };
    },
    AbortSignal: { timeout() {} }, setTimeout: run => setImmediate(run), location: { reload() { reloads.push(1); } },
  });
  return { node, nodes, requests, own, reloads };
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
  // A number field would drop a comma without a word.
  assert.equal(get('nozzle_diameter').type, 'text');
  assert.equal(get('nozzle_diameter').inputMode, 'decimal');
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
const byName = (view, name) => inputsOf(view.node('printer-fields')).find(item => item.name === name);
const press = async (root, label) => {
  const found = inputsOf(root).find(item => item.textContent === label);
  await found.listeners.click();
  return found;
};
const posted = (view, path) => view.requests.filter(r => r.url === path && r.options.method === 'POST').map(r => JSON.parse(r.options.body));
const MINI = { id: 'mini', name: 'Workshop <b>', kind: 'prusalink', address: 'http://192.0.2.5', username: null, nozzle_diameter: 0.4, saved: ['api_key'] };

test('a nozzle with a comma is the same size, and an unclear one is refused at its field', async () => {
  for (const languages of [['en'], ['de-DE']]) {
    for (const [typed, sent] of [['0,4', 0.4], ['0.4', 0.4], [' 1 ', 1], ['0.25', 0.25]]) {
      const view = printerPage({ saved: false }, { languages });
      await view.node('printer-manual').listeners.click();
      byName(view, 'nozzle_diameter').value = typed;
      await press(view.node('printer-fields'), languages[0] === 'en' ? 'Save printer' : 'Drucker speichern');
      assert.equal(posted(view, '/app/printers/save')[0].nozzle_diameter, sent, typed);
    }
  }
  for (const typed of ['0,4,1', '1.000,5', '0 4', 'x', '-4', '.4', '4e1']) {
    const view = printerPage();
    await view.node('printer-manual').listeners.click();
    const size = byName(view, 'nozzle_diameter');
    size.value = typed; size.focused = false;
    await press(view.node('printer-fields'), 'Save printer');
    assert.deepEqual(posted(view, '/app/printers/save'), [], typed);
    assert.equal(size.attributes['aria-invalid'], 'true');
    assert.match(view.node('printer-nozzle_diameter-problem').textContent, /^Enter the size of the installed nozzle/);
  }
});
test('a problem is shown at its field, which gets the focus, until it is changed', async () => {
  const error = 'Name: Another printer already has this name. Choose another one.';
  const view = printerPage({}, { answers: { save: { error } } });
  await view.node('printer-manual').listeners.click();
  const name = byName(view, 'name'); name.focused = false;
  await press(view.node('printer-fields'), 'Save printer');
  const problem = view.node('printer-name-problem');
  assert.equal(problem.textContent, 'Another printer already has this name. Choose another one.');
  assert.equal(problem.hidden, false);
  assert.ok(name.focused && name.seen);
  assert.equal(name.attributes['aria-invalid'], 'true');
  assert.equal(name.attributes['aria-describedby'], 'printer-name-problem printer-name-help');
  assert.equal(view.node('printer-result').textContent, 'Look at the marked field.');
  name.listeners.input();
  assert.equal(problem.hidden, true);
  assert.equal(name.attributes['aria-invalid'], 'false');
  // Opening the form again starts without the old message.
  await view.node('printer-manual').listeners.click();
  assert.equal(view.node('printer-result').textContent, '');
});
test('the form and the messages of the service are German in a German browser', async () => {
  const message = 'Address: Nothing answered at http://192.0.2.5. Check that the printer is on, that it is in the same network as this computer, and that the address is right.';
  const view = printerPage({}, { languages: ['de-AT', 'en'], answers: { check: { message, checked: false } } });
  await view.node('printer-manual').listeners.click();
  await press(view.node('printer-fields'), 'Verbindung prüfen');
  assert.match(view.node('printer-address-problem').textContent, /^Unter http:\/\/192\.0\.2\.5 hat nichts geantwortet\./);
  assert.equal(view.node('printer-result').textContent, 'Bitte das markierte Feld ansehen.');
});
test('a saved printer is changed in the form, without its key and with its kind fixed', async () => {
  const view = printerPage({ simulated: false, printers: [MINI] }, { places: ['mini', 'other'], answers: { save: { saved: false, message: 'Nothing was changed.' } } });
  await new Promise(setImmediate);
  const [own, other] = view.own;
  assert.equal(other.children.length, 0);
  const change = await press(own, 'Change');
  assert.equal(change.attributes['aria-label'], 'Change Workshop <b>');
  assert.equal(view.node('add-printer').textContent, 'Change Workshop <b>');
  assert.equal(byName(view, 'kind').disabled, true);
  assert.equal(byName(view, 'name').value, 'Workshop <b>');
  assert.equal(byName(view, 'address').value, 'http://192.0.2.5');
  assert.equal(byName(view, 'nozzle_diameter').value, '0.4');
  assert.equal(byName(view, 'api_key').value, '');
  assert.match(view.node('printer-api_key-help').textContent, /^Saved\. Leave empty to keep it\./);
  assert.doesNotMatch(view.node('printer-password-help').textContent, /^Saved/);
  await press(view.node('printer-fields'), 'Save printer');
  const [sent] = posted(view, '/app/printers/save');
  assert.equal(sent.id, 'mini');
  assert.equal(sent.api_key, '');
  // Nothing was written, so nothing starts again.
  assert.deepEqual(posted(view, '/app/printers/restart'), []);
  // A new printer afterwards carries no id.
  await view.node('printer-manual').listeners.click();
  await press(view.node('printer-fields'), 'Save printer');
  assert.equal('id' in posted(view, '/app/printers/save')[1], false);
});
test('changing a printer hides what is for a new one, and nothing of it gets into a new one', async () => {
  const ADDING = ['printer-setup-note', 'printer-find', 'printer-manual', 'printer-found'];
  const found = { printers: [{ kind: 'octoprint', name: 'Found', address: 'http://192.0.2.9' }] };
  for (const [languages, words] of [
    [['en'], { change: 'Change', heading: 'Add your own printer', save: 'Save printer', close: 'Close' }],
    [['de-DE'], { change: 'Ändern', heading: 'Eigenen Drucker hinzufügen', save: 'Drucker speichern', close: 'Schließen' }],
  ]) {
    for (const leave of ['save', 'close', 'add']) {
      const view = printerPage({ simulated: false, printers: [MINI] }, {
        languages, places: ['mini'], answers: { find: found, save: { saved: false, message: 'Nothing was changed.' } },
      });
      await new Promise(setImmediate);
      // A search result from before must not fill the form of the saved printer.
      await view.node('printer-find').listeners.click();
      assert.equal(view.node('printer-found').children.length, 1);
      await press(view.own[0], words.change);
      for (const id of ADDING) assert.equal(view.node(id).hidden, true, `${leave}: ${id} while changing`);
      assert.equal(view.node('printer-found').children.length, 0);
      if (leave === 'add') view.node('open-setup').listeners.click();
      else await press(view.node('printer-fields'), words[leave]);
      for (const id of ADDING) assert.equal(view.node(id).hidden, false, `${leave}: ${id} afterwards`);
      assert.equal(view.node('add-printer').textContent, words.heading);
      assert.equal(view.node('printer-fields').hidden, true);
      assert.equal(view.node('printer-fields').children.length, 0);
      await view.node('printer-manual').listeners.click();
      for (const name of ['name', 'address', 'api_key', 'nozzle_diameter']) assert.equal(byName(view, name).value, '', name);
      assert.equal(byName(view, 'kind').disabled, false);
      byName(view, 'name').value = 'New';
      await press(view.node('printer-fields'), words.save);
      const sent = posted(view, '/app/printers/save').at(-1);
      assert.equal('id' in sent, false);
      assert.equal(sent.name, 'New');
    }
  }
});
test('removing asks first and names the printer, and a refusal is said on its card', async () => {
  const error = 'This printer is printing. Wait until the print has ended, then try again.';
  const view = printerPage({ simulated: false, printers: [MINI] }, { places: ['mini'], answers: { remove: { error } } });
  await new Promise(setImmediate);
  const [own] = view.own;
  const question = own.children.find(item => inputsOf(item).some(child => child.textContent === 'Yes, remove'));
  assert.equal(question.hidden, true);
  await press(own, 'Remove');
  assert.equal(question.hidden, false);
  assert.match(question.children[0].textContent, /^Remove Workshop <b>\? /);
  assert.deepEqual(posted(view, '/app/printers/remove'), []);
  await press(own, 'Keep');
  assert.equal(question.hidden, true);
  await press(own, 'Remove');
  await press(own, 'Yes, remove');
  assert.deepEqual(posted(view, '/app/printers/remove'), [{ id: 'mini', revision: 'abc' }]);
  assert.deepEqual(posted(view, '/app/printers/restart'), []);
  assert.ok(inputsOf(own).some(item => item.textContent === error && !item.hidden));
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
