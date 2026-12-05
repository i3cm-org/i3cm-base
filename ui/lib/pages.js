// Pages of modules and of the frame, by level: what GET /v1/ui/pages lists, where the frame
// places it, and the addresses of pages (#p=<module>/<name>, the frame's own as #p=_/<name>).

/** The levels in their order; `operator` pages never come to the tenant frame. */
export const LEVELS = ["work", "self", "useradmin", "moduleadmin", "tenantadmin", "operator"];
/** The levels shown under Administration. */
export const ADMIN_LEVELS = ["useradmin", "moduleadmin", "tenantadmin"];

const NAME = /^[a-z][a-z0-9-]*$/;

/**
 * The pages of an answer of GET /v1/ui/pages, as the frame uses them: entries that are not
 * well-formed, of an unknown level or of the level `operator` are dropped (the server decides what
 * is listed; the frame does not show what it cannot place). Each page gets its `key`.
 */
export function readPages(answer) {
  if (!Array.isArray(answer)) return [];
  const out = [], seen = new Set();
  for (const p of answer) {
    if (!p || typeof p !== "object" || !NAME.test(p.name ?? "") || !LEVELS.includes(p.level) || p.level === "operator") continue;
    const frame = p.frame === true;
    if (p.module != null && !(typeof p.module === "string" && NAME.test(p.module))) continue;
    const module = p.module ?? null;
    if (!frame && !module) continue;
    const key = pageKey({ frame, module, name: p.name });
    if (seen.has(key)) continue;
    seen.add(key);
    out.push({ key, frame, module, name: p.name, level: p.level, title: typeof p.title === "string" && p.title ? p.title : p.name, titleKey: typeof p.titleKey === "string" ? p.titleKey : null });
  }
  return out;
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
 * Where the frame shows the pages: `work` in the header, `self` in the person menu (the frame's first), the
 * administration levels grouped: the frame's own pages without a module first, then one group per
 * module in the order of the answer, each in level order (the answer's order within a level).
 */
export function placePages(pages) {
  const byLevel = (a, b) => LEVELS.indexOf(a.level) - LEVELS.indexOf(b.level);
  const admin = pages.filter((p) => ADMIN_LEVELS.includes(p.level));
  const groups = [];
  const own = admin.filter((p) => p.frame && !p.module);
  if (own.length) groups.push({ module: null, pages: [...own].sort(byLevel) });
  for (const p of admin) {
    if (p.frame && !p.module) continue;
    let g = groups.find((x) => x.module === p.module);
    if (!g) groups.push((g = { module: p.module, pages: [] }));
    g.pages.push(p);
  }
  for (const g of groups) g.pages.sort(byLevel);
  // own settings: the frame's (Devices) first, then the modules' in the answer's order
  const self = pages.filter((p) => p.level === "self");
  return { work: pages.filter((p) => p.level === "work"), self: [...self.filter((p) => p.frame), ...self.filter((p) => !p.frame)], admin: groups };
}

/**
 * The pages of a server without GET /v1/ui/pages (0.11): one `work` page per tool page template
 * (`templates`: [{page, name?, title}]) without `data-name` or named `main` (the others belong to
 * levels such a server cannot check), Devices for everyone, Modules and Drones for tenant
 * administrators (`admin`: the frame's probe).
 */
export function legacyPages(templates, admin) {
  const out = [];
  for (const t of templates) {
    if (!NAME.test(t.page ?? "") || (t.name && t.name !== "main")) continue;
    out.push({ module: t.page, name: "main", level: "work", title: t.title || t.page });
  }
  out.push({ frame: true, name: "devices", level: "self", title: "Devices" });
  if (admin) out.push({ frame: true, name: "modules", level: "tenantadmin", title: "Modules" }, { frame: true, name: "drones", level: "tenantadmin", title: "Drones" });
  return readPages(out);
}

/** The template of a page among the module templates ([{page, name}]): `data-name`, for `main` also one without. */
export function templateOf(templates, module, name) {
  return templates.find((t) => t.page === module && (t.name || "main") === name) ?? null;
}
