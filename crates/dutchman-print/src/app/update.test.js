// Synthetic DOM, storage, timers and local replies only; never opens the network.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const test = require("node:test");
const vm = require("node:vm");
const source = fs.readFileSync(path.join(__dirname, "../farm_page/update.js"), "utf8");
const words = fs.readFileSync(path.join(__dirname, "../farm_page/words.js"), "utf8");

async function page(body, storage = new Map(), saved = true) {
  const nodes = new Map();
  const events = new Map();
  const requests = [];
  let scheduled;
  const node = (id) => {
    if (!nodes.has(id)) nodes.set(id, {
      hidden: true, textContent: "", href: "",
      addEventListener(name, callback) { this[name] = callback; },
    });
    return nodes.get(id);
  };
  let reply = body;
  vm.runInNewContext(`${words}\n${source}`, {
    document: { getElementById: node, addEventListener: (name, fn) => events.set(name, fn) },
    window: { addEventListener: (name, fn) => events.set(name, fn) },
    localStorage: {
      getItem(key) { if (!storage) throw new Error("Unavailable"); return storage.get(key); },
      setItem(key, value) { if (!storage) throw new Error("Unavailable"); storage.set(key, value); },
    },
    AbortController,
    AbortSignal,
    setTimeout(fn) { scheduled = fn; return 1; },
    clearTimeout() { scheduled = null; },
    fetch: async (url, options) => {
      requests.push({ url, options });
      if (reply instanceof Error) throw reply;
      if (options.method === "POST") {
        const answer = saved ? { ...news, enabled: JSON.parse(options.body).enabled } : { error: "Not saved." };
        return { ok: saved, json: async () => answer };
      }
      return { ok: true, json: async () => reply };
    },
  });
  await new Promise(setImmediate);
  return { node, events, requests, storage, scheduled: () => scheduled,
    async refresh(body) { reply = body; await scheduled(); } };
}
const news = { enabled: true, latest: "1.2.3", last_checked: 1700000000, failed: false };

test("checked version has only a constructed release link; browser asks only the local service", async () => {
  const view = await page({ ...news, html_url: "https://hostile.invalid", body: "<script>" });
  assert.equal(view.node("update-title").textContent, "Dutchman Print 1.2.3 is available");
  assert.equal(view.node("update-link").href, "https://github.com/dutchman-cad/print/releases/tag/v1.2.3");
  assert.equal(view.node("update-news").hidden, false);
  assert.match(view.node("update-checked").textContent, /^Last checked /);
  assert.equal(view.requests.length, 1);
  assert.equal(view.requests[0].url, "/app/update");
  assert.equal(view.requests[0].options.mode, "same-origin");
});

test("the box saves the choice at once, and goes back when it was not saved", async () => {
  const view = await page(news);
  const box = view.node("update-enabled");
  assert.equal(box.checked, true);
  assert.equal(box.disabled, false);
  box.checked = false;
  await box.change();
  const { url, options } = view.requests.at(-1);
  assert.equal(url, "/app/update");
  assert.equal(options.method, "POST");
  assert.equal(options.headers["X-Dutchman-Print-App"], "quit");
  assert.equal(options.body, '{"enabled":false}');
  assert.equal(view.node("update-status").textContent, "Update checks are switched off.");
  assert.equal(view.node("update-news").hidden, true);

  const refused = await page(news, new Map(), false);
  refused.node("update-enabled").checked = false;
  await refused.node("update-enabled").change();
  assert.equal(refused.node("update-enabled").checked, true);
  assert.equal(refused.node("update-status").textContent, "Not saved.");
});

test("Not now hides just this version across visits; another version can appear", async () => {
  const view = await page(news);
  view.node("update-dismiss").click();
  assert.equal(view.node("update-news").hidden, true);
  const reopened = await page(news, view.storage);
  assert.equal(reopened.node("update-news").hidden, true);
  await reopened.refresh({ ...news, latest: "1.2.4" });
  assert.equal(reopened.node("update-news").hidden, false);
});

test("storage unavailable still shows news and allows dismissal during this visit", async () => {
  const view = await page(news, null);
  assert.equal(view.node("update-news").hidden, false);
  view.node("update-dismiss").click();
  await view.refresh(news);
  assert.equal(view.node("update-news").hidden, true);
});

test("hostile tags and response text cannot become page text or links", async () => {
  for (const latest of ["1.2.3<script>", "1.2.3/../../evil", "1.2.3\n", "01.2.3", "v1.2.3", "<img>", "9".repeat(1000)]) {
    const view = await page({ ...news, latest });
    assert.equal(view.node("update-news").hidden, true);
    assert.equal(view.node("update-title").textContent, "");
    assert.equal(view.node("update-link").href, "");
  }
});

test("About handles newest, not checked, disabled and failure quietly", async () => {
  for (const [body, message] of [
    [{ ...news, latest: null }, "This is the newest version"],
    [{ ...news, latest: null, last_checked: null }, "Waiting to check for a new version."],
    [{ enabled: false }, "Update checks are switched off."],
    [{ ...news, failed: true }, "Could not check for a new version. Print tries again by itself, and printing is not affected."],
    [new Error("synthetic disconnect"), "Could not check for a new version. Print tries again by itself, and printing is not affected."],
  ]) {
    const view = await page(body);
    assert.equal(view.node("update-status").textContent, message);
  }
});

test("quit or leaving retires the timer and any in-flight local read", async () => {
  for (const event of ["dutchman-print-quit", "pagehide"]) {
    const view = await page(news);
    assert.ok(view.scheduled());
    view.events.get(event)();
    assert.equal(view.scheduled(), null);
    assert.equal(view.requests[0].options.signal.aborted, true);
  }
});
