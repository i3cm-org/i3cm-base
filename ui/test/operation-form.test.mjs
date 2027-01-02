// The form of one operation (<base-operation-form>, lib/operation-form.js) and the choice of
// people, groups and objects (<base-principal-picker>, lib/principal-search.js) against a fake api:
// the body, the Idempotency-Key, the dry run, the events, errors at fields and the protected room.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fakeApi, installDom, settle, resetFocus } from "../lib/testing.js";
import { ApiError } from "../lib/api-error.js";
import { NetworkError } from "../lib/failure.js";
import {
  operationPath, parseSchema, readSchema, SchemaError, startValues, checkValues, operationBody, shownValues, clearedValues, errorDetail, errorField,
  parseNumber, isDate,
} from "../lib/operation-form.js";
import { principalTypes, principalName, mergeHits, candidatesPath, PRINCIPAL_TYPES } from "../lib/principal-search.js";
import * as seats from "../lib/seats.js";
import { FORM_DE } from "../lib/texts-de.js";
import { SLOT_DELAY } from "../lib/search-slot.js";
import { execFileSync } from "node:child_process";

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
  const s = readSchema([{ name: "a" }, { kind: "text" }, { name: "a", kind: "number" }, { name: "r", kind: "ref" }, { name: "o", kind: "ref", refType: "mail:Mailbox" },
    { name: "e", kind: "enum", options: ["x", { value: "y", labelKey: "k" }, { value: "" }] }, { name: "t", kind: "text", multiple: true }]);
  assert.deepEqual(s.map((f) => [f.name, f.kind]), [["a", "text"], ["o", "ref"], ["e", "enum"], ["t", "text"]]);
  assert.deepEqual(s[2].options, [{ value: "x", label: "x", labelKey: undefined }, { value: "y", label: undefined, labelKey: "k" }]);
  assert.equal(s[3].multiple, false, "only choices and picked fields take several values");
  assert.equal(parseSchema("[oops"), null);
  assert.deepEqual(parseSchema(null), []);
});

test("readSchema: an unknown kind is an error of the schema, not a text field", () => {
  assert.throws(() => readSchema([{ name: "pw", kind: "pasword" }]), SchemaError);
  assert.throws(() => readSchema([{ name: "a", kind: "text" }, { name: "b", kind: 3 }]), SchemaError);
  assert.equal(readSchema([{ name: "a" }])[0].kind, "text", "a field without kind is text");
});

test("numbers are decimal only; dates are checked, also those preset", () => {
  for (const ok of ["993", "-2", "+2", "1,5", "1.5", ".5", "1."]) assert.ok(Number.isFinite(parseNumber(ok)), ok);
  for (const bad of ["0x10", "1e3", "1_000", "1.000,5", "Infinity", "", " ", "12a", "0b1"]) assert.ok(Number.isNaN(parseNumber(bad)), bad);
  assert.equal(parseNumber(" 1,25 "), 1.25);
  const s = readSchema([{ name: "n", kind: "number" }, { name: "d", kind: "date" }]);
  assert.ok(checkValues(s, { n: "0x10", d: "" }).n, "hex is no number here");
  assert.ok(checkValues(s, { n: "1e3", d: "" }).n, "no exponent");
  for (const bad of ["2026-02-30", "26-1-1", "2026-1-01", "tomorrow", "2026-12-31T00:00"]) assert.ok(checkValues(s, startValues(s, { d: bad })).d, bad);
  assert.deepEqual(checkValues(s, startValues(s, { n: "7", d: "2028-02-29" })), {});
  assert.equal(isDate("2027-02-29"), false);
  assert.deepEqual(operationBody(s, { n: "1,5", d: "2026-12-31" }), { n: 1.5, d: "2026-12-31" });
});

test("the dry-run parameter: always true in a dry run, over a field of that name too; else the field's value or false", () => {
  const s = readSchema([{ name: "dryRun", kind: "boolean" }]);
  assert.equal(operationBody(s, { dryRun: false }, { dryRunParam: "dryRun", dryRun: true }).dryRun, true);
  assert.equal(operationBody(s, { dryRun: false }, { dryRunParam: "dryRun" }).dryRun, false);
  assert.equal(operationBody(s, { dryRun: true }, { dryRunParam: "dryRun" }).dryRun, true, "the field's value counts");
  const t = readSchema([{ name: "dryRun", kind: "text" }]);
  assert.deepEqual(operationBody(t, { dryRun: "" }, { dryRunParam: "dryRun", dryRun: true }), { dryRun: true });
  assert.deepEqual(operationBody(t, { dryRun: "" }, { dryRunParam: "dryRun" }), {}, "a field not set is not sent");
  assert.deepEqual(operationBody([], {}, { dryRunParam: "dryRun" }), { dryRun: false });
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
  assert.equal(clearedValues(s, { ...raw, name: "n" }, false, { name: "Box" }).name, "Box", "back to the values set last");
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
// as in a browser: an element put into a connected tree is connected (connectedCallback), with all
// it holds; the form does not connect its pickers itself
{
  const E = HTMLElement.prototype, append = E.append;
  E.append = function (...kids) {
    append.apply(this, kids);
    if (!this.isConnected) return;
    for (const k of kids) if (k instanceof HTMLElement) for (const x of [k, ...k.querySelectorAll("*")]) x.connectedCallback?.();
  };
}
// as in a browser: an element taken out of the tree takes the focus with it, and the elements
// around hear a focusout (the worst case: a browser may also say nothing)
{
  const E = HTMLElement.prototype, replace = E.replaceChildren;
  const lose = (parent, gone) => {
    const a = document.activeElement;
    if (!a || !gone.some((g) => g === a || g.contains?.(a))) return;
    document.activeElement = document.body;
    for (let x = parent; x; x = x.parentNode) for (const f of [...(x.listeners?.focusout ?? [])]) f({ type: "focusout", target: a, relatedTarget: null });
  };
  E.replaceChildren = function (...kids) {
    const old = this.children.filter((c) => c instanceof HTMLElement);
    replace.apply(this, kids);
    lose(this, old);
  };
  E.remove = function () {
    const p = this.parentNode;
    if (!p) return;
    p.children = p.children.filter((c) => c !== this);
    this.parentNode = null;
    lose(p, [this]);
  };
}
const deferred = () => { let resolve; const promise = new Promise((r) => { resolve = r; }); return { promise, resolve }; };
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
// the orders sent (not the batch reads that name the hits of a search)
const posts = (f) => f.api.calls.filter((c) => c.method === "POST" && c.path !== "/v1/objects/batch");
const events = (f, ...names) => { const out = []; for (const n of names) f.addEventListener(n, (ev) => out.push([n, ev.detail])); return out; };
const button = (f, label) => all(f).find((e) => e.localName === "fluent-button" && e.textContent === label);
const resultView = (f) => all(f).find((e) => e.localName === "base-action-result");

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
  assert.deepEqual(out.result.raw, { id: M, message: "created" }, "the answer is shown");
  assert.match(out.textContent, /created/, "by <base-action-result>, which the form loads itself");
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

test("the Idempotency-Key: idempotency.in_progress keeps the key and the secret for the repeat; another refusal does not", async () => {
  let refuse = null;
  const f = form({ [OP]: () => { if (refuse) { const id = refuse; refuse = null; throw new ApiError(409, { error_id: id }); } return { body: {} }; } }, { keep: "" });
  type(field(f, "name"), "Info");
  type(field(f, "password"), "pw");
  refuse = "idempotency.in_progress";
  assert.equal(await f.submit(), false);
  assert.equal(field(f, "password").value, "pw", "still running: the secret stays for the repeat");
  assert.equal(await f.submit(), true);
  const [k1, k2] = posts(f).map((c) => c.headers["Idempotency-Key"]);
  assert.equal(k1, k2, "the repeat after idempotency.in_progress has the same key");
  type(field(f, "name"), "Info");
  type(field(f, "password"), "pw");
  refuse = "idempotency.conflict";
  assert.equal(await f.submit(), false);
  assert.equal(field(f, "password").value, "", "another refusal empties the secret");
  type(field(f, "password"), "pw");
  await f.submit();
  const [, , k3, k4] = posts(f).map((c) => c.headers["Idempotency-Key"]);
  assert.notEqual(k3, k4, "after another refusal the next sending is a new one");
});

test("the Idempotency-Key: a gateway's 502, 503 or 504 keeps it; a dry run still running keeps its own; changed values take a new one", async () => {
  let answer = null;
  const f = form({ [OP]: () => { if (answer) { const a = answer; answer = null; throw new ApiError(a.status, a.body ?? {}); } return { body: {} }; } }, { keep: "", "dry-run-param": "dryRun" });
  type(field(f, "name"), "Info");
  type(field(f, "password"), "pw");
  for (const status of [502, 503, 504]) {
    answer = { status };
    assert.equal(await f.submit(), false);
    assert.equal(field(f, "password").value, "pw", `${status}: the secret stays for the repeat`);
  }
  assert.equal(await f.submit(), true);
  const keys = posts(f).map((c) => c.headers["Idempotency-Key"]);
  assert.equal(new Set(keys).size, 1, "the repeats after 502, 503 and 504 have the same key");
  type(field(f, "name"), "Info");
  type(field(f, "password"), "pw");
  answer = { status: 503, body: { error_id: "tenant.syncing" } };
  await f.submit();
  assert.equal(field(f, "password").value, "", "a 503 the server names is a refusal");
  // a dry run still running keeps its own key; the real sending is not touched
  type(field(f, "password"), "pw");
  answer = { status: 409, body: { error_id: "idempotency.in_progress" } };
  assert.equal(await f.dryRun(), false);
  await f.dryRun();
  const dry = posts(f).slice(-2).map((c) => c.headers["Idempotency-Key"]);
  assert.equal(dry[0], dry[1], "the dry run repeats with its own key");
  // still running, then changed values: a new sending
  answer = { status: 409, body: { error_id: "idempotency.in_progress" } };
  await f.submit();
  type(field(f, "name"), "Changed");
  await f.submit();
  const last = posts(f).slice(-2).map((c) => c.headers["Idempotency-Key"]);
  assert.notEqual(last[0], last[1], "changed values take a new key");
  assert.ok(!dry.includes(last[0]), "a real sending never takes the key of a dry run");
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
  assert.deepEqual(all(f).find((e) => e.localName === "base-action-result").result.raw, { wouldCreate: "Info" });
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
  p.choose((await p.search("bo"))[0]);
  p.choose((await p.search("bo"))[1]);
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
  p.choose((await p.search("ad"))[0]); p.choose((await p.search("ad"))[1]);
  assert.deepEqual(f.values.readers, [A, G]);
  type(field(f, "name"), "x");
  await f.submit();
  assert.deepEqual(posts(f)[0].body.readers, [A, G]);
  assert.deepEqual(p.value, [], "emptied after done");
});

test("German texts for every text of the form and the picker", () => {
  for (const k of ["Run", "Dry run", "Fill in this field.", "Dry run: nothing was written.", "Remove {name}", "(no name)", "(not readable)", "Search people and groups…", "Drone", "Person", "Group", "Object"]) assert.ok(FORM_DE[k], k);
  assert.equal(FORM_DE["Dry run"], "Probelauf");
  // every text the two building blocks ask the frame's texts for
  const src = ["operation-form", "principal-picker"].map((f) => readFileSync(new URL(`../components/${f}.js`, import.meta.url), "utf8")).join("\n")
    + readFileSync(new URL("../lib/operation-form.js", import.meta.url), "utf8");
  const keys = new Set();
  for (const [, args] of src.matchAll(/\bT\(([^()]*)\)/g)) for (const [, k] of args.matchAll(/"((?:[^"\\]|\\.)+)"/g)) keys.add(k);
  assert.ok(keys.size >= 15, `found ${keys.size} texts`);
  const de = readFileSync(new URL("../frame.js", import.meta.url), "utf8") + readFileSync(new URL("../lib/texts-de.js", import.meta.url), "utf8");
  assert.deepEqual([...keys].filter((k) => !de.includes(`"${k}": "`)), []);
});

// ---- dry run, reset, events, live regions ----
test("the dry run sends its parameter true also when the schema has a field of that name", async () => {
  const f = form({ [OP]: { body: {} } }, { "dry-run-param": "dryRun" }, { schema: [{ name: "name", kind: "text" }, { name: "dryRun", label: "Only check", kind: "boolean" }] });
  assert.equal(await f.dryRun(), true);
  assert.equal(posts(f)[0].body.dryRun, true, "the dry run overrides the field");
  await f.submit();
  assert.equal(posts(f)[1].body.dryRun, false, "the normal button: the field's value");
  f.values = { dryRun: true };
  await f.submit();
  assert.equal(posts(f)[2].body.dryRun, true);
});

test("after done without keep the form goes back to the values set last and the defaults; reset does the same", async () => {
  const f = form({ [OP]: { body: {} }, [`GET /v1/objects/${A}`]: { body: { id: A, displayName: "Ada" } } });
  f.values = { name: "Box", readers: [A] };
  type(field(f, "name"), "Other");
  type(field(f, "port"), "1");
  assert.equal(await f.submit(), true);
  assert.equal(field(f, "name").value, "Box", "the preset stays");
  assert.equal(field(f, "port").value, "");
  assert.equal(f.values.access, "imap", "the default");
  assert.deepEqual(f.values.readers, [A]);
  type(field(f, "name"), "Again");
  f.reset();
  assert.equal(field(f, "name").value, "Box");
});

test("Open in the answer goes where the property open says, the download through save", async () => {
  const f = form({ [OP]: { body: { open: M } } });
  const opened = [];
  f.open = (id) => opened.push(id);
  const saver = () => true;
  f.save = saver;
  type(field(f, "name"), "x");
  await f.submit();
  const view = resultView(f);
  assert.equal(view.save, saver);
  let stopped = false;
  for (const h of view.listeners.open ?? []) h({ type: "open", detail: M, stopPropagation() { stopped = true; } });
  assert.deepEqual(opened, [M]);
  assert.ok(stopped, "handled here: it does not bubble on");
});

test("ask may answer with a Promise; nothing else is sent while it is open", async () => {
  const f = form({ [OP]: { body: {} } }, { confirm: "Sure?" });
  type(field(f, "name"), "x");
  f.ask = async () => { await settle(); return false; };
  assert.equal(await f.submit(), false);
  assert.equal(posts(f).length, 0, "an async no sends nothing");
  let answer;
  f.ask = () => new Promise((r) => { answer = r; });
  const first = f.submit();
  assert.equal(await f.submit(), false, "a second sending while the question is open");
  answer(true);
  assert.equal(await first, true);
  assert.equal(posts(f).length, 1);
});

test("without api submit fails with form.no_api; connected without api the form asks the frame", async () => {
  const f = form();
  f.api = null;
  const seen = events(f, "failed");
  type(field(f, "name"), "x");
  assert.equal(await f.submit(), false);
  assert.equal(seen[0]?.[1].error.id, "form.no_api");
  assert.match(f.textContent, /This form is not connected to the server\./);
  const g = document.createElement("base-operation-form");
  g.setAttribute("operation", "mail:createMailbox");
  g.schema = [{ name: "name", kind: "text" }];
  const asked = [];
  g.addEventListener("i3cm-operation-form", (ev) => { asked.push(ev); g.api = fakeApi({ [OP]: { body: {} } }); g.t = (s) => s; });
  document.connect(g);
  assert.equal(asked.length, 1);
  assert.ok(asked[0].bubbles && asked[0].composed, "the request reaches the frame's listener on the document");
  type(field(g, "name"), "x");
  assert.equal(await g.submit(), true);
  const h = document.createElement("base-operation-form");
  h.api = fakeApi({});
  const none = [];
  h.addEventListener("i3cm-operation-form", (ev) => none.push(ev));
  document.connect(h);
  assert.equal(none.length, 0, "a form with api asks nothing");
});

test("a refused dry run keeps the secret and says dryRun in failed", async () => {
  const f = form({ [OP]: { status: 400, body: { error_id: "mail.bad", description: "no" } } }, { "dry-run-param": "dryRun" });
  const seen = events(f, "failed");
  type(field(f, "name"), "x");
  type(field(f, "password"), "pw");
  assert.equal(await f.dryRun(), false);
  assert.equal(field(f, "password").value, "pw", "a dry run does not empty the secret");
  assert.deepEqual(seen, [["failed", { error: { id: "mail.bad", params: {}, hint: null }, dryRun: true }]]);
  await f.submit();
  assert.equal(field(f, "password").value, "", "a refused real sending empties it");
  assert.equal(seen.at(-1)[1].dryRun, undefined);
});

test("a dry run between a request without answer and its repeat keeps the key of the repeat", async () => {
  let fail = 1;
  const f = form({ [OP]: ({ body }) => { if (!body.dryRun && fail > 0) { fail--; throw new NetworkError(new TypeError("offline")); } return { body: {} }; } }, { "dry-run-param": "dryRun" });
  type(field(f, "name"), "x");
  assert.equal(await f.submit(), false);
  assert.equal(await f.dryRun(), true);
  assert.equal(await f.submit(), true);
  const [k1, k2, k3] = posts(f).map((c) => c.headers["Idempotency-Key"]);
  assert.equal(k3, k1, "the repeat has the key of the request without answer");
  assert.notEqual(k2, k1, "the dry run has a key of its own");
});

test("the form: onsubmit sends; the busy lock stops a second sending", async () => {
  const d = deferred();
  const f = form({ [OP]: () => d.promise });
  type(field(f, "name"), "x");
  const ev = fire(all(f).find((e) => e.localName === "form"), "submit");
  assert.ok(ev.defaultPrevented, "the browser does not send the form itself");
  await settle();
  assert.equal(posts(f).length, 1, "onsubmit calls submit()");
  assert.equal(all(f).find((e) => e.localName === "form").getAttribute("aria-busy"), "true");
  assert.equal(await f.submit(), false, "busy: no second sending");
  assert.equal(posts(f).length, 1);
  d.resolve({ body: {} });
  await settle(); await settle();
  assert.equal(all(f).find((e) => e.localName === "form").getAttribute("aria-busy"), "false");
});

test("events bubble and are composed: done, failed, dry-run; the picker's change bubbles", async () => {
  let refuse = false;
  const f = form({ [OP]: ({ body }) => (refuse ? { status: 400, body: { error_id: "x.y" } } : { body: { ok: body.dryRun } }) }, { "dry-run-param": "dryRun", keep: "" });
  const flags = [];
  for (const n of ["done", "failed", "dry-run"]) f.addEventListener(n, (ev) => flags.push([n, ev.bubbles, ev.composed]));
  type(field(f, "name"), "x");
  await f.submit(); await f.dryRun(); refuse = true; await f.submit();
  assert.deepEqual(flags, [["done", true, true], ["dry-run", true, true], ["failed", true, true]]);
  const p = picker({ [persons("ad")]: { body: [{ id: A, displayName: "Ada" }] }, [groups("ad")]: { body: [] } });
  const changes = [];
  p.addEventListener("change", (ev) => changes.push(ev.bubbles));
  p.choose((await p.search("ad"))[0]);
  assert.deepEqual(changes, [true]);
});

test("an unknown kind: the schema's message instead of fields, nothing sent", async () => {
  const f = form({ [OP]: { body: {} } }, {}, { schema: [{ name: "name", kind: "text" }, { name: "pw", label: "Password", kind: "pasword" }] });
  const seen = events(f, "failed");
  assert.equal(all(f).filter((e) => ["input", "textarea", "select"].includes(e.localName)).length, 0, "no field at all, so no open password");
  assert.match(f.textContent, /The schema of this form names an unknown kind of field\./);
  assert.equal(all(f).find((e) => e.getAttribute("class") === "of-bar").hasAttribute("hidden"), true, "no button to send");
  assert.equal(await f.submit(), false);
  assert.equal(posts(f).length, 0);
  assert.equal(seen[0][1].error.id, "form.bad_schema");
  f.schema = [{ name: "name", kind: "text" }];
  assert.doesNotMatch(f.textContent, /unknown kind/, "a good schema ends the message");
  assert.ok(field(f, "name"));
});

test("messages are not announced again when nothing changed; no live region inside another", async () => {
  const f = form({ [OP]: { status: 400, body: { error_id: "mail.bad_server", description: "unknown host", params: { field: "server" } } } });
  type(field(f, "name"), "x");
  type(field(f, "server"), "nohost");
  await f.submit();
  const alert = all(f).find((e) => e.getAttribute("class") === "opf-alert");
  const shown = alert.children[0];
  assert.match(shown.textContent, /unknown host/);
  type(field(f, "server"), "other");
  assert.equal(field(f, "server").getAttribute("aria-invalid"), null, "the form was drawn again");
  assert.equal(alert.children[0], shown, "the alert keeps its message element");
  const out = all(f).find((e) => e.getAttribute("class") === "opf-out");
  assert.equal(out.getAttribute("role"), null);
  const view = resultView(f);
  for (let x = view.parentNode; x && x !== f; x = x.parentNode) assert.ok(!["status", "alert"].includes(x.getAttribute("role")), "the answer's live region is not inside another");
  // the picker's alert too
  const p = picker({ [persons("ad")]: { status: 500, body: { error_id: "boom", description: "down" } }, [groups("ad")]: { body: [] } });
  await p.search("ad");
  const pa = all(p).find((e) => e.getAttribute("role") === "alert");
  const msg = pa.children[0];
  assert.match(msg.textContent, /down/);
  p.invalid = true;
  assert.equal(pa.children[0], msg, "rendering again keeps the message");
});

test("no test hooks in the product code", () => {
  const src = readFileSync(new URL("../components/operation-form.js", import.meta.url), "utf8");
  assert.doesNotMatch(src, /document\??\.connect/);
  assert.doesNotMatch(src, /\.textContent = /);
});

test("field ids are unique: a.b and a_b do not meet", () => {
  const f = form({}, {}, { schema: [{ name: "a.b", kind: "text" }, { name: "a_b", kind: "text" }] });
  const ids = [field(f, "a.b"), field(f, "a_b")].map((x) => x.getAttribute("id"));
  assert.notEqual(ids[0], ids[1]);
});

test("the picker: a late answer after close, choose or clear does not open the list again", async () => {
  for (const act of ["close", "choose", "clear"]) {
    const d = deferred();
    const p = picker({ [persons("ad")]: () => d.promise, [groups("ad")]: { body: [] } });
    const pending = p.search("ad");
    if (act === "choose") p.choose({ id: G, label: "Admins" }); else p[act]();
    d.resolve({ body: [{ id: A, displayName: "Ada" }] });
    assert.equal(await pending, null, act);
    assert.equal(p.input.getAttribute("aria-expanded"), "false", act);
    assert.equal(options(p).length, 0, act);
  }
});

test("the picker: stale hits are dropped; aria-expanded false for an empty list", async () => {
  const d = deferred();
  const p = picker({
    [persons("ad")]: () => d.promise, [groups("ad")]: { body: [] },
    [persons("bo")]: { body: [{ id: D, displayName: "Bob" }] }, [groups("bo")]: { body: [] },
    [persons("zz")]: { body: [] }, [groups("zz")]: { body: [] },
  });
  const first = p.search("ad");
  const second = await p.search("bo");
  d.resolve({ body: [{ id: A, displayName: "Ada" }] });
  assert.equal(await first, null, "the older search is overtaken");
  assert.deepEqual(second.map((x) => x.label), ["Bob"]);
  assert.deepEqual(options(p).map((o) => o.textContent.replace(/^.*: /, "").trim()), ["Bob"], "the list shows the newer hits");
  await p.search("zz");
  assert.equal(p.input.getAttribute("aria-expanded"), "false", "no hits: not expanded");
  assert.equal(all(p).find((e) => e.getAttribute("role") === "listbox").hidden, true);
  assert.match(p.textContent, /No hits for “zz”/);
});

test("the picker: the list closes when the focus leaves it; Enter never sends; the field's change stays inside", async () => {
  const p = picker({ [persons("ad")]: { body: [{ id: A, displayName: "Ada" }] }, [groups("ad")]: { body: [{ id: G, displayName: "Admins" }] } });
  await p.search("ad");
  fire(p, "focusout", { relatedTarget: options(p)[0] });
  assert.equal(p.input.getAttribute("aria-expanded"), "true", "the focus on a hit: still open");
  fire(p, "focusout", { relatedTarget: null });
  assert.equal(p.input.getAttribute("aria-expanded"), "false", "the focus left the picker");
  let ev = fire(p.input, "keydown", { key: "Enter" });
  assert.ok(ev.defaultPrevented, "Enter with the list closed: the form is not sent");
  assert.equal(p.value, null, "and nothing chosen");
  await p.search("ad");
  assert.equal(p.input.getAttribute("aria-activedescendant"), options(p)[0].getAttribute("id"));
  ev = fire(p.input, "keydown", { key: "Enter" });
  assert.ok(ev.defaultPrevented);
  assert.equal(p.value, A, "Enter with the list open chooses the active hit");
  let stopped = false;
  fire(p.input, "change", { stopPropagation() { stopped = true; } });
  assert.ok(stopped, "the text field's change does not leave the picker");
});

test("the picker: chosen without internals; value without doubles; an unreadable id is never shown", async () => {
  const p = picker({ [`GET /v1/objects/${A}`]: { body: { id: A, displayName: "Ada" } }, [`GET /v1/objects/${D}`]: { body: { id: D, displayName: D } } }, { multiple: "" });
  p.value = [A, { id: A, label: "Ada" }, G, "", null, D];
  assert.deepEqual(p.value, [A, G, D], "each id once");
  assert.deepEqual(Object.keys(p.chosen[0]), ["id", "label", "kind"], "while its name is read");
  await settle(); await settle();
  for (const x of p.chosen) assert.deepEqual(Object.keys(x), ["id", "label", "kind"]);
  assert.deepEqual(p.chosen.map((x) => x.label), ["Ada", null, null]);
  assert.match(p.textContent, /Ada/);
  assert.match(p.textContent, /\(not readable\)/, "G cannot be read");
  assert.match(p.textContent, /\(no name\)/, "D has only its id as a name");
  for (const id of [G, D]) assert.doesNotMatch(p.textContent, new RegExp(id), "never the id");
  assert.ok(chipButtons(p).every((b) => !b.getAttribute("aria-label").includes(G) && !b.getAttribute("aria-label").includes(D)));
  const one = picker({});
  one.value = [A, G];
  assert.equal(one.value, A, "one id without multiple");
});

test("the form keeps the chosen entries with their names: built anew, no (not readable)", async () => {
  const f = form({ [persons("ad")]: { body: [{ id: A, displayName: "Ada" }] }, [groups("ad")]: { body: [] } });
  const p = all(f).find((e) => e.localName === "base-principal-picker");
  p.choose((await p.search("ad"))[0]);
  f.mt = (k) => k;
  const p2 = all(f).find((e) => e.localName === "base-principal-picker");
  assert.notEqual(p2, p, "the form was built anew");
  await settle(); await settle();
  assert.match(p2.textContent, /Ada/);
  assert.doesNotMatch(p2.textContent, /not readable/);
  assert.equal(f.api.calls.some((c) => c.method === "GET" && c.path.startsWith("/v1/objects/")), false, "the name was not read again");
  assert.deepEqual(f.values.readers, [A]);
});

// ---- focus, stale hits, wiring ----
const listbox = (p) => all(p).find((e) => e.getAttribute("role") === "listbox");
const countRenders = (p) => { const draw = p.render.bind(p); const n = { count: 0 }; p.render = () => { n.count++; draw(); }; return n; };

test("the picker: the focus leaving drops a search waiting or on its way, the list open or not", async () => {
  // on its way, the list not open yet
  const d = deferred();
  const p = picker({ [persons("ad")]: () => d.promise, [groups("ad")]: { body: [] } });
  const pending = p.search("ad");
  fire(p, "focusout", { relatedTarget: null });
  d.resolve({ body: [{ id: A, displayName: "Ada" }] });
  assert.equal(await pending, null, "the late answer is dropped");
  assert.equal(p.input.getAttribute("aria-expanded"), "false");
  assert.equal(options(p).length, 0);
  // on its way, the list open with older hits
  const d2 = deferred();
  const q = picker({ [persons("ad")]: { body: [{ id: A, displayName: "Ada" }] }, [groups("ad")]: { body: [] }, [persons("adm")]: () => d2.promise, [groups("adm")]: { body: [] } });
  await q.search("ad");
  const later = q.search("adm");
  fire(q, "focusout", { relatedTarget: null });
  d2.resolve({ body: [{ id: D, displayName: "Admiral" }] });
  assert.equal(await later, null);
  assert.equal(q.input.getAttribute("aria-expanded"), "false");
  // waiting: typed, the pause not over
  const w = picker({ [persons("ad")]: { body: [{ id: A, displayName: "Ada" }] }, [groups("ad")]: { body: [] } });
  type(w.input, "ad");
  fire(w, "focusout", { relatedTarget: null });
  await new Promise((r) => setTimeout(r, SLOT_DELAY + 30));
  assert.equal(w.api.calls.filter((c) => c.path.includes("/objects?")).length, 0, "nothing asked after the focus left");
  assert.equal(w.input.getAttribute("aria-expanded"), "false");
});

test("the picker: typed on, the hits shown are stale until the next answer: no active option, Enter chooses nothing", async () => {
  const d = deferred();
  const p = picker({ [persons("ad")]: { body: [{ id: A, displayName: "Ada" }] }, [groups("ad")]: { body: [] }, [persons("adm")]: () => d.promise, [groups("adm")]: { body: [] } });
  await p.search("ad");
  assert.ok(p.input.getAttribute("aria-activedescendant"));
  type(p.input, "adm");
  assert.equal(p.input.getAttribute("aria-activedescendant"), null, "no active option while stale");
  assert.equal(listbox(p).hidden, false, "the list stays visible");
  assert.equal(listbox(p).getAttribute("aria-busy"), "true", "and is dimmed");
  const ev = fire(p.input, "keydown", { key: "Enter" });
  assert.ok(ev.defaultPrevented, "Enter still does not send a form");
  assert.equal(p.value, null, "Enter chooses nothing while stale");
  resetFocus();
  fire(p.input, "keydown", { key: "ArrowDown" });
  assert.notEqual(document.activeElement, options(p)[0], "no way into a stale list");
  const s = p.search("adm");
  d.resolve({ body: [{ id: D, displayName: "Admiral" }] });
  await s;
  assert.equal(listbox(p).getAttribute("aria-busy"), null);
  assert.equal(p.input.getAttribute("aria-activedescendant"), options(p)[0].getAttribute("id"));
  fire(p.input, "keydown", { key: "Enter" });
  assert.equal(p.value, D, "the fresh hit is chosen");
});

test("the picker: drawing again keeps a focused hit or chip button; the focus goes to the same entry or the field", async () => {
  let answer = [{ id: A, displayName: "Ada" }, { id: G, displayName: "Adm" }];
  const p = picker({ [persons("ad")]: () => ({ body: answer }), [groups("ad")]: { body: [] } }, { multiple: "" });
  await p.search("ad");
  fire(p.input, "keydown", { key: "ArrowDown" });
  const first = options(p)[0];
  assert.equal(document.activeElement, first);
  // the same hits again (and one more): the option stays, with the focus
  answer = [{ id: A, displayName: "Ada" }, { id: G, displayName: "Adm" }, { id: D, displayName: "Adx" }];
  await p.search("ad");
  assert.equal(options(p)[0], first, "the option of the same hit is kept");
  assert.equal(document.activeElement, first, "and keeps the focus");
  // the hits in another order: moved, the focus goes back to the same entry; the focusout while
  // moving neither closes the list nor draws again
  fire(first, "keydown", { key: "ArrowDown" });
  const adm = options(p)[1];
  assert.equal(document.activeElement, adm);
  answer = [{ id: G, displayName: "Adm" }, { id: A, displayName: "Ada" }];
  const pending = p.search("ad");
  const n = countRenders(p);
  await pending;
  assert.equal(n.count, 1, "one drawing for the answer, none from the focusout");
  assert.equal(p.input.getAttribute("aria-expanded"), "true", "the list is still open");
  assert.equal(document.activeElement, adm, "the focus on the same entry");
  // the focused hit is gone from the list: the focus goes back into the field
  answer = [{ id: A, displayName: "Ada" }];
  await p.search("ad");
  assert.equal(document.activeElement, p.input);
  // a chip's button keeps the focus when the picker is drawn again
  p.value = [A, G];
  const btn = chipButtons(p)[1];
  btn.focus();
  p.invalid = true; p.describedBy = "x"; p.t = (s) => `${s}!`;
  assert.equal(chipButtons(p)[1], btn, "the chip is kept");
  assert.equal(document.activeElement, btn, "its button keeps the focus");
});

test("the picker: aria-multiselectable follows multiple; the form draws a picker only for what changed", async () => {
  const p = picker({});
  p.multiple = true; p.render();
  assert.equal(listbox(p).getAttribute("aria-multiselectable"), "true");
  p.multiple = false; p.render();
  assert.equal(listbox(p).getAttribute("aria-multiselectable"), null, "removed again");
  const f = form({}, {}, { schema: [{ name: "name", kind: "text", required: true }, { name: "readers", kind: "principals", multiple: true }] });
  const inForm = all(f).find((e) => e.localName === "base-principal-picker");
  const n = countRenders(inForm);
  assert.equal(await f.submit(), false, "the required field stops it");
  assert.equal(n.count, 0, "nothing of the picker changed: not drawn");
  p.invalid = true;
  const m = countRenders(p);
  p.invalid = true; p.describedBy = null; p.disabled = false;
  assert.equal(m.count, 0, "setting the same draws nothing");
});

test("the picker: entries without a name keep their text by id; the same ids set again read nothing", async () => {
  const p = picker({ [`GET /v1/objects/${D}`]: { body: { id: D, displayName: D } } }, { multiple: "" });
  const reads = () => p.api.calls.filter((c) => c.path.startsWith("/v1/objects/")).length;
  p.value = [D, G];
  await settle(); await settle();
  assert.equal(reads(), 2);
  assert.match(p.textContent, /\(no name\)/);
  assert.match(p.textContent, /\(not readable\)/);
  // new entries with the same ids (as the form puts its values in again)
  p.value = [{ id: D }, G];
  await settle(); await settle();
  assert.equal(reads(), 2, "nothing read again");
  assert.match(p.textContent, /\(no name\)/);
  assert.match(p.textContent, /\(not readable\)/);
  assert.doesNotMatch(p.textContent, /…/);
  // set anew while the names are read: read once
  const q = picker({ [`GET /v1/objects/${A}`]: { body: { id: A, displayName: "Ada" } } });
  q.value = A; q.value = A;
  await settle(); await settle();
  assert.equal(q.api.calls.filter((c) => c.path === `/v1/objects/${A}`).length, 1);
  assert.match(q.textContent, /Ada/);
  // the form: after reset (the values put in again) the entries without a name are not read again
  const f = form({ [`GET /v1/objects/${D}`]: { body: { id: D } } });
  f.values = { readers: [D] };
  await settle(); await settle();
  f.reset();
  await settle(); await settle();
  assert.equal(f.api.calls.filter((c) => c.path === `/v1/objects/${D}`).length, 1);
  assert.match(all(f).find((e) => e.localName === "base-principal-picker").textContent, /\(no name\)/);
});

test("the picker: drawing again does not put in the options that stay", async () => {
  let answer = [{ id: A, displayName: "Ada" }, { id: G, displayName: "Adm" }];
  const p = picker({ [persons("ad")]: () => ({ body: answer }), [groups("ad")]: { body: [] } });
  await p.search("ad");
  const [a, g] = options(p);
  const box = listbox(p), put = [];
  const { append, replaceChildren } = box;
  box.append = function (...k) { put.push(...k); return append.apply(this, k); };
  box.replaceChildren = function (...k) { put.push(...k); return replaceChildren.apply(this, k); };
  answer = [{ id: A, displayName: "Ada" }, { id: G, displayName: "Adm" }, { id: D, displayName: "Adx" }];
  await p.search("ad");
  assert.deepEqual(options(p).slice(0, 2), [a, g], "the same nodes");
  assert.deepEqual(put, [options(p)[2]], "only the new one is put in");
  put.length = 0;
  answer = [{ id: A, displayName: "Ada" }, { id: D, displayName: "Adx" }];
  const d = options(p)[2];
  await p.search("ad");
  assert.deepEqual(options(p), [a, d]);
  assert.deepEqual(put, [], "one gone: nothing put in");
  await p.search("ad");
  assert.deepEqual(put, [], "the same hits: nothing put in");
});

test("the picker: typing drops the answer of the search on its way", async () => {
  const d = deferred();
  const p = picker({ [persons("ad")]: () => d.promise, [groups("ad")]: { body: [] }, [persons("adm")]: { body: [] }, [groups("adm")]: { body: [] } });
  const pending = p.search("ad");
  type(p.input, "adm");
  d.resolve({ body: [{ id: A, displayName: "Ada" }] });
  assert.equal(await pending, null, "the answer to the old text is dropped");
  assert.equal(options(p).length, 0);
  assert.equal(p.input.getAttribute("aria-expanded"), "false");
  p.clear();
});

test("the picker: connected later, the message that the search is not connected goes; disabled, a search opens no list", async () => {
  const p = document.createElement("base-principal-picker");
  document.connect(p);
  await p.search("ad");
  assert.match(p.textContent, /This search is not connected to the server\./);
  p.api = fakeApi({ "GET /v1/version": version, [persons("ad")]: { body: [{ id: A, displayName: "Ada" }] }, [groups("ad")]: { body: [] } });
  assert.doesNotMatch(p.textContent, /not connected/);
  p.disabled = true;
  assert.deepEqual(await p.search("ad"), []);
  assert.equal(p.input.getAttribute("aria-expanded"), "false");
  assert.equal(listbox(p).hidden, true);
  assert.equal(p.api.calls.filter((c) => c.path.includes("/objects?")).length, 0, "nothing asked");
  // an answer on its way when the picker is disabled opens nothing
  p.disabled = false;
  const d = deferred();
  const q = picker({ [persons("ad")]: () => d.promise, [groups("ad")]: { body: [] } });
  const pending = q.search("ad");
  q.disabled = true;
  d.resolve({ body: [{ id: A, displayName: "Ada" }] });
  assert.equal(await pending, null);
  assert.equal(q.input.getAttribute("aria-expanded"), "false");
});

test("after no to the question the focus goes back to the button that sent", async () => {
  const f = form({ [OP]: { body: {} } }, { confirm: "Sure?" });
  type(field(f, "name"), "x");
  f.ask = async () => false;
  resetFocus();
  assert.equal(await f.submit(), false);
  assert.equal(document.activeElement, button(f, "Run"));
});

test("names read by the picker reach the form: built anew, nothing is read again", async () => {
  const f = form({ [`GET /v1/objects/${A}`]: { body: { id: A, displayName: "Ada" } } });
  f.values = { readers: [A] };
  await settle(); await settle();
  assert.equal(f.api.calls.filter((c) => c.path === `/v1/objects/${A}`).length, 1);
  f.mt = (k) => k;
  await settle(); await settle();
  assert.equal(f.api.calls.filter((c) => c.path === `/v1/objects/${A}`).length, 1, "the name was not read again");
  assert.match(all(f).find((e) => e.localName === "base-principal-picker").textContent, /Ada/);
  assert.deepEqual(f.values.readers, [A]);
  // the picker says so itself: the event resolved with the entries
  const p = picker({ [`GET /v1/objects/${G}`]: { body: { id: G, displayName: "Admins" } } });
  const seen = [];
  p.addEventListener("resolved", (ev) => seen.push(ev.detail.chosen));
  p.value = G;
  await settle(); await settle();
  assert.deepEqual(seen, [[{ id: G, label: "Admins", kind: null }]]);
});

test("a picker on its own asks the frame for api and texts; inside a form it does not; without api a search says so", async () => {
  const p = document.createElement("base-principal-picker");
  const asked = [];
  p.addEventListener("i3cm-principal-picker", (ev) => asked.push(ev));
  document.connect(p);
  assert.equal(asked.length, 1);
  assert.ok(asked[0].bubbles && asked[0].composed);
  assert.deepEqual(await p.search("ad"), []);
  assert.match(p.textContent, /This search is not connected to the server\./);
  // the pickers of a form get its api from the form: they ask nothing
  const f = document.createElement("base-operation-form");
  f.schema = [{ name: "readers", kind: "principals" }];
  const fired = [];
  const P = ui.BasePrincipalPicker.prototype, own = Object.hasOwn(P, "dispatchEvent"), send = P.dispatchEvent;
  P.dispatchEvent = function (ev) { fired.push(ev.type); return send.call(this, ev); };
  try { document.connect(f); f.t = (s) => `${s}.`; } finally { if (own) P.dispatchEvent = send; else delete P.dispatchEvent; }
  assert.ok(all(f).some((e) => e.localName === "base-principal-picker"));
  assert.equal(fired.includes("i3cm-principal-picker"), false);
});

test("the question before sending: the body is fixed first, the fields are locked, values and reset wait", async () => {
  const f = form({ [OP]: { body: {} } }, { confirm: "Sure?" });
  type(field(f, "name"), "first");
  let answer;
  f.ask = () => new Promise((r) => { answer = r; });
  const sending = f.submit();
  await settle();
  assert.equal(field(f, "name").hasAttribute("disabled"), true, "locked while the question is open");
  assert.equal(button(f, "Run").hasAttribute("disabled"), true);
  assert.equal(all(f).find((e) => e.localName === "base-principal-picker").disabled, true);
  f.values = { name: "second" };
  assert.equal(field(f, "name").value, "first", "values waits for the answer");
  f.reset();
  assert.equal(field(f, "name").value, "first", "reset waits too");
  answer(true);
  assert.equal(await sending, true);
  assert.equal(posts(f)[0].body.name, "first", "the body asked about is the body sent");
  assert.equal(field(f, "name").value, "second", "then values and reset took effect");
  assert.equal(field(f, "name").hasAttribute("disabled"), false);
  // no: unlocked, nothing sent
  f.ask = async () => false;
  assert.equal(await f.submit(), false);
  assert.equal(posts(f).length, 1);
  assert.equal(field(f, "name").hasAttribute("disabled"), false);
});

test("another operation: the form asks the frame again and takes the texts of its module", () => {
  const f = document.createElement("base-operation-form");
  f.setAttribute("operation", "mail:createMailbox");
  f.schema = [{ name: "name", labelKey: "k-name", label: "Name", kind: "text" }];
  const texts = { mail: (k) => `mail ${k}`, crm: (k) => `crm ${k}` };
  const asked = [];
  f.addEventListener("i3cm-operation-form", () => { const ns = f.operation.split(":")[0]; asked.push(ns); Object.assign(f, { api: fakeApi({}), mt: texts[ns] }); });
  document.connect(f);
  const label = () => all(f).find((e) => e.localName === "label").textContent;
  assert.deepEqual(asked, ["mail"]);
  assert.match(label(), /mail k-name/);
  f.setAttribute("operation", "crm:createLead");
  f.attributeChangedCallback("operation", "mail:createMailbox", "crm:createLead");
  assert.deepEqual(asked, ["mail", "crm"], "asked again for the new module");
  assert.match(label(), /crm k-name/);
  f.attributeChangedCallback("operation", "crm:createLead", "crm:createLead");
  assert.equal(asked.length, 2, "the same operation asks nothing");
});

test("no state for tests on the form, no text or hits on the picker", () => {
  const f = form();
  assert.equal("state" in f, false);
  const p = picker({});
  assert.equal("hits" in p, false);
  assert.equal("text" in p, false);
});

test("the answer without the frame: the form loads <base-action-result>; all of it loads without a DOM", () => {
  const src = readFileSync(new URL("../components/operation-form.js", import.meta.url), "utf8");
  assert.match(src, /^import "\.\/action-result\.js";$/m);
  const urls = ["../lib/i3cm-ui.js", "../components/operation-form.js", "../components/action-result.js", "../lib/operation-wiring.js"].map((u) => new URL(u, import.meta.url).href);
  const code = `for (const u of ${JSON.stringify(urls)}) await import(u); console.log("ok");`;
  assert.equal(execFileSync(process.execPath, ["--input-type=module", "-e", code], { encoding: "utf8" }).trim(), "ok");
});

test("save stays when the form is built anew", () => {
  const f = form();
  const saver = () => true;
  f.save = saver;
  f.mt = (k) => k;
  assert.equal(resultView(f).save, saver, "built anew for the module's texts");
  f.t = (s) => s;
  assert.equal(resultView(f).save, saver, "and for the frame's");
});

test("reset drops the key kept for a repeat: the next sending has a new one", async () => {
  let fail = 1;
  const f = form({ [OP]: () => { if (fail-- > 0) throw new NetworkError(new TypeError("offline")); return { body: {} }; } });
  type(field(f, "name"), "x");
  assert.equal(await f.submit(), false);
  f.reset();
  type(field(f, "name"), "x");
  assert.equal(await f.submit(), true);
  const [k1, k2] = posts(f).map((c) => c.headers["Idempotency-Key"]);
  assert.notEqual(k2, k1, "after reset the same values are a new sending");
});

test("the status line and the answer are not written again while nothing changed", async () => {
  const f = form({ [OP]: { body: { message: "created" } } }, { "dry-run-param": "dryRun" });
  type(field(f, "name"), "x");
  assert.equal(await f.dryRun(), true);
  const view = resultView(f), note = all(f).find((e) => (e.getAttribute("class") ?? "").includes("opf-note"));
  let results = 0, notes = 0;
  const desc = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(view), "result");
  Object.defineProperty(view, "result", { configurable: true, get: desc.get, set(v) { results++; desc.set.call(this, v); } });
  const replace = note.replaceChildren;
  note.replaceChildren = function (...k) { notes++; return replace.apply(this, k); };
  type(field(f, "name"), "");
  assert.equal(await f.submit(), false, "the required field stops it: the form is drawn again");
  type(field(f, "name"), "y");
  assert.equal(results, 0, "the answer was not set again");
  assert.equal(notes, 0, "the status line was not written again");
  assert.match(note.textContent, /Dry run: nothing was written\./);
});

// ---- names as the kernel gives them ----
// The answer forms: a list of a type names each entry by the name rule of the listed type rendered
// with that type's own attributes (crates/i3cm-store/src/read.rs, the list of a type:
// `self.i18n.names(lang, t, &attrs)`), and the rules of types/base/i18n/de.ftl
// (`base-PersonAccount-name = Zugang { $login }`, `base-Room-name = Raum { $name }`); `login` is an
// attribute of base:Account, `name` of base:Structure (types/base/parties.ts, rooms.ts), so the
// list says "Zugang" and "Raum". `GET /v1/objects/{id}` and `POST /v1/objects/batch` answer
// `types` (each with the displayName of that type, rendered with all readable attributes,
// read.rs `Shown`) and the readable `parts`, no name of its own (docs/developer/api.md, "Objects:
// bodies and answers"). Lists and parts as the kernel v0.13.0-beta.7 answered them in a browser test.
const ANNA_PARTS = [{ attributes: { login: "anna" }, type: "base:Account" }, { attributes: {}, type: "base:Carrier" },
  { attributes: { firstName: "Anna", lastName: "Arendt" }, type: "base:Person" }, { attributes: {}, type: "base:PersonAccount" }];
const ANNA_TYPES = [{ type: "base:Person", implied: false, displayName: "Anna Arendt", displayDescription: "Person" },
  { type: "base:PersonAccount", implied: false, displayName: "Zugang anna", displayDescription: "Zugang einer Person" },
  { type: "base:Account", implied: true, displayName: "base:Account", displayDescription: "" },
  { type: "base:Carrier", implied: true, displayName: "base:Carrier", displayDescription: "" }];
const anna = (id = A) => ({ id, room: null, rooms: [], deleted: false, types: ANNA_TYPES, parts: ANNA_PARTS, content: null, texts: [], _version: 3, frozen: false, frozenVersion: null });
const batchOf = (objects) => ({ "POST /v1/objects/batch": ({ body }) => ({ body: { objects: body.ids.map((id) => objects[id]).filter(Boolean), missing: body.ids.filter((id) => !objects[id]) } }) });

test("the picker: a person listed as base:PersonAccount with the type text as displayName is named from the object", async () => {
  const p = picker({
    [persons("Ann")]: { body: [{ displayName: "Zugang", id: A, types: ["base:PersonAccount"] }] },
    [groups("Ann")]: { body: [] },
    ...batchOf({ [A]: anna() }),
  });
  const hits = await p.search("Ann");
  assert.deepEqual(hits.map((x) => [x.id, x.label, x.kind]), [[A, "Anna Arendt", "person"]], "the id stays the account's");
  assert.doesNotMatch(p.textContent, /Zugang/);
  p.choose(hits[0]);
  assert.match(p.textContent, /Anna Arendt/, "the chip too");
  assert.equal(p.value, A);
});

test("the picker: a preset id whose object answers only parts is named from them", async () => {
  // the answer without any name at its top: keys as the kernel sent them, parts as above
  const p = picker({ [`GET /v1/objects/${A}`]: { body: { id: A, parts: ANNA_PARTS, _may: {}, _version: 3, content: null, created_at: "2027-01-01T00:00:00Z", created_by: A, deleted: false, frozen: false, frozenVersion: null, placements: [], room: null, rooms: [], texts: [] } } });
  p.value = A;
  await settle(); await settle();
  assert.match(p.textContent, /Anna Arendt/);
  assert.doesNotMatch(p.textContent, /\(no name\)/);
  assert.equal(p.chosen[0].label, "Anna Arendt");
});

test("the picker: a ref search for base:Room names each room by the name of its structure, not by the list's type text", async () => {
  const room = { id: R, types: [{ type: "base:Room", implied: false, displayName: "Raum Raum P", displayDescription: "Raum" }],
    parts: [{ attributes: {}, type: "base:Room" }, { attributes: { name: "Raum P" }, type: "base:Structure" }] };
  const p = picker({ "/v1/types/base%3ARoom/objects?limit=50&seats=false&q=Raum&prefix=true": { body: [{ displayName: "Raum", id: R, types: ["base:Room"] }] }, ...batchOf({ [R]: room }) }, { "ref-type": "base:Room" });
  const hits = await p.search("Raum");
  assert.deepEqual(hits.map((x) => [x.id, x.label]), [[R, "Raum P"]], "base:Structure's name, not the rule `Raum { $name }` rendered with it");
});

test("the picker: Escape before the first answer drops the search; the late answer opens no list", async () => {
  const d = deferred();
  const p = picker({ [persons("ad")]: () => d.promise, [groups("ad")]: { body: [] } });
  p.focus();
  const pending = p.search("ad");
  const ev = fire(p.input, "keydown", { key: "Escape" });
  assert.ok(ev.defaultPrevented, "Escape is taken by the picker");
  d.resolve({ body: [{ id: A, displayName: "Ada" }] });
  assert.equal(await pending, null, "the late answer is dropped");
  assert.equal(p.input.getAttribute("aria-expanded"), "false");
  assert.equal(options(p).length, 0);
  // waiting for the pause after typing: Escape drops it too
  const w = picker({ [persons("ad")]: { body: [{ id: A, displayName: "Ada" }] }, [groups("ad")]: { body: [] } });
  type(w.input, "ad");
  fire(w.input, "keydown", { key: "Escape" });
  await new Promise((r) => setTimeout(r, SLOT_DELAY + 30));
  assert.equal(w.api.calls.filter((c) => c.path.includes("/objects?")).length, 0, "nothing asked after Escape");
  assert.equal(w.input.getAttribute("aria-expanded"), "false");
  // nothing open or pending: Escape goes on to what is around
  const e2 = fire(w.input, "keydown", { key: "Escape" });
  assert.equal(e2.defaultPrevented, false);
});

test("the picker: a group has the same name in a search and as a preset id", async () => {
  // de.ftl `base-Group-name = Gruppe { $name }`: the list renders it whole, the object gives base:Group the same
  const sales = { id: G, types: [{ type: "base:Group", implied: false, displayName: "Gruppe Vertrieb" }, { type: "base:Carrier", implied: true, displayName: "base:Carrier" }],
    parts: [{ attributes: {}, type: "base:Carrier" }, { attributes: { name: "Vertrieb" }, type: "base:Group" }] };
  const p = picker({ [persons("Ver")]: { body: [] }, [groups("Ver")]: { body: [{ displayName: "Gruppe Vertrieb", id: G, types: ["base:Group"] }] }, ...batchOf({ [G]: sales }) });
  const hits = await p.search("Ver");
  assert.deepEqual(hits.map((x) => [x.id, x.label]), [[G, "Gruppe Vertrieb"]]);
  const q = picker({ [`GET /v1/objects/${G}`]: { body: sales } });
  q.value = G;
  await settle(); await settle();
  assert.equal(q.chosen[0].label, "Gruppe Vertrieb");
});

test("the picker: a search overtaken between its list and the batch read reads no objects", async () => {
  const d = deferred();
  const p = picker({ [persons("ad")]: () => d.promise, [groups("ad")]: { body: [] }, ...batchOf({ [A]: anna() }) });
  const pending = p.search("ad");
  for (let i = 0; i < 10 && !p.api.calls.some((c) => c.path === persons("ad")); i++) await settle();
  p.close();
  d.resolve({ body: [{ id: A, displayName: "Zugang", types: ["base:PersonAccount"] }] });
  assert.equal(await pending, null);
  assert.equal(p.api.calls.some((c) => c.path === "/v1/objects/batch"), false, "no batch read for an overtaken search");
});

test("the picker: under the least length typing waits for nothing, so Escape goes on to what is around", async () => {
  const p = picker({ [persons("a")]: { body: [{ id: A, displayName: "Ada" }] }, [groups("a")]: { body: [] } });
  p.focus();
  type(p.input, "a");
  const ev = fire(p.input, "keydown", { key: "Escape" });
  assert.equal(ev.defaultPrevented, false, "nothing open or waiting: Escape is not taken");
  await new Promise((r) => setTimeout(r, SLOT_DELAY + 30));
  assert.equal(p.api.calls.filter((c) => c.path.includes("/objects?")).length, 0, "nothing asked");
  // long enough: the search waits for the pause, and Escape drops it
  type(p.input, "ad");
  assert.equal(fire(p.input, "keydown", { key: "Escape" }).defaultPrevented, true);
});
