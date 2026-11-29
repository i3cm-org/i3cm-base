// Pattern for component tests of module code with node --test: a minimal DOM, a fake api, then the
// component class. The frame sets api, context, lang, theme and t; update() renders.
import { test } from "node:test";
import assert from "node:assert/strict";
import { fakeApi, installDom, settle } from "../lib/testing.js";

installDom();
const { I3cmElement, el, translator, ApiError } = await import("../lib/i3cm-ui.js");

class Hello extends I3cmElement {
  update() {
    this.replaceChildren(el("span", { class: "greeting" }, this.t("hello", { name: this.context?.attrs?.label ?? "?" })));
    this.dataset.theme = this.theme;
  }
  async save() {
    try { await this.api("/v1/objects/x", { method: "PATCH", body: "{}" }); this.changed({ id: "x" }); }
    catch (e) { this.dataset.error = e instanceof ApiError ? `${e.error_id}|${e.hint}` : "other"; }
  }
}
customElements.define("test-hello", Hello);

test("a component renders from the frame's properties and re-renders on a theme change", async () => {
  const h = document.connect(document.createElement("test-hello"));
  Object.assign(h, { api: fakeApi(), context: { id: "1", attrs: { label: "Ada" } }, lang: "de", theme: "light", t: translator({ de: "hello = Hallo, { $name }!", en: "hello = Hello, { $name }!" }, "de-DE") });
  await settle();
  assert.equal(h.textContent, "Hallo, Ada!");
  h.theme = "dark";
  await settle();
  assert.equal(h.dataset.theme, "dark");
});

test("a write reports changes to the frame, an error answer arrives as ApiError", async () => {
  const h = document.connect(document.createElement("test-hello"));
  const events = [];
  h.addEventListener("i3cm-changed", (e) => events.push(e.detail));
  h.api = fakeApi({ "PATCH /v1/objects/x": { body: { id: "x" } } });
  await h.save();
  await settle();
  assert.equal(h.textContent, "hello", "without the module's texts t answers the key");
  assert.deepEqual(events, [{ id: "x" }]);
  h.api = fakeApi({ "PATCH /v1/objects/x": { status: 409, body: { error_id: "lock.held", hint: "wait or ask the holder" } } });
  await h.save();
  assert.equal(h.dataset.error, "lock.held|wait or ask the holder");
});

test("texts fall back key by key: a key missing in German comes from English", () => {
  const t = translator({ de: "hello = Hallo", en: "hello = Hello\nbye = Goodbye" }, "de-DE");
  assert.equal(t("hello"), "Hallo");
  assert.equal(t("bye"), "Goodbye");
});
