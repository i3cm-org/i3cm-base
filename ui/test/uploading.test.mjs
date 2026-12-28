import { test } from "node:test";
import assert from "node:assert/strict";
import { fakeApi } from "../lib/testing.js";
import { uploadBatch, uploadPlan, uploadReaction, formatSize, uploadSender, mediaTypeOf, batchSummary, statusText, FILED, REFUSED, CANCELLED, WAITING } from "../lib/uploading.js";
import { FOLDER_DE } from "../lib/texts-de.js";

const F = "11111111-1111-4111-8111-111111111111";
const de = (s) => FOLDER_DE[s] ?? s;
const file = (name, size, type = "application/pdf") => ({ name, size, type, slice: (a, b) => ({ part: [a, b] }) });
const TOKEN = { status: 200, body: { token: "ut1", url: "/upload/t1", maxPartSize: 100, maxSize: 1000, expires: "x" } };

test("sizes, paths and media types", () => {
  assert.equal(formatSize(64 * 1024 * 1024), "64 MiB");
  assert.equal(formatSize(1536), "1.5 KiB");
  assert.equal(formatSize(12), "12 bytes");
  assert.equal(mediaTypeOf({ type: "" }), "application/octet-stream");
  assert.equal(mediaTypeOf({ type: "image/png" }), "image/png");
});

test("one request up to maxPartSize, else parts of that size", () => {
  assert.deepEqual(uploadPlan(100, 100), { single: true, parts: 1, partSize: 100 });
  assert.deepEqual(uploadPlan(250, 100), { single: false, parts: 3, partSize: 100 });
  assert.equal(uploadPlan(5, undefined).single, true);
});

test("reactions to refusals", () => {
  assert.equal(uploadReaction({ error_id: "upload.token_expired" }), "renew");
  assert.equal(uploadReaction({ error_id: "upload.too_many" }), "wait");
  assert.equal(uploadReaction({ error_id: "upload.staging_full" }), "halt");
  assert.equal(uploadReaction({ error_id: "folder.upload_unsupported" }), "fail");
  assert.equal(uploadReaction({ error_id: "ticket.invalid" }), "fail");
});

test("the summary and the states of a row, each part with its singular", () => {
  assert.equal(batchSummary([{ status: FILED }, { status: FILED }, { status: REFUSED }]), "2 uploaded, 1 refused");
  assert.equal(batchSummary([{ status: FILED }], de), "1 hochgeladen");
  assert.equal(batchSummary([{ status: REFUSED }, { status: REFUSED }], de), "2 abgelehnt");
  assert.equal(batchSummary([]), "0 uploaded");
  assert.equal(statusText({ status: "uploading", percent: 42.4 }, de), "lädt 42 %");
  assert.equal(statusText({ status: FILED, unreadable: true }, de), "Hochgeladen; abgelegt in einem Bereich, den du nicht lesen kannst");
  assert.equal(statusText({ status: WAITING }, de), "wartet");
  assert.equal(statusText({ status: REFUSED }, de), "abgelehnt");
});

test("a batch: one token, single and session uploads, filed with the ticket, unreadable result", async () => {
  let n = 0;
  const api = fakeApi({
    "POST /v1/upload-tokens": TOKEN,
    "POST /upload/t1?single=1&mediaType=application%2Fpdf": () => ({ body: { ticket: `tk_${++n}`, size: 10 } }),
    "POST /upload/t1/sessions": { body: { id: "s1" } },
    "PUT /upload/t1/sessions/s1/parts/1": { body: {} },
    "PUT /upload/t1/sessions/s1/parts/2": { body: {} },
    "POST /upload/t1/sessions/s1/complete": { body: { ticket: "tk_big" } },
    [`POST /v1/folders/${F}/upload`]: ({ body }) => ({ body: { object: `o-${body.ticket}`, readable: body.ticket !== "tk_big" } }),
  });
  const seen = [];
  const b = uploadBatch({ api, send: api, folder: F, files: [file("a.pdf", 10), file("big.bin", 150, "")], onchange: (rows) => seen.push(rows.map((r) => r.status).join()) });
  assert.equal(b.busy, true);
  await b.run();
  assert.deepEqual(b.rows.map((r) => [r.status, r.object, r.unreadable]), [[FILED, "o-tk_1", false], [FILED, "o-tk_big", true]]);
  assert.equal(b.busy, false);
  assert.equal(api.calls.filter((c) => c.path === "/v1/upload-tokens").length, 1, "one token per batch");
  const single = api.calls.find((c) => c.path.startsWith("/upload/t1?single"));
  assert.equal(single.headers.Authorization, "Upload ut1");
  assert.equal(single.headers["X-Filename"], "a.pdf");
  const complete = api.calls.find((c) => c.path.endsWith("/complete"));
  assert.deepEqual(complete.body, { parts: 2, mediaType: "application/octet-stream", filename: "big.bin" });
  const filed = api.calls.filter((c) => c.path === `/v1/folders/${F}/upload`).map((c) => c.body);
  assert.deepEqual(filed, [{ ticket: "tk_1", filename: "a.pdf" }, { ticket: "tk_big", filename: "big.bin" }]);
  assert.ok(seen.some((s) => s.startsWith("uploading")));
});

test("too large: refused in the browser without sending; a refused filing releases the ticket, the others go on", async () => {
  const api = fakeApi({
    "POST /v1/upload-tokens": TOKEN,
    "POST /upload/t1?single=1&mediaType=application%2Fpdf": { body: { ticket: "tk_1" } },
    [`POST /v1/folders/${F}/upload`]: { status: 422, body: { error_id: "folder.type_not_accepted", description: "not accepted", hint: "file another type" } },
    "POST /v1/tickets/release": { body: { released: true } },
  });
  const b = uploadBatch({ api, send: api, folder: F, files: [file("huge.pdf", 5000), file("a.pdf", 10)], describe: (e) => `${e.error_id}: ${e.hint}`,
    tooLarge: (max) => `Larger than the ${max} allowed here.` });
  await b.run();
  assert.equal(b.rows[0].status, REFUSED);
  assert.equal(b.rows[0].message, "Larger than the 1000 bytes allowed here.");
  assert.ok(!api.calls.some((c) => c.headers["X-Filename"] === "huge.pdf"), "nothing sent for it");
  assert.equal(b.rows[1].status, REFUSED);
  assert.equal(b.rows[1].message, "folder.type_not_accepted: file another type");
  assert.deepEqual(api.calls.find((c) => c.path === "/v1/tickets/release").body, { ticket: "tk_1" });
});

test("an expired token is renewed once; too many uploads wait; a full staging halts and resumes", async () => {
  let tokens = 0, sends = 0, busy = 1, full = 1;
  const api = fakeApi({
    "POST /v1/upload-tokens": () => ({ body: { token: `ut${++tokens}`, url: "/upload/t1", maxPartSize: 100, maxSize: 1000 } }),
    "POST /upload/t1?single=1&mediaType=application%2Fpdf": ({ headers }) => {
      sends++;
      if (headers.Authorization === "Upload ut1") return { status: 401, body: { error_id: "upload.token_expired" } };
      if (busy-- > 0) return { status: 409, body: { error_id: "upload.too_many" } };
      if (sends > 3 && full-- > 0) return { status: 409, body: { error_id: "upload.staging_full", description: "staging is full" } };
      return { body: { ticket: `tk_${sends}` } };
    },
    [`POST /v1/folders/${F}/upload`]: { body: { object: "o", readable: true } },
  });
  const waits = [];
  const b = uploadBatch({ api, send: api, folder: F, files: [file("a.pdf", 10), file("b.pdf", 10)], sleep: async (ms) => { waits.push(ms); }, describe: (e) => e.description ?? e.error_id });
  await b.run();
  assert.equal(tokens, 2, "renewed once");
  assert.equal(waits.length, 1, "waited once for too_many");
  assert.equal(b.rows[0].status, FILED);
  assert.equal(b.halted?.message, "staging is full");
  assert.equal(b.rows[1].status, WAITING);
  await b.resume();
  assert.equal(b.halted, null);
  assert.equal(b.rows[1].status, FILED);
});

test("cancel: a waiting file is not sent", async () => {
  const api = fakeApi({
    "POST /v1/upload-tokens": TOKEN,
    "POST /upload/t1?single=1&mediaType=application%2Fpdf": { body: { ticket: "tk" } },
    [`POST /v1/folders/${F}/upload`]: { body: { object: "o", readable: true } },
  });
  const b = uploadBatch({ api, send: api, folder: F, files: [file("a.pdf", 10), file("b.pdf", 10)] });
  b.cancel(1);
  await b.run();
  assert.deepEqual(b.rows.map((r) => r.status), [FILED, CANCELLED]);
  assert.equal(api.calls.filter((c) => c.path === `/v1/folders/${F}/upload`).length, 1);
});

test("no token: every file is refused with the server's text", async () => {
  const api = fakeApi({ "POST /v1/upload-tokens": { status: 403, body: { error_id: "rights.denied" } } });
  const b = uploadBatch({ api, send: api, folder: F, files: [file("a.pdf", 10)], describe: (e) => e.error_id });
  await b.run();
  assert.equal(b.rows[0].status, REFUSED);
  assert.equal(b.rows[0].message, "rights.denied");
});

test("the sender: after the API prefix, the server's error as ApiError, not the frame's api", async () => {
  const seen = [];
  const send = uploadSender({ base: "/api", fetch: async (u, i) => { seen.push([u, i.headers.Authorization, i.headers["X-I3cm-Request"]]); return u.includes("bad")
    ? { ok: false, status: 401, json: async () => ({ error_id: "upload.token_expired", description: "expired" }) } : { ok: true, status: 200, json: async () => ({ ticket: "tk" }) }; } });
  assert.equal((await (await send("/upload/t1?single=1", { headers: { Authorization: "Upload x" } })).json()).ticket, "tk");
  await assert.rejects(send("/upload/bad", {}), (e) => e.status === 401 && e.error_id === "upload.token_expired");
  await send("https://other.example/upload/t1", {});
  assert.deepEqual(seen.map((s) => s[0]), ["/api/upload/t1?single=1", "/api/upload/bad", "https://other.example/upload/t1"]);
  assert.equal(seen[0][1], "Upload x");
  await assert.rejects(uploadSender({ fetch: async () => { throw new TypeError("offline"); } })("/upload/x"), (e) => e.name === "NetworkError");
});
