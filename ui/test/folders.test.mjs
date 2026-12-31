import { test } from "node:test";
import assert from "node:assert/strict";
import {
  addressFolder, withFolder, readerOf, folderView, orderedChildren, childrenPage, childrenPath, chainOf, underRoot, itemOf, listPage, rootOf,
  hiddenLine, listState, offers, folderActions, itemActions, undoable, takesUpload, takesFiling, movePlan, pickerPath,
  pickerRows, rmdirTexts, unfileQuestion, fileQuestion, refusal, focusAfter, moveIndex, folderDetail, actionLabel,
  folderPage, objectAddress, typeTitlesOf, typeLabel, ofOf, mainType, readPages, BAD_CURSOR,
} from "../lib/folders.js";
import { FOLDER_DE } from "../lib/texts-de.js";

const A = "11111111-1111-4111-8111-111111111111";
const B = "22222222-2222-4222-8222-222222222222";
const C = "33333333-3333-4333-8333-333333333333";
const D = "44444444-4444-4444-8444-444444444444";
const de = (s) => FOLDER_DE[s] ?? s;

test("the address: fo is read as an id, anything else is no folder", () => {
  assert.equal(addressFolder(`#p=dms/main&fo=${A}`), A);
  assert.equal(addressFolder(`#o=${B}&fo=${A.toUpperCase()}&t=x/y`), A);
  assert.equal(addressFolder("#p=dms/main&fo=nope"), null);
  assert.equal(addressFolder("#p=dms/main"), null);
  assert.equal(addressFolder(""), null);
  assert.equal(addressFolder(undefined), null);
});

test("writing fo changes only fo: other parameters keep their place and their raw form", () => {
  assert.equal(withFolder("#p=dms/main&q=rechnung&v=2", A), `#p=dms/main&q=rechnung&v=2&fo=${A}`);
  assert.equal(withFolder(`#p=dms/main&fo=${B}&q=x`, A), `#p=dms/main&fo=${A}&q=x`, "fo keeps its place");
  assert.equal(withFolder(`#p=dms/main&fo=${B}&q=x`, null), "#p=dms/main&q=x", "null removes it");
  assert.equal(withFolder(`#p=x/y&fo=${B}&fo=${C}`, A), `#p=x/y&fo=${A}`, "a second fo goes");
  assert.equal(withFolder("#p=example/main&a=tasks:mine&n=o:abc", A), `#p=example/main&a=tasks:mine&n=o:abc&fo=${A}`, "/ and : stay unencoded");
  assert.equal(withFolder("", A), `#fo=${A}`);
  assert.equal(withFolder(`#o=${C}`, A.toUpperCase()), `#o=${C}&fo=${A}`, "written lower case");
});

test("several blocks: the one whose root lies on the way reads fo, else the first", () => {
  assert.equal(readerOf([A, B], [B, C]), 1);
  assert.equal(readerOf([A, B], [D, C]), 0);
  assert.equal(readerOf([null, B], [B]), 1);
  assert.equal(readerOf([], [A]), -1);
  assert.equal(readerOf([A.toUpperCase()], [A]), 0);
});

test("the tree's order: compartments first in their order, then free subfolders by title", () => {
  // `compartments` of the folder answer, `children` of a page of the subfolders (compartments included)
  const ans = {
    compartments: [{ id: C, key: "contracts", title: "Verträge", name: "Contracts" }, { id: B, key: "pay", title: "Gehaltsnachweise", name: "Pay slips" }],
    children: [{ id: D, name: "zeta", title: "zeta", compartment: null, hasChildren: false }, { id: "55555555-5555-4555-8555-555555555555", name: "Alpha", title: "Alpha", compartment: null, hasChildren: true },
      { id: C, name: "Contracts", title: "Verträge", compartment: "contracts", hasChildren: false }, { id: "bad" }],
  };
  const kids = orderedChildren(ans, "de");
  assert.deepEqual(kids.map((k) => k.title), ["Verträge", "Gehaltsnachweise", "Alpha", "zeta"]);
  assert.deepEqual(kids.map((k) => k.compartment), [true, true, false, false]);
  assert.equal(kids[1].hasChildren, null, "an entry of compartments: unknown until read, shown expandable");
  assert.equal(kids[3].hasChildren, false);
  // compartments come among the children too, naming their key
  const page = childrenPage({ children: [{ id: D, title: "b", compartment: null }, { id: C, title: "Fach", compartment: "contracts" }], next: D });
  assert.deepEqual(page.children.map((k) => [k.title, k.compartment]), [["Fach", true], ["b", false]]);
  assert.equal(page.next, D);
  assert.equal(childrenPage({ children: [], next: null }).next, null);
  assert.equal(childrenPath(A), `/v1/folders/${A}/children`);
  assert.equal(childrenPath(A, D), `/v1/folders/${A}/children?cursor=${D}`);
});

test("a folder answer as the block uses it", () => {
  const f = folderView({
    id: C.toUpperCase(), name: "Akte", title: "Akte", displayName: "Akte", types: ["base:Folder", "base:Room", "base:Structure"],
    coincident: true, room: C.toUpperCase(), kind: "projects:area", compartment: null, compartments: [], parent: B,
    path: [{ id: A, title: "Top" }, { id: B, title: "Mid" }], of: { id: D.toUpperCase(), title: "Projekt X" }, accepts: ["dms:Document"],
    typeTitles: { "dms:Document": "Dokument", "base:Folder": 7 }, frozen: false, hasChildren: true,
    operations: { unfile: { title: "Herausnehmen" }, file: { title: "Ablegen" } },
    _may: { file: true, unfile: true, upload: false, mkdir: true, rename: true, delete: true },
  }, "de", { children: [{ id: D, name: "Sub", title: "Sub", compartment: null, hasChildren: false }], next: A });
  assert.equal(f.id, C);
  assert.equal(f.title, "Akte");
  assert.equal(f.coincident, true);
  assert.equal(f.room, C);
  assert.equal(f.kind, "projects:area");
  assert.deepEqual(f.accepts, ["dms:Document"]);
  assert.deepEqual(f.path.map((s) => s.id), [A, B], "the path holds the ancestors only");
  assert.deepEqual(chainOf(f), [A, B, C]);
  assert.equal(f.parent, B);
  assert.equal(f.hasChildren, true);
  assert.deepEqual(f.children.map((c) => c.id), [D], "the first page of the subfolders");
  assert.equal(f.childrenNext, A, "the cursor of the next page");
  assert.deepEqual(f.titles, { unfile: "Herausnehmen", file: "Ablegen" });
  assert.deepEqual(f.of, { id: D, title: "Projekt X" }, "of is {id, title}");
  assert.deepEqual(f.typeTitles, { "dms:Document": "Dokument" }, "only titles that are text");
  assert.equal(folderView({ name: "x" }), null);
  const plain = folderView({ id: A, name: "Mappe", title: "Mappe", coincident: false, room: null, kind: null, compartment: "contracts",
    compartments: [], parent: null, path: [], accepts: [], frozen: true, hasChildren: false, operations: {}, _may: {} });
  assert.equal(plain.kind, null);
  assert.equal(plain.room, null);
  assert.equal(plain.compartment, true, "a compartment names its key");
  assert.equal(plain.frozen, true);
  assert.equal(plain.accepts, null, "no accepted types: any type");
  assert.deepEqual([plain.children, plain.childrenNext], [[], null], "without a page: no subfolders");
  assert.equal(plain.of, null, "a folder of no object");
  assert.deepEqual(plain.typeTitles, {});
  assert.equal(folderView({ id: A }).may, null, "no _may: every value unknown");
});

test("under the root: the root itself or a folder whose path holds it", () => {
  const f = folderView({ id: C, path: [{ id: A }, { id: B }] });
  assert.equal(underRoot(A, f), true);
  assert.equal(underRoot(C, f), true);
  assert.equal(underRoot(D, f), false);
  assert.equal(underRoot(null, f), true, "without a root every folder");
  assert.equal(underRoot(A, null), false);
  // a chain of ids
  assert.equal(underRoot(A, [A, B, C]), true);
  assert.equal(underRoot(D, [A, B, C]), false);
});

test("the page of an address: p or o, else the fragment without fo", () => {
  assert.equal(folderPage(`#p=dms/main&q=x&fo=${A}`), "p:dms/main");
  assert.equal(folderPage(`#o=${B.toUpperCase()}&fo=${A}&t=x/y`), `o:${B}`);
  assert.equal(folderPage(`#a=_id&n=o:${B}&fo=${A}`), `#a=_id&n=o:${B}`);
  assert.notEqual(folderPage("#p=dms/one"), folderPage("#p=dms/two"));
  assert.equal(objectAddress(A.toUpperCase()), `#a=_id&n=o:${A}`);
  assert.equal(objectAddress("nope"), null);
});

test("entries of the list: title, type and its title, folder references, deleted entries", () => {
  const titles = { "dms:Document": "Dokument", "dms:Binder": "Ordner", "base:Folder": "Mappe" };
  const i = itemOf({ id: A, title: "Rechnung", types: ["dms:Document"], folder: false, _may: { unfile: false, delete: true } }, titles);
  assert.deepEqual([i.title, i.type, i.typeTitle, i.types, i.may, i.folder, i.deleted],
    ["Rechnung", "dms:Document", "Dokument", ["dms:Document"], { unfile: false, delete: true }, false, false]);
  const sub = itemOf({ id: B, title: "Unter", types: ["base:Folder", "base:Structure"], folder: true }, titles);
  assert.deepEqual([sub.folder, sub.type, sub.typeTitle], [true, "base:Folder", "Mappe"]);
  const binder = itemOf({ id: B, title: "Mappe", types: ["base:Folder", "base:Structure", "dms:Binder"], folder: true }, titles);
  assert.deepEqual([binder.folder, binder.type, binder.typeTitle], [true, "dms:Binder", "Ordner"], "the module's folder type, not its supertype");
  assert.equal(itemOf({ id: B, title: "x", types: ["base:Folder"] }).folder, false, "only the server's folder: true makes a folder");
  assert.equal(itemOf({ id: B, title: "x", types: ["x:Unknown"] }, titles).typeTitle, "x:Unknown", "a type without a title: its name");
  assert.equal(itemOf({ id: B, title: "x", types: ["dms:Document"] }).folder, false);
  assert.equal(itemOf({ id: C, title: "Alt", types: ["dms:Document"], deleted: true, _may: { unfile: false, delete: false } }).deleted, true);
  assert.equal(itemOf({ title: "no id" }), null);
  assert.equal(itemOf({ id: D, title: "" }).title, D, "without any title: the id");
  assert.equal(itemOf({ id: D, title: "t" }).type, "", "no types: no type");
  assert.equal(itemOf({ id: D, title: "t" }).typeTitle, "");
  assert.equal(itemOf({ id: D, type: "dms:Binder", types: ["base:Folder", "base:Structure", "dms:Binder", "dms:Record"] }).type, "dms:Binder", "the server's type first");
  assert.equal(itemOf({ id: D, type: "", types: ["dms:Record"] }).type, "dms:Record", "an empty type: the guess");
  // a folder entry as GET /v1/folders and /children give it: `type` beside `types`, null where none is readable
  const entry = { id: D, name: "Acme", title: "Acme", displayName: "Acme", types: ["base:Folder", "base:Structure", "dms:Binder"], type: "dms:Binder", coincident: false, compartment: null, folder: true, of: null, hasChildren: true, _may: { rename: true, delete: false, mkdir: true } };
  assert.equal(itemOf(entry).type, "dms:Binder");
  assert.equal(itemOf({ ...entry, type: null }).type, "dms:Binder", "type null: the guess");
  assert.equal(mainType(["base:Folder", "base:Room", "base:Structure"]), "base:Folder", "only structure types: the first");
  assert.equal(mainType(["base:Folder", "base:Room", "base:Structure", "proj:Area"]), "proj:Area", "a module type before kernel types");
  assert.equal(mainType(["base:Folder", "base:Person", "base:Structure"]), "base:Person", "a kernel type that is no structure type");
  assert.equal(mainType(["base:Room", "base:Structure"]), "base:Room");
  assert.equal(mainType([]), "");
});

test("type titles: strings only, the name where none is given", () => {
  assert.deepEqual(typeTitlesOf({ typeTitles: { "a:B": "Bee", "a:C": "", "a:D": null } }), { "a:B": "Bee" });
  assert.deepEqual(typeTitlesOf({ typeTitles: ["a:B"] }), {});
  assert.deepEqual(typeTitlesOf(null), {});
  assert.equal(typeLabel("a:B", { "a:B": "Bee" }), "Bee");
  assert.equal(typeLabel("a:B", null), "a:B");
  assert.equal(typeLabel("", { "": "x" }), "");
});

test("of: {id, title}, the title only where given, null for no object", () => {
  assert.deepEqual(ofOf({ id: A.toUpperCase(), title: "Kunde" }), { id: A, title: "Kunde" });
  assert.deepEqual(ofOf({ id: A }), { id: A, title: null }, "an object the person cannot read: the id alone");
  assert.equal(ofOf(null), null);
  assert.equal(ofOf(A), null, "a bare id is not the kernel's shape");
});

test("pages of a list: one more after those loaded, each id once", async () => {
  const pages = { "": { rows: [{ id: 1 }], next: "a" }, a: { rows: [{ id: 1 }, { id: 2 }], next: "b" }, b: { rows: [{ id: 3 }], next: null } };
  const calls = [];
  const read = async (c) => { calls.push(c); return pages[c ?? ""]; };
  const rowsOf = (p) => p.rows;
  const one = await readPages(read, { rows: [{ id: 1 }], next: "a", pages: 1, rowsOf });
  assert.deepEqual([one.rows.map((r) => r.id), one.next, one.pages, one.restarted], [[1, 2], "b", 2, false]);
  assert.deepEqual(calls, ["a"]);
  const all = await readPages(read, { upTo: 5, rowsOf });
  assert.deepEqual([all.rows.map((r) => r.id), all.next, all.pages, all.last], [[1, 2, 3], null, 3, pages.b], "up to the end of the list");
});

test("an opaque cursor the server does not know: the list anew from its start up to the same count, once", async () => {
  const bad = Object.assign(new Error("bad"), { error_id: BAD_CURSOR });
  const calls = [];
  // the list changed: page 1 now holds 7 and 8, page 2 holds 9, page 3 holds 10
  const fresh = { "": { rows: [{ id: 7 }, { id: 8 }], next: "n1" }, n1: { rows: [{ id: 9 }], next: "n2" }, n2: { rows: [{ id: 10 }], next: "n3" } };
  const read = async (c) => { calls.push(c); if (c === "old") throw bad; return fresh[c ?? ""]; };
  const got = await readPages(read, { rows: [{ id: 1 }, { id: 2 }], next: "old", pages: 2, upTo: 3, rowsOf: (p) => p.rows, base: [{ id: 0 }] });
  assert.deepEqual(got.rows.map((r) => r.id), [0, 7, 8, 9, 10], "replaced, in the server's order, after the base");
  assert.deepEqual([got.pages, got.next, got.restarted], [3, "n3", true], "the same count of pages as wanted");
  assert.deepEqual(calls, ["old", null, "n1", "n2"]);
  // a second refusal while reading anew: the failure
  const twice = async (c) => { if (c) throw bad; return { rows: [{ id: 1 }], next: "x" }; };
  await assert.rejects(readPages(twice, { next: "y", pages: 1, upTo: 3, rowsOf: (p) => p.rows }), (e) => e === bad);
  await assert.rejects(readPages(async () => { throw bad; }, { rowsOf: (p) => p.rows }), (e) => e === bad, "without a cursor: the failure");
  const other = Object.assign(new Error("gone"), { error_id: "object.not_found" });
  await assert.rejects(readPages(async () => { throw other; }, { next: "c", pages: 1, rowsOf: (p) => p.rows }), (e) => e === other, "another refusal is not retried");
  // an answer that came too late is dropped
  let late = false;
  assert.equal(await readPages(async () => { late = true; return { rows: [{ id: 1 }], next: null }; }, { rowsOf: (p) => p.rows, stale: () => late }), null);
  let gone = false;
  assert.equal(await readPages(async (c) => { if (c) { gone = true; throw bad; } return { rows: [], next: null }; }, { next: "c", pages: 1, rowsOf: (p) => p.rows, stale: () => gone }), null,
    "stale before reading anew: nothing more is read");
});

test("a page of a list: rows, hidden, the next cursor of the body, the type titles", () => {
  assert.deepEqual(listPage({ items: [1], hidden: 3, next: "c2", typeTitles: { "a:B": "Bee" } }), { rows: [1], hidden: 3, next: "c2", typeTitles: { "a:B": "Bee" } });
  assert.deepEqual(listPage({ items: [], hidden: 2, next: null }), { rows: [], hidden: 2, next: null, typeTitles: {} });
  assert.deepEqual(listPage({ folders: [1], next: "x" }), { rows: [1], hidden: 0, next: "x", typeTitles: {} });
  assert.equal(listPage({ items: [], hidden: -1 }).hidden, 0);
  assert.equal(listPage({ items: [], hidden: "2" }).hidden, 0);
  assert.deepEqual(listPage(null), { rows: [], hidden: 0, next: null, typeTitles: {} });
});

test("roots of GET /v1/folders: the object they belong to as {id, title}, hasChildren", () => {
  assert.deepEqual(rootOf({ id: A, name: "Akte", title: "Akte", coincident: false, compartment: null, folder: true, of: { id: B.toUpperCase(), title: "Kunde" }, hasChildren: true, _may: { rename: true, delete: false, mkdir: true } }),
    { id: A, title: "Akte", of: { id: B, title: "Kunde" }, coincident: false, hasChildren: true, may: { rename: true, delete: false, mkdir: true } });
  assert.equal(rootOf({ id: A, name: "Frei", of: null }).of, null);
  assert.equal(rootOf({ id: A, name: "Frei" }).hasChildren, null);
  assert.equal(rootOf({ id: A, name: "R", coincident: true }).coincident, true);
  assert.equal(rootOf(null), null);
});

test("the line about entries one cannot read: three wordings, each with its singular, none at 0", () => {
  assert.equal(hiddenLine(0, {}), null);
  assert.equal(hiddenLine(undefined, {}), null);
  assert.equal(hiddenLine(1, {}), "1 more entry you cannot read");
  assert.equal(hiddenLine(4, {}), "4 more entries you cannot read");
  assert.equal(hiddenLine(1, { empty: true }), "1 entry you cannot read");
  assert.equal(hiddenLine(2, { empty: true }), "2 entries you cannot read");
  assert.equal(hiddenLine(1, { searching: true, empty: true }), "In all, 1 entry in this folder you cannot read");
  assert.equal(hiddenLine(7, { searching: true }), "In all, 7 entries in this folder you cannot read");
  assert.equal(hiddenLine(1, {}, de), "1 weiterer Eintrag, für dich nicht lesbar");
  assert.equal(hiddenLine(3, { empty: true }, de), "3 Einträge, für dich nicht lesbar");
  assert.equal(hiddenLine(1, { searching: true }, de), "In dieser Mappe insgesamt 1 Eintrag, der für dich nicht lesbar ist");
  assert.equal(hiddenLine(5, { searching: true }, de), "In dieser Mappe insgesamt 5 Einträge, die für dich nicht lesbar sind");
});

test("the states of the list: empty, empty but hidden entries, no hits", () => {
  assert.deepEqual(listState({ rows: 0, hidden: 0 }), { empty: "This folder is empty.", noHits: null, hidden: null });
  assert.deepEqual(listState({ rows: 0, hidden: 2 }), { empty: null, noHits: null, hidden: "2 entries you cannot read" });
  assert.deepEqual(listState({ rows: 0, hidden: 1, q: " zz " }), { empty: null, noHits: "No hits for “zz”", hidden: "In all, 1 entry in this folder you cannot read" });
  assert.deepEqual(listState({ rows: 3, hidden: 1 }), { empty: null, noHits: null, hidden: "1 more entry you cannot read" });
  assert.equal(listState({ rows: 0, q: "x" }, de).noHits, "Keine Treffer für „x“");
});

test("_may: only an explicit false leaves an entry out; missing is unknown", () => {
  assert.equal(offers(null, "file"), true);
  assert.equal(offers({}, "file"), true);
  assert.equal(offers({ file: true }, "file"), true);
  assert.equal(offers({ file: false }, "file"), false);
  assert.equal(offers({ file: 0 }, "file"), true, "only the value false");
});

const ids = (acts) => acts.map((a) => a.id);

test("actions of a folder: all with an unknown _may, by _may, none when frozen or read only", () => {
  const sub = folderView({ id: B, name: "Sub", parent: A });
  assert.deepEqual(ids(folderActions(sub)), ["add", "upload", "mkdir", "rename", "rmdir"]);
  assert.deepEqual(ids(folderActions(sub, { root: true })), ["add", "upload", "mkdir"], "the root is neither renamed nor deleted here");
  const comp = folderView({ id: B, name: "Fach", compartment: "contracts" });
  assert.deepEqual(ids(folderActions(comp)), ["add", "upload", "mkdir"], "compartments are neither renamed nor deleted");
  assert.deepEqual(ids(folderActions(sub, { node: { compartment: true } })), ["add", "upload", "mkdir"]);
  const limited = folderView({ id: B, name: "S", _may: { file: false, upload: false, mkdir: true, rename: false, delete: true } });
  assert.deepEqual(ids(folderActions(limited)), ["mkdir", "rmdir"]);
  assert.deepEqual(folderActions(folderView({ id: B, frozen: true })), []);
  assert.deepEqual(folderActions(sub, { readOnly: true }), []);
  // a subfolder not read yet: its _may from the parent's answer
  const unread = { ...sub, may: null };
  assert.deepEqual(ids(folderActions(unread, { node: { may: { rename: false } } })), ["add", "upload", "mkdir", "rmdir"]);
  assert.deepEqual(folderActions(sub).map((a) => a.group), ["folder", "folder", "folder", "folder", "folder"]);
});

test("coincident folders: the module's titles replace the frame's words, never Delete object…", () => {
  const room = folderView({ id: A, name: "Raum", coincident: true, operations: { file: { title: "Einsortieren" }, unfile: { title: "Aussortieren" }, mkdir: { title: "Unterraum" }, rmdir: { title: "Raum auflösen" } } });
  const acts = folderActions(room, { root: false });
  assert.deepEqual(acts.map((a) => a.label), ["Einsortieren", "Upload…", "Unterraum", "Rename", "Raum auflösen"]);
  const item = itemOf({ id: B, title: "x" });
  assert.deepEqual(itemActions(room, item).map((a) => a.label), ["Delete object…", "File in…", "Move to…", "Aussortieren"]);
  assert.equal(actionLabel(folderView({ id: A, operations: { unfile: { title: "X" } } }), "unfile", "Remove from folder"), "Remove from folder", "an orthogonal folder keeps the frame's words");
  assert.equal(actionLabel(room, "unfile", "Remove from folder", de), "Aussortieren");
  assert.equal(actionLabel(folderView({ id: A, coincident: true }), "unfile", "Remove from folder", de), "Aus Mappe nehmen");
  const up = folderView({ id: A, coincident: true, operations: { upload: { title: "Einreichen" } } });
  assert.equal(actionLabel(up, "upload", "Upload…"), "Upload…", "uploading keeps the frame's word");
});

test("actions of an entry: delete object and the folder group; frozen keeps filing elsewhere", () => {
  const f = folderView({ id: A, name: "M" });
  const item = itemOf({ id: B, title: "x" });
  const acts = itemActions(f, item);
  assert.deepEqual(ids(acts), ["delete", "fileIn", "move", "unfile"]);
  assert.deepEqual(acts.map((a) => a.group), ["object", "folder", "folder", "folder"]);
  assert.deepEqual(ids(itemActions(f, itemOf({ id: B, _may: { delete: false, unfile: false } }))), ["fileIn"]);
  assert.deepEqual(ids(itemActions(folderView({ id: A, frozen: true }), item)), ["delete", "fileIn"]);
  assert.deepEqual(ids(itemActions(folderView({ id: A, _may: { unfile: false } }), item)), ["delete", "fileIn"]);
  assert.deepEqual(ids(itemActions(f, item, { readOnly: true })), ["delete", "fileIn"]);
  assert.deepEqual(itemActions(f, itemOf({ id: B, deleted: true })), [], "a deleted entry offers nothing");
  assert.deepEqual(itemActions(f, null), []);
  assert.deepEqual(itemActions(f, item, {}, de).map((a) => a.label), ["Objekt löschen…", "Ablegen in…", "Verschieben nach…", "Aus Mappe nehmen"]);
});

test("undo, upload and filing targets follow _may and frozen", () => {
  assert.equal(undoable(folderView({ id: A })), true);
  assert.equal(undoable(folderView({ id: A, _may: { file: false } })), false);
  assert.equal(undoable(folderView({ id: A, coincident: true })), false, "no undo at a coincident folder");
  assert.equal(takesUpload(folderView({ id: A })), true);
  assert.equal(takesUpload(folderView({ id: A, _may: { upload: false } })), false);
  assert.equal(takesUpload(folderView({ id: A, frozen: true })), false);
  assert.equal(takesUpload(folderView({ id: A }), { readOnly: true }), false);
  assert.equal(takesFiling({ id: A, may: null, frozen: false }), true, "not read yet: unknown, offered");
  assert.equal(takesFiling(folderView({ id: A, _may: { file: false } })), false);
});

test("moving: one order between orthogonal folders, two steps when one is coincident", () => {
  const a = folderView({ id: A }), b = folderView({ id: B }), r = folderView({ id: C, coincident: true });
  assert.deepEqual(movePlan(a, b, D), { kind: "order", body: { ops: [
    { op: "unlink", id: A, end: "items", target: D },
    { op: "link", reference: "base:Folder.items", from: B, to: D },
  ] } });
  assert.deepEqual(movePlan(a, r, D), { kind: "steps" });
  assert.deepEqual(movePlan(r, b, D), { kind: "steps" });
});

test("the picker of Add…: the accepted type's list, else the search after a first word", () => {
  assert.equal(pickerPath(["dms:Document", "mail:Mail"], "mail:Mail", "rech"), "/v1/types/mail%3AMail/objects?q=rech&prefix=true");
  assert.equal(pickerPath(["dms:Document"], null, ""), "/v1/types/dms%3ADocument/objects");
  assert.equal(pickerPath(["dms:Document"], "other:T", "x"), "/v1/types/dms%3ADocument/objects?q=x&prefix=true", "only an accepted type");
  assert.equal(pickerPath(null, null, "  "), null, "the search needs a word");
  assert.equal(pickerPath([], null, "garten"), "/v1/search?q=garten&prefix=true");
  assert.deepEqual(pickerRows({ hits: [{ id: A, displayName: "Garden", types: ["wiki:Page"] }] }).map((r) => [r.title, r.type, r.typeTitle]), [["Garden", "wiki:Page", "wiki:Page"]]);
  assert.deepEqual(pickerRows({ items: [{ id: A, title: "Garten", types: ["wiki:Page"] }] }, { "wiki:Page": "Seite" }).map((r) => r.typeTitle), ["Seite"], "the folder's typeTitles label the types");
  assert.deepEqual(pickerRows([{ id: B, displayName: "Doc" }]).map((r) => r.title), ["Doc"]);
  assert.deepEqual(pickerRows({}), []);
});

test("deleting a subfolder: orthogonal says what goes, coincident is neutral", () => {
  const f = folderView({ id: A, name: "Alt" });
  assert.deepEqual(rmdirTexts(f, "Alt", ["1 part is deleted with it."]), { question: "Delete Alt?", lines: ["Subfolders are deleted with it; filed objects stay.", "1 part is deleted with it."] });
  assert.deepEqual(rmdirTexts(folderView({ id: A, coincident: true }), "R", ["x"]), { question: "Delete R?", lines: [] });
  assert.deepEqual(rmdirTexts(folderView({ id: A, coincident: true, operations: { rmdir: { title: "Raum auflösen" } } }), "R"), { question: "Raum auflösen", lines: [] });
  assert.equal(rmdirTexts(f, "Alt", [], de).question, "Alt löschen?");
});

test("confirmations at coincident folders", () => {
  const room = folderView({ id: A, coincident: true, operations: { unfile: { title: "Entfernen" } } });
  const u = unfileQuestion(room, "Projektraum", de);
  assert.equal(u.question, "Aus Projektraum nehmen?");
  assert.match(u.text, /^Die Freigabe über diesen Raum endet\./);
  assert.equal(u.confirm, "Entfernen");
  assert.equal(unfileQuestion(folderView({ id: A, coincident: true }), "R").confirm, "Remove from folder");
  assert.deepEqual(fileQuestion("Projektraum", de), { question: "In Projektraum ablegen?", text: "Was hier abgelegt wird, wird für alle mit Rechten in diesem Raum sichtbar." });
});

test("refusals the block treats specially", () => {
  assert.deepEqual(refusal({ error_id: "folder.coincident" }), { readOnly: true, reload: false, relist: false });
  assert.deepEqual(refusal({ error_id: "folder.compartment_fixed" }), { readOnly: false, reload: true, relist: false });
  assert.deepEqual(refusal({ error_id: "object.frozen" }), { readOnly: false, reload: true, relist: false });
  assert.deepEqual(refusal({ error_id: "folder.item_unknown" }), { readOnly: false, reload: false, relist: true });
  assert.deepEqual(refusal({ error_id: "object.last_room" }), { readOnly: false, reload: false, relist: false });
  assert.deepEqual(refusal(null), { readOnly: false, reload: false, relist: false });
});

test("focus after an entry left: the next, else the one before, else the empty message", () => {
  assert.equal(focusAfter([A, B, C], B), C);
  assert.equal(focusAfter([A, B, C], C), B);
  assert.equal(focusAfter([A], A), -1);
  assert.equal(focusAfter([], A), -1);
});

test("keys of lists and trees", () => {
  assert.equal(moveIndex("ArrowDown", 0, 3), 1);
  assert.equal(moveIndex("ArrowDown", 2, 3), 2);
  assert.equal(moveIndex("ArrowDown", -1, 3), 0);
  assert.equal(moveIndex("ArrowUp", 0, 3), 0);
  assert.equal(moveIndex("Home", 2, 3), 0);
  assert.equal(moveIndex("End", 0, 3), 2);
  assert.equal(moveIndex("Enter", 0, 3), null);
  assert.equal(moveIndex("ArrowDown", 0, 0), null);
  assert.equal(folderDetail("page"), "page");
  assert.equal(folderDetail("x"), "pane");
});

test("every text of the block has a German form", () => {
  for (const k of ["Folders", "This folder is empty.", "Add…", "File in…", "Move to…", "Folder", "Remove from folder", "Removed from folder.", "Undo",
    "Filed again.", "Delete object…", "New subfolder", "Rename", "Delete subfolder…", "Now in both folders.", "Upload…", "This folder is not available to you.",
    "To the root", "The entry is gone.", "Try again", "Not available on this server", "Frozen", "Room", "deleted"]) assert.ok(FOLDER_DE[k], k);
  assert.equal(FOLDER_DE.Folder, "Mappe");
});
