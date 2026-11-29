import { I3cmElement, el, ApiError } from "@i3cm/ui";

/** Greets the object the snippet shows, in the user's language and theme; checks ApiError. */
export class HelloElement extends I3cmElement {
  override update(): void {
    const label = (this.context?.attrs?.label as string | undefined) ?? "page";
    this.dataset.lang = this.lang ?? "";
    this.dataset.theme = this.theme ?? "";
    this.dataset.api = typeof this.api === "function" ? "yes" : "no";
    this.replaceChildren(el("span", { class: "greeting" }, this.t("test-hello", { name: label })));
    // an error answer of the API arrives as ApiError with error_id and hint
    this.api("/v1/objects/00000000-0000-0000-0000-000000000000").catch((e: unknown) => {
      if (e instanceof ApiError) { this.dataset.errorId = e.error_id ?? ""; this.dataset.hint = e.hint ? "yes" : "no"; }
    });
  }
}
