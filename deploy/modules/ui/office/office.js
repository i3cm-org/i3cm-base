// <office-frame object="<id>" mode="edit|view">: the office page of a file in an iframe. The
// session pass goes to the office by a form POST into the iframe (never in a URL the browser
// keeps); the page of the office comes from its own origin, which the operator adds to the
// frame's content security policy (frame-src and form-action).
import { I3cmElement, el, registerFileAction } from "@i3cm/ui";
let infoPromise = null;
/** What the office opens (GET /v1/office), read once per page. */
function officeInfo(api) {
    infoPromise ??= api("/v1/office").then((r) => r.json()).catch((e) => { infoPromise = null; throw e; });
    return infoPromise;
}
/** Whether the caller may edit an object in the office: it is not frozen (its content never
 * changes again) and `_may.content` of the object says the caller may write its content. A
 * kernel without it (before 0.13) leaves it unknown: then only a frozen object is view-only, and
 * the kernel decides when the pass is asked for (it answers the mode of the pass). */
async function editable(api, id) {
    try {
        const r = await api(`/v1/objects/${encodeURIComponent(id)}`);
        const o = (await r.json());
        if (o.frozen)
            return false;
        return typeof o._may?.content === "boolean" ? o._may.content : true;
    }
    catch {
        return true;
    }
}
const extOf = (name) => (name.includes(".") ? name.slice(name.lastIndexOf(".") + 1).toLowerCase() : "");
export class OfficeFrame extends I3cmElement {
    opened = "";
    /** A text of the module, or the English one while the frame has not wired its texts. */
    text(key, english) {
        const v = this.t ? this.t(key) : key;
        return v && v !== key ? v : english;
    }
    update() {
        const id = this.getAttribute("object");
        const mode = this.getAttribute("mode") === "view" ? "view" : "edit";
        if (!id || !this.api)
            return;
        // the frame may call update() again (wiring, theme): one session per object and mode
        if (this.opened === `${id}/${mode}`)
            return;
        this.opened = `${id}/${mode}`;
        void this.open(id, mode);
    }
    async open(id, mode) {
        try {
            const r = await this.api(`/v1/objects/${encodeURIComponent(id)}/wopi-session`, {
                method: "POST",
                headers: { "Content-Type": "application/json" },
                body: JSON.stringify({ mode }),
            });
            const s = (await r.json());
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
            const form = el("form", { method: "post", action: s.actionUrl, target: name }, el("input", { type: "hidden", name: "access_token", value: s.access_token }), el("input", { type: "hidden", name: "access_token_ttl", value: String(s.access_token_ttl) }));
            form.hidden = true;
            this.replaceChildren(form, frame);
            form.submit();
            // the token is in the iframe now; the form leaves the page
            form.remove();
        }
        catch (e) {
            const err = e;
            this.replaceChildren(el("div", { class: "error" }, err?.message ?? String(e), err?.hint ? el("div", { class: "error-hint" }, err.hint) : null));
        }
    }
}
customElements.define("office-frame", OfficeFrame);
// "Open in office" / "View in office" next to files the office opens. A frozen object, or one
// the caller may only read, offers only "View in office" (the kernel gives it a view pass in any
// case); one the caller may write offers "Open in office" where the office edits the format,
// else "View in office".
for (const mode of ["edit", "view"]) {
    registerFileAction({
        module: "office",
        labelKey: mode === "edit" ? "office-open-edit" : "office-open-view",
        label: mode === "edit" ? "Open in office" : "View in office",
        applies: async ({ id, name, api }) => {
            const info = await officeInfo(api);
            const known = info.configured ? info.extensions?.[extOf(name)] : undefined;
            if (!known)
                return false;
            const edits = known.includes("edit") && (await editable(api, id));
            return mode === "edit" ? edits : !edits && (known.some((a) => a === "view" || a === "embedview") || known.includes("edit"));
        },
        run: ({ id, api, show }) => {
            const f = el("office-frame", { object: id, mode });
            f.api = api;
            show(f);
            f.update();
        },
    });
}
