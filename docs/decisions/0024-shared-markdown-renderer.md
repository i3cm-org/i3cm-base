# 0024 — Markdown is rendered by one shared renderer with a fixed sanitiser profile

- Status: proposed
- Date: 2026-12-06

## Context

Index pages and Markdown files are stored content: anyone with write access to an object can
author them, and the frame shows them on its own origin, where its code and the caller's session
live. A renderer with permissive defaults, or several renderers with different settings in the
frame and in modules, would let such content run script, navigate the frame, reach API paths or
load images from elsewhere.

## Decision

1. Markdown is rendered by one renderer in the frame's library, which the frame and module code
   use alike.
2. Raw HTML in Markdown is shown as text, not interpreted.
3. The output passes a fixed sanitiser profile, the same everywhere, not the sanitiser's
   defaults.
4. Links are allowed only with `https:` and `mailto:` and as links to nodes of the frame. Content
   never navigates the frame by itself and never reaches API paths.
5. Images are loaded only from the frame's own files.

## Alternatives considered

- **The sanitiser's defaults:** they allow more than stored content needs, and they change with
  versions of the library.
- **Rendering on the server:** a second rendering path beside the API's data, and the frame would
  still have to trust and sanitise the result.

## Consequences

- Modules reuse the renderer instead of bringing their own, so one profile has to be reviewed.
- Some Markdown is shown as text: raw HTML and links with other schemes.
- Changing the profile changes every view of Markdown at once; it is a decision, not a setting of
  one view.
- It complements [0020](0020-stored-content-is-never-run-as-a-page.md): stored files are never
  run as a page, and Markdown shown inside the frame cannot act either.
