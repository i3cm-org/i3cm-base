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
import { namedCandidates, principalName, pickerCandidates } from "../lib/principal-search.js";
import { fakeApi } from "../lib/testing.js";

const A = "11111111-1111-4111-8111-111111111111", G = "22222222-2222-4222-8222-222222222222", R = "44444444-4444-4444-8444-444444444444";
const C = "33333333-3333-4333-8333-333333333333", X = "55555555-5555-4555-8555-555555555555";
// an id of another object (not the entry's own)
const FOREIGN = "66666666-6666-4666-8666-666666666666";
const annaParts = [{ attributes: { login: "anna" }, type: "base:Account" }, { attributes: {}, type: "base:Carrier" },
  { attributes: { firstName: "Anna", lastName: "Arendt" }, type: "base:Person" }, { attributes: {}, type: "base:PersonAccount" }];
const anna = { id: A, parts: annaParts, types: [{ type: "base:Person", implied: false, displayName: "Anna Arendt" }, { type: "base:PersonAccount", implied: false, displayName: "Zugang anna" }] };
const room = { id: R, parts: [{ attributes: {}, type: "base:Room" }, { attributes: { name: "Raum P" }, type: "base:Structure" }], types: [{ type: "base:Room", implied: false, displayName: "Raum Raum P" }] };
const group = { id: G, parts: [{ attributes: {}, type: "base:Carrier" }, { attributes: { name: "Gruppe G" }, type: "base:Group" }], types: [{ type: "base:Group", implied: false, displayName: "Gruppe Gruppe G" }] };
const carrier = { id: C, parts: [{ attributes: { login: "system" }, type: "base:Account" }, { attributes: { purpose: "module tasks" }, type: "base:AgentAccount" }, { attributes: { key: "tasks:system" }, type: "base:Registered" }] };

test("type names: only the ones known for the entry; the form ns:Name alone is none", () => {
  assert.equal(isTypeName("base:Carrier", ["base:Carrier"]), true);
  assert.equal(isTypeName("X", ["X"]), true);
  assert.equal(isTypeName("rstest:Doc"), false, "no pattern: unknown, it is a text");
  assert.equal(isTypeName("acme:Main", ["base:Group", "base:Carrier"]), false);
  assert.equal(isTypeName("Note: urgent", ["base:Carrier"]), false);
  assert.equal(isTypeName("tasks:system", ["base:Registered"]), false, "a carrier's key is no type name");
});

test("displayNameOf: a name of the form ns:Name stays unless it is a type the entry, its object or its parts name", () => {
  assert.equal(displayNameOf({ id: G, displayName: "acme:Main", types: ["base:Group"] }, { type: "base:Group" }), "acme:Main");
  assert.equal(displayNameOf({ id: G, types: [{ type: "base:Group", implied: false, displayName: "acme:Main" }], parts: [{ type: "base:Group", attributes: {} }] }), "acme:Main");
  // the listed type, a type of the entry, a type of the object's answer, a type of a part
  assert.equal(displayNameOf({ id: C, displayName: "base:Carrier" }, { type: "base:Carrier" }), "");
  assert.equal(displayNameOf({ id: C, displayName: "base:Account", types: ["base:Account"] }), "");
  assert.equal(displayNameOf({ id: C, displayName: "base:Registered" }, { object: carrier }), "tasks:system");
  assert.equal(displayNameOf({ id: C, types: [{ type: "base:AgentAccount", implied: true, displayName: "base:Registered" }], parts: [{ type: "base:Registered", attributes: {} }] }), "");
});

test("displayNameOf: an id of another object as a name is none either", () => {
  assert.equal(displayNameOf({ id: A, displayName: FOREIGN }), "");
  assert.equal(displayNameOf({ id: A, displayName: FOREIGN.toUpperCase(), title: "Sales" }), "Sales");
  assert.equal(displayNameOf({ id: A, parts: [{ type: "base:Group", attributes: { name: FOREIGN } }], types: [{ type: "base:Group", implied: false, displayName: FOREIGN }] }), "");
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

test("displayNameOf: the object names the entry before the list's text; a room by its structure's name; never the id", () => {
  // the list of base:PersonAccount says "Zugang": the object gives the type "Zugang anna", so the list lacked the login
  assert.equal(displayNameOf({ displayName: "Zugang", id: A, types: ["base:PersonAccount"] }, { type: "base:PersonAccount", object: anna }), "Anna Arendt");
  assert.equal(displayNameOf({ displayName: "Login", id: A, types: ["base:PersonAccount"] }, { type: "base:PersonAccount", object: anna }), "Anna Arendt", "in English too");
  // asked by base:Room: the name of base:Structure, before the type's "Raum Raum P" (the rule `Raum { $name }`)
  assert.equal(displayNameOf({ displayName: "Raum", id: R, types: ["base:Room"] }, { type: "base:Room", object: room }), "Raum P");
  assert.equal(displayNameOf(room, { type: "base:Structure" }), "Raum P");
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
  assert.deepEqual(pickerCandidates([{ id: A, displayName: "base:Carrier" }], "base:Carrier").map((x) => x.label), [""], "no name: no label, not the id");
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

// A group "Vertrieb" (de.ftl `base-Group-name = Gruppe { $name }`; `name` is an attribute of base:Group, so
// its list renders the whole rule) and a company with a module's type whose rule names the company's name
// (a type that requires base:Company renders the host's attributes in its list).
const sales = { id: G, types: [{ type: "base:Group", implied: false, displayName: "Gruppe Vertrieb" }, { type: "base:Carrier", implied: true, displayName: "base:Carrier" }],
  parts: [{ attributes: {}, type: "base:Carrier" }, { attributes: { name: "Vertrieb" }, type: "base:Group" }] };
const acme = { id: X, types: [{ type: "base:Company", implied: false, displayName: "Acme GmbH" }, { type: "crm:Customer", implied: false, displayName: "Kunde Acme GmbH" }],
  parts: [{ attributes: { name: "Acme GmbH" }, type: "base:Company" }, { attributes: { number: "K-1" }, type: "crm:Customer" }] };

test("displayNameOf: an entry has one name in a search, as a preset id and in the holder picker", () => {
  const search = displayNameOf({ displayName: "Gruppe Vertrieb", id: G, types: ["base:Group"] }, { type: "base:Group", object: sales });
  assert.equal(search, "Gruppe Vertrieb");
  assert.equal(displayNameOf(sales, { type: ["base:PersonAccount", "base:Group"] }), search, "a preset id of a picker of people and groups");
  assert.equal(displayNameOf(sales), search, "an object answer alone");
  assert.equal(displayNameOf({ displayName: "base:Carrier", id: G, types: ["base:Carrier"] }, { type: "base:Carrier", object: sales }), search, "listed as base:Carrier");
  // a module's type at a company: the type asked by (a picker's ref-type) names it everywhere
  assert.equal(displayNameOf({ displayName: "Kunde Acme GmbH", id: X, types: ["crm:Customer"] }, { type: "crm:Customer", object: acme }), "Kunde Acme GmbH");
  assert.equal(displayNameOf(acme, { type: "crm:Customer" }), "Kunde Acme GmbH");
  // a person: by base:Person, whatever it was listed by
  assert.equal(displayNameOf({ displayName: "base:Carrier", id: A, types: ["base:Carrier"] }, { type: "base:Carrier", object: anna }), "Anna Arendt");
  assert.equal(displayNameOf(anna, { type: ["base:PersonAccount", "base:Group"] }), "Anna Arendt");
});

test("displayNameOf: a principal type's rule rendered without its attribute is a type text, also where the object gives the same", () => {
  // base:Account not readable: the list and the object both say "Zugang"; the person's names are readable
  const hidden = { id: A, types: [{ type: "base:Person", implied: false, displayName: "Anna Arendt" }, { type: "base:PersonAccount", implied: false, displayName: "Zugang" }],
    parts: annaParts.filter((p) => p.type !== "base:Account") };
  assert.equal(displayNameOf({ displayName: "Zugang", id: A, types: ["base:PersonAccount"] }, { type: "base:PersonAccount", object: hidden }), "Anna Arendt");
  // asked by base:Carrier, a principal type: the one-word text of base:PersonAccount is a type text too
  assert.equal(displayNameOf({ displayName: "base:Carrier", id: A, types: ["base:Carrier"] }, { type: "base:Carrier", object: hidden }), "Anna Arendt");
  // one word that the parts name too is a name
  const one = { id: G, types: [{ type: "base:Group", implied: false, displayName: "Vertrieb" }], parts: [{ type: "base:Group", attributes: { name: "Vertrieb" } }] };
  assert.equal(displayNameOf({ displayName: "Vertrieb", id: G, types: ["base:Group"] }, { type: "base:Group", object: one }), "Vertrieb");
  const short = { id: X, types: [{ type: "crm:Customer", implied: false, displayName: "ACME" }], parts: [{ type: "base:Company", attributes: { name: "Acme Corporation" } }] };
  assert.equal(displayNameOf(short, { type: "crm:Customer" }), "ACME");
  // without parts that name the object, the type's text is what there is
  assert.equal(displayNameOf({ id: R, types: [{ type: "base:Room", implied: false, displayName: "Raum" }], parts: [{ type: "base:Room", attributes: {} }] }, { type: "base:Room" }), "Raum");
});

test("namedCandidates: the batch read takes the signal of the list", async () => {
  const seen = [];
  const api = async (path, init = {}) => { seen.push([init.method ?? "GET", path, init.signal ?? null]); return { ok: true, status: 200, json: async () => ({ objects: [anna], missing: [] }) }; };
  const ctl = new AbortController();
  const list = await namedCandidates(api, [{ displayName: "Zugang", id: A, types: ["base:PersonAccount"] }], "base:PersonAccount", { signal: ctl.signal });
  assert.deepEqual(list.map((x) => x.label), ["Anna Arendt"]);
  assert.deepEqual(seen, [["POST", "/v1/objects/batch", ctl.signal]]);
  // aborted: the abort is passed on, not the list's names
  const gone = async (path, init = {}) => { if (init.signal?.aborted) throw new DOMException("aborted", "AbortError"); return { json: async () => ({ objects: [] }) }; };
  ctl.abort();
  await assert.rejects(namedCandidates(gone, [{ displayName: "Zugang", id: A }], "base:PersonAccount", { signal: ctl.signal }), { name: "AbortError" });
});

test("displayNameOf: a module's type keeps its display name; a single word is no type text there", () => {
  // one word the parts do not name: a module's rule is not known to have the form "word { $attribute }"
  const apollo = { id: X, types: [{ type: "crm:Project", implied: false, displayName: "Apollo" }], parts: [{ type: "base:Company", attributes: { name: "Acme GmbH" } }, { type: "crm:Project", attributes: { code: "Apollo" } }] };
  assert.equal(displayNameOf(apollo, { type: "crm:Project" }), "Apollo");
  assert.equal(displayNameOf({ displayName: "Apollo", id: X, types: ["crm:Project"] }, { type: "crm:Project", object: apollo }), "Apollo");
  const k1 = { id: X, types: [{ type: "base:Company", implied: false, displayName: "Acme GmbH" }, { type: "crm:Customer", implied: false, displayName: "K-1" }], parts: [{ type: "base:Company", attributes: { name: "Acme GmbH" } }, { type: "crm:Customer", attributes: { number: "K-1" } }] };
  assert.equal(displayNameOf(k1, { type: "crm:Customer" }), "K-1");
  const contact = { id: A, types: [{ type: "crm:Contact", implied: false, displayName: "Kontakt" }], parts: [{ type: "base:Person", attributes: { firstName: "Anna", lastName: "Arendt" } }, { type: "crm:Contact", attributes: {} }] };
  assert.equal(displayNameOf(contact, { type: "crm:Contact" }), "Kontakt", "the module's text as it renders it");
});

test("displayNameOf: a module's type at a person shows its rule; the person first only for no type or a principal type", () => {
  const contact = { id: A, parts: [...annaParts, { type: "crm:Contact", attributes: { number: "C-7" } }],
    types: [...anna.types, { type: "crm:Contact", implied: false, displayName: "Kontakt C-7" }] };
  assert.equal(displayNameOf(contact, { type: "crm:Contact" }), "Kontakt C-7");
  assert.equal(displayNameOf({ displayName: "Kontakt C-7", id: A, types: ["crm:Contact"] }, { type: "crm:Contact", object: contact }), "Kontakt C-7");
  assert.equal(displayNameOf(contact), "Anna Arendt", "no type asked");
  assert.equal(displayNameOf(contact, { type: "base:PersonAccount" }), "Anna Arendt");
  assert.equal(displayNameOf(contact, { type: "base:Carrier" }), "Anna Arendt");
  assert.equal(displayNameOf(contact, { type: "base:Account" }), "Anna Arendt");
});

test("displayNameOf: a module's room type keeps the name of its own rule", () => {
  const lab = { id: R, parts: [...room.parts, { type: "lab:Lab", attributes: { code: "L2" } }],
    types: [...room.types, { type: "lab:Lab", implied: false, displayName: "Labor L2" }] };
  assert.equal(displayNameOf(lab, { type: "lab:Lab" }), "Labor L2");
  assert.equal(displayNameOf({ displayName: "Labor L2", id: R, types: ["lab:Lab"] }, { type: "lab:Lab", object: lab }), "Labor L2");
  assert.equal(displayNameOf(lab, { type: "base:Room" }), "Raum P", "asked by base:Room: the structure's name");
  assert.equal(displayNameOf(lab), "Raum P", "no type asked: the parts");
});

test("displayNameOf: base:AgentAccount is a principal type; its rule without the login is a type text", () => {
  const agent = { id: C, types: [{ type: "base:AgentAccount", implied: false, displayName: "Agent" }],
    parts: [{ attributes: { purpose: "module tasks" }, type: "base:AgentAccount" }, { attributes: { key: "tasks:system" }, type: "base:Registered" }] };
  assert.equal(displayNameOf({ id: C }, { type: "base:AgentAccount", object: agent }), "tasks:system");
  assert.equal(displayNameOf({ id: C, displayName: "Agent" }, { type: "base:AgentAccount", object: agent }), "tasks:system");
  const read = { ...agent, types: [{ type: "base:AgentAccount", implied: false, displayName: "Agent system" }] };
  assert.equal(displayNameOf({ id: C }, { type: "base:AgentAccount", object: read }), "Agent system", "with the login readable the rule is the name");
});

test("displayNameOf and partsName: a text containing a UUID, or the own id, is no name", () => {
  assert.equal(partsName({ id: R, parts: [{ type: "base:Structure", attributes: { name: `Raum ${R}` } }] }), "");
  assert.equal(partsName({ id: R, parts: [{ type: "base:Structure", attributes: { name: `Raum ${FOREIGN}` } }] }), "", "any UUID");
  assert.equal(displayNameOf({ id: A, displayName: `Zugang ${A}` }), "");
  assert.equal(displayNameOf({ id: "c-1", displayName: "c-1" }), "", "the own id, also when it is no UUID");
  assert.equal(displayNameOf({ id: "1", displayName: "Raum 1" }), "Raum 1", "a short id that is no UUID rules out only itself");
  assert.equal(displayNameOf({ id: A, types: [{ type: "base:PersonAccount", implied: false, displayName: `Zugang ${A.toUpperCase()}` }], parts: annaParts }), "Anna Arendt");
});

test("displayNameOf: a structure type asked reads the name at base:Room or base:Folder where base:Structure has none", () => {
  const room = { id: R, types: [{ type: "base:Room", implied: false, displayName: "Room P" }], parts: [{ type: "base:Room", attributes: { name: "P" } }] };
  assert.equal(displayNameOf({ id: R }, { type: "base:Room", object: room }), "P");
  const folder = { id: X, types: [{ type: "base:Folder", implied: false, displayName: "Folder Q" }], parts: [{ type: "base:Structure", attributes: {} }, { type: "base:Folder", attributes: { name: "Q" } }] };
  assert.equal(displayNameOf({ id: X }, { type: "base:Folder", object: folder }), "Q");
});
