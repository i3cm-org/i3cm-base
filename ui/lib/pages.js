// Pages of modules and of the frame, by level: what GET /v1/ui/pages lists, where the frame
// places it, and the addresses of pages (#p=<module>/<name>, the frame's own as #p=_/<name>).
import { ShapeError } from "./failure.js";

/** The levels in their order; `operator` pages never come to the tenant frame. */
export const LEVELS = ["work", "self", "useradmin", "moduleadmin", "tenantadmin", "operator"];
/** The levels shown under Administration. */
export const ADMIN_LEVELS = ["useradmin", "moduleadmin", "tenantadmin"];

const NAME = /^[a-z][a-z0-9-]*$/;

/** A short text naming an entry of an answer (for the warning about dropped entries). */
const named = (p) => { let s; try { s = JSON.stringify(p); } catch { s = String(p); } s = s ?? String(p); return s.length > 200 ? `${s.slice(0, 199)}…` : s; };

/**
 * The pages of an answer of GET /v1/ui/pages, as the frame uses them. The answer must be a list;
 * anything else is thrown (a ShapeError), never taken as an empty list. Entries that are not
 * well-formed, of an unknown level or of the level `operator`, and repeats, are dropped (the server
 * decides what is listed; the frame does not show what it cannot place); the result names them in
 * its non-enumerable `dropped` (texts), for one warning per answer. Each page gets its `key`;
 * `moduleTitle` falls back to the module name, `title` to the page name.
 */
export function readPages(answer) {
  if (!Array.isArray(answer)) throw new ShapeError("the answer is not a list of pages");
  const out = [], seen = new Set(), dropped = [];
  for (const p of answer) {
    const ok = p && typeof p === "object" && NAME.test(p.name ?? "") && LEVELS.includes(p.level) && p.level !== "operator"
      && (p.module == null || (typeof p.module === "string" && NAME.test(p.module))) && (p.frame === true || p.module != null);
    const key = ok ? pageKey({ frame: p.frame === true, module: p.module ?? null, name: p.name }) : null;
    if (!ok || seen.has(key)) { dropped.push(named(p)); continue; }
    seen.add(key);
    const module = p.module ?? null;
    out.push({
      key, frame: p.frame === true, module, name: p.name, level: p.level,
      title: typeof p.title === "string" && p.title ? p.title : p.name,
      moduleTitle: module ? (typeof p.moduleTitle === "string" && p.moduleTitle ? p.moduleTitle : module) : null,
      titleKey: typeof p.titleKey === "string" ? p.titleKey : null,
      icon: typeof p.icon === "string" && p.icon ? p.icon : null,
    });
  }
  Object.defineProperty(out, "dropped", { value: dropped });
  return out;
}

/**
 * The operator pages of GET /v1/operator/ui/pages (`module`, `name`, `title`; the frame's own with
 * `frame: true`), for the list on the operator page. Not a list: thrown. Malformed entries are left out.
 */
export function readOperatorPages(answer) {
  if (!Array.isArray(answer)) throw new ShapeError("the answer is not a list of pages");
  return answer.filter((p) => p && typeof p === "object" && NAME.test(p.name ?? "") && (p.frame === true || (typeof p.module === "string" && NAME.test(p.module))))
    .map((p) => ({ frame: p.frame === true, module: p.module ?? null, name: p.name, title: typeof p.title === "string" && p.title ? p.title : p.name }));
}

/** The address part of a page: `<module>/<name>`; the frame's own `_/<name>` (`_/<name>/<module>` for one about a module). */
export function pageKey({ frame, module, name }) {
  return frame ? (module ? `_/${name}/${module}` : `_/${name}`) : `${module}/${name}`;
}

/**
 * A page address (`p` of the hash) as {frame, module, name}: `<module>/<name>`, `_/<name>`,
 * `_/<name>/<module>`; `<module>` alone is the page `main` of 0.11. Null when it is none.
 */
export function parsePageKey(p) {
  const parts = String(p ?? "").split("/");
  if (parts[0] === "_") {
    if ((parts.length === 2 || parts.length === 3) && NAME.test(parts[1]) && (parts.length === 2 || NAME.test(parts[2])))
      return { frame: true, module: parts[2] ?? null, name: parts[1] };
    return null;
  }
  if (parts.length === 1 && NAME.test(parts[0])) return { frame: false, module: parts[0], name: "main" };
  if (parts.length === 2 && NAME.test(parts[0]) && NAME.test(parts[1])) return { frame: false, module: parts[0], name: parts[1] };
  return null;
}

/**
 * Pages of one place (header or person menu) with their `label`: the title, or, when two entries
 * of the place have the same title, "<title> · <moduleTitle>" for each of them.
 */
export function labelled(list) {
  const count = new Map();
  for (const p of list) count.set(p.title, (count.get(p.title) ?? 0) + 1);
  return list.map((p) => ({ ...p, label: count.get(p.title) > 1 && p.moduleTitle ? `${p.title} · ${p.moduleTitle}` : p.title }));
}

/** The frame's own `self` pages that come first in the person menu, in this order. */
const FRAME_SELF = ["devices", "invite-agent"];

/**
 * Where the frame shows the pages: `work` in the header (the answer's order), `self` in the person
 * menu (the frame's first: Devices, Invite an agent, then the others), both with their `label`;
 * the administration levels grouped: the frame's own pages without a module first ("This tenant"), then one group per module sorted by its
 * `moduleTitle` in the language `lang` (ties by module name), each in level order (the answer's
 * order within a level). A group: `{module, title, pages}` (`title` null for the frame's own).
 */
export function placePages(pages, lang = "en") {
  const byLevel = (a, b) => LEVELS.indexOf(a.level) - LEVELS.indexOf(b.level);
  const admin = pages.filter((p) => ADMIN_LEVELS.includes(p.level));
  const own = admin.filter((p) => p.frame && !p.module);
  const byModule = new Map();
  for (const p of admin) {
    if (p.frame && !p.module) continue;
    if (!byModule.has(p.module)) byModule.set(p.module, { module: p.module, title: p.moduleTitle ?? p.module, pages: [] });
    byModule.get(p.module).pages.push(p);
  }
  const collator = new Intl.Collator(lang);
  const groups = [...byModule.values()].sort((a, b) => collator.compare(a.title, b.title) || (a.module < b.module ? -1 : a.module > b.module ? 1 : 0));
  if (own.length) groups.unshift({ module: null, title: null, pages: own });
  for (const g of groups) g.pages.sort(byLevel);
  const self = pages.filter((p) => p.level === "self");
  // the frame's own first: Devices, Invite an agent, then any other of the frame's in the answer's order
  const rank = (p) => { const i = FRAME_SELF.indexOf(p.name); return i < 0 ? FRAME_SELF.length : i; };
  const ownSelf = self.filter((p) => p.frame).map((p, i) => [p, i]).sort(([a, i], [b, j]) => rank(a) - rank(b) || i - j).map(([p]) => p);
  return { work: labelled(pages.filter((p) => p.level === "work")), self: labelled([...ownSelf, ...self.filter((p) => !p.frame)]), admin: groups };
}

/** The template of a page among the module templates ([{page, name}]): `data-name`, for `main` also one without. */
export function templateOf(templates, module, name) {
  return templates.find((t) => t.page === module && (t.name || "main") === name) ?? null;
}
