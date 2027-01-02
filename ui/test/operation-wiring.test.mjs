// How the frame wires <base-operation-form> and a <base-principal-picker> of its own
// (lib/operation-wiring.js): each asks with an event when it is connected, the frame answers once.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fakeApi, installDom, settle } from "../lib/testing.js";

installDom();
const { extendDom } = await import("./browser-fake.mjs");
extendDom();
// as in a browser: an element put into a connected tree is connected with all it holds, and a
// bubbling event goes up the tree and from a connected element on to the document
{
  const E = HTMLElement.prototype, append = E.append;
  E.append = function (...kids) {
    append.apply(this, kids);
    if (!this.isConnected) return;
    for (const k of kids) if (k instanceof HTMLElement) for (const x of [k, ...k.querySelectorAll("*")]) x.connectedCallback?.();
  };
  E.dispatchEvent = function (ev) {
    Object.defineProperty(ev, "target", { value: this, configurable: true });
    for (let x = this; x; x = ev.bubbles ? x.parentNode : null) {
      for (const f of [...(x.listeners?.[ev.type] ?? [])]) f(ev);
      if (ev.cancelBubble) return true;
      if (!x.parentNode && ev.bubbles && x.isConnected) document.dispatchEvent(ev);
    }
    return true;
  };
}
globalThis.navigator ??= { language: "en" };
const { BaseOperationForm } = await import("../components/operation-form.js");
const { wireOperationForms, objectAddress } = await import("../lib/operation-wiring.js");

const M = "55555555-5555-4555-8555-555555555555";
const OP = "POST /v1/modules/mail/ops/createMailbox";

// each wiring sets `open` on a form (nothing else does): counted per form; a picker's requests that
// reach the document (where the frame answers them): counted per picker
const wiredForms = new Map(), wiredPickers = new Map();
{
  const d = Object.getOwnPropertyDescriptor(BaseOperationForm.prototype, "open");
  Object.defineProperty(BaseOperationForm.prototype, "open", { configurable: true, get: d.get, set(v) { wiredForms.set(this, (wiredForms.get(this) ?? 0) + 1); d.set.call(this, v); } });
  document.addEventListener("i3cm-principal-picker", (ev) => wiredPickers.set(ev.target, (wiredPickers.get(ev.target) ?? 0) + 1));
}

const api = fakeApi({ [OP]: { body: { open: M } } });
const T = (s) => s;
const texts = { mail: (k) => `mail ${k}`, crm: (k) => `crm ${k}` };
const textsOf = (ns) => texts[ns] ?? ((k) => k);
const saved = [];
const save = (blob, name) => (saved.push(name), true);
const jumps = [];
const stop = wireOperationForms(document, { api, t: T, textsOf, save, go: (hash) => jumps.push(hash) });

const all = (root) => root.querySelectorAll("*");
const make = (tag, attrs = {}) => { const e = document.createElement(tag); for (const [k, v] of Object.entries(attrs)) e.setAttribute(k, v); return e; };
const opForm = (op) => { const f = make("base-operation-form", { operation: op }); f.schema = [{ name: "name", labelKey: "k-name", label: "Name", kind: "text" }, { name: "readers", kind: "principals" }]; return f; };
const page = document.connect(make("div", { id: "page" }));

test("a form in a page or a node's snippet gets api, t, the texts of its module, open and save, once", () => {
  // a page: its template put in at once
  const snippet = make("section");
  const mail = opForm("mail:createMailbox"), crm = opForm("crm/createLead");
  snippet.append(mail, make("div"));
  snippet.children[1].append(crm);
  page.replaceChildren(snippet);
  for (const [f, ns] of [[mail, "mail"], [crm, "crm"]]) {
    assert.equal(f.api, api, ns);
    assert.equal(f.t, T, ns);
    assert.equal(f.mt, texts[ns], `${ns}: the texts of the module of its operation`);
    assert.equal(typeof f.open, "function");
    assert.equal(f.save, save);
    assert.equal(wiredForms.get(f), 1, `${ns}: wired once`);
  }
  assert.match(all(mail).find((e) => e.localName === "label").textContent, /mail k-name/);
  // the pickers of a form get the api through the form, not on their own
  for (const p of all(mail).filter((e) => e.localName === "base-principal-picker")) {
    assert.equal(p.api, api);
    assert.equal(wiredPickers.get(p), undefined, "the frame does not wire a picker of a form");
  }
  // a node's snippet in the pane (built anew: the form is new, wired once)
  const pane = document.connect(make("div", { id: "pane" }));
  const inPane = opForm("mail:createMailbox");
  const summary = make("div");
  summary.append(inPane);
  pane.replaceChildren(make("h2"), summary);
  assert.equal(inPane.api, api);
  assert.equal(wiredForms.get(inPane), 1);
});

test("open goes to the object, also from the answer's Open", async () => {
  const f = opForm("mail:createMailbox");
  page.replaceChildren(f);
  f.open(M);
  assert.deepEqual(jumps.splice(0), [objectAddress(M)]);
  assert.equal(objectAddress(M), `#a=_id&n=o:${M}`);
  // the answer says open: its button goes there through the frame
  const name = all(f).find((e) => e.localName === "input" && e.getAttribute("data-field") === "name");
  name.value = "x";
  for (const h of name.listeners.input ?? []) h({ type: "input" });
  assert.equal(await f.submit(), true);
  await settle();
  const button = all(f).find((e) => e.localName === "fluent-button" && e.textContent === "Open");
  for (const h of button.listeners.click ?? []) h({ type: "click" });
  assert.deepEqual(jumps.splice(0), [objectAddress(M)]);
});

test("a form put in later by module code is wired when it is connected, once", () => {
  const box = make("div");
  page.replaceChildren(box);
  const late = opForm("crm:createLead");
  box.append(late);
  assert.equal(late.api, api);
  assert.equal(late.mt, texts.crm);
  assert.equal(wiredForms.get(late), 1);
  // another operation: asked again, the texts of the new module
  late.setAttribute("operation", "mail:createMailbox");
  late.attributeChangedCallback("operation", "crm:createLead", "mail:createMailbox");
  assert.equal(late.mt, texts.mail);
  // a form that has its api (module code outside the frame) asks nothing
  const own = opForm("mail:createMailbox");
  const mine = fakeApi({});
  own.api = mine;
  box.append(own);
  assert.equal(own.api, mine);
  assert.equal(wiredForms.get(own), undefined);
});

test("a picker of its own is wired with api and texts, once", () => {
  const p = make("base-principal-picker");
  page.replaceChildren(p);
  assert.equal(p.api, api);
  assert.equal(p.t, T);
  assert.equal(wiredPickers.get(p), 1);
});

test("an api set by module code stays: another operation gets only the texts of its module", () => {
  const own = opForm("crm:createLead");
  const mine = fakeApi({}), myT = (s) => `${s}!`, myOpen = () => {}, mySave = () => true;
  own.api = mine; own.t = myT; own.open = myOpen; own.save = mySave;
  wiredForms.delete(own);
  page.replaceChildren(own);
  own.setAttribute("operation", "mail:createMailbox");
  own.attributeChangedCallback("operation", "crm:createLead", "mail:createMailbox");
  assert.equal(own.mt, texts.mail, "the texts of the new module");
  assert.equal(own.api, mine);
  assert.equal(own.t, myT);
  assert.equal(own.open, myOpen);
  assert.equal(own.save, mySave);
  assert.equal(wiredForms.get(own), undefined, "open not set by the frame");
  // a picker with an api of its own keeps it and its texts when it asks
  const p = make("base-principal-picker");
  p.api = mine; p.t = myT;
  page.replaceChildren(p);
  p.dispatchEvent(new CustomEvent("i3cm-principal-picker", { bubbles: true, composed: true }));
  assert.equal(p.api, mine);
  assert.equal(p.t, myT);
});

test("forms and pickers already in the tree when the frame starts to listen are wired once", () => {
  // a static page: in the tree before anyone listened
  const root = make("div");
  const f = opForm("crm:createLead"), p = make("base-principal-picker"), own = opForm("mail:createMailbox");
  const mine = fakeApi({});
  own.api = mine;
  root.append(f, p, own);
  assert.equal(f.api, null);
  const otherApi = fakeApi({});
  const off = wireOperationForms(root, { api: otherApi, t: T, textsOf, save });
  assert.equal(f.api, otherApi);
  assert.equal(f.mt, texts.crm);
  assert.equal(wiredForms.get(f), 1);
  assert.equal(p.api, otherApi);
  assert.equal(p.t, T);
  assert.equal(own.api, mine, "an api of its own stays");
  assert.equal(wiredForms.get(own), undefined);
  // the pickers of a form got the api through the form
  for (const q of all(f).filter((e) => e.localName === "base-principal-picker")) assert.equal(q.api, otherApi);
  off();
});

test("the frame wires forms and pickers only through this function", () => {
  const frame = readFileSync(new URL("../frame.js", import.meta.url), "utf8");
  assert.match(frame, /^import \{ wireOperationForms \} from "\.\/lib\/operation-wiring\.js";$/m);
  assert.equal(frame.match(/wireOperationForms\(document, \{ api, t: T, textsOf, save: /g)?.length, 1, "called once, on the document");
  assert.doesNotMatch(frame, /querySelectorAll\("base-operation-form"\)|operationForms?\(|"i3cm-operation-form"|"i3cm-principal-picker"/, "no second way");
  // stop: no more wiring
  stop();
  const f = opForm("mail:createMailbox");
  page.replaceChildren(f);
  assert.equal(f.api, null);
});
