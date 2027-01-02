// The form of one operation (<base-operation-form>, lib/operation-form.js) and the choice of
// people, groups and objects (<base-principal-picker>, lib/principal-search.js) against a fake api:
// the body, the Idempotency-Key, the dry run, the events, errors at fields and the protected room.
import { test } from "node:test";
import assert from "node:assert/strict";
import { fakeApi, installDom, settle, resetFocus } from "../lib/testing.js";
import { ApiError } from "../lib/api-error.js";
import { NetworkError } from "../lib/failure.js";
import {
  operationPath, parseSchema, readSchema, startValues, checkValues, operationBody, shownValues, clearedValues, errorDetail, errorField,
} from "../lib/operation-form.js";
import { principalTypes, principalName, mergeHits, candidatesPath, PRINCIPAL_TYPES } from "../lib/principal-search.js";
import * as seats from "../lib/seats.js";
import { FORM_DE } from "../lib/texts-de.js";

const A = "11111111-1111-4111-8111-111111111111", G = "22222222-2222-4222-8222-222222222222", D = "33333333-3333-4333-8333-333333333333";
const R = "44444444-4444-4444-8444-444444444444", M = "55555555-5555-4555-8555-555555555555";

const SCHEMA = [
  { name: "name", label: "Name", kind: "text", required: true },
  { name: "access", label: "Access", kind: "enum", default: "imap", options: [{ value: "imap", label: "IMAP" }, { value: "deposit", label: "Deposit" }] },
  { name: "server", label: "Server", kind: "text", hint: "host:port" },
  { name: "port", label: "Port", kind: "number" },
  { name: "password", label: "Password", kind: "secret" },
  { name: "fetch", label: "Fetch", kind: "boolean" },
  { name: "readers", label: "Readers", kind: "principals", multiple: true },
  { name: "note", label: "Note", kind: "textarea" },
];

// ---- the pure part ----
test("operationPath: both spellings of an operation; anything else throws", () => {
  assert.equal(operationPath("mail:createMailbox"), "/v1/modules/mail/ops/createMailbox");
  assert.equal(operationPath("mail/createMailbox"), "/v1/modules/mail/ops/createMailbox");
  for (const bad of ["", "mail", "mail:", ":op", "a:b:c", "a b:c", null]) assert.throws(() => operationPath(bad), TypeError, String(bad));
});

test("readSchema: fields with a name, a known kind; a ref without refType is left out", () => {
  const s = readSchema([{ name: "a", kind: "nope" }, { kind: "text" }, { name: "a", kind: "number" }, { name: "r", kind: "ref" }, { name: "o", kind: "ref", refType: "mail:Mailbox" },
    { name: "e", kind: "enum", options: ["x", { value: "y", labelKey: "k" }, { value: "" }] }, { name: "t", kind: "text", multiple: true }]);
  assert.deepEqual(s.map((f) => [f.name, f.kind]), [["a", "text"], ["o", "ref"], ["e", "enum"], ["t", "text"]]);
  assert.deepEqual(s[2].options, [{ value: "x", label: "x", labelKey: undefined }, { value: "y", label: undefined, labelKey: "k" }]);
  assert.equal(s[3].multiple, false, "only choices and picked fields take several values");
  assert.equal(parseSchema("[oops"), null);
  assert.deepEqual(parseSchema(null), []);
});

test("the body: only fields that are set, booleans always, numbers as numbers, picked fields as ids", () => {
  const s = readSchema(SCHEMA);
  const raw = { ...startValues(s, {}), name: "Info", port: "993", password: "pw", readers: [A, { id: G, label: "Sales" }] };
  assert.deepEqual(operationBody(s, raw), { name: "Info", access: "imap", port: 993, password: "pw", fetch: false, readers: [A, G] });
  assert.deepEqual(operationBody(s, { ...raw, server: "  ", note: "", readers: [] }), { name: "Info", access: "imap", port: 993, password: "pw", fetch: false });
  assert.deepEqual(operationBody(s, raw, { dryRunParam: "dryRun", dryRun: true }).dryRun, true);
  assert.deepEqual(operationBody(s, raw, { dryRunParam: "dryRun" }).dryRun, false);
  const single = readSchema([{ name: "owner", kind: "principals" }, { name: "box", kind: "ref", refType: "mail:Mailbox" }]);
  assert.deepEqual(operationBody(single, { owner: [A], box: [M] }), { owner: A, box: M }, "one id without multiple");
});

test("checkValues: required, numbers and options; values without secrets; clearing keeps nothing secret", () => {
  const s = readSchema(SCHEMA);
  const raw = startValues(s, { password: "never", port: "x" });
  assert.equal(raw.password, "", "a secret is never preset");
  assert.deepEqual(Object.keys(checkValues(s, raw)), ["name", "port"]);
  assert.deepEqual(checkValues(s, { ...raw, name: "n", port: "1,5" }), {});
  assert.ok(checkValues(s, { ...raw, name: "n", port: "", access: "pop" }).access);
  const v = shownValues(s, { ...raw, password: "pw", readers: [{ id: A }] });
  assert.equal("password" in v, false);
  assert.deepEqual(v.readers, [A]);
  assert.equal(clearedValues(s, { ...raw, name: "n", password: "pw" }, true).password, "");
  assert.equal(clearedValues(s, { ...raw, name: "n", password: "pw" }, true).name, "n");
  assert.equal(clearedValues(s, { ...raw, name: "n" }, false).name, "");
});

test("errorDetail and errorField", () => {
  const e = new ApiError(400, { error_id: "mail.bad_server", description: "unknown host", hint: "check the name", params: { field: "server" } });
  assert.deepEqual(errorDetail(e), { error: { id: "mail.bad_server", params: { field: "server" }, hint: "check the name" } });
  assert.equal(errorField(e, readSchema(SCHEMA)), "server");
  assert.equal(errorField(new ApiError(400, { params: { field: "other" } }), readSchema(SCHEMA)), null);
  assert.deepEqual(errorDetail(new NetworkError(new TypeError("x"))), { error: { id: null, params: {}, hint: null } });
});

test("principal types: person and group by default, drones by their account type; names never ids", () => {
  assert.deepEqual(principalTypes(), [{ kind: "person", type: "base:PersonAccount" }, { kind: "group", type: "base:Group" }]);
  assert.deepEqual(principalTypes(["drone", "person", "x", "drone"]).map((x) => x.type), [PRINCIPAL_TYPES.drone, PRINCIPAL_TYPES.person]);
  assert.deepEqual(principalTypes([]).map((x) => x.kind), ["person", "group"]);
  assert.equal(principalName({ id: A, displayName: "Ada" }), "Ada");
  assert.equal(principalName({ id: A }), "", "no name: not the id");
  assert.equal(principalName({ id: A, displayName: A }), "");
  assert.equal(principalName({ id: "x", displayName: "base:Group", types: ["base:Group"] }, "base:Group"), "", "a type name is no name");
  assert.deepEqual(mergeHits([[{ id: A }, { id: G }], [{ id: A }, { id: D }]]).map((x) => x.id), [A, G, D]);
  assert.equal(candidatesPath("base:Group", "ad"), "/v1/types/base%3AGroup/objects?limit=50&seats=false&q=ad&prefix=true");
  assert.equal(candidatesPath("base:Group", "ad", { search: false }), "/v1/types/base%3AGroup/objects?limit=50&seats=false");
  // the holder picker of the seats takes the same functions
  assert.equal(typeof seats.pickerCandidates, "function");
  assert.equal(typeof seats.holderPickerPath, "function");
});

// ---- the components ----
installDom();
const { extendDom, fire } = await import("./browser-fake.mjs");
extendDom();
globalThis.navigator ??= { language: "en" };
const { BaseOperationForm } = await import("../components/operation-form.js");
await import("../components/principal-picker.js");
const ui = await import("../lib/i3cm-ui.js");

const version = { body: { features: ["list-search"] } };
const persons = (q) => `/v1/types/base%3APersonAccount/objects?limit=50&seats=false&q=${q}&prefix=true`;
const groups = (q) => `/v1/types/base%3AGroup/objects?limit=50&seats=false&q=${q}&prefix=true`;
const drones = (q) => `/v1/types/base%3ADroneAccount/objects?limit=50&seats=false&q=${q}&prefix=true`;
const OP = "POST /v1/modules/mail/ops/createMailbox";

function form(routes = {}, attrs = {}, { schema = SCHEMA, prop = true } = {}) {
  const f = document.createElement("base-operation-form");
  f.setAttribute("operation", "mail:createMailbox");
  for (const [k, v] of Object.entries(attrs)) f.setAttribute(k, v);
  if (prop) f.schema = schema; else f.setAttribute("schema", JSON.stringify(schema));
  f.api = fakeApi({ "GET /v1/version": version, ...routes });
  document.connect(f);
  return f;
}
const all = (root) => root.querySelectorAll("*");
const field = (f, name) => all(f).find((e) => e.getAttribute("data-field") === name && ["input", "select", "textarea"].includes(e.localName));
const type = (input, value) => { input.value = value; fire(input, "input"); };
const posts = (f) => f.api.calls.filter((c) => c.method === "POST");
const events = (f, ...names) => { const out = []; for (const n of names) f.addEventListener(n, (ev) => out.push([n, ev.detail])); return out; };
const button = (f, label) => all(f).find((e) => e.localName === "fluent-button" && e.textContent === label);

test("the component is exported through @i3cm/ui and registered", () => {
  assert.equal(ui.BaseOperationForm, BaseOperationForm);
  assert.equal(customElements.get("base-operation-form"), BaseOperationForm);
  assert.ok(customElements.get("base-principal-picker"));
  assert.equal(ui.operationPath("a/b"), "/v1/modules/a/ops/b");
});

test("the schema from the attribute and from the property (the property goes first)", () => {
  const f = form({}, {}, { prop: false, schema: [{ name: "a", label: "A", kind: "text" }] });
  assert.deepEqual(f.schema.map((x) => x.name), ["a"]);
  assert.ok(field(f, "a"));
  f.schema = [{ name: "b", label: "B", kind: "number" }];
  assert.deepEqual(f.schema.map((x) => x.name), ["b"]);
  f.setAttribute("schema", JSON.stringify([{ name: "c", kind: "text" }]));
  f.attributeChangedCallback("schema");
  assert.deepEqual(f.schema.map((x) => x.name), ["b"], "the property stays over the attribute");
  f.schema = null;
  assert.deepEqual(f.schema.map((x) => x.name), ["c"], "without the property the attribute counts");
  const bad = document.createElement("base-operation-form");
  bad.setAttribute("schema", "[oops");
  document.connect(bad);
  assert.match(bad.textContent, /The schema of this form is not JSON\./);
});

test("fields: a label per field, required marked, the hint describes the field, the secret is a password field", () => {
  const f = form();
  const name = field(f, "name");
  assert.equal(all(f).find((e) => e.localName === "label" && e.getAttribute("for") === name.getAttribute("id"))?.textContent.trim(), "Name *");
  assert.equal(name.getAttribute("aria-required"), "true");
  const server = field(f, "server");
  assert.match(server.getAttribute("aria-describedby"), /-hint$/);
  assert.equal(field(f, "password").getAttribute("type"), "password");
  assert.equal(field(f, "fetch").getAttribute("type"), "checkbox");
  assert.equal(field(f, "access").value, "imap", "the default is preset");
  assert.ok(all(f).find((e) => e.localName === "base-principal-picker"), "principals are chosen with the picker");
});

test("sending: only fields that are set, boolean always, the headers; the secret is emptied and never in values; done", async () => {
  const f = form({ [OP]: { body: { id: M, message: "created" } } });
  const seen = events(f, "done", "failed");
  type(field(f, "name"), "Info");
  type(field(f, "password"), "s3cret");
  type(field(f, "port"), "993");
  assert.equal("password" in f.values, false, "a secret is never read back");
  assert.equal(await f.submit(), true);
  const [c] = posts(f);
  assert.equal(c.path, "/v1/modules/mail/ops/createMailbox");
  assert.deepEqual(c.body, { name: "Info", access: "imap", port: 993, password: "s3cret", fetch: false });
  assert.equal(c.headers["X-I3cm-Request"], "1");
  assert.equal(c.headers["Content-Type"], "application/json");
  assert.ok(c.headers["Idempotency-Key"]);
  assert.deepEqual(seen, [["done", { result: { id: M, message: "created" } }]]);
  assert.equal(field(f, "password").value, "", "the secret is emptied");
  assert.equal(field(f, "name").value, "", "the fields are emptied after done");
  assert.equal(f.values.access, "imap", "back to the default");
  const out = all(f).find((e) => e.localName === "base-action-result");
  assert.deepEqual(out.result, { id: M, message: "created" }, "the answer is shown");
});

test("keep: the fields keep their values after done, the secret is emptied all the same", async () => {
  const f = form({ [OP]: { body: {} } }, { keep: "" });
  type(field(f, "name"), "Info");
  type(field(f, "password"), "pw");
  await f.submit();
  assert.equal(field(f, "name").value, "Info");
  assert.equal(f.values.name, "Info");
  assert.equal(field(f, "password").value, "");
});

test("values preset the form; reset goes back to them", async () => {
  const f = form({ [`GET /v1/objects/${A}`]: { body: { id: A, displayName: "Ada" } } });
  f.values = { name: "Box", fetch: true, readers: [A], password: "ignored" };
  assert.equal(field(f, "name").value, "Box");
  assert.equal(field(f, "fetch").checked, true);
  assert.equal(field(f, "password").value, "", "a secret cannot be preset");
  await settle(); await settle();
  assert.match(all(f).find((e) => e.localName === "base-principal-picker").textContent, /Ada/, "a preset id shows its name");
  type(field(f, "name"), "Other");
  f.reset();
  assert.equal(field(f, "name").value, "Box");
  assert.deepEqual(f.values.readers, [A]);
});

test("the Idempotency-Key: new for each sending, the same for sending again after no answer", async () => {
  let fail = 0;
  const f = form({ [OP]: () => { if (fail > 0) { fail--; throw new NetworkError(new TypeError("offline")); } return { body: {} }; } }, { keep: "" });
  type(field(f, "name"), "Info");
  await f.submit();
  await f.submit();
  const [k1, k2] = posts(f).map((c) => c.headers["Idempotency-Key"]);
  assert.notEqual(k1, k2, "a new sending has a new key");
  fail = 1;
  type(field(f, "password"), "pw");
  assert.equal(await f.submit(), false);
  assert.match(f.textContent, /network failure/);
  assert.equal(field(f, "password").value, "pw", "no answer: the secret stays for the repeat");
  assert.equal(await f.submit(), true);
  const [, , k3, k4] = posts(f).map((c) => c.headers["Idempotency-Key"]);
  assert.equal(k3, k4, "the repeat after no answer has the same key");
  assert.notEqual(k3, k2);
  // a changed value after no answer is a new sending
  fail = 1;
  await f.submit();
  type(field(f, "name"), "Changed");
  await f.submit();
  const keys = posts(f).map((c) => c.headers["Idempotency-Key"]);
  assert.notEqual(keys.at(-1), keys.at(-2));
});

test("after a refusal the next sending has a new key and the secret is emptied", async () => {
  let refuse = true;
  const f = form({ [OP]: () => (refuse ? { status: 400, body: { error_id: "mail.bad", description: "no" } } : { body: {} }) });
  type(field(f, "name"), "Info");
  type(field(f, "password"), "pw");
  await f.submit();
  assert.equal(field(f, "password").value, "", "the server answered: the secret is emptied");
  refuse = false;
  await f.submit();
  const [k1, k2] = posts(f).map((c) => c.headers["Idempotency-Key"]);
  assert.notEqual(k1, k2);
});

test("both spellings of operation", async () => {
  for (const op of ["mail:createMailbox", "mail/createMailbox"]) {
    const f = form({ [OP]: { body: {} } }, { operation: op });
    type(field(f, "name"), "x");
    assert.equal(await f.submit(), true, op);
    assert.equal(posts(f)[0].path, "/v1/modules/mail/ops/createMailbox");
  }
  const f = form({}, { operation: "nonsense" });
  const seen = events(f, "failed");
  type(field(f, "name"), "x");
  assert.equal(await f.submit(), false);
  assert.equal(posts(f).length, 0);
  assert.match(f.textContent, /This form names no operation\./);
  assert.equal(seen.length, 1);
});

test("required fields stop sending: the error at the field, aria-invalid, the focus on the first", async () => {
  resetFocus();
  const f = form({ [OP]: { body: {} } }, {}, { schema: [...SCHEMA, { name: "count", label: "Count", kind: "number", required: true }] });
  type(field(f, "count"), "x");
  assert.equal(await f.submit(), false);
  assert.equal(posts(f).length, 0, "nothing is sent");
  const name = field(f, "name");
  assert.equal(name.getAttribute("aria-invalid"), "true");
  assert.match(name.getAttribute("aria-describedby"), /-err$/);
  assert.equal(document.activeElement, name, "the focus on the first field with an error");
  assert.match(f.textContent, /Fill in this field\./);
  assert.match(f.textContent, /Enter a number\./);
  type(name, "n");
  assert.equal(name.getAttribute("aria-invalid"), null, "typing ends the error of the field");
});

test("confirm asks first; no means nothing is sent", async () => {
  const f = form({ [OP]: { body: {} } }, { confirm: "Create the mailbox?" });
  const asked = [];
  f.ask = (q) => { asked.push(q); return false; };
  type(field(f, "name"), "x");
  assert.equal(await f.submit(), false);
  assert.deepEqual(asked, ["Create the mailbox?"]);
  assert.equal(posts(f).length, 0);
  f.ask = () => true;
  assert.equal(await f.submit(), true);
});

test("texts of the module: labelKey, hintKey, submit-label-key and data-confirm-label", () => {
  const mt = (k) => ({ "mail-name": "Name des Postfachs", "mail-hint": "Kurz", "mail-create": "Anlegen", "mail-ask": "Wirklich?" }[k] ?? k);
  const f = form({}, { "submit-label-key": "mail-create", "submit-label": "Create", "data-confirm-label": "mail-ask" },
    { schema: [{ name: "name", labelKey: "mail-name", label: "Name", hintKey: "mail-hint", kind: "text" }, { name: "x", labelKey: "missing", label: "X", kind: "text" }] });
  f.mt = mt;
  assert.match(f.textContent, /Name des Postfachs/);
  assert.match(f.textContent, /Kurz/);
  assert.ok(button(f, "Anlegen"));
  assert.match(f.textContent, /X/, "a key without a text shows the label");
  const g = form({}, { "submit-label": "Create" });
  assert.ok(button(g, "Create"));
  assert.ok(button(form(), "Run"), "the default label");
  assert.equal(button(form(), "Dry run"), undefined, "no dry run without dry-run-param");
});

test("the dry run: the parameter true, the answer shown, nothing emptied, no question; the real sending says false", async () => {
  const f = form({ [OP]: ({ body }) => ({ body: { wouldCreate: body.name } }) }, { "dry-run-param": "dryRun", confirm: "Sure?" });
  const seen = events(f, "done", "dry-run");
  let asked = 0;
  f.ask = () => { asked++; return true; };
  type(field(f, "name"), "Info");
  type(field(f, "password"), "pw");
  assert.ok(button(f, "Dry run"));
  assert.equal(await f.dryRun(), true);
  assert.equal(posts(f)[0].body.dryRun, true);
  assert.equal(asked, 0, "a dry run writes nothing: no question");
  assert.deepEqual(seen, [["dry-run", { result: { wouldCreate: "Info" } }]], "no done for a dry run");
  assert.match(f.textContent, /Dry run: nothing was written\./);
  assert.deepEqual(all(f).find((e) => e.localName === "base-action-result").result, { wouldCreate: "Info" });
  assert.equal(field(f, "name").value, "Info", "the fields stay after a dry run");
  assert.equal(field(f, "password").value, "pw");
  button(f, "Dry run").listeners.click[0]();
  await settle();
  assert.equal(posts(f).length, 2, "the button sends a dry run too");
  await f.submit();
  assert.equal(posts(f)[2].body.dryRun, false);
  assert.equal(seen.at(-1)[0], "done");
});

test("failed: the detail, the core's text, the hint at the field named by params.field, the focus there", async () => {
  resetFocus();
  const f = form({ [OP]: { status: 400, body: { error_id: "mail.bad_server", description: "unknown host", hint: "check the name", params: { field: "server" } } } });
  const seen = events(f, "failed", "done");
  type(field(f, "name"), "x");
  type(field(f, "server"), "nohost");
  assert.equal(await f.submit(), false);
  assert.deepEqual(seen, [["failed", { error: { id: "mail.bad_server", params: { field: "server" }, hint: "check the name" } }]]);
  const server = field(f, "server");
  assert.equal(server.getAttribute("aria-invalid"), "true");
  assert.match(server.getAttribute("aria-describedby"), /-hint .*-err$/, "hint and error describe the field");
  assert.equal(document.activeElement, server);
  assert.match(f.textContent, /mail\.bad_server: unknown host — check the name/, "the core's text above");
  assert.equal(field(f, "server").value, "nohost", "the values stay after a refusal");
});

test("room.protected: the link to the protecting room", async () => {
  const f = form({ [OP]: { status: 403, body: { error_id: "room.protected", description: "the room is write-protected", params: { room: R } } } });
  type(field(f, "name"), "x");
  await f.submit();
  const link = all(f).find((e) => e.localName === "base-protected-by");
  assert.ok(link, "the block of the protecting room");
  assert.equal(link.getAttribute("room"), R);
  const alert = all(f).find((e) => e.getAttribute("role") === "alert" && e.getAttribute("class") === "opf-alert");
  assert.equal(alert.contains(link), false, "the link is not in the live region of the refusal");
});

// ---- the picker ----
function picker(routes = {}, attrs = {}) {
  const p = document.createElement("base-principal-picker");
  for (const [k, v] of Object.entries(attrs)) p.setAttribute(k, v);
  document.connect(p);
  p.api = fakeApi({ "GET /v1/version": version, ...routes });
  return p;
}
const chipButtons = (p) => all(p).filter((e) => e.localName === "button" && e.getAttribute("class") === "of-x");
const options = (p) => all(p).filter((e) => e.getAttribute("role") === "option");

test("the picker: search in people and groups, names shown, chips, removing by key, ids", async () => {
  const p = picker({
    [persons("ad")]: { body: [{ id: A, displayName: "Ada" }, { id: D, displayName: D }] },
    [groups("ad")]: { body: [{ id: G, displayName: "Admins" }, { id: "s1", displayName: "Seat", seat: true }] },
  }, { multiple: "", label: "Readers" });
  const changes = [];
  p.addEventListener("change", (ev) => changes.push(ev.detail.value));
  const input = p.input;
  assert.equal(input.getAttribute("role"), "combobox");
  assert.equal(input.getAttribute("aria-label"), "Readers");
  const list = all(p).find((e) => e.getAttribute("role") === "listbox");
  assert.equal(input.getAttribute("aria-controls"), list.getAttribute("id"));
  const hits = await p.search("ad");
  assert.deepEqual(hits.map((x) => [x.id, x.label, x.kind]), [[A, "Ada", "person"], [D, "", "person"], [G, "Admins", "group"]], "seat groups are left out");
  assert.doesNotMatch(p.textContent, new RegExp(D), "never an id as a name");
  assert.match(p.textContent, /\(no name\)/);
  assert.equal(input.getAttribute("aria-expanded"), "true");
  assert.equal(options(p).length, 3);
  fire(options(p)[0], "keydown", { key: "Enter" });
  await p.search("ad");
  fire(options(p)[2], "click");
  assert.deepEqual(p.value, [A, G]);
  assert.deepEqual(changes, [[A], [A, G]]);
  assert.equal(chipButtons(p).length, 2);
  assert.equal(chipButtons(p)[0].getAttribute("aria-label"), "Remove Ada");
  // Delete on a chip removes it; the focus goes to the next chip
  fire(chipButtons(p)[0], "keydown", { key: "Delete" });
  assert.deepEqual(p.value, [G]);
  assert.equal(document.activeElement, chipButtons(p)[0]);
  fire(chipButtons(p)[0], "click");
  assert.deepEqual(p.value, []);
  assert.equal(document.activeElement, input, "the last chip gone: the focus on the field");
});

test("the picker: include drones; one choice without multiple; arrow keys and Escape", async () => {
  const p = picker({
    [persons("bo")]: { body: [{ id: A, displayName: "Bob" }] },
    [drones("bo")]: { body: [{ id: D, displayName: "Bot" }] },
  }, { include: "person drone" });
  const hits = await p.search("bo");
  assert.deepEqual(hits.map((x) => x.kind), ["person", "drone"]);
  assert.equal(p.api.calls.some((c) => c.path.includes("base%3AGroup")), false, "groups are not asked for");
  fire(p.input, "keydown", { key: "ArrowDown" });
  assert.equal(document.activeElement, options(p)[0]);
  fire(options(p)[0], "keydown", { key: "ArrowDown" });
  assert.equal(document.activeElement, options(p)[1]);
  fire(options(p)[1], "keydown", { key: "Escape" });
  assert.equal(document.activeElement, p.input);
  assert.equal(p.input.getAttribute("aria-expanded"), "false");
  await p.search("bo");
  p.choose(p.hits[0]);
  await p.search("bo");
  p.choose(p.hits[1]);
  assert.equal(p.value, D, "without multiple one id, the new one in place of the old");
  assert.equal(chipButtons(p).length, 1);
});

test("the picker: a server without the search slot is read without q and filtered here; too short a text asks nothing", async () => {
  const p = document.createElement("base-principal-picker");
  document.connect(p);
  p.api = fakeApi({
    "GET /v1/version": { body: { features: [] } },
    "/v1/types/base%3APersonAccount/objects?limit=50&seats=false": { body: [{ id: A, displayName: "Ada" }, { id: D, displayName: "Bob" }] },
    "/v1/types/base%3AGroup/objects?limit=50&seats=false": { body: [] },
  });
  assert.deepEqual(await p.search("a"), [], "one character is too short");
  assert.equal(p.api.calls.length, 0);
  const hits = await p.search("ad");
  assert.deepEqual(hits.map((x) => x.label), ["Ada"]);
});

test("the picker: a ref field lists objects of its type", async () => {
  const p = picker({ "/v1/types/mail%3AMailbox/objects?limit=50&seats=false&q=in&prefix=true": { body: [{ id: M, displayName: "Info" }] } }, { "ref-type": "mail:Mailbox" });
  const hits = await p.search("in");
  assert.deepEqual(hits.map((x) => [x.id, x.label, x.kind]), [[M, "Info", "object"]]);
});

test("the picker in the form: the choice goes into the body as ids", async () => {
  const f = form({ [OP]: { body: {} }, [persons("ad")]: { body: [{ id: A, displayName: "Ada" }] }, [groups("ad")]: { body: [{ id: G, displayName: "Admins" }] } });
  const p = all(f).find((e) => e.localName === "base-principal-picker");
  assert.equal(p.input.getAttribute("id"), all(f).find((e) => e.localName === "label" && e.textContent === "Readers").getAttribute("for"), "the label names the field");
  await p.search("ad");
  p.choose(p.hits[0]); await p.search("ad"); p.choose(p.hits[1]);
  assert.deepEqual(f.values.readers, [A, G]);
  type(field(f, "name"), "x");
  await f.submit();
  assert.deepEqual(posts(f)[0].body.readers, [A, G]);
  assert.deepEqual(p.value, [], "emptied after done");
});

test("German texts for every text of the form and the picker", () => {
  for (const k of ["Run", "Dry run", "Fill in this field.", "Dry run: nothing was written.", "Remove {name}", "(no name)", "Search people and groups…", "Drone"]) assert.ok(FORM_DE[k], k);
  assert.equal(FORM_DE["Dry run"], "Probelauf");
});
