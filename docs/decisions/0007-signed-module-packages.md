# 0007 — Module packages are signed; development instances accept unsigned ones

- Status: accepted
- Point 3 superseded in part by [0037](0037-unsigned-packages-need-a-second-switch-and-module-code-is-precompiled.md)
- Date: 2026-11-27

## Context

Modules bring code that runs in the kernel and in the browser. Operators need to know where a package comes from without signing every development build.

## Decision

1. Packages are signed with ed25519.
2. An instance ships with the project's public key as its first trusted key; operators may add their own keys to allow their own modules.
3. An instance started as a development instance also accepts unsigned packages. (Since 0.12.4 only
   with a second switch, `I3CM_ALLOW_UNSIGNED_PACKAGES`; see
   [0037](0037-unsigned-packages-need-a-second-switch-and-module-code-is-precompiled.md).)

## Alternatives considered

- **One key per module by default:** more keys to manage without more trust.
- **Signing every build, also in development:** slows the edit-and-test loop.

## Consequences

Customisation through own modules stays possible. Moving to other attestation schemes later is a change of the verifier, not of the package format.
