// A little more browser than lib/testing.js installDom gives, for tests of building blocks that use
// the history, the focus and the tree of elements (<base-folder>): call after installDom, before
// importing the component. Only for the test file that calls it (node --test runs each file alone).
//   extendDom()            text and connection from the parent, contains/closest/matches, `[attr]`
//                          selectors, focus (document.activeElement), click, getRootNode
//   fakeBrowser(hash)      window (events), location and history with entries; `go(n)` moves and fires popstate
//   fire(el, type, props)  an event on one element (no bubbling), with `target` and preventDefault
export function extendDom() {
  const E = globalThis.HTMLElement.prototype;
  const isEl = (x) => x instanceof globalThis.HTMLElement;
  // the text of the children, read now (the plain fake keeps a copy made when appending)
  Object.defineProperty(E, "textContent", {
    configurable: true,
    get() { return (this.children ?? []).map((c) => (isEl(c) ? c.textContent : String(c))).join(""); },
    set(v) { for (const c of this.children ?? []) if (isEl(c) && c.parentNode === this) c.parentNode = null; this.children = v === "" || v == null ? [] : [String(v)]; },
  });
  // connected: put into the document itself (document.connect) or inside an element that is
  Object.defineProperty(E, "isConnected", {
    configurable: true,
    get() { return !!this._connected || !!this.parentNode?.isConnected; },
    set(v) { this._connected = v; },
  });
  E.append = function (...kids) {
    for (const k of kids) {
      if (isEl(k)) {
        // an element moves: it leaves its parent first
        const p = k.parentNode;
        if (p) p.children = p.children.filter((c) => c !== k);
        k.parentNode = this;
      }
      this.children.push(k);
    }
  };
  E.replaceChildren = function (...kids) {
    for (const c of this.children) if (isEl(c) && c.parentNode === this) c.parentNode = null;
    this.children = [];
    this.append(...kids);
  };
  E.replaceWith = function (...kids) {
    const p = this.parentNode;
    if (!p) return;
    const i = p.children.indexOf(this);
    const rest = p.children.slice(i + 1).filter((c) => !kids.includes(c));
    p.children = p.children.slice(0, i).filter((c) => !kids.includes(c));
    this.parentNode = null;
    p.append(...kids, ...rest);
  };
  E.contains = function (n) { for (let x = n; x; x = x.parentNode) if (x === this) return true; return false; };
  E.matches = function (sel) {
    const m = /^\[([\w-]+)(?:="([^"]*)")?\]$/.exec(sel);
    if (m) return m[2] === undefined ? this.attributes.has(m[1]) : this.getAttribute(m[1]) === m[2];
    if (sel.startsWith(".")) return (this.getAttribute("class") ?? "").split(/\s+/).includes(sel.slice(1));
    return sel === "*" || this.localName === sel;
  };
  E.closest = function (sel) { for (let x = this; isEl(x); x = x.parentNode) if (x.matches(sel)) return x; return null; };
  E.querySelectorAll = function (sel) {
    const out = [];
    const walk = (e) => { for (const c of e.children ?? []) if (isEl(c)) { if (c.matches(sel)) out.push(c); walk(c); } };
    walk(this);
    return out;
  };
  // as in a browser, a disabled element does not take the focus
  E.focus = function () { if (!this.hasAttribute("disabled")) globalThis.document.activeElement = this; };
  E.click = function () { fire(this, "click"); };
  E.getRootNode = function () { let x = this; while (x.parentNode) x = x.parentNode; return x; };
  E.removeEventListener = function (t, f) { this.listeners[t] = (this.listeners[t] ?? []).filter((x) => x !== f); };
  const doc = globalThis.document;
  const docListeners = {};
  doc.addEventListener = (t, f) => { (docListeners[t] ??= []).push(f); };
  doc.removeEventListener = (t, f) => { docListeners[t] = (docListeners[t] ?? []).filter((x) => x !== f); };
  doc.dispatchEvent = (ev) => { for (const f of [...(docListeners[ev.type] ?? [])]) f(ev); return true; };
  doc.activeElement = null;
  doc.body = new globalThis.HTMLElement("body");
}

/** An event on one element: its listeners run with `target`, `preventDefault` and the given properties. */
export function fire(el, type, props = {}) {
  const ev = { type, target: el, currentTarget: el, defaultPrevented: false, preventDefault() { this.defaultPrevented = true; }, stopPropagation() {}, ...props };
  for (const f of [...(el.listeners?.[type] ?? [])]) f(ev);
  return ev;
}

/** window, location and history with entries, starting at `hash`. */
export function fakeBrowser(hash = "") {
  const listeners = {};
  const norm = (h) => (h === "#" ? "" : h);
  const hashOf = (url) => { const s = String(url ?? ""); const i = s.indexOf("#"); return i < 0 ? "" : norm(s.slice(i)); };
  const clone = (s) => (s == null ? null : JSON.parse(JSON.stringify(s)));
  const b = {
    entries: [{ state: null, hash: norm(hash) }], at: 0,
    window: {
      addEventListener(t, f) { (listeners[t] ??= []).push(f); },
      removeEventListener(t, f) { listeners[t] = (listeners[t] ?? []).filter((x) => x !== f); },
      fire(t, ev = {}) { for (const f of [...(listeners[t] ?? [])]) f({ type: t, ...ev }); },
      listeners,
    },
    /** Back (-1) or Forward (+1): the entry changes, then popstate. */
    go(n) { b.at += n; b.window.fire("popstate"); },
  };
  b.location = {
    get hash() { return b.entries[b.at].hash; },
    set hash(h) { b.entries.splice(b.at + 1); b.entries.push({ state: null, hash: norm(h.startsWith("#") ? h : `#${h}`) }); b.at++; },
    get href() { return `http://frame.test/${b.entries[b.at].hash}`; },
    origin: "http://frame.test",
  };
  b.history = {
    get state() { return b.entries[b.at].state; },
    get length() { return b.entries.length; },
    pushState(s, _, url) { b.entries.splice(b.at + 1); b.entries.push({ state: clone(s), hash: url == null ? b.entries[b.at].hash : hashOf(url) }); b.at++; },
    replaceState(s, _, url) { b.entries[b.at] = { state: clone(s), hash: url == null ? b.entries[b.at].hash : hashOf(url) }; },
  };
  globalThis.window = b.window;
  globalThis.location = b.location;
  globalThis.history = b.history;
  return b;
}
