import { el } from "../lib/dom.js";
import { ApiError } from "../lib/api-error.js";
import { rightsPreview, activationPlan, activationOrder, registryView, compareRights, mergeRights, versionOf, compareVersions,
  showsConditions, titleOf, paramLines, lastSyncOf, moduleOfError, roomFeatures, ROOM_ARTS,
  dryRunView, withdrawalsOf, groupById, syncResultView, reportEmpty } from "../lib/modules.js";
import { serverFeatures } from "../lib/features.js";

/** The well-formed rights rows of a server answer (an answer that is not shaped as expected shows none). */
const rightsOf = (a) => (Array.isArray(a?.rights) ? a.rights : [])
  .filter((r) => r && typeof r === "object" && Array.isArray(r.art ?? []) && Array.isArray(r.types ?? []))
  .map((r) => ({ ...r, art: r.art ?? [], types: r.types ?? [] }));
// the server's rights as granted, with the marks of the catalog's rows (room of the seat, no fixed room)
const shownRights = (s, a) => mergeRights(s.catalogRights, rightsOf(a)).filter((r) => !r.extra);
/** A value for an attribute selector (CSS.escape where there is one). */
const esc = (v) => (globalThis.CSS?.escape ? CSS.escape(String(v)) : String(v).replace(/["\\]/g, "\\$&"));

import { frameTexts } from "../lib/frame-texts.js";
const T0 = frameTexts;
const fill = (s, args) => s.replace(/\{(\w+)\}/g, (_, k) => String(args[k] ?? ""));
/** The feature of `GET /v1/version` by which a server offers the dry run of an installation:
 *  without it the console never sends `?dry_run=true` to the install route. */
export const INSTALL_DRY_RUN = "install-dry-run";

/** The label of the checkbox that accepts an installation's withdrawals: those listed, and those a
 *  tenant whose report could not be read may have (then nothing of it is listed). */
function acceptText(tenants, t) {
  const listed = tenants.some((x) => x.report?.withdraws.length), unread = tenants.some((x) => !x.report);
  if (!unread) return t("I accept the withdrawals listed: each acts as its entry says.");
  if (!listed) return t("I accept that the update may withdraw something where a tenant's report could not be read.");
  return t("I accept the withdrawals listed, each as its entry says, and that the update may withdraw more where a tenant's report could not be read.");
}
/** Errors are announced once (role=alert on the first render that shows them), not on every re-render. */
const announced = new WeakSet();
const errLine = (e, prefix = null) => {
  const fresh = e && typeof e === "object" && !announced.has(e);
  if (fresh) announced.add(e);
  return el("div", { class: "error", role: fresh ? "alert" : null }, prefix ? `${prefix} ` : "", e?.message ?? String(e), e?.hint ? el("div", { class: "error-hint" }, e.hint) : null);
};
/** An error of a server answer as an Error, the same one per answer (so it is announced once). */
const errors = new WeakMap();
const errorFrom = (f) => errors.get(f) ?? errors.set(f, Object.assign(new Error(f.description ?? f.error_id ?? ""), { hint: f.hint ?? null })).get(f);
/** The language of the page, for titles the catalog gives in two languages. */
const pageLang = () => String(globalThis.document?.documentElement?.lang || "en").slice(0, 2);
/** The red rights of rows as a count per right (a right twice counts twice). */
const redCount = (rows, prefix = "") => {
  const m = new Map();
  for (const r of rows) if (r.color === "red") { const k = `${prefix}${r.profile}|${[...(r.art ?? [])].sort()}|${[...(r.types ?? [])].sort()}|${r.room}`; m.set(k, (m.get(k) ?? 0) + 1); }
  return m;
};
/** Whether `now` has a red right more often than `before`. */
const moreRed = (before, now) => [...now].some(([k, n]) => n > (before.get(k) ?? 0));
const th = (h) => el("th", { scope: "col" }, h);
const caption = (text) => el("caption", { class: "sr-only" }, text);

/**
 * <base-module-console>: modules of the tenant for its administrators, or (mode="operator") the
 * registry of the instance for its operator.
 *   api          the frame's authenticated fetch (tenant token; not used in operator mode)
 *   operatorApi  (path, init) => Response, a fetch without the tenant's credentials, for the
 *                operator surface (GET /v1/operator/registry, POST /v1/operator/modules/install);
 *                only in operator mode, on a page that loads no module code (operator.html)
 *   t            texts of the frame (English is the key)
 *   features     the features of the server (GET /v1/version); read by the console itself in tenant
 *                mode when not set, and on the operator page before an installation
 * Lists installed modules (GET /v1/modules) with the version loaded; "Activate…" shows what the
 * activation creates and the rights it brings, read from the catalog (green: within the module,
 * red: beyond it) and checked by the server in a dry run (POST /v1/modules/{m}/activate?dry_run=true)
 * for each module whose requirements are active already; it asks for the red ones to be accepted.
 * The activation itself answers with the rights the server granted, compared with what was shown. With the operator secret, the registry
 * is listed and a module installed; an installation takes effect after the next start of the server.
 * Events: `activated` (detail: an array, one server answer per activated module), `installed`
 * (detail: the server's answer).
 */
export class BaseModuleConsole extends HTMLElement {
  t = T0;
  #modules = null;
  #catalog = null;
  #prepared = null;
  #result = null;
  #error = null;
  #loadError = null;
  #secret = "";
  #registry = null;   // raw entries of the registry; the view is derived on render
  #regError = null;
  #installNote = null;
  /** Modules installed in this page, in force after the next start of the server. */
  #pending = new Set();
  /** The version chosen per registry entry (kept across renders). */
  #picked = new Map();
  #busy = false;
  /** The features of the server (GET /v1/version), null until known. */
  features = null;
  /** Operator: the installation under review, with the server's dry run (`state`: checking, ready, unavailable). */
  #review = null;
  /** Operator: the module sync of tenants (state, the last forced sync and its result, the tenant typed, what runs). */
  #sync = { state: null, job: null, result: null, error: null, tenant: "", busy: null };
  /** Modules whose report of the last sync is open (kept across renders). */
  #openSyncs = new Set();
  /** Operator: an installation is being asked about (review or confirmation). */
  #asking = false;

  get operatorMode() { return this.getAttribute("mode") === "operator"; }
  connectedCallback() { if (this.operatorMode || this.#modules) this.render(); else this.load(); }

  /** Read the modules and the catalog again. */
  async load() {
    this.#loadError = null;
    // the features decide what the preview shows of room kinds and seats; until they are read (or
    // when they cannot be read) the console shows what it shows on a server without them, and a
    // failed read is asked again at the next load
    if (this.features == null) this.#readFeatures();
    try {
      const [mods, cat] = await Promise.all([this.api("/v1/modules").then((r) => r.json()), this.api("/v1/catalog").then((r) => r.json())]);
      this.#modules = mods; this.#catalog = cat;
    } catch (e) { this.#loadError = e; this.#modules ??= []; }
    this.render();
  }
  async #readFeatures() {
    if (typeof this.api !== "function") return;
    let f;
    try { f = [...await serverFeatures(this.api)]; } catch { return; }
    if (this.features != null) return;
    this.features = f;
    // a preview made before the features were known is made again (unless an activation runs)
    const p = this.#prepared;
    if (roomFeatures(f) && p && !this.#busy) this.prepare(p.name);
    else this.render();
  }
  /** Whether the server has room kinds and seats (from its features). */
  get #rooms() { return roomFeatures(this.features); }

  /**
   * Show what activating `name` (and the inactive modules it requires) would create and grant.
   * The preview from the catalog is shown at once; `prepared.checked` settles when the server's
   * dry runs are in (each step's `check`: "pending", "server", "catalog" or "failed").
   */
  prepare(name) {
    if (this.#busy) return this.#prepared;
    this.#error = null;
    const order = activationOrder(this.#modules, name);
    const active = new Set((this.#modules ?? []).filter((m) => m.active).map((m) => m.name));
    const steps = order.order.map((n) => {
      const plan = activationPlan(this.#catalog, n), rights = rightsPreview(this.#catalog, n, { rooms: this.#rooms }) ?? [];
      // a dry run needs the requirements active: later steps of a chain keep the catalog's preview
      const runnable = this.dryRuns && !!plan && !order.missing.length && !order.cycle && (plan.requires ?? []).every((r) => active.has(r));
      return { name: n, plan, catalogRights: rights, rights, check: runnable ? "pending" : "catalog", server: null, checkError: null };
    });
    const p = { name, order, steps, accepted: false, checked: null };
    this.#prepared = p;
    this.#result = null;
    p.checked = this.#dryRun(p);
    this.render();
    return p;
  }
  /** The server's dry run per runnable step; a refusal blocks the activation, its error is shown. */
  async #dryRun(p) {
    const redKeys = () => new Map(p.steps.flatMap((s) => [...redCount(s.rights, `${s.name}|`)]));
    for (const s of p.steps.filter((x) => x.check === "pending")) {
      // compared per step: what an earlier step showed has been seen
      const before = redKeys();
      try {
        const res = await this.api(`/v1/modules/${encodeURIComponent(s.name)}/activate?dry_run=true`, { method: "POST", headers: { "Content-Type": "application/json" }, body: "{}" });
        const answer = await res.json().catch(() => ({ unreadable: true }));
        if (this.#prepared !== p) return p;
        // a server without dry runs has activated the module: say so, never assume it did not
        if (answer?.dry_run !== true) { await this.#activatedByCheck(p, s, answer); return p; }
        s.server = answer; s.check = "server";
        s.rights = mergeRights(s.catalogRights, rightsOf(answer));
        // red rights the person had not seen yet must be accepted again
        if (moreRed(before, redKeys()) && p.accepted) { p.accepted = false; p.reaccept = true; }
      } catch (e) {
        if (this.#prepared !== p) return p;
        s.check = "failed"; s.checkError = e;
        // the activation is blocked: the remaining steps are not asked
        for (const x of p.steps) if (x.check === "pending") x.check = "catalog";
        break;
      }
      // each step is shown as its answer arrives (outside the try: a render error is no refusal)
      if (this.#prepared === p) this.render();
    }
    if (this.#prepared === p) this.render();
    return p;
  }
  /** A dry run answered as an activation (a server without dry runs): report it as done. */
  async #activatedByCheck(p, s, answer) {
    const a = answer && typeof answer === "object" ? answer : {};
    const done = [{ ...a, module: s.name, notDry: true, differences: Array.isArray(a.rights) ? compareRights(s.rights, rightsOf(a)) : [], shown: shownRights(s, a) }];
    this.#prepared = null;
    this.#error = new Error(this.t("The server did not answer with a dry run; reload the page before activating."));
    const result = this.#result = { done, failed: null };
    this.dispatchEvent(new CustomEvent("activated", { detail: done, bubbles: true }));
    await this.load();
    if (this.#result === result) this.querySelector?.(".mc-result h3")?.focus?.();
  }

  /** Drop the prepared activation (not while it runs: what the server did counts). */
  cancel() { if (this.#busy) return; this.#prepared = null; this.#error = null; this.render(); }
  /** Accept the red rights of the prepared activation (a click on the box, or a test). */
  accept(yes = true) { if (this.#prepared && !this.#busy) { this.#prepared.accepted = yes; this.#prepared.reaccept = false; this.render(); } }
  get prepared() { return this.#prepared; }
  /**
   * Whether the server knows dry runs of an activation (from 0.11.1, named by the version of
   * `base`): a server that does not would take the dry run for an activation, so none is sent.
   */
  get dryRuns() {
    const base = (this.#modules ?? []).find((m) => m.name === "base");
    // the first build that knows them is 0.11.1-c1; earlier pre-releases of 0.11.1 do not
    return typeof base?.version === "string" && compareVersions(base.version, "0.11.1-c1") >= 0;
  }
  get result() { return this.#result; }

  /** Activate the prepared module, its inactive requirements first; stops at the first refusal. */
  async activate() {
    const p = this.#prepared;
    if (!p || this.#busy) return null;
    const red = p.steps.some((s) => s.rights.some((r) => r.color === "red"));
    if (red && !p.accepted) { this.#error = new Error(this.t("Accept the rights marked red first.")); this.render(); return null; }
    if (p.order.missing.length || p.order.cycle || p.steps.some((s) => !s.plan || s.check === "failed")) { this.#error = new Error(this.t("This module cannot be activated: see above.")); this.render(); return null; }
    if (p.steps.some((s) => s.check === "pending")) { this.#error = new Error(this.t("The server is still checking the activation.")); this.render(); return null; }
    this.#busy = true; this.#error = null; this.render();
    const done = [];
    let recheck = false;
    try {
      for (const s of p.steps) {
        // right before each step the server checks it again: rights it would grant now that were
        // not shown (another administrator, a step before it, a later step of the chain) stop the
        // chain until they are accepted
        const fresh = this.dryRuns ? await this.#recheck(s) : "ok";
        if (fresh === "active") { done.push({ module: s.name, already: true, differences: [] }); continue; }
        // a server that ignored dry_run may have activated the step: say so, and go no further
        if (fresh?.notDry) { done.push({ ...fresh.answer, module: s.name, notDry: true, differences: Array.isArray(fresh.answer.rights) ? compareRights(s.rights, rightsOf(fresh.answer)) : [], shown: shownRights(s, fresh.answer) }); throw new Error(this.t("The server did not answer with a dry run; reload the page before activating.")); }
        if (fresh === "changed") { recheck = true; break; }
        let answer;
        try {
          const res = await this.api(`/v1/modules/${encodeURIComponent(s.name)}/activate`, { method: "POST", headers: { "Content-Type": "application/json" }, body: "{}" });
          // the activation is committed once the server said ok, even if its answer cannot be read
          answer = await res.json().catch(() => ({ module: s.name, unreadable: true }));
        } catch (e) {
          // active already (another administrator, an earlier attempt): done, go on
          if (e instanceof ApiError && e.error_id === "module.active") answer = { module: s.name, already: true };
          else throw e;
        }
        done.push({ ...answer, module: answer.module ?? s.name, differences: Array.isArray(answer.rights) ? compareRights(s.rights, rightsOf(answer)) : [], shown: shownRights(s, answer) });
      }
    } catch (e) { this.#error = e; }
    this.#busy = false;
    const failed = this.#error && !done.at(-1)?.notDry ? p.steps[done.length]?.name ?? null : null;
    this.#result = done.length || failed ? { done, failed } : null;
    if (recheck) {
      // the steps not done stay prepared, with the rights the server reports now
      this.#error = new Error(this.t("The server now reports rights that were not shown: check them and accept again."));
      this.#prepared = { ...p, steps: p.steps.slice(done.length), accepted: false, reaccept: false };
    } else this.#prepared = null;
    // what the server answered counts even if reading the list again fails
    for (const a of done) { if (a.notDry) continue; const m = this.#modules?.find((x) => x.name === a.module); if (m) m.active = true; }
    if (done.length) this.dispatchEvent(new CustomEvent("activated", { detail: done, bubbles: true }));
    await this.load();
    // the focus goes to the result, or to the rights to accept again
    const last = done.at(-1);
    if (recheck) this.querySelector?.(".mc-prepare h3")?.focus?.();
    else if (last?.notDry) this.querySelector?.(`[data-activated="${esc(last.module)}"] h3`)?.focus?.();
    else this.querySelector?.(".mc-result h3, .mc-result .mc-failed")?.focus?.();
    return this.#result;
  }

  /**
   * The dry run right before step `s` is activated: "ok" (s.rights updated), "changed" (red rights
   * that were not shown), "active" (active already). A refusal is thrown: the activation would fail.
   */
  async #recheck(s) {
    let answer;
    try {
      const res = await this.api(`/v1/modules/${encodeURIComponent(s.name)}/activate?dry_run=true`, { method: "POST", headers: { "Content-Type": "application/json" }, body: "{}" });
      // an ok answer that cannot be read is no dry run either
      answer = await res.json().catch(() => ({ unreadable: true }));
    } catch (e) {
      if (e instanceof ApiError && e.error_id === "module.active") return "active";
      throw e;
    }
    if (answer?.dry_run !== true) return { notDry: true, answer: answer && typeof answer === "object" ? answer : {} };
    const now = mergeRights(s.catalogRights, rightsOf(answer));
    const added = moreRed(redCount(s.rights), redCount(now));
    s.server = answer; s.check = "server"; s.rights = now;
    return added ? "changed" : "ok";
  }

  // ---- operator: registry and installation ----
  /** Keep the operator secret in memory (never stored) and list the registry with it. */
  async loadRegistry(secret = this.#secret) {
    this.#secret = secret; this.#regError = null;
    try { this.#registry = await (await this.#operator("/v1/operator/registry")).json(); }
    catch (e) { this.#regError = e; this.#registry = null; this.#denied(e); }
    this.render();
    return this.#registry && registryView(this.#registry, this.#modules);
  }
  /** Install `name` (at `version`, else the newest) from the registry; in force after the next start. */
  async install(name, version) {
    if (this.#busy) return null;
    this.#busy = true; this.#regError = null; this.#installNote = null; this.render();
    let answer = null;
    try {
      answer = await (await this.#operator("/v1/operator/modules/install", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(version ? { name, version } : { name }) })).json();
      this.#installNote = { name, version, answer };
      this.#pending.add(name);
      this.dispatchEvent(new CustomEvent("installed", { detail: answer, bubbles: true }));
    } catch (e) { this.#regError = e; this.#denied(e); }
    this.#busy = false;
    this.render();
    return answer;
  }
  /**
   * Before installing `name` at `version`: on a server with room kinds and seats that names the
   * feature `install-dry-run` (INSTALL_DRY_RUN), the server's dry
   * run of the installation (POST /v1/operator/modules/install?dry_run=true) says per tenant what
   * it would change and withdraw; the review shows that before the confirmation. Returns null on a
   * server without these features (then the page asks as before), false when nothing is to be done
   * (an installation runs, or another review replaced this one), else the review. A dry run the
   * server does not offer (404, 405), refuses for this route only (401 other than
   * `operator.denied`, 403) or answers in another form leaves the note that withdrawals are only
   * in the report after the start; a server that refuses it as not offered yet
   * (`install.dry_run_unsupported`) says it cannot preview them yet, without an error; other
   * errors are shown. With room kinds or seats but without `install-dry-run` no dry run is sent:
   * the review is the plain confirmation with the note that withdrawals cannot be previewed yet. Installing stays possible.
   */
  async reviewInstall(name, version) {
    if (this.#busy) return false;
    if (this.features == null && typeof this.operatorApi === "function") {
      // the buttons wait for this question. A read still running (the page's own, at mounting) is
      // shared with only the time it has left; after its failure the reader is asked exactly once
      // more, a read of its own of at most 10 seconds (lib/features.js): at most 20 seconds in all
      const read = () => serverFeatures(this.operatorApi).then((f) => { this.features ??= [...f]; });
      try { await read(); } catch { try { await read(); } catch {} }
    }
    if (!this.#rooms) return null;
    if (this.#busy) return false;
    if (!(this.features ?? []).includes(INSTALL_DRY_RUN)) {
      // the server does not offer the dry run: no request, the plain confirmation with the note
      const r = this.#review = { name, version, state: "unavailable", view: null, error: null, accepted: false, noPreview: true };
      this.#regError = null; this.#installNote = null;
      this.render();
      this.querySelector?.('[data-focus="review"]')?.focus?.();
      return r;
    }
    const r = this.#review = { name, version, state: "checking", view: null, error: null, accepted: false };
    this.#regError = null; this.#installNote = null;
    this.render();
    this.querySelector?.('[data-focus="review"]')?.focus?.();
    try {
      const answer = await (await this.#operator("/v1/operator/modules/install?dry_run=true", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(version ? { name, version } : { name }) })).json().catch(() => null);
      // a server that ignored dry_run has installed the module: say so, as after an installation,
      // also when the review was cancelled or replaced meanwhile
      if (answer && typeof answer === "object" && answer.dry_run !== true && answer.installed) { this.#installedByCheck(r, answer); return false; }
      if (this.#review !== r) return false;
      r.view = dryRunView(answer);
      r.state = r.view ? "ready" : "unavailable";
    } catch (e) {
      if (this.#review !== r) return false;
      if (e?.status === 401 && e?.error_id === "operator.denied") { this.#regError = e; this.#denied(e); this.#review = null; this.render(); return false; }
      r.state = "unavailable";
      // a server that refuses the dry run of an installation offers none yet: no error, a note
      if (e?.error_id === "install.dry_run_unsupported") r.noPreview = true;
      else if (!(e instanceof ApiError) || ![401, 403, 404, 405].includes(e.status)) r.error = e;
    }
    this.render();
    this.querySelector?.('[data-focus="review"]')?.focus?.();
    return r;
  }
  /** A dry run answered as an installation: the module is installed; the review closes with a note. */
  #installedByCheck(r, answer) {
    if (this.#review === r) this.#review = null;
    this.#installNote = { name: r.name, version: r.version, answer };
    this.#pending.add(r.name);
    this.#regError = new Error(this.t("The server did not answer with a dry run: the module was installed."));
    this.dispatchEvent(new CustomEvent("installed", { detail: answer, bubbles: true }));
    this.render();
    this.querySelector?.(".mc-installed")?.focus?.();
  }
  get review() { return this.#review; }
  /** Whether the installation under review withdraws something (then it must be accepted). */
  // a tenant whose report cannot be read may withdraw something as well: it must be accepted too
  get #withdraws() { return !!this.#review?.view?.tenants.some((t) => !t.report || t.report.withdraws.length); }
  /** Accept the withdrawals of the installation under review. */
  acceptWithdrawals(yes = true) { if (this.#review) { this.#review.accepted = yes; this.render(); } }
  /** Drop the installation under review; the focus goes back to its button. */
  cancelReview() {
    const r = this.#review;
    this.#review = null; this.render();
    if (r) this.querySelector?.(`[data-focus="install-${esc(r.name)}"]`)?.focus?.();
  }
  /** Install what is under review (withdrawals accepted first). */
  async confirmReview() {
    const r = this.#review;
    if (!r || r.state === "checking" || this.#busy) return null;
    if (this.#withdraws && !r.accepted) { this.#regError = new Error(this.t("Accept the withdrawals first.")); this.render(); return null; }
    this.#review = null;
    const a = await this.install(r.name, r.version);
    this.querySelector?.(".mc-installed")?.focus?.();
    return a;
  }

  /** Run one action of the sync view at a time; its result is kept only while nothing newer came. */
  async #syncStep(kind, run) {
    if (this.#sync.busy) return undefined;
    this.#sync.busy = kind; this.#sync.error = null; this.render();
    const sync = this.#sync;
    try { await run(sync); }
    catch (e) {
      if (this.#sync !== sync) return undefined;
      // a refused secret is said where the secret is asked for
      if (e?.status === 401) { this.#regError = e; this.#denied(e); }
      else sync.error = e;
    }
    if (this.#sync === sync) sync.busy = null;
    this.render();
    return true;
  }
  /** The sync state of the container (GET /v1/operator/modules/sync). */
  async loadSyncState() {
    await this.#syncStep("state", async (s) => { const v = await (await this.#operator("/v1/operator/modules/sync")).json(); if (this.#sync === s) s.state = v; });
    return this.#sync.state;
  }
  /** Repeat the module sync of `tenant` (a name), or of all tenants; the job's result is read with `loadSyncResult`. */
  async forceSync(tenant = "") {
    await this.#syncStep("force", async (s) => {
      s.result = null;
      const body = tenant ? JSON.stringify({ tenant }) : undefined;
      const job = await (await this.#operator("/v1/operator/modules/sync", { method: "POST", ...(body ? { headers: { "Content-Type": "application/json" }, body } : {}) })).json();
      if (this.#sync === s) s.job = job;
    });
    return this.#sync.job;
  }
  /** The state and result of the last forced sync (GET /v1/operator/modules/sync/{job}). */
  async loadSyncResult() {
    const job = this.#sync.job?.job;
    if (job == null) return null;
    await this.#syncStep("result", async (s) => {
      const v = await (await this.#operator(`/v1/operator/modules/sync/${encodeURIComponent(job)}`)).json();
      // an answer for a job that is no longer the last one is dropped
      if (this.#sync === s && s.job?.job === job) s.result = v;
    });
    return this.#sync.result;
  }
  /** The tenant typed into the sync view (kept across renders). */
  set syncTenant(v) { this.#sync.tenant = String(v ?? ""); }
  get syncTenant() { return this.#sync.tenant; }

  /** A refused secret is forgotten, so that the form asks again (the tenant session is not touched). */
  #denied(e) { if (e?.status === 401) { this.#secret = ""; this.#registry = null; } }
  forgetSecret() { this.#secret = ""; this.#registry = null; this.#installNote = null; this.#review = null; this.#sync = { state: null, job: null, result: null, error: null, tenant: "", busy: null }; this.render(); }
  async #operator(path, init = {}) {
    if (!this.#secret) throw new ApiError(401, { error_id: "operator.denied", description: this.t("The operator secret is missing.") });
    const r = await this.operatorApi(path, { ...init, headers: { ...(init.headers ?? {}), Authorization: `Bearer ${this.#secret}` } });
    if (!r.ok) throw await ApiError.from(r);
    return r;
  }

  // ---- rendering ----
  render() {
    // the whole component is rebuilt: the focused control (data-focus) gets the focus back
    const active = globalThis.document?.activeElement;
    const focus = active && this.contains?.(active) ? active.getAttribute?.("data-focus") : null;
    this.#render();
    // the line about a renewed acceptance is announced once, not on every render
    if (this.#prepared?.reaccept === true) this.#prepared.reaccept = "told";
    if (focus) this.querySelector?.(`[data-focus="${esc(focus)}"]`)?.focus();
  }
  #render() {
    if (this.operatorMode) return this.replaceChildren(el("div", { class: "mc", "aria-busy": this.#busy ? "true" : "false" }, this.#renderOperator()));
    const t = this.t;
    const mods = this.#modules ?? [];
    const rows = mods.map((m) => { const v = versionOf(m); return el("tr", { "data-module": m.name },
      el("td", {}, m.name, this.#renderLastSync(m)),
      el("td", { title: v.sha256 ?? "" }, v.version ?? "—", v.bundled ? ` (${t("bundled")})` : "",
        v.pending ? el("div", { class: "error-hint" }, fill(t("{version} installed, in force after the next start"), { version: v.pending })) : null),
      el("td", { class: m.loaded === false ? "mc-inactive" : m.active ? "mc-active" : "mc-inactive" },
        m.loaded === false ? t("not loaded") : m.active ? t("active") : t("not active"),
        m.loaded === false && m.loadError ? el("div", { class: "error-hint" }, typeof m.loadError === "string" ? m.loadError : m.loadError.description ?? m.loadError.error_id ?? "", m.loadError?.hint ? ` ${m.loadError.hint}` : "") : null),
      el("td", {}, [m.mandatory === "development" ? t("mandatory in development tenants") : m.mandatory ? t("mandatory") : null, m.developmentOnly ? t("development only") : null, m.code ? t("with code") : null].filter(Boolean).join(", ")),
      el("td", {}, (m.requires ?? []).join(", ") || "—"),
      el("td", {}, m.active || m.loaded === false ? "" : el("fluent-button", { size: "small", "data-focus": `activate-${m.name}`, onclick: () => this.prepare(m.name), disabled: this.#busy }, t("Activate…")))); });
    const stale = mods.find((m) => m.stale)?.stale;
    this.replaceChildren(el("div", { class: "mc", "aria-busy": this.#busy ? "true" : "false" },
      el("h2", {}, t("Modules")),
      this.#loadError ? errLine(this.#loadError) : null,
      this.#error && !this.#prepared && !this.#result ? this.#errorLine(this.#error) : null,
      stale ? el("p", { class: "error-hint mc-stale" }, stale.description ?? t("This server runs an older module state than another one started later."), stale.hint ? ` ${stale.hint}` : "") : null,
      this.#modules == null ? el("fluent-spinner", { size: "tiny" }) :
        mods.length ? el("table", { class: "mc-modules" }, caption(t("Modules of this tenant")), el("thead", {}, el("tr", {}, ...[t("Module"), t("Version"), t("State"), t("Kind"), t("Requires"), t("Action")].map(th))), el("tbody", {}, rows))
          : el("p", { class: "empty" }, t("No modules.")),
      this.#prepared ? this.#renderPrepared() : null,
      this.#result ? this.#renderResult() : null,
      el("section", { class: "panel mc-operator-link" },
        el("h3", {}, t("Install from the registry")),
        el("p", {}, t("Installing is for the operator of the instance. It needs the operator secret and happens on a page of its own that loads no module code.")),
        el("a", { class: "link", href: "operator.html", target: "_blank", rel: "noopener", "data-focus": "operator" }, t("Open the operator page")))));
  }

  #renderPrepared() {
    const t = this.t, p = this.#prepared;
    const red = p.steps.some((s) => s.rights.some((r) => r.color === "red"));
    const blocked = p.order.missing.length || p.order.cycle || p.steps.some((s) => !s.plan || s.check === "failed");
    const checking = p.steps.some((s) => s.check === "pending");
    return el("section", { class: "panel mc-prepare", "data-module": p.name },
      el("h3", { tabindex: "-1" }, fill(t("Activate {name}"), { name: p.name })),
      p.order.missing.length ? el("p", { class: "error" }, fill(t("Required modules are not installed: {list}"), { list: p.order.missing.join(", ") })) : null,
      p.order.cycle ? el("p", { class: "error" }, fill(t("The modules require each other: {list}"), { list: p.order.cycle.join(" → ") })) : null,
      p.steps.some((s) => s.plan?.developmentOnly) ? el("p", { class: "error-hint" }, fill(t("Only a development tenant can activate: {list}"), { list: p.steps.filter((s) => s.plan?.developmentOnly).map((s) => s.name).join(", ") })) : null,
      p.steps.length > 1 ? el("p", {}, fill(t("Activated in this order: {list}"), { list: p.steps.map((s) => s.name).join(" → ") })) : null,
      ...p.steps.map((s) => this.#renderStep(s)),
      this.#error ? this.#errorLine(this.#error) : null,
      p.reaccept ? el("p", { class: "error", role: p.reaccept === "told" ? null : "alert" }, t("The server reports red rights that were not shown before: accept them again.")) : null,
      red ? el("label", { class: "mc-accept" },
        el("input", { type: "checkbox", "data-focus": "accept", checked: p.accepted, disabled: this.#busy, onchange: (ev) => this.accept(!!ev.target.checked) }),
        " ", t("I accept the rights marked red: they reach beyond the module's own rooms or types.")) : null,
      el("div", { class: "mc-bar" },
        el("fluent-button", { appearance: "primary", "data-focus": "activate", disabled: !!blocked || checking || (red && !p.accepted) || this.#busy, onclick: () => this.activate() }, t("Activate")),
        el("fluent-button", { "data-focus": "cancel", disabled: this.#busy, onclick: () => this.cancel() }, t("Cancel"))));
  }

  #renderStep(s) {
    const t = this.t, plan = s.plan;
    if (!plan) return el("p", { class: "error" }, fill(t("The catalog does not describe {name}."), { name: s.name }));
    const list = (label, items) => items.length ? el("p", {}, `${label}: `, items.join(", ")) : null;
    return el("div", { class: "mc-step", "data-step": s.name },
      el("h4", {}, s.name, plan.developmentOnly ? ` (${t("development only")})` : ""),
      list(t("Rooms"), plan.rooms),
      list(t("Profiles"), plan.profiles.map((p) => p.includes.length ? `${p.name} (+ ${p.includes.join(", ")})` : p.name)),
      list(t("Carriers"), plan.carriers.map((c) => `${c.name}${c.profiles.length ? ` [${c.profiles.join(", ")}]` : ""}`)),
      plan.imprints.length ? el("p", {}, `${t("Attached to existing objects")}: `, plan.imprints.map((i) => `${i.type} → ${i.on.join(", ")}`).join("; ")) : null,
      this.#rooms ? this.#renderRoomKinds(plan.roomKinds ?? []) : null,
      s.check === "server" && s.server?.imprinted ? el("p", {}, fill(t("{n} existing objects would receive imprinted types"), { n: s.server.imprinted })) : null,
      s.check === "pending" ? el("p", { class: "mc-check", role: "status" }, el("fluent-spinner", { size: "tiny" }), " ", t("The server is checking the activation…"))
        : s.check === "server" ? el("p", { class: "mc-check", role: "status" }, t("Checked by the server in a dry run: these are the rights it would grant."))
        : s.check === "failed" ? el("div", { class: "mc-check" }, el("p", {}, t("The server would refuse this activation:")), this.#errorLine(s.checkError))
        : el("p", { class: "mc-check" }, this.dryRuns ? t("Preview from the catalog: the server checks this module once the modules before it are active.")
          : t("Preview from the catalog only: this server cannot check an activation in advance.")),
      this.#rightsTable(s.rights, s.name, `rights-${s.name}`));
  }

  /** The room of a row as shown: for a right without room "room of the seat" (seat profile) or "where the profile is assigned". */
  #roomText(r) {
    if (this.#rooms && r.unfixed) return this.t("where the profile is assigned");
    return this.#rooms && (r.seat || r.room === null) ? this.t("room of the seat") : r.room ?? "";
  }

  /** The rights of module `name` as a table; `focus` names its scroll region for focus after a render. */
  #rightsTable(rights, name, focus) {
    const t = this.t;
    if (!rights.length) return el("p", { class: "empty" }, t("The module brings no rights."));
    const why = new Map([["root", t("root room")], ["room", t("room of another module")], ["any-type", t("all types")], ["foreign-type", t("types of other modules")],
      ["guardian", t("guardian: may do everything")], ["server", t("the server marks it as beyond the module")], ["foreign-include", t("includes a profile of another module")], ["foreign-carrier-profile", t("a carrier of the module gets a profile of another module")],
      ["reserved-art", t("a reserved right at a seat (grant, place, remove)")], ["rights.room_art_broad", t("a right in the whole room, without types")],
      ["rights.folder_broad", t("write on folders reaches every folder in the room, also of other folder types")]]);
    // sign and condition only where a row has a minus or block right or a condition
    const cond = showsConditions(rights);
    const cols = cond ? [t("Reach"), t("Profile"), t("Sign"), t("Rights"), t("Types"), t("Room"), t("Condition")] : [t("Reach"), t("Profile"), t("Rights"), t("Types"), t("Room")];
    // a right without types on a server with room kinds is a room right (rows only the server lists
    // too): placing needs reading the object, the other kinds reach every object of the room
    const typesText = (r) => {
      if (!(r.typeless || (this.#rooms && !r.types.length && r.art.some((a) => ROOM_ARTS.includes(a))))) return r.types.join(", ");
      return [r.art.includes("place") ? t("in the whole room, every readable object") : null,
        r.art.some((a) => a !== "place" && ROOM_ARTS.includes(a)) ? t("in the whole room, every object") : null].filter(Boolean).join("; ");
    };
    // a wide table scrolls sideways in a region of its own (reachable by keyboard), not the page
    return el("div", { class: "rs-scroll", role: "region", tabindex: "0", "data-focus": focus,
      "aria-label": fill(t("{heading}: table, scrolls sideways"), { heading: fill(t("Rights of {module}"), { module: name }) }) }, el("table", { class: "mc-rights" }, caption(t("Rights")),
      el("thead", {}, el("tr", {}, ...cols.map(th))),
      el("tbody", {}, rights.map((r) => el("tr", { class: `mc-${r.color}`, "data-color": r.color },
        el("td", { class: "mc-mark" }, r.color === "red" ? `▲ ${t("beyond")}` : `● ${t("within")}`, r.color === "red" && r.reasons.length ? el("div", { class: "mc-why" }, r.reasons.map((x) => why.get(x) ?? x).join(", ")) : null),
        el("td", {}, r.profile), cond ? el("td", {}, r.sign ?? "—") : null, el("td", {}, r.art.map((a) => (["guardian", "includes", "assigned"].includes(a) ? t(a) : a)).join(", ")),
        el("td", {}, typesText(r)),
        el("td", {}, this.#roomText(r)), cond ? el("td", {}, r.when ?? "") : null)))));
  }

  /** The room kinds of a module with their seats: profiles, how a seat is filled, single. */
  #renderRoomKinds(kinds) {
    const t = this.t, lang = pageLang();
    if (!kinds.length) return null;
    const how = new Map([["grant", t("directly or by an operation of the module")], ["operation", t("only by an operation of the module")]]);
    return el("div", { class: "mc-kinds" },
      el("p", {}, `${t("Room kinds")}:`),
      ...kinds.map((k) => el("div", { class: "mc-kind", "data-kind": k.name },
        el("h5", {}, titleOf(k.title, lang), titleOf(k.title, lang) !== k.name ? ` (${k.name})` : ""),
        k.retired ? el("p", { class: "error-hint" }, t("This room kind is no longer used.")) : null,
        k.seats.length ? el("table", { class: "mc-seats" }, caption(fill(t("Seats of {kind}"), { kind: titleOf(k.title, lang) })),
          el("thead", {}, el("tr", {}, ...[t("Seat"), t("Profiles"), t("Filled"), t("Holders")].map(th))),
          el("tbody", {}, k.seats.map((x) => el("tr", { "data-seat": x.name },
            el("th", { scope: "row" }, titleOf(x.title, lang)),
            el("td", {}, x.profiles.join(", ")),
            el("td", {}, how.get(x.fill) ?? x.fill ?? "—", x.operation ? ` (${x.operation})` : ""),
            el("td", {}, x.single ? t("at most one holder") : t("several holders"))))))
          : el("p", { class: "empty" }, t("No seats.")))));
  }

  /** The last sync report of a module, when the server names one (`lastSync: {at, report}`). */
  #renderLastSync(m) {
    const t = this.t, s = lastSyncOf(m);
    if (!s) return null;
    const n = s.report.withdraws.length, k = s.report.changes.length + s.report.warnings.length;
    const counts = [n ? (n === 1 ? t("1 withdrawal") : fill(t("{n} withdrawals"), { n })) : null, k ? (k === 1 ? t("1 notice") : fill(t("{n} notices"), { n: k })) : null].filter(Boolean);
    const at = s.at && !Number.isNaN(Date.parse(s.at)) ? new Date(s.at).toLocaleString(pageLang()) : s.at;
    const head = `${t("Last sync")}${at ? ` ${at}` : ""}: ${counts.length ? counts.join(", ") : t("nothing to report")}`;
    if (!counts.length) return el("div", { class: "error-hint mc-last-sync" }, head);
    // stays open across renders
    return el("details", { class: "mc-last-sync", open: this.#openSyncs.has(m.name), ontoggle: (ev) => { if (ev.target?.open) this.#openSyncs.add(m.name); else this.#openSyncs.delete(m.name); } },
      el("summary", { class: n ? "error-hint" : null, "data-focus": `last-sync-${m.name}` }, head), this.#renderReport(s.report));
  }

  /** One item of a report: id (or text), tenant, the server's text and hint, the parameters as a list. */
  #reportItem(x) {
    const t = this.t;
    return el("li", { "data-id": x.id ?? null },
      x.id ? el("code", {}, x.id) : null, x.text ? `${x.id ? " " : ""}${x.text}` : "", x.tenant ? ` · ${t("Tenant")} ${x.tenant}` : "",
      x.description ? el("div", {}, x.description) : null, x.hint ? el("div", { class: "error-hint" }, x.hint) : null,
      paramLines(x.params).length ? el("ul", { class: "mc-params" }, paramLines(x.params).map((y) => el("li", {}, y))) : null);
  }
  #reportGroups(groups) {
    return groups.map((g) => el("div", { class: "mc-report-group", "data-group": g.id ?? "" }, g.id ? el("h6", {}, g.id) : null, el("ul", {}, g.items.map((x) => this.#reportItem(x)))));
  }
  /** A report `{changes, withdraws, warnings}`: withdrawals first, then changes and warnings, grouped by id. */
  #renderReport(report) {
    const t = this.t;
    if (reportEmpty(report)) return el("p", { class: "empty" }, t("nothing to report"));
    return el("div", { class: "mc-report" },
      report.withdraws.length ? el("section", { class: "mc-withdrawals" }, el("h5", { class: "error" }, t("Withdrawals")), ...this.#reportGroups(groupById(report.withdraws))) : null,
      report.changes.length ? el("section", { class: "mc-changes" }, el("h5", {}, t("Changes")), ...this.#reportGroups(groupById(report.changes))) : null,
      report.warnings.length ? el("section", { class: "mc-warnings" }, el("h5", {}, t("Warnings")), ...this.#reportGroups(groupById(report.warnings))) : null);
  }

  /** An error at the action: a refusal of a module (by `params.module`, else its error id) is named as such. */
  #errorLine(e) {
    const mod = moduleOfError(e, (this.#modules ?? []).map((m) => m.name));
    return errLine(e, mod ? fill(this.t("Refused by module {module}:"), { module: mod }) : null);
  }

  #renderResult() {
    const t = this.t, res = this.#result;
    return el("section", { class: "panel mc-result", role: "status" },
      ...res.done.map((a) => el("div", { "data-activated": a.module },
        el("h3", { tabindex: "-1" }, fill(t(a.already ? "{name} was active already" : a.notDry ? "{name} may be active" : "{name} is active"), { name: a.module })),
        a.unreadable ? el("p", { class: "error-hint" }, t("The server activated the module, but its answer could not be read.")) : null,
        a.notDry ? el("p", { class: "error" }, t("The server answered a dry run as an activation: the module may be active now.")) : null,
        el("p", {}, [a.txn != null ? `${t("Transaction")} ${a.txn}` : null, Array.isArray(a.rooms) && a.rooms.length ? `${t("Rooms")}: ${a.rooms.join(", ")}` : null,
          Array.isArray(a.carriers) && a.carriers.length ? `${t("Carriers")}: ${a.carriers.join(", ")}` : null, a.imprinted ? fill(t("{n} objects received imprinted types"), { n: a.imprinted }) : null].filter(Boolean).join(" · ")),
        a.differences.length ? el("div", { class: "error mc-diff", role: "alert" }, t("The server granted other rights than the preview showed:"),
          el("ul", {}, a.differences.map((d) => el("li", {}, `${d.kind === "color" ? `${d.preview} → ${d.server}` : t(d.kind === "server-only" ? "only on the server" : "only in the preview")}: ${d.right.profile} ${(d.right.art ?? []).join(",")} ${(d.right.types ?? []).join(",")} @ ${this.#roomText(d.right)}`)))) : null,
        this.#rightsTable((a.shown ?? rightsOf(a)).map((r) => ({ ...r, reasons: [] })), a.module, `rights-done-${a.module}`))),
      res.failed ? el("p", { class: "error mc-failed", tabindex: "-1" }, fill(t("{name} was not activated."), { name: res.failed })) : null,
      this.#error && !this.#prepared ? this.#errorLine(this.#error) : null,
      res.done.length ? el("p", {}, t("Reload the page to see the views of the new modules."), " ",
        el("fluent-button", { size: "small", "data-focus": "reload", onclick: () => globalThis.location?.reload() }, t("Reload"))) : null);
  }

  // ---- rendering in operator mode (texts below are all in CONSOLE_DE: the operator page has no others) ----
  #renderOperator() {
    const t = this.t;
    const input = el("input", { type: "password", autocomplete: "new-password", class: "mc-secret", "aria-label": t("Operator secret"), "data-focus": "secret" });
    const known = this.#modules != null;
    return el("section", { class: "panel mc-operator" },
      el("h2", {}, t("Install from the registry")),
      el("p", {}, t("Installing needs the operator secret of the instance (I3CM_OPERATOR_TOKEN). It stays in this page's memory only; this page loads no module code. A module takes effect after the next start of the server, and is then activated per tenant.")),
      this.#secret
        ? el("div", { class: "mc-bar" }, el("fluent-button", { size: "small", "data-focus": "reload-registry", onclick: () => this.loadRegistry() }, t("Reload registry")), el("fluent-button", { size: "small", "data-focus": "forget", onclick: () => this.forgetSecret() }, t("Forget the secret")))
        : el("form", { class: "mc-bar", onsubmit: (ev) => { ev.preventDefault(); this.loadRegistry(input.value.trim()); input.value = ""; } },
          input, el("fluent-button", { type: "submit", size: "small" }, t("Show registry"))),
      this.#regError ? errLine(this.#regError) : null,
      this.#review ? this.#renderReview() : null,
      this.#installNote ? el("div", { class: "mc-installed", role: "status", tabindex: "-1" },
        fill(t("{name} installed"), { name: this.#installNote.answer?.installed?.module ?? this.#installNote.name }), " — ",
        this.#installNote.answer?.note ?? t("in force after the next start"),
        ...(this.#installNote.answer?.installed?.warnings ?? []).map((w) => el("div", { class: "error-hint" }, w))) : null,
      this.#registry ? (registryView(this.#registry, this.#modules).length ? el("table", { class: "mc-registry" }, caption(t("Modules in the registry")),
        el("thead", {}, el("tr", {}, ...[t("Module"), t("Version"), t("Requires"), t("Signed by key"), t("Installed"), t("Action")].map(th))),
        el("tbody", {}, registryView(this.#registry, this.#modules).map((r) => {
          const pick = el("select", { class: "mc-version", "aria-label": t("Version"), "data-focus": `version-${r.name}`, onchange: () => this.#picked.set(r.name, pick.value) },
            r.versions.map((v) => el("option", { value: v, selected: (this.#picked.get(r.name) ?? r.latest) === v }, v)));
          return el("tr", { "data-registry": r.name },
            el("td", {}, r.name), el("td", {}, pick), el("td", {}, r.requires.join(", ") || "—"),
            el("td", { title: r.signedBy ?? "" }, r.signedBy ? `${r.signedBy.slice(0, 12)}…` : t("trusted keys of the instance")),
            el("td", {}, this.#pending.has(r.name) ? t("after the next start") : !known ? "—" : r.installed ? t("yes") : t("no")),
            el("td", {}, el("fluent-button", { size: "small", "data-focus": `install-${r.name}`, disabled: this.#busy || this.#review?.state === "checking", onclick: async () => {
              const v = pick.value || r.latest;
              // a server with room kinds and seats shows what the installation withdraws first;
              // only a server without them is asked as before
              // one question at a time: a second click while the first is asked does nothing
              if (this.#asking) return;
              this.#asking = true;
              try {
                if ((await this.reviewInstall(r.name, v)) !== null) return;
                if (globalThis.confirm && !globalThis.confirm(fill(t("Install {name} {version}? It takes effect after the next start of the server."), { name: r.name, version: v }))) return;
              } finally { this.#asking = false; }
              this.install(r.name, v);
            } }, known && r.installed ? t("Install again") : t("Install"))));
        }))) : el("p", { class: "empty" }, t("The registry lists no modules."))) : null,
      this.#secret && this.#rooms ? this.#renderSync() : null);
  }

  /** The installation under review: the server's dry run per tenant, withdrawals first, then the confirmation. */
  #renderReview() {
    const t = this.t, r = this.#review, v = r.view;
    const withdraws = this.#withdraws;
    const once = (key) => { const fresh = !announced.has(key); if (fresh) announced.add(key); return fresh ? "status" : null; };
    return el("section", { class: "panel mc-review", "data-module": r.name },
      el("h3", { tabindex: "-1", "data-focus": "review" }, fill(t("Install {name} {version}?"), { name: r.name, version: r.version ?? "" })),
      r.state === "checking" ? el("p", {}, el("fluent-spinner", { size: "tiny" }), " ", t("The server is checking the installation…"))
        : r.state === "unavailable" ? el("div", {}, el("p", { class: "error-hint mc-no-dry-run", role: once(r) },
          r.noPreview ? t("This server cannot preview the withdrawals of an installation yet: they are in the report after the start.") : t("Withdrawals only in the report after the start")),
          r.error ? this.#errorLine(r.error) : null)
        : el("div", {},
          el("p", { role: once(r) }, t("Checked by the server in a dry run for every tenant.")),
          // withdrawals of all tenants first, each named with its tenant
          withdrawalsOf(v.tenants).length ? el("section", { class: "mc-withdrawals" }, el("h4", { class: "error" }, t("Withdrawals")), ...this.#reportGroups(withdrawalsOf(v.tenants))) : null,
          v.tenants.length ? el("ul", { class: "mc-tenants" }, v.tenants.map((x) => el("li", { "data-tenant": x.tenant ?? "" }, `${t("Tenant")} ${x.name}`,
            x.report ? this.#renderReport({ ...x.report, withdraws: [] }) : el("p", { class: "error-hint" }, t("The report of this tenant could not be read."))))) : el("p", { class: "empty" }, t("No tenants."))),
      withdraws ? el("label", { class: "mc-accept" },
        el("input", { type: "checkbox", "data-focus": "accept-withdrawals", checked: r.accepted, disabled: this.#busy, onchange: (ev) => this.acceptWithdrawals(!!ev.target.checked) }),
        " ", acceptText(v.tenants, t)) : null,
      el("p", {}, t("It takes effect after the next start of the server.")),
      el("div", { class: "mc-bar" },
        el("fluent-button", { appearance: "primary", "data-focus": "install-confirm", disabled: r.state === "checking" || this.#busy || (withdraws && !r.accepted), onclick: () => this.confirmReview() }, t("Install")),
        el("fluent-button", { "data-focus": "install-cancel", disabled: this.#busy, onclick: () => this.cancelReview() }, t("Cancel"))));
  }

  /** The module sync of tenants: state of this container, a forced sync and its result with its report. */
  #renderSync() {
    const t = this.t, s = this.#sync, busy = !!s.busy;
    const tenant = el("input", { type: "text", class: "mc-version", value: s.tenant, "aria-label": t("Tenant name"), placeholder: t("Tenant name"), "data-focus": "sync-tenant",
      oninput: (ev) => { s.tenant = ev.target.value; } });
    const st = s.state;
    const status = new Map([["running", t("running")], ["done", t("done")], ["failed", t("failed")]]);
    const res = syncResultView(s.result);
    // a failed module: its error with text and hint, introduced by the module (`params.module`)
    const failedLine = (f) => (typeof f === "string" ? el("div", { class: "error" }, f)
      : errLine(errorFrom(f), typeof f.params?.module === "string" ? `${f.params.module}:` : f.error_id ? `${f.error_id}:` : null));
    const errorOf = (e) => (e == null ? null : typeof e === "string" ? el("div", { class: "error" }, e) : errLine(errorFrom(e), null));
    const extra = (x) => paramLines(Object.fromEntries(Object.entries({ frozenSkipped: x.frozenSkipped, requiresUnmet: x.requiresUnmet })
      .filter(([, v]) => v != null && v !== 0 && !(Array.isArray(v) && !v.length) && !(typeof v === "object" && !Array.isArray(v) && !Object.keys(v).length))));
    const once = (key) => { if (!key || announced.has(key)) return null; announced.add(key); return "status"; };
    return el("section", { class: "panel mc-sync", "aria-busy": busy ? "true" : "false" },
      el("h3", {}, t("Module sync of tenants")),
      el("div", { class: "mc-bar" }, el("fluent-button", { size: "small", "data-focus": "sync-state", disabled: busy, onclick: () => this.loadSyncState() }, t("Show sync state"))),
      st && typeof st === "object" ? el("ul", { class: "mc-sync-state" },
        el("li", {}, `${t("Background pass done")}: ${st.backgroundDone ? t("yes") : t("no")}`),
        el("li", {}, `${t("Running")}: ${st.running ?? 0} · ${t("Queued")}: ${(st.queuedRequested ?? 0) + (st.queuedBackground ?? 0)}`),
        st.stale ? el("li", { class: "error-hint" }, t("This server runs an older module state than another one started later.")) : null,
        ...(Array.isArray(st.failing) ? st.failing : []).map((f) => el("li", { class: "error" }, `${t("Sync fails")}: ${f?.tenant ?? ""}`, f?.module ? ` (${f.module})` : "", f?.error ? ` · ${typeof f.error === "string" ? f.error : f.error.description ?? f.error.error_id ?? ""}` : ""))) : null,
      el("form", { class: "mc-bar", onsubmit: (ev) => { ev.preventDefault(); if (s.tenant.trim()) this.forceSync(s.tenant.trim()); } },
        tenant,
        el("fluent-button", { type: "submit", size: "small", "data-focus": "sync-tenant-run", disabled: busy }, t("Sync this tenant")),
        el("fluent-button", { size: "small", "data-focus": "sync-all", disabled: busy, onclick: () => {
          if (globalThis.confirm && !globalThis.confirm(t("Sync all tenants again, lifecycle hooks included?"))) return;
          this.forceSync("");
        } }, t("Sync all tenants…"))),
      s.job?.job != null ? el("div", { class: "mc-bar" }, `${t("Sync")} ${s.job.job}`,
        el("fluent-button", { size: "small", "data-focus": "sync-result", disabled: busy, onclick: () => this.loadSyncResult() }, t("Show result"))) : null,
      s.error ? this.#errorLine(s.error) : null,
      res ? el("div", { class: "mc-sync-result" },
        el("p", { role: once(s.result) }, `${t("Sync")} ${s.job?.job ?? ""}: ${status.get(res.status) ?? res.status ?? ""}`),
        res.status === "failed" ? errorOf(res.error) : null,
        // withdrawals of all tenants first, as a group of their own
        res.tenants.some((x) => x.withdraws.length) ? el("section", { class: "mc-withdrawals" }, el("h4", { class: "error" }, t("Withdrawals")), ...this.#reportGroups(withdrawalsOf(res.tenants))) : null,
        res.tenants.length ? el("ul", { class: "mc-tenants" }, res.tenants.map((x) => el("li", { "data-tenant": x.tenant ?? "" }, `${t("Tenant")} ${x.name}`,
          x.failed.length ? el("div", { class: "mc-failed-modules" }, `${t("failed modules")}:`, ...x.failed.map(failedLine)) : null,
          reportEmpty({ ...x.report, withdraws: [] }) ? (x.failed.length || x.withdraws.length ? null : el("p", { class: "empty" }, t("nothing to report"))) : this.#renderReport({ ...x.report, withdraws: [] }),
          extra(x).length ? el("ul", { class: "mc-params" }, extra(x).map((y) => el("li", {}, y))) : null))) : null) : null);
  }
}
customElements.define("base-module-console", BaseModuleConsole);
