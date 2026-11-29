import { test } from "node:test";
import assert from "node:assert/strict";
import { readResult, answerOf, fileOf, fileName, bytesOf, sanitizeName } from "../lib/action-result.js";
import { fakeApi, installDom } from "../lib/testing.js";

const ID = "6223b40d-800c-42c8-9f05-e42eae097b28";

test("an answer: message, files, an object to open, the rest as details", () => {
  const r = readResult({ message: "3 mails sent", files: [{ object: ID, name: "report.pdf" }, { object: ID, text: "dms:mdplain" }, { name: "a.csv", mediaType: "text/csv", base64: "YSxi" }, { object: "../x" }, "junk"], open: ID, count: 3 });
  assert.equal(r.message, "3 mails sent");
  assert.deepEqual(r.files.map((f) => [f.kind, f.name, f.path ?? null]), [
    ["content", "report.pdf", `/v1/objects/${ID}/content`],
    ["text", "mdplain.md", `/v1/objects/${ID}/texts/dms%3Amdplain`],
    ["inline", "a.csv", null],
  ]);
  assert.equal(r.open, ID);
  assert.deepEqual(r.rest, { count: 3, files: [{ object: "../x" }, "junk"] }, "entries not understood stay visible");
  assert.deepEqual(readResult({ messageKey: "sent", messageArgs: { n: 3 } }).messageArgs, { n: 3 });
  assert.equal(readResult(null).rest, null);
  assert.equal(readResult("ok").rest, "ok");
  assert.equal(readResult([1]).rest.length, 1);
});

test("files: names without path separators, inline bytes have a limit, unknown entries are dropped", () => {
  assert.equal(fileOf({ object: ID, name: "../../etc/passwd" }).name, "_.._etc_passwd");
  assert.equal(fileName("attachment; filename*=UTF-8''..%2F..%2Fx", "f"), "_.._x", "a name from filename* is cleaned too");
  assert.equal(fileName('attachment; filename="a;b.pdf"', "f"), "a;b.pdf");
  assert.equal(sanitizeName("con:x?.txt. "), "con_x_.txt");
  assert.equal(sanitizeName("..."), "download");
  assert.equal(sanitizeName("invoice\u202Efdp.exe"), "invoicefdp.exe", "direction overrides are removed");
  assert.equal(readResult({ open: "-".repeat(36) }).open, null, "open must be a UUID");
  assert.equal(fileOf({ name: "big.bin", base64: "A".repeat(2_000_000) }).kind, "too-large");
  assert.equal(fileOf({ base64: "YSxi" }), null, "inline bytes need a name");
  assert.equal(fileOf({ object: ID, text: "bad text type/../" }).kind, "content", "a text type that is not ns:name is not used in a path");
  assert.equal(fileName('attachment; filename="r-1.pdf"', "x"), "r-1.pdf");
  assert.equal(fileName("attachment; filename*=UTF-8''M%C3%A4rz.pdf", "x"), "März.pdf");
  assert.equal(fileName(null, "x"), "x");
  assert.deepEqual([...bytesOf("YSxi")], [97, 44, 98]);
});

installDom();
/** All text below an element (the test DOM keeps textContent of a parent from the time of append). */
const text = (e) => (e?.children ?? []).map((c) => (typeof c === "string" ? c : c?.children?.length ? text(c) : c?.textContent ?? "")).join("");
const { BaseActionResult } = await import("../components/action-result.js");

test("the result shows the message (module text for messageKey) and downloads through the api", async () => {
  const c = document.createElement("base-action-result");
  c.api = fakeApi({ [`GET /v1/objects/${ID}/content`]: { body: "PDF", headers: { "content-disposition": 'attachment; filename="r.pdf"' } } });
  c.mt = (k, a) => (k === "sent" ? `${a.n} sent` : k);
  c.result = { messageKey: "sent", messageArgs: { n: 2 }, files: [{ object: ID }] };
  assert.ok(text(c).includes("2 sent"));
  // fakeApi answers have no blob(): give it one
  const api = c.api;
  c.api = async (p, i) => Object.assign(await api(p, i), { blob: async () => new Blob(["PDF"]) });
  c.save = () => true;
  assert.equal(await c.download(0), "r.pdf");
  c.api = fakeApi({});
  assert.equal(await c.download(0), null);
  assert.ok(text(c).includes("no such object"), "a failed download is shown");
  c.result = null;
  assert.ok(!text(c).includes("Done."), "no answer (running, or refused) shows nothing");
  c.result = {};
  assert.ok(text(c).includes("Done."));
  c.mt = (k) => k;
  c.result = { messageKey: "unknown-key", message: "Plain" };
  assert.ok(text(c).includes("Plain"), "a key the module does not know falls back to message");
});

test("a download the browser cannot offer is reported, not counted as done", async () => {
  const c = document.createElement("base-action-result");
  c.save = () => false;
  c.result = { files: [{ name: "a.txt", base64: "YQ==" }] };
  assert.equal(await c.download(0), null);
  assert.ok(text(c).includes("did not offer the file"));
});

test("the body of an answer: JSON, else text; empty is an empty answer, unreadable is none", () => {
  assert.deepEqual(answerOf('{"message":"ok"}'), { message: "ok" });
  assert.equal(answerOf("plain text"), "plain text");
  assert.deepEqual(answerOf(""), {}, "a success without a body shows Done.");
  assert.deepEqual(answerOf("  \n"), {});
  assert.equal(answerOf(null), null, "a body that could not be read shows nothing");
  assert.ok(readResult(answerOf("")), "an empty answer is shown");
});
