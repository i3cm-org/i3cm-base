// An invitation link is redeemed only after a click (lib/pagenav.js invite, lib/invite-offer.js):
// with a server that names whom an invitation signs in, the frame shows "Sign in this browser as
// <name>" first; without that feature it redeems as before. A fake network stands in for the API.
import { test } from "node:test";
import assert from "node:assert/strict";
import { installDom } from "../lib/testing.js";
import { pageNav } from "../lib/pagenav.js";
import { apiCaller } from "../lib/api-call.js";
import { FEATURES_TIMEOUT } from "../lib/features.js";
import { describeFailure } from "../lib/failure.js";
import { inviteOffer, placeInviteOffer, switchQuestion, inviteFailure, whoOf, plainText, PEEK_FEATURE } from "../lib/invite-offer.js";
import { INVITE_DE } from "../lib/texts-de.js";
import { readFileSync } from "node:fs";

installDom();

const SECRET = "inv_" + "Q7xk2".repeat(9);
const CLAIM = "claim-" + "Z".repeat(20);
const PEEKED = { account: "7c1f0a52-4f1e-4d7a-9a52-0d1b2c3d4e5f", displayName: "Ada Lovelace", tenant: { id: "0b6a7d0e-1111-4222-8333-944455556666", name: "Acme" } };
const WITH = { body: { version: "0.14.0", features: ["ui-pages", PEEK_FEATURE] } };
const WITHOUT = { body: { version: "0.13.0", features: ["ui-pages"] } };

/** A fake network: "METHOD /path" answers {status, body} or "network"; every request is recorded. */
function fakeFetch(routes, log) {
  const fetch = async (url, init = {}) => {
    const method = (init.method ?? "GET").toUpperCase();
    const path = String(url);
    fetch.calls.push({ method, path, headers: init.headers ?? {}, body: init.body, signal: init.signal });
    log.push(`${method} ${path}`);
    let r = routes[`${method} ${path}`] ?? { status: 404 };
    if (typeof r === "function") r = await r(typeof init.body === "string" ? JSON.parse(init.body) : null);
    if (r?.raw) return r.raw;
    if (r === "network") throw new TypeError("Failed to fetch");
    if (r === "timeout") throw new DOMException("The operation timed out.", "TimeoutError");
    const status = r.status ?? 200;
    const text = r.body === undefined ? "" : typeof r.body === "string" ? r.body : JSON.stringify(r.body);
    return { status, ok: status >= 200 && status < 300, headers: new Map(), json: async () => JSON.parse(text), text: async () => text };
  };
  fetch.calls = [];
  return fetch;
}

/**
 * One invitation link: routes for me, version, peek and redeem; `click` says whether the person
 * clicks the offer (true), leaves the page (false), or the test clicks itself (null: `s.click()`).
 */
function opening({ me = { status: 401 }, version = WITH, peek = { body: PEEKED }, redeem = { body: {} }, confirmed = true, running = false, click = true, secret = SECRET, live = () => true, signal, onStart = () => {} } = {}) {
  const log = [];
  const fetch = fakeFetch({ "GET /v1/me": me, "GET /v1/version": version, "POST /v1/invitations/peek": peek, "POST /v1/invitations/redeem": redeem }, log);
  const location = { hash: `#invite=${secret}`, pathname: "/", search: "" };
  const history = { entries: [], replaceState(_, __, h) { this.entries.push(h); location.hash = h.includes("#") ? h.slice(h.indexOf("#")) : ""; } };
  const headers = () => ({ "Accept-Language": "en" });
  // the frame's api: the version is read over it (lib/features.js), never by fetch beside it
  const api = apiCaller({ fetch, headers });
  const nav = pageNav({ api, fetch, history, location, headers });
  const s = { log, fetch, location, history, offered: [], asked: [], refusals: [], box: document.createElement("div") };
  let accept = null;
  s.clicked = new Promise((resolve) => (accept = resolve));
  s.done = nav.invite(secret, {
    confirm: (who) => { log.push("confirm"); s.asked.push(who); return confirmed; },
    running: () => running,
    clear: () => log.push("clear"),
    loading: () => log.push("loading"),
    start: async () => { log.push("start"); onStart(); return "started"; },
    refused: (e, how = {}) => { log.push(how.kept ? "refused kept" : "refused"); s.refusals.push(e); },
    offer: (who) => new Promise((resolve) => {
      log.push("offer");
      s.offered.push(who);
      s.resolveOffer = resolve;
      s.page = placeInviteOffer(s.box, who, { accept: () => { log.push("click"); resolve(true); } });
      if (click === true) submit(s.page);
      else if (click === false) resolve(false);
      accept();
    }),
    deviceName: "test",
    live,
    ...(signal ? { signal } : {}),
  });
  s.click = () => submit(s.page);
  return s;
}
const form = (page) => page.querySelector("form");
const submit = (page) => form(page).dispatchEvent({ type: "submit", preventDefault() {} });
const redeems = (s) => s.fetch.calls.filter((c) => c.path === "/v1/invitations/redeem");
const settle = () => new Promise((r) => setTimeout(r, 0));

// ---- redeemed only on the click -------------------------------------------------------------

test("with the feature: looked up, offered, not redeemed before the click; exactly once after it", async () => {
  const s = opening({ click: null });
  await s.clicked;
  await settle();
  assert.deepEqual(s.log, ["GET /v1/me", "GET /v1/version", "POST /v1/invitations/peek", "offer"]);
  assert.equal(redeems(s).length, 0, "nothing redeemed before the click");
  assert.equal(s.location.hash, "", "the fragment is gone before anything is asked");
  const peek = s.fetch.calls.find((c) => c.path === "/v1/invitations/peek");
  assert.deepEqual(JSON.parse(peek.body), { secret: SECRET });
  assert.equal(peek.headers["X-I3cm-Request"], "1");
  assert.deepEqual(s.offered, [{ account: PEEKED.account, name: "Ada Lovelace", tenant: "Acme" }]);
  s.click();
  s.click();
  assert.equal(await s.done.then((r) => r.started), "started");
  assert.deepEqual(s.log.slice(4), ["click", "loading", "POST /v1/invitations/redeem", "start"]);
  assert.equal(redeems(s).length, 1, "a second click redeems nothing more");
  assert.deepEqual(JSON.parse(redeems(s)[0].body), { secret: SECRET, deviceName: "test", replace: false });
});

test("left without a click: nothing redeemed, nothing started", async () => {
  const s = opening({ click: false });
  assert.deepEqual(await s.done, { left: true });
  assert.equal(redeems(s).length, 0);
  assert.ok(!s.log.includes("start") && !s.log.includes("loading"));
});

test("a running app whose session ended (401): cleared, then offered; redeemed only on the click", async () => {
  const s = opening({ running: true, click: null });
  await s.clicked;
  await settle();
  assert.deepEqual(s.log, ["GET /v1/me", "GET /v1/version", "POST /v1/invitations/peek", "clear", "offer"]);
  assert.equal(redeems(s).length, 0);
  s.click();
  await s.done;
  assert.equal(redeems(s).length, 1);
});

test("a claim (no device invitation) is not looked up: offered without a name, redeemed on the click", async () => {
  const s = opening({ secret: CLAIM });
  await s.done;
  assert.deepEqual(s.log, ["GET /v1/me", "GET /v1/version", "offer", "click", "loading", "POST /v1/invitations/redeem", "start"]);
  assert.deepEqual(s.offered, [{ account: null, name: null, tenant: null }]);
  assert.equal(s.page.querySelector("h1").textContent, "Sign in this browser");
});

// ---- without the feature ------------------------------------------------------------------

test("a server whose version names no such feature: redeemed at once, as before; no look-up, no offer", async () => {
  const s = opening({ version: WITHOUT });
  assert.deepEqual(await s.done, { started: "started" });
  assert.deepEqual(s.log, ["GET /v1/me", "GET /v1/version", "loading", "POST /v1/invitations/redeem", "start"]);
  assert.equal(s.offered.length, 0);
});

for (const [what, version] of [["cannot be read (404)", { status: 404 }], ["fails (500)", { status: 500 }], ["gives no answer", "network"],
  ["answers no JSON", { body: "<html>" }], ["runs out of time", "timeout"]]) {
  test(`a server whose version ${what}: not looked up, offered without a name, redeemed only on the click`, async () => {
    const s = opening({ version, click: null });
    await s.clicked;
    await settle();
    assert.deepEqual(s.log, ["GET /v1/me", "GET /v1/version", "offer"]);
    assert.equal(redeems(s).length, 0, "nothing redeemed before the click");
    assert.deepEqual(s.offered, [{ account: null, name: null, tenant: null }]);
    assert.equal(s.page.querySelector("h1").textContent, "Sign in this browser");
    s.click();
    assert.deepEqual(await s.done, { started: "started" });
    assert.deepEqual(s.log.slice(3), ["click", "loading", "POST /v1/invitations/redeem", "start"]);
  });
}

test("the version is read by the frame's reader: over api, once, with its time limit", async () => {
  const s = opening({});
  await s.done;
  const reads = s.fetch.calls.filter((c) => c.path === "/v1/version");
  assert.equal(reads.length, 1);
  assert.ok(reads[0].signal instanceof AbortSignal, "cut off after FEATURES_TIMEOUT");
  assert.equal(reads[0].headers["Accept-Language"], "en", "with the headers of every call");
  assert.ok(FEATURES_TIMEOUT > 0);
});

test("a version that cannot be read, signed in already: asked with the question without a name", async () => {
  const s = opening({ me: { body: { displayName: "Someone" } }, version: "network" });
  await s.done;
  assert.deepEqual(s.asked, [{ account: null, name: null, tenant: null }]);
  assert.equal(switchQuestion(s.asked[0]), "This browser is signed in already. Switch it to the invited account?");
  assert.equal(s.offered.length, 0);
});

test("without the feature a signed-in browser is asked with the old question", async () => {
  const s = opening({ me: { body: { displayName: "Someone" } }, version: WITHOUT });
  await s.done;
  assert.deepEqual(s.asked, [null]);
  assert.equal(switchQuestion(s.asked[0]), "This browser is signed in already. Switch it to the invited account?");
  assert.deepEqual(s.log, ["GET /v1/me", "GET /v1/version", "confirm", "clear", "loading", "POST /v1/invitations/redeem", "start"]);
});

// ---- refusals of the look-up ----------------------------------------------------------------

test("an invalid secret: refused before anything is cleared, nothing redeemed, the refusal's text as before", async () => {
  const peek = { status: 404, body: { error_id: "invitation.unknown", description: "no open invitation with this secret" } };
  for (const running of [false, true]) {
    const s = opening({ peek, running });
    assert.deepEqual(await s.done, { refused: true });
    assert.deepEqual(s.log, ["GET /v1/me", "GET /v1/version", "POST /v1/invitations/peek", running ? "refused kept" : "refused"]);
    assert.equal(redeems(s).length, 0);
    assert.equal(s.refusals[0].error_id, "invitation.unknown");
    assert.equal(inviteFailure(s.refusals[0]), describeFailure(s.refusals[0]), "the text of a failed redeem");
  }
});

test("too many attempts (429): refused, nothing redeemed, a text of its own", async () => {
  const s = opening({ peek: { status: 429, body: { error_id: "invitation.rate_limited", description: "too many attempts to redeem an invitation; wait a minute" } } });
  assert.deepEqual(await s.done, { refused: true });
  assert.equal(redeems(s).length, 0);
  const e = s.refusals[0];
  assert.equal(e.status, 429);
  assert.equal(inviteFailure(e), "Too many sign-in attempts from this network. Wait a minute, then open the invitation link again.");
  assert.equal(inviteFailure(e, (k) => INVITE_DE[k] ?? k), "Zu viele Anmeldeversuche aus diesem Netz. Warte eine Minute und öffne dann den Einladungslink noch einmal.");
  assert.notEqual(inviteFailure(e), describeFailure(e));
});

test("a look-up without an answer is refused as a network failure; nothing redeemed", async () => {
  const s = opening({ peek: "network" });
  assert.deepEqual(await s.done, { refused: true });
  assert.equal(describeFailure(s.refusals[0]), "network failure");
  assert.equal(redeems(s).length, 0);
});

for (const [what, peek] of [["404", { status: 404, body: { error_id: "invitation.unknown" } }], ["429", { status: 429, body: { error_id: "invitation.rate_limited" } }],
  ["503", { status: 503, body: { error_id: "server.unavailable" } }], ["no answer", "network"]]) {
  test(`signed in (GET /v1/me ok), the look-up refused (${what}): the app starts as usual, the refusal kept for its bar`, async () => {
    const s = opening({ me: { body: { displayName: "Someone" } }, peek });
    assert.deepEqual(await s.done, { refused: true, started: "started" });
    assert.deepEqual(s.log, ["GET /v1/me", "GET /v1/version", "POST /v1/invitations/peek", "start", "refused kept"]);
    assert.equal(redeems(s).length, 0);
    assert.equal(s.asked.length, 0, "nothing asked");
  });
}

test("not signed in (401), the look-up refused: not kept (the sign-in screen); nothing started", async () => {
  const s = opening({ peek: { status: 503 } });
  assert.deepEqual(await s.done, { refused: true });
  assert.ok(!s.log.includes("start"));
  assert.equal(s.log.at(-1), "refused");
});

// ---- a newer link takes over --------------------------------------------------------------

/** A response held back until `release()`. */
function held(answer) {
  let release;
  const p = new Promise((r) => (release = () => r(answer)));
  return { route: () => p, release: () => release() };
}
for (const step of ["me", "version", "peek"]) {
  test(`superseded while ${step} runs: nothing more sent, called or shown; resolves superseded`, async () => {
    let on = true;
    const h = held(step === "me" ? { status: 401 } : step === "version" ? WITH : { body: PEEKED });
    const s = opening({ [step]: h.route, live: () => on, click: null });
    await settle();
    on = false;
    const before = s.log.length;
    h.release();
    assert.deepEqual(await s.done, { superseded: true });
    assert.deepEqual(s.log.slice(before), [], `nothing after the take-over: ${s.log.join(", ")}`);
    assert.equal(redeems(s).length, 0);
  });
}

test("superseded while the offer waits: the offer resolving false ends it quietly", async () => {
  let on = true;
  const s = opening({ live: () => on, click: null });
  await s.clicked;
  await settle();
  assert.equal(s.log.at(-1), "offer");
  on = false;
  s.resolveOffer(false);
  assert.deepEqual(await s.done, { superseded: true });
  assert.equal(redeems(s).length, 0);
  assert.ok(!s.log.includes("start") && !s.log.includes("loading"));
});

test("superseded while the redeem runs: nothing starts, no refusal", async () => {
  let on = true;
  const h = held({ body: {} });
  const s = opening({ live: () => on, redeem: h.route });
  await settle(); await settle(); await settle();
  assert.ok(s.log.includes("POST /v1/invitations/redeem"));
  on = false;
  h.release();
  assert.deepEqual(await s.done, { superseded: true });
  assert.ok(!s.log.includes("start") && !s.log.some((l) => l.startsWith("refused")));
});

// ---- a 409 of the redeem and a newer link ----------------------------------------------------

const ACTIVE = { status: 409, body: { error_id: "invitation.session_active" } };
/** A 409 invitation.session_active whose body is read only when `release()` is called; `reads` counts the reads. */
function heldBody() {
  let release;
  const body = new Promise((r) => (release = () => r(ACTIVE.body)));
  const h = { reads: 0, release: () => release() };
  h.raw = { status: 409, ok: false, headers: new Map(), json: () => { h.reads++; return body; } };
  return h;
}

test("superseded, then the redeem answers 409 invitation.session_active: no question, no start, its body not read", async () => {
  let on = true;
  const b = heldBody();
  b.release();
  const h = held({ raw: b.raw });
  const s = opening({ live: () => on, redeem: h.route });
  await settle(); await settle(); await settle();
  assert.equal(redeems(s).length, 1);
  on = false;
  h.release();
  assert.deepEqual(await s.done, { superseded: true });
  assert.equal(b.reads, 0, "the body of a superseded answer is not read");
  assert.ok(!s.log.includes("confirm") && !s.log.includes("start") && !s.log.some((l) => l.startsWith("refused")), s.log.join(", "));
  assert.equal(redeems(s).length, 1, "no second redeem");
});

test("superseded while the body of the 409 is read: no question, no start, no second redeem", async () => {
  let on = true;
  const b = heldBody();
  const s = opening({ live: () => on, redeem: () => ({ raw: b.raw }) });
  for (let i = 0; i < 10 && !b.reads; i++) await settle();
  assert.equal(b.reads, 1, "the body is being read");
  on = false;
  b.release();
  assert.deepEqual(await s.done, { superseded: true });
  assert.ok(!s.log.includes("confirm") && !s.log.includes("start") && !s.log.some((l) => l.startsWith("refused")), s.log.join(", "));
  assert.equal(redeems(s).length, 1);
});

for (const answer of [{ body: {} }, { status: 409, body: { error_id: "invitation.used" } }]) {
  test(`superseded during the second redeem (replace) answering ${answer.status ?? 200}: nothing starts, no refusal`, async () => {
    let on = true;
    const h = held(answer);
    const s = opening({ live: () => on, redeem: (body) => (body.replace ? h.route() : ACTIVE) });
    for (let i = 0; i < 10 && redeems(s).length < 2; i++) await settle();
    assert.deepEqual(redeems(s).map((c) => JSON.parse(c.body).replace), [false, true]);
    assert.ok(s.log.includes("confirm"));
    on = false;
    h.release();
    assert.deepEqual(await s.done, { superseded: true });
    assert.ok(!s.log.includes("start") && !s.log.some((l) => l.startsWith("refused")), s.log.join(", "));
  });
}

test("signed in, confirmed, and the redeem (replace) answers 409 invitation.session_active: refused, asked once", async () => {
  const s = opening({ me: { body: { displayName: "Someone" } }, redeem: ACTIVE });
  assert.deepEqual(await s.done, { refused: true });
  assert.equal(s.asked.length, 1, "exactly one question");
  assert.deepEqual(redeems(s).map((c) => JSON.parse(c.body).replace), [true]);
  assert.equal(s.refusals[0].error_id, "invitation.session_active");
  assert.ok(!s.log.includes("start"));
});

test("the signal aborts while the redeem hangs: the secret is dropped, a 409 that follows asks and sends nothing", async () => {
  const ctl = new AbortController();
  const h = held(ACTIVE);
  const s = opening({ signal: ctl.signal, redeem: h.route });
  await settle(); await settle(); await settle();
  assert.equal(redeems(s).length, 1);
  ctl.abort();
  h.release();
  assert.deepEqual(await s.done, { superseded: true });
  assert.equal(redeems(s).length, 1, "no second redeem with the secret");
  assert.ok(!s.log.includes("confirm") && !s.log.includes("start"), s.log.join(", "));
});

test("a signal aborted before the start: nothing is looked up or redeemed", async () => {
  const ctl = new AbortController();
  ctl.abort();
  const s = opening({ signal: ctl.signal });
  assert.deepEqual(await s.done, { superseded: true });
  assert.deepEqual(s.log, ["GET /v1/me"]);
});

// ---- a newer link at the moment a step fails -------------------------------------------------

/** `live` for `opening`: `take()` makes a newer link take over and marks the log there. */
function takeOver() {
  const t = { on: true, at: null, live: () => t.on };
  t.take = (s) => { t.on = false; t.at = s.log.length; };
  return t;
}
/** A response of `status` whose body `read()` is called when it is read; `fail` makes the read throw. */
function rawAnswer(status, body, read, fail = false) {
  return { raw: { status, ok: status >= 200 && status < 300, headers: new Map(), json: async () => { read(); if (fail) throw new SyntaxError("Unexpected token <"); return body; } } };
}
/** Superseded, and after the take-over nothing more: no refusal, no start, no request, no offer. */
async function quietAfter(s, t) {
  assert.deepEqual(await s.done, { superseded: true });
  assert.ok(t.at !== null, "the take-over happened");
  assert.deepEqual(s.log.slice(t.at), [], `nothing after the take-over: ${s.log.join(", ")}`);
  assert.ok(!s.log.some((l) => l.startsWith("refused")), s.log.join(", "));
}

test("signed in, the look-up refused, a newer link while the app starts: no refusal follows the start", async () => {
  const t = takeOver();
  let s;
  s = opening({ me: { body: { displayName: "Someone" } }, peek: { status: 404, body: { error_id: "invitation.unknown" } }, live: t.live, onStart: () => t.take(s) });
  await quietAfter(s, t);
  assert.deepEqual(s.log, ["GET /v1/me", "GET /v1/version", "POST /v1/invitations/peek", "start"]);
});

test("a newer link as the look-up fails on the network: no refusal, nothing started", async () => {
  const t = takeOver();
  let s;
  s = opening({ peek: () => { t.take(s); return "network"; }, live: t.live });
  await quietAfter(s, t);
  assert.ok(!s.log.includes("start"));
});

test("a newer link while the body of a refused look-up is read: no refusal, nothing started", async () => {
  const t = takeOver();
  let s;
  s = opening({ peek: () => rawAnswer(404, { error_id: "invitation.unknown" }, () => t.take(s)), live: t.live });
  await quietAfter(s, t);
  assert.ok(!s.log.includes("start"));
});

test("a newer link while a look-up answer that is no JSON is read: no refusal, nothing started", async () => {
  const t = takeOver();
  let s;
  s = opening({ peek: () => rawAnswer(200, null, () => t.take(s), true), live: t.live });
  await quietAfter(s, t);
  assert.ok(!s.log.includes("start"));
});

for (const me of [{ status: 401 }, { body: { displayName: "Someone" } }]) {
  test(`a newer link while the look-up answer is read (${me.status ?? 200}): no offer, no question, nothing redeemed`, async () => {
    const t = takeOver();
    let s;
    s = opening({ me, peek: () => rawAnswer(200, PEEKED, () => t.take(s)), live: t.live });
    await quietAfter(s, t);
    assert.equal(s.offered.length + s.asked.length + redeems(s).length, 0, s.log.join(", "));
  });
}

test("a newer link as the redeem fails on the network: no refusal, nothing started", async () => {
  const t = takeOver();
  let s;
  s = opening({ redeem: () => { t.take(s); return "network"; }, live: t.live });
  await quietAfter(s, t);
  assert.equal(redeems(s).length, 1);
});

for (const [what, second] of [["fails on the network", () => "network"], ["answers 200", () => ({ body: {} })],
  ["is refused (409 invitation.used)", (take) => rawAnswer(409, { error_id: "invitation.used" }, take)]]) {
  test(`a newer link as the second redeem (replace) ${what}: no refusal, nothing started`, async () => {
    const t = takeOver();
    let s;
    const take = () => t.take(s);
    s = opening({ live: t.live, redeem: (body) => {
      if (!body.replace) return ACTIVE;
      const answer = second(take);
      if (!answer.raw) take();
      return answer;
    } });
    await quietAfter(s, t);
    assert.deepEqual(redeems(s).map((c) => JSON.parse(c.body).replace), [false, true]);
  });
}

// ---- a browser signed in already ------------------------------------------------------------

test("signed in already: asked as before, the question names the invited person; confirmed replaces without the offer", async () => {
  const s = opening({ me: { body: { displayName: "Someone" } } });
  await s.done;
  assert.deepEqual(s.log, ["GET /v1/me", "GET /v1/version", "POST /v1/invitations/peek", "confirm", "clear", "loading", "POST /v1/invitations/redeem", "start"]);
  assert.equal(s.offered.length, 0, "the question is the click");
  assert.equal(switchQuestion(s.asked[0]), "This browser is signed in already. Switch it to \u2068Ada Lovelace\u2069 in \u2068Acme\u2069?");
  assert.equal(switchQuestion(s.asked[0], (k) => INVITE_DE[k] ?? k), "Dieser Browser ist schon angemeldet. Zu \u2068Ada Lovelace\u2069 in \u2068Acme\u2069 wechseln?");
  assert.equal(JSON.parse(redeems(s)[0].body).replace, true);
});

test("signed in already and declined: nothing redeemed or cleared", async () => {
  const s = opening({ me: { body: { displayName: "Someone" } }, confirmed: false, running: true });
  assert.deepEqual(await s.done, { declined: true });
  assert.deepEqual(s.log, ["GET /v1/me", "GET /v1/version", "POST /v1/invitations/peek", "confirm"]);
  assert.equal(redeems(s).length, 0);
});

// ---- the secret stays in memory -----------------------------------------------------------

test("the secret is never in DOM attributes or text, the address, the history, storage or logs", async () => {
  const stored = [];
  const storage = () => ({ setItem: (k, v) => stored.push(`${k}=${v}`), getItem: () => null, removeItem() {}, clear() {}, key: () => null, length: 0 });
  const names = ["localStorage", "sessionStorage"];
  const kept = names.map((n) => Object.getOwnPropertyDescriptor(globalThis, n));
  for (const n of names) Object.defineProperty(globalThis, n, { value: storage(), configurable: true, writable: true });
  const logged = [], saved = {};
  for (const k of ["log", "info", "warn", "error", "debug"]) { saved[k] = console[k]; console[k] = (...a) => logged.push(a.map(String).join(" ")); }
  let s;
  try {
    s = opening({ click: null });
    await s.clicked;
    await settle();
    s.click();
    await s.done;
  } finally {
    Object.assign(console, saved);
    names.forEach((n, i) => (kept[i] ? Object.defineProperty(globalThis, n, kept[i]) : delete globalThis[n]));
  }
  const seen = [];
  const walk = (e) => {
    for (const [k, v] of e.attributes) seen.push(`${k}=${v}`);
    for (const [k, v] of Object.entries(e.dataset ?? {})) seen.push(`data-${k}=${v}`);
    for (const c of e.children ?? []) if (typeof c === "object") walk(c); else seen.push(String(c));
  };
  walk(s.box);
  assert.ok(seen.length > 3, "the page was rendered");
  for (const [where, values] of [["DOM", seen], ["address", [s.location.hash]], ["history", s.history.entries], ["storage", stored], ["logs", logged]])
    assert.ok(!values.some((v) => String(v).includes(SECRET)), `${where}: ${values.join(" | ")}`);
  assert.ok(seen.some((v) => v.includes("Ada Lovelace")), "the name is shown");
  // only the bodies of the two requests carry it
  assert.deepEqual(s.fetch.calls.filter((c) => JSON.stringify(c).includes(SECRET)).map((c) => c.path), ["/v1/invitations/peek", "/v1/invitations/redeem"]);
});

// ---- the page ------------------------------------------------------------------------------

test("the page: a main landmark named by its heading, the tenant, one button; the focus on the heading", () => {
  const box = document.createElement("div");
  const other = document.createElement("p");
  box.append(other);
  const page = placeInviteOffer(box, whoOf(PEEKED), { accept: () => {} });
  assert.deepEqual(box.children, [page], "what was shown before goes");
  assert.equal(page.localName, "main");
  const h1 = page.querySelector("h1");
  assert.equal(page.getAttribute("aria-labelledby"), h1.getAttribute("id"));
  assert.equal(h1.textContent, "Sign in this browser as Ada Lovelace");
  assert.equal(h1.getAttribute("tabindex"), "-1");
  assert.equal(document.activeElement, h1);
  assert.ok(page.textContent.includes("Tenant: Acme"));
  const buttons = page.querySelectorAll("fluent-button");
  assert.equal(buttons.length, 1);
  assert.equal(buttons[0].getAttribute("type"), "submit");
  assert.equal(buttons[0].textContent, "Sign in");
});

test("the page in German, with du; every text of the offer has a German entry", () => {
  const de = (k) => INVITE_DE[k] ?? k;
  const page = inviteOffer(whoOf(PEEKED), { t: de });
  assert.equal(page.querySelector("h1").textContent, "Diesen Browser als Ada Lovelace anmelden");
  assert.ok(page.textContent.includes("Mandant: Acme"));
  const src = readFileSync(new URL("../lib/invite-offer.js", import.meta.url), "utf8");
  const keys = [...src.matchAll(/\bt\("((?:[^"\\]|\\.)+)"\)/g)].map((m) => m[1]);
  assert.ok(keys.length >= 8, `found ${keys.length} texts`);
  assert.deepEqual(keys.filter((k) => !(k in INVITE_DE)), []);
  assert.ok(!Object.values(INVITE_DE).some((v) => /\b(Sie|Ihnen|Ihr)\b/.test(v)), "no formal address");
  const frame = readFileSync(new URL("../frame.js", import.meta.url), "utf8");
  assert.match(frame, /\.\.\.INVITE_DE/);
});

test("the page fits 390 px: the form keeps a margin and long names wrap", () => {
  const html = readFileSync(new URL("../index.html", import.meta.url), "utf8");
  assert.match(html, /#login form, #invite-offer form \{\s*width: min\(440px, calc\(100% - 32px\)\)/);
  assert.match(html, /#invite-offer h1, #invite-offer p \{ overflow-wrap: anywhere; \}/);
  assert.match(html, /<div id="invite-offer" hidden><\/div>/);
  // the offer sits in a main, and the app's rule for main (two columns, rows on a narrow screen)
  // must not shape it: the offer's own rule is more specific and gives one cell as wide as the page
  assert.match(html, /\n\s*main \{ display: grid; grid-template-columns:/);
  assert.match(html, /#invite-offer > main \{ display: grid; place-items: center; grid-template: none \/ 1fr; width: 100%;/);
});

test("the answer of the look-up: account, displayName and tenant.name; empty ones are null", () => {
  assert.deepEqual(whoOf(PEEKED), { account: PEEKED.account, name: "Ada Lovelace", tenant: "Acme" });
  assert.deepEqual(whoOf({ account: "a", displayName: "  ", tenant: {} }), { account: "a", name: null, tenant: null });
  assert.deepEqual(whoOf(null), { account: null, name: null, tenant: null });
  assert.equal(switchQuestion({ name: "Bo", tenant: null }), "This browser is signed in already. Switch it to \u2068Bo\u2069?");
});

// ---- names as text, isolated -----------------------------------------------------------------

const HOSTILE = "<img src=x onerror=alert(1)>";
const elements = (e) => [e, ...(e.children ?? []).filter((c) => typeof c === "object").flatMap(elements)];

test("a name with markup is text only: no element made of it, shown as written", () => {
  const page = inviteOffer(whoOf({ displayName: HOSTILE, tenant: { name: HOSTILE } }));
  assert.deepEqual(elements(page).map((e) => e.localName).filter((n) => n === "img"), []);
  const h1 = page.querySelector("h1");
  assert.equal(h1.textContent, `Sign in this browser as ${HOSTILE}`);
  const bdi = h1.children.find((c) => typeof c === "object");
  assert.equal(bdi.localName, "bdi", "the name isolated");
  assert.deepEqual(bdi.children, [HOSTILE], "one text node");
  const tenant = page.querySelector("p");
  assert.equal(tenant.textContent, `Tenant: ${HOSTILE}`);
  assert.equal(tenant.children.find((c) => typeof c === "object").localName, "bdi");
});

test("U+202E and other controls are taken out of name and tenant; what is left is isolated", () => {
  const who = whoOf({ displayName: "Ada\u202E ecalevol\u202C", tenant: { name: "Ac\nme\u0007\u0085 Ltd\u2066\u2069\u200F" } });
  assert.deepEqual(who, { account: null, name: "Ada ecalevol", tenant: "Ac me Ltd" });
  assert.equal(whoOf({ displayName: "\u202E\u202D\r\n\t" }).name, null, "nothing left is no name");
  for (const c of ["\u0000", "\u001B", "\u007F", "\u009B", "\u2028", "\u2029", "\u061C", "\u200E", "\u202A", "\u202B", "\u202D", "\u2067", "\u2068"])
    assert.equal(plainText(`a${c}b`).includes(c), false, `U+${c.codePointAt(0).toString(16)}`);
  assert.equal(plainText("Zoë Müller-Ğ 山田"), "Zoë Müller-Ğ 山田", "letters stay");
  const q = switchQuestion(whoOf({ displayName: "\u202Eevil", tenant: { name: "T\u202E" } }));
  assert.equal(q, "This browser is signed in already. Switch it to \u2068evil\u2069 in \u2068T\u2069?");
  assert.ok(!q.includes("\u202E"));
});
