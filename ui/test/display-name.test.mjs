// The name of a list entry or an object answer (lib/display-name.js) and the candidates of a picker
// named from their objects (lib/principal-search.js namedCandidates). Answer forms: a list of a type
// renders the name rule of the listed type with that type's own attributes
// (crates/i3cm-store/src/read.rs, the list of a type), the rules of types/base/i18n/de.ftl and en.ftl;
// `GET /v1/objects/{id}` answers `types` with a displayName per type and the readable `parts`
// (docs/developer/api.md, "Objects: bodies and answers"). The lists and parts are those kernel
// v0.13.0-beta.7 answered in a browser test.
import { test } from "node:test";
import assert from "node:assert/strict";
import { displayNameOf, partsName, isTypeName } from "../lib/display-name.js";
import { namedCandidates, principalName, pickerLabel } from "../lib/principal-search.js";
import { fakeApi } from "../lib/testing.js";

const A = "11111111-1111-4111-8111-111111111111", G = "22222222-2222-4222-8222-222222222222", R = "44444444-4444-4444-8444-444444444444";
const C = "33333333-3333-4333-8333-333333333333";
const annaParts = [{ attributes: { login: "anna" }, type: "base:Account" }, { attributes: {}, type: "base:Carrier" },
  { attributes: { firstName: "Anna", lastName: "Arendt" }, type: "base:Person" }, { attributes: {}, type: "base:PersonAccount" }];
const anna = { id: A, parts: annaParts, types: [{ type: "base:Person", implied: false, displayName: "Anna Arendt" }, { type: "base:PersonAccount", implied: false, displayName: "Zugang anna" }] };
const room = { id: R, parts: [{ attributes: {}, type: "base:Room" }, { attributes: { name: "Raum P" }, type: "base:Structure" }], types: [{ type: "base:Room", implied: false, displayName: "Raum Raum P" }] };
const group = { id: G, parts: [{ attributes: {}, type: "base:Carrier" }, { attributes: { name: "Gruppe G" }, type: "base:Group" }], types: [{ type: "base:Group", implied: false, displayName: "Gruppe Gruppe G" }] };
const carrier = { id: C, parts: [{ attributes: { login: "system" }, type: "base:Account" }, { attributes: { purpose: "module tasks" }, type: "base:AgentAccount" }, { attributes: { key: "tasks:system" }, type: "base:Registered" }] };

test("type names: the listed ones and the form ns:Type; a colon in a text is none", () => {
  assert.equal(isTypeName("base:Carrier"), true);
  assert.equal(isTypeName("rstest:Doc"), true);
  assert.equal(isTypeName("Note: urgent"), false);
  assert.equal(isTypeName("tasks:system"), false, "a carrier's key is no type name");
  assert.equal(isTypeName("X", ["X"]), true);
});

test("names from parts: structure, person, group, carrier; an object only with parts", () => {
  assert.equal(partsName(anna), "Anna Arendt");
  assert.equal(partsName({ id: A, parts: annaParts }), "Anna Arendt", "parts alone are enough");
  assert.equal(partsName(room), "Raum P");
  assert.equal(partsName(group), "Gruppe G");
  assert.equal(partsName(carrier), "tasks:system");
  assert.equal(partsName({ id: C, parts: [{ type: "base:Account", attributes: { login: "system" } }] }), "system");
  assert.equal(partsName({ id: A, parts: [{ type: "base:Person", attributes: { lastName: A } }] }), "", "never a UUID");
  assert.equal(partsName({ id: A }), "");
});

test("displayNameOf: the list's text unless it is a type text; the object's parts then; never the id", () => {
  // the list of base:PersonAccount says "Zugang": the object gives the type "Zugang anna", so the list lacked the login
  assert.equal(displayNameOf({ displayName: "Zugang", id: A, types: ["base:PersonAccount"] }, { type: "base:PersonAccount", object: anna }), "Anna Arendt");
  assert.equal(displayNameOf({ displayName: "Login", id: A, types: ["base:PersonAccount"] }, { type: "base:PersonAccount", object: anna }), "Anna Arendt", "in English too");
  assert.equal(displayNameOf({ displayName: "Raum", id: R, types: ["base:Room"] }, { type: "base:Room", object: room }), "Raum P");
  assert.equal(displayNameOf({ displayName: "base:Carrier", id: C, types: ["base:Carrier"] }, { type: "base:Carrier", object: carrier }), "tasks:system");
  // a name the list gives as the object does stays
  assert.equal(displayNameOf({ displayName: "Gruppe Gruppe G", id: G, types: ["base:Group"] }, { type: "base:Group", object: group }), "Gruppe Gruppe G");
  assert.equal(displayNameOf({ displayName: "Anna Arendt", id: A, types: ["base:Person"] }, { type: "base:Person", object: anna }), "Anna Arendt");
  // an object answer alone (a preset id)
  assert.equal(displayNameOf(anna), "Anna Arendt");
  assert.equal(displayNameOf({ id: "x", types: [{ type: "tasks:Task", implied: false, displayName: "First task" }], parts: [{ type: "tasks:Task", attributes: { subject: "First task" } }] }, { type: "tasks:Task" }), "First task", "a module's type by its rule");
  assert.equal(displayNameOf({ id: A, types: [{ type: "base:Carrier", implied: false, displayName: "base:Carrier" }], parts: [] }), "", "no name: not the type name");
  assert.equal(displayNameOf({ id: A, displayName: A }), "");
  assert.equal(principalName({ id: A, displayName: "Zugang" }, "base:PersonAccount", anna), "Anna Arendt");
  assert.equal(pickerLabel({ id: A, displayName: "base:Carrier" }, "base:Carrier"), A, "pickerLabel keeps its id fallback");
});

test("namedCandidates: one batch read for the page; a failed read keeps the list's names", async () => {
  const api = fakeApi({ "POST /v1/objects/batch": ({ body }) => ({ body: { objects: body.ids.filter((id) => id === A).map(() => anna), missing: body.ids.filter((id) => id !== A) } }) });
  const page = [{ displayName: "Zugang", id: A, types: ["base:PersonAccount"] }, { displayName: "Zugang", id: C, types: ["base:PersonAccount"] }, { id: G, seat: "x:y/z", displayName: "Seat" }];
  const list = await namedCandidates(api, page, "base:PersonAccount");
  assert.deepEqual(list.map((x) => [x.id, x.label]), [[A, "Anna Arendt"], [C, "Zugang"]], "seat groups out; an unread object keeps the list's text");
  assert.deepEqual(api.calls.map((c) => [c.method, c.path, c.body]), [["POST", "/v1/objects/batch", { ids: [A, C] }]]);
  const down = fakeApi({});
  assert.deepEqual((await namedCandidates(down, page, "base:PersonAccount")).map((x) => x.label), ["Zugang", "Zugang"]);
  assert.deepEqual(await namedCandidates(down, [], "base:PersonAccount"), []);
  assert.equal(down.calls.length, 1, "an empty page reads nothing");
});
