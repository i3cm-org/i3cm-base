// The page logic of the frame without DOM: the start of a session, what an address shows, the
// re-checks of the list of pages, the account switch by an invitation link, and the module a
// container belongs to. `ui/frame.js` keeps the DOM and renders what this decides. Everything that
// reaches the network or the history is injected (fetch, api, clock, history, location), so that
// it runs under node --test.
import { ApiError } from "./api-error.js";
import { describeFailure, NetworkError } from "./failure.js";
import { pageListLoader } from "./pagelist.js";
import { serverFeatures } from "./features.js";
import { PEEK_FEATURE, INVITATION_PREFIX, whoOf } from "./invite-offer.js";
import { MODULE_NAME } from "./names.js";
import { parsePageKey, pageKey, templateOf, ADMIN_LEVELS } from "./pages.js";

/** A tab hidden longer than this re-checks the list of pages when it becomes visible again. */
export const HIDDEN_RECHECK_MS = 60000;
/**
 * How long a newer invitation link waits for the answer to a redeem request already sent before it
 * asks GET /v1/me (milliseconds): that answer may sign the browser in.
 */
export const REDEEM_WAIT_MS = 10000;

/** The overview of the administration: not in the list, there when an administration page is. */
export const ADMIN_PAGE = Object.freeze({ key: "_/admin", frame: true, module: null, name: "admin", level: null, title: "Administration", moduleTitle: null });
/** "My settings": not in the list, there when the frame has a tab for it (`settings()` of pageNav). */
export const SETTINGS_PAGE = Object.freeze({ key: "_/settings", frame: true, module: null, name: "settings", level: "self", title: "My settings", moduleTitle: null });

// `/` and `:` stay as they are: an address reads as it is documented (#p=tasks/main&a=tasks:mine)
const enc = (v) => encodeURIComponent(String(v)).replace(/%2F/gi, "/").replace(/%3A/gi, ":");

/**
 * The fragment of an address, `#k=v&…`, in the order given; values that are null, undefined or false
 * are left out. Only what would break the `key=value&…` form is percent-encoded, not `/` and `:`.
 */
export function pageAddress(params) {
  return `#${Object.entries(params).filter(([, v]) => v != null && v !== false).map(([k, v]) => `${k}=${enc(v)}`).join("&")}`;
}

/** The parameters of an address (`p`, `a`, `n`, `f`, …); encoded and unencoded `/` and `:` read alike. */
export function readAddress(hash) {
  return Object.fromEntries(new URLSearchParams(String(hash ?? "").replace(/^#/, "")));
}

/** The module of an aspect `<ns>:<name>`, or null. */
export const aspectModule = (name) => (String(name).includes(":") ? String(name).split(":")[0] : null);

/**
 * The module a container belongs to (its `data-module`, the hook for colours): the module of a
 * page (a module's own, or a frame page about a module), or of an aspect `<ns>:<name>`; null for
 * the frame's own pages and aspects without a module.
 */
export function scopeOf({ page = null, aspect = null } = {}) {
  const m = page ? page.module : aspect != null ? aspectModule(aspect) : null;
  return typeof m === "string" && MODULE_NAME.test(m) ? m : null;
}
/** Set or remove `data-module` on an element. */
export function setScope(element, module) {
  if (module) element.setAttribute("data-module", module);
  else element.removeAttribute("data-module");
  return element;
}

/** The `context` of a page opened for a node: `{id, aspect, type, node, attrs}`; null for an answer without a node. */
export function nodeContext(aspect, detail) {
  if (!detail?.node) return null;
  const attrs = Object.fromEntries((detail.attributes || []).map((a) => [a.key, Array.isArray(a.values) && a.values.length <= 1 ? a.values[0] : a.values]));
  return { id: detail.node.id ?? null, aspect, type: detail.node.type ?? null, node: detail.node, attrs };
}

/**
 * The `context` of a node without details: the root of an aspect (node ""), a folder of an object
 * (`f:<id>:<key>`), a file. `node` is the node as the tree lists it (at least `{node}`).
 */
export function placeContext(aspect, node) {
  return { id: null, aspect, type: null, node: node ?? null, attrs: {} };
}

/** A folder of an object as the kernel writes it: `f:<object id>:<key>`. */
const FOLDER = /^f:[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}:.+$/i;
export const isFolderNode = (node) => typeof node === "string" && FOLDER.test(node);

/**
 * Whether the context of a node is made without a request: a well-formed folder, or the root ("")
 * of an aspect in `readable` (names or `{name}` of GET /v1/aspects). Every other node is read.
 */
export function placeNode(aspect, node, readable = []) {
  if (isFolderNode(node)) return true;
  return node === "" && (Array.isArray(readable) ? readable : []).some((a) => (typeof a === "string" ? a : a?.name) === aspect);
}

/**
 * The context of a node (`GET /v1/aspects/{aspect}/node`): `{context, detail, notice, failure}`.
 * A well-formed folder and the root of a readable aspect are not asked for (placeNode):
 * `placeContext(aspect, entry ?? {node})`. A node the caller cannot read (403, 404, an answer
 * without a node) gives context null and the notice "unreadable"; a node without details the
 * kernel refuses (400 `aspect.bad_node`) gives context null, no notice and no failure; another
 * failure is `failure`. A 401 is thrown (the session has ended).
 */
export async function readNodeContext(api, aspect, node, entry = null, { readable = [] } = {}) {
  if (placeNode(aspect, node, readable)) return { context: placeContext(aspect, entry ?? { node }), detail: null, notice: null, failure: null };
  try {
    const detail = await (await api(`/v1/aspects/${encodeURIComponent(aspect)}/node?node=${encodeURIComponent(node)}`)).json();
    const context = nodeContext(aspect, detail);
    return { context, detail, notice: context ? null : "unreadable", failure: null };
  } catch (e) {
    if (e?.status === 401) throw e;
    if (e?.status === 400 && e?.error_id === "aspect.bad_node") return { context: null, detail: null, notice: null, failure: null };
    if (e?.status === 403 || e?.status === 404) return { context: null, detail: null, notice: "unreadable", failure: null };
    return { context: null, detail: null, notice: null, failure: e };
  }
}

/** The text of a start error: the request that failed and the failure (lib/failure.js). */
export function startError(e, t = (s) => s) {
  const text = describeFailure(e, t);
  return e?.request ? `${e.request}: ${text}` : text;
}

/**
 * The loads of module files, one per module and session: a second call gets the first call's
 * promise. `loadNow(ns)` loads; when it throws (a file that could not be fetched), the load is
 * forgotten, so the next trigger asks again. The promise resolves to true or false, never rejects.
 */
export function moduleLoads(loadNow) {
  const loads = new Map();
  return {
    load(ns) {
      if (!loads.has(ns)) {
        const p = Promise.resolve().then(() => loadNow(ns)).then(() => true, () => { if (loads.get(ns) === p) loads.delete(ns); return false; });
        loads.set(ns, p);
      }
      return loads.get(ns);
    },
    has: (ns) => loads.has(ns),
    clear() { loads.clear(); },
  };
}

/**
 * The navigation of one tab.
 *   api          the frame's api() (lib/api-call.js): GET /v1/me, /v1/aspects, /v1/modules, a node
 *   fetch        the browser's fetch: the list of pages (its own loader) and the invitation (the
 *                version it asks for is read over `api`, lib/features.js)
 *   base         the API base; headers: () => headers of the list request
 *   now          clock; history, location: where addresses are written and read
 *   loadModule   (ns) => promise of the module's files (moduleLoads().load)
 *   templates    () => the page templates loaded ([{page, name}], pages.js templateOf)
 *   framePages   names of the frame's own pages it has code for (without `admin`)
 *   changed()    the list changed (after the modules of its pages are loaded): render it anew
 *   failed(e)    a re-check failed (e), or succeeded again (null): the error bar
 *   warn(list)   entries of an answer left out (texts), once per answer
 *   unauthorized a 401 on the list: the session ends
 *   readable     () => the aspects the caller may read (default: those of the start); the root
 *                of one of them gets its context without a request
 *   settings     () => whether "My settings" has a tab (its address is accepted only then)
 *   readSettings () => promise: read the tabs of My settings; awaited by an address of My
 *                settings while it has none (the open is stale when overtaken meanwhile)
 *   redeemWait   how long a newer invitation waits for a redeem already sent (REDEEM_WAIT_MS)
 */
export function pageNav({ api, fetch, base = "", headers = () => ({}), now = () => Date.now(), history, location,
  loadModule = async () => true, templates = () => [], framePages = [], changed = () => {}, failed = () => {},
  warn = () => {}, unauthorized = () => {}, readable = null, settings = () => false, readSettings = null, redeemWait = REDEEM_WAIT_MS }) {
  const list = pageListLoader({ fetch, url: `${base}/v1/ui/pages`, headers, now });
  let pages = [], session = 0, opens = 0, starts = 0, shown = null, hiddenAt = null, startAspects = [];
  // the modules of the pages of the last list that changed: an answer is applied once they are loaded
  let ready = Promise.resolve();
  // the redeem request of an invitation sent and not answered yet (settles, never rejects)
  let redeeming = null;
  // whether the server can name whom an invitation signs in: the features of GET /v1/version, read
  // by the one reader of the frame (lib/features.js, with its time limit) over `api`, so with the
  // headers of every call. "no" only for a version read that lacks the feature; "unknown" when the
  // version could not be read (no answer, an error answer, no JSON, the time limit)
  const peekable = () => serverFeatures(api).then((f) => (f.has(PEEK_FEATURE) ? "yes" : "no"), () => "unknown");

  // the server's list first; "My settings" (not listed today) when the frame has a tab for it
  const listed = (k) => (k.frame && !k.module && k.name === "admin" ? (pages.some((p) => ADMIN_LEVELS.includes(p.level)) ? ADMIN_PAGE : null)
    : pages.find((p) => p.frame === k.frame && p.module === k.module && p.name === k.name)
      ?? (k.frame && !k.module && k.name === "settings" && settings() ? SETTINGS_PAGE : null));
  const listedKey = (key) => { const k = parsePageKey(key); return k ? listed(k) : null; };
  const pageModules = (list) => [...new Set(list.filter((p) => !p.frame && p.module).map((p) => p.module))];
  const loadAll = (list) => Promise.all(pageModules(list).map((m) => Promise.resolve(loadModule(m)).catch(() => false)));
  const sameList = (a, b) => JSON.stringify(a) === JSON.stringify(b);
  const json = async (request, path) => {
    try { return await (await api(path)).json(); }
    catch (e) { if (e && typeof e === "object" && !e.request) e.request = request; throw e; }
  };

  /**
   * Re-check the list (If-None-Match). 304, or a 200 with the same list: `{changed: false}`. A new
   * list: the modules of its pages are loaded, then `changed()`; `{changed: true}`. A failure keeps
   * the list: `failed(e)`, `{failure}`. 401: `unauthorized()`. Overtaken by the end of the session:
   * `{stale: true}`. A trigger while a re-check runs joins it (`after`: one more follows, lib/pagelist.js).
   */
  async function recheck({ after = false } = {}) {
    const s = session;
    let r;
    try { r = await list.check({ after }); }
    catch (e) {
      if (s !== session) return { stale: true };
      if (e?.status === 401) { unauthorized(); return { stale: true }; }
      failed(e);
      return { failure: e };
    }
    if (r.discarded || s !== session) return { stale: true };
    failed(null);
    if (!r.changed || sameList(r.pages, pages)) {
      // a list another trigger is applying counts once its modules are loaded
      await ready;
      return s !== session ? { stale: true } : { changed: false };
    }
    // one warning per answer: the trigger that applies it
    warn(r.pages.dropped ?? []);
    pages = r.pages;
    const mine = (ready = loadAll(pages));
    await mine;
    if (s !== session) return { stale: true };
    changed();
    return { changed: true };
  }

  /** Write the address of a page: a click a new entry; an address given stays while it names the page. */
  function writeAddress(page, node, push) {
    const given = parsePageKey(readAddress(location.hash).p);
    if (!push && given && pageKey(given) === page.key) return;
    const h = pageAddress({ p: page.key, ...(node ?? {}) });
    if (location.hash !== h) history[push ? "pushState" : "replaceState"](null, "", h);
  }

  /** The line back to Administration above a page of an administration level: `{group, title}` (group: the module's title, null for "This tenant"). */
  const barOf = (page) => (ADMIN_LEVELS.includes(page.level) ? { group: page.module ? page.moduleTitle ?? page.module : null, title: page.title } : null);

  /** The requests of a start (`start()` below); `stale()` says whether it was overtaken. */
  async function steps(stale, onModulesOf) {
    const me = await json("GET /v1/me", "/v1/me");
    if (stale()) return null;
    const aspects = await json("GET /v1/aspects", "/v1/aspects");
    if (stale()) return null;
    startAspects = Array.isArray(aspects) ? aspects : [];
    const mods = await json("GET /v1/modules", "/v1/modules");
    if (stale()) return null;
    await onModulesOf(mods, aspects);
    if (stale()) return null;
    let r;
    try { r = await list.check(); }
    catch (e) {
      if (stale()) return null;
      // a 401 ends the session as api() does (lib/api-call.js); the caller still learns of it
      if (e?.status === 401) { unauthorized(); e.ended = true; }
      if (e && typeof e === "object" && !e.request) e.request = "GET /v1/ui/pages";
      throw e;
    }
    if (r.discarded || stale()) return null;
    warn(r.pages.dropped ?? []);
    pages = r.pages;
    await (ready = loadAll(pages));
    if (stale()) return null;
    return { me, aspects, modules: mods, pages };
  }

  return {
    get pages() { return pages; },
    /** The key of the page shown (null: a node, a notice or nothing). */
    get shown() { return shown; },
    get session() { return session; },
    /** The list of pages with its ETag (lib/pagelist.js). */
    list,
    listed: listedKey,
    recheck,
    /** Whether the page shown dropped out of the list. */
    gone: () => !!shown && !listedKey(shown),
    /** Wipe what belongs to the signed-in person: list, ETag, the page shown; every request still running is stale. */
    clear() { list.reset(); pages = []; session++; opens++; starts++; shown = null; hiddenAt = null; startAspects = []; ready = Promise.resolve(); },
    /** A node is shown instead of a page: a page still opening gives way. */
    hide() { opens++; shown = null; },
    /**
     * The start of a session: GET /v1/me, /v1/aspects, /v1/modules (then `modules(answer, aspects)`,
     * which loads the module files), GET /v1/ui/pages, the modules of the listed pages. Every failure
     * stops the start (thrown, with `request` naming the request). A start overtaken by a clearing or
     * a newer start: null. Else `{me, aspects, modules, pages}`.
     */
    async start({ modules: onModules = async () => {} } = {}) {
      const s = session, st = ++starts;
      const stale = () => s !== session || st !== starts;
      // a start overtaken renders nothing, also when one of its requests fails afterwards; a 401 that
      // ended the session itself (`ended`, lib/api-call.js) is still reported to the caller
      try { return await steps(stale, onModules); }
      catch (e) { if (stale() && !e?.ended) return null; throw e; }
    },
    /**
     * What an address shows: `{p, a, n}` of the fragment; `push` for a click (a new history entry).
     * An address of a page that is not listed is re-checked first unless the list is fresh; a
     * malformed one is not. Answers `{stale: true}` when overtaken (a newer open, a node, the end of
     * the session), else `{show, page, bar, …}` with `show`:
     *   "not-available"  malformed or not listed
     *   "admin"          the overview of the administration
     *   "settings"       "My settings" (the frame's tabs)
     *   "frame"          a frame page this frame has code for
     *   "frame-missing"  a listed frame page this frame does not have (`about`: the module's title)
     *   "missing"        a listed module page without template
     *   "module"         the template, `context` (node of `a`/`n`, readNodeContext), `notice:
     *                    "unreadable"` for a node the caller cannot read, `failure` for any other
     *                    failure of reading it
     */
    async resolve({ p, a = null, n = null } = {}, { push = false } = {}) {
      const seq = ++opens, s = session;
      const stale = () => seq !== opens || s !== session;
      shown = null;
      const k = parsePageKey(p);
      if (!k) return { show: "not-available" };
      const isSettings = k.frame && !k.module && k.name === "settings";
      // My settings waits for its tabs; a newer open, a node or the end of the session wins
      if (isSettings && !settings() && readSettings) {
        // a failed read is asked exactly once more: one still running when the address came was
        // shared with only the time it had left (no tab after that: the address is refused below)
        try { await readSettings(); } catch {
          if (stale()) return { stale: true };
          try { await readSettings(); } catch { /* refused below */ }
        }
        if (stale()) return { stale: true };
      }
      let page = listed(k);
      if (!page && !list.fresh()) {
        await recheck();
        if (stale()) return { stale: true };
        page = listed(k);
      }
      if (!page) return { show: "not-available" };
      // `n=` (empty) is the root of the aspect
      const withNode = !page.frame && a && n != null ? { a, n } : null;
      writeAddress(page, withNode, push);
      const bar = barOf(page);
      if (page === ADMIN_PAGE) { shown = page.key; return { show: "admin", page, bar: null }; }
      // My settings, also when the server lists it itself; listed without a tab of the frame it
      // is a frame page this frame does not have
      if (isSettings && settings()) { shown = page.key; return { show: "settings", page, bar: null }; }
      if (page.frame) {
        shown = page.key;
        if (!page.module && framePages.includes(page.name)) return { show: "frame", page, bar };
        return { show: "frame-missing", page, bar, about: page.module ? page.moduleTitle ?? page.module : null };
      }
      // the module's files: a load still running is awaited, not taken for a missing page
      await loadModule(page.module);
      if (stale()) return { stale: true };
      const template = templateOf(templates(), page.module, page.name);
      // the node of the address, of any aspect the caller can read: a node the caller cannot read
      // (403, 404, an answer without a node) gives no context and a notice; another failure is named
      // a folder and the root of a readable aspect have no details: their context is made without a request
      let context = null, notice = null, failure = null;
      if (template && withNode) {
        try { ({ context, notice, failure } = await readNodeContext(api, a, n, null, { readable: readable ? readable() : startAspects })); }
        catch { return { stale: true }; }
        if (stale()) return { stale: true };
      }
      shown = page.key;
      if (!template) return { show: "missing", page, bar };
      return { show: "module", page, bar, template, context, notice, failure };
    },
    /** The tab's visibility changed: true when it comes back after more than a minute hidden (re-check due). */
    visibility(state) {
      if (state === "hidden") { hiddenAt = now(); return false; }
      const away = hiddenAt == null ? 0 : now() - hiddenAt;
      hiddenAt = null;
      return away > HIDDEN_RECHECK_MS;
    },
    /**
     * An invitation link `#invite=<secret>`: the fragment goes at once; the secret stays in memory
     * only, and only until the redeem is answered or the invitation ends. A redeem already sent
     * (by an older link) is not taken back: its answer is awaited first (at most `redeemWait`),
     * since it may sign the browser in. GET /v1/me, with the
     * headers of every call (a pasted token counts as much as the device cookie), tells whether the
     * browser is signed in: only a 401 says it is not; any other failure (no answer, 503) leaves it
     * open. A browser signed in already asks (`confirm(who)`), and so does a running app
     * (`running()`) whose check failed. Declined: nothing is redeemed or cleared; a running app
     * stays as it is, else the ordinary start follows. Confirmed (or not signed in): `clear()` (the
     * frame's clearSession) and `loading()` before the redeem request, which is sent once
     * (`replace` when the person confirmed); its failure goes to `refused(e)` and nothing starts;
     * its success runs `start()`. A browser not signed in that the server finds signed in after all
     * (409 `invitation.session_active`: a redeem of an older link, another tab) is asked like a
     * signed-in one: declined, it starts with the session it has; confirmed, it is cleared and the
     * invitation redeemed with `replace`.
     *
     * With `offer` (the frame can show the page) the version is read (lib/features.js). A server
     * naming the feature `invitation-peek` gets the invitation looked up first
     * (`POST /v1/invitations/peek`; a secret that is no device invitation, a claim, is not looked
     * up and has no name); a version that cannot be read is not looked up either and has no name.
     * `who` ({account, name, tenant}) goes to `confirm`, and a browser not signed in gets
     * `offer(who)`, a promise that resolves true on the person's click: only then is the invitation
     * redeemed. A link opened by a mail scanner so uses nothing up. Only a version read without the
     * feature redeems at once, as before. A refused look-up goes to `refused(e, {kept})` before
     * anything is cleared: `kept` when the browser is signed in or an app runs; a browser signed
     * in whose app does not run yet starts first (`start()`), then hears of the refusal.
     *
     * `live()` is false once a newer invitation took over: from then on nothing more is sent,
     * called or shown for this one, the secret is dropped, and the promise resolves
     * `{superseded: true}`. `signal` (an AbortSignal) aborts when that happens: the secret is
     * dropped at once, also while a request still runs (that request is not taken back), and
     * the invitation counts as superseded.
     */
    async invite(secret, { confirm, running = () => false, clear = () => {}, loading = () => {}, start, refused, offer = null, deviceName = "browser", live: current = () => true, signal = null }) {
      const live = () => !signal?.aborted && current();
      if (signal?.aborted) secret = null;
      else signal?.addEventListener("abort", () => { secret = null; }, { once: true });
      history.replaceState(null, "", location.pathname + location.search);
      const gone = () => { secret = null; return { superseded: true }; };
      if (redeeming) {
        let timer;
        await Promise.race([redeeming, new Promise((r) => { timer = setTimeout(r, redeemWait); })]);
        clearTimeout(timer);
        if (!live()) return gone();
      }
      const probe = await Promise.resolve().then(() => fetch(`${base}/v1/me`, { credentials: "same-origin", headers: headers() }))
        .then((r) => (r.ok ? "in" : r.status === 401 ? "out" : "unknown"), () => "unknown");
      if (!live()) return gone();
      const signedIn = probe === "in" || (probe === "unknown" && running());
      const post = (path, body) => fetch(`${base}${path}`, {
        method: "POST", credentials: "same-origin",
        headers: { ...headers(), "Content-Type": "application/json", "X-I3cm-Request": "1" },
        body: JSON.stringify(body),
      });
      // a refused look-up: nothing was cleared; a signed-in browser starts as it would without the link
      const lookUpRefused = async (e) => {
        secret = null;
        if (probe === "in" && !running()) { const started = await start(); if (!live()) return { superseded: true }; refused(e, { kept: true }); return { refused: true, started }; }
        refused(e, { kept: signedIn || running() });
        return { refused: true };
      };
      let who = null;
      if (offer) {
        const peek = await peekable();
        if (!live()) return gone();
        if (peek !== "no") who = { account: null, name: null, tenant: null };
        if (peek === "yes" && secret.startsWith(INVITATION_PREFIX)) {
          let r, answer;
          try { r = await post("/v1/invitations/peek", { secret }); }
          catch (e) { if (!live()) return gone(); return lookUpRefused(new NetworkError(e)); }
          if (!live()) return gone();
          if (!r.ok) { const e = await ApiError.from(r); if (!live()) return gone(); return lookUpRefused(e); }
          try { answer = await r.json(); } catch (e) { if (!live()) return gone(); return lookUpRefused(e); }
          if (!live()) return gone();
          who = whoOf(answer);
        }
      }
      if (signedIn && !confirm(who)) { secret = null; return running() ? { declined: true } : { declined: true, started: await start() }; }
      if (signedIn || running()) clear();
      // not signed in: redeemed only on the person's click; a page left without it keeps nothing
      if (who && !signedIn) {
        const clicked = await offer(who);
        if (!live()) return gone();
        if (!clicked) { secret = null; return { left: true }; }
      }
      loading();
      // the body is written now; the secret is held until the answer only where a 409 may ask to switch
      const send = (replace) => {
        let sent;
        try { sent = post("/v1/invitations/redeem", { secret, deviceName, replace }); } catch (e) { sent = Promise.reject(e); }
        if (replace) secret = null;
        const mine = redeeming = sent.then(() => {}, () => {});
        mine.then(() => { if (redeeming === mine) redeeming = null; });
        return sent;
      };
      let r;
      try { r = await send(signedIn); }
      catch (e) { secret = null; if (!live()) return gone(); refused(new NetworkError(e)); return { refused: true }; }
      if (!live()) return gone();
      if (!r.ok) {
        const e = await ApiError.from(r);
        if (!live()) return gone();
        if (signedIn || r.status !== 409 || e.error_id !== "invitation.session_active") { secret = null; refused(e); return { refused: true }; }
        // signed in meanwhile: asked as a signed-in browser
        if (!confirm(who)) { secret = null; return { declined: true, started: await start() }; }
        clear();
        loading();
        try { r = await send(true); }
        catch (e2) { if (!live()) return gone(); refused(new NetworkError(e2)); return { refused: true }; }
        if (!live()) return gone();
        if (!r.ok) { const e2 = await ApiError.from(r); if (!live()) return gone(); refused(e2); return { refused: true }; }
      }
      secret = null;
      return { started: await start() };
    },
  };
}
