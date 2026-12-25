import { el } from "../lib/dom.js";
import { ApiError } from "../lib/api-error.js";
import { rightsPreview, activationPlan, activationOrder, registryView, compareRights, mergeRights, versionOf, compareVersions } from "../lib/modules.js";

/** The well-formed rights rows of a server answer (an answer that is not shaped as expected shows none). */
const rightsOf = (a) => (Array.isArray(a?.rights) ? a.rights : [])
  .filter((r) => r && typeof r === "object" && Array.isArray(r.art ?? []) && Array.isArray(r.types ?? []))
  .map((r) => ({ ...r, art: r.art ?? [], types: r.types ?? [] }));
/** A value for an attribute selector (CSS.escape where there is one). */
const esc = (v) => (globalThis.CSS?.escape ? CSS.escape(String(v)) : String(v).replace(/["\\]/g, "\\$&"));

import { frameTexts } from "../lib/frame-texts.js";
const T0 = frameTexts;
const fill = (s, args) => s.replace(/\{(\w+)\}/g, (_, k) => String(args[k] ?? ""));
/** Errors are announced once (role=alert on the first render that shows them), not on every re-render. */
const announced = new WeakSet();
const errLine = (e) => {
  const fresh = e && typeof e === "object" && !announced.has(e);
  if (fresh) announced.add(e);
  return el("div", { class: "error", role: fresh ? "alert" : null }, e?.message ?? String(e), e?.hint ? el("div", { class: "error-hint" }, e.hint) : null);
};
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

  get operatorMode() { return this.getAttribute("mode") === "operator"; }
  connectedCallback() { if (this.operatorMode || this.#modules) this.render(); else this.load(); }

  /** Read the modules and the catalog again. */
  async load() {
    this.#loadError = null;
    try {
      const [mods, cat] = await Promise.all([this.api("/v1/modules").then((r) => r.json()), this.api("/v1/catalog").then((r) => r.json())]);
      this.#modules = mods; this.#catalog = cat;
    } catch (e) { this.#loadError = e; this.#modules ??= []; }
    this.render();
  }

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
      const plan = activationPlan(this.#catalog, n), rights = rightsPreview(this.#catalog, n) ?? [];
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
    const done = [{ ...a, module: s.name, notDry: true, differences: Array.isArray(a.rights) ? compareRights(s.rights, rightsOf(a)) : [] }];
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
        if (fresh?.notDry) { done.push({ ...fresh.answer, module: s.name, notDry: true, differences: Array.isArray(fresh.answer.rights) ? compareRights(s.rights, rightsOf(fresh.answer)) : [] }); throw new Error(this.t("The server did not answer with a dry run; reload the page before activating.")); }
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
        done.push({ ...answer, module: answer.module ?? s.name, differences: Array.isArray(answer.rights) ? compareRights(s.rights, rightsOf(answer)) : [] });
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
  /** A refused secret is forgotten, so that the form asks again (the tenant session is not touched). */
  #denied(e) { if (e?.status === 401) { this.#secret = ""; this.#registry = null; } }
  forgetSecret() { this.#secret = ""; this.#registry = null; this.#installNote = null; this.render(); }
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
      el("td", {}, m.name),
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
      this.#error ? errLine(this.#error) : null,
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
      s.check === "server" && s.server?.imprinted ? el("p", {}, fill(t("{n} existing objects would receive imprinted types"), { n: s.server.imprinted })) : null,
      s.check === "pending" ? el("p", { class: "mc-check", role: "status" }, el("fluent-spinner", { size: "tiny" }), " ", t("The server is checking the activation…"))
        : s.check === "server" ? el("p", { class: "mc-check", role: "status" }, t("Checked by the server in a dry run: these are the rights it would grant."))
        : s.check === "failed" ? el("div", { class: "mc-check" }, el("p", {}, t("The server would refuse this activation:")), errLine(s.checkError))
        : el("p", { class: "mc-check" }, this.dryRuns ? t("Preview from the catalog: the server checks this module once the modules before it are active.")
          : t("Preview from the catalog only: this server cannot check an activation in advance.")),
      this.#rightsTable(s.rights));
  }

  #rightsTable(rights) {
    const t = this.t;
    if (!rights.length) return el("p", { class: "empty" }, t("The module brings no rights."));
    const why = { root: t("root room"), room: t("room of another module"), "any-type": t("all types"), "foreign-type": t("types of other modules"),
      guardian: t("guardian: may do everything"), server: t("the server marks it as beyond the module"), "foreign-include": t("includes a profile of another module"), "foreign-carrier-profile": t("a carrier of the module gets a profile of another module") };
    return el("table", { class: "mc-rights" }, caption(t("Rights")),
      el("thead", {}, el("tr", {}, ...[t("Reach"), t("Profile"), t("Sign"), t("Rights"), t("Types"), t("Room"), t("Condition")].map(th))),
      el("tbody", {}, rights.map((r) => el("tr", { class: `mc-${r.color}`, "data-color": r.color },
        el("td", { class: "mc-mark" }, r.color === "red" ? `▲ ${t("beyond")}` : `● ${t("within")}`, r.color === "red" && r.reasons.length ? el("div", { class: "mc-why" }, r.reasons.map((x) => why[x]).join(", ")) : null),
        el("td", {}, r.profile), el("td", {}, r.sign ?? "—"), el("td", {}, r.art.map((a) => (["guardian", "includes", "assigned"].includes(a) ? t(a) : a)).join(", ")), el("td", {}, r.types.join(", ")),
        el("td", {}, r.room), el("td", {}, r.when ?? "")))));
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
          el("ul", {}, a.differences.map((d) => el("li", {}, `${d.kind === "color" ? `${d.preview} → ${d.server}` : t(d.kind === "server-only" ? "only on the server" : "only in the preview")}: ${d.right.profile} ${(d.right.art ?? []).join(",")} ${(d.right.types ?? []).join(",")} @ ${d.right.room}`)))) : null,
        this.#rightsTable(rightsOf(a).map((r) => ({ ...r, reasons: [] }))))),
      res.failed ? el("p", { class: "error mc-failed", tabindex: "-1" }, fill(t("{name} was not activated."), { name: res.failed })) : null,
      res.done.length ? el("p", {}, t("Reload the page to see the views of the new modules."), " ",
        el("fluent-button", { size: "small", "data-focus": "reload", onclick: () => globalThis.location?.reload() }, t("Reload"))) : null);
  }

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
      this.#installNote ? el("div", { class: "mc-installed", role: "status" },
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
            el("td", {}, el("fluent-button", { size: "small", "data-focus": `install-${r.name}`, disabled: this.#busy, onclick: () => {
              const v = pick.value || r.latest;
              if (globalThis.confirm && !globalThis.confirm(fill(t("Install {name} {version}? It takes effect after the next start of the server."), { name: r.name, version: v }))) return;
              this.install(r.name, v);
            } }, known && r.installed ? t("Install again") : t("Install"))));
        }))) : el("p", { class: "empty" }, t("The registry lists no modules."))) : null);
  }
}
customElements.define("base-module-console", BaseModuleConsole);
