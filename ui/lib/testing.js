// Test helpers for module components with node --test (no browser):
//   import { fakeApi, installDom } from "<frame>/ui/lib/testing.js";
//   installDom();                         // HTMLElement, customElements, document: just enough for I3cmElement
//   const { HelloElement } = await import("../ui/hello.js");   // import after installDom
//   resetFocus();                         // the focus on nothing again, between tests that look at it
//   const api = fakeApi({ "GET /v1/objects/1": { status: 200, body: { id: "1", _version: 3 } } });
// fakeApi answers like the frame's api: a Response-like object for 2xx, an ApiError otherwise;
// unknown routes answer 404 object.not_found. api.calls lists every request.
import { ApiError } from "./api-error.js";

export function fakeApi(routes = {}) {
  const calls = [];
  const api = async (path, init = {}) => {
    const method = (init.method ?? "GET").toUpperCase();
    const body = init.body == null ? undefined : typeof init.body === "string" ? JSON.parse(init.body) : init.body;
    calls.push({ method, path, headers: init.headers ?? {}, body });
    let r = routes[`${method} ${path}`] ?? routes[path];
    if (typeof r === "function") r = await r({ method, path, headers: init.headers ?? {}, body });
    r ??= { status: 404, body: { error_id: "object.not_found", description: "no such object", hint: "check the id" } };
    const status = r.status ?? 200;
    if (status >= 400) throw new ApiError(status, r.body ?? {});
    const text = r.body === undefined ? "" : typeof r.body === "string" ? r.body : JSON.stringify(r.body);
    return { ok: true, status, headers: new Map(Object.entries(r.headers ?? {})), json: async () => JSON.parse(text), text: async () => text };
  };
  api.calls = calls;
  return api;
}

/** A minimal DOM for components under node --test: elements with attributes, children, dataset, events,
 *  and focus: `focus()` sets `document.activeElement`; an element whose focus is taken out of the
 *  tree by `replaceChildren` leaves it on `document.body`, as a browser does. Selectors: a tag, a
 *  class (".x"), "*", "[attr]" and '[attr="value"]'. */
export function installDom() {
  if (globalThis.document?.__i3cmFake === false) return;
  class Node_ {}
  class Element_ extends Node_ {
    constructor(tag = "div") { super(); this.localName = tag; this.children = []; this.attributes = new Map(); this.dataset = {}; this.listeners = {}; this.isConnected = false; this.textContent = ""; }
    setAttribute(k, v) { this.attributes.set(k, String(v)); }
    getAttribute(k) { return this.attributes.has(k) ? this.attributes.get(k) : null; }
    removeAttribute(k) { this.attributes.delete(k); }
    hasAttribute(k) { return this.attributes.has(k); }
    append(...kids) { for (const k of kids) { this.children.push(k); if (k instanceof Element_) k.parentNode = this; } this.textContent = this.children.map((c) => (c instanceof Element_ ? c.textContent : String(c))).join(""); }
    replaceChildren(...kids) {
      const doc = globalThis.document, lost = doc?.activeElement && doc.activeElement !== this && this.contains(doc.activeElement);
      for (const c of this.children) if (c instanceof Element_) c.parentNode = null;
      this.children = []; this.append(...kids);
      if (lost) doc.activeElement = doc.body ?? null;
    }
    contains(x) { for (let e = x; e; e = e.parentNode) if (e === this) return true; return false; }
    focus() { if (globalThis.document) globalThis.document.activeElement = this; }
    blur() { const doc = globalThis.document; if (doc?.activeElement === this) doc.activeElement = doc.body ?? null; }
    setSelectionRange(start, end) { this.selectionStart = start; this.selectionEnd = end; }
    querySelectorAll(sel) {
      const attr = /^\[([\w-]+)(?:="(.*)")?\]$/.exec(sel);
      const hit = (c) => sel === "*" || c.localName === sel || (sel.startsWith(".") && c.getAttribute("class") === sel.slice(1))
        || (attr && c.hasAttribute(attr[1]) && (attr[2] === undefined || c.getAttribute(attr[1]) === attr[2]));
      const out = []; const walk = (e) => { for (const c of e.children ?? []) if (c instanceof Element_) { if (hit(c)) out.push(c); walk(c); } }; walk(this); return out;
    }
    querySelector(sel) { return this.querySelectorAll(sel)[0] ?? null; }
    addEventListener(t, f) { (this.listeners[t] ??= []).push(f); }
    dispatchEvent(ev) { for (const f of this.listeners[ev.type] ?? []) f(ev); return true; }
  }
  const registry = new Map();
  globalThis.Node = Node_;
  globalThis.HTMLElement = Element_;
  globalThis.customElements = { define: (n, c) => registry.set(n, c), get: (n) => registry.get(n), whenDefined: async (n) => registry.get(n) };
  // components look up `[data-focus="…"]` with CSS.escape
  globalThis.CSS ??= { escape: (s) => String(s).replace(/["\\]/g, "\\$&") };
  globalThis.CustomEvent ??= class CustomEvent extends Event { constructor(t, o = {}) { super(t, o); this.detail = o.detail; } };
  globalThis.document = { __i3cmFake: true, activeElement: null, body: new Element_("body"), createElement: (t) => { const C = registry.get(t); const e = C ? new C() : new Element_(t); e.localName = t; return e; }, createElementNS: (_, t) => new Element_(t) };
  /** Put an element "into the document" (connectedCallback, isConnected). */
  globalThis.document.connect = (e) => { e.isConnected = true; e.connectedCallback?.(); return e; };
}

/** Put the focus on nothing (between tests that look at `document.activeElement`). */
export function resetFocus() {
  if (globalThis.document?.__i3cmFake) globalThis.document.activeElement = null;
}

/** Wait until queued updates of components ran. */
export const settle = () => new Promise((r) => setTimeout(r, 0));
