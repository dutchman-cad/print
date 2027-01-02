// The page in German. Run: node --test crates/dutchman-print/tests/farm_words.test.js
"use strict";
process.env.TZ = "UTC";
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const words = require("../src/farm_page/words.js");
const page = require("../src/farm_page/farm.js");

const source = path.join(__dirname, "../src");
const read = (name) => fs.readFileSync(path.join(source, name), "utf8");
const rust = (folder) =>
  fs.readdirSync(path.join(source, folder), { withFileTypes: true }).flatMap((entry) => {
    const name = path.join(folder, entry.name);
    if (entry.isDirectory()) return rust(name);
    return name.endsWith(".rs") ? [read(name)] : [];
  });
const scripts = ["farm.js", "app.js", "update.js", "printer.js"].map((name) => [name, read(`farm_page/${name}`)]);
const NOW = Date.UTC(2026, 11, 23, 14, 5, 0);
const inGerman = (run) => {
  words.use(["de-DE", "en"]);
  try {
    return run();
  } finally {
    words.use([]);
  }
};
const say = (pieces) => pieces.map((piece) => (typeof piece === "string" ? piece : piece.name)).join("");

/** Every string a script holds, without comments. Template strings keep their ${}. */
function strings(code) {
  const found = [];
  let at = 0;
  while (at < code.length) {
    const two = code.slice(at, at + 2);
    if (two === "//") at = code.indexOf("\n", at);
    else if (two === "/*") at = code.indexOf("*/", at) + 2;
    else if (two === "/^" || two === "/[") {
      // A regular expression.
      at += 1;
      while (code[at] !== "/" || code[at - 1] === "[") at += code[at] === "\\" ? 2 : 1;
      at += 1;
    } else if ("\"'`".includes(code[at])) {
      const end = code[at];
      let text = "";
      for (at += 1; code[at] !== end; at += 1) {
        if (code[at] === "\\") at += 1;
        text += code[at];
      }
      found.push(text);
      at += 1;
    } else at += 1;
    if (at <= 0) break;
  }
  return found;
}
/** Words for people: two words in a row, or one that starts like a sentence. */
const forPeople = (text) => /[A-Za-z]{2,}[.,:;!?]? +[A-Za-z(]/.test(text) || /^\W*[A-Z][a-z]+/.test(text);
// Names of products and of parts of the web, which are the same in every language.
const NAMES = new Set([
  // Made of a date and a number only.
  "${date.toLocaleDateString(locale, options)}, ${time}", "${Math.round(value)} °C",
  // Named fields of the service's messages, which are not shown, and a class.
  "Kind", "Key", "Password", "Serial", "Access code", "Certificate", "Nozzle diameter", "Profile", "printer-field wide",
  "use strict", "GET", "POST", "Content-Type", "Accept", "X-Dutchman-Print-App", "Unavailable",
  "PrusaLink", "OctoPrint", "Moonraker", "Snapmaker U1", "Snapmaker 2.0", "Snapmaker J1", "Duet", "Duet SBC",
  "Repetier-Server", "Bambu Lab", "Elegoo", "Klipper / Moonraker", "Snapmaker J1 / Artisan", "Centauri Carbon",
]);
/** The text nodes and labels of the HTML, as the page's own walk sees them. */
function texts(html) {
  return html
    // A literal can begin or end inside a tag, and hold places for other parts.
    .replace(/^[^<]*?(?:"|role)[^<]*>/, "").replace(/<[^>]*$/, "").replace(/\{[a-z]+\}/g, "")
    .replace(/<noscript>[^]*?<\/noscript>/g, "")
    .replace(/<code>[^]*?<\/code>/g, "<code></code>")
    .split(/<[^>]*>/)
    .concat([...html.matchAll(/aria-label="([^"]*)"/g)].map((found) => found[1]))
    .map((text) => text.trim().replace(/\s+/g, " "))
    .filter((text) => /[A-Za-z]{2,}/.test(text));
}
/** The HTML that farm_page.rs adds for the app, in its string literals. */
function appTexts() {
  const code = read("farm_page.rs").split("#[cfg(test)]")[0];
  const raw = [...code.matchAll(/r#"([^]*?)"#/g)].map((found) => found[1]);
  const plain = [...code.replace(/r#"[^]*?"#/g, "").matchAll(/"((?:[^"\\]|\\.)*)"/g)]
    .map((found) => found[1].replace(/\\n/g, "\n").replace(/\\"/g, '"'))
    .filter((text) => text.includes("<") || /^[A-Z][a-z]+ .*\.$/.test(text));
  return [...raw, ...plain].flatMap((html) => texts(html.replace(/\{\}/g, "0")));
}

test("every sentence of the page has German words", () => {
  const missing = [];
  for (const [name, code] of scripts) {
    for (const text of strings(code)) {
      // A message may name its field before a colon, as the service does.
      const said = text.replace(/^Nozzle diameter: /, "");
      if (forPeople(text) && !NAMES.has(text) && !words.PAGE.has(said) && !words.SERVICE.has(said)) {
        missing.push(`${name}: ${text}`);
      }
    }
  }
  const known = (text) => inGerman(() => words.PAGE.has(text) || words.service(text) !== text);
  for (const text of [...texts(read("farm_page/farm.html")), ...appTexts()]) {
    if (!known(text)) missing.push(`html: ${text}`);
  }
  assert.deepEqual(missing, []);
});

test("every German entry is used, by the page or by the service", () => {
  const used = new Set([
    ...scripts.flatMap(([, code]) => strings(code)),
    ...texts(read("farm_page/farm.html")),
    ...appTexts(),
  ]);
  assert.deepEqual([...words.PAGE.keys()].filter((text) => !used.has(text)), []);
  // Rust writes a value as {} or {name}, and may break a long text over lines.
  const said = rust("").join("\n").replace(/\\\n\s*/g, "").replace(/\{[a-z_.()]*\}/g, "{}").replace(/\s+/g, " ");
  const shape = (text) => text.replace(/\{\d\}/g, "{}");
  assert.deepEqual([...words.SERVICE.keys()].filter((text) => !said.includes(shape(text))), []);
});

test("both languages hold the same values", () => {
  const marks = (text) => (text.match(/\{\d\}/g) || []).sort().join();
  for (const [english, german] of [...words.PAGE, ...words.SERVICE]) {
    assert.equal(marks(german), marks(english), english);
    assert.ok(german.length > 0);
  }
});

test("only the browser's first language counts", () => {
  for (const [languages, lang, locale] of [
    [["de"], true, "de"],
    [["de-CH", "fr"], true, "de-CH"],
    [["DE-at"], true, "DE-at"],
    [["en-US", "de"], false, "en-US"],
    [["fr", "de"], false, "en-GB"],
    [["den"], false, "en-GB"],
    [[], false, "en"],
    [undefined, false, "en"],
    [[null], false, "en"],
  ]) {
    words.use(languages);
    assert.equal(words.isGerman(), lang, String(languages));
    assert.equal(words.locale(), locale, String(languages));
    assert.equal(words.say("Printers"), lang ? "Drucker" : "Printers");
  }
  words.use([]);
});

test("the farm reads in German, with times and counts", () => {
  inGerman(() => {
    const mini = { id: "mini", name: "MINI", state: "printing", seconds_left: 7500, controls: ["clear"] };
    assert.equal(page.stateWords("printing"), "Druckt");
    assert.equal(page.timeLeft(mini, NOW), "noch 2 h 5 min, fertig etwa 16:10");
    assert.equal(page.clock(NOW - 20 * 3600000, NOW), "gestern 18:05");
    assert.equal(page.summary([mini, { ...mini, state: "idle" }]), "2 Drucker: 1 bereit, 1 im Druck.");
    assert.equal(
      page.clearingWords({ ...mini, state: "idle", needs_clearing: true }),
      "Druckbett prüfen. Das Druckbett ansehen und dann bestätigen, dass es frei ist.",
    );
    const entry = { target: "any", kind: "prusalink", profile: "PLA", attempted: false };
    assert.equal(
      say(page.waiting(entry, [mini])),
      "Wartet auf einen passenden Drucker der Art PrusaLink mit dem Profil PLA. Keiner ist bereit und hat ein freies Druckbett.",
    );
    assert.equal(
      page.staleWords(page.problemWords(502, null), NOW - 3600000, NOW),
      "Der Dienst hat unerwartet geantwortet (502). Die Anzeige ist alt: Stand 13:05. Die Seite versucht es weiter.",
    );
    assert.equal(page.detailWords({ state: "idle", detail: "IDLE" }), "");
  });
});

test("an unknown message stays English, whole, and a name never becomes a pattern", () => {
  const evil = '<img src=x onerror=alert(1)> {0} {1} $& "';
  inGerman(() => {
    for (const message of [
      "Something new. Check the bed, then confirm it is clear.",
      "Check the bed, then confirm it is clear. And more.",
      "constructor",
      "__proto__",
      "",
      evil,
    ]) assert.equal(words.service(message), message);
    for (const odd of [undefined, null, 3]) assert.equal(words.service(odd), odd);
    const pieces = words.pieces("Waits for {0}, which is paused.", { name: evil });
    assert.deepEqual(pieces, ["Wartet auf ", { name: evil }, ". Dort pausiert ein Druck."]);
    assert.equal(words.say("Last checked {0}", evil), `Zuletzt geprüft: ${evil}`);
    assert.equal(words.say("constructor"), "constructor");
  });
});

test("the words that came with the page change in place, and code does not", () => {
  const text = (data) => ({ nodeType: 3, data });
  const element = (tagName, label, ...childNodes) => ({
    nodeType: 1, tagName, childNodes, label,
    getAttribute() { return this.label; },
    setAttribute(_, value) { this.label = value; },
  });
  const stop = element("P", null,
    text("To stop a print, use Stop on the printer,\n    in SolidCraft, or run "),
    element("CODE", null, text("Queue")),
    text(" with the printer's id (under Details)."));
  const root = element("BODY", null, element("NAV", "Parts of this page", text("Queue")), stop, text("Somebody's own words"));
  words.page(root);
  assert.equal(root.childNodes[0].label, "Teile dieser Seite");
  assert.equal(root.childNodes[0].childNodes[0].data, "Warteschlange");
  assert.equal(stop.childNodes[0].data, "Einen Druck stoppt man am Drucker, in SolidCraft oder im Terminal mit ");
  assert.equal(stop.childNodes[1].childNodes[0].data, "Queue");
  assert.equal(stop.childNodes[2].data, " und der ID des Druckers (unter Details).");
  assert.equal(root.childNodes[2].data, "Somebody's own words");
});
