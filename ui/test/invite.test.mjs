// The frame takes the invitation secret from the fragment of the link it was opened with.
import { test } from "node:test";
import assert from "node:assert/strict";
import { inviteFromHash } from "../lib/i3cm-ui.js";

test("an invitation fragment yields its secret", () => {
  const s = "inv_" + "A".repeat(43);
  assert.equal(inviteFromHash("#invite=" + s), s);
  assert.equal(inviteFromHash("invite=" + s), s);
});

test("anything else is no invitation", () => {
  for (const h of ["", "#", "#p=tools", "#invite=", "#invite=short", "#invite=abc def ghijklmnopqrst", "#a=x&invite=inv_AAAAAAAAAAAAAAAAAAAA", null])
    assert.equal(inviteFromHash(h), null, String(h));
});
