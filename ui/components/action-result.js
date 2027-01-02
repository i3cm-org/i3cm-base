import { el } from "../lib/dom.js";
import { readResult, fileName, bytesOf } from "../lib/action-result.js";
import { frameTexts } from "../lib/frame-texts.js";
const T0 = frameTexts;
// the module loads outside a browser too (<base-operation-form> imports it, exported through @i3cm/ui)
const Base = globalThis.HTMLElement ?? class {};

/**
 * <base-action-result>: what an operation answered, under its <base-action> button: the message,
 * a download button per file (content or text of an object through the API, or small inline bytes),
 * "Open" for an object to go to, and the remaining fields as details. Properties: `api`, `t`
 * (frame texts), `mt` (texts of the module, for `messageKey`), `save` (blob, name) => boolean
 * (the frame's download), `result` (the answer; set last). The live region stays in place, so a
 * new answer is announced. Events: `open` (detail: object id), `downloaded` (detail: file name).
 */
export class BaseActionResult extends Base {
  t = T0;
  mt = null;
  save = saveBlob;
  #result = null;
  #error = null;
  #busy = new Set();
  #status = null;   // persistent role=status region
  #alert = null;    // persistent role=alert region
  /** The answer to show; null or undefined shows nothing (no answer yet, or a refusal). */
  set result(answer) { this.#result = answer == null ? null : readResult(answer); this.#error = null; this.render(); }
  get result() { return this.#result; }

  /** Download the i-th file: fetched with the frame's api (token, same origin), saved by the browser. */
  async download(i) {
    const f = this.#result?.files[i];
    if (!f || this.#busy.has(i)) return null;
    this.#busy.add(i); this.#error = null; this.render();
    try {
      let blob, name = f.name;
      if (f.kind === "inline") blob = new Blob([bytesOf(f.base64)], { type: f.mediaType });
      else {
        const r = await this.api(f.path);
        if (typeof r?.blob !== "function") throw new Error(this.t("The answer cannot be saved as a file."));
        blob = await r.blob();
        name = f.name ?? fileName(r.headers?.get?.("content-disposition"), f.kind === "text" ? "text.txt" : "download");
      }
      if (!this.save(blob, name)) throw new Error(this.t("The browser did not offer the file for saving."));
      this.dispatchEvent(new CustomEvent("downloaded", { detail: name, bubbles: true }));
      return name;
    } catch (e) { this.#error = e; return null; }
    finally { this.#busy.delete(i); this.render(); }
  }

  /** Move the focus to the answer (after the frame showed the node again). */
  focusResult() { this.#status?.focus?.(); }

  render() {
    const t = this.t, r = this.#result;
    if (!this.#status) {
      this.#status = el("div", { class: "ar", role: "status", "aria-live": "polite", tabindex: "-1" });
      this.#alert = el("div", { role: "alert" });
      this.replaceChildren(this.#status, this.#alert);
    }
    const active = globalThis.document?.activeElement;
    const focusFile = active && this.contains?.(active) ? active.getAttribute?.("data-file") : null;
    this.#alert.replaceChildren(this.#error ? el("div", { class: "error" }, this.#error.message ?? String(this.#error), this.#error.hint ? el("div", { class: "error-hint" }, this.#error.hint) : null) : "");
    if (!r) { this.#status.hidden = true; this.#status.replaceChildren(); return; }
    this.#status.hidden = false;
    // a key the module does not know falls back to the plain message
    const keyed = r.messageKey && this.mt ? this.mt(r.messageKey, r.messageArgs) : null;
    const msg = keyed && keyed !== r.messageKey ? keyed : r.message ?? keyed;
    // only what is there: the DOM would show a null argument as the text "null"
    this.#status.replaceChildren(...[
      msg ? el("div", { class: "ar-msg" }, msg) : null,
      r.files.length ? el("ul", { class: "ar-files" }, r.files.map((f, i) => el("li", {},
        f.kind === "too-large" ? el("span", { class: "error" }, `${f.name}: ${t("too large to show here")}`)
          : el("fluent-button", { size: "small", "data-file": String(i), disabled: this.#busy.has(i), "aria-busy": this.#busy.has(i) ? "true" : null,
            "aria-label": this.#busy.has(i) ? `${t("Downloading")} ${f.name ?? ""}`.trim() : null, onclick: () => this.download(i) },
            this.#busy.has(i) ? "…" : `${t("Download")} ${f.name ?? (f.kind === "text" ? t("text") : t("file"))}`)))) : null,
      r.open ? el("fluent-button", { size: "small", "aria-label": `${t("Open")} ${r.open}`, title: r.open,
        onclick: () => this.dispatchEvent(new CustomEvent("open", { detail: r.open, bubbles: true })) }, t("Open")) : null,
      r.rest != null ? el("details", { class: "ar-rest" }, el("summary", {}, t("Details")), el("pre", {}, typeof r.rest === "string" ? r.rest : JSON.stringify(r.rest, null, 2))) : null,
      !msg && !r.files.length && !r.open && r.rest == null ? el("div", { class: "ar-msg" }, t("Done.")) : null].filter(Boolean));
    if (focusFile != null) this.querySelector?.(`[data-file="${focusFile}"]`)?.focus?.();
  }
}

/** Offer a blob for saving; false when the browser cannot. */
function saveBlob(blob, name) {
  if (!globalThis.URL?.createObjectURL || !globalThis.document?.body) return false;
  const url = URL.createObjectURL(new Blob([blob], { type: "application/octet-stream" }));
  const a = el("a", { href: url, download: name });
  document.body.append(a); a.click(); a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 30000);
  return true;
}

if (globalThis.customElements && !globalThis.customElements.get("base-action-result")) globalThis.customElements.define("base-action-result", BaseActionResult);
