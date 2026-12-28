// The decisions of the building block <base-folder> without DOM: the address parameter `fo`, the
// shape of the kernel's folder answers as the block uses them, the tree's order, the line about
// entries the person cannot read, which actions a folder or an entry offers (`_may`), and the
// orders of moving. ui/components/folder.js renders what this decides.
//
// Words: a folder here is a `base:Folder` of the kernel (a folder of its own, with compartments,
// subfolders and filed objects), not the folder of an object in an aspect tree (`f:<id>:<key>`).
import { fill, plural } from "./frame-texts.js";

/** The feature of `GET /v1/version` without which the block shows only a note. */
export const FOLDER_FEATURE = "folders";
/** The address parameter that names the folder selected (reserved by the frame). */
export const FOLDER_PARAM = "fo";
/** The key in `history.state` that marks an entry a <base-folder> wrote (its page's key as value). */
export const FOLDER_STATE = "i3cmFolder";
/** At most this many steps up through `parent` when an answer names no `path`. */
export const MAX_CLIMB = 16;
/** The reference of filed objects (`items` of `base:Folder`), for orders. */
export const ITEMS_REFERENCE = "base:Folder.items";
/** The values of `detail`; anything else is `pane`. */
export const FOLDER_DETAILS = Object.freeze(["pane", "page", "none"]);
export const folderDetail = (value) => (FOLDER_DETAILS.includes(value) ? value : "pane");

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
/** Whether `id` is an object id (folders are objects). */
export const isId = (id) => typeof id === "string" && UUID.test(id);
const str = (v) => (typeof v === "string" && v ? v : null);
/** The stable address of an object in the frame (`#a=_id&n=o:<id>`), or null for anything that is no object id. */
export const objectAddress = (id) => (isId(id) ? `#a=_id&n=o:${id.toLowerCase()}` : null);

// ---- the address ---------------------------------------------------------------------------------

/** The parameters of a fragment as `[key, raw value]` pairs, in their order (values not decoded). */
function pairs(hash) {
  const s = String(hash ?? "").replace(/^#/, "");
  if (!s) return [];
  return s.split("&").filter(Boolean).map((p) => { const i = p.indexOf("="); return i < 0 ? [p, ""] : [p.slice(0, i), p.slice(i + 1)]; });
}
const decode = (v) => { try { return decodeURIComponent(v); } catch { return v; } };

/** The folder the address selects (`fo=<id>`, lower case), or null without one or for a value that is no id. */
export function addressFolder(hash) {
  const p = pairs(hash).find(([k]) => k === FOLDER_PARAM);
  if (!p) return null;
  const v = decode(p[1]);
  return isId(v) ? v.toLowerCase() : null;
}

/**
 * The fragment with `fo` set to `id` (null removes it). Only `fo` changes: it keeps its place, a new
 * one goes to the end, and every other parameter stays as it was written (also `q` and `v`).
 */
export function withFolder(hash, id) {
  const segs = String(hash ?? "").replace(/^#/, "").split("&").filter(Boolean);
  const keyOf = (s) => { const i = s.indexOf("="); return i < 0 ? s : s.slice(0, i); };
  const value = id == null ? null : `${FOLDER_PARAM}=${encodeURIComponent(String(id).toLowerCase())}`;
  const out = [];
  let placed = false;
  for (const s of segs) {
    if (keyOf(s) !== FOLDER_PARAM) { out.push(s); continue; }
    // the first `fo` keeps its place, a second one goes
    if (!placed && value) out.push(value);
    placed = true;
  }
  if (!placed && value) out.push(value);
  return "#" + out.join("&");
}

/**
 * The page an address belongs to, as a <base-folder> remembers its own: `p:<module>/<page>` for a
 * page of a module, `o:<id>` for an object page, else the fragment without `fo`. Back and Forward
 * between folders are the block's only on its own page.
 */
export function folderPage(hash) {
  const p = pairs(hash);
  const get = (k) => { const x = p.find(([key]) => key === k); return x ? decode(x[1]) : null; };
  const page = get("p"), object = get("o");
  if (page) return `p:${page}`;
  if (object) return `o:${object.toLowerCase()}`;
  return withFolder(hash, null);
}

/**
 * Leaving a page while blocks on it upload files (`blocks`: elements with `uploading`,
 * `cancelUploads()` and `stay(url)`): `ask()` asks the person. Nothing uploads, or confirmed (the
 * uploads are cancelled): false, the page may go. Declined: true, the page stays; with `url` (the
 * address before Back or Forward) a busy block writes it again as a new entry.
 */
export function leaveRefused(blocks, { ask, url = null } = {}) {
  const busy = [...(blocks ?? [])].filter((b) => b?.uploading);
  if (!busy.length) return false;
  if (ask()) { for (const b of busy) b.cancelUploads?.(); return false; }
  if (url) busy[0].stay?.(url);
  return true;
}

/**
 * Which of several blocks on a page reads `fo`: the one whose root lies on the way to the folder
 * (`chain`: the ids from the top down to the folder itself), else the first. `roots` are the
 * blocks' roots in page order (null for a block without `folder`). Returns an index, -1 for none.
 */
export function readerOf(roots, chain) {
  if (!Array.isArray(roots) || roots.length === 0) return -1;
  const on = new Set((chain ?? []).map((x) => String(x).toLowerCase()));
  const i = roots.findIndex((r) => r != null && on.has(String(r).toLowerCase()));
  return i >= 0 ? i : 0;
}

// ---- answers of the kernel ------------------------------------------------------------------------

/** `_may` of an answer: an object, or null when the server sent none (every value unknown). */
const mayOf = (x) => (x && typeof x._may === "object" && x._may && !Array.isArray(x._may) ? x._may : null);

/**
 * Whether an action is offered by `_may`: only an explicit `false` leaves it out. A missing `_may`,
 * or a missing value in it, is unknown: the entry is offered and the server decides when it runs.
 */
export const offers = (may, key) => !(may && typeof may === "object" && may[key] === false);

/** The text shown for a folder or an entry: `title`, else `name`, `displayName`, else the id. */
export const titleOf = (x) => str(x?.title) ?? str(x?.name) ?? str(x?.displayName) ?? String(x?.id ?? "");

/** A subfolder or compartment as the tree keeps it: `{id, title, compartment, hasChildren, may}`. */
export function subfolder(x, compartment = false) {
  if (!x || typeof x !== "object" || !isId(x.id)) return null;
  return {
    id: x.id.toLowerCase(), title: titleOf(x),
    compartment: compartment || x.compartment != null && x.compartment !== false,
    // unknown (null) until the subfolder is read: it is shown expandable until then
    hasChildren: typeof x.hasChildren === "boolean" ? x.hasChildren : null,
    may: mayOf(x),
  };
}

/**
 * The children of a folder in the order of the tree: the compartments first, in the order of the
 * folder type (as the answer lists them), then the free subfolders by title. Compartments come as
 * `compartments` or as entries of `children` that name their `compartment`; each id once.
 */
export function orderedChildren(answer, lang) {
  const comps = [], free = [], seen = new Set();
  const add = (x, comp) => {
    const s = subfolder(x, comp);
    if (!s || seen.has(s.id)) return;
    seen.add(s.id);
    (s.compartment ? comps : free).push(s);
  };
  for (const x of Array.isArray(answer?.compartments) ? answer.compartments : []) add(x, true);
  for (const x of Array.isArray(answer?.children) ? answer.children : []) add(x, false);
  const coll = new Intl.Collator(lang || undefined, { sensitivity: "base", numeric: true });
  free.sort((a, b) => coll.compare(a.title, b.title) || (a.id < b.id ? -1 : 1));
  return [...comps, ...free];
}

/** The titles the module's operations carry (`operations: {unfile: {title}, …}`), by operation. */
function operationTitles(answer) {
  const out = {};
  const ops = answer?.operations;
  if (ops && typeof ops === "object") for (const [k, v] of Object.entries(ops)) {
    const t = str(v?.title) ?? str(v);
    if (t) out[k] = t;
  }
  return out;
}

/** The type of an entry of `accepts`: a name, or an object with `type` (or `name`). */
const acceptName = (t) => str(t) ?? str(t?.type) ?? str(t?.name);
const acceptsOf = (v) => (Array.isArray(v) ? v.map(acceptName).filter(Boolean) : null);
/** The titles of the accepted types where the answer names them (`{type, title}` or `displayName`), by name. */
function acceptTitlesOf(v) {
  const out = {};
  if (Array.isArray(v)) for (const t of v) { const n = acceptName(t), title = str(t?.title) ?? str(t?.displayName); if (n && title) out[n] = title; }
  return out;
}

/**
 * A folder as the block uses it, from `GET /v1/folders/{id}`:
 *   id, title, coincident (also a room), frozen, kind (the room's kind, coincident only),
 *   room (the room's id, or null), accepts (types one may file, or null), acceptTitles (their
 *   titles where the answer names them), parent, path (the readable ancestors from the top,
 *   without the folder itself), compartment (it is one), may (`_may` or null), titles (of the
 *   module's operations), children (orderedChildren), childrenNext (a cursor of more subfolders).
 * Null for an answer without an id.
 */
export function folderView(answer, lang) {
  if (!answer || typeof answer !== "object" || !isId(answer.id)) return null;
  const id = answer.id.toLowerCase();
  const path = (Array.isArray(answer.path) ? answer.path : [])
    .filter((s) => s && isId(s.id)).map((s) => ({ id: s.id.toLowerCase(), title: titleOf(s) }))
    .filter((s) => s.id !== id);
  const parent = isId(answer.parent) ? answer.parent.toLowerCase() : isId(answer.parent?.id) ? answer.parent.id.toLowerCase() : null;
  return {
    id, title: titleOf(answer),
    coincident: answer.coincident === true,
    frozen: answer.frozen === true,
    kind: answer.coincident === true ? (str(answer.kind) ?? str(answer.kind?.name)) : null,
    room: [answer.room, answer.room?.id].find(isId)?.toLowerCase() ?? null,
    accepts: acceptsOf(answer.accepts),
    acceptTitles: acceptTitlesOf(answer.accepts),
    parent, path,
    compartment: answer.compartment != null && answer.compartment !== false,
    may: mayOf(answer),
    titles: operationTitles(answer),
    children: orderedChildren(answer, lang),
    childrenNext: str(answer.childrenNext) ?? str(answer.children_next) ?? null,
  };
}

/** The ids from the top down to the folder itself: its `path` and its id. */
export const chainOf = (f) => (f ? [...f.path.map((s) => s.id), f.id] : []);

/**
 * Whether a folder lies under the root `root` (or is it). `f` is the folder (folderView: its
 * `path`) or the chain of ids from the top down to it (a way climbed through `parent`). Without a
 * root every folder does.
 */
export function underRoot(root, f) {
  if (!f) return false;
  if (root == null) return true;
  const chain = Array.isArray(f) ? f : chainOf(f);
  return chain.includes(String(root).toLowerCase());
}

/** The type of an entry as shown: the display name of its first type, else its name. */
function typeLabel(x) {
  if (str(x?.typeTitle)) return x.typeTitle;
  const t = Array.isArray(x?.types) ? x.types[0] : x?.type;
  if (typeof t === "string") return t;
  return str(t?.displayName) ?? str(t?.title) ?? str(t?.type) ?? "";
}
const typeList = (x) => (Array.isArray(x?.types) ? x.types : x?.type ? [x.type] : []);
const typeNames = (x) => typeList(x).map((t) => (typeof t === "string" ? t : str(t?.type))).filter(Boolean);
/** The kernel's folder type; a subtype names it among its `supertypes` (or carries `folder: true`). */
export const FOLDER_TYPE = "base:Folder";
const folderType = (t) => t === FOLDER_TYPE || (!!t && typeof t === "object" && (t.type === FOLDER_TYPE || t.folder === true
  || (Array.isArray(t.supertypes) && t.supertypes.includes(FOLDER_TYPE))));

/**
 * An entry of a folder's list, from `GET /v1/folders/{id}/items`: `{id, title, type, types, may,
 * deleted, folder}`. `folder`: the entry is itself a folder (filed by reference: it opens in the
 * block, the tree does not descend into it): `folder: true`, or a type `base:Folder`, or a type
 * that names it among its `supertypes` (a module's folder type). `deleted`: an entry a frozen
 * folder keeps.
 */
export function itemOf(x) {
  if (!x || typeof x !== "object" || !isId(x.id)) return null;
  const types = typeNames(x);
  return {
    id: x.id.toLowerCase(), title: titleOf(x), type: typeLabel(x), types,
    may: mayOf(x), deleted: x.deleted === true,
    folder: x.folder === true || (Array.isArray(x.supertypes) && x.supertypes.includes(FOLDER_TYPE)) || typeList(x).some(folderType),
    icon: str(x.icon),
  };
}

/**
 * A page of a list (`items`, or the roots of `GET /v1/folders`): `{rows, hidden, next}`. The rows
 * are the answer itself (an array) or its `items`; `hidden` is the number of entries the person
 * cannot read (the whole folder's, also with a search; 0 when not given); `next` the cursor of the
 * next page: the header `I3cm-Next`, else `next` (or `cursor`) of the body, null at the end.
 */
export function listPage(body, header = null) {
  const raw = Array.isArray(body) ? body : Array.isArray(body?.items) ? body.items : Array.isArray(body?.folders) ? body.folders : [];
  const hidden = Number.isInteger(body?.hidden) && body.hidden > 0 ? body.hidden : 0;
  const next = str(header) ?? str(body?.next) ?? str(body?.cursor) ?? null;
  return { rows: raw, hidden, next };
}

/** A root folder of `GET /v1/folders`: `{id, title, of, coincident, may}`; `of` the title of the object it belongs to, or null. */
export function rootOf(x) {
  if (!x || typeof x !== "object" || !isId(x.id)) return null;
  const of = x.of == null ? null : typeof x.of === "string" ? x.of : str(x.of.title) ?? str(x.of.displayName) ?? str(x.of.id);
  return { id: x.id.toLowerCase(), title: titleOf(x), of, coincident: x.coincident === true, may: mayOf(x) };
}

// ---- the line about entries one cannot read ------------------------------------------------------

/**
 * The line beside the list about entries the person cannot read (`hidden`, always the count of the
 * whole folder), or null at 0: with a search "In all, {n} entries in this folder you cannot read";
 * without one "{n} more entries you cannot read" below entries, "{n} entries you cannot read" for
 * an empty list. The frame counts nothing itself.
 */
export function hiddenLine(hidden, { searching = false, empty = false } = {}, T = (s) => s) {
  if (!Number.isInteger(hidden) || hidden <= 0) return null;
  if (searching) return plural(hidden, "In all, 1 entry in this folder you cannot read", "In all, {n} entries in this folder you cannot read", T);
  if (empty) return plural(hidden, "1 entry you cannot read", "{n} entries you cannot read", T);
  return plural(hidden, "1 more entry you cannot read", "{n} more entries you cannot read", T);
}

/**
 * What the list area says besides its rows: `empty` ("This folder is empty.") only for an empty
 * folder without hidden entries and without a search; `noHits` for a search without hits; `hidden`
 * the line of hiddenLine.
 */
export function listState({ rows = 0, hidden = 0, q = "" } = {}, T = (s) => s) {
  const searching = String(q ?? "").trim() !== "";
  const empty = rows === 0;
  return {
    empty: empty && !searching && !(hidden > 0) ? T("This folder is empty.") : null,
    noHits: empty && searching ? fill(T("No hits for “{q}”"), { q: String(q).trim() }) : null,
    hidden: hiddenLine(hidden, { searching, empty }, T),
  };
}

// ---- actions -------------------------------------------------------------------------------------

/** The operations whose titles replace the frame's words at a coincident folder. */
export const TITLED_OPERATIONS = Object.freeze(["file", "unfile", "mkdir", "rename", "rmdir"]);

/**
 * The label of an action: at a coincident folder the title of the module's operation replaces the
 * frame's words for `file`, `unfile`, `mkdir`, `rename` and `rmdir`; never for uploading or
 * deleting an object.
 */
export function actionLabel(f, op, fallback, T = (s) => s) {
  const t = f?.coincident && TITLED_OPERATIONS.includes(op) ? f.titles?.[op] : null;
  return t ?? T(fallback);
}

/**
 * The actions of a folder selected in the tree, in order, each `{id, label, group}` (group "folder"):
 * add, upload, mkdir, rename, rmdir. `f` is the folder as read (folderView); `node` the tree's
 * entry of it (a subfolder's own `_may` from its parent's answer, used while `f` is not read).
 * `root`: it is the block's root (not renamed or deleted here); `readOnly`: the block offers only
 * reading at this folder (a kernel that refused a coincident folder's routes). Frozen folders
 * offer none of these; compartments are neither renamed nor deleted.
 */
export function folderActions(f, { node = null, root = false, readOnly = false } = {}, T = (s) => s) {
  if (!f || readOnly || f.frozen) return [];
  const may = f.may ?? node?.may ?? null;
  const compartment = f.compartment || !!node?.compartment;
  const out = [];
  const add = (id, op, key, label) => { if (offers(may, key)) out.push({ id, label: actionLabel(f, op, label, T), group: "folder" }); };
  add("add", "file", "file", "Add…");
  add("upload", "upload", "upload", "Upload…");
  add("mkdir", "mkdir", "mkdir", "New subfolder");
  if (!root && !compartment) {
    add("rename", "rename", "rename", "Rename");
    add("rmdir", "rmdir", "delete", "Delete subfolder…");
  }
  return out;
}

/**
 * The actions of an entry selected in the list, in order, each `{id, label, group}`: the object
 * group ("Delete object…") and the folder group ("File in…", "Move to…", "Remove from folder").
 * A deleted entry offers none; a frozen folder (or one only read) offers no moving and no
 * removing, but filing elsewhere and deleting the object stay.
 */
export function itemActions(f, item, { readOnly = false } = {}, T = (s) => s) {
  if (!f || !item || item.deleted) return [];
  const out = [];
  if (offers(item.may, "delete")) out.push({ id: "delete", label: T("Delete object…"), group: "object" });
  out.push({ id: "fileIn", label: T("File in…"), group: "folder" });
  const out_ = !readOnly && !f.frozen && offers(f.may, "unfile") && offers(item.may, "unfile");
  if (out_) {
    out.push({ id: "move", label: T("Move to…"), group: "folder" });
    out.push({ id: "unfile", label: actionLabel(f, "unfile", "Remove from folder", T), group: "folder" });
  }
  return out;
}

/** Whether "Undo" is offered after removing an entry: an orthogonal folder whose `_may.file` is not false. */
export const undoable = (f) => !!f && !f.coincident && !f.frozen && offers(f.may, "file");

/** Whether files can be uploaded into `f` (an action and a drop target): not frozen, `_may.upload` not false. */
export const takesUpload = (f, { readOnly = false } = {}) => !!f && !readOnly && !f.frozen && offers(f.may, "upload");

/** Whether objects can be filed into `f` (a choice of "File in…", a drop target): `_may.file` not false. */
export const takesFiling = (f) => !!f && !f.frozen && offers(f.may, "file");

/**
 * How to move entry `object` from folder `from` to folder `to`: both orthogonal, one order that
 * unlinks it at the source and links it at the target (`{kind: "order", body}`, atomic); else two
 * steps, filing at the target first, then removing at the source (`{kind: "steps"}`).
 */
export function movePlan(from, to, object) {
  if (from && to && !from.coincident && !to.coincident) {
    return { kind: "order", body: { ops: [
      { op: "unlink", id: from.id, end: "items", target: object },
      { op: "link", reference: ITEMS_REFERENCE, from: to.id, to: object },
    ] } };
  }
  return { kind: "steps" };
}

/**
 * Where the candidates of "Add…" come from: with `accepts` the list of the type chosen
 * (`GET /v1/types/{t}/objects?q=&prefix=true`), else the search (`GET /v1/search?q=`), which needs
 * a word first (null while there is none).
 */
export function pickerPath(accepts, type, text) {
  const q = String(text ?? "").trim();
  if (Array.isArray(accepts) && accepts.length) {
    const t = accepts.includes(type) ? type : accepts[0];
    const qs = new URLSearchParams(q ? { q, prefix: "true" } : {}).toString();
    return `/v1/types/${encodeURIComponent(t)}/objects${qs ? `?${qs}` : ""}`;
  }
  if (!q) return null;
  return `/v1/search?${new URLSearchParams({ q, prefix: "true" })}`;
}

/** The candidates of a picker answer: hits of the search or rows of a list, as `{id, title, type}`. */
export function pickerRows(body) {
  const raw = Array.isArray(body) ? body : Array.isArray(body?.hits) ? body.hits : Array.isArray(body?.items) ? body.items : Array.isArray(body?.objects) ? body.objects : [];
  return raw.map(itemOf).filter(Boolean);
}

/**
 * The texts of deleting a subfolder: the question and the lines below it. A coincident one (a
 * subroom) is neutral: the title of the module's operation or "Delete {name}?", nothing about the
 * content. An orthogonal one says that subfolders go with it and filed objects stay, then the
 * lines of the dry run (`lines`, from deleteLines) where it had one.
 */
export function rmdirTexts(f, name, lines = [], T = (s) => s) {
  const question = f?.coincident && f.titles?.rmdir ? f.titles.rmdir : fill(T("Delete {name}?"), { name });
  if (f?.coincident) return { question, lines: [] };
  return { question, lines: [T("Subfolders are deleted with it; filed objects stay."), ...lines] };
}

/** The confirmation of removing an entry from a coincident folder (the sharing through the room ends). */
export function unfileQuestion(f, name, T = (s) => s) {
  return {
    question: fill(T("Remove from {name}?"), { name }),
    text: T("The sharing through this room ends. Whoever sees the object only through this room will no longer see it, possibly you as well."),
    confirm: actionLabel(f, "unfile", "Remove from folder", T),
  };
}

/** The confirmation of filing into a coincident folder (once per action; uploading asks nothing). */
export function fileQuestion(name, T = (s) => s) {
  return { question: fill(T("File in {name}?"), { name }), text: T("Whatever is filed here becomes visible to everyone with rights in this room.") };
}

/**
 * What a refusal of an action means for the block, by its error id:
 *   readOnly  the folder is read only from now on (`folder.coincident`: an older kernel)
 *   reload    read the folder again (`folder.compartment_fixed`, `object.frozen`)
 *   relist    read the list again first (`folder.item_unknown`: the entry is gone)
 * The server's text and hint are shown in every case.
 */
export function refusal(e) {
  const id = e?.error_id ?? null;
  return {
    readOnly: id === "folder.coincident",
    reload: id === "folder.compartment_fixed" || id === "object.frozen",
    relist: id === "folder.item_unknown",
  };
}

/**
 * Where the focus goes after an entry left the list (removed or deleted): the next entry, else the
 * one before, else the "empty" message (-1). `ids` is the list before, `gone` the id that left.
 */
export function focusAfter(ids, gone) {
  const i = ids.indexOf(gone);
  if (i < 0) return ids.length ? ids[0] : -1;
  if (i + 1 < ids.length) return ids[i + 1];
  if (i > 0) return ids[i - 1];
  return -1;
}

/** Moving in a list or a flat tree by key: the new index for ArrowUp/Down, Home and End, or null. */
export function moveIndex(key, i, n) {
  if (n <= 0) return null;
  switch (key) {
    case "ArrowDown": return Math.min(n - 1, i < 0 ? 0 : i + 1);
    case "ArrowUp": return Math.max(0, i < 0 ? 0 : i - 1);
    case "Home": return 0;
    case "End": return n - 1;
    default: return null;
  }
}
