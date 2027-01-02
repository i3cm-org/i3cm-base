// The frame's side of an invitation link (lib/invite-run.js) over the real navigation
// (lib/pagenav.js) and a fake network: the offer waits for the click, a newer link takes over,
// a refused look-up goes to the bar or the sign-in screen, a signed-in browser is asked.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { installDom } from "../lib/testing.js";
import { pageNav } from "../lib/pagenav.js";
import { apiCaller } from "../lib/api-call.js";
import { inviteRunner, addressRestore } from "../lib/invite-run.js";
import { PEEK_FEATURE } from "../lib/invite-offer.js";

installDom();

const A = "inv_" + "A1b2C".repeat(9);
const B = "inv_" + "Z9y8X".repeat(9);
const PEEKED = { [A]: { displayName: "Ada Lovelace", tenant: { name: "Acme" } }, [B]: { displayName: "Bo Brant", tenant: { name: "Beta" } } };
const WITH = { body: { features: [PEEK_FEATURE] } };

/**
 * A tab: the fake network answers per route ({status, body}, "network", or a function returning a
 * promise of one); the screens, the bar and the sign-in error are recorded.
 */
function tab({ me = { status: 401 }, version = WITH, peek = null, redeem = { body: {} }, app = false, answer = true, startFails = null, redeemWait } = {}) {
  const log = [];
  const calls = [];
  const routes = { "GET /v1/me": me, "GET /v1/version": version, "POST /v1/invitations/redeem": redeem };
  const fetch = async (url, init = {}) => {
    const method = (init.method ?? "GET").toUpperCase();
    const path = String(url);
    const body = init.body ? JSON.parse(init.body) : null;
    calls.push({ method, path, body });
    let r = path === "/v1/invitations/peek" ? (peek ?? { body: PEEKED[body.secret] }) : routes[`${method} ${path}`] ?? { status: 404 };
    if (typeof r === "function") r = (await r(body)) ?? { body: PEEKED[body?.secret] };
    if (r === "network") throw new TypeError("Failed to fetch");
    const status = r.status ?? 200;
    const text = r.body === undefined ? "" : JSON.stringify(r.body);
    return { status, ok: status >= 200 && status < 300, headers: new Map(), json: async () => JSON.parse(text) };
  };
  const location = { hash: "", pathname: "/", search: "" };
  const history = { replaceState(_, __, h) { location.hash = h.includes("#") ? h.slice(h.indexOf("#")) : ""; } };
  const nav = pageNav({ api: apiCaller({ fetch }), fetch, history, location, ...(redeemWait != null ? { redeemWait } : {}) });
  const t = {
    log, calls, screen: app ? "#app" : "#loading", screens: [], bar: new Map(), loginError: "", asked: [], starts: 0, clears: 0,
    box: document.createElement("div"),
  };
  t.runner = inviteRunner({
    nav,
    show: (id) => { t.screen = id; t.screens.push(id); },
    appShown: () => t.screen === "#app",
    bar: (kind, text) => { if (text) t.bar.set(kind, text); else t.bar.delete(kind); },
    loginError: (text, { add = false } = {}) => { t.loginError = add && t.loginError ? `${t.loginError} ${text}` : text; },
    ask: (q) => { t.asked.push(q); return answer; },
    clear: () => { t.clears++; },
    // the frame's runStart: a failure shows the sign-in screen with the start's error
    // (`startFails: true`: a failure without a text of its own, as a 401)
    start: async () => { t.starts++; if (startFails) { t.screen = "#login"; t.screens.push("#login"); if (startFails !== true) t.loginError = startFails; return undefined; } t.screen = "#app"; return "started"; },
    offerBox: () => t.box,
  });
  t.redeems = () => calls.filter((c) => c.path === "/v1/invitations/redeem");
  t.click = () => t.box.querySelector("form").dispatchEvent({ type: "submit", preventDefault() {} });
  return t;
}
const settle = () => new Promise((r) => setTimeout(r, 0));
function held(answer) {
  let release;
  const p = new Promise((r) => (release = () => r(answer)));
  return { route: () => p, release: () => release() };
}

test("the offer is handed over and waits for the click: nothing redeemed before it", async () => {
  const t = tab();
  const done = t.runner.redeem(A);
  await settle();
  assert.equal(t.screen, "#invite-offer");
  assert.equal(t.runner.offering(), true);
  assert.equal(t.box.querySelector("h1").textContent, "Sign in this browser as Ada Lovelace");
  await settle();
  assert.equal(t.redeems().length, 0, "no redeem without the click");
  assert.equal(t.starts, 0);
  t.click();
  assert.deepEqual(await done, { started: "started" });
  assert.equal(t.redeems().length, 1);
  assert.equal(t.redeems()[0].body.secret, A);
  assert.deepEqual(t.box.children, [], "the offer page is emptied once redeemed");
  assert.equal(t.runner.offering(), false);
  assert.deepEqual(t.screens, ["#invite-offer", "#loading"]);
});

test("a second link: the pending offer resolves, the loading screen stands, the second is offered", async () => {
  const t = tab();
  const first = t.runner.redeem(A);
  await settle();
  assert.equal(t.screen, "#invite-offer");
  const second = t.runner.redeem(B);
  assert.equal(t.screen, "#loading", "the first gives way to the loading screen");
  assert.deepEqual(t.box.children, [], "its page goes at once");
  assert.deepEqual(await first, { superseded: true }, "the first promise resolves");
  await settle();
  assert.equal(t.screen, "#invite-offer");
  assert.equal(t.box.querySelector("h1").textContent, "Sign in this browser as Bo Brant");
  t.click();
  assert.deepEqual(await second, { started: "started" });
  assert.deepEqual(t.redeems().map((c) => c.body.secret), [B], "only the second is redeemed");
});

for (const step of ["me", "version", "peek"]) {
  test(`a second link while the first's ${step} runs: the first's later answers show and hide nothing`, async () => {
    const h = held(step === "me" ? { status: 401 } : step === "version" ? WITH : { body: PEEKED[A] });
    let first = true;
    const once = (fallback) => () => (first ? (first = false, h.route()) : fallback);
    const t = tab({ [step]: once(step === "me" ? { status: 401 } : step === "version" ? WITH : null) });
    const p1 = t.runner.redeem(A);
    await settle();
    const p2 = t.runner.redeem(B);
    await settle();
    h.release();
    assert.deepEqual(await p1, { superseded: true }, "the first promise resolves");
    await settle();
    assert.equal(t.screen, "#invite-offer");
    assert.equal(t.screens.filter((x) => x === "#invite-offer").length, 1, `one offer only: ${t.screens.join(", ")}`);
    assert.equal(t.box.children.length, 1);
    assert.equal(t.box.querySelector("h1").textContent, "Sign in this browser as Bo Brant");
    const looked = t.calls.filter((c) => c.path === "/v1/invitations/peek").map((c) => c.body.secret);
    assert.deepEqual(looked, step === "peek" ? [A, B] : [B], "the first is not looked up after it gave way");
    t.click();
    assert.deepEqual(await p2, { started: "started" });
    assert.deepEqual(t.redeems().map((c) => c.body.secret), [B]);
  });
}

test("a running app: a newer link does not hide it (the loading screen only where nothing runs)", async () => {
  const h = held({ body: { displayName: "Me" } });
  let first = true;
  const t = tab({ app: true, me: () => (first ? (first = false, h.route()) : { body: { displayName: "Me" } }), answer: false });
  const p1 = t.runner.redeem(A);
  await settle();
  const p2 = t.runner.redeem(B);
  assert.equal(t.screen, "#app");
  h.release();
  assert.deepEqual(await p1, { superseded: true });
  assert.deepEqual(await p2, { declined: true });
  assert.equal(t.screen, "#app");
  assert.equal(t.asked.length, 1, "only the second asks");
});

// ---- refusals --------------------------------------------------------------------------------

for (const [what, peek] of [["404", { status: 404, body: { error_id: "invitation.unknown", description: "no open invitation with this secret" } }],
  ["429", { status: 429, body: { error_id: "invitation.rate_limited" } }], ["503", { status: 503, body: { description: "unavailable" } }], ["no answer", "network"]]) {
  test(`signed in, app not running yet, look-up refused (${what}): the app starts, the error in the bar, no sign-in screen`, async () => {
    const t = tab({ me: { body: { displayName: "Me" } }, peek });
    const r = await t.runner.redeem(A);
    assert.equal(r.refused, true);
    assert.equal(t.starts, 1);
    assert.equal(t.screen, "#app");
    assert.ok(!t.screens.includes("#login"), t.screens.join(", "));
    assert.equal(t.loginError, "");
    assert.ok(t.bar.get("invite"), "the refusal in the bar");
    assert.equal(t.asked.length, 0);
    assert.equal(t.redeems().length, 0);
  });

  test(`not signed in, look-up refused (${what}): the sign-in screen with the error, nothing in the bar`, async () => {
    const t = tab({ peek });
    await t.runner.redeem(A);
    assert.equal(t.screen, "#login");
    assert.ok(t.loginError);
    assert.equal(t.bar.size, 0);
    assert.equal(t.starts, 0);
  });
}

test("signed in, look-up refused, the start fails: the refusal stands on the sign-in screen after the start's error", async () => {
  const t = tab({ me: { body: { displayName: "Me" } }, peek: { status: 404, body: { error_id: "invitation.unknown", description: "no open invitation" } }, startFails: "The server could not be reached." });
  await t.runner.redeem(A);
  assert.equal(t.screen, "#login");
  assert.ok(t.loginError.startsWith("The server could not be reached. "), t.loginError);
  assert.ok(t.loginError.length > "The server could not be reached. ".length, "the refusal follows");
  assert.equal(t.bar.size, 0);
});

test("a running app whose session ended (401), look-up refused: the app stays, the error in its bar", async () => {
  const t = tab({ app: true, peek: { status: 404, body: { error_id: "invitation.unknown" } } });
  await t.runner.redeem(A);
  assert.equal(t.screen, "#app");
  assert.ok(t.bar.get("invite"));
  assert.equal(t.clears, 0, "nothing cleared");
});

test("the error in the bar goes with navigation, and with a later invitation that is redeemed", async () => {
  let refuse = true;
  const t = tab({ me: { body: { displayName: "Me" } }, app: true, peek: (body) => (refuse ? { status: 404 } : { body: PEEKED[body.secret] }) });
  await t.runner.redeem(A);
  assert.ok(t.bar.get("invite"));
  t.runner.navigated();
  assert.equal(t.bar.has("invite"), false, "navigation drops it");
  await t.runner.redeem(A);
  assert.ok(t.bar.get("invite"));
  refuse = false;
  assert.deepEqual(await t.runner.redeem(B), { started: "started" });
  assert.equal(t.bar.has("invite"), false, "a redeemed invitation drops it");
});

test("the address the invitation replaced comes back on the start, a refusal and a decline, not when superseded", async () => {
  const cases = [
    ["started", tab(), true],
    ["refused", tab({ peek: { status: 404 } }), false],
    ["declined", tab({ me: { body: { displayName: "Me" } }, app: true, answer: false }), false],
  ];
  for (const [what, t, click] of cases) {
    let restored = 0;
    const p = t.runner.redeem(A, { restore: () => restored++ });
    if (click) { await settle(); t.click(); }
    await p;
    assert.equal(restored, 1, what);
  }
  const t = tab();
  let restored = 0;
  const p = t.runner.redeem(A, { restore: () => restored++ });
  await settle();
  const p2 = t.runner.redeem(B);
  await p;
  assert.equal(restored, 0, "superseded");
  // the newer link replaced no address of its own: the one the older replaced comes back with it
  await settle();
  t.click();
  assert.deepEqual(await p2, { started: "started" });
  assert.equal(restored, 1, "handed on to the newer link");
  // a newer link with an address of its own brings back that one
  const u = tab();
  const back = [];
  const q1 = u.runner.redeem(A, { restore: () => back.push("a") });
  await settle();
  const q2 = u.runner.redeem(B, { restore: () => back.push("b") });
  await q1;
  await settle();
  u.click();
  await q2;
  assert.deepEqual(back, ["b"]);
  // handed on once only: a later link starts without it
  const q3 = u.runner.redeem(A);
  await settle();
  u.click();
  await q3;
  assert.deepEqual(back, ["b"]);
});

test("signed in, look-up refused, the start fails without a text: no text of an earlier attempt stays before the refusal", async () => {
  const t = tab({ me: { body: { displayName: "Me" } }, peek: { status: 404, body: { error_id: "invitation.unknown", description: "no open invitation" } }, startFails: true });
  t.loginError = "The token was not accepted.";
  await t.runner.redeem(A);
  assert.equal(t.screen, "#login");
  assert.ok(t.loginError, "the refusal is shown");
  assert.ok(!t.loginError.includes("The token was not accepted."), t.loginError);
});

test("a kept refusal without a start of its own replaces an earlier sign-in error", async () => {
  let shown = "old";
  const nav = { invite: (_, o) => { o.refused(new Error("no"), { kept: true }); return Promise.resolve({ refused: true }); } };
  const u = inviteRunner({ nav, show: () => {}, appShown: () => false, bar: () => {}, loginError: (text, { add = false } = {}) => { shown = add && shown ? `${shown} ${text}` : text; }, ask: () => true, clear: () => {}, start: async () => {}, offerBox: () => null });
  await u.redeem(A);
  assert.ok(shown && !shown.startsWith("old"), shown);
});

test("addressRestore: null without an address, else it writes the address back where the hash is empty", () => {
  const location = { hash: "", pathname: "/x", search: "?y" };
  const history = { replaceState(_, __, h) { location.hash = h.slice(h.indexOf("#")); this.last = h; } };
  assert.equal(addressRestore(null, { location, history }), null);
  assert.equal(addressRestore("", { location, history }), null);
  const back = "#tokens/new?purpose=personal-tool";
  const r = addressRestore(back, { location, history });
  r();
  assert.equal(history.last, "/x?y" + back);
  location.hash = "#p=_/settings";
  history.last = null;
  r();
  assert.equal(history.last, null, "an address opened meanwhile stays");
});

test("the frame's wiring: a newer link without a tool's address brings back the one the older link replaced", async () => {
  const location = { hash: "", pathname: "/", search: "" };
  const history = { replaceState(_, __, h) { location.hash = h.includes("#") ? h.slice(h.indexOf("#")) : ""; } };
  const back = "#tokens/new?purpose=personal-tool";
  const t = tab();
  const p1 = t.runner.redeem(A, { restore: addressRestore(back, { location, history }) });
  await settle();
  const p2 = t.runner.redeem(B, { restore: addressRestore(null, { location, history }) });
  assert.deepEqual(await p1, { superseded: true });
  assert.equal(location.hash, "", "not while the newer one runs");
  await settle();
  t.click();
  assert.deepEqual(await p2, { started: "started" });
  assert.equal(location.hash, back);
});

test("a superseded link's signal aborts at once, also while its redeem hangs (the secret goes with it)", async () => {
  const opts = [];
  const nav = { invite: (_, o) => { opts.push(o); return new Promise(() => {}); } };
  const u = inviteRunner({ nav, show: () => {}, appShown: () => false, bar: () => {}, loginError: () => {}, ask: () => true, clear: () => {}, start: async () => {}, offerBox: () => null });
  u.redeem(A);
  assert.equal(opts[0].signal.aborted, false);
  u.redeem(B);
  assert.equal(opts[0].signal.aborted, true, "the older link's signal");
  assert.equal(opts[1].signal.aborted, false);
});

test("over the real navigation: superseded while its redeem hangs, a 409 that follows sends nothing with the older secret", async () => {
  const h = held({ status: 409, body: { error_id: "invitation.session_active" } });
  const t = tab({ redeemWait: 5, redeem: (body) => (body.secret === A ? h.route() : { body: {} }) });
  const p1 = t.runner.redeem(A);
  await settle();
  t.click();
  await settle();
  const p2 = t.runner.redeem(B);
  h.release();
  assert.deepEqual(await p1, { superseded: true });
  await settle();
  t.click();
  assert.deepEqual(await p2, { started: "started" });
  assert.deepEqual(t.redeems().map((c) => c.body.secret), [A, B]);
});

// ---- a redeem already sent ----------------------------------------------------------------------

test("a redeem already sent: a newer link waits for its answer, sees the session and asks before it switches", async () => {
  let signed = false;
  const h = held({ body: {} });
  const t = tab({
    me: () => (signed ? { body: { displayName: "Me" } } : { status: 401 }),
    redeem: (body) => (body.secret === A ? h.route().then((r) => { signed = true; return r; }) : { body: {} }),
  });
  const p1 = t.runner.redeem(A);
  await settle();
  t.click();
  await settle();
  assert.equal(t.redeems().length, 1, "the first is sent");
  const p2 = t.runner.redeem(B);
  await settle();
  assert.equal(t.calls.filter((c) => c.path === "/v1/me").length, 1, "the newer link waits before GET /v1/me");
  h.release();
  assert.deepEqual(await p1, { superseded: true });
  assert.deepEqual(await p2, { started: "started" });
  assert.deepEqual(t.asked, ["This browser is signed in already. Switch it to \u2068Bo Brant\u2069 in \u2068Beta\u2069?"]);
  assert.equal(t.screens.filter((x) => x === "#invite-offer").length, 1, "no offer for the newer link");
  assert.deepEqual(t.redeems().map((c) => [c.body.secret, c.body.replace]), [[A, false], [B, true]]);
  assert.equal(t.clears, 1);
  assert.equal(t.starts, 1);
});

test("a redeem already sent that does not answer: the newer link waits only so long", async () => {
  const t = tab({ redeemWait: 5, redeem: (body) => (body.secret === A ? new Promise(() => {}) : { body: {} }) });
  t.runner.redeem(A);
  await settle();
  t.click();
  await settle();
  const p2 = t.runner.redeem(B);
  await new Promise((r) => setTimeout(r, 20));
  assert.equal(t.screen, "#invite-offer");
  assert.equal(t.box.querySelector("h1").textContent, "Sign in this browser as Bo Brant");
  t.click();
  assert.deepEqual(await p2, { started: "started" });
});

for (const answer of [true, false]) {
  test(`409 invitation.session_active after the click: asked like a signed-in browser (${answer ? "confirmed" : "declined"}), no sign-in screen`, async () => {
    const t = tab({
      answer,
      redeem: (body) => (body.replace ? { body: {} } : { status: 409, body: { error_id: "invitation.session_active" } }),
    });
    const p = t.runner.redeem(A);
    await settle();
    t.click();
    const r = await p;
    assert.deepEqual(t.asked, ["This browser is signed in already. Switch it to \u2068Ada Lovelace\u2069 in \u2068Acme\u2069?"]);
    assert.ok(!t.screens.includes("#login"), t.screens.join(", "));
    assert.equal(t.loginError, "");
    assert.equal(t.starts, 1, "the app starts");
    assert.equal(t.screen, "#app");
    if (answer) {
      assert.deepEqual(r, { started: "started" });
      assert.deepEqual(t.redeems().map((c) => [c.body.secret, c.body.replace]), [[A, false], [A, true]]);
      assert.equal(t.clears, 1);
    } else {
      assert.deepEqual(r, { declined: true, started: "started" });
      assert.equal(t.redeems().length, 1);
      assert.equal(t.clears, 0);
    }
  });
}

test("another 409 of the redeem is refused as before", async () => {
  const t = tab({ redeem: { status: 409, body: { error_id: "invitation.used" } } });
  const p = t.runner.redeem(A);
  await settle();
  t.click();
  assert.deepEqual(await p, { refused: true });
  assert.equal(t.screen, "#login");
  assert.equal(t.asked.length, 0);
  assert.equal(t.redeems().length, 1);
});

// ---- a browser signed in already --------------------------------------------------------------

test("signed in already: confirm is asked with the invited person, isolated; declined nothing redeemed", async () => {
  const t = tab({ me: { body: { displayName: "Me" } }, app: true, answer: false });
  assert.deepEqual(await t.runner.redeem(A), { declined: true });
  assert.deepEqual(t.asked, ["This browser is signed in already. Switch it to \u2068Ada Lovelace\u2069 in \u2068Acme\u2069?"]);
  assert.equal(t.redeems().length, 0);
  assert.equal(t.clears, 0);
  const u = tab({ me: { body: { displayName: "Me" } }, app: true });
  assert.deepEqual(await u.runner.redeem(A), { started: "started" });
  assert.equal(u.asked.length, 1);
  assert.equal(u.clears, 1);
  assert.equal(u.redeems()[0].body.replace, true);
});

// ---- starts and the end of a session ------------------------------------------------------------

test("a start begun before an offer is shown does not cover it", async () => {
  const t = tab();
  const still = t.runner.startGuard();
  assert.equal(still(), true);
  t.runner.redeem(A);
  await settle();
  assert.equal(t.screen, "#invite-offer");
  assert.equal(still(), false, "the start's end shows nothing");
  assert.equal(t.runner.startGuard()(), true, "a start begun after it may show");
});

test("the session ends while the offer is shown: it resolves without a redeem, its page is emptied", async () => {
  const t = tab();
  const p = t.runner.redeem(A);
  await settle();
  assert.equal(t.box.children.length, 1);
  t.runner.leave();
  assert.deepEqual(await p, { left: true });
  assert.deepEqual(t.box.children, []);
  assert.equal(t.redeems().length, 0);
  assert.equal(t.runner.offering(), false);
});

// ---- the frame uses it ---------------------------------------------------------------------------

test("frame.js redeems through the runner and wires its guards", () => {
  const src = readFileSync(new URL("../frame.js", import.meta.url), "utf8");
  assert.match(src, /import \{ inviteRunner, addressRestore \} from "\.\/lib\/invite-run\.js";/);
  assert.match(src, /const invites = inviteRunner\(\{/);
  // the address of a tool comes back through addressRestore: without one, no restore of its own
  assert.match(src, /function redeemInvite\(secret, back = null\) \{[^}]*return invites\.redeem\(secret, \{ restore: addressRestore\(back, \{ location, history \}\) \}\);\s*\}/);
  assert.doesNotMatch(src, /nav\.invite\(/, "no second way to nav.invite");
  assert.doesNotMatch(src, /pendingOffer/);
  // the session's end empties the offer; navigation drops the bar's invitation error
  assert.match(src, /function clearSession\(\{ keepOffer = false \} = \{\}\) \{[^}]*if \(!keepOffer\) invites\.leave\(\);/);
  // a 401 (of a start still running) clears the session but leaves an offer shown standing
  assert.match(src, /function resetSession\(\) \{\s*const keepOffer = invites\.offering\(\);\s*clearSession\(\{ keepOffer \}\);\s*if \(!keepOffer\) show\("#login"\);/);
  // every view opened drops the invitation's error too (page buttons, the tree, the search, a tool's form)
  assert.match(src, /function viewChanged\(\) \{ barMessage\("open", null\); invites\.navigated\(\); \}/);
  assert.equal(src.match(/barMessage\("open", null\)/g).length, 1, "no view opened around viewChanged");
  assert.equal(src.match(/viewChanged\(\);/g).length, 4);
  // the start's error stays on the sign-in screen, the refusal after it
  assert.match(src, /loginError: \(text, \{ add = false \} = \{\}\) =>/);
  assert.match(src, /return redeemInvite\(inv, [^\n]*\n[^\n]*\n\s*invites\.navigated\(\);/);
  // a start still running does not cover an offer
  assert.match(src, /const still = invites\.startGuard\(\);\s*return start\(still\)\.catch\(\(e\) => \{ if \(!still\(\)\) return;/);
  assert.match(src, /if \(!r \|\| !still\(\)\) return;/);
  // the secret of the address is not held after it is handed over
  assert.match(src, /let invite = inviteFromHash\(location\.hash\);[\s\S]{0,120}if \(invite\) \{ redeemInvite\(invite\); invite = null; \}/);
});
