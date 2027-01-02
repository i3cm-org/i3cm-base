// What the frame shows for an invitation link before it is redeemed: the page "Sign in this browser
// as <name>" with one button, the question to a browser signed in already, and the text of a
// refusal. The secret is never handed to anything here: only what the server named (`who`).
import { el } from "./dom.js";
import { fill } from "./frame-texts.js";
import { describeFailure } from "./failure.js";

/** The kernel feature that names whom an invitation signs in without redeeming it. */
export const PEEK_FEATURE = "invitation-peek";
/** Secrets of device invitations begin so; any other (a claim) is redeemed without a name shown. */
export const INVITATION_PREFIX = "inv_";

// Control characters a name must not carry into the page or a question: C0 and C1 (line breaks
// among them), the line and paragraph separators (these become a space) and the marks and
// overrides of the bidirectional algorithm, which could turn the rest of a text around (these go).
const BREAKS = /[\u0000-\u001F\u007F-\u009F\u2028\u2029]+/g;
const BIDI = /[\u061C\u200E\u200F\u202A-\u202E\u2066-\u2069]/g;
/** A text of the server without control characters, its blanks collapsed; null when none is left. */
export function plainText(v) {
  if (typeof v !== "string") return null;
  const s = v.replace(BIDI, "").replace(BREAKS, " ").replace(/\s+/g, " ").trim();
  return s || null;
}

/**
 * Whom an invitation signs in, from the answer of `POST /v1/invitations/peek`
 * (`{account, displayName, tenant: {id, name}}`): `{account, name, tenant}`, each without control
 * characters (plainText) and null when the answer lacks it or nothing is left.
 */
export function whoOf(answer) {
  return { account: plainText(answer?.account), name: plainText(answer?.displayName), tenant: plainText(answer?.tenant?.name) };
}

/**
 * A text with `{key}` places as children: each value an isolated <bdi> (text only), so that a name
 * written right to left does not reorder the words around it.
 */
function isolated(text, values) {
  return String(text).split(/(\{\w+\})/).filter((p) => p !== "").map((p) => {
    const k = /^\{(\w+)\}$/.exec(p)?.[1];
    return k && values[k] != null ? el("bdi", {}, String(values[k])) : p;
  });
}
/** FIRST STRONG ISOLATE and POP DIRECTIONAL ISOLATE around a value in plain text (a question). */
const isolate = (v) => `\u2068${v}\u2069`;

/**
 * The page offering to redeem the invitation: a `main` landmark named by its heading ("Sign in this
 * browser as <name>", or without a name for a claim), the tenant, a hint and one button. The form
 * calls `accept()` once, on the first submit (a click or Enter); the button is disabled then.
 */
export function inviteOffer(who, { t = (s) => s, accept = () => {} } = {}) {
  const heading = el("h1", { id: "invite-offer-title", tabindex: "-1" },
    who?.name ? isolated(t("Sign in this browser as {name}"), { name: who.name }) : t("Sign in this browser"));
  const button = el("fluent-button", { appearance: "primary", type: "submit" }, t("Sign in"));
  let done = false;
  const form = el("form", {
    onsubmit: (ev) => {
      ev?.preventDefault?.();
      if (done) return;
      done = true;
      button.setAttribute("disabled", "");
      accept();
    },
  },
  heading,
  who?.tenant ? el("p", {}, isolated(t("Tenant: {tenant}"), { tenant: who.tenant })) : null,
  el("p", { class: "hint" }, t("An invitation link signs in one browser. Continue only on a device of your own.")),
  button);
  return el("main", { "aria-labelledby": "invite-offer-title" }, form);
}

/**
 * Show the offer in `box` (what was there goes) and put the focus on its heading, so a screen
 * reader starts with whom the link signs in; Tab reaches the button. Returns the page.
 */
export function placeInviteOffer(box, who, options = {}) {
  const page = inviteOffer(who, options);
  box.replaceChildren(page);
  page.querySelector("h1")?.focus();
  return page;
}

/**
 * The question to a browser signed in already: with the invited person's name where it is known,
 * name and tenant each isolated (U+2068 … U+2069), so that neither reorders the question.
 */
export function switchQuestion(who, t = (s) => s) {
  if (!who?.name) return t("This browser is signed in already. Switch it to the invited account?");
  return who.tenant
    ? fill(t("This browser is signed in already. Switch it to {name} in {tenant}?"), { name: isolate(who.name), tenant: isolate(who.tenant) })
    : fill(t("This browser is signed in already. Switch it to {name}?"), { name: isolate(who.name) });
}

/** The text of a refused invitation: too many attempts has a text of its own, else the failure. */
export function inviteFailure(e, t = (s) => s) {
  if (e?.status === 429 || e?.error_id === "invitation.rate_limited")
    return t("Too many sign-in attempts from this network. Wait a minute, then open the invitation link again.");
  return describeFailure(e, t);
}
