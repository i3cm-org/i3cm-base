// <office-frame object="<id>" mode="edit|view">: the office page of a file in an iframe. The
// session pass goes to the office by a form POST into the iframe (never in a URL the browser
// keeps); the page of the office comes from its own origin, which the operator adds to the
// frame's content security policy (frame-src and form-action).
import { I3cmElement, el, registerFileAction, ApiError } from "@i3cm/ui";
import type { Api } from "@i3cm/ui";

interface OfficeInfo { configured: boolean; origin?: string | null; extensions?: Record<string, string[]> }

let infoPromise: Promise<OfficeInfo> | null = null;
/** What the office opens (GET /v1/office), read once per page. */
function officeInfo(api: Api): Promise<OfficeInfo> {
  infoPromise ??= api("/v1/office").then((r) => r.json() as Promise<OfficeInfo>).catch((e) => { infoPromise = null; throw e; });
  return infoPromise;
}

/** Whether an object is frozen (its content never changes again): the office then only views it. */
async function frozen(api: Api, id: string): Promise<boolean> {
  try {
    const r = await api(`/v1/objects/${encodeURIComponent(id)}`);
    return !!((await r.json()) as { frozen?: boolean }).frozen;
  } catch {
    return false;
  }
}

const extOf = (name: string) => (name.includes(".") ? name.slice(name.lastIndexOf(".") + 1).toLowerCase() : "");

export class OfficeFrame extends I3cmElement {
  private opened = "";
  /** A text of the module, or the English one while the frame has not wired its texts. */
  private text(key: string, english: string): string {
    const v = this.t ? this.t(key) : key;
    return v && v !== key ? v : english;
  }
  update(): void {
    const id = this.getAttribute("object");
    const mode = this.getAttribute("mode") === "view" ? "view" : "edit";
    if (!id || !this.api) return;
    // the frame may call update() again (wiring, theme): one session per object and mode
    if (this.opened === `${id}/${mode}`) return;
    this.opened = `${id}/${mode}`;
    void this.open(id, mode);
  }

  private async open(id: string, mode: string): Promise<void> {
    try {
      const r = await this.api(`/v1/objects/${encodeURIComponent(id)}/wopi-session`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ mode }),
      });
      const s = (await r.json()) as { access_token: string; access_token_ttl: number; actionUrl?: string | null };
      if (!s.actionUrl) {
        this.replaceChildren(el("p", { class: "empty" }, this.text("office-not-configured", "No online office is set up on this instance.")));
        return;
      }
      // a name for the iframe the form posts into (crypto.randomUUID needs a secure context)
      const name = `office-${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`;
      const frame = el("iframe", { name, class: "office-frame", title: "Online office", allow: "clipboard-read; clipboard-write; fullscreen" });
      frame.style.width = "100%";
      frame.style.height = "75vh";
      frame.style.border = "0";
      const form = el("form", { method: "post", action: s.actionUrl, target: name },
        el("input", { type: "hidden", name: "access_token", value: s.access_token }),
        el("input", { type: "hidden", name: "access_token_ttl", value: String(s.access_token_ttl) })) as HTMLFormElement;
      form.hidden = true;
      this.replaceChildren(form, frame);
      form.submit();
      // the token is in the iframe now; the form leaves the page
      form.remove();
    } catch (e) {
      const err = e as ApiError;
      this.replaceChildren(el("div", { class: "error" }, err?.message ?? String(e), err?.hint ? el("div", { class: "error-hint" }, err.hint) : null));
    }
  }
}
customElements.define("office-frame", OfficeFrame);

// "Open in office" / "View in office" next to files the office opens. A frozen object offers
// only "View in office" (the kernel gives it a view pass in any case); an open one offers "Open
// in office" where the office edits the format, else "View in office".
for (const mode of ["edit", "view"] as const) {
  registerFileAction({
    module: "office",
    labelKey: mode === "edit" ? "office-open-edit" : "office-open-view",
    label: mode === "edit" ? "Open in office" : "View in office",
    applies: async ({ id, name, api }) => {
      const info = await officeInfo(api);
      const known = info.configured ? info.extensions?.[extOf(name)] : undefined;
      if (!known) return false;
      const editable = known.includes("edit") && !(await frozen(api, id));
      return mode === "edit" ? editable : !editable && (known.some((a) => a === "view" || a === "embedview") || known.includes("edit"));
    },
    run: ({ id, api, show }) => {
      const f = el("office-frame", { object: id, mode }) as OfficeFrame;
      f.api = api;
      show(f);
      f.update();
    },
  });
}
