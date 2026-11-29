// The frame sends its token with every api() call, so api() takes only paths of the API.
import { test } from "node:test";
import assert from "node:assert/strict";
import { apiPath } from "../lib/i3cm-ui.js";

test("api paths with one leading slash pass", () => {
  for (const p of ["/v1/me", "/v1/objects/x?y=%2F%2F", "/v1/a\\b"]) assert.equal(apiPath(p), p);
});

test("anything that a URL parser could turn into another host is refused", () => {
  for (const p of ["https://evil.example/v1", "//evil.example/v1", "/\\evil.example/v1", "/\t/evil.example", "/\n/evil.example", "v1/me", "", null, 42])
    assert.throws(() => apiPath(p), TypeError, String(p));
});
