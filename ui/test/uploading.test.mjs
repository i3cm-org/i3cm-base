import { test } from "node:test";
import assert from "node:assert/strict";
import { fakeApi } from "../lib/testing.js";
import { uploadBatch, uploadPlan, uploadReaction, formatSize, uploadSender, mediaTypeOf, batchSummary, statusText, FILED, REFUSED, CANCELLED, WAITING, UPLOADING } from "../lib/uploading.js";
import { FOLDER_DE } from "../lib/texts-de.js";
import { ApiError } from "../lib/api-error.js";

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
  assert.equal(statusText({ status: UPLOADING, single: true, percent: 0 }, de), "lädt…", "one request has no progress to tell");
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
  // the token and the bytes go only to the API's origin, and only to a path of the API
  await assert.rejects(send("https://other.example/upload/t1", {}), TypeError);
  await assert.rejects(send("//other.example/upload/t1", {}), TypeError);
  assert.deepEqual(seen.map((s) => s[0]), ["/api/upload/t1?single=1", "/api/upload/bad"]);
  assert.equal(seen[0][1], "Upload x");
  await assert.rejects(uploadSender({ fetch: async () => { throw new TypeError("offline"); } })("/upload/x"), (e) => e.name === "NetworkError");
  const at = [];
  const ok = async (u, i) => { at.push([u, i.headers["Accept-Language"]]); return { ok: true, status: 200, json: async () => ({}) }; };
  await uploadSender({ fetch: ok, base: "https://api.example/v", lang: "de" })("https://api.example/upload/t1");
  await uploadSender({ fetch: ok, base: "", origin: "https://frame.example" })("https://frame.example/upload/t2");
  await assert.rejects(uploadSender({ fetch: ok, base: "https://api.example/v" })("https://api.example.evil/upload"), TypeError);
  assert.deepEqual(at, [["https://api.example/upload/t1", "de"], ["https://frame.example/upload/t2", undefined]]);
});

/** A sender over routes ("METHOD path"); a route may be a function of the request (it may wait). */
function sender(routes) {
  const calls = [];
  const send = async (path, init = {}) => {
    const key = `${init.method ?? "GET"} ${path}`;
    calls.push({ key, headers: init.headers ?? {} });
    let r = routes[key];
    if (typeof r === "function") r = await r(init, calls.filter((c) => c.key === key).length);
    r ??= { status: 404, body: { error_id: "upload.unknown" } };
    if ((r.status ?? 200) >= 400) throw new ApiError(r.status, r.body ?? {});
    return { ok: true, status: r.status ?? 200, json: async () => r.body };
  };
  send.calls = calls;
  send.count = (key) => calls.filter((c) => c.key === key).length;
  return send;
}
/** A request that answers only by its abort. */
const hangs = (init) => new Promise((_, reject) => init.signal?.addEventListener("abort", () => reject(Object.assign(new Error("aborted"), { name: "AbortError" }))));
const tick = async (cond) => { for (let i = 0; i < 50 && !cond(); i++) await new Promise((r) => setTimeout(r, 0)); };
const S = "/upload/t1/sessions/s1";

test("cancel: a running file is aborted and not filed", async () => {
  const api = fakeApi({ "POST /v1/upload-tokens": TOKEN, [`POST /v1/folders/${F}/upload`]: { body: { object: "o" } } });
  const send = sender({ "POST /upload/t1?single=1&mediaType=application%2Fpdf": hangs });
  const b = uploadBatch({ api, send, folder: F, files: [file("a.pdf", 10)] });
  const run = b.run();
  await tick(() => send.calls.length > 0);
  assert.equal(b.rows[0].status, UPLOADING);
  assert.equal(b.cancel(0), true);
  await run;
  assert.equal(b.rows[0].status, CANCELLED);
  assert.equal(api.calls.filter((c) => c.path === `/v1/folders/${F}/upload`).length, 0);
  assert.equal(b.busy, false);
  assert.equal(b.over, true);
});

test("cancel: a running session is ended at the server", async () => {
  const api = fakeApi({ "POST /v1/upload-tokens": TOKEN });
  const send = sender({ "POST /upload/t1/sessions": { body: { id: "s1" } }, [`PUT ${S}/parts/1`]: { body: {} }, [`PUT ${S}/parts/2`]: hangs, [`DELETE ${S}`]: { body: {} } });
  const b = uploadBatch({ api, send, folder: F, files: [file("big.bin", 250)] });
  const run = b.run();
  await tick(() => send.count(`PUT ${S}/parts/2`) > 0);
  b.cancel(0);
  await run;
  assert.equal(b.rows[0].status, CANCELLED);
  assert.equal(send.count(`DELETE ${S}`), 1);
  assert.equal(send.count(`POST ${S}/complete`), 0);
});

test("a refusal in the middle of a session ends the session; the file is refused", async () => {
  const api = fakeApi({ "POST /v1/upload-tokens": TOKEN });
  const send = sender({ "POST /upload/t1/sessions": { body: { id: "s1" } }, [`PUT ${S}/parts/1`]: { body: {} },
    [`PUT ${S}/parts/2`]: { status: 413, body: { error_id: "upload.part_too_large", description: "too large" } }, [`DELETE ${S}`]: { body: {} } });
  const b = uploadBatch({ api, send, folder: F, files: [file("big.bin", 250)], describe: (e) => e.description });
  await b.run();
  assert.equal(b.rows[0].status, REFUSED);
  assert.equal(b.rows[0].message, "too large");
  assert.equal(send.count(`DELETE ${S}`), 1);
});

test("an expired token in a session: a new token, the session goes on at the part that failed", async () => {
  let tokens = 0;
  const api = fakeApi({
    "POST /v1/upload-tokens": () => ({ body: { token: `ut${++tokens}`, url: "/upload/t1", maxPartSize: 100, maxSize: 1000 } }),
    [`POST /v1/folders/${F}/upload`]: { body: { object: "o", readable: true } },
  });
  const send = sender({
    "POST /upload/t1/sessions": { body: { id: "s1" } }, [`PUT ${S}/parts/1`]: { body: {} }, [`PUT ${S}/parts/3`]: { body: {} },
    [`PUT ${S}/parts/2`]: (init) => (init.headers.Authorization === "Upload ut1" ? { status: 401, body: { error_id: "upload.token_expired" } } : { body: {} }),
    [`POST ${S}/complete`]: { body: { ticket: "tk" } },
  });
  const b = uploadBatch({ api, send, folder: F, files: [file("big.bin", 250)] });
  await b.run();
  assert.equal(b.rows[0].status, FILED);
  assert.equal(tokens, 2);
  assert.equal(send.count("POST /upload/t1/sessions"), 1, "the same session");
  assert.equal(send.count(`PUT ${S}/parts/1`), 1, "the parts sent stay sent");
  assert.equal(send.count(`PUT ${S}/parts/2`), 2);
  assert.equal(send.calls.find((c) => c.key === `POST ${S}/complete`).headers.Authorization, "Upload ut2");
});

test("too many uploads: waits at most maxWaits times, then the file is refused", async () => {
  const api = fakeApi({ "POST /v1/upload-tokens": TOKEN });
  const send = sender({ "POST /upload/t1?single=1&mediaType=application%2Fpdf": { status: 409, body: { error_id: "upload.too_many", description: "busy" } } });
  let waits = 0;
  const b = uploadBatch({ api, send, folder: F, files: [file("a.pdf", 10)], maxWaits: 3, sleep: async () => { waits++; }, describe: (e) => e.description });
  await b.run();
  assert.equal(waits, 3);
  assert.equal(b.rows[0].status, REFUSED);
  assert.equal(b.rows[0].message, "busy");
});

test("a halted batch is not busy; cancelling its files left ends it", async () => {
  const api = fakeApi({ "POST /v1/upload-tokens": TOKEN });
  const send = sender({ "POST /upload/t1?single=1&mediaType=application%2Fpdf": { status: 507, body: { error_id: "upload.staging_full", description: "full" } } });
  const b = uploadBatch({ api, send, folder: F, files: [file("a.pdf", 10), file("b.pdf", 10)] });
  await b.run();
  assert.ok(b.halted);
  assert.equal(b.busy, false, "nothing is sent while halted");
  assert.equal(b.over, false);
  b.cancel(0);
  assert.ok(b.halted, "a file is left");
  b.cancel(1);
  assert.equal(b.halted, null);
  assert.equal(b.over, true);
});

test("a file whose ticket is being filed cannot be cancelled any more", async () => {
  let release;
  const api = fakeApi({ "POST /v1/upload-tokens": TOKEN, [`POST /v1/folders/${F}/upload`]: () => new Promise((r) => { release = () => r({ body: { object: "o" } }); }) });
  const send = sender({ "POST /upload/t1?single=1&mediaType=application%2Fpdf": { body: { ticket: "tk" } } });
  const b = uploadBatch({ api, send, folder: F, files: [file("a.pdf", 10)] });
  const run = b.run();
  await tick(() => !!release);
  assert.equal(b.filing(0), true, "being filed");
  assert.equal(b.cancel(0), false);
  release();
  await run;
  assert.equal(b.rows[0].status, FILED);
  assert.equal(b.filing(0), false);
  assert.equal(b.cancelAll(), 0);
});
