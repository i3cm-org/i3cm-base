// The page for a token of a tool of the person's own: the address it reads, the days it takes, the
// note on an end earlier than asked, and how the frame wires it (nothing issued on opening).
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { toolTokenRequest, toolTtl, endsEarly, TOOL_LABEL_MAX, TOOL_TTL_MAX } from "../lib/tool-token.js";

const enc = encodeURIComponent;

test("toolTokenRequest reads both address forms and decodes the label as a query", () => {
  const label = "Thunderbird (Linux): Rechnungen für Müller";
  for (const hash of [`#token=new&purpose=personal-tool&label=${enc(label)}`, `#tokens/new?purpose=personal-tool&label=${enc(label)}`])
    assert.deepEqual(toolTokenRequest(hash), { purpose: "personal-tool", label }, hash);
  // as the UI image's redirect passes the query: still percent-encoded, `+` a blank
  assert.deepEqual(toolTokenRequest("#tokens/new?label=Thunderbird+%28Linux%29%3A+Rechnungen&purpose=personal-tool"),
    { purpose: "personal-tool", label: "Thunderbird (Linux): Rechnungen" });
  // without the leading # (location.hash always has it; the helper takes both)
  assert.equal(toolTokenRequest("token=new&purpose=personal-tool").purpose, "personal-tool");
});

test("toolTokenRequest: an empty query, a missing purpose, other addresses", () => {
  assert.deepEqual(toolTokenRequest("#token=new"), { purpose: "", label: "" });
  assert.deepEqual(toolTokenRequest("#token=new&"), { purpose: "", label: "" });
  assert.deepEqual(toolTokenRequest("#tokens/new"), { purpose: "", label: "" });
  assert.deepEqual(toolTokenRequest("#tokens/new?"), { purpose: "", label: "" });
  assert.deepEqual(toolTokenRequest("#token=new&purpose=robot"), { purpose: "robot", label: "" });
  for (const h of ["", "#", null, undefined, "#p=_/tokens/new", "#tokens/newer", "#token=newer&purpose=personal-tool",
    "#token=old", "#invite=abcdefghijklmnopq", "#x&token=new", "#tokens/new/x?purpose=personal-tool"])
    assert.equal(toolTokenRequest(h), null, String(h));
});

test("toolTokenRequest cuts the label to 200 characters without splitting one", () => {
  const long = "😀".repeat(TOOL_LABEL_MAX + 5);
  const r = toolTokenRequest(`#token=new&purpose=personal-tool&label=${enc(long)}`);
  assert.equal([...r.label].length, TOOL_LABEL_MAX);
  assert.equal(r.label, "😀".repeat(TOOL_LABEL_MAX));
});

test("toolTtl takes whole days from 1 to 90 only", () => {
  assert.equal(TOOL_TTL_MAX, 90);
  assert.equal(TOOL_LABEL_MAX, 200, "as POST /v1/tokens takes it");
  for (const [v, want] of [["90", 90], ["1", 1], [" 30 ", 30], [45, 45], ["0", null], ["91", null], ["-1", null], ["1.5", null],
    ["", null], ["abc", null], ["1e1", null], [null, null], ["0090", null]])
    assert.equal(toolTtl(v), want, String(v));
});

test("endsEarly: more than an hour before the days asked, from the time of asking", () => {
  const at = Date.parse("2027-01-01T00:00:00Z");
  assert.equal(endsEarly("2027-03-31T23:30:00Z", 90, at), false, "within the hour");
  assert.equal(endsEarly("2027-04-01T00:00:00Z", 90, at), false, "exactly 90 days");
  assert.equal(endsEarly("2027-02-01T00:00:00Z", 90, at), true, "the browser's sign-in ends first");
  assert.equal(endsEarly(null, 90, at), false);
  assert.equal(endsEarly("not a date", 90, at), false);
});

// ---- how frame.js wires the page ----
const frame = readFileSync(new URL("../frame.js", import.meta.url), "utf8");
const body = frame.slice(frame.indexOf("async function showToolToken("), frame.indexOf("// ---- control panel"));

test("the page issues on the click only, with purpose personal-tool, never on opening", () => {
  assert.ok(body.length > 200, "showToolToken is there");
  const click = body.indexOf('issue.addEventListener("click"'), post = body.indexOf('api("/v1/tokens"');
  assert.ok(click > 0 && post > click, "POST /v1/tokens only inside the click handler");
  assert.equal(body.split('api("/v1/tokens"').length, 2, "one request that issues");
  assert.match(body, /purpose: TOOL_PURPOSE/);
  assert.match(body, /req\.purpose !== TOOL_PURPOSE/, "another purpose is refused before anything else");
  assert.match(body, /features\.has\("personal-tool-tokens"\)/, "the feature is asked first");
  assert.ok(body.indexOf('features.has("personal-tool-tokens")') < click, "before the form is offered");
  // the token goes into the page once and nowhere else (no console, no address, no storage)
  assert.doesNotMatch(body, /console\.|localStorage|sessionStorage|location\.hash\s*=/);
  assert.match(body, /history\.replaceState\(null, "", location\.pathname \+ location\.search\)/, "the address goes after issuing");
  // a page left while the token was issued: revoked at once, the address of what is shown stays
  const left = body.indexOf("if (!page.isConnected || location.hash !== shownAt || nav.session !== session) {"), revoke = body.indexOf('method: "DELETE"'), strip = body.indexOf("history.replaceState(");
  assert.ok(post < left && left < revoke && revoke < strip, "connected check and revocation before the address goes");
  assert.match(body, /if \(t\?\.id && nav\.session === session\)/, "revoked only in the session that issued it");
  assert.match(body, /role: "alert", id: "tt-msg"/, "a refusal and a wrong day count are announced at once");
  assert.match(body, /days\.setAttribute\("aria-invalid", String\(ttl == null\)\)/, "aria-invalid true or false, never empty");
  assert.match(body, /if \(!t\?\.token\)/, "an answer without a token is an error, not an empty field");
  assert.match(body, /r\.headers\?\.get\?\.\("Date"\)/, "the note on an early end counts from the server's time");
});

test("an invitation opened over the page's address brings the person back to it", () => {
  const change = frame.slice(frame.indexOf('window.addEventListener("hashchange"'), frame.indexOf("// the tab visible again"));
  assert.match(change, /if \(inv\) \{ const back = ev\.oldURL \? new URL\(ev\.oldURL\)\.hash : ""; return redeemInvite\(inv, toolTokenRequest\(back\) \? back : null\); \}/);
  const redeem = frame.slice(frame.indexOf("function redeemInvite("), frame.indexOf("function showSettings"));
  // lib/invite-run.js calls it on the start, a refusal and a decline (test/invite-run.test.mjs)
  assert.match(redeem, /return invites\.redeem\(secret, \{ restore: addressRestore\(back, \{ location, history \}\) \}\);/);
  assert.match(frame, /start: \(\) => runStart\(\),/);
});

test("start and a changed address open the page before any other address", () => {
  const start = frame.slice(frame.indexOf("async function start("), frame.indexOf("const runStart"));
  assert.ok(start.indexOf("toolTokenRequest(location.hash)") > 0 && start.indexOf("toolTokenRequest(location.hash)") < start.indexOf("openPageSafe(h.p"));
  const change = frame.slice(frame.indexOf('window.addEventListener("hashchange"'), frame.indexOf("// the tab visible again"));
  const at = change.indexOf("toolTokenRequest(location.hash)");
  assert.ok(at > change.indexOf('if ($("#app").hidden) return;'), "signed out: the start opens it after the sign-in");
  assert.ok(at > change.indexOf("leaveRefused(ev.oldURL)"), "running uploads ask first");
  assert.ok(at < change.indexOf("openPageSafe(h.p"));
});

test("every text of the page has its German", () => {
  const de = frame.slice(frame.indexOf("const UI_DE"), frame.indexOf("const T = "));
  const keys = [...body.matchAll(/T\("((?:[^"\\]|\\.)*)"\)/g)].map((m) => m[1]);
  assert.ok(keys.length >= 15, `${keys.length} texts`);
  for (const k of new Set(keys)) assert.ok(de.includes(`"${k}":`), `German for: ${k}`);
});
