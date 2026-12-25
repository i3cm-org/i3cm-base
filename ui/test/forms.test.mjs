import { test } from "node:test";
import assert from "node:assert/strict";
import { widgetOf, fieldsOf, toInput, fromInput, valuesOf, byType, buildOrder, errorsByField, merge, mergeRefs, same } from "../lib/forms.js";
import { fakeApi, installDom, settle } from "../lib/testing.js";

const taskDef = { type: { name: "tasks:Task", attributes: [
  { name: "subject", required: true, list: false, vt: { kind: "string" } },
  { name: "description", required: false, list: false, vt: { kind: "text", formats: ["MD", "HTML"] } },
  { name: "status", required: true, list: false, vt: { kind: "enum", values: ["open", "done"] } },
  { name: "due", required: false, list: false, vt: { kind: "datetime" } },
  { name: "effort", required: false, list: false, vt: { kind: "decimal", precision: 6, scale: 2 } },
  { name: "count", required: false, list: false, vt: { kind: "int" } },
  { name: "fee", required: false, list: false, vt: { kind: "money" } },
  { name: "tags", required: false, list: true, vt: { kind: "string" } },
] }, references: [
  { name: "tasks:Task.editor", holder: { type: "tasks:Task", end: "editor", min: 0, max: 1 }, target: { type: "base:Person", end: "taskEdits", min: 0, max: null }, partOf: false, ordered: false },
  { name: "tasks:Task.parent", holder: { type: "tasks:Task", end: "parent", min: 0, max: 1 }, target: { type: "tasks:Task", end: "subtasks", min: 0, max: null }, partOf: true, ordered: true },
  { name: "x:Other.task", holder: { type: "x:Other", end: "task", min: 1, max: 1 }, target: { type: "tasks:Task", end: "others", min: 0, max: null }, partOf: false, ordered: false },
] };

test("fields: attributes in order, then references held by the type (not those ending at it)", () => {
  const f = fieldsOf(taskDef);
  assert.deepEqual(f.map((x) => x.key), ["tasks:Task.subject", "tasks:Task.description", "tasks:Task.status", "tasks:Task.due", "tasks:Task.effort", "tasks:Task.count", "tasks:Task.fee", "tasks:Task.tags", "ref:tasks:Task.editor", "ref:tasks:Task.parent"]);
  assert.deepEqual(f.map((x) => x.widget), ["text", "textarea", "select", "datetime", "number", "number", "money", "lines", "ref", "ref"]);
  assert.equal(f.find((x) => x.key === "ref:tasks:Task.editor").max, 1);
  assert.equal(widgetOf({ kind: "struct" }), "json");
});

test("values to inputs and back: types, empty as null, refused inputs as errors", () => {
  const f = Object.fromEntries(fieldsOf(taskDef).map((x) => [x.name, x]));
  assert.deepEqual(fromInput(f.subject, "  "), { value: null });
  assert.deepEqual(fromInput(f.count, "42"), { value: 42 });
  assert.ok(fromInput(f.count, "4.2").error);
  assert.deepEqual(fromInput(f.effort, "3,50"), { value: "3.50" });
  assert.deepEqual(fromInput(f.description, "**x**"), { value: { format: "MD", content: "**x**" } });
  assert.equal(toInput(f.description, { format: "MD", content: "**x**" }), "**x**");
  assert.deepEqual(fromInput(f.fee, { amount: "12,5", currency: "eur" }), { value: { amount: "12.5", currency: "EUR" } });
  assert.ok(fromInput(f.fee, { amount: "12", currency: "" }).error);
  assert.deepEqual(fromInput(f.fee, { amount: "", currency: "" }), { value: null });
  assert.deepEqual(fromInput(f.tags, "a\n\n b \n"), { value: ["a", "b"] });
  assert.deepEqual(fromInput(f.tags, "\n"), { value: null }, "an empty list is no value");
  const due = fromInput(f.due, "2026-12-01T10:00");
  assert.match(due.value, /^2026-12-01T\d\d:00:00Z$/);
  assert.equal(toInput(f.due, due.value), "2026-12-01T10:00", "local time round trip");
});

test("create: one order with the attributes and links to the chosen targets", () => {
  const { order, changed } = buildOrder({ mode: "create", room: "r", types: ["tasks:Task"], values: { "tasks:Task.subject": "S", "tasks:Task.status": "open", "tasks:Task.due": null }, refs: { "ref:tasks:Task.editor": ["p1"] } });
  assert.deepEqual(order.ops, [
    { op: "create", ref: "new", room: "r", types: { "tasks:Task": { subject: "S", status: "open" } } },
    { op: "link", reference: "tasks:Task.editor", from: "new", to: "p1" },
  ]);
  assert.deepEqual(changed, ["tasks:Task.subject", "tasks:Task.status", "ref:tasks:Task.editor"]);
});

test("edit: only changed attributes, link and unlink by link id, the version read as expected version, locks released", () => {
  const original = { "tasks:Task.subject": "S", "tasks:Task.status": "open" };
  const { order } = buildOrder({ mode: "edit", id: "o", version: 7, original, values: { "tasks:Task.subject": "S", "tasks:Task.status": "done" },
    refs: { "ref:tasks:Task.editor": ["p2"] }, links: { "ref:tasks:Task.editor": [{ id: "p1", link: "l1" }] }, locks: ["lk_1"] });
  assert.deepEqual(order, { ops: [
    { op: "update", id: "o", types: { "tasks:Task": { status: "done" } } },
    { op: "unlink", reference: "tasks:Task.editor", id: "l1" },
    { op: "link", reference: "tasks:Task.editor", from: "o", to: "p2" },
  ], expectVersions: { o: 7 }, locks: ["lk_1"], release: true });
  assert.deepEqual(buildOrder({ mode: "edit", id: "o", version: 7, original, values: original }).order.ops, []);
});

test("errors land at their field: attribute errors, cardinality violations; the rest is general", () => {
  const a = errorsByField({ error_id: "value.invalid", description: "value does not match", hint: "send one of allowed", params: { type: "tasks:Task", attribute: "status", reason: "value not in enum", allowed: "open, done" } });
  assert.deepEqual(Object.keys(a.fields), ["tasks:Task.status"]);
  assert.match(a.fields["tasks:Task.status"][0], /value not in enum: \(open, done\) — send one of allowed/);
  const b = errorsByField({ error_id: "integrity.violated", hint: "keep the references", params: { violations: [{ error_id: "cardinality.violated", reference: "fibu:JournalLine.account", end: "account", min: 1, max: 1, count: 0 }] } });
  assert.deepEqual(Object.keys(b.fields), ["ref:fibu:JournalLine.account"]);
  assert.deepEqual(b.general, ["keep the references"]);
  assert.deepEqual(errorsByField({ error_id: "rights.denied", description: "not allowed" }).general, ["not allowed"]);
});

test("merge after a conflict: theirs where only they changed, mine where only I changed, both differently is a conflict", () => {
  const base = { a: 1, b: 1, c: 1, d: 1 };
  const theirs = { a: 2, b: 1, c: 3, d: 5 };
  const mine = { a: 1, b: 9, c: 4, d: 5 };
  const m = merge(base, theirs, mine);
  assert.deepEqual(m.values, { a: 2, b: 9, c: 4, d: 5 });
  assert.deepEqual(m.conflicts.map((c) => c.key), ["c"]);
  assert.deepEqual(m.theirsChanged.sort(), ["a", "c", "d"]);
});

test("lists of records, money and booleans; large integers; formats; datetimes by instant", () => {
  const list = (kind) => ({ key: "t:T.x", type: "t:T", name: "x", kind: "attr", list: true, vt: { kind }, widget: "lines" });
  assert.deepEqual(fromInput(list("money"), '{"amount":"1.00","currency":"EUR"}'), { value: [{ amount: "1.00", currency: "EUR" }] });
  assert.deepEqual(fromInput(list("boolean"), "true\nfalse"), { value: [true, false] });
  assert.ok(fromInput(list("boolean"), "yes").error);
  assert.ok(fromInput({ widget: "number", vt: { kind: "int" } }, "9007199254740993").error);
  assert.deepEqual(fromInput({ widget: "textarea", vt: { kind: "text", formats: ["MD", "HTML"] }, format: "HTML" }, "<b>x</b>"), { value: { format: "HTML", content: "<b>x</b>" } });
  assert.ok(same("2026-12-01T10:00:00Z", "2026-12-01T10:00:00+00:00"));
});

test("errors of fields the form does not show, or of other objects, become general messages", () => {
  const e = { error_id: "integrity.violated", params: { violations: [{ reference: "a:A.x", object: "other", min: 1, max: 1, count: 0, error_id: "cardinality.violated" }, { reference: "a:A.y", object: "me", error_id: "cardinality.violated" }] } };
  const r = errorsByField(e, { known: new Set(["ref:a:A.x"]), id: "me" });
  assert.deepEqual(Object.keys(r.fields), []);
  assert.equal(r.general.length, 2);
});

test("links merge three ways; one target both changed is a conflict", () => {
  assert.deepEqual(mergeRefs(["a", "b"], ["a", "b", "c"], ["b", "d"]).ids.sort(), ["b", "c", "d"]);
  assert.deepEqual(mergeRefs(["a"], ["b"], ["a"], 1), { ids: ["b"], conflict: null });
  assert.deepEqual(mergeRefs(["a"], ["b"], ["c"], 1).conflict, { base: "a", theirs: "b", mine: "c" });
});

test("values of an object and grouping by type", () => {
  const v = valuesOf({ parts: [{ type: "a:A", attributes: { x: 1 } }, { type: "b:B", attributes: { y: 2 } }] });
  assert.deepEqual(v, { "a:A.x": 1, "b:B.y": 2 });
  assert.deepEqual(byType(v, ["b:B.y"]), { "b:B": { y: 2 } });
});

// ---- the component ----
installDom();
globalThis.CSS ??= { escape: (s) => s };
const { BaseObjectForm } = await import("../components/object-form.js");

const obj = (v, status = "open", subject = "S") => ({ id: "o", _version: v, room: "r", parts: [{ type: "tasks:Task", attributes: { subject, status } }], types: [{ type: "tasks:Task" }] });
function form(routes) {
  const f = document.createElement("base-object-form");
  f.api = fakeApi({ "GET /v1/types/tasks%3ATask": { body: taskDef }, "GET /v1/objects/o/ends/editor?limit=200&offset=0": { body: [] }, "GET /v1/objects/o/ends/parent?limit=200&offset=0": { body: [] },
    "GET /v1/objects/o/locks": { body: { locks: [] } }, ...routes });
  document.connect(f);
  return f;
}

test("edit, check (dry run) and save: the order carries the version read and an Idempotency-Key", async () => {
  let saved = false;
  const f = form({ "GET /v1/objects/o": () => ({ body: saved ? obj(9, "done") : obj(7) }), "POST /v1/orders": ({ body }) => { if (!body.dry_run) saved = true; return { body: { txn: 9, dry_run: !!body.dry_run } }; } });
  await f.edit("o");
  f.setValue("tasks:Task.status", "done");
  await f.check();
  const dry = f.api.calls.find((c) => c.method === "POST");
  assert.equal(dry.body.dry_run, true);
  assert.equal(dry.headers["Idempotency-Key"], undefined, "a dry run writes nothing and needs no key");
  assert.equal(f.note.kind, "ok");
  const events = [];
  f.addEventListener("saved", (e) => events.push(e.detail.id));
  await f.save();
  const real = f.api.calls.filter((c) => c.method === "POST").at(-1);
  assert.deepEqual(real.body.expectVersions, { o: 7 });
  assert.ok(real.headers["Idempotency-Key"]);
  assert.deepEqual(events, ["o"]);
  assert.match(f.textContent, /Version 9 as read/);
});

test("a refused value is shown at its field", async () => {
  const f = form({ "GET /v1/objects/o": { body: obj(7) }, "POST /v1/orders": { status: 400, body: { error_id: "value.invalid", description: "value does not match the attribute type", params: { type: "tasks:Task", attribute: "status", reason: "value not in enum" } } } });
  await f.edit("o");
  f.setValue("tasks:Task.status", "bogus");
  await f.save();
  assert.deepEqual(Object.keys(f.errors.fields), ["tasks:Task.status"]);
  f.setValue("tasks:Task.count", "x");
  await f.save();
  assert.ok(f.errors.fields["tasks:Task.count"], "an input that cannot be read is not sent");
});

test("version.changed: their change comes in, mine stays, a field both changed is listed", async () => {
  const theirs = obj(8, "done", "Theirs");
  const f = form({ "GET /v1/objects/o": { body: obj(7) }, "POST /v1/orders": { status: 409, body: { error_id: "version.changed", params: { objects: [{ id: "o", expected: 7, current: 8, object: theirs }] } } } });
  await f.edit("o");
  f.setValue("tasks:Task.subject", "Mine");
  await f.save();
  assert.equal(f.note.kind, "conflict");
  assert.deepEqual(f.note.conflicts.map((c) => c.key), ["tasks:Task.subject"]);
  assert.ok(f.note.theirs.includes("tasks:Task.status"));
  // the next save expects their version and sends my subject, their status stays
  f.api = fakeApi({ "POST /v1/orders": ({ body }) => ({ body: { txn: 10, echo: body } }), "GET /v1/objects/o": { body: obj(10, "done", "Mine") }, "GET /v1/types/tasks%3ATask": { body: taskDef }, "GET /v1/objects/o/ends/editor?limit=200&offset=0": { body: [] }, "GET /v1/objects/o/ends/parent?limit=200&offset=0": { body: [] }, "GET /v1/objects/o/locks": { body: { locks: [] } } });
  await f.save();
  const sent = f.api.calls.find((c) => c.method === "POST").body;
  assert.deepEqual(sent.expectVersions, { o: 8 });
  assert.deepEqual(sent.ops, [{ op: "update", id: "o", types: { "tasks:Task": { subject: "Mine" } } }]);
});

test("lock.held names the holder's time; a lock taken in the form is presented and released with the save", async () => {
  const f = form({ "GET /v1/objects/o": { body: obj(7) }, "POST /v1/orders": { status: 409, body: { error_id: "lock.held", params: { holder: "someone", expires: "2026-11-29T20:00:00Z" } } } });
  await f.edit("o");
  f.setValue("tasks:Task.status", "done");
  await f.save();
  assert.equal(f.note.kind, "lock");
  f.api = fakeApi({ ...Object.fromEntries([]), "POST /v1/locks": { body: { lock: "lk_9", objects: ["o"], expires: "2026-11-29T20:10:00Z" } }, "POST /v1/orders": { body: { txn: 11 } },
    "GET /v1/objects/o": { body: obj(11, "done") }, "GET /v1/types/tasks%3ATask": { body: taskDef }, "GET /v1/objects/o/ends/editor?limit=200&offset=0": { body: [] }, "GET /v1/objects/o/ends/parent?limit=200&offset=0": { body: [] }, "GET /v1/objects/o/locks": { body: { locks: [] } } });
  await f.lock();
  await f.save();
  const sent = f.api.calls.find((c) => c.path === "/v1/orders").body;
  assert.deepEqual([sent.locks, sent.release], [["lk_9"], true]);
});

test("create: a new object in the room, then the form edits it", async () => {
  const f = form({ "POST /v1/orders": { body: { txn: 3, created: { new: "o" } } }, "GET /v1/objects/o": { body: obj(3) } });
  await f.create({ types: ["tasks:Task"], room: "r" });
  f.setValue("tasks:Task.subject", "S");
  f.setValue("tasks:Task.status", "open");
  f.setRefs("ref:tasks:Task.editor", ["p1", "p2"]);
  await f.save();
  const sent = f.api.calls.find((c) => c.path === "/v1/orders").body;
  assert.deepEqual(sent.ops[0], { op: "create", ref: "new", room: "r", types: { "tasks:Task": { subject: "S", status: "open" } } });
  assert.deepEqual(sent.ops.slice(1), [{ op: "link", reference: "tasks:Task.editor", from: "new", to: "p2" }], "max 1: the last choice counts");
  assert.equal(f.mode, "edit");
  assert.equal(f.note.kind, "ok");
});

test("the reference picker pages through the target type", async () => {
  const page1 = Array.from({ length: 50 }, (_, i) => ({ id: `p${i}`, displayName: `Person ${i}` }));
  const f = form({ "GET /v1/objects/o": { body: obj(7) }, "GET /v1/types/base%3APerson/objects?limit=50": { body: page1 }, "GET /v1/types/base%3APerson/objects?limit=50&after=p49": { body: [{ id: "p50", displayName: "Last" }] } });
  await f.edit("o");
  await f.openPicker("ref:tasks:Task.editor");
  await f.morePicker();
  assert.ok(f.textContent.includes("Last"));
  await settle();
});

test("the reference picker searches the target type on the server where the lists take q", async () => {
  const page1 = Array.from({ length: 50 }, (_, i) => ({ id: `p${i}`, displayName: `Person ${i}` }));
  const f = form({ "GET /v1/objects/o": { body: obj(7) },
    "GET /v1/types/i3cm.probe/objects?limit=1&prefix=probe": { status: 400, body: { error_id: "request.invalid" } },
    "GET /v1/types/base%3APerson/objects?limit=50": { body: page1 },
    "GET /v1/types/base%3APerson/objects?limit=50&q=Mar&prefix=true": { body: [{ id: "p77", displayName: "Mara" }] },
    "GET /v1/types/base%3APerson/objects?limit=50&q=x+y&prefix=true": { status: 400, body: { error_id: "search.too_many_terms", description: "too many" } } });
  await f.edit("o");
  await f.openPicker("ref:tasks:Task.editor");
  const s = f.querySelector("base-search-slot");
  assert.ok(s, "a search slot instead of the filter of loaded entries");
  s.delay = 0;
  const type = async (v) => { s.input.value = v; s.input.dispatchEvent({ type: "input" }); await new Promise((r) => setTimeout(r, 5)); await settle(); };
  await type("Mar");
  assert.ok(f.textContent.includes("Mara"));
  assert.ok(!f.textContent.includes("Person 3"), "only the hits of the server");
  assert.equal(s.count.textContent, "1 hit");
  await type("x y");
  assert.equal(s.count.textContent, "Too many words: a search takes at most 32.");
  await type("M");
  assert.ok(f.textContent.includes("Person 3"), "a text too short: the plain list again");
  const listed = f.api.calls.filter((c) => c.path === "/v1/types/base%3APerson/objects?limit=50").length;
  assert.equal(listed, 2);
});

test("the picker: a failed further page of hits shows its error and keeps Load more; Escape on the empty slot goes no further", async () => {
  const hits = Array.from({ length: 50 }, (_, i) => ({ id: `h${i}`, displayName: `Mara ${i}` }));
  let fail = true;
  const f = form({ "GET /v1/objects/o": { body: obj(7) },
    "GET /v1/types/i3cm.probe/objects?limit=1&prefix=probe": { status: 400, body: { error_id: "request.invalid" } },
    "GET /v1/types/base%3APerson/objects?limit=50": { body: [] },
    "GET /v1/types/base%3APerson/objects?limit=50&q=Mar&prefix=true": { body: hits },
    "GET /v1/types/base%3APerson/objects?limit=50&after=h49&q=Mar&prefix=true": () => (fail ? { status: 503, body: { error_id: "search.unavailable", description: "no index" } } : { body: [{ id: "h50", displayName: "Mara last" }] }) });
  await f.edit("o");
  await f.openPicker("ref:tasks:Task.editor");
  const s = f.querySelector("base-search-slot");
  s.delay = 0;
  s.input.value = "Mar"; s.input.dispatchEvent({ type: "input" });
  await new Promise((r) => setTimeout(r, 5)); await settle();
  assert.equal(s.count.textContent, "More than 50 hits");
  await f.morePicker();
  assert.ok(f.textContent.includes("no index"), "the error shows in the picker");
  assert.ok(f.textContent.includes("Load more"), "and Load more stays to try again");
  fail = false;
  await f.morePicker();
  assert.ok(f.textContent.includes("Mara last"));
  assert.ok(!f.textContent.includes("no index"));
  assert.equal(s.count.textContent, "51 hits", "the line counts what is loaded");
  s.input.value = "";
  let stopped = 0, left = 0;
  s.addEventListener("leave", () => left++);
  const ev = { key: "Escape", preventDefault() {}, stopPropagation() { stopped++; } };
  s.key(ev);
  s.dispatchEvent({ type: "keydown", ...ev });
  assert.equal(left, 1);
  assert.equal(stopped, 1, "the picker stops the Escape that closes it");
  const composing = { type: "keydown", key: "ArrowDown", isComposing: true, preventDefault() { throw new Error("not while composing"); } };
  s.dispatchEvent(composing);
});

test("the reference picker filters only what is loaded where the server ignores q", async () => {
  const f = form({ "GET /v1/objects/o": { body: obj(7) },
    "GET /v1/types/i3cm.probe/objects?limit=1&prefix=probe": { body: [] },
    "GET /v1/types/base%3APerson/objects?limit=50": { body: [{ id: "p1", displayName: "Mara" }, { id: "p2", displayName: "Jo" }] } });
  await f.edit("o");
  await f.openPicker("ref:tasks:Task.editor");
  assert.equal(f.querySelector("base-search-slot"), null);
  assert.ok(!f.api.calls.some((c) => c.path.includes("q=")));
});

test("unchanged values are not sent: a boolean the object never had, an HTML text, an implied part", async () => {
  const def = { type: { name: "a:A", attributes: [
    { name: "flag", required: false, list: false, vt: { kind: "boolean" } },
    { name: "body", required: false, list: false, vt: { kind: "text", formats: ["MD", "HTML"] } },
    { name: "title", required: false, list: false, vt: { kind: "string" } },
  ] }, references: [] };
  const imp = { type: { name: "b:B", attributes: [{ name: "x", required: false, list: false, vt: { kind: "string" } }] }, references: [] };
  const o = { id: "o", _version: 3, room: "r", types: [{ type: "a:A" }, { type: "b:B", implied: true }],
    parts: [{ type: "a:A", attributes: { body: { format: "HTML", content: "<b>x</b>" }, title: "T" } }, { type: "b:B", attributes: { x: "1" } }] };
  const f = document.createElement("base-object-form");
  f.api = fakeApi({ "GET /v1/objects/o": { body: o }, "GET /v1/types/a%3AA": { body: def }, "GET /v1/types/b%3AB": { body: imp }, "GET /v1/objects/o/locks": { body: { locks: [] } }, "POST /v1/orders": { body: { txn: 4 } } });
  document.connect(f);
  await f.edit("o");
  f.setValue("b:B.x", "changed but read only");
  await f.save();
  assert.equal(f.note.kind, "info", "nothing changed: no order");
  assert.ok(!f.api.calls.some((c) => c.path === "/v1/orders"));
  f.setValue("a:A.body", "<i>y</i>");
  await f.check();
  const sent = f.api.calls.find((c) => c.path === "/v1/orders").body;
  assert.deepEqual(sent.ops, [{ op: "update", id: "o", types: { "a:A": { body: { format: "HTML", content: "<i>y</i>" } } } }], "the text keeps its format; nothing else is sent");
});

test("a second edit wins over a slower first one", async () => {
  let release;
  const f = document.createElement("base-object-form");
  f.api = fakeApi({
    "GET /v1/objects/slow": () => new Promise((r) => (release = () => r({ body: obj(1, "open", "Slow") }))),
    "GET /v1/objects/o": { body: obj(7, "open", "Fast") },
    "GET /v1/types/tasks%3ATask": { body: taskDef }, "GET /v1/objects/o/ends/editor?limit=200&offset=0": { body: [] }, "GET /v1/objects/o/ends/parent?limit=200&offset=0": { body: [] },
    "GET /v1/objects/o/locks": { body: { locks: [] } },
  });
  document.connect(f);
  const first = f.edit("slow");
  await f.edit("o");
  release();
  await first;
  assert.match(f.textContent, /Version 7 as read/);
});

test("a new edit while a save is under way frees the form again", async () => {
  let release;
  const routes = {
    "GET /v1/objects/o": { body: obj(7) }, "GET /v1/types/tasks%3ATask": { body: taskDef },
    "GET /v1/objects/o/ends/editor?limit=200&offset=0": { body: [] }, "GET /v1/objects/o/ends/parent?limit=200&offset=0": { body: [] },
    "GET /v1/objects/o/locks": { body: { locks: [] } },
    "POST /v1/orders": () => (release ? { body: { txn: 9, dry_run: true } } : new Promise((r) => (release = () => r({ body: { txn: 8 } })))),
  };
  const f = document.createElement("base-object-form");
  f.api = fakeApi(routes);
  document.connect(f);
  await f.edit("o");
  f.setValue("tasks:Task.status", "done");
  const pending = f.save();
  await settle();
  await f.edit("o");
  release();
  await pending;
  f.setValue("tasks:Task.status", "done");
  await f.check();
  assert.equal(f.api.calls.filter((c) => c.path === "/v1/orders").length, 2, "the second order is sent: the form is not stuck");
});

test("after a conflict the text format follows theirs unless my text stays; an unreadable input stops the merge", async () => {
  const def = { type: { name: "a:A", attributes: [
    { name: "body", required: false, list: false, vt: { kind: "text", formats: ["MD", "HTML"] } },
    { name: "n", required: false, list: false, vt: { kind: "int" } },
    { name: "title", required: false, list: false, vt: { kind: "string" } },
  ] }, references: [] };
  const mk = (v, body, title) => ({ id: "o", _version: v, room: "r", types: [{ type: "a:A" }], parts: [{ type: "a:A", attributes: { body, title } }] });
  const theirs = mk(5, { format: "HTML", content: "<b>theirs</b>" }, "T");
  const base = { "GET /v1/objects/o": { body: mk(4, { format: "MD", content: "mine" }, "T") }, "GET /v1/types/a%3AA": { body: def }, "GET /v1/objects/o/locks": { body: { locks: [] } },
    "POST /v1/orders": { status: 409, body: { error_id: "version.changed", params: { objects: [{ id: "o", expected: 4, current: 5, object: theirs }] } } } };
  const f = document.createElement("base-object-form");
  f.api = fakeApi(base);
  document.connect(f);
  await f.edit("o");
  f.setValue("a:A.title", "Mine");
  await f.save();
  assert.equal(f.note.kind, "conflict");
  f.api = fakeApi({ ...base, "POST /v1/orders": ({ body }) => ({ body: { txn: 6, echo: body } }) });
  await f.check();
  const sent = f.api.calls.find((c) => c.path === "/v1/orders").body;
  assert.deepEqual(sent.ops[0].types, { "a:A": { title: "Mine" } }, "their HTML text is not resent with the old format");
  // an input that cannot be read stops the merge instead of being overwritten
  const g = document.createElement("base-object-form");
  g.api = fakeApi(base);
  document.connect(g);
  await g.edit("o");
  g.setValue("a:A.title", "Mine");
  await g.save();
  g.setValue("a:A.n", "x");
  g.api = fakeApi({ ...base, "POST /v1/orders": { status: 409, body: { error_id: "version.changed", params: { objects: [{ id: "o", expected: 5, current: 6, object: mk(6, { format: "MD", content: "z" }, "Z") }] } } } });
  await g.save();
  assert.ok(g.errors.fields["a:A.n"], "the field that cannot be read is marked");
});

test("references are read by I3cm-Next: short pages are not the end, the hint says when the form stopped", async () => {
  const page = (o, n) => Array.from({ length: n }, (_, i) => ({ id: `t${o + i}`, link: `l${o + i}`, displayName: `T${o + i}` }));
  const routes = { "GET /v1/objects/o": { body: obj(7) }, "GET /v1/types/tasks%3ATask": { body: taskDef }, "GET /v1/objects/o/ends/parent?limit=200&offset=0": { body: [] }, "GET /v1/objects/o/locks": { body: { locks: [] } } };
  // the server leaves out unreadable targets after paging: an empty page in the middle is not the end
  for (let o = 0; o < 2000; o += 200) routes[`GET /v1/objects/o/ends/editor?limit=200&offset=${o}`] = { body: o === 400 ? [] : page(o, o === 200 ? 150 : 200), headers: o + 200 < 2000 ? { "I3cm-Next": String(o + 200) } : {} };
  const f = document.createElement("base-object-form");
  f.api = fakeApi(routes);
  document.connect(f);
  await f.edit("o");
  const text = (e) => (e?.children ?? []).map((c) => (typeof c === "string" ? c : c?.children?.length ? text(c) : c?.textContent ?? "")).join("");
  assert.equal(f.api.calls.filter((c) => c.path.startsWith("/v1/objects/o/ends/editor")).length, 10, "on past the empty page");
  assert.ok(!text(f).includes("Only the first"), "2000 links and no next page: not cut");
  // a next page beyond what the form reads: cut, and nothing more is read
  routes["GET /v1/objects/o/ends/editor?limit=200&offset=1800"] = { body: page(1800, 200), headers: { "I3cm-Next": "2000" } };
  f.api = fakeApi(routes);
  await f.edit("o");
  assert.ok(text(f).includes("Only the first"), "more links than the form reads: cut");
  assert.ok(!f.api.calls.some((c) => c.path.includes("offset=2000")));
  assert.equal(f.errors.general.length, 0);
});

test("after a check the focus returns to the control that sent it, unless it moved elsewhere meanwhile", async () => {
  // the test DOM has no focus: the browser's part is played here (activeElement, contains, [data-focus])
  const all = (e) => (e?.children ?? []).flatMap((c) => (c instanceof HTMLElement ? [c, ...all(c)] : []));
  let moveTo = null;
  const f = form({ "GET /v1/objects/o": { body: obj(7) }, "POST /v1/orders": ({ body }) => { document.activeElement = moveTo();
    return body.dry_run ? { body: { txn: 8, dry_run: true } } : { status: 500, body: { error_id: "internal", description: "refused" } }; } });
  f.contains = (e) => all(f).includes(e);
  f.querySelector = (sel) => { const m = /^\[data-focus="(.*)"\]$/.exec(sel); return m ? all(f).find((e) => e.getAttribute("data-focus") === m[1]) ?? null : HTMLElement.prototype.querySelector.call(f, sel); };
  const hadCss = "CSS" in globalThis;
  globalThis.CSS ??= { escape: (s) => s };
  const prior = HTMLElement.prototype.focus;
  HTMLElement.prototype.focus = function () { document.activeElement = this; };
  document.body = new HTMLElement("body");
  try {
    await f.edit("o");
    f.setValue("tasks:Task.status", "done");
    const control = () => all(f).find((e) => e.getAttribute("data-focus") === "check");
    assert.ok(control(), "the form has a check button with data-focus");
    // the disabled fieldsets drop the focus to the body: it comes back to the button
    document.activeElement = control();
    moveTo = () => document.body;
    await f.check();
    assert.equal(document.activeElement, control());
    // someone clicked elsewhere while the check ran: the focus stays there
    const elsewhere = new HTMLElement("input");
    document.activeElement = control();
    moveTo = () => elsewhere;
    await f.check();
    assert.equal(document.activeElement, elsewhere);
    // nor when it went to another field of the same form
    const field = () => all(f).find((e) => { const k = e.getAttribute("data-focus"); return k && k !== "check" && k !== "save"; });
    assert.ok(field(), "the form has a field with data-focus");
    document.activeElement = control();
    moveTo = () => field();
    await f.check();
    assert.equal(document.activeElement.getAttribute("data-focus"), field().getAttribute("data-focus"));
    // the focus on nothing at all: back to the button
    document.activeElement = control();
    moveTo = () => null;
    await f.check();
    assert.equal(document.activeElement, control());
    // a refused save without a field error: back to "Save", unless the focus moved
    const save = () => all(f).find((e) => e.getAttribute("data-focus") === "save");
    document.activeElement = save();
    moveTo = () => document.body;
    await f.save();
    assert.ok(f.errors.general.length, "the save was refused");
    assert.equal(document.activeElement, save());
    document.activeElement = save();
    moveTo = () => elsewhere;
    await f.save();
    assert.equal(document.activeElement, elsewhere);
  } finally { HTMLElement.prototype.focus = prior; delete document.activeElement; delete document.body; if (hadCss === false) delete globalThis.CSS; }
});

test("a header that does not lead on ends the list; the cut hint is per field", async () => {
  const page = (o, n) => Array.from({ length: n }, (_, i) => ({ id: `t${o + i}`, link: `l${o + i}`, displayName: `T${o + i}` }));
  const routes = { "GET /v1/objects/o": { body: obj(7) }, "GET /v1/types/tasks%3ATask": { body: taskDef }, "GET /v1/objects/o/locks": { body: { locks: [] } },
    "GET /v1/objects/o/ends/parent?limit=200&offset=0": { body: page(0, 200), headers: { "I3cm-Next": "200" } },
    // a garbage value and a value that does not lead on both end the list
    "GET /v1/objects/o/ends/parent?limit=200&offset=200": { body: page(200, 10), headers: { "I3cm-Next": "200" } },
    "GET /v1/objects/o/ends/editor?limit=200&offset=0": { body: page(0, 5), headers: { "I3cm-Next": "12abc" } } };
  const f = document.createElement("base-object-form");
  f.api = fakeApi(routes);
  document.connect(f);
  await f.edit("o");
  const calls = (end) => f.api.calls.filter((c) => c.path.startsWith(`/v1/objects/o/ends/${end}`)).length;
  assert.equal(calls("parent"), 2, "a next offset not beyond the current one ends the list");
  assert.equal(calls("editor"), 1, "a value that is not a number ends the list");
  const text = (e) => (e?.children ?? []).map((c) => (typeof c === "string" ? c : c?.children?.length ? text(c) : c?.textContent ?? "")).join("");
  assert.ok(!text(f).includes("Only the first"));
  // only the field with more links than the form reads says so
  for (let o = 0; o < 2000; o += 200) routes[`GET /v1/objects/o/ends/editor?limit=200&offset=${o}`] = { body: page(o, 200), headers: { "I3cm-Next": String(o + 200) } };
  routes["GET /v1/objects/o/ends/parent?limit=200&offset=200"] = { body: page(200, 10) };
  f.api = fakeApi(routes);
  await f.edit("o");
  assert.equal((text(f).match(/Only the first/g) ?? []).length, 1);
});
