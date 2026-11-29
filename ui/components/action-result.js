import { el } from "../lib/dom.js";
import { readResult, fileName, bytesOf } from "../lib/action-result.js";

const T0 = (s) => s;

/**
 * <base-action-result>: what an operation answered, under its <base-action> button: the message,
 * a download button per file (content or text of an object through the API, or small inline bytes),
 * "Open" for an object to go to, and the remaining fields as details. Properties: `api`, `t`
 * (frame texts), `mt` (texts of the module, for `messageKey`), `result` (the answer; set last).
 * Events: `open` (detail: object id), `downloaded` (detail: file name).
 */
export class BaseActionResult extends HTMLElement {
  t = T0;
  mt = null;
  #result = null;
  #error = null;
  set result(answer) { this.#result = readResult(answer); this.#error = null; this.render(); }
  get result() { return this.#result; }

  /** Download the i-th file: fetched with the frame's api (token, same origin), saved by the browser. */
  async download(i) {
    const f = this.#result?.files[i];
    if (!f) return null;
    this.#error = null;
    try {
      let blob, name = f.name;
      if (f.kind === "inline") blob = new Blob([bytesOf(f.base64)], { type: f.mediaType });
      else {
        const r = await this.api(f.path);
        blob = await r.blob();
        name = f.name ?? fileName(r.headers.get("content-disposition"), f.kind === "text" ? "text.txt" : "download");
      }
      save(blob, name);
      this.dispatchEvent(new CustomEvent("downloaded", { detail: name, bubbles: true }));
      return name;
    } catch (e) { this.#error = e; this.render(); return null; }
  }

  render() {
    const t = this.t, r = this.#result;
    if (!r) return this.replaceChildren();
    const msg = r.messageKey && this.mt ? this.mt(r.messageKey, r.messageArgs) : r.message;
    this.replaceChildren(el("div", { class: "ar", role: "status" },
      msg ? el("div", { class: "ar-msg" }, msg) : null,
      r.files.length ? el("ul", { class: "ar-files" }, r.files.map((f, i) => el("li", {},
        f.kind === "too-large" ? el("span", { class: "error" }, `${f.name}: ${t("too large to show here")}`)
          : el("fluent-button", { size: "small", "data-file": String(i), onclick: () => this.download(i) }, `${t("Download")} ${f.name ?? (f.kind === "text" ? t("text") : t("file"))}`)))) : null,
      r.open ? el("fluent-button", { size: "small", onclick: () => this.dispatchEvent(new CustomEvent("open", { detail: r.open, bubbles: true })) }, t("Open")) : null,
      this.#error ? el("div", { class: "error", role: "alert" }, this.#error.message ?? String(this.#error), this.#error.hint ? el("div", { class: "error-hint" }, this.#error.hint) : null) : null,
      r.rest != null ? el("details", { class: "ar-rest" }, el("summary", {}, t("Details")), el("pre", {}, typeof r.rest === "string" ? r.rest : JSON.stringify(r.rest, null, 2))) : null,
      !msg && !r.files.length && !r.open && r.rest == null ? el("div", { class: "ar-msg" }, t("Done.")) : null));
  }
}

function save(blob, name) {
  if (!globalThis.URL?.createObjectURL || !globalThis.document?.body) return;
  const a = el("a", { href: URL.createObjectURL(blob), download: name });
  document.body.append(a); a.click(); a.remove();
  setTimeout(() => URL.revokeObjectURL(a.href), 30000);
}

customElements.define("base-action-result", BaseActionResult);
