// The frame's side of an invitation link (lib/pagenav.js invite decides the requests): what is
// shown, asked and cleared, and how a newer link takes over from one still running. Without DOM of
// its own, so that the frame's wiring can be tested: the frame hands in its screens and its bar.
import { placeInviteOffer, switchQuestion, inviteFailure } from "./invite-offer.js";

/**
 * The invitations of one tab:
 *   nav          the tab's navigation (lib/pagenav.js pageNav): `invite(secret, options)`
 *   show(id)     show one screen ("#loading", "#login", "#invite-offer", "#app")
 *   appShown()   whether the app runs (its screen is shown)
 *   bar(kind, text)  the frame's error bar (barMessage); without text the message goes
 *   loginError(text, {add}) the error on the sign-in screen (`add`: after the text it has)
 *   ask(text)    the browser's confirm()
 *   clear()      the frame's clearSession
 *   start()      the frame's start whose failure shows the sign-in screen (runStart)
 *   offerBox()   the element the offer page is placed in (#invite-offer)
 *   t            the frame's texts; deviceName: the name the redeemed device gets
 * Each link gets a generation: a newer link makes every older one still running give way, in any
 * step (GET /v1/me, the version, the look-up, the offer, the redeem). A superseded invitation shows,
 * hides and clears nothing more, its offer goes (its promise resolves), and its secret is dropped
 * at once (the navigation's `signal` aborts), also while its redeem still runs (that request runs on);
 * where it had shown a screen of its own (the offer, the loading screen) the loading screen stands
 * until the newer link decides, and the address the older one replaced (`restore`) comes back with the
 * newer one unless it replaced one of its own. The error of a refusal kept in the bar goes with the
 * next invitation that is redeemed and with navigation (`navigated()`); where the app did not start
 * after all (a signed-in browser whose start failed), it stands on the sign-in screen after the
 * start's error: a start clears the sign-in error first, so that no text of an earlier attempt
 * stays before it. The navigation (lib/pagenav.js invite) calls nothing of an invitation once a newer
 * one took over, so `refused` and `start` need no check of their own.
 */
export function inviteRunner({ nav, show, appShown, bar, loginError, ask, clear, start, offerBox, t = (s) => s, deviceName = "browser" }) {
  let generation = 0, active = false, offers = 0;
  // aborts when a newer link takes over (lib/pagenav.js invite drops the secret then)
  let superseding = null;
  // the address the invitation running replaced (handed on to a newer link)
  let carried = null;
  // the resolve of the offer shown (null when none waits for the click)
  let pending = null;
  const dropOffer = () => {
    const p = pending;
    pending = null;
    offerBox()?.replaceChildren();
    p?.(false);
  };
  return {
    /** Redeem `secret` (see lib/pagenav.js invite); `restore()` brings back an address it replaced. */
    redeem(secret, { restore = null } = {}) {
      const gen = ++generation;
      superseding?.abort();
      const signal = (superseding = new AbortController()).signal;
      if (active) {
        // the older link gives way; a running app stays as it is
        dropOffer();
        if (!appShown()) show("#loading");
        restore ??= carried;
      }
      carried = restore;
      restore ??= () => {};
      active = true;
      const live = () => gen === generation;
      // whether this link started the app (only then the sign-in error is the start's own)
      let started = false;
      const end = (r) => { if (!live()) return { superseded: true }; active = false; return r; };
      const refused = (e, { kept = false } = {}) => {
        restore();
        const text = inviteFailure(e, t);
        if (appShown()) return bar("invite", text);
        // kept: the start failed and shows its error; the refusal follows it
        if (kept) return loginError(text, { add: started });
        show("#login");
        loginError(text);
      };
      const running = nav.invite(secret, {
        live,
        signal,
        confirm: (who) => live() && ask(switchQuestion(who, t)),
        running: () => appShown(),
        clear: () => { if (live()) clear(); },
        loading: () => { if (live()) show("#loading"); },
        offer: (who) => new Promise((resolve) => {
          if (!live()) return resolve(false);
          offers++;
          pending = resolve;
          show("#invite-offer");
          placeInviteOffer(offerBox(), who, {
            t,
            accept: () => {
              if (pending !== resolve) return;
              pending = null;
              offerBox()?.replaceChildren();
              resolve(true);
            },
          });
        }),
        start: () => {
          restore();
          bar("invite", null);
          loginError("");
          started = true;
          return start();
        },
        refused,
        deviceName,
      });
      secret = null;
      return running.then((r) => { r = end(r); if (r?.declined) restore(); return r; },
        (e) => { if (!live()) return { superseded: true }; active = false; refused(e); return { refused: true }; })
        .finally(() => { if (live()) carried = null; });
    },
    /** Whether an offer is shown and waits for the click. */
    offering: () => pending !== null,
    /**
     * A guard for a start begun now: false once an offer was shown after it, so that the end of a
     * start still running does not cover the offer.
     */
    startGuard() { const n = offers; return () => n === offers; },
    /** The session ends (clearSession): an offer shown goes, without a redeem; its page is emptied. */
    leave() { dropOffer(); },
    /** Another address was opened: the error of an invitation in the bar goes. */
    navigated() { bar("invite", null); },
  };
}

/**
 * The `restore` of a link opened over a tool's address (`back`, a hash such as `#tokens/new?…`):
 * a function that writes `back` again where the address has no hash, or null without `back`, so
 * that a newer link hands on the address an older one replaced (see inviteRunner).
 */
export function addressRestore(back, { location, history }) {
  if (!back) return null;
  return () => { if (!location.hash.replace(/^#/, "")) history.replaceState(null, "", location.pathname + location.search + back); };
}
