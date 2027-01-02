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

/**
 * Whom an invitation signs in, from the answer of `POST /v1/invitations/peek`
 * (`{account, displayName, tenant: {id, name}}`): `{account, name, tenant}`, each null when the
 * answer lacks it or it is empty.
 */
export function whoOf(answer) {
  const s = (v) => (typeof v === "string" && v.trim() ? v.trim() : null);
  return { account: s(answer?.account), name: s(answer?.displayName), tenant: s(answer?.tenant?.name) };
}

/**
 * The page offering to redeem the invitation: a `main` landmark named by its heading ("Sign in this
 * browser as <name>", or without a name for a claim), the tenant, a hint and one button. The form
 * calls `accept()` once, on the first submit (a click or Enter); the button is disabled then.
 */
export function inviteOffer(who, { t = (s) => s, accept = () => {} } = {}) {
  const heading = el("h1", { id: "invite-offer-title", tabindex: "-1" },
    who?.name ? fill(t("Sign in this browser as {name}"), { name: who.name }) : t("Sign in this browser"));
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
  who?.tenant ? el("p", {}, fill(t("Tenant: {tenant}"), { tenant: who.tenant })) : null,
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

/** The question to a browser signed in already: with the invited person's name where it is known. */
export function switchQuestion(who, t = (s) => s) {
  if (!who?.name) return t("This browser is signed in already. Switch it to the invited account?");
  return who.tenant
    ? fill(t("This browser is signed in already. Switch it to {name} in {tenant}?"), { name: who.name, tenant: who.tenant })
    : fill(t("This browser is signed in already. Switch it to {name}?"), { name: who.name });
}

/** The text of a refused invitation: too many attempts has a text of its own, else the failure. */
export function inviteFailure(e, t = (s) => s) {
  if (e?.status === 429 || e?.error_id === "invitation.rate_limited")
    return t("Too many sign-in attempts from this network. Wait a minute, then open the invitation link again.");
  return describeFailure(e, t);
}
