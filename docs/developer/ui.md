# Browser UI (test app)

`ui/` is a static artifact: one HTML document (`index.html`), the frame's code in `frame.js`, the
frame components in `ui/components/` and their logic in `ui/lib/` (plain ES modules), a public `config.json`, and
vendored libraries under `ui/vendor/` (versions and licences in `ui/vendor/VERSIONS.md`). There
is no build step and no server-side rendering. Deploying is copying the directory.

* **Data only through the public API.** The document holds form and hydration logic; every value
  is fetched at runtime with the caller's credentials (`/v1/me`, `/v1/aspects`, `/v1/modules`,
  `children`, `node`, `tab`, `index`, `file`, ...). The client checks nothing; the server decides
  what a caller may see.
* **Sign-in:** people sign in by opening the invitation link they were sent (`#invite=<secret>`,
  the secret 16 to 200 characters of `A-Z`, `a-z`, `0-9`, `_` and `-`). The frame removes the fragment at once (it stays neither in the address bar nor in the history),
  redeems the secret with `POST /v1/invitations/redeem` and from then on is signed in by an
  HTTP-only device cookie it never sees; a browser that is signed in already (by the cookie or a
  pasted token) asks before it switches to the invited account. Only a 401 of `GET /v1/me` counts
  as not signed in; when that check fails otherwise (no answer, 503), a running app asks as well
  and is not cleared before the answer. Confirmed, the frame first clears everything of the previous
  account (list of pages, page or node shown, tree, menus, module state) and shows the loading
  screen, then redeems the invitation and starts for the new account; a refusal shows the sign-in
  screen with the error. Declined, nothing is redeemed and a running app stays as it is. With a
  kernel that names the feature `invitation-peek` in `GET /v1/version`, the frame redeems only
  after a click, so that a mail scanner opening the link in a real browser uses nothing up: it
  first asks `POST /v1/invitations/peek` whom the invitation signs in and shows the page "Sign in
  this browser as <name>" with the tenant (`displayName`, `tenant.name`), a `main` landmark whose
  heading takes the focus, and one button; only the click redeems. A secret that does not begin
  with `inv_` (a claim) is not looked up and gets the page without a name. The version is read by the
  frame's one reader of features (`ui/lib/features.js`, with its time limit); if it cannot be read
  (no answer, an error status, no JSON, the time limit), the invitation is not looked up and the
  page is shown without a name: again only the click redeems. Only a version read that lacks the
  feature redeems at once, as before. A refused look-up (`invitation.unknown` for every secret
  that is not an open device invitation; 404, 429, 503 or no answer) shows the error before
  anything is cleared: on the sign-in screen when the browser is not signed in; a browser signed
  in (`GET /v1/me` succeeds) starts the app as usual and shows the error in its bar, as does a
  running app. Too many attempts (429 `invitation.rate_limited`) have a text of their own. The
  error in the bar goes with the next view opened (an address, a page button, a node chosen in
  the tree, the search hits; a node chosen in a page's own tree keeps the page and the error) and with an invitation redeemed later; if the start of the signed-in
  browser fails, the error stands on the sign-in screen after the start's error. A
  browser signed in already is asked as before, the question naming the invited person and
  tenant. Name and tenant are shown as text only: control characters (line breaks, C0 and C1,
  bidirectional marks and overrides) are taken out, and each value is isolated (`<bdi>` on the
  page, U+2068 … U+2069 in the question), so that a name written right to left cannot reorder
  the text around it. Leaving the page without the click keeps nothing: the secret was only in
  memory, and the page is emptied when the session ends. A newer link takes over from an
  invitation still running, in any step: the older one shows and redeems nothing more, its page
  gives way to the loading screen (a running app stays), and a start still running does not
  cover the new page; while that page waits for the click, a 401 of the start does not cover it
  either (the session is cleared, the page stays), after the click it shows the sign-in screen as
  usual. The address of a tool the older link had replaced comes back after the newer one, unless
  that replaced one of its own. The older link's secret is dropped as soon as the newer one takes
  over, also while its redeem still runs. A redeem already sent is not taken back: the newer link waits for its answer (at most
  ten seconds) before it asks `GET /v1/me`, so that it sees the session that answer may set and
  asks before it switches. Should the server still answer 409 `invitation.session_active` (the
  browser was signed in meanwhile, in another tab, say), the frame asks as for a browser signed in
  already: declined, the app starts with the session it has; confirmed, the session is cleared
  and the invitation redeemed with `"replace": true`. If an invitation was used up by another device after all, an
  administrator lists the account's devices with `GET /v1/devices?account=<id>`, revokes that
  device with `DELETE /v1/devices/{id}` and sends a new invitation; the frame's page "Devices"
  shows only the devices of the signed-in account. A token
  (`i3cm-server create-token`, `POST /v1/tokens`) can be pasted on the sign-in screen instead
  (operators, tests); it is kept in the page's memory only, not in any storage, and is gone with a
  reload; the field is emptied when the session ends. Every API call of the frame carries
  `X-I3cm-Request: 1` (the server requires it only for requests signed in by the cookie that
  change something); a 401 ends the session and shows the sign-in screen. "Sign out" calls
  `POST /v1/session/signout`, which removes the cookie and revokes the device where it may; when
  the device stays valid, or could not be revoked at all, the sign-in screen says so and why.
* **Address:** the state is in the fragment: `#a=<aspect>&n=<node>[&f=<file>]` for a node,
  `#p=<page>` for a page (see [Pages](#pages)) and `#invite=<secret>` for an invitation link.
  The frame writes `/` and `:` in these addresses as they are (`#a=tasks:mine&n=o:<id>`) and
  reads them percent-encoded as well. The server knows one entry point and needs no rewrite
  rules. Selecting a node in the tree replaces the address without a new history entry, unless a
  page or the search hits were shown: then the node gets an entry of its own, so Back returns to
  them; links,
  "Open", `open(id)` and the buttons and entries of pages set the address and so add one, and
  Back returns to the view before. The page New… has no address.
* **Components:** the frame uses Fluent 2 Web Components (`@fluentui/web-components`), themed with
  `@fluentui/tokens`. `config.json` sets `apiBase` (empty: same origin), `appName` and
  `brandColor`; the brand ramp of the theme is derived from that colour. Light and dark follow
  the system at first; the switch in the person menu ("Dark"/"Light") is kept in `sessionStorage`
  of the tab.
* **A server that is being updated:** a call answered with 503 and `Retry-After` is repeated
  after that time (at most 30 seconds per wait and a minute in all; a streamed body is not sent
  twice; a call of a session that has ended meanwhile is not sent again). While a call waits, a notice at the top of the page says "The workspace is being
  brought to the installed version; retrying…". A call made with `{ retry: false }` in its
  options is sent exactly once (`api()` is `ui/lib/api-call.js`).

**Built today and planned.** This document describes the frame as it is built: one tree with the
aspects of all modules, page buttons in the header, the person menu and a node Administration.
That frame stays until kernel 0.13. From 0.13 modules register apps, work views, administration
views, settings tabs and object tabs, and the frame shows them in a sidebar, an administration
tree, "My settings" and an object page. That model, with what comes additively from 0.12.x, is
described in [The frame from registrations](#the-frame-from-registrations); everything there is
marked as planned. Sections that describe what the switch replaces say so at their start.

## Frame and modules

*Built today. The tree of all aspects ends with 0.13; module templates for nodes live on in the
building block `<base-aspect-tree>` (see [Building blocks](#building-blocks)).*

`index.html` is the **frame** of the base: sign-in, theme, tree, detail pane and the web components
modules rely on. The frame speaks the browser's language where it has texts (German, otherwise
English) and asks the API for error hints in that same language (`Accept-Language`), so a page does
not mix languages; display names of types and views follow the browser's `Accept-Language` too.
Texts of modules follow the browser's language with a fallback to its base language and then English
(`translator` in `@i3cm/ui`). Each module delivers **one** file `modules/<namespace>.html` with
`<template>` elements (no data) and, if it needs them, its own components (below). The frame loads
them at the start for every namespace that has an aspect the caller sees and for every active
module with browser code (the template file only when `GET /v1/modules` does not report
`"template": false` for the module, so a module without one is not asked for). Frame and module
files do not overlap. The server serves the files of the installed
modules under `/v1/ui/modules/{path}` without a token (they come from the packages); nginx maps
`/modules/` there.

**Keep code out of the template snippets (strong recommendation).** A `<template>` is cloned for
every object it shows, so a `<script>`, an `<iframe>`/`<object>`/`<embed>`, an event attribute
(`onclick="…"`) or a `javascript:` link inside it would run once per object and can neither be checked
nor compiled. Put behaviour into a component and use its tag in the snippet. Code in snippets is not
removed: the frame logs a warning in the browser console, and `typecat check` (also
`POST /v1/catalog/check` and the studio) reports it as warning `ui.inline_code` with file and line.
Components of the module itself are the place for code (next section).

A module template is chosen by `data-aspect` (the aspect with or without its namespace, `tasks:mine` or
`mine`) and `data-type` and shown above the tabs of a node.
The frame fills `data-attr="<key>"` with the values of the aspect attribute `<key>`,
`data-label="<key>"` with its display label and `data-field="<field>"` with a field of the node
(`displayName`, `type`, ...). Enum values are shown with their display texts in the user's language:
the server sends them as `display` beside `values` in the node details
(`GET /v1/aspects/{aspect}/node`); values without display texts are shown as they are. The Details
tab shows the same texts. Components still get the raw values in `context.attrs`, and `{<key>}` in
the `params` of a `<base-action>` is filled with the raw value. `modules/base.html` holds the
templates of the module `base` (mailbox, recipients).

### Header and the frame's own pages

*Built today, until 0.13. Then the sidebar takes the work pages, "My settings" the person's pages
and the administration tree the pages of the administration (see
[The frame from registrations](#the-frame-from-registrations)).*

The header shows the application name, one button per `work` page (see [Pages](#pages)),
the search field (see [Search](#search)), **New…** (see Object forms) and the name of the person (`displayName` of `GET /v1/me`), which
opens the person menu: own settings, Devices, Conflicts, Invite an agent (where listed), Light/Dark and **Sign out**. The frame's own pages
are listed by the server like the pages of modules and placed the same way: **Devices** and **Conflicts** in the
person menu, **Modules** (see Module console) and **Drones** under **Administration** in the
tree, for the callers the server lists them for; the server checks every request of these pages.
Like every page they are shown in the place of the detail pane, beside the tree.

* **Devices** (every signed-in person; not drones or invited agents): the devices of the account
  (`GET /v1/devices`, revoked ones left out) with name, sign-in time, last use and expiry, the
  current browser marked, each with "Revoke" (`DELETE /v1/devices/{id}`); "Create a sign-in link"
  (`POST /v1/invitations`) shows a link for another device, valid for 72 hours, and copies it to
  the clipboard where the browser allows it; the open invitations (`GET /v1/invitations`) with
  their expiry and "Revoke" (`DELETE /v1/invitations/{id}`).
* **Conflicts** (every signed-in person; not drones or invited agents; in the person menu): the person's open conflicts, regular saves of the online office that the server
  refused and kept for them (see [api.md](api.md#save-conflicts); `GET /v1/save-conflicts`), with
  document, reason, time, size and "Open". The reason is the server's sentence in the person's
  language (`reasonText`; the frame sends `Accept-Language`), else the frame's own words for the
  `reason`. In the view of one conflict, what the refusal said (`text`) follows the reason in
  brackets when the interface is not German or a module refused the content (`hook`), unless it
  only repeats the reason.
  One conflict shows its reason, "Download" (`GET /v1/objects/{id}/content`) and the document's
  version now, and offers "Accept"
  (`POST /v1/save-conflicts/{id}/accept` with `expectVersion`; it makes the conflict the
  document's next version and replaces the current content), "Discard"
  (`POST /v1/save-conflicts/{id}/discard`) and "Keep as a new document"
  (`POST /v1/save-conflicts/{id}/keep` with room, types and name). Accept and Discard ask first.
  Each of the three ends the conflict; a refused one leaves it open and shows why.
  A conflict cannot be edited: to merge, download it, work the changes into the document and
  discard the conflict. When the document cannot be read there is no "Accept"; keeping it as a
  new document is then the way to keep the work. These are whole saves kept by the server, not
  the field-level conflicts of the object form, which are resolved in the form with "Take
  theirs" and "Keep mine" (see Object forms).
* **A token for a tool of your own** (every signed-in person; in no menu and not in the server's
  list of pages; reached by its address `#tokens/new?purpose=personal-tool&label=<text>`, see
  [Addresses](#addresses)): a person issues a personal tool token (see [api.md](api.md#tokens))
  for a program of their own. The page shows who issues (the name of the signed-in person), the
  label from the address (editable; at most 200 characters, a longer one is cut; surrounding
  blanks are dropped; empty means the server labels it `personal tool`), the days (default 90, 1
  to 90) and the warning that the token acts with the person's rights and belongs only in a
  program of their own. The address comes from outside, so opening the page issues nothing: only
  "Issue" sends `POST /v1/tokens` with `{"purpose": "personal-tool", "label": …, "ttl": …}`. The
  token is then shown once, in a read-only field with "Copy", with the note that it is not shown
  again and the end from `expiresAt` of the answer; when that end is more than an hour earlier
  than the days asked (by the server's time), a note says that a token issued there ends no later
  than the current sign-in. The address is then removed from the address bar, so a reload does not
  offer the form again; a token issued after the person left the page is revoked at once while
  the same sign-in lasts, since nobody saw it. When the link brings a label, the page says so and
  asks to issue only what the person asked for. A refusal (for example `token.bad_purpose` for a caller that is no person, or
  `token.tool_cannot_issue`) is shown with the server's message and hint, and the form stays.
  Another or a missing `purpose` shows an error and no form; without the feature
  `personal-tool-tokens` (`GET /v1/version`) the page says that this kernel cannot do that yet, and
  when the features cannot be read it says that instead. Signed out, the sign-in screen comes
  first and the page opens after the sign-in (also a sign-in by an invitation link opened in the
  same tab). The frame has no list of tokens: a tool finds and
  revokes its own token itself (see [api.md](api.md#tokens)).
* **Drones** (tenant administrators): the drones of the tenant (`GET /v1/drones`) with state,
  last contact, open locks, queue per filter and the number of errors, and per drone "Switch off"
  or "Switch on" (`POST /v1/drones/{id}/deactivate`, `POST /v1/drones/{id}/activate`) and "New
  token" (`POST /v1/drones/{id}/rotate-token`; the new token is shown only once). Switching off
  and a new token ask first, because the old token stops working at once. A click on a name shows
  its profiles, configuration, settings, queue and errors with their hints. Below, the workers of
  the instance (`GET /v1/workers`) with version, state, signature and the drones that use them.

## Code of a module in the browser

A module may bring its own web components and further code for the browser:

* **Sources:** `i3cm/ui/<ns>.ts` is the entry, further files beside it (`i3cm/ui/**/*.ts`, also `.js`).
  `pack.mjs` translates each file on its own into an ES module (no bundling) under `ui/<ns>/` of the
  package, listed in `SHA256SUMS`; relative imports of `.ts` files become `.js`. `typecat … --ui-out`
  and `tools/bundle-modules.sh` do the same into `ui/modules/<ns>/`. The catalog names the entry
  (`"ui": "<ns>.js"` at the module; `GET /v1/modules` gives `ui` and the module's texts for active
  modules).
* **Loading:** the modules load in parallel, each once per session (a second need of a module
  waits for its load). For each module the frame first reads its template
  file and right after it imports `modules/<ns>/<entry>` if the module is active and has an entry
  (`ui` in `GET /v1/modules`, normally `<ns>.js`), also when the template file is missing or the
  module reports `"template": false`. If that fails, a visible
  message names the module above the tree (no silent fallback); the rest of the UI keeps working.
  A template file that could not be fetched (no answer, or an error status; a 404 only for a
  module that reports `"template": true`) is named there too and asked for again the next time
  the module is needed (a page of it, a re-check that brings a changed list of pages, an
  activation). A load
  still running when the session ends adds nothing to the next one.
* **Imports:** `"@i3cm/ui"` (import map of the frame) and the module's own files, nothing else.
  `@i3cm/ui` offers `el`, `svg`, `ApiError`, `I3cmElement`, `translator`/`parseFtl`, `wire`,
  `open`/`objectHref` (below), `toolPageTitle`, `pageHref`,
  `renderMarkdown`/`renderDescription`/`splitFrontMatter`, `fetchAll`/`loadBatches` (see below),
  the helpers for tool pages with the frame's editor, diagram and issue list (`packages`,
  `fromCheckApi`, `positionOf`, `modeOf`, `languageOf`, `referenceSnippet`; see "Components for
  tool pages") and
  `registerFileAction({ label, applies, run, module?, labelKey? })`: a button next to the files of an
  object where `applies({ id, name, api })` is (or resolves to) true; `run({ id, name, api, show })` may
  put an element into the file's preview area with `show`, which wires it like any module element
  (the module `office` opens files this way). With `module` the button appears only while that module
  is active in the tenant; `labelKey` names the button text in the module's texts (`label` is the
  English fallback);
  TypeScript declarations: `tools/typecat/ui-types/i3cm-ui.d.ts`. The frame's components
  (`<base-action>`, `<base-grid-view>`, `<base-code-editor>`, `<base-diagram>`, `<base-issue-list>`,
  Fluent) are used by their tags; the declarations type the last three for
  `document.createElement`. **Texts of the building blocks:** a building block of the frame
  (`<base-code-editor>`, `<base-diagram>`, `<base-issue-list>`, `<base-source-workbench>`,
  `<base-search-slot>`, `<base-version-history>`, `<base-object-form>`, …) that has no `t` of its
  own shows the frame's texts in the person's language, also where module code places it. The
  frame registers its translation once at start (`ui/lib/frame-texts.js`); outside the frame (unit
  tests, another host) a building block shows the English key. Module code sets `t` only to
  override those texts; a module's own `t` from its `.ftl` files lacks the frame's texts, so the
  block would fall back to English.
* **Checks** (`typecat check`, the studio, `POST /v1/catalog/check`; `pack` refuses): `ui.compile_error`
  (does not parse or type-check against the DOM and `@i3cm/ui`), `ui.tag_name` (a tag outside the
  namespace: tags start with `<ns>-` and are literal), `ui.import` (any other import).
* **What a component gets:** every custom element of a snippet or page (except `fluent-*` and `base-*`)
  gets, once it is in the document and defined, the properties `api` (the frame's authenticated fetch;
  errors are `ApiError` with `status`, `error_id`, `description`, `hint`, `params`), `context`
  (`{id, aspect, type, node, attrs}` of the object; `null` on pages; planned from 0.13: `object`
  and `instance` on pages, see [Contract of a page](#contract-of-a-page)), `lang` (the browser's language),
  `theme` (`"light"`/`"dark"`, set again on every switch; the document also gets the event
  `i3cm-theme`), `t(key, args)` (texts from the module's `.ftl` files, language with fallback to
  `en`; the module is the longest active namespace the tag starts with) and `catalog()` (the
  catalog, fetched once on request; a failed read is asked again by the next caller). Extending
  `I3cmElement` turns these into one `update()` call per change.
* **After a write** a component dispatches `i3cm-changed` (`this.changed()`); the frame shows the
  selected node again and reads again the tree entries that show it: its name and count in the
  entry above it, its own children, and every loaded entry without an object (views, groups,
  aspect roots), whose members may have changed. Writes within 300 ms read the tree once.
* **Opening an object:** `open(id)` from `@i3cm/ui` shows an object in the `_id` view (a calendar
  entry, a row of a page). Its address `#a=_id&n=o:<id>` (`objectHref(id)`, for links) is stable:
  it keeps working across kernel versions. Anything that is not an object id is refused
  (`TypeError`). Planned from 0.13: "Open object" leads to the frame's object page (`#o=<id>`,
  see [Object page](#object-page)), and the stable address keeps working: the frame will redirect
  it there (see [Start and the Inbox](#start-and-the-inbox)).
* **Pinned entries:** below a frozen object the tree shows the objects at its datum ends as nodes
  `p:<F>:<X>` (see [api.md](api.md#earlier-versions)). The frame treats them as any node the
  server sends: a leaf without children, files, tabs or functions, with the display name and
  attributes in the state when F was frozen. It does not mark them as pinned yet.
* **Addressing a page:** `pageHref(module, name = "main", { a, n, v } = {})` is the address of a
  page of a module, `#p=<module>/<name>`, followed by `&a=`, `&n=` and `&v=` for the values given,
  each encoded with `encodeURIComponent`. A module name starts with a letter and continues with
  letters, digits, `_` or `-` (as in `i3cm/module.ts`, see [tools.md](tools.md)); a page name is a
  lower-case letter followed by lower-case letters, digits or `-`. Anything else is refused
  (`TypeError`). The frame opens the pages the server lists for the caller (see
  [Pages](#pages)): `#p=<module>/main` is the same page as `#p=<module>`; an address of a page
  that is not listed shows "This page is not available.". An address opened as a link or typed
  in stays as given while it names the page shown, so the page can read `a`, `n` and `v` from
  `location.hash`; a page button sets the page's own address `#p=<module>/<name>`. Each change of
  the address (a `hashchange`, as from a link) opens the page again: its content is built anew
  and keeps no state of its own; the frame's own rewriting of the address (without a new history
  entry) does not. With `a` and `n` the page's components get the node as `context` (see
  "Addresses" under Pages). Example: `pageHref("tasks", "main", { a: "_id", n: "o:" + id })` is
  `#p=tasks/main&a=_id&n=o%3A<id>`; the frame reads it as it reads `n=o:<id>`.
* **Markdown:** `renderMarkdown(md, { wiki?, images?, t?, origin?, base? })` returns a sanitized
  `DocumentFragment` as the frame shows Markdown files (raw HTML as text, links and images checked
  before they get an address); `splitFrontMatter(md)` returns `{ front, body }` (the `---` block at
  the start, and the rest). `origin` and `base` are the page's origin and address against which
  links and images are resolved and classified (default: `location`); leave them out in module
  code. With `wiki: true`, `[[target|label]]`, `#link:` and relative links become links
  `#link:<target>`, which the module has to handle itself (the frame follows them only in its own
  Index view); without it they are shown as text. `t` translates the frame's note on links that are
  not opened ("This link is not opened here."); without it, or with a module's `t` that lacks that
  text, the note stays English. With `images: "text"`, every image is shown as its alternative
  text, so no image is requested when the fragment is added to the page; an image without
  alternative text leaves nothing, and any other value of `images` is an error. Without it, images
  on the page's own origin outside the API are shown. Example:
  `box.append(renderMarkdown(splitFrontMatter(md).body))`.
* **Descriptions of default views:** `renderDescription(md)` renders the `description` of a
  [default view](api.md#default-views) in the mode "description": paragraphs, lists, emphasis and
  code; links show their label, images their alternative text, tables their source, `[[target]]`
  stays text. The kernel has masked the attribute values in it, so only the module's message
  carries mark-up. The entry's `icon` is an address of `GET /v1/ui/modules/{path}` (no token).
  Never insert the SVG into the page: show it as a CSS mask in the colour of the text, so that it
  takes the page's colour as `currentColor` would (an `<img>` would draw it black), for example a
  `span` of 1em by 1em with `background-color: currentColor` and `mask` (and `-webkit-mask`) set to
  `url(<icon>) center / contain no-repeat`. The frame's search hits and pages show icons this way
  (the check of the address and the CSS value: `iconPath` and `iconCss` in `ui/lib/icons.js`); its
  tree and lists do not use the default views yet.
* **Fields of default views:** every entry carries `fields`, a list of `{key, label, value}` in
  plain text (the sender's name, a count; `[]` without a view provider), and `provider` with its
  `state` (`null` without one). Show the fields as text below the description, in the order
  given and never as HTML or Markdown:
  `el("dl", {}, ...entry.fields.flatMap((f) => [el("dt", {}, f.label), el("dd", {}, f.value)]))`.
  With `state` `failed`, `timeout` or `skipped` the entry is the declared view without fields; a
  frame may mark it quietly, but it must not hide the entry. `cached: true` needs no display;
  `provider.error` and `provider.moduleError` are for logs and tooltips, not for the user. A long
  list may be asked first with `views=declared` and then again in full.
* **Long lists:** `fetchAll(api, path, { pageSize = 1000, maxPages = 5 } = {})` resolves to
  `{ items, truncated }`. It is for list routes paged with `offset` and `limit`: the lists of a
  type (`GET /v1/types/{type}/objects`) and of a reference end
  (`GET /v1/objects/{id}/ends/{end}`). The objects of a room (`GET /v1/rooms/{id}/objects`) are not
  supported until the server names the next page there: it leaves out unreadable objects after
  paging, so a short page is not the end. Nor is it for routes paged by key: the versions of an
  object (there `I3cm-Next` is a version for `after=`) and lists with `after=` or `where=`. A path
  to `/versions`, or with `after=`, `where=`, `offset=` or `limit=` in it, is refused (`TypeError`). `pageSize` is 1 to 1000, the server's
  largest page (else `TypeError`). It reads page by page (`offset` and `limit` appended with `?`
  or `&`, whichever the path needs) and stops at a page shorter than `pageSize` or after
  `maxPages` pages. Where the server sends `I3cm-Next`, its value is the offset of the next page,
  also after a short page, and its absence ends the list. `truncated` is true when rows were left
  unread: after `maxPages` pages the last one was full or the server named a next page. Errors of
  `api` (`ApiError`) are passed on. Offset paging can repeat or skip rows when the list changes
  while it is read. Example:
  `const { items, truncated } = await fetchAll(this.api, "/v1/types/ns%3ATask/objects?attr=due");`
* **Children of a node:** `GET /v1/aspects/{aspect}/children` is paged by key, and `fetchAll` is
  not for it. Read the next page with `after=<I3cm-Next>`, the value of the header passed back
  unchanged (encoded as a query value): it is opaque, for the files of an object it looks like
  `<node>#<k>`, so never build it from the rows. The header is absent at the end of the listing.
  The server leaves out objects the caller cannot read after paging, so a short or even empty page
  is not the end: go on while `I3cm-Next` is sent. Once a page of a listing carried the header,
  the listing is paged by key: a page without it is its end, also when it is full. A server that
  never sends the header ends the list with a page shorter than `limit`; after a full page go on
  with `offset=` the number of rows read so far. Do not build an `after` from the rows for such a
  server: it may not take `after` in every view, and the files of an object all carry the node of
  the object. With `I3cm-Next`, `offset` only still works for short lists. Stop when the same
  cursor comes twice, and cap the pages one user action reads. The frame reads the header from
  its own origin; with an `apiBase` on another origin the server has to expose it
  (`Access-Control-Expose-Headers: I3cm-Next`), or the frame cannot see it and pages by offset.
* **Many objects:** `loadBatches(api, ids, { size = 200, signal } = {})` resolves to the objects with the
  given object ids (UUIDs), read with `POST /v1/objects/batch` (`{ "ids": [...] }`) in batches of
  `size`, 1 to 200 (the server's limit; else `TypeError`): the `objects` of the answers, in the
  order of the ids. Ids are compared in lower case: an id given twice is read once, at its first
  place. Ids that do not exist
  or that the caller cannot read (`missing`) are left out; no ids, no request. `signal` (an
  `AbortSignal`) goes with every request, so an abort ends the reading. Example:
  `const objects = await loadBatches(this.api, items.map((s) => s.id));`
* **Same API, same rights:** module code talks to the server only through `api`; the server checks
  every order: logic in the client never has the last word.
* **Content Security Policy:** the page runs under `script-src 'self'` plus the hash of its import map
  (`deploy/ui/nginx.conf`, kept together by `ui/test/csp.test.mjs`): no inline scripts, no `eval`, in
  the frame and in module code. A module that needs a further library ships it as its own file.
  `default-src`, `connect-src` and `base-uri` are `'self'` and `object-src` is `'none'`: code in the
  page talks only to its own origin, and `api(path)` accepts only paths with one leading `/` (no
  `//host`, no scheme, no tab or line break; the token never goes to another host). `frame-src` and
  `form-action` allow the page's origin and the configured online office (`I3CM_OFFICE_ORIGIN`),
  `frame-src` also `blob:` (PDF preview) and the origins the operator lists in `I3CM_FRAME_ORIGINS`
  (a module page that frames an app on another origin needs it there, otherwise the browser blocks
  the frame and reports a `frame-src` violation in the console; see
  [configuration.md](../operator/configuration.md)); `img-src` allows `data:` and `blob:`; inline
  styles are allowed (`style-src 'unsafe-inline'`). The frame may be framed by its own origin only
  (`frame-ancestors 'self'`), the operator page by none.

```ts
// i3cm/ui/test.ts
import { I3cmElement, el } from "@i3cm/ui";
class Hello extends I3cmElement {
  override update(): void {
    this.replaceChildren(el("span", {}, this.t("test-hello", { name: String(this.context?.attrs?.label ?? "") })));
  }
}
customElements.define("test-hello", Hello);
```

```html
<!-- i3cm/ui/test.html -->
<template data-aspect="greetings" data-type="test:Greeting"><test-hello></test-hello></template>
```

**Tests** run with `node --test` without a browser: `ui/lib/testing.js` has `installDom()` (just enough
DOM for `I3cmElement`, with `document.activeElement` that `focus()` sets and that falls back to
`document.body` when the focused element is rendered away), `fakeApi(routes)` (answers like the frame's `api`, `ApiError` for errors, records
`calls`) and `settle()`; `ui/test/component.test.mjs` is the pattern. The module `tasks` (repository
`i3cm-org/i3cm-tasks`, its sources in `src/` of the package) shows sources, template and texts.

**Versioned writes in the browser:** `ui/lib/client.js` (`client.d.ts`) reads objects with their version,
returns a conflict as a result (`{saved}` or `{conflict}` with the current state, `null` when it
cannot be read: test with `"conflict" in r`), offers `throwOnConflict`, `retry` and locks with full
or partial release. `save(obj, {"ns:Type": {attr: value}})` sends an order (`POST /v1/orders` with
`expectVersions` and an `Idempotency-Key`), so the module hooks run, and reads the object again.

## Components of the frame

* `<base-list-view>`: items with icon, display name and a secondary line, paged with
  "Load more", selectable by mouse and keyboard (arrows, Home, End, Enter), fires `open` (detail:
  the item). Set `source = async (offset, limit) => items` (an item is
  `{displayName, secondary?, badge?, icon?}`, `icon` one of `node`, `object`, `file`; an item that
  carries `seat`, a seat group, shows the icon of a seat); setting it
  loads the first page; "Load more" is offered while a page is full. A list paged by key answers
  `{ items, next }` instead: `next` comes back as the third argument
  (`source(offset, limit, next)`, null for the first page) and "Load more" is offered while it is
  not null, also after a short page. An answer that comes after the list was loaded again or got
  a new `source` is dropped; before a `source` is set the list shows nothing. While a page loads
  the list is `aria-busy`; after "Load more" the focus moves to the first row added, else to the
  new "Load more", unless it was moved elsewhere meanwhile. `pageSize` (50) is read for each page;
  the attribute `label` is the accessible name. `filter` (a predicate over the loaded items, null
  for all) hides the rows it rejects without asking the server, also those "Load more" adds;
  `loaded` is every item loaded so far; a page added under a filter fires `filtered` (detail:
  `{n, loaded}`).
* `<base-action>`: a button that runs an operation of a module (see Actions).
* `<base-grid-view>`: columns, server-side paging (25 rows, "Previous" and "Next") and sorting by
  clicking a column header (ascending, descending), fires `open` for a row. It **always** offers
  "Download as XLSX" and "Download as CSV"; the export contains **all** rows and is made by the
  server (`GET /v1/aspects/{aspect}/tab?…&format=xlsx|csv`), so agents get the same through the
  API. Set `columns` (the header texts), `exporter = async (format) => void` and, last,
  `source = async ({offset, limit, sort, desc}) => ({rows, total})` (a row has `cells`, else its
  `displayName` is shown). `filter` (a predicate over the rows of the page shown, null for all)
  shows only the rows it keeps, without asking the server; paging and the download still cover
  every row. `loaded` is the rows of the page shown; a page shown under a filter fires `filtered`
  (detail: `{n, loaded}`).

### Features of the server

What the server offers it names in `features` of `GET /v1/version` (no token needed). The frame
has one reader for them, `ui/lib/features.js` (`serverFeatures` and `hasFeature` are also
exported from `@i3cm/ui`; `forgetFeatures` is the frame's own); every part that
depends on a feature asks there: the [search slot](#the-search-slot) (`list-search`),
[`<base-folder>`](#building-blocks) (`folders`, `seats`), the [seats of a room](#seats-of-a-room)
and [My settings](#my-settings-and-my-seats) (`seats`), the
[write protection of rooms](#write-protection-of-rooms) with its lock marks (`room-protect`), and
the [module console](#module-console) in both modes (`room-kinds`, `seats`; for the dry run of an
installation `install-dry-run`). The feature `object-protected-by` is not asked for: the
[line of a write-protected object](#objects-write-protected-by-a-room) goes by the field
`protectedBy` of the object's answer alone, which a server without the feature does not send.

* `serverFeatures(api)` resolves to a Set of names. `api` is the frame's `api(path, init)` or a
  fetch-like function such as the operator page's (an answer that is not ok counts as an error
  answer, an `ApiError`). The version is read once, without retry, and cut off after 10 seconds
  (`FEATURES_TIMEOUT`, through `AbortSignal.timeout` where the browser has it); callers that ask
  at the same time share the read, so one that joins a read already running waits only for the
  time it has left. Callers that wait for the answer before acting (the address of My settings,
  "Install" in the module console) therefore ask exactly once more after a failed read: at most
  20 seconds in all.
* A **successful answer is kept per `api` for the session**: nothing asks again, also not when a
  feature is missing. The frame ends the session at sign-out and after a 401 with
  `forgetFeatures(api)` (and forgets the answer of `listSearch` with `forgetListSearch(api)`), so
  the next sign-in (perhaps after an update of the server) reads the features anew; the operator page keeps its answer while it is open. A **failed read** (no answer, the timeout, an error answer, a body that is
  not JSON) **rejects with its error and is not kept**: the next caller reads again. A caller can
  thus tell "the server lacks the feature" from "the server could not be asked" and decides what
  that means for it, failing closed where it must.
* `hasFeature(api, name)` resolves to a boolean; a failed read is `false` (and asked again next
  time). `featuresOf(version)` gives the names of a version answer (strings only, `[]` without a
  list); `ui/lib/modules.js` re-exports it. Without an `api` function nothing is asked and the
  answer is empty.

What each caller does with a failure: the search slot then probes the lists (see there); the
seats of a room, My seats and the write protection of rooms show nothing, as without the feature;
My settings asks again when the person menu opens or its address is used (the address once more
right away); `<base-folder>` shows the failure with "Try again"; the module console shows what it
shows on a server without the features and reads them again at the next load or before an
installation. Tested in `ui/test/features.test.mjs`.

### Module console

`<base-module-console>` (`ui/components/module-console.js`) lists the modules of the tenant and
activates them. The frame opens it as its page **Modules** (`#p=_/modules`, under
**Administration**; see [Pages](#pages)), in the place of the detail pane. Installing further
modules from the registry is not in the frame yet (planned, see
[Pages by level](#pages-by-level)): the console links to the operator page (below), where the
same component runs with `mode="operator"`.

Planned from 0.12.x: the console also shows links to a module's administration views,
documentation and changelog, and every person gets a page of their own with the modules they see
(see [The two pages Modules](#the-two-pages-modules)). From 0.13 the console stands in the
administration tree. It keeps activating modules; there is no deactivation.

* **Who sees the page:** tenant administrators: the server lists it for them
  (`GET /v1/ui/pages`), and the frame offers what is listed. This only decides whether the page
  is offered. The activation itself needs the `grant` right at the root room, and the server
  decides that.
* **Module list:** from `GET /v1/modules`, with the columns Module, Version, State, Kind
  (mandatory, mandatory in development tenants, development only, with code), Requires and Action
  ("Activate…" for a module that is loaded and not active).
  * **Version:** the version this server loaded ("—" if the module names none), "(bundled)" when
    `bundled` is set, and the `sha256` of the package as tooltip. When `latest` names another
    version, or the same version with another `sha256` (only when both packages carry one), a
    line below says "{version} installed, in force after the next start".
  * **State:** active, not active, or "not loaded" for a module with `"loaded": false`. Such a
    module shows the description of its `loadError` (the `error_id` if there is none) and the
    hint, or the `loadError` itself when it is plain text, and has no "Activate…" button.
  * **Stale:** when a module carries `stale`, a note above the list shows its description and
    hint (this server runs an older module state than another one started later).
  * **Last sync:** when a module carries `lastSync: {at, report}` (the report of its last module
    sync in this tenant), a line below its name gives the time in the page's language and counts
    the withdrawals and the notices (changes and warnings); "Last sync: nothing to report" when
    there are none. It opens to the report, shown as described under
    [Reports of a sync](#reports-of-a-sync), and stays open when the list is drawn again. Without
    `lastSync`, or with a `lastSync` of another form, there is no line.
* **Preview of an activation:** per module that will be activated, the rooms, the profiles with
  their includes, the carriers with their profiles, the types that imprint themselves on existing
  objects, and every right of the module's profiles. Rights are marked as the server judges
  them: **beyond** the module (`"red"` as `color` in the data) for a plus right outside the
  module's own rooms (the root room or a room of another module) or on types of other modules or
  `*`, **within** it (`"green"`) otherwise; minus and block rights are always within (only
  kernels and module states that still carry them have such rights). A right beyond the module is
  shown as a note, not as an error: its row (class `mc-note`) has a pale yellow background, no
  red, and the mark "◆ beyond" (the symbol, from the same block as "●" so that common fonts have it, hidden from screen readers) with its reasons as text.
  Notes are hints for the administrator, who decides whether to activate; they never block.
  What blocks is listed below (a refusal of the server, a missing or cyclic requirement); red in
  the console is kept for such errors. Development-only modules are named in the
  preview; the server refuses them outside a development tenant (`module.development_only`).
* **Columns sign and condition:** shown only when at least one row of the table carries `-` or
  `block` as its sign or a condition (`when`). A plus sign, and no sign (rows only the server
  lists, shown as "—"), do not count. With a kernel and module states without minus rights, block
  rights and conditions the columns do not appear; there is no switch for them.
* **Room kinds and seats** (only on a server that names the feature `room-kinds` or `seats` in
  `GET /v1/version`; the console reads the features when it loads, through the
  [features reader](#features-of-the-server), which keeps a good answer and asks again after a
  failed one; until they are read the console shows what it shows on a server without them, and a
  preview made before they arrived is made again): per room kind of the module
  (`roomKinds` of the module in `GET /v1/catalog`) its title in the page's language, "This room
  kind is no longer used." for a retired kind, and a table of its seats with their profiles, how
  they are filled (`fill`: "directly or by an operation of the module" for `grant`, "only by an
  operation of the module" for `operation`, with the operation's name) and "at most one holder"
  for `single` ("several holders" otherwise). A fixed room of the module that carries a kind
  (`{path, kind}`) is listed as "path (kind)". On such a server the rights of the preview also
  change:
  * the rights of a profile at a seat (or of a profile of the module it includes) that name no
    room act at the room of the seat (a profile also assigned by hand is judged as at the seat,
    which errs on the safe side); the Room column says "room of the seat". Rights of such
    profiles are beyond the module on `*`, on types of other modules and for the reserved kinds
    `grant`, `place` and `remove`. A right of a seat profile that does name a room (the kernel refuses such
    profiles) is judged by that room;
  * a right of any other profile that names no room has no fixed room: it acts only where its
    profile is assigned. The Room column says "where the profile is assigned", and the right is not
    beyond the module for its room;
  * a right of the kinds `place`, `remove`, `delete` or `freeze` without types is a right in the
    whole room: the Types column says "in the whole room, every object" (for `place`, which needs
    reading the object: "in the whole room, every readable object"), and the right is beyond the
    module with the reason `rights.room_art_broad`;
  * `write` on `base:Folder` in a profile of people is beyond the module with the reason
    `rights.folder_broad`
    (it reaches every folder in the room, also folders of other folder types). A profile only
    the module's carriers hold, and that stands at no seat, counts as no profile of people;
  * a right without a sign counts as a plus right.

  The mark comes from the server's dry run; the computation in the browser follows it, with one
  exception. A row the dry run marks as beyond the module that names its own reasons (`reasons`,
  or `reason`) shows those; reasons the console does not know are shown as the server names
  them. The exception: the reasons `reserved-art`, `rights.room_art_broad` and
  `rights.folder_broad` are judged only in the browser for now. A row marked for one of them
  keeps its note when the dry run answers it as within the module, and then shows only those
  reasons; a row the dry run marks as beyond shows them beside its own. An answer of the
  activation that gives a row only the browser kept marked as within the module is no
  difference; a row the dry run answered as beyond and the activation as within is one. Without
  the features the console asks nothing more and shows the preview as before.
* **Notes beyond the rights:** the preview also marks with a note what reaches beyond the module
  without being a right in the server's answer: a profile with `guardian: true` (may do
  everything), an included profile of another module, and a profile of another module given to
  one of the module's carriers. Neither the dry run nor the answer of the activation lists
  these, so they stay as the catalog gives them and are not compared with the answer.
* **Notes are hints, nothing is accepted:** when a step has a right marked with a note, a line
  above the buttons says "Rights marked "beyond" reach further than the module's own rooms or
  types, or act broadly in a room: the reason is in the row. Activate the module only if you
  trust it with them."; "Activate" names it with `aria-describedby`. There is no checkbox and nothing
  to accept: the administrator decides by pressing "Activate" or "Cancel". "Activate" is
  disabled only while a check runs, while an activation runs, and when the activation is
  blocked (a required module that is missing, a cycle, a module the catalog does not describe,
  a refused dry run).
* **Required modules:** inactive modules the chosen one requires are activated first, in
  dependency order, each with its own preview; the chosen module comes last. A required module
  that is not installed, a cycle (named with its members only) or a module the catalog does not
  describe blocks the activation. The chain stops at the first refusal; what was activated before
  it stays active. A step the server answers with `module.active` counts as done ("was active
  already") and the chain goes on.
* **Catalog first, then the server's dry run:** the preview is shown at once, computed in the
  browser from `GET /v1/catalog`. Dry runs (here and before each step, below) are only asked
  for when `base` in `GET /v1/modules` reports version 0.11.1-c1 or later (`dryRuns`; the
  earlier pre-releases of 0.11.1 do not know them, a `base` without a version counts as older): an
  older server would take a dry run for an activation, so there the console shows the catalog
  preview only, and each step says "Preview from the catalog only: this server cannot check an
  activation in advance." For every step whose required modules are all active already, the
  console then asks the server for a dry run
  (`POST /v1/modules/{name}/activate?dry_run=true`), one step after the other, and says per step
  where its rights come from ("Checked by the server in a dry run: …" or "Preview from the
  catalog: …"). In the preview the later steps of a chain keep the catalog preview: the server
  cannot check a module before the modules it requires are active. No dry run is asked for when
  a required module is not installed or the modules form a cycle. "Activate" is disabled while a
  check runs.
* **Rights after a dry run** (`mergeRights`): rows are matched by profile, rights, types and
  room; a room the server names as `""` counts as none (a seat profile's right at the room of
  the seat), so it matches the catalog's row and keeps its reasons. A row the server lists takes the server's mark; sign and the reasons of a
  row beyond the module stay from the catalog, because the answer does not carry them. A row the
  server marks as beyond for which the catalog gives no reason gets the reason "the server marks
  it as beyond the module". A row only the server lists is added (its sign shown as "—", and the
  reason above if it is beyond the module); a row the server does not list is left out (the
  notes beyond the rights stay as they are). If the dry run reports existing objects
  that would receive imprinted types (`imprinted`), their number is shown. The server does not
  run the module's `activate` hooks in a dry run, so a hook that would refuse is not seen in it.
* **Refused dry run:** if the server refuses the dry run, the step shows the server's error
  (with its hint) and "Activate" stays disabled; no step of the chain is sent, and the remaining
  steps are not checked (they keep the catalog preview).
* **Dry run answered as an activation:** an ok answer without `"dry_run": true`, or one that
  cannot be read, means the server may have activated the module. The prepared activation is
  dropped with a message to reload the page before activating, and the step is reported as a
  result: "{name} may be active" ("The server answered a dry run as an activation: the module
  may be active now."), with the rights of the answer, if it carries any, compared with what was
  shown. `activated` is fired and the list is read again; the module is not marked active before
  the server's list says so.
* **Checked again before each step:** right before a step is activated, the console asks the
  server for a dry run of it again and merges the rights as above. So the later steps of a
  chain, catalog-only in the preview, are checked by the server before they are activated. The
  answer of the activation is compared with the rights shown when "Activate" was clicked, so a
  right only this check brings is reported in the result as a difference. Rights beyond the
  module that were not shown before do not stop the chain. A check answered with `module.active` counts the step as done ("was active
  already"); only a refused check stops the chain, like a refused activation. A check answered as an
  activation (see above) stops the chain with the message to reload the page; the result lists
  the step as "{name} may be active", not as "not activated".
* **Refusals at the action:** an error of the activation (or of its dry run) is shown in the
  panel of the prepared activation or of its result, with the server's text and hint, not only
  at the top of the page. An error whose id is in a namespace the server uses for its own errors
  (`lock`, `seat`, `module`, `folder`, `events`, `backup` and the like) is shown as it comes, like
  `lock.held`, also when it names a module in `params.module` (the server does so when it refuses
  an activation). Any other error that names its module in `params.module` is introduced as
  "Refused by module {module}:"; failing that, an error whose id is in the namespace of an
  installed module other than `base` (`projects.…`, for example from a hook of that module:
  `place`, `remove`, `seat`) is introduced the same way. Both are approximations: the list of the
  server's namespaces (`KERNEL_ERROR_NAMESPACES` in `ui/lib/modules.js`) is taken from the server's
  table of hints and can lag behind it, and a module named like one of them is not recognised by
  its namespace. The preview of an activation still names no hooks (see Known limits).
* **While an activation runs:** "Cancel" is disabled and `cancel()` is ignored, because what the
  server did counts; `prepare()` is ignored as well.
* **Wide rights tables:** every rights table (preview and result) scrolls sideways in a region
  of its own (`.rs-scroll`, focusable, named "Rights of {module}: table, scrolls sideways"), and
  the reason under "beyond" wraps, so on a narrow screen Profile and Room stay reachable.
* **Answer of the activation:** the answer of `POST /v1/modules/{name}/activate` is
  authoritative: the console shows the transaction, rooms, carriers, the number of objects that
  received imprinted types and the rights the server granted, and compares these rights with the
  merged rows of the dry run made right before the step (the catalog preview on a server
  without dry runs). The granted rights are listed in the catalog's order with its room marks
  ("room of the seat", "where the profile is assigned"); a right without a room only the server
  lists is marked by its profile (at no seat in the catalog: where it is assigned; otherwise, or
  unknown: the room of the seat). Differences are shown (a right only on the server, only in the preview, or
  marked differently: within the module on one side, beyond it on the other) in a block set off by a bar in the brand colour
  (`mc-diff`, inside the result's live region), not as an error; a different mark reads
  "beyond → within" or the other way round. An ok answer that cannot be read
  counts as done as well, and the console says so; there is then nothing to compare. After an
  activation the focus moves to the result. New views appear after reloading the
  page.

Properties: `api` (the frame's authenticated fetch; not used in operator mode), `operatorApi`
(only in operator mode, set by the operator page) and `t` (texts; the English text is the key).
Events, both bubbling: `activated` (detail: an array with one server answer per activated module,
each with the `differences` to the preview; after a partial chain it holds the modules that
succeeded; for a step that was active already or whose answer could not be read the entry is a
stub with `already` or `unreadable` set, no rights and empty `differences`; a step whose dry
run was answered as an activation is listed too, as that answer with `notDry` set, and in the
preview the event is fired for it alone) and `installed`
(detail: the server's answer). The German texts of the console are in `ui/lib/texts-de.js`
(`CONSOLE_DE`), shared by the frame and the operator page.

**Operator page.** The operator page (`ui/operator.html`, `ui/operator.js`) is a page of its
own for installing modules. It has no tenant sign-in and loads no module templates and no module
code, so code of modules never shares a page with the operator secret. That matters because the
secret is valid for the whole instance and also opens the other operator endpoints.

* **What it shows:** `<base-module-console mode="operator">`, which renders only the registry
  part and talks to the operator surface (`GET /v1/operator/registry`,
  `POST /v1/operator/modules/install`). The console is not declared in `operator.html`:
  `operator.js` mounts it after `config.json` is read, with its texts and fetch in place.
* **No frame, no opener:** code of the frame shares the origin and could script an operator page
  it embeds or opens. `operator.js` therefore refuses to mount the console when the page runs
  inside a frame (`window.top !== window`) or was opened by another window (`window.opener`), and
  shows a note to open the page directly in its own tab. `deploy/ui/nginx.conf` sends
  `frame-ancestors 'none'` for `/operator.html` (a policy of its own, otherwise like the
  frame's). The link in the console opens the page in a new tab with `rel="noopener"`, so it has
  no opener.
* **What this does not cover:** the page guards against code of the frame scripting it, not
  against a browser extension or other code that runs in every page of the origin.
* **`operatorApi`:** `(path, init) => Response`, set by `operator.js`: a fetch to
  `config.apiBase` plus the path with `credentials: "omit"`, no tenant token and only
  `Accept-Language` plus the caller's headers. The page runs under the same content security
  policy as the frame (`connect-src 'self'`), so this is always the page's own origin.
* **The secret:** kept only in the component's memory (not in `sessionStorage`, gone with the
  page or with "Forget the secret") and sent as `Authorization: Bearer …`. A 401 forgets it, so
  the form asks again. The field is an `<input type="password">` with
  `autocomplete="new-password"`; a password manager may still offer to save the secret, and the
  page cannot prevent that.
* **Prerequisites:** installing works only if the operator enabled the operator surface and a
  registry (`I3CM_OPERATOR_TOKEN`, a modules directory, `I3CM_REGISTRY`; see
  [api.md](api.md#operator-surface) and the
  [operator configuration](../operator/configuration.md)); otherwise the server's error is shown
  (for example `operator.no_registry`).
* **Registry table:** per module its required modules, the signing key (`key` of the registry
  entry, shortened) or "trusted keys of the instance" when the entry names none, and a version to
  choose (the newest by default). The "Installed" column shows "—", because no tenant is signed
  in and the page cannot ask `GET /v1/modules`; after an installation it shows "after the next
  start". The button then always reads "Install".
* **Installing:** a confirmation is asked first, and warnings of the install answer are shown. An
  installation takes effect after the next start of the server; the module is then activated per
  tenant.
* **Features:** `operator.js` mounts the console first, then reads `GET /v1/version` through the
  [features reader](#features-of-the-server) (no secret, at most 10 seconds) and passes the
  features on (`features`). While they are unknown, the console asks the same reader before an
  installation. A read still running is shared, with only the time it has left: "Install" clicked
  9 seconds into a hanging read would give up after one more second. So after a failed read the
  console asks exactly once more, now a read of its own of at most 10 seconds; the wait before the
  question is at most 20 seconds in all. Without an `operatorApi` (or `api` in tenant mode) the
  console asks nothing and the features stay unknown (`null`). On a server that names neither `room-kinds`
  nor `seats`, and when `GET /v1/version` cannot be read, installing asks the plain confirmation
  as above and there is no sync view; nothing below is asked. Setting the features does not draw
  the page again (that would empty a secret being typed); the next drawing shows what they
  enable. A second click on "Install" while the first one is still being asked about does
  nothing.
* **Withdrawals before installing:** on a server with room kinds or seats, "Install" opens a
  panel before installing. Only when the server also names the feature `install-dry-run` in
  `GET /v1/version` (the constant `INSTALL_DRY_RUN`) does it first ask the server for a dry run of
  the installation for every tenant (`POST /v1/operator/modules/install?dry_run=true` with the
  operator secret and the same body, `{"name", "version"}`). Without that feature no dry run is
  sent at all: the panel is the plain confirmation (Install, Cancel) with the note "This server
  cannot preview the withdrawals of an installation yet: they are in the report after the
  start.". An answer `{"dry_run": true, "module", "version", "tenants": [{"tenant",
  "name", "report"}]}` is shown in a panel: the withdrawals of all tenants first, each named with
  its tenant, then per tenant its changes and warnings (see
  [Reports of a sync](#reports-of-a-sync)); a tenant whose report cannot be read says so, and
  above the withdrawals a line names those tenants: "The update may withdraw something where a
  tenant's report could not be read: {tenants}". The withdrawals stand under the heading
  "Withdrawals", set off by a bar in the brand colour, not in the colour of errors: like the notes
  of an activation they are hints, here for the operator, who decides whether to install. There
  is no checkbox and nothing to accept: "Install" is enabled once the dry run has answered
  (disabled only while it is checked and while an installation runs). Nothing is
  installed before "Install"; "Cancel" drops the panel and puts the focus back on the module's
  button. The panel says "Withdrawals only in the report after the start" when the server does
  not offer the dry run (404, 405), refuses it for this route only (401 other than
  `operator.denied`, 403), or answers in another form; a server that refuses it as not offered
  yet (`install.dry_run_unsupported`) gets the note "This server cannot preview the withdrawals
  of an installation yet: they are in the report after the start." instead, without an error;
  the panel then asks as a plain confirmation. Any other error is shown in the panel with its
  hint. In all these cases installing stays possible and the secret is kept. Only
  `operator.denied` forgets the secret, and then nothing else happens. An ok answer without
  `"dry_run": true` that names `installed` comes from a server that installed instead of checking:
  the panel closes (the installation is reported also when the panel was cancelled meanwhile), and the page reports the installation as after "Install" (with the note that
  the server did not answer with a dry run, the module listed as "after the next start", and the
  event `installed`). A dry run still running when the panel is cancelled, replaced by another
  one or the secret is forgotten is dropped; while an installation runs, "Install" does nothing.
* **Module sync of tenants** (only on a server with room kinds or seats): "Show sync state" reads
  `GET /v1/operator/modules/sync` (background pass done, running and queued syncs, a stale state,
  the tenants whose sync fails). "Sync this tenant" repeats the sync of the tenant named in the
  field (kept when the page is drawn again); "Sync all tenants…" asks first and then repeats it
  for all tenants (`POST /v1/operator/modules/sync`, without a body). "Show result" reads the job
  (`GET /v1/operator/modules/sync/{job}`): its status, the error of a failed job, and per tenant
  its changes, warnings, `frozenSkipped` and `requiresUnmet`, and the modules that failed, each
  as its error with text and hint, introduced by `params.module`. A tenant with a `report` (see
  below) shows that instead; the withdrawals of all tenants come first as a group of their own.
  One of these actions runs at a time (the buttons are disabled meanwhile), and an answer for a
  job that is no longer the last one is dropped. A refused secret is said where the secret is
  asked for. These calls answer for the container that receives them.

The logic without DOM is in `ui/lib/modules.js`: `rightsPreview(catalog, name)` (rights with
colour and reasons, the entries beyond the rights marked `extra`), `activationPlan(catalog, name)`
(rooms, profiles, carriers, imprinting types), `activationOrder(modules, name)`
(`{order, missing, cycle}`), `compareRights(preview, answered)` (ignores `extra` entries),
`mergeRights(preview, answered)` (the preview's rows as a dry run answered them, each with
`source`: "server" or "catalog"), `versionOf(module)` (`{version, sha256, bundled, pending}`),
`registryView(registry, installed)` and `compareVersions(a, b)` (SemVer: a release sorts above
its prerelease, build metadata does not count). For room kinds and reports:
`rightsPreview(catalog, name, {rooms})` (with `rooms`, the rules for seats and room rights above),
`showsConditions(rows)` (whether the columns sign and condition are needed),
`seatProfiles(module)`, `titleOf(title, lang)`, `normalizeReport(report)` (the fixed form, or
null), `reportEmpty(report)`, `groupById(items)` (`{id, known, items}` in the order above),
`dryRunView(answer)` (the operator's dry run, or null for another form), `withdrawalsOf(tenants)`,
`syncResultView(result)`, `paramLines(params)`, `lastSyncOf(module)` (`{at, report}` or null),
`moduleOfError(error, modules)`, `featuresOf(version)` (from `ui/lib/features.js`) and
`roomFeatures(features)`; `serverFeatures(api)` is in `ui/lib/features.js` (see
[Features of the server](#features-of-the-server)). `ui/test/modules.test.mjs` and
`ui/test/modules-rooms.test.mjs` test these and the component itself with `fakeApi`; `ui/test/operator-page.test.mjs` checks that `operator.html` has
no inline script, that `operator.js` imports no module code and refuses frames and openers, and
that `deploy/ui/nginx.conf` has the policy for `/operator.html` with `frame-ancestors 'none'`.

Known limits: a server before 0.11.1-c1 is not asked for dry runs at all, a dry run does not run
`activate` hooks, and in the preview the later steps of a chain are read from the catalog only
(the server checks them right before they are activated, when the steps before them are active
already), so the preview is not a promise; what counts is the answer of the activation, which
is why the two are compared. The operator page has no tenant session and cannot ask
`GET /v1/modules`, so its registry table cannot say which version is installed or whether an
update is available.

#### Reports of a sync

The dry run of an installation (per tenant), the result of a sync (per tenant, `tenants[].report`)
and `lastSync` carry a report of a fixed form: `{"changes": [...], "withdraws": [{"id",
"params"}], "warnings": [...]}`. The **withdrawals** are the list `withdraws` (their ids:
`seats.removed`, `seats.profile_removed`, `profiles.retired`, `rooms.retired`,
`rooms.retire_not_empty`, `carriers.retired`, `block_removed`, `block_held`); they are shown
first, under a heading of their own, then the changes and the warnings. An item is a text, or an
entry with `id` and `params` (and `description` and `hint` where the server gives them), shown
with its id, its tenant where several tenants are shown together, the text and hint, and its
`params` as a list (`key: value`). In each list, entries are grouped by id: known ids in the order
`seats.removed`, `seats.profile_removed`, `seats.single_violated`, `profiles.retired`,
`rooms.retired`, `rooms.retire_not_empty`, `carriers.retired`, `block_removed`, `block_held`,
`folders.compartment_added`, `folders.compartment_released`, `types.supertype_added`; other ids
after them as the server names them, in the order they came; texts last. A report of another form
is not read. The server gives such reports from the feature `install-dry-run` on, in its dry runs
of an installation and in the tenants of a sync job; of the withdrawals it names
`profiles.retired` and `block_removed`, of the changes `types.supertype_added` (see
[Installing modules](../operator/tenants-and-modules.md#installing-modules)).

### Version history

`<base-version-history>` (`ui/components/version-history.js`) shows the versions of one object,
the object as it was at a version, and the differences between two versions. The frame puts it
into the **Versions** tab of every object (see Layout). It needs the right `history` on the
object; without it the server answers `rights.denied` and the tab shows that error with its hint.

* **List:** read only from `GET /v1/objects/{id}/versions?newest=true`, newest first: version, time
  (in the browser's language), account and what changed. The server lists every version the
  object had, so the newest entry is the current state and is marked "current"; the object
  itself is not read for the list. Versions are numbers of the tenant's sequence, not counters
  per object, so the numbers of one object are not consecutive (see
  [api.md](api.md#versions-and-conflicts)).
* **Changed:** the column shows the `kinds` of the version as words, separated by commas:
  `created` "created", `state` "deleted or restored", `frozen` "frozen" (the version that froze the
  object), `attributes` "attributes", `type` "types",
  `content` "content", `text` "texts", `reference` "references", `hidden` "not visible to you",
  `seat` "seat changed" (a field derived from seats followed a change of the holders), `part`
  "a part changed" (nothing of the object itself changed) and `migration` "changed by the system".
  `state` beside `created` (the first version) is not shown: nothing was deleted or restored there.
  A kind the component does not know is shown as text, as the server names it. A version whose
  changes the caller may not read (`{"version", "at", "kinds": ["hidden"]}`) comes without
  account and shows "—" there.
* **Paging:** the first request reads the server's first page (no `limit`, so up to 1000
  versions), of which `pageSize` rows are shown. "Load more" first shows `pageSize` more rows of
  what was read; when all of it is shown and the server named a next page (header `I3cm-Next`),
  it reads that page with `after=<I3cm-Next>`, appends it and shows `pageSize` more rows. The
  button stays as long as rows are left or the server has a next page. The count above the list
  is the number of versions read, as "n+ versions" while the server has more. An error while
  loading more is shown above the list; the versions already read stay, and the next "Load
  more" clears the error and tries again.
* **Accounts:** shown by display name where the caller may read the account, else by its id. Per
  step of the list, the accounts not yet known are asked with `POST /v1/objects/batch`, in chunks
  of at most 200 ids. An account that cannot be read keeps its id and is not asked again.
* **A past state:** "Show" opens the object as it was at that version
  (`GET /v1/objects/{id}?at=<version>`): the types it carried and its attributes, and the system
  rows (room, content, texts, deleted) only where they have a value; yes and no are shown in the
  frame's language. A deleted state is named as such in the heading.
* **Comparing:** two versions are marked A and B with the radio buttons of the list and compared
  with "Compare A with B"; "Changes" in a row compares that version with the one before it. The
  oldest version read has no "Changes": while the server has more, the version before it is not
  known until the next page is read (the object's first version never has one). The older
  version is always the left side, whichever was marked A. After loading, the newest version
  and the one before it are marked; nothing is compared until a button is pressed.
* **What is compared:** the room, the deleted flag, the content's metadata (file name, media type,
  size, SHA-256; not the bytes), the text types, every type the object carries (own or implied)
  and every attribute per type. Each row is `added`, `removed`, `changed` or `same`, with a count
  per kind above the table. An attribute that is null counts as absent. Records compare by
  content: the order of their keys does not matter, the order of a list does.
* **Only changes:** ticked by default, so rows that are the same on both sides are hidden; the
  checkbox shows them.

Properties set by the frame: `api` (the frame's authenticated fetch), `t` (the frame's texts; the
English text is the key), `lang` (for the time format) and `objectId`. Set `objectId` last: it
loads the list; setting it again clears the cached states and the marks A and B and loads the
other object. `pageSize` (50) is the number of versions shown per step. Methods: `load()` (reads
the list again from its first page), `choose(version)`, `open(version)`, `mark("a"|"b", version)`,
`compare(a?, b?)` and `more()`; `view` is what is shown below the list (`{version, state}` or
`{a, b, diff}`). An answer that arrives after a newer `load`, `open` or `compare` is discarded
(`open` and `compare` then resolve to `null`). A page that `more()` asked for is void when
another object was set or the list was loaded again meanwhile; an `open` or `compare` meanwhile
does not make it void. While one `more()` runs, a second call for the same object does nothing;
another object set meanwhile loads more at once. The radio groups are named per instance, so
several histories in one document do not share their marks. The component writes nothing.

**Choosing a version:** "Show" (and `choose(version)`) dispatches `version-open` with
`detail: { version }` (bubbles, composed), then opens the state as described above. With the
boolean property `selectOnly` (attribute `select-only`) it only dispatches the event: no state is
read or opened, the marks A and B, "Changes", "Compare A with B" and "only changes" are left out,
and the chosen row is marked (class `vh-open`, `aria-pressed` on its "Show", and "(selected)" for
screen readers); each "Show" is labelled "Show version N". `open`, `compare` and `mark` do
nothing then (`open` and `compare` resolve to `null`). A page that shows the old state itself
listens to the event:

```html
<base-version-history select-only></base-version-history>
```
```js
const versions = page.querySelector("base-version-history");
versions.addEventListener("version-open", (ev) => showAt(ev.detail.version));
```

Keyboard and screen readers: the component renders itself anew on every change and puts the
focus back on the control that had it (radio buttons, "only changes", "Show", "Changes",
"Compare A with B", "Load more"). After a click on "Show", "Changes" or "Compare A with B" the
focus moves to the state or comparison that was opened, a focusable section, so it is read out.
After "Load more" the focus moves, if it is still on that button, to "Show" of the first row that was added, so the new rows are
read out from there; if no row was added (for example after an error), it stays on "Load more". "Load more" carries
`aria-busy="true"` while the server's next page is read. Column headers carry `scope="col"`.

The logic without DOM is in `ui/lib/versions.js`: `showValue(v)` (a value as text: money, lists,
records, null), `rows(state)` (a state as rows with unique keys: system fields, one row per type,
one per attribute), `diffStates(a, b)` (the rows of both states with `kind`, `before` and `after`,
ordered system fields, types, attributes), `changeCount(diff)` (`{added, removed, changed}`) and
`versionList(list)` (newest first, each with its `previous` version; null for the oldest one in
the list, also when older versions are on a page not read yet). `ui/test/versions.test.mjs`
tests these and the component itself with `fakeApi`, including the "Changed" column, the current
version taken from the list alone and paging (rows of the page read first, then the next page).

Known limits:

* The list names what kind of change a version made, not the change itself. A version that is
  "not visible to you" says only that and when.
* A comparison shows attributes, types, room, content metadata and text types, not links: a
  version with "references" names that a link was made or ended, the comparison does not show
  which.
* Texts are compared by presence (their text type) only, not by their content; contents by
  metadata, not line by line.
* Each state is fetched once and kept in the component for as long as it shows the same object,
  so a comparison is two requests at most; the cache is not shared between components and is
  gone when the tab is built again.
* Versions on a page not read yet are not in the list: they cannot be marked A or B, and the
  count does not include them. Pages are read one after the other with "Load more"; there is no
  jump to an old version (open it with `?at=`).

### Object forms

`<base-object-form>` (`ui/components/object-form.js`) creates or edits one object with a form
built from its type definitions. The frame uses it for **Edit** in the **Details** tab of every
object and for the **New…** button in the header. The form writes with orders only
(`POST /v1/orders`, see [api.md](api.md#orders)), so the hooks of the modules run and the server
checks everything again.

* **Fields:** from `GET /v1/types/{type}` of every type the object has (edit) or is to get
  (create), and of everything these types extend, each type once. Per type a group with one
  input per attribute in the order of the declaration, then one field per reference the type
  holds. References where the type is the target are not shown; they are edited from the other
  side. Required fields are marked; whether a value is missing is the server's to say.
* **Inputs by value type:**

  | Value type | Input | Sent as |
  |---|---|---|
  | `string`, `formatted`, `duration`, `recurrence` | one line | string |
  | `int` | one line, whole numbers within the safe integer range | number |
  | `decimal` | one line, `.` or `,` as decimal separator | string with `.` |
  | `boolean` | checkbox | `true` or `false` |
  | `date`, `time` | the browser's date or time input | string |
  | `datetime` | the browser's date-time input in local time, shown to the minute | UTC, `2026-11-29T10:00:00Z` |
  | `enum` | a choice of the type's values, or none | string |
  | `money` | amount (`.` or `,`) and currency code (upper-cased) | `{"amount": "12.50", "currency": "EUR"}` |
  | `text` | a text area, with a choice of the format where the type allows several | `{"format", "content"}` |
  | `struct` | a text area with JSON | the record |
  | a list of any of these | a text area, one value per line | an array |

  A placeholder is shown for `formatted` (its format), `duration` (`P1D, PT2H`), `recurrence`
  (`FREQ=WEEKLY;BYDAY=MO`) and `decimal` (`0.` and as many zeros as its scale), not for `string`.
  In a list, records, money and texts are one JSON value per line and booleans `true` or `false`;
  date-times are written as UTC ISO text (`2026-11-29T10:00:00Z`), and date, time and enum values
  as plain text (no choice is offered; the server rejects values outside the enum).
  An empty input is sent as `null` (the attribute is cleared), an empty list too. A text keeps the
  format it had, else the first one the type allows. The form refuses only what it cannot send at
  all (no number, no JSON, an amount without a currency); everything else is checked by the server.
* **References:** the chosen targets by display name, each with a button to remove it, and
  "Choose…" (or "Change…") opening a picker: the objects of the target type from
  `GET /v1/types/{type}/objects`, 50 per step with `after` and "Load more". Above the options a
  [search slot](#the-search-slot) searches the target type on the server (`q`, `prefix=true`,
  paged with `after` like the plain list) where the server's lists take the slot; with an older
  server it is a filter over the entries loaded so far instead (display name, or the start of the
  id; labelled "filter loaded entries"). Usable by keyboard: in the options arrows, Enter or
  Space, Escape; in the slot or the filter arrow down goes to the options, Escape clears a text
  and, on an empty field, closes the picker. A reference to any type (`*`) has a field for an object id instead. An end
  that allows one target replaces the choice; others collect. For an edit the current targets
  are read from `GET /v1/objects/{id}/ends/{end}` (`limit` 200, `offset`), page by page: the
  header `I3cm-Next` gives the offset of the next page. The server leaves out targets the
  caller may not read after paging, so a short or empty page is not the end. The end is a missing
  `I3cm-Next`, or one that is not a plain number greater than the current offset.
* **Implied parts:** types the object carries as implied, and types that only implied types
  extend, are shown in a disabled group. Their attributes and their references are never sent.
* **Fields derived from seats:** an attribute or reference that carries `derived: {seat}` in the
  type definition (`"<module>:<kind>/<seat>"`, a list for several seats) is written by the
  kernel when the holders of the seat change (see [Seats of a room](#seats-of-a-room)). The form
  shows it on its own as read-only: an input with `readonly` and `aria-readonly="true"`, not
  disabled, so it can be reached with Tab and copied (several values, of a list or a reference,
  one after another, separated by commas), and below it "read-only field". When the
  frame gave the titles of the seats of the object's rooms (`seatTitles`, a `Map` of
  `"<kind>/<seat>"` to the title), it adds "through seat {title}" ("through the seats {list}" for
  several) as a button that fires `seats-show` (`detail: {kind}`); the frame then moves the focus
  to the section "Seats" of that room kind. A room of another kind or none behind the object has none of these
  seats: the field is read-only without that addition. A derived field is never sent, is not part
  of a new object's form, and a refusal `attribute.derived` (someone wrote it through the API)
  shows the server's text at the field like any error. Filters, lists and the search treat it like any field.
* **Check and Save:** both build the same order. "Check" sends it with `"dry_run": true` and
  reports that saving would succeed now, with the warnings of the answer; "Save" (or "Create")
  sends it for real and shows the saved object in the form again.
  * Create: one `create` with the room, the types and the attributes that have a value, then a
    `link` per chosen target. A checkbox of a new object sends what it shows: unticked is sent
    as `false`.
  * Edit: one `update` with the changed attributes only, an `unlink` (by link id) per removed
    target and a `link` per added one, unlinks first, so an end never holds more targets than it
    allows on the way. `expectVersions` carries the version read. With nothing changed, nothing
    is sent ("Nothing changed.").
  * A value the form shows unchanged keeps the object's own: it is not converted back from the
    input, so a date-time with seconds, a text with its format or a boolean the object never had
    do not turn into an update.
  * A save carries an `Idempotency-Key`. The key stays the same while the order is the same, so
    a save repeated after a lost answer is not written twice; a changed order gets a new key. A
    dry run carries none.
  * While the form loads, "Check" and "Save" send nothing and show "The form is still loading.".
    While the form loads or an order is under way, the inputs (the groups of all types) are
    disabled.
* **Errors:** an error that names a type and an attribute, or a reference (attribute errors,
  violations of a cardinality with the allowed range and the count), is shown at its field, with
  the server's description and hint. Errors for fields the form does not show, violations of
  other objects and everything else appear above the form; under a refusal `room.protected`
  there, a line links the protecting room, unless that is the object edited (see
  [Objects write-protected by a room](#objects-write-protected-by-a-room)). Typing into a field removes its error
  without rebuilding the form. After a refused check or save (by the server, or because of an
  input the form cannot read), the focus goes to the first field with an error. Otherwise,
  after a check or a refused save, the control that sent the order (Enter in a field, "Save",
  "Check") gets the focus back, else "Save", but only if the focus is then on nothing, on the
  page body or still on that control: if it was moved meanwhile (even to another field of the
  form), it stays there. After a successful save the form is rebuilt and the focus is not
  restored.
* **Conflicts:** if someone else saved the object meanwhile, the order is refused with
  `version.changed` (see [api.md](api.md#versions-and-conflicts)). The form takes the current
  state from `params.objects` (or reads the object again), reads the current links and merges three
  ways, from the values read, the current ones and those of the form: what only they changed comes
  in, what only I changed stays, and an attribute both changed differently is a conflict. Links
  merge per reference: targets I added or removed stay so, theirs come in otherwise; only an end
  with one target can conflict. The note above the form names the new version and the fields
  they changed, and lists the conflicts with their value and mine and the buttons "Take theirs"
  and "Keep mine"; until decided, the form keeps mine. The next save expects the new version.
  Nothing is saved by the merge itself. The current links are read before the new state is
  applied: if that read fails, the form stays as it was and shows the error. A text takes the
  format of the state its content came from: theirs, or mine where my text stays, and theirs
  again after "Take theirs". If an input cannot be read when the conflict arrives, nothing is
  merged: the field is marked and the form says "Correct the marked fields, then save again to
  merge.", because an unreadable input would count as unchanged and be overwritten by theirs.
* **Locks:** an edit form shows the locks others hold (`GET /v1/objects/{id}/locks`), each with
  the time it expires: a lock of scope `content` (an online office edits the file) is shown as
  such and does not block saving attributes; other locks do. "Lock while editing" takes a write
  lock for 10 minutes (`POST /v1/locks`); the save presents it and releases it with the order
  (`"locks"`, `"release": true`), and the form deletes it after the save in any case. "Release
  lock", "Cancel" and removing the form from the document (another node, a reload of the view)
  release it as well. A save refused with `lock.held` shows until when the object is locked if
  someone else holds the lock, and advises to lock again if it is the caller's own (not
  presented or expired). Own means that `params.holder` is the account of `GET /v1/me`, so a
  lock taken in another tab by the same person counts as own; without that answer, own means
  that the form holds a lock. A lock the server no longer knows gets the same advice. The lock
  is not refreshed while the form is open.

Properties set by the frame: `api` (the frame's authenticated fetch), `t` (the frame's texts; the
English text is the key), `lang` (for times) and `seatTitles` (see derived fields above). Methods: `edit(id)` (loads the object, its type
definitions, the targets of its references and the locks of others), `create({types, room})` (an
empty form for a new object of these types in that room), `check()`, `save()` (both resolve to
the answer of the order, or `null` when nothing was sent or it was refused), `lock(ttl = 600)`,
`unlock()` and `cancel()`. `setValue(key, raw)`, `setFormat(key, format)`, `setRefs(key, ids)`,
`takeTheirs(key)`, `keepMine(key)`, `openPicker(key)`, `morePicker()` and `closePicker()` do what
the inputs and buttons do; `focusFirst()` focuses the first field with an error, else the first
editable input; `values()` answers `{values}` or `{errors}`. Field keys are
`ns:Type.attribute` and `ref:<reference>`. `mode`, `fields`, `errors`, `note` and `lockId` can be
read. A newer `edit` or `create` makes the answers of older loads void and frees a form that was
still sending; `check` and `save` send nothing while the form loads (a note says so) or while an
order is under way.

Events: `saved` (`detail: {id, answer, mode}`, after a save; for a create `id` is the new object,
which the form then edits), `i3cm-changed` (`detail: {id}`, bubbles out of shadow trees, so the
frame shows the selected node again), `cancel` (after "Cancel", once the lock is released) and
`seats-show` (a derived field's link to its seats).

The logic without DOM is in `ui/lib/forms.js`: `widgetOf(vt, list)` (the input for a value type),
`fieldsOf(def)` (the fields of one type definition), `toInput(field, value)` and
`fromInput(field, raw)` (a value as the input holds it, and back as `{value}` or `{error}`),
`same(a, b)` (equality of values: the key order of records does not count, date-times compare by
instant), `valuesOf(object)` (the attributes of an object by field key), `byType(values, only)`
(field keys grouped into the `types` of an operation), `buildOrder(form)` (the order of a create
or an edit and the keys that changed), `errorsByField(error, {known, id})`
(`{fields, general}`), `merge(base, theirs, mine)` and `mergeRefs(base, theirs, mine, max)` (the
three-way merges). `ui/test/forms.test.mjs` tests these and the component itself with `fakeApi`.

In the frame (`ui/frame.js`):

* **Edit:** the Details tab (`detailsView`) shows the attributes with an "Edit" button that puts
  the form in their place and, once it is loaded, the focus into its first editable input. After
  a save the frame shows the object again (`i3cm-changed`), and the Details tab shows the note
  of that save ("Saved." and the warnings of the answer) once. "Cancel" also shows the object
  again, as it is now. "Edit" is hidden only when `GET /v1/objects/{id}` answers
  `_may.write: false` and `_may.writeTypes` (type → boolean) names no type the caller may write
  (`offersEdit` in `ui/lib/deleting.js`); a missing `_may` or `writeTypes`, or a read that failed,
  is unknown: the button is shown and the server decides.
* **Delete:** beside "Edit" the Details tab offers "Delete…" once `GET /v1/objects/{id}` has
  answered, unless it answers `_may.delete: false` or a deleted object (a missing `_may`, as from
  kernels before 0.13, or a read that failed counts as unknown: the button is shown and the server
  decides). "Delete…" first sends `DELETE /v1/objects/{id}?dry_run=true` and shows what the
  delete would do, from `_written` of the answer (`ui/lib/deleting.js`): the parts deleted with
  the object, the references that end and the changes the caller cannot read. "Delete" sends the
  delete; the focus starts on "Cancel", Escape cancels, and "Cancel" is disabled while the delete
  runs. A refusal, in the dry run or in the delete, shows the error with its `hint` (a module that
  still holds the object says so there, e.g. with 409). A refusal `room.protected` also links the
  protecting room, unless that is the object itself (see
  [Objects write-protected by a room](#objects-write-protected-by-a-room)).
  A refusal `object.referenced` (live
  references point at the object, see [api](api.md)) also shows what stands in the way
  (`ui/lib/blockers.js`): the count from `params.total` ("At least …" with `total_capped`), a
  list of links to the referencing objects (type and short id, with the field, the target when it is a
  part, and an open transaction), a hint when references the caller cannot see stand in the way
  as well (`more_hidden`, without number) and one when people chose the object in their settings
  (`hidden_settings`: they have to choose something else). The objects are not read for the
  list. Where a server names in how many folders (`base:Folder`) the object lies
  (`params.folders`, in the dry run's answer and in a refusal `object.referenced`; a server
  without the feature `folders` names none, and the dialog then shows no such line), the
  dialog says "Lies in {n} folders. Frozen folders keep it as a
  deleted entry." (one folder: "Lies in 1 folder. …"; no line at 0). The count is that of the
  folders the caller can read; folders never stand in the way of a delete. While the count exceeds the list, "Show all" reads `GET /v1/objects/{id}/blockers` page
  by page (`I3cm-Next`, at most 20 pages) into it and disappears at the end; hints once shown
  stay. Closing the refusal, or leaving the view, aborts that, and a failure is shown below the
  list. After the delete the frame reads the tree
  again; while the object is still shown, it shows the entry above it in the tree with the note
  "Deleted." and the focus there. An object opened from elsewhere (a list, a link, the address)
  that has no entry in the tree keeps only its title, the name of the object, with the note
  "Deleted." below it and the focus on the title; the address loses the node. A server that ignored `dry_run` (a readable answer without `"dry_run": true`) has
  deleted the object already: the frame says so and does not ask. An answer that cannot be read
  is checked with `GET /v1/objects/{id}`, in the dry run and in the delete: only a 404 or a
  deleted object counts as deleted, anything else is shown as an error. "Edit" closes an open
  confirmation and is disabled while the delete runs.
* **Changes from elsewhere:** while a form is open in the panels, the frame ignores `i3cm-changed`
  of other components, and an action (`<base-action>`) of the node's template does not show the
  node again, so the form keeps its edits and its lock; only the form's own save shows the
  object again.
* **Leaving:** showing another node removes the form without asking: its edits are gone and its
  lock is released.
* **New…:** the header button opens a page (`showCreate`) with a choice of the type (the types
  of `GET /v1/types` that are not abstract) and the room (`GET /v1/rooms`); "Start" puts an empty
  form for that type and room below and, once it is loaded, the focus into its first editable
  input. After "Create" the form edits the new object, and a link "Open the new object" leads to
  it in the `_id` view.

Known limits:

* The form cannot know in advance what the caller may write: Edit and New… are offered to
  everyone, all types and rooms are listed, and the server answers the order.
* Date-times are shown to the minute in the browser's local time (seconds can be typed, the
  input has `step="1"`). A value that is not touched is kept as it is; an existing one that is
  edited loses its stored seconds.
* Ordered references are not re-ranked: the form adds and removes targets, it does not move them.
* With an older server the filter of the picker looks only at the entries already loaded; a far
  entry is reached with "Load more".
* At most 2000 links of a reference are read, counted as the server counts them, targets the
  caller may not read included: the form stops when `I3cm-Next` names an offset of 2000 or
  more. Further targets are not shown and not touched, and only then the field says "Only the
  first 2000 targets are shown and kept."; a list that ends within the 2000 is not shown as
  cut. No extra request is made to find out. A server that does not send `I3cm-Next` shows only the first page (200 links), without that hint.
* There is no warning before unsaved edits are discarded: selecting another node in the tree
  or following a link drops the form.
* The attribute table of the Details tab shows derived fields like any other; only the form
  marks them.
* One type per new object: the page does not offer to combine types, and types are not attached
  or detached in the form (`create` itself takes several types).
* Content, texts, the room and deleting are not part of the form.
* A lock lasts 10 minutes and is not refreshed; a form closed with the browser tab leaves its
  lock to expire.

### Seats of a room

`<base-room-seats>` (`ui/components/room-seats.js`) shows who sits on which seat of a room that
has a room kind. A room kind of a module declares seats (`roomKinds[].seats` in `module.ts`); each
seat gives the rights of its profiles in that room and below, to whoever sits on it. Who sits on a
seat is not who may act: people can have access through rooms above or a profile assigned
directly, and neither appears here. The decisions without DOM are in `ui/lib/seats.js`, tested
in `ui/test/seats.test.mjs` together with the component (`fakeApi`).

**Only with the feature.** The frame asks the [features reader](#features-of-the-server)
(`hasFeature(api, "seats")`). Without `seats`, or when the version cannot be read, it asks nothing
more and shows no sections. (The seat icon in lists and the
read-only derived fields follow the answers themselves: `seat` on an item, `derived` in a type.)

**Where it stands.** Below the attributes of the **Details** tab (which reads the object once for
both):

* at an object whose type a room kind serves (`roomKinds[].serves: {type, via}` in
  `GET /v1/catalog`): the room the object names in `via` (from the object's answer, else from
  `GET /v1/objects/{id}/ends/{via}`), one section per room. With more than one section shown each
  is titled with its room kind (`kindTitle`), otherwise "Seats". `via` empty, a room without a kind
  (the answer says `kind: null` with no seats, or names a kind of a module that is not active
  with `unknownKind`; an older answer `seat.unknown`) or one the caller cannot read (404): no
  section, no error. Any other failure to
  read the object, the catalog or the reference end shows the error with "Try again" (the focus
  stays with the sections). When the
  room serves other objects too, "Also for:" links them;
* at a room (`base:Room`) with a kind: the section, and "Room of:" with links to the objects it
  serves (one link, or a list; none when it serves none the caller can read).

A module can put the block into a template of its own or into a page (`room="<id>"`, optionally
`object="<id>"`); the frame gives it `api` and its texts there (a node's template, also in the
detail pane of an aspect tree) or `api` (a page). Its writes do not show the node anew (that would take the block's focus and its
announcement): the block reads its seats again, and the frame reads the tree again. A template
that shows a derived field next to the block therefore shows its new value only when the node is
shown again. When the room is gone for the caller after a write in such a block, the frame moves
the focus to the heading of the node, on a page to the page's first heading.

**Rows.** The source is the room's seats route (`GET` on `rooms/{id}/seats` under `/v1`):
`{room, kind, kindTitle, module, retired, serves, seats}`, the room kind with its title and
module, `retired`, the objects it serves that the caller reads (`[{id, title}]`), and every
declared seat, vacant ones too, with `title`, `description`, `profiles` (each `{name, title,
rights, assign}`), `single`, `fill` (`grant` or `operation`), `operation` (`{name, title}`, the
name `"<module>:<op>"`, or `null`; a bare name with `operationTitle` is read too), `retired`,
`holders` (those the caller may read, each with `id`, `type` (`account` or `group`), `displayName`
for a person or `title` for a group or agent, `_may.unseat`, and `me: true` for the caller),
`hiddenHolders` and `_may` (`seat`, `unseat`, `operation`). A holder of `type` `account` with a
`displayName` shows as a person, one with a `title` as an account (an agent). The block is a table named by its
heading: one row per seat with the title as row header (`th scope="row"`; the description in a
toggletip (a letter "i" in a circle drawn by CSS) that opens with Enter and closes with Escape and is said
by the live region, and as the header's `aria-describedby` from a hidden element, so it is not
part of the header's name),
the profiles (their rights behind a button with `aria-expanded`; each right as the kernel names
it, `{sign, art, types}`: "read, write — {types}", "blocked: …" for `sign: "block"`, `*` as "every
right" or "all types"), the holders (person, account or
group, with a symbol and the kind as text for a screen reader; a holder without a name, or whose
name is only its id or contains a UUID, shows "(no name)"), "at most one holder" for `single`,
"and {n} more you cannot read" for `hiddenHolders` (without names), "vacant" only when no holder
is named and none is hidden, and the actions. On a narrow screen the table scrolls sideways in
a region of its own (`.rs-scroll`, focusable, named "{heading}: table, scrolls sideways"), so the Actions column stays
reachable; My seats does the same.

**The caller** is the holder that carries `me: true` (or the one the property `me` names). The
block does not read the caller's account: a caller that holds a seat it cannot read itself is
among `hiddenHolders`, where nothing could be offered anyway.

**Actions.** A value of `_may` that is missing is unknown: the action is offered and the server
decides; only `false` leaves it out.

| `fill` | Offered | Request |
|---|---|---|
| `grant` | "Fill seat…" (`_may.seat`; not on a `single` seat that is taken) | `POST` on `rooms/{id}/seats/{seat}/holders` `{holder}` |
| `grant` | "Remove" per holder (`_may.unseat` of the holder, else of the seat), with the question "Remove {holder} from {seat}?" | `DELETE` on `rooms/{id}/seats/{seat}/holders/{holder}` |
| `grant` | "Leave seat" for the caller as a direct holder (`_may.unseat` of that holder), instead of "Remove", with the question "Leave seat {seat}?" and "You lose the rights of this seat." | the same `DELETE` |
| `grant` | "Replace…" only with `single` and exactly one holder the caller can read | one `POST /v1/orders` with `unseat` and `seat` |
| `grant` with `operation` | the operation as well, under its title (`_may.operation`) | as below |
| `operation` | the operation under its title (else "Fill seat…") and "Remove" through it (`_may.operation`); no "Replace…": on a single seat the module decides whether seating replaces | `POST /v1/modules/{m}/ops/{op}` `{room, seat, holder, change: "seat" \| "unseat"}` |
| `operation` | "Leave seat" for the caller as a direct holder (its own `_may.unseat`), as with `grant`: `fill` governs seating only | the `DELETE` above |
| `operation` without an operation | "filled by {module}"; "Leave seat" for the caller and "Remove" for others (`_may.unseat`) | the `DELETE` above |

On a seat the module fills through an operation, the kernel also lets whoever may grant
memberships at the room take others off directly. The block deliberately does not offer that:
others are removed only through the module's operation, so the module keeps its seats consistent
with its own state. Where there is no operation to go through (a seat filled by the module
without one, or a retired kind or seat), others are taken off directly. The operation is called
with `{room, seat, holder, change}`, `change` `"seat"` to seat the holder and `"unseat"` to take
it off, the form the kernel documents for a seat's operation (not the `seat` hook, which says
`add` and `remove`).

The holder picker lists `base:Carrier` (`base:Account` for a single seat, or when a profile of
the seat has `assign: "account"`) from `GET /v1/types/{type}/objects` with `seats=false`, so seat
groups are not offered. A module's carrier account may be listed: the kernel has announced that
it will refuse such accounts as holders and leave them out of this list; until then the frame
offers them like any account, and any refusal shows its text at the row. An option is named as
described in [Names of entries and objects](#names-of-entries-and-objects): the list names every
carrier by the type name, so the frame reads the objects of the page and shows a person's name, a
group by the display name its object gives `base:Group` (with the rule `Group { $name }`: "Group
Sales", as the holder rows show it) or a module carrier's key; an entry without a readable name
shows "(no name)", never its id; with a search slot where the server's lists take one (Arrow Down moves
from the field into the list; a text typed into the filter field before the slot came goes on in
it; a text still being composed by an input method is filtered once it is done). Escape anywhere
in the picker closes it. When "Load more" brings the end of the list, the button goes and its
focus moves to the first option that came. `assign` comes from the profiles of the answer; only a profile
that does not carry it is looked up in `GET /v1/profiles` (under its name and under
"{module}:{name}"), and a failed read of that is asked again next time. The picker is named after
what choosing does ("Fill: {seat}", "{operation title}: {seat}", "Replace: {seat}"); while a
choice is being written the list takes no other. A retired room kind (`retired`) says "This room
kind is no longer used."; there, and at a seat that says `retired`, nobody is seated (no "Fill
seat…", no operation, no "Replace…"), but the caller still leaves a seat it holds directly ("Leave
seat", its own `_may.unseat`) and others are taken off directly ("Remove", the `DELETE`, by
`_may.unseat`), as the kernel allows. More holders than `single` allows (after an
update) are all shown, with "Remove" only: no "Fill seat…", no operation to add, no "Replace…".

**Refusals.** Every refusal shows the server's text and hint at the row; the focus goes to its
first button, Escape closes it. A new error is said once by an alert region of the block (the
lines themselves carry no role, since the block renders its rows anew). `seat.not_holder`,
`seat.single_taken`, `seat.retired` and `seat.unknown` read the seats again first. Nothing was
written then, so nobody left: when the room turns out to have no seats any more (no kind, or a
kind of a module that is not active), the section goes and the live region says the refusal's
text; when it is no longer readable, "The room is no longer readable for you."; when the row is
gone, the refusal is shown above the table (and said once by the alert region) and the focus
goes to the heading, until the next action or the next reading of the seats ("Try again",
`i3cm-changed` from elsewhere);
`seat.holder_invalid` (with `reason`) shows the text only; `seat.operation_only` adds a button for `params.operation` (under its title when it
is the seat's own operation) that runs it with the same holder; `grant.reserved` with `reason:
"delegated"` (an invited agent) and `module.upgrade_pending` show the text only. A repeat of the
same request (after an error) carries the same `Idempotency-Key`.

**States.** Loading: `aria-busy` and "Loading…"; an error: text, hint and "Try again". After an
own write the block reads the seats again and dispatches `i3cm-changed`; in the Details tab the
frame then reads the tree and only the attributes again (the attributes not while a form is open
or once another node is shown), so the focus and the announcement stay. Rendering anew keeps the
focus where it was, the caret of a text field included; a focus that a button disabled while
loading drops comes back to it. A failed read waits for "Try again" (a block that is shown again
does not read again by itself). The live region (`role="status"`) says "{holder} now holds
{seat}." (the holder named as in the seats just read, else as in the picker) or
"{holder} removed from {seat}."; the focus goes to the new holder, after "Remove" to
the button of the next holder, else to "Fill seat…", else to the row header. A question takes the
focus itself (a group named by the question), not the button that takes rights away; cancelled,
the focus returns to the button that asked. If the room is no longer readable after an own write
(the caller left or replaced themselves, or removed a group through which they read the room;
also when a stale row is read again), the section goes, the live region says "You left the seat.
The room is no longer readable for you." (the caller's own seat) or "The room is no longer
readable for you.", and the frame reads the attributes again and moves the focus to the object's
heading. A room that has no seats any more after an own write (its kind gone) goes the same way
with the announcement of what was done. `i3cm-changed` from elsewhere reads the seats again.

**Below the table** the fixed hint "Further people may have access through rooms above or direct
assignments." and the button "Seats of rooms above" (`aria-expanded`): it reads
`GET /v1/rooms/{id}/path` and shows the seats of each readable room above with a kind, nearest
first, read-only, each under a heading one level below the block's own; a room that says it has
no kind (`kind` of the path) is not asked, one that answers `seat.unknown` drops out and is not
asked again. A failed read of the path shows the error with "Try again".

**Seat groups elsewhere.** A seat is a `base:Group` the kernel names "{seat} at {room}". Lists,
pickers, the search and the Links tab show it as a group under that name; a list
(`<base-list-view>`) gives an item that carries `seat` the icon of a seat and puts nothing in
front of the name. Seat groups are written only by the kernel (`seat.kernel_only`,
`group.name_reserved`); the frame shows the text of such a refusal.

**Time-bound seats** (a deputy for an absence) are seated and vacated by the module's own
operations; the frame shows them like any other.

| Attribute | Meaning |
|---|---|
| `room` (required) | the room's id |
| `object` | the object the room serves where the block stands: "Also for:" names the others; without it "Room of:" names all |
| `heading` | the heading (default "Seats") |
| `level` | the level of the heading, 2 to 6 (default 3) |
| `readonly` | seats only: no actions, no hint, no rooms above |

Properties: `api`, `t` (default: the frame's texts), `me` (the caller's account id; normally not
needed, see above), `answer` and `absent` (read only). Methods: `load()` (resolves to `"ok"`,
`"error"` or `"absent"`; a read overtaken by a newer one resolves to the newer one's result),
`focusHeading()`. Events: `seats-loaded` (`detail`: the normalized answer), `seats-absent` (no
kind or not readable; the block is `hidden`), `seats-gone` (`detail: {message}`),
`i3cm-changed` after own writes.

Known limits:

* The block follows the kernel's description of the seats routes; its tests run against a fake
  api with answers of that shape.
* The seats a given person or group holds (the kernel answers them per carrier, in the rooms the
  caller reads) have no place in the frame yet; only the caller's own appear, in My seats.
* "My seats" (the seats of the caller across rooms) is not part of this block, but a tab of "My
  settings" (see [My settings and My seats](#my-settings-and-my-seats)).
* Rooms are not treated specially in search hits or in the version comparison; their kind and
  seats appear only in the Details tab.
* The link "Seats" in the header of the folder block, for a folder that is a room with a kind,
  comes with the folder block; it is not part of this block.

### Write protection of rooms

`<base-room-protect>` (`ui/components/room-protect.js`) shows whether a room is protected against
writing and lets a person with the right protect it or remove the protection. A protected room
refuses every write in it and below it (the kernel's `room.protected`, see
[Protected rooms](api.md#protected-rooms)); reading stays. The decisions without DOM are in
`ui/lib/room-protect.js`, tested in `ui/test/room-protect.test.mjs` together with the component
(`fakeApi`).

**Only with the feature.** The block and the lock marks ask the
[features reader](#features-of-the-server) (`hasFeature(api, "room-protect")`). Without the
feature, or when the version cannot be read, they ask nothing more and show nothing.

**Where it stands.** In the **Details** tab of a room, between the attributes and the
[seats](#seats-of-a-room): at an object one of whose types is a room type (see Lock marks below).
A module can put the block into a template of its own or into a page (`room="<id>"`); the frame
gives it `api` and its texts (a node's template, also in the detail pane of an aspect tree) or
`api` (a page).

**Source.** `GET /v1/rooms/{id}`: `{id, protected, protectedAt, protectedBy, _may: {protect}}`.
`protectedBy` is the nearest protected room on the path: the room itself (its **own** protection)
or a room above it (an **inherited** one). For an inherited protection the block also reads
`GET /v1/rooms/{id}` of the protecting room (the caller's right there) and its object, for its
title. The title is the room's `name`, sent in the part `base:Structure`, not the display name:
that says "Room <name>", and the sentence says "room" already. Without a name it is the display
name.
A room the caller cannot ask about shows nothing, as without the feature: the block is `hidden`
and `absent`, and dispatches `protect-absent`. A room that is not protected and offers the caller
no button is hidden too (`absent`), without the event.

**Status line.** A lock and one line; without `protectedAt` the same line without "since {time}"
(the time in the person's language):

| Case | Text |
|---|---|
| own protection | "This room has been write-protected since {time}." |
| inherited, the protecting room readable | "Write-protected by a room above, {room}, since {time}.", `{room}` its title as a link to its object |
| inherited, the protecting room readable but without a title | "Write-protected by a room above since {time}." |
| inherited, the protecting room not readable | "Write-protected by a room above that you cannot read, since {time}." |

The id of a protecting room is never shown as text: a display name that is the room's id, or any
UUID, counts as no title.

**Buttons.** Only with `_may.protect: true` of the room concerned; a missing value offers
nothing.

| State | Offered | Request |
|---|---|---|
| not protected | "Protect room" (`_may.protect` of the room) | `POST /v1/rooms/{id}/protect` |
| own protection | "Remove protection" (`_may.protect` of the room) | `POST /v1/rooms/{id}/unprotect` |
| inherited | "Protect this room itself" (`_may.protect` of the room), with the note "This room then stays write-protected even when the protection above it is removed." | `POST /v1/rooms/{id}/protect` |
| inherited | "Remove protection of {room}" (`_may.protect` at the protecting room; "… of the room above" when it has no title), after a confirmation | `POST /v1/rooms/{id}/unprotect` of the protecting room |

The confirmation asks "Remove the protection of {room}?" and says "This removes the write
protection that {room} gives to everything below it. Rooms that are protected themselves, or
through a room further up, stay protected."; its buttons are the action and "Cancel". The focus
moves to the question when the confirmation opens; Escape cancels, and the focus returns to the
button that asked.

**After an action** the block reads the room again and shows the new state in its line, also "The
room is no longer write-protected." (kept until the block is loaded anew). The focus goes to the
button now offered, and a live region says the new state; without a button the focus goes to the
line. The block dispatches `i3cm-changed` and `room-protect-changed` (`detail`: the new state
`{room, state, by, at, canProtect}`, `state` one of `none`, `own`, `inherited`; `null` when the
room could not be read again). In that case it claims no state and shows "The change was made,
but the room could not be read again." with "Try again" (`retry()`).

**Refusals.** The server's text is shown under the buttons, or inside the confirmation (role
`alert`) at once, and the room is read again behind it, as its state may have changed meanwhile.
The focus goes back to the button (or the confirmation) only when the same action is still
offered, else to the refusal.

**What follows a change.** A change of protection writes no version, so the frame does not show
the node anew (that would take the block's focus and its announcement). It reads instead: the
lock marks of the trees, every other `<base-room-protect>` in the document (the Details tab and a
template may show the same room, or one below it), and for the Details tab `_may` of its object,
so "Edit" and "Delete…" follow (see [Object forms](#object-forms)), and `protectedBy` of it, so
the [line of a protecting room](#objects-write-protected-by-a-room) follows; with a form open, or another
node shown by then, the Details tab is left as it is. While an edit form is open the block in the
Details tab and those of the node's template are `disabled`: the protect and remove buttons are
shown but do not work.

**Lock marks.** A lock (🔒, for screen readers "write-protected") marks protected rooms, own or
inherited, where the frame lists rooms:

* **entries of aspect trees** (the frame's tree and [`<base-aspect-tree>`](#building-blocks))
  that are rooms: object entries one of whose types is a room type. The room types come from
  `GET /v1/catalog`, read once: `base:Room` and every type that reaches it through `extends`,
  `brings` or `imprintsOn`, also over several steps; `base:Room` alone when the catalog cannot be
  read;
* **[`<base-folder>`](#building-blocks)**: folders that are rooms as well (`coincident: true`) in
  its tree, and the badge "Write-protected" in the head of such a folder.

No list answer carries the protection yet, so each room shown is read with `GET /v1/rooms/{id}`:
once per room, at most six reads at a time (the others wait their turn), and kept. A read that
fails shows no mark. The trees forget what they read at a reload, at sign-out, after a change
of protection and after a write or a delete that reads the tree again (a room may have moved
under a protected one, or a protecting room is gone); selecting a room reads its mark again.
Entries under a collapsed entry are passed over then and marked once it is expanded. The folder
block keeps its own reads and forgets them when it reads its folders again.

| Attribute | Meaning |
|---|---|
| `room` (required) | the id of the room |

Properties: `api`, `t` (default: the frame's texts), `lang` (for the time; default the
browser's), `disabled` (the protect and remove buttons do not work), `view` (the state last
read), `actions` and `absent` (read only; `absent` is true whenever a read found nothing to show).
Methods: `load()` (resolves to `"absent"` without the feature or for a room the caller cannot ask
about, else to `"ok"`, also for a room not protected without a button; a read overtaken by a newer
one resolves to the newer one's result), `retry()`, `cancel()` (closes the confirmation). Events:
`protect-absent` (only with `"absent"`), `room-protect-changed`, `i3cm-changed`.

#### Objects write-protected by a room

`<base-protected-by>` (also in `ui/components/room-protect.js`) is the line of an object that a
protected room keeps from being written: it names that room and links it. It has no buttons; the
protection is changed at the room. The decisions without DOM are in `ui/lib/room-protect.js`
(`protectedByOf`, `protectedRoomOf`, `objectStatusKey`, `unreadable`, `ProtectedLineGate`),
tested in `ui/test/object-protect.test.mjs` together with the element.

**Source.** `protectedBy` of `GET /v1/objects/{id}` (the kernel's feature `object-protected-by`,
see [Protected rooms](api.md#protected-rooms)): the id of the protected room that keeps the object
from being written, the same for every caller, absent when the object is not write-protected.
The frame takes only this field and never works the protection out from the object's placements.
Without the field (an object that is not write-protected, or a server without the feature) there
is no line and nothing more is requested; the features are not read for it. Whether the caller
may write stays `_may` (see [Object forms](#object-forms)).

**Where it stands.** At the top of the **Details** tab, above the attributes, of an object that
is not a room: none of its types is a room type (see Lock marks above). A room has
`<base-room-protect>` instead, which says the same for a room. `ProtectedLineGate` decides
whether there is a line and of which room: nothing before the types are known, never for a room,
nothing for an answer without the field while no line is shown, and the latest answer of the
object counts (`object(o)` takes an answer read again; `first(o)` takes the first answer only
when none has come yet, since a re-read may answer before it). A module can put the element into
a template of its own or into a page (`room="<id>"`), as `<base-room-protect>`: the frame gives
it `api` and its texts (a node's template, also in the detail pane of an aspect tree) or `api` (a
page). The Details tab reads the object
for it anyway; with the field it reads the protecting room: `GET /v1/objects/{room}` for the
title (as for an inherited protection above) and `GET /v1/rooms/{room}` for `protectedAt`. When
the Details tab reads its object again after a change of protection (see "What follows a change"
above), the line follows: for another room the old room's line goes at once, and the new room
is read and shown; without the field the line goes. Where such reads of the object overlap (two
changes in a row), only the answer of the newest counts, and an older read of a room that
answers after a newer one is dropped. The line is not a live region.

**Line.** A lock and one line; without a known time (no `protectedAt`, or the room cannot be
asked about) the same line without "since {time}" (the time in the person's language):

| Case | Text |
|---|---|
| the protecting room readable | "Write-protected by the room {room} since {time}.", `{room}` its title as a link to its object |
| the protecting room readable but without a title, or its object not read for another reason | "Write-protected by a room since {time}." |
| the protecting room not readable | "Write-protected by a room you cannot read, since {time}." |

Not readable means only that `GET /v1/objects/{room}` answers 403 or 404 (`unreadable(e)`). Any
other failure of that read (no answer, a server error) says nothing about the caller: the room is
then named without a title, not as one the caller cannot read.

The id of the protecting room is never shown as text, as in the block of a room: a display name
that is the room's id, or any UUID, counts as no title. The title is a link only when the id is a
UUID, else plain text. The line is inline content (a `span`), so it may stand inside a `span`.

**Under a refusal.** A refusal `room.protected` names the protecting room in `params.room`: for
a write-protected object the same room as its `protectedBy`, for a refused create or place into a
protected room the room that protects the destination. The server's text and hint are shown as before; below them the frame
puts `<base-protected-by refusal>` of that room (`protectedRefusal(e, {api, t, lang, self})` in
`ui/components/room-protect.js`): "Write-protected by the room {room}.", `{room}` the link. With
`refusal` only the room's object is read, the line names no time, and it is shown only when there
is a link to give: the element is `hidden` from the start and stays empty and `hidden` for a room
the caller cannot read, one without a title and one whose object could not be read, since the
refusal says the rest.

`protectedRefusal` answers null, so no element, for any other failure, without `params.room`,
without `api`, and when `params.room` is `self`, the object at hand (compared without regard to
case): a protected room written from its own page gets no link to the page the person is on.
Only the places below that name a `self` pass one.

The line stands:

* under the errors the frame shows with its error display (pages, lists, the summary and the tabs
  of a node);
* at an operation ([`<base-action>`](#actions)): beside the message, not inside its live region
  (a link that comes later would have the refusal said again). It is cleared together with the
  message when the operation is actually sent, or when `op` or `params` cannot be read; a
  confirmation that is cancelled keeps the error and its link. `self` is the `id` of the
  action's `context`;
* in the refusal of "Delete…" in the Details tab, in the dry run or in the delete; `self` is the
  object;
* in [`<base-object-form>`](#object-forms), under the errors above the form after a refused check
  or save; it goes with those errors at the next check or save. `self` is the object edited;
* in [`<base-folder>`](#building-blocks): under a refused action below the list (it goes with the
  refusal at the next own write), in the refusal of "Delete object…" (also when the entry is the
  protecting room itself: the block is not that room's page), and beside a refusal said in the
  result line (a refused Undo, and a delete refused after the selection has moved on), where it
  stays only while that refusal is the result line. A refused upload shows the server's text at
  the row of its file, without the link.

| Attribute | Meaning |
|---|---|
| `room` (required) | the id of the protecting room; not observed: changing it alone reads nothing, `show(room)` does |
| `refusal` | the line under a refusal: without the time, and only with a link |

Properties: `api` (setting it reads the room once the element is connected), `t` (default: the
frame's texts), `lang` (for the time; default the browser's), `room` and `refusal` (read only,
the attributes), `state` (read only: what was read, `{room, readable, title, at}`, or `null`).
Methods: `load()` (reads the room again), `show(room)` (another protecting room: the line of the
old one goes at once, so the old room is neither named nor linked while the new one is read; the
same room is read again with its line kept; without a room the line goes), `statusText()` (the line as text, or `null` when nothing is
shown). No events. While nothing is shown the element is `hidden` and empty.

### My settings and My seats

**My settings** (`#p=_/settings`) is a page of the frame with tabs (`fluent-tablist`), each
filled when it is first chosen; the tab names its block, whose heading is then only for a screen
reader and as a focus target. It is not in the list of pages: the frame has it while it has a
tab for it (`settingsTabs` in `ui/lib/pages.js`, from the
[features of the server](#features-of-the-server)). The features are read beside the start, which does not wait for them;
only an address of My settings waits (`readSettings` of `pageNav`; after a failed read it asks
exactly once more, since a read it joined had only its remaining time), with "Loading…" in the page
area; a page or node chosen meanwhile, or the end of the session, wins. Tabs that arrive while
the person menu is open leave the focus on its entry (and on a header button or an entry of
"More"). Only a failed read of the version is asked again, when the person menu opens and before
the address of My settings is refused; an answer is kept for the session, so a server without
the feature is not asked again. Leaving a seat in My seats checks the list of pages again. With a tab, "My settings" is the first entry of the person menu and its
address is accepted; without one there is neither, and the address shows "This page is not
available.". Should the server list the frame page `settings` itself, that entry is used (once in
the person menu) while the frame has a tab; without one it is a frame page this frame does not
have. The only tab today is **My seats**, with the feature `seats`.
The pages of the level `self` stay in the person menu until 0.13 (see
[Administration and My settings](#administration-and-my-settings)).

**My seats** is the building block `<base-my-seats>` (`ui/components/my-seats.js`; the decisions
without DOM in `ui/lib/seats.js`, tested in `ui/test/my-seats.test.mjs` with `fakeApi`). Without
the feature `seats` it asks nothing but the version and stays hidden (`unavailable`). Its source
is `GET` on `me/seats` under `/v1`: `{seats}`, the seats the caller holds directly and through a
group, each entry `{room, roomTitle?, serves?: [{id, title}], seat, seatTitle, kind, kindTitle,
module, via?: {id, title?}, holder, _may: {unseat}}`. `holder` is the caller in every entry;
`via` is the caller's own group the seat is held through, its `title` only where the caller reads
the group; `_may.unseat` says whether the caller leaves the seat here (`false` through a group).
`roomTitle` and `serves` come only for a room the caller reads: a seat at a room the caller does
not read is listed too, without them. Any `via` that is there counts as a group (an unexpected
shape too), so such a row never offers "Leave seat", whatever `_may` says. An entry without room
or seat is left out. A seat held directly and through a group is two rows. A room id that is not
an object id shows as text, not as a link.

It is a table named by its heading ("My seats"), one row per seat:

| Column | Shows |
|---|---|
| Room | a link to the object the room serves (`serves`; several: a list of links), else to the room; "a room you cannot read" (no link) without `roomTitle` |
| Seat (row header) | the seat's title; "via group {g}" (the title of `via`), or "via a group you cannot read" without its title, when it is held through a group |
| Kind | the room kind's title (`kindTitle`) |
| Module | the module of the room kind |
| Actions | "Leave seat" for a direct seat that names its `holder` and whose `_may.unseat` is not `false` |

**Leave seat** has the accessible name "Leave seat: {seat} at {room}" and asks as in the seats
block: "Leave seat {seat} at {room}?" and "You lose the rights of this seat."; the question takes
the focus (a group named by it), cancelled (or Escape) the focus goes back to the button.
Confirmed, the block sends `DELETE` on `rooms/{id}/seats/{seat}/holders/{holder}` with the
entry's `holder`; this works also at a room the caller does not read (its question then names
"a room you cannot read"). The row
goes at once, the block dispatches `i3cm-changed`, reads its list again (a failed read keeps the
other rows and shows the error with "Try again"), and the live region (`role="status"`) says "You
left {seat} at {room}.". The focus goes to "Leave seat" of the next row that offers it, else to
the heading. Who sits through a group does not leave here.

**Refusals** show the server's text and hint at the row with "Close" (which takes the focus);
`seat.not_holder`, `seat.single_taken`, `seat.unknown`, `seat.retired` and a 404 read the list
again first. A row that is gone then shows the refusal above the table (and the alert region says
it) until the next read that succeeds, and the focus goes to the heading. **States:** loading `aria-busy` and "Loading…", an error with
"Try again", no seats "You hold no seats."; `i3cm-changed` from elsewhere reads the list again.
A focus that the disabled buttons of a read drop comes back to its element (or the heading) after
it.

| Attribute | Meaning |
|---|---|
| `heading` | the heading (default "My seats") |
| `level` | the level of the heading, 2 to 6 (default 3) |
| `hide-heading` | the heading only for a screen reader (where a tab names the block); the focus that would go to the heading, also as the fallback of a target that is gone, goes to the table, or to the note "You hold no seats." |

Properties: `api`, `t` (default: the frame's texts), `rows` and `unavailable` (read only). Methods: `load()`
(resolves to `"ok"`, `"error"` or `"unavailable"`), `focusHeading()`. Events: `my-seats-loaded`
(`detail`: the normalized rows), `i3cm-changed` after leaving a seat.

The list comes from `GET /v1/me/seats` (feature `seats`). A holder leaves any seat it holds
directly on its own, also one filled by an operation of its module (`fill` governs seating only)
and one at a room it does not read; the server sets `_may.unseat` to `false` for a seat held
through a group and for an agent a person invited.

Known limits:

* The tab has no address of its own.

## Actions

`<base-action>` runs an operation of a module from a snippet, without code of the module:

```html
<template data-aspect="tasks:mine" data-type="tasks:Task">
  <span data-attr="subject"></span>
  <base-action op="tasks/complete" params='{"id": "{id}"}'
    data-confirm-label="tasks-confirm-complete" confirm="Mark as done?">Done</base-action>
</template>
```

`op` is `module/op` (`module:op` is accepted too); `params` is JSON where `{id}` (the node's object)
and `{<key>}` (an attribute of the aspect node) are filled in; a string that is exactly one
placeholder keeps the value's type. The button calls `POST /v1/modules/{module}/ops/{op}` with a new
`Idempotency-Key` per run; the server checks the operation as any order. The frame sets the property
`context` (`{id, attrs}` of the node) when it fills the template. An error is shown next to the
button with its hint; a refusal `room.protected` also links the protecting room beside it, until
the operation is sent again (see [Objects write-protected by a room](#objects-write-protected-by-a-room)). After success the answer of the operation is shown under the button (events,
all bubbling: `started`, `done` with the answer as detail and `failed` with the error message), and
the frame reads again what the operation changed (see "Shown again after an operation"). When that
includes the node, it is loaded again and the answer is shown once more under the same button (when
the node cannot be read any more, for example because the operation deleted it, the answer is shown
under the error). While a form is open in the detail pane, the node is not loaded again and the
answer stays under the button; it is not kept for a later reload, so it does not reappear after the
form is saved or cancelled. `confirm` (optional) asks first, `appearance` sets the button style
(default `outline`). `data-confirm-label="<key>"` names the question as a text of the module's
`.ftl` files (the module of `op`), asked in the user's language; `confirm` is the fallback when the
key has no text. If neither gives a text, the key itself is asked: a confirmation is never skipped.
The frame takes a module's texts from `GET /v1/modules` (`i18n`); the server currently sends them
only for modules with browser code, so for a module with templates only, `confirm` is what is asked
(the same holds for `data-label` in pages and `data-title-key`).

### Operation form

`<base-operation-form>` runs one operation of a module with parameters typed in by the person. It
is registered by the frame for every page and snippet; module code also gets the class
`BaseOperationForm` (and `BasePrincipalPicker`, see below) from `@i3cm/ui`.

```html
<base-operation-form operation="mail:createMailbox" submit-label-key="mail-create" submit-label="Create"
  confirm="Create this mailbox?" dry-run-param="dryRun" schema='[
    {"name": "name", "labelKey": "mail-name", "label": "Name", "kind": "text", "required": true},
    {"name": "access", "label": "Access", "kind": "enum", "default": "imap",
     "options": [{"value": "imap", "label": "IMAP"}, {"value": "deposit", "label": "Deposit"}]},
    {"name": "server", "label": "Server", "kind": "text", "hint": "host or host:port"},
    {"name": "password", "label": "Password", "kind": "secret"},
    {"name": "readers", "label": "Readers", "kind": "principals", "multiple": true},
    {"name": "fetch", "label": "Fetch mail", "kind": "boolean", "default": true}
  ]'></base-operation-form>
```

Until the kernel declares parameters of operations, the page sets the schema.

Attributes:

- `operation`: `<ns>:<op>` (`<ns>/<op>` is accepted too). The form sends
  `POST /v1/modules/{module}/ops/{op}` with the parameters as JSON and `X-I3cm-Request: 1`.
- `schema`: the fields as JSON. The property `schema` (a list) goes before the attribute; setting it
  to null goes back to the attribute. A schema that is not JSON, or that names a kind not listed
  below, shows an error instead of fields and offers no button; `submit()` then fails with the
  error id `form.bad_schema`. A field without `kind` is `text`.
- `submit-label-key` (a key of the module's texts) or `submit-label`; default "Run".
- `confirm` and `data-confirm-label`: a question before sending, as for `<base-action>`.
- `dry-run-param`: the name of a boolean parameter of the operation. A second button "Dry run" sends
  it as `true` (also when the schema has a field of that name: the dry run overrides it), asks no
  question, keeps the fields and shows the answer. The normal button sends the value of that field
  when the schema has one, else `false`.
- `keep`: the fields keep their values after success. Without it they go back to `values` as set
  last and the defaults, which is also what `reset()` does.

A field is `{name, label | labelKey, kind, required?, default?, hint? | hintKey?, options?,
multiple?, refType?, include?}`; `labelKey`, `hintKey` and the `labelKey` of an option are keys of
the module's texts (the module of `operation`), with `label` and `hint` as fallbacks. Kinds:

| kind | input | sent as |
|---|---|---|
| `text`, `textarea` | a line, several lines | the text |
| `number` | a line: decimal digits, an optional sign and one decimal separator (`,` or `.`); no exponent, no hex, no thousands separators | a number |
| `boolean` | a checkbox | `true` or `false`, always sent |
| `enum` | a list of `options` `[{value, label \| labelKey}]`; with `multiple` checkboxes | the value, with `multiple` a list of values |
| `date` | a date; a preset value is checked too | `YYYY-MM-DD` |
| `secret` | a password field | the text; never preset, never in `values` |
| `principals` | a search of people and groups (`include`: `"person"`, `"group"`, `"drone"`; default person and group) | an account or group id, with `multiple` a list |
| `ref` | a search of objects of the type `refType` | an object id, with `multiple` a list |

Only fields that are set are sent: an empty optional field is left out, a boolean always goes.
A required field that is empty, a number that is none, a date that is not `YYYY-MM-DD` or a value
outside the options stop the sending; the message stands at the field, which gets `aria-invalid`, and the focus moves to the first
such field. Each field has a label, and its hint and its message describe it (`aria-describedby`).
The form is one column and fits a width of 390 px.

Every sending carries a new `Idempotency-Key`. When the end of a request is unknown (no answer, a
network failure; `409 idempotency.in_progress`, the same sending still runs there; or a 502, 503
or 504 without an error id, from a gateway behind which it may have run), sending the same values
again repeats it with the same key, so it cannot run twice. A dry run has keys of its own, so a
dry run in between does not change the key of the repeat. Changed values are a new sending with a
new key. `reset()` drops a key kept for a repeat: the next sending is a new one, even with the
same values. A secret is emptied after every other answer of the server to a real sending,
success or refusal; it stays filled after a request whose end is unknown (for the repeat) and
after a dry run, whatever the dry run answered. After success the form goes back to
`values` as set last and the defaults unless `keep` is set, and shows the answer under the buttons
as `<base-action>` does ([Answer of an operation](#answer-of-an-operation)): downloads through the
frame, and "Open" goes to the object. The form loads `<base-action-result>` itself, so it shows
the answer outside the frame too. Unlike `<base-action>`, the frame does not show the node or the
tree anew after `done`; a page that shows what the operation changed reads it again itself.

Errors are shown by the form: the core's text with its hint above the fields; a message at the field
named by `params.field`, which takes the focus; for a refusal `room.protected` the link to the
protecting room beside it. The server checks the rights; the form checks nothing beforehand.

Properties: `api`, `t`, `mt`, `open` and `save` (the authenticated fetch, the frame's texts, the
texts of the module of `operation`, "Open" of the answer with an object id, the download of a file
of the answer), `schema`, `values` (read: the values of the fields without secrets, picked fields
as ids; set: fills the form, missing fields take their default, secrets are not taken). A form
asks the frame for `api`, `t`, `mt`, `open` and `save` when it is connected without `api`, in a
page, a node's snippet or put in later by module code: it fires the bubbling, composed event
`i3cm-operation-form`, and the frame answers by setting them, once per request. When the attribute
`operation` changes, the form asks again, and the frame sets `mt` to the texts of the new module;
a form whose `api` module code set itself keeps it, with `t`, `open` and `save`, and gets only
`mt`. Forms already in a static page when the frame starts are wired once at its start (shadow roots
are not searched then: a form connected in one before the frame starts is wired by its module code). Module code
outside the frame sets the properties itself (a form that has `api` asks nothing). The frame
cannot reach a form inside a closed shadow root: module code that puts one there sets its
properties itself.
Without `api`, `submit()` fails with the error id `form.no_api` and says so in the form.
Methods: `submit()`, `dryRun()`, `reset()`; `ask(question)` is the question before sending
(`window.confirm` by default) and may answer `true` or `false` or a Promise of it, which the form
awaits. The body is fixed before the question is asked, and exactly that body is sent after a yes.
While the question is open nothing else is sent, the fields and buttons are disabled, and setting
`values` or calling `reset()` waits: both take effect when the question is answered (before a yes
sends the body fixed earlier, so a form without `keep` goes back to the new `values` after
success). Events, all bubbling and composed: `done`
with `{result}`, `failed` with `{error: {id, params, hint}}` (and `dryRun: true` for a failed dry
run), `dry-run` with `{result}`. The message above the fields and the answer are live regions that
change only when what they say changed, so the same message is not announced twice.

`<base-principal-picker>` is the search the `principals` and `ref` fields use, also on its own: a
labelled text field (`role="combobox"`) that searches as one types
(`GET /v1/types/{t}/objects?q=…&seats=false`, one request per type: `base:PersonAccount`,
`base:Group`, `base:DroneAccount`; on a server whose lists do not take `q`, the first page filtered
in the browser), hits in a `listbox`, each shown by its name (see
[Names of entries and objects](#names-of-entries-and-objects): the objects of each page are read in
one `POST /v1/objects/batch`) and never by an id, and the
choices as chips whose button (or Delete and Backspace) removes them. The list is expanded only
while it shows hits. When the focus leaves the picker, or on Escape in the text field, the list
closes, and a search that waits for the pause after typing or is on its way is dropped, whether the
list was open or not (Escape with nothing open or pending goes on to what is around, so also while
the text is shorter than a search needs: nothing waits then, and the list closes at once); so is an
answer that comes after a choice was made, and a search overtaken before its objects were read
reads none. Enter in the text field never sends a surrounding
form: with the list open it chooses the first hit (the active option), else it does nothing. Once
the person types on, the hits shown are stale until the new search answers: the list stays visible
but dimmed (`aria-busy="true"`), it has no active option (`aria-activedescendant` is removed), and
Enter chooses nothing. Drawing the picker again keeps the chips and options of entries that stay,
so a focused chip button or hit keeps the focus; when its entry is gone, the focus goes back to
the text field. While the picker is disabled (a surrounding form sending or asking), a search
opens no list.

Attributes `multiple`, `include` (`"person group drone"`, default person and group), `ref-type`,
`field-id` (the id of the text field, for a `<label for>`) and `label`. Properties `api` and `t`;
`include` (a list of kinds; it goes before the attribute, null goes back to it); `value` (ids, each once; preset ids are shown
with the name `GET /v1/objects/{id}` gives them, in the order of [Names of entries and
objects](#names-of-entries-and-objects), an id without a readable name as "(no name)" or
"(not readable)", never as the id; the picker remembers this per id until `api` changes, so the
same ids set again are not read again); `chosen` (`[{id, label, kind}]`, `label` null without a name,
read only); `invalid`, `describedBy` (the ids that describe the text field) and `disabled`, which
a surrounding form sets (setting the same value again draws nothing). Events, bubbling: `change`
with `{value}` after each choice or removal (the text field's own `change` does not leave the
picker); `resolved` with `{chosen}` when names of preset ids were read (the value is unchanged; the
form keeps the names, so it does not read them again when it is built anew). A picker of its own,
connected without `api` and not inside a `<base-operation-form>`, fires the bubbling, composed event
`i3cm-principal-picker`, and the frame answers by setting `api` and `t` (not over an `api` module
code set itself); such pickers already in a static page are wired once at the frame's start, and
the pickers of a form get them from the form. Without `api` a search shows "This search is not
connected to the server." instead of an empty list; the message goes when `api` is set.

### Names of entries and objects

A list of a type (`GET /v1/types/{t}/objects`) names each entry by the name rule of the listed
type, rendered with the attributes of that type and of its guaranteed hosts (`@requires`,
`@imprintsOn`), not with those of its supertypes or of other types attached to the object. For
the kernel's own types this is often not a name: `base:PersonAccount` says "Login" (its rule names
`login`, an attribute of `base:Account`, a supertype), `base:Room` says "Room" (the name belongs
to `base:Structure`), and a type without a rule, such as `base:Carrier` or `base:Account`, says
its type name. `GET /v1/objects/{id}` and `POST /v1/objects/batch` carry no name at the top, only
`types` (each with the display name of that type, rendered with all readable attributes) and the
readable `parts`. The pickers therefore read the objects of each page in one batch and name an
entry (`displayNameOf` in `lib/display-name.js`), taking the first of these that gives a name:

1. asked for a structure type of the kernel (`base:Room`, `base:Folder`, `base:Structure`, a
   picker's `ref-type`): the readable `name` of `base:Structure` (or of `base:Room` or
   `base:Folder` where `base:Structure` carries none), so a room is "Room P", not the
   rule `Room { $name }` rendered with it; a module's room type asked for goes on to step 2 and
   keeps its own rule;
2. the display name the object's answer gives a type, tried in this order: when no type or a
   principal type (`base:PersonAccount`, `base:Group`, `base:DroneAccount`, `base:AgentAccount`,
   `base:Account`, `base:Carrier`) is listed or asked for, `base:Person` first (a person is named
   as a person, whatever it was listed by) and then that type; when any other type is asked for, that type
   first (its own rule, also at a person) and then `base:Person`; after both the types of the
   principals' kinds (`base:PersonAccount`, `base:Group`, `base:DroneAccount`; the holder picker
   lists `base:Carrier`). A type name is never taken. For a principal type, whose rule has the form
   "word { $attribute }", a single word that is not among the words of the name the parts give is
   the rule rendered without its attribute and is skipped too; a module's type keeps its display
   name whatever its form ("Apollo", "K-1");
3. the name from the parts: `name` of `base:Structure` (a room or folder), first and last name of
   `base:Person`, `name` of `base:Company` or `base:Group`, `key` of `base:Registered` (a module's
   carrier, `<module>:<name>`), the `login` of an account;
4. the entry's own `displayName` (the list's text), unless it is a type name;
5. a `title`, `name` or `login` of the entry itself;
6. the display name the object's answer gives any type (one of its own first).

Steps 1 to 3 and 6 use the object; steps 4 and 5 use the entry itself. So where the object was
read and names the entry, an entry has the same name in a search, as a preset id and in the holder
picker, as long as the same type is asked for; an object not read, or one that names nothing, is
named by the entry.

Thus a group "Sales" with the rule `Group { $name }` is "Group Sales" in the search, as a preset id
and in the holder picker, and a person is "Anna Arendt" also where the account's login cannot be
read. A type name is one the entry names: the listed or asked type, the types of the entry and of
its object, the types of the parts; a text such as `acme:Main` that is none of them is a name. The
entry's id, and any text containing a UUID ("Login <uuid>"), is never a name; without one the entry
shows "(no name)". An entry whose object was not read (the batch answer names it `missing`, or the
batch read fails) keeps the text of the list. People are still listed as `base:PersonAccount`: the account is the principal that
holds rights and seats (`base:Account` extends `base:Carrier`), and it is attached to the person
object itself, so it has the person's id; a `base:Person` without an account is no principal.

### Answer of an operation

An operation answers any JSON, and the server passes it through unchanged. The fields below are a
convention of the browser UI: the frame gives them a meaning, other clients may ignore them.

```json
{
  "messageKey": "report.created",
  "messageArgs": { "count": 12 },
  "files": [
    { "object": "3f2b8c1e-6a4d-4e0b-9c57-1d2a7b8e9f10", "name": "report.pdf" },
    { "object": "3f2b8c1e-6a4d-4e0b-9c57-1d2a7b8e9f10", "text": "dms:mdplain" },
    { "name": "summary.csv", "mediaType": "text/csv", "base64": "YSxiCjEsMgo=" }
  ],
  "open": "3f2b8c1e-6a4d-4e0b-9c57-1d2a7b8e9f10",
  "rows": 12
}
```

* `message` (string): text for the person, shown as it is.
* `messageKey` (string) with `messageArgs` (object, optional): a key of the module's texts, shown
  as `t(key, args)` in the person's language; it wins over `message`. A key the module does not
  know (its text equals the key) falls back to `message`; without `message`, the key itself is
  shown. `messageArgs` is only read together with `messageKey`.
* `files` (array): one download button per entry. An entry is one of:
  * `{ "object": "<id>", "name"? }`: the content of an object, fetched with
    `GET /v1/objects/{id}/content`. The file name is `name`, else the one `Content-Disposition`
    names, else (the content has no stored file name) `download`.
  * `{ "object": "<id>", "text": "<ns:type>", "name"? }`: a text of an object, fetched with
    `GET /v1/objects/{id}/texts/{textType}`. This download names no file, so the name is
    `name`, else the part of the text type after the colon with an extension: `.md` for `md`
    and `mdplain`, `.html` for `html`, else `.txt` (`dms:mdplain` gives `mdplain.md`).
  * `{ "name", "mediaType"?, "base64" }`: small bytes in the answer itself, at most 1 MiB;
    `mediaType` defaults to `application/octet-stream`. A larger entry is not offered but shown
    as too large; put such bytes into an object and name that.
* `open` (string): an object id. An "Open" button goes to that object in the `_id` view through
  the address (`#a=_id&n=o:<id>`), so Back returns to the node. The visible label is just
  "Open"; its accessible name and tooltip carry the object id.
* `_written` (object): what the operation wrote. The server adds it; a module does not set it.
  It is not shown; the frame reads from it what to show again (see "Shown again after an
  operation").
* Every other field is shown as JSON under "Details". An answer that is not a JSON object (an
  array, a string, a number) is shown there as a whole, and an answer that is not JSON as text.

Rules of reading:

* Ids (`object`, `open`) must be UUIDs and text types must have the form `ns:name`. An entry of
  `files` that is not understood and an `open` that is no UUID are not offered; they stay
  visible under "Details".
* File names, from the answer or from `Content-Disposition` (also `filename*`), are cleaned:
  the reserved characters `\ / : * ? " < > |` become `_`; control characters, direction marks
  and overrides (U+200E, U+200F, U+202A–U+202E, U+2066–U+2069), leading dots and trailing dots
  and spaces are removed; the name is cut to 200 characters.
* An empty answer shows "Done.": `{}`, and also a success without a body, which counts as `{}`.
  No answer shows nothing: while the operation runs and when it was refused; a JSON `null`
  and a body that cannot be read show nothing either (not "Done.").
* Downloads go through the frame's `api`, so they carry the token and stay on the same origin.
  The button shows "…" while its download runs, with the accessible name "Downloading <name>"
  and `aria-busy`; an error of the download is shown in the answer with its hint.
* A download is saved as `application/octet-stream`, whatever the server called it, so the
  browser saves it and never shows it in a page of the origin; the object URL is revoked
  afterwards. This holds for the frame's save and for the component's own.
* The answer is announced to screen readers: its live region stays in place when a new answer
  is shown.
* The frame keeps the answer for one reload: when it has loaded the node again, it shows the
  answer under the button that ran the operation (found by its position in the template, `op`
  and `params`) and moves the focus to it. The answer is forgotten when another node is shown
  or the operation runs again; going back to the node does not show it. When the node is not
  loaded again, the answer stays under the button as it is.

The answer is shown by `<base-action-result>` (`ui/components/action-result.js`), which
`<base-action>` creates under its button. Properties: `api`, `t` (texts of the frame), `mt` (texts
of the module, for `messageKey`; without `mt`, `message` is shown even when `messageKey` is set),
`save` (`(blob, name) => boolean`, offers a file for saving) and `result` (the answer; set it
last; `null` shows nothing). The frame's `save` always offers the file; a `save` that answers
`false` (the component used on its own, without a document) is reported as an error and the
download does not count as done. Method: `focusResult()` moves the focus to the answer. Events:
`open` (detail: the object id) and `downloaded` (detail: the file name). The reading itself is in
`ui/lib/action-result.js` (`readResult`, `fileOf`, `fileName`, `sanitizeName`, `bytesOf`) and does
not fetch; `writtenOf`, `refreshPlan` and `matchEntries` there decide what is shown again. Its
tests are in `ui/test/action-result.test.mjs`.

### Shown again after an operation

After success the frame reads `_written` of the answer (see [api.md](api.md#orders)): `created`,
`updated`, `deleted` (object ids), `linked`, `unlinked` (link ids), `linkEnds` (those links with
their ends), `hidden` (the number of
written objects and links the caller cannot read) and `truncated` (the lists are cut). From it
the frame decides what to read again. A change the tree cannot place by id is called an
*unplaced change* below: an object was created, a link was made or ended, `hidden` is above 0
or `truncated` is set.

* **The node shown:** it is loaded again whenever anything was written: it may show children,
  tabs, grids or referenced values that the frame cannot match with what was written. This
  needs the node of the button to be still the one shown when the operation answers.
* **Tree entries:** after any write, these entries are refreshed, each only if it has loaded
  its children (it was expanded):
  * an entry whose children list an object that was updated or deleted;
  * an entry without an object (views and aspect roots, whose members may have changed);
  * the entry of the node the operation ran on (found by identity, by aspect and node, or by
    its object id), when the object of that node was written or there was an unplaced change;
  * the entry above each of these, for its count: above an entry without an object always,
    above the others when an object was deleted or there was an unplaced change.

  The tree is refreshed even when another node is shown by the time the operation answers.
* **Refreshing a tree entry:** its children are read again, following `I3cm-Next` until as many
  entries as were loaded ("Load more" included) are read again or the list ends, at most 20 pages
  more than were loaded, and matched with the entries there:
  * entries are matched by object id; files by node, name and, for files of the same name, their
    place among them in the listing; entries without an object id by node, else name;
  * labels and counts are updated in place (a count can appear or go), new entries are added;
  * entries that are gone are removed, unless the node shown is that entry or lies below it; when
    the cap stops the reading before the list ends and before as many entries as were loaded,
    nothing is removed (what was not read again is not gone);
  * the entries follow the server's order; an entry is moved only when it is out of place and
    keeps what is below it;
  * "Load more" goes when the list ends, appears when the list grew past a page, and shows the
    number of entries shown; it reads on after what is loaded at the time of the click (a click
    while the entry loads or is matched does nothing, and an entry already shown is not added
    twice); a failed "Load more" stays with the error and can be clicked again;
  * "(empty)" shows when the entry has no entries left and the list has ended;
  * expanded children and the selection stay;
  * an entry that is still loading is marked and refreshed once more when its load ends.
* **No `_written`:** nothing is known about what changed. The node shown is loaded again, as
  before; no tree entries are refreshed. The same holds for a `_written` that is not an object
  or has a key of the wrong type (a list that is not an array of strings, a `hidden` that is
  not an integer).
* **Nothing written:** a `_written` that names nothing shows nothing again; the answer stays
  under the button.

Ids are compared without regard to case. While a form is open in the detail pane, the tree
entries are still refreshed; the node is not loaded again.

Known limit:

* Links are named by link id only; the objects at their ends are refreshed where the server
  lists them as updated (not when they are hidden from the caller).

<a id="tool-pages"></a>

## Pages

Besides templates for nodes, a module brings **pages**: whole views that the frame shows in the
place of the detail pane, beside the tree. Each page belongs to one **level**, which says whom it is
for and where the frame places it. The server lists the pages a caller may see (`GET /v1/ui/pages`,
from 0.12.1), the frame's own pages (Modules, Drones, Devices) among them; the frame places them and
decides nothing itself. The frame ships with its server and needs this list: there is no other
source of pages. The single tool page of 0.11 is the page `main` at the level `work`. The decisions
of the frame about pages (the start, what an address shows, the re-checks of the list, the account
switch) are made in `ui/lib/pagenav.js`, without DOM and unit-tested with a fake `fetch`, clock and
history (`ui/test/pagenav.test.mjs`); `ui/frame.js` renders them.

This section describes what is built. The declaration, the list and the addresses stay with 0.13;
the places change (sidebar, administration tree, "My settings"), and the levels `app` and `tab`,
entries per instance and the object page are added: see
[The frame from registrations](#the-frame-from-registrations).

### Levels

| Level | Key | For whom | Place in the frame today | Place from 0.13 (planned) |
|---|---|---|---|---|
| Work | `work` | the module's users | a button in the header | a row of the sidebar |
| Own settings | `self` | every person, for themselves | the person menu | a tab of "My settings" |
| User administration | `useradmin` | who assigns its profiles | **Administration** in the tree | the administration tree |
| Module administration | `moduleadmin` | who sets up the module | **Administration** in the tree | the administration tree |
| Tenant administration | `tenantadmin` | tenant administrators | **Administration** in the tree | the administration tree |
| Operation | `operator` | the operator of the instance | not in the tenant frame | not in the tenant frame |
| App (planned, from 0.12.x) | `app` | the module's users | — | a window of its own, opened from the app launcher |
| Object tab (planned, from 0.13) | `tab` | who reads the object | — | a tab of the object page |

A module needs none of the levels; most have a `work` page at most. A level is a place and an
audience, **not a right**: what a page may do is still decided by the server for every order, and
who sees a page is decided by its `requires` ([modules.md](modules.md#pages)), not by its level.

Generic pages for the user administration and the tenant administration of every module, which no
module has to build itself, are planned from 0.13, and so is a generic settings tab for every module
with a `settingsType` (see [What a module registers](#what-a-module-registers)).

### Declaring pages (from 0.12.1)

A module declares its pages in `module.ts`; the declaration, who sees a page (`requires`) and what
`typecat` and the server check are described in [modules.md](modules.md#pages), which is
authoritative. Before 0.12.1 there is neither the declaration nor `GET /v1/ui/pages`. The frame
needs of a declared page only its template (next section) and its entry in the list:

```ts
// i3cm/module.ts (excerpt; the profile and the type are declared by the module)
export const pages: PageDef[] = [
  { name: "main", level: "work", title: "Overview", titleKey: "example-page-main", icon: "overview.svg" },
  { name: "settings", level: "self", title: "Settings", requires: { profiles: ["user"] } },
  { name: "setup", level: "moduleadmin", title: "Setup",
    requires: { may: { art: "write", type: "example:Config", room: "example" } } },
];
```

`title` is required, `titleKey` (a text of the module's `.ftl` files) optional; `icon` (a file of
the module's `ui/icons/`) is required on `work` pages. There is no field
for the order: within a level a module's pages are listed in the order it declares them.

### The template of a page

The body of a page is a `<template>` in the module's file (`i3cm/ui/<ns>.html`, served as
`modules/<ns>.html`):

```html
<template data-page="example" data-name="setup">
  <example-setup></example-setup>
</template>
```

`data-page` is the module, `data-name` the page. A module file brings only the pages of its own
module: a page template whose `data-page` names another module is ignored, with a warning in the
browser console. A template **without** `data-name` is the page `main`, the tool page of 0.11:

```html
<template data-page="studio" data-title="Studio">
  <base-source-workbench container-type="studio:ModuleSource" name-attr="name"
    file-type="studio:SourceFile" path-attr="path" file-end="files"
    file-reference="studio:SourceFile.module" room="studio" check="/v1/catalog/check">
  </base-source-workbench>
</template>
```

* **Without a declaration:** from 0.12.1, when a module declares no `pages` but has such a template,
  the server lists it as `main` at the level `work`, for every signed-in account while the module
  is active and brings aspects or browser code ([modules.md](modules.md#pages)). A module of 0.11
  needs no change.
* **Title:** the server resolves it, in the language the frame sends as `Accept-Language`. The
  frame shows the `title` of the listed entry as it is (`titleKey` is only a hint) and does not
  read the template for it. `data-title-key="<key>"` (a text of the module's `.ftl` files) and `data-title`
  (plain text) on the template are what the server reads for a page without a declaration.
* **Content:** the page is built from components (see the recommendation above on code in
  snippets). The frame hands every element of the page that has an `api` property its authenticated
  `fetch`, so all data still comes from the public API. Custom elements of the module also get
  `context` (`null` on pages, except for a page opened for a node, see Addresses), `lang`,
  `theme`, `t` and `catalog` (see "What a component gets").
* **`data-label`:** an element with `data-label="<key>"` inside a page template gets the module's
  text for that key (from its `.ftl` files, in the user's language), which replaces the element's
  whole content; without such a text the element keeps its own content. This differs from node
  templates, where `data-label` names the label of an aspect attribute (or the text
  `<ns>-<aspect>--label-<key>`).

### `GET /v1/ui/pages` (from 0.12.1)

For a signed-in caller of a tenant ([api.md](api.md#pages-of-the-user-interface)). The server
answers only the pages this caller may see, with titles in the caller's language
(`Accept-Language`). They are sorted by level (the order of the table above); within a level the
frame's own pages come first, then the modules' pages by module, a module's pages in the order it
declares them:

```json
[
  {"module": "example", "moduleTitle": "Example", "name": "main", "level": "work",
   "title": "Overview", "titleKey": "example-page-main", "icon": "/v1/ui/modules/example/icons/overview.svg"},
  {"frame": true, "name": "devices", "level": "self", "title": "Devices"},
  {"module": "example", "moduleTitle": "Example", "name": "settings", "level": "self",
   "title": "Settings"},
  {"module": "example", "moduleTitle": "Example", "name": "setup", "level": "moduleadmin",
   "title": "Setup"},
  {"frame": true, "name": "modules", "level": "tenantadmin", "title": "Modules"},
  {"frame": true, "name": "drones", "level": "tenantadmin", "title": "Drones"}
]
```

* `module`, `name`, `level`: as declared.
* `title`: the title as the server resolved it; `titleKey`: the key of that text in the module's
  texts (see the title rules above); `moduleTitle`: the module's title (the frame falls back to
  the module name).
* `icon` (from 0.13): the address of the page's icon (`GET /v1/ui/modules/{path}` with the path
  `<ns>/icons/<file>`, served without a token); absent when the page declares none or names a file the module does not carry.
  Show it as a CSS mask in the colour of the text, as the icons of default views.
* `"frame": true` marks a page whose code is in the frame, not in a module. The frame has `devices`
  (`self`, every account but drones) and `modules` and `drones` (`tenantadmin`, for tenant administrators). The
  server lists them so that one rule decides who sees a page, with their titles.
* A frame entry may also carry `module`: a page of the frame about one module. The planned generic
  pages are listed this way, as `{"frame": true, "module": "<ns>", "name": "profiles"}` (user
  administration) and `"name": "module"` (tenant administration). The frame places such entries
  and knows their address, but has no page for them yet.
* **Not listed:** pages of inactive modules, pages whose `requires` do not hold, and pages of the
  level `operator`, which never come to the tenant frame. A page the caller may not see is simply
  absent; there is no refusal that would reveal it.
* The answer carries an `ETag`; a request with `If-None-Match` is answered 304 when the list is
  unchanged (`Cache-Control: private, no-cache`).

The frame reads the list with a loader of its own (`ui/lib/pagelist.js`), not with `api()`: `fetch`
with `cache: "no-store"` and the `If-None-Match` of the last 200, kept in memory for the session
and forgotten with it (sign-out, a 401, an account switch by an invitation link), so a person
signing in after another never sends the other's. A 304 changes nothing; a 200 renders navigation
and menus anew once the module files of its pages are loaded. The list is re-checked one request
at a time: a trigger while one runs joins it (and returns once the list it brings is applied),
except a trigger after a change (an activation), which is followed by one more request:

* before the frame says "This page is not available.", unless the list was loaded or confirmed
  less than 10 seconds ago (so the start makes one request, also for an unlisted address);
* when the tab becomes visible after more than 60 seconds hidden;
* after the module console reports `activated`: then the
  frame first reads `GET /v1/modules` and `GET /v1/aspects` again, adds new aspects to the tree and
  loads templates, code and texts of modules not loaded yet. Code once loaded is not loaded again:
  a module whose version changed says "<module> was updated. Reload the page to use the new
  version." in the error bar.

A failed re-check keeps the current list and says "The list of pages could not be checked: …" in
the error bar; the next trigger asks again. A 401 ends the session and shows the sign-in screen, at
the start as on a re-check.

There is no fallback at the start: if `GET /v1/me`, `GET /v1/aspects`, `GET /v1/modules` or the
list of pages fails (also with 404, a server without the list), the frame does not start and the
sign-in screen names the request and the failure: the server's `error_id` and `description`,
"HTTP <status>, no error body", "network failure", or "the answer is not a list of pages"
(`describeFailure` in `ui/lib/failure.js`).

The frame takes the answer as it is (`readPages` in `ui/lib/pages.js`): an answer that is not a
list is an error, never an empty list. It leaves out what it cannot place: an entry without a
well-formed `name` (lower case), with a `module` that is not a module name (a letter, then
letters, digits, `_`, `-`, at most 64 characters; `ui/lib/names.js`), with an unknown level or the level
`operator`, with neither `module` nor `"frame": true`, and the second entry for the same page; one
`console.warn` per answer names the entries left out.

After reading the list, the frame loads the module files of the listed pages also for modules it
did not load before (modules without browser code whose aspects the caller does not read), so a
page does not depend on an aspect. A page of a module whose files are still loading waits for
them; it is not taken for a page without template.

Every answer belongs to the session it was asked in: a start, a re-check, the opening of a page or
the load of a module file that is answered after sign-out, a 401 or an account switch changes
nothing, and a start overtaken by a newer one renders nothing.

### Where the frame shows pages

*Built today, until 0.13. From 0.13 the places are the sidebar, the administration tree and "My
settings" (see [The frame from registrations](#the-frame-from-registrations)). Showing a page,
`data-module` and the notices for pages that drop out stay.*

`placePages` in `ui/lib/pages.js` sorts the list into its three places; `renderPages` in
`ui/frame.js` fills them.

* **Header:** one button per `work` page (`#pages`), in the order of the answer. Buttons that do
  not fit the width go, in the same order, into a menu "More" (`#more`) after them.
* **Person menu:** the name of the person in the header ("Account" when the server gives none)
  opens a menu (`<details id="person">`): "My settings" when the frame has a tab for it (see
  [My settings and My seats](#my-settings-and-my-seats)), then the `self` pages as links
  (`#self-pages`), the frame's own first (Devices, then Invite an agent when it is listed), then
  the modules' in the order of the answer, then Light/Dark (`#theme-toggle`) and last **Sign out** (`#logout`).
* **Equal titles:** when two entries of the header or of the person menu have the same title,
  each shows "<title> · <moduleTitle>".
* **Icons:** where the answer gives a page an `icon` (from 0.13), the frame shows it before the title, as a
  CSS mask in the colour of the text (see the icons of default views): on the header buttons (slot
  `start`), in "More", in the person menu, in the overview of Administration and on the page's
  item in the tree. The icon is decorative (`aria-hidden="true"`); the title stays the accessible
  name. Without `icon`, or with one that fails the frame's check (`iconPath`), the entry shows its
  title alone.
* **Menus:** the person menu and "More" close when an entry is chosen and with Escape (in both
  cases the focus goes to the menu's own button, the name or "More"), with a click outside and on
  sign-out. Each is a plain disclosure with links and buttons, without menu roles. The header
  button or menu entry of the page shown carries `aria-current="page"`.
* **Administration:** a node "Administration" at the end of the navigation tree, after the
  aspects. It exists only when the list has at least one page of the levels `useradmin`,
  `moduleadmin` or `tenantadmin`. Below it is one node per group: first "This tenant" with the
  frame's pages for the whole tenant (if the list has any), then one per module, named by its
  `moduleTitle` and sorted by it (ties by module name). The pages are the leaves below their
  group, in level order, within a level in the order of the answer. When the list changes, the
  node is updated in place: what is expanded, selected and focused stays.
* **Opening from the tree is activation:** a click on a leaf, or Enter on it, opens its page, also
  when the leaf is selected already, so a page left for a node opens again from its leaf. One
  gesture opens once: Enter and a click the tree component may derive from it count as one
  (`ui/lib/tree-activation.js`, which listens in the capture phase). Pages do not open on a change
  of the selection, and a selection the frame sets or clears itself (below) opens nothing; nodes
  of aspects open when the person selects them. Space only selects, as in any tree: Space on a
  page's entry opens nothing, and the selection goes back to the entry of what is shown.
* **Overview:** every click on the node Administration or on one of its groups (and Enter on it)
  opens the page Administration (`showAdmin`, address `#p=_/admin`): the same groups as a list of
  links, each entry with its level (User administration, Module administration, Tenant
  administration). The expansion toggles as for every tree entry: the first click expands and
  shows the overview, a second collapses and leaves it shown. The arrow keys expand and collapse
  without opening anything. A shown overview is rendered anew when the list changes.
* **A page of the administration** has a line above it that leads back to the overview:
  "Administration › <title>" for a page of "This tenant", "Administration › <moduleTitle> ›
  <title>" for every page of a module's group (the module's own and the frame's pages about the
  module). Only "Administration" is a link. The overview itself has no such line.
* **Showing a page** (`openPage`): the frame looks up the template with `data-page="<module>"` and
  `data-name="<name>"` (for `main` also the one without `data-name`; `templateOf`) and puts a copy
  into the page area (`#page`, `pageArea`). The page area lies in `main` in the place of the
  detail pane, which it hides; the tree stays visible beside it (above it in the narrow layout).
  Selecting a node in the tree shows the node in the same place again. The frame's own pages are
  functions of the frame (`FRAME_PAGES`). The focus stays where the person acted: on the tree
  entry, or on the header button.
* **The tree shows what is shown:** a page with a leaf under Administration selects that leaf and
  expands its group, however it was opened (tree, overview, link, address); the overview selects
  the node Administration; a page opened for the node that is selected (`&a=&n=`, below) keeps
  that selection, and a click or Enter on that entry shows its node again (the way back); any other
  page leaves no entry selected. The frame does not search or expand the tree for the node of an
  address.
* **`data-module`:** the page container of a module's page and of a frame page about one module,
  the detail pane of a module's aspect, the tree branch of a module's aspect and a module's group
  under Administration carry `data-module="<ns>"`; the frame's pages without a module carry none.
* **A shown page that drops out of the list** stays (unsaved input is kept), with the bar "This
  page is no longer available to you. Changes may be refused." above it. Navigating away removes
  it; coming back shows "This page is not available.". This bar and the notice "This object is
  not available to you." are live regions (`role="status"`) that are always in the page area, so
  a notice is announced when its text is set.

### Addresses

A page has an address in the fragment, so it can be linked and Back works:

| Address | Page |
|---|---|
| `#p=<module>/<name>` | the page `<name>` of a module |
| `#p=_/<name>` | a page of the frame: `_/devices`, `_/modules`, `_/drones`, `_/admin`, `_/settings`; planned: `_/my-modules` (from 0.12.x) and `_/agents` (from 0.13) |
| `#p=_/<name>/<module>` | a page of the frame about one module (the planned generic pages) |
| `#p=<ns>` | the address of 0.11; it means `#p=<ns>/main` and stays valid |
| `#p=<module>/<name>&a=<aspect>&n=<node>` | a module's page opened for a node |
| `#p=<module>/<name>~<instance>` | planned, from 0.13: a page for one instance (see [Instances](#instances)) |
| `#o=<id>[&t=<module>/<name>]` | planned, from 0.13: the object page, with a tab (see [Object page](#object-page)) |
| `#p=<module>/<name>&object=<id>` | planned, from 0.13: a page opened for an object as the action of a row (see [Display kinds](#display-kinds)) |
| `#a=<aspect>&n=<node>` (no `#p=`) | the node in the tree of all aspects; planned, from 0.13: redirected to the object page (see [Start and the Inbox](#start-and-the-inbox)) |
| `#tokens/new?purpose=personal-tool&label=<text>` | the frame's page to issue a token for a tool of one's own (see [Header and the frame's own pages](#header-and-the-frames-own-pages)); `#token=new&purpose=…&label=…` is read as well. The part after `?` is decoded like a query string (`%20` and `+` are blanks). A tool opens the path `/_/tokens/new?<query>`, which the UI image redirects to `/#tokens/new?<query>` |
| `…&fo=<id>` | beside a page (`#p=<module>/<name>&fo=<id>`, later `#o=<id>&fo=<id>`): the folder selected in a [`<base-folder>`](#building-blocks) of the page; reserved by the frame, a page does not use the name `fo` itself |

`pageKey` and `parsePageKey` in `ui/lib/pages.js` make and read the page part, `pageAddress` and
`readAddress` in `ui/lib/pagenav.js` the fragment. The frame writes `/` and `:` unencoded, as in
the table (`#p=example/main&a=tasks:mine&n=o:<id>`); only what would break the
`key=value&…` form is percent-encoded. It reads both forms. `pageHref` (for module code, see
above) encodes each value with `encodeURIComponent` and so writes `:` as `%3A`; such a link works
as well. An address given as a link or typed
in stays as it is while it names the page shown (`#p=studio` stays, and further parameters such
as `&v=` stay readable for the page); a button or a tree entry writes the page's own address.

* **History:** the buttons of the `work` pages, the entries under Administration in the tree and
  the links of the person menu and of the overview add an entry to the browser's history. Back to
  an address without a page and without a node closes the page and shows the detail pane again.
* **`#p=_/admin`** is not in the list. It is accepted only when the list has a page of an
  administration level, so a caller without one gets "This page is not available."
* **`#p=_/settings`** (My settings) is not in the list either. It is accepted only while the frame
  has a tab for it (today: My seats, with the feature `seats`).
* **Not listed:** an address of a page that is not in the list (unknown, not for this caller, not
  any more, or not an address at all) shows "This page is not available.", after a re-check of the
  list unless it is fresh (a malformed address without one). The frame does not tell these cases
  apart, as the server does not.
* **Node context:** with `&a=<aspect>&n=<node>` the frame reads the node
  (`GET /v1/aspects/{aspect}/node?node=`) and gives the page's components the `context`
  `{id, aspect, type, node, attrs}`, for an aspect of any module or of none: the only condition is
  that the caller can read the node, and that is the server's answer. A folder written as the
  kernel writes it (`f:<object id>:<key>`) and the root (`n=`, empty) of an aspect of
  `GET /v1/aspects` have no details and are not read: their context is
  `{id: null, aspect, type: null, node: {node}, attrs: {}}`. Any other node is read: the root of
  an aspect the caller does not read gets the notice below, a node without details the kernel
  refuses (400 `aspect.bad_node`, a malformed folder) gives `context` null without notice. A node the caller cannot
  read (403, 404, or an answer without a node) gives `context` null and the notice "This object is
  not available to you." above the page. A node that has no details (400 `aspect.bad_node`: a
  folder or the root of an aspect) gives `context` null without a notice; the server answers a
  malformed or unknown node the same way, so that gives no notice either. Another failure is named
  in the error bar. The page is shown in every case.
* **Listed, but no template:** a page the server lists whose template the frame did not find shows
  "This page of the module is missing: `<module>/<name>`" instead of a blank page.
* **Listed frame page the frame does not have:** "This page is not available in this version of the
  frame." Today this holds for every frame page about one module (`_/<name>/<module>`); below it
  the frame names the page with the module's title: "Profiles of <moduleTitle>", "<moduleTitle>
  in this tenant". Nothing else is requested for it.

### Operator pages

A page of the level `operator` is for the operator of the instance, who signs in with the operator
secret on the operator page (`operator.html`), not as a person of a tenant. The tenant frame never
shows such a page: the server does not list it there, and the frame drops it if it were listed.
The operator page deliberately loads no module code and no module templates (see Operator page
above), so for now an operator page is **declared, but not rendered** from a module template. The
server lists the operator pages of the loaded modules (`GET /v1/operator/ui/pages`); the operator
page does not read that list yet and shows none of them.

### Components for tool pages

* `<base-code-editor>`: plain text editor with highlighting (`language`: `typescript`, `html`,
  `plain`), line numbers, markers per line (`markers = [{line, severity, message}]`), `readonly`,
  and a `mode` word that the stylesheet maps to a background (`type`, `aspect`, `view`). The
  background is the CSS variable `--ce-bg` of the element, part of its contract: a page sets it
  (on the element or a rule for its own modes) to give the editor another background. The text
  is `value`, `dirty` says whether it differs from the value last set; `label` is the accessible
  name. Methods `reveal(line, column)` and `insert(text)`; events `change` (debounced) and `save`
  (Ctrl+S). It
  is a textarea under a highlighted copy, so editing, undo and input methods are the browser's.
* `<base-diagram>`: simplified UML class diagram of catalog types (`catalog = …`): boxes with
  attributes, references with both end names and cardinalities, generalisation, part-of, and
  dashed prerequisites. The context menu shows referenced or referencing types, hides a type or
  opens it (`open-type` event); `pick()` waits for the user to click a type. Boxes can be moved;
  with `storage-key`, shown types and positions are kept in `localStorage`. `label` is the
  accessible name (default "Type diagram"); it, the empty line, the hint of `pick()` and the menu
  go through `t` (see "Texts of the building blocks").
* `<base-issue-list>`: problems of a check (`issues`) sorted by severity, file and line, with a
  summary ("No errors", "1 error" or "{n} errors", "1 warning" or "{n} warnings") and an optional
  `note`; fires `reveal` with the chosen issue. The summary, the label (default "Issues"), the
  severities read to screen readers and "Nothing to report." go through `t`; `note` is shown as
  given.
* `<base-source-workbench>`: the three components put together for source files stored as
  objects with content: a container type per module, a file type with a path attribute. Left the
  packages of the catalog (types, aspects, profiles and rooms, and the module code: operations,
  hooks, schedules, named filters and carriers; the edited module writable, the others read
  only), in the middle the editor with the modes type (`types/`, `module.ts`),
  aspect (`aspects/`) and view (`ui/`), right the issues, above the diagram. Saving writes the
  contents of all changed files in one order (`content` operations, all or nothing); a new file
  is created, linked and filled in one order, a deleted one is an order too. The unsaved state of all files is sent to `check` (`POST /v1/catalog/check`, see
  api.md) after each change; its answer `{catalog, issues, positions}` feeds packages, diagram,
  issues and jumps to declarations (while there are errors the last good catalog stays).
  Without `check` (or if the server lacks it) the installed catalog (`GET /v1/catalog`) is shown,
  and declarations are found in the sources by name. Elements of other modules open read only
  from their sources (`GET /v1/modules/{name}/sources`). An operation, hook, schedule, filter or
  carrier opens `module.ts` at its declaration; a hook is listed as phase, event, watched type or
  filter and operation, a schedule as operation and rule, and each entry opens at its own
  declaration, also when several run the same operation. Modules and the files of a module are
  read in pages of 500, each object once by its id; a page without a new id ends the list, and
  after 500 pages reading stops with an error. "New module" takes a name by the rule of
  `i3cm scaffold` (a letter, then letters, digits, `_` or `-`, at most 64 characters), refuses
  any other, and writes the first `module.ts` with the name as a string literal. Its texts go
  through `t`, which it hands on to the three components; the bar takes its labels when the
  element is connected.

Module code builds its own tool page from the three components and the helpers `@i3cm/ui` exports
for them: `packages(catalog, editable)` (the modules of a catalog for a left column: names of their
types, aspects, profiles, rooms, operations, filters, carriers, hooks and schedules, the editable
module first), `fromCheckApi(issue, ownModule)` (an issue of `POST /v1/catalog/check` as
`<base-issue-list>` shows it), `positionOf(positions, kind, name, ownModule)` (where the check's
`positions` place a type or aspect), `modeOf(path)` and `languageOf(path)` (the editor's `mode` and
`language` for a source file) and `referenceSnippet(target, ownEnd, oppositeEnd)` (the declaration
"set reference" inserts). Module code does not import the components: the frame registers them
for every page.

The logic without DOM (catalog index, diagram model, layout, highlighting, issue conversion,
finding declarations) lives in `ui/lib/` and has unit tests: `node --test ui/test/*.test.mjs` (Node's test runner,
no dependencies).

## Layout

*Built today, until 0.13. Then the tree of all aspects ends: a tree is shown where a module's page
places `<base-aspect-tree>`, and an object opens on the object page (see
[Building blocks](#building-blocks) and [Object page](#object-page)).*

Left, a tree: the built-in views and every aspect at the top, children loaded when a node is
expanded, 50 at a time with "Load more", and Administration at the end (see [Pages](#pages)).
The children are paged by key: "Load more" (in the tree and in Contents) reads on with
`after=<I3cm-Next>` and is offered while the server sends the header, also after a short page; a
page left empty (its entries may not be read) is followed by the next one, at most 20 pages per
click; once a page carried the header, a page without it ends the list. A server that never
sends `I3cm-Next` is read on by offset after a full page. In the tree "Load more" also loads with
Enter and Space, the entry is `aria-busy` while it loads, and the focus moves from "Load more" to
the first entry added, else to the new "Load more", unless it was moved elsewhere meanwhile. A
failed "Load more" stays with the error and can be clicked again. "(empty)" shows
when a node has no entries and its list has ended. A relative link of an index is looked up in
at most 200 pages of children per step; when the name is not found there and the list goes on,
the index says "Not found in the first n entries:" with the link, else "Not found:".
Right, the selected entry, the module template if there is one, and tabs; or a page, which takes
the place of this detail pane while the tree stays:

| Tab | Source |
|---|---|
| Details | attributes from `node` (objects only) |
| one per aspect tab | `tab`: with `columns` a grid view, without a list view; a row opens its object; a [search slot](#the-search-slot) above it |
| Contents | the children of the node as a list view (also the type lists of `_type`), a [search slot](#the-search-slot) above it |
| Index | the Markdown index from `index`, rendered so that its content cannot act (see below); `[[target\|label]]`, `[[target]]` and relative links open their node (relative paths are walked with `children`, `/_id/<id>` opens the object in the `_id` view; a target that does not exist is reported above the index) |
| Files | the files of an object, with preview and download |
| Versions | `GET /v1/objects/{id}/versions`, past states from `GET /v1/objects/{id}?at=<version>` (objects only) |

Files are previewed by type (text, Markdown, sandboxed HTML, images, PDF) or downloaded; a file
entry of the tree shows only a Preview tab. Module code may add buttons next to the files
(`registerFileAction`). For an object the line under the title also names the locks on it
(`GET /v1/objects/{id}/locks`): an online office editing the content, or a lock with its mode,
"by you" when it is the caller's own, and when it expires.

The index and Markdown files are rendered by `ui/lib/markdown.js` (marked, then DOMPurify with a
fixed configuration: HTML only, no `style` tags or attributes, no SVG, MathML, frames, embedded
objects or form elements, no `data-*` attributes). Raw HTML in the Markdown is shown as text.
`[[...]]` is a link only outside code spans and code blocks. Every link is classified before it gets
an address: external `https:` links open in a new tab with `rel="noopener noreferrer"`, `mailto:`
links stay links, node targets are followed by the frame (in Markdown files they are text), and
everything else is shown as text with a note: addresses of the API on the page's origin (any path
below `/v1`, such as file downloads, also in other spellings such as `%76%31` or `V1`), other
absolute links to the page's origin, protocol-relative `//host` links, plain fragments and other
schemes (`javascript:`, `data:`, `http:`, ...). Images load only from relative paths on the page's
origin outside the API paths, without percent-escapes; any other image
is replaced by its alternative text. After sanitizing, links keep only `href`, `target`, `rel`,
`title` and `class`, images only `src`, `alt` and `title`.

An aspect folder (a sub node of an object declared with `folder: true`, node id `f:<id>:<key>`;
not to be confused with a folder `base:Folder` of the kernel, see [`<base-folder>`](#building-blocks)) has no
details on the server, so the frame does not ask for them and shows only Contents and Index. When
the details of any other node cannot be read, the error is shown above the tabs in place of the
module template; the tabs are still offered, for an object without Details and Files.

Known limits: the tree has no virtual scrolling (Fluent's tree renders every loaded item; paging
keeps it bounded); opening a node by link or address does not expand the tree to it; columns cannot
be resized; there is no data grid in Fluent Web Components, so `base-grid-view` renders a plain
table styled with the theme tokens. A few texts of the frame are English in every language: the
tab title "Preview" of a file, the lock line and the notes of "Sign out".

## Pages by level

**Status:** what [Pages](#pages) describes is built: levels, the declaration
([modules.md](modules.md#pages)), the list `GET /v1/ui/pages`
([api.md](api.md#pages-of-the-user-interface)), the places in the header, the person menu and the
node Administration, the page beside the tree, addresses, the re-checks of the list and the
frame's own pages. The server also lists the operator pages (`GET /v1/operator/ui/pages`); the
operator page does not read that list yet. That section is what holds; this one keeps only
what is still planned or proposed. The reasons are recorded in
[decision 0022](../decisions/0022-pages-by-level.md). Where the places of pages change with 0.13,
[The frame from registrations](#the-frame-from-registrations) holds
([decision 0048](../decisions/0048-modules-register-entries-the-frame-decides-how-they-behave.md)).

* **Generic pages per module (from 0.13):** the frame brings, and the server will list (not yet) for every active module,
  a user administration page ("Profiles of <module>": who holds the module's profiles, assign
  and remove within the rooms where the caller may grant them; the last tenant administrator
  cannot be removed; profiles whose `assign` is `"data"`, see [types.md](types.md#profiles), are
  not offered for assignment by hand) and a read-only tenant administration page ("<module> in
  this tenant": activation state, required modules, rooms, installation). No module has to build
  these. Until they are built the frame shows the note described under "Listed frame page the
  frame does not have" in [Pages](#pages). The user administration page waits for the kernel's
  answer formats.
* **Settings per person and module:** one settings object per person and module, in the person's
  personal room, created at the first write. The kernel's part is there: the types
  `base:PersonSettings` and `base:ModuleConfig`, `GET`/`PUT /v1/settings/{module}` and
  `GET /v1/modules/{module}/config` ([API](api.md#settings-of-a-person)); `GET /v1/modules` names
  each module's `settingsType`, `configType` and `color.start`. Planned from 0.13, not built: for
  a module with a `settingsType` the server lists the frame page `person-settings`, and the frame
  shows it as a tab of "My settings" with a form built from the fields of that type; the
  configuration is shown on the generic tenant administration page. Modules do not place a
  settings form themselves (see [Administration and My settings](#administration-and-my-settings)).
  Until then, and for anything beyond the form, a module's page uses its own component on these
  routes. Secrets do not belong in settings.
* **Module console** (see also [The two pages Modules](#the-two-pages-modules)), planned, not
  built beyond the first part: the Modules page shows, in three parts that load and fail on
  their own, the installed modules with activation (built; the only place of activation), the
  installations of the tenant as objects with their state and next step (requested, fetching,
  waiting for a restart, syncing, active, failed), and the catalog of what the operator offers,
  also as objects. Tenant administrators install modules there with "Install…" on the catalog;
  holders of `base:installer` may install too (through the API: the server lists the Modules
  page only for tenant administrators). Until that is built, the link to the operator page
  stays.
* **Operator pages** of modules are declared, and the server lists them for the operator; the
  operator page does not read the list yet, and whether and how their content is shown there is
  not decided yet (see [Operator pages](#operator-pages)).
* **Invite an agent:** a dialog that issues an invitation for an agent, with the person's own
  rights or read only, and shows the invitation once. From 0.13 the settings tab "Agents"
  replaces the page (see [Administration and My settings](#administration-and-my-settings)).
  Built as a simple page, "Invite an agent"
  in the person menu (the server lists it as `invite-agent` for people holding
  `base:agentInviter`): the person's agents with renew and revoke, and a form for a new one that
  shows the secret and the instance address once. The secret works once, within its lifetime (at
  most 60 minutes), for whoever has it: hand it to the agent only, through a private channel. If
  the list shows later attempts (`attemptsAfterUse` above 0), or you are unsure who saw it, revoke
  the agent and invite anew. The agent finds how to redeem it in `/guide/agents`. Still open:
  showing the copy before inviting (with `delete`, `freeze`, `place` and `remove` flagged), the
  finished prompt text (with the tenant and the end of the invitation), showing
  `attemptsAfterUse` and `redeemedAt` in the list, and a reactivate button.
* **Panes of agents:** the kernel routes `GET /v1/agents/{a}/pane` and
  `POST /v1/agents/{a}/pane/keys` to the module that runs the agent
  ([API](api.md#panes-of-agents)). Unlike the operator routes, the snapshot takes the device
  cookie, so a page of that module can show a pane with `api`; the server checks `read` on the
  agent's pane object and records who looked. Typing does not take the cookie nor a token made in
  a browser session (`pane.token_required`): page code of any active module runs in the same
  origin and could otherwise type into every pane the person may write. Input goes through the
  command line (`i3cm sendkeys`) or another client with a token of the person's own. A way to type
  from the browser, with a confirmation page code cannot give, is open. The frame has no pane
  component of its own: the module brings it
  ([0030](../decisions/0030-direct-operations-and-agent-panes-through-their-module.md)).
* **Not decided yet:** the answer formats of the user administration are assumptions until the
  kernel fixes them; the operator page's session and pages wait for the kernel.
* **Proposed, not decided:** the read-only page "<module> in this tenant"; for "Invite an
  agent", the validity period of an invitation, a list of the person's agents and invitations
  with "Extend" and "Revoke", and a page around the dialog.

## The frame from registrations

**Status: planned.** Nothing in this section is built yet, in the frame or in the kernel, unless a
line says so. It describes the frame as it is decided
([decision 0048](../decisions/0048-modules-register-entries-the-frame-decides-how-they-behave.md)).
Two steps lead there:

* **from 0.12.x:** additive parts that already work in today's frame;
* **from 0.13:** the switch of the frame. Until then the frame stays as the other sections
  describe it: the tree of all aspects, page buttons in the header, the person menu and the node
  Administration.

[Versions](#versions) lists what comes when. Routes that do not exist yet are written relative to
`/v1` in this section (`GET ui/apps`); a route written with its full path exists today.

Two rules stand above the rest:

* **The server decides, the frame shows.** Every list is filtered per caller. What a caller may
  not read is absent, and no count reveals it.
* **A module is not a view.** A module registers entries. The frame decides where they appear and
  how they behave.

### What a module registers

No kind is mandatory; a module may register nothing.

| Kind | Declaration | Place in the frame | Address | From |
|---|---|---|---|---|
| App | `apps[]` in `module.ts`; its target is a page of the level `app`, or a `url` | app launcher; opens in a new window | page app: `ui/app.html#p=<module>/<page>[~<instance>]` | 0.12.x (instances 0.13) |
| Work view | page of the level `work`, with `icon` | one row of the sidebar | `#p=<module>/<page>[~<instance>]` | 0.13 (today: a button in the header) |
| Administration view | page of the level `useradmin`, `moduleadmin` or `tenantadmin` | the tree under **Administration** | `#p=<module>/<page>[~<instance>]` | 0.13 (today: the node Administration) |
| Settings tab | page of the level `self`; or `settingsType`, for which the server lists the frame page `person-settings` | a tab of **My settings** | `#p=<module>/<page>[~<instance>]` | 0.13 (today: the person menu) |
| Section in a frame tab | page of the level `self` with `in: "_/<frame page>"` | a section inside that tab of **My settings**, not a tab of its own | the address of the frame page | declaration 0.12.x, shown 0.13 |
| Object tab | `tabs[]` in `module.ts`; its target is a page of the level `tab` | a tab of the object page | `#o=<id>&t=<module>/<page>` | 0.13 |

* **A work view is an activity, not a folder.** A row of the sidebar is something a person does:
  handle mail, file documents, do tasks. Folders, mailboxes and rooms are content of a work view,
  not rows of their own: one row "Mail" with the folder tree inside, not "Mail – Inbox" and
  "Mail – Sent". Instances with work of their own are the exception, such as one row per scanner
  station (see [Instances](#instances)).
* **App or work view:** an app is a surface of its own in a new window; a work view is work inside
  the frame. A module may offer both, with two pages.
* **Levels `app` and `tab`** are new. Pages of these levels are never listed in the sidebar; they
  are in `GET /v1/ui/pages` with their level, so that the frame can check and load them. Servers
  before these levels refuse a module with an unknown level: a module that uses them sets
  `minKernel`. Pages of the level `operator` never come to a tenant's frame, as today.
* **One address form:** `#p=` for every page. Where a page appears follows from its level. Stored
  links stay valid.
* **The frame registers nothing.** It shows fixed entries: the Inbox when it is listed,
  Administration, the settings tabs Devices, Agents and Modules, and the administration view
  Modules.
* **Generic pages (from 0.13):** for every active module the server lists the frame pages
  `{"frame": true, "module": "<ns>", "name": "profiles"}` (`useradmin`) and `"name": "module"`
  (`tenantadmin`), and for every module with a `settingsType` that the person sees
  `{"frame": true, "module": "<ns>", "name": "person-settings", "level": "self"}`.
  A module may bring pages of its own as well.
* **Reserved page names:** `person-settings` and `my-modules` join the names kept for the frame's
  own pages ([modules.md](modules.md#pages)).

```ts
// i3cm/module.ts (planned)
export const apps: AppDef[] = [
  { name: "station", title: "Scanner station", titleKey: "scan-app-station", icon: "scanner.svg",
    page: "station", instances: { type: "scan:Station" }, requires: { profiles: ["operator"] } },
  { name: "office", title: "Office", icon: "office.svg", url: { config: "officeUrl" } },
];
export const pages: PageDef[] = [
  { name: "main", level: "work", title: "Scan", icon: "scan.svg" },
  { name: "station", level: "app", title: "Station" },
  { name: "documents", level: "tab", title: "Scans" },
];
export const tabs: TabDef[] = [
  { name: "scans", for: "dms:Document", page: "documents", title: "Scans",
    count: { type: "scan:Scan", ref: "scan:Scan.document" } },
];
```

**Fields (planned).** The shapes follow the kernel's planned work; [modules.md](modules.md#pages)
will be authoritative once they are built.

`AppDef`, an entry of `apps` (from 0.12.x; `instances` and `url.instanceAttr` from 0.13):

| Field | | Meaning |
|---|---|---|
| `name` | required | The name of the app, unique among the module's apps; same form as a page name. |
| `title` | required | The title shown in the app launcher. |
| `titleKey` | optional | A text of the module's `.ftl` files that gives the title in the caller's language. |
| `icon` | optional | The icon in the app launcher; without one the frame takes the module's icon. |
| `page` | one of `page`, `url` | A page of the module with the level `app`; it opens in a window of its own. |
| `url` | one of `page`, `url` | `{ config: "<attribute>" }` or `{ instanceAttr: "<attribute>" }`: where the address is read from. `config` names an attribute of format URL of the module's configuration type (`configType`), `instanceAttr` one of the instance type. |
| `instances` | optional | `{ type, where? }`: one entry per readable object of the type (see [Instances](#instances)). |
| `requires` | optional | Who sees the app, in the form of a page's `requires`. |

`TabDef`, an entry of `tabs` (from 0.13):

| Field | | Meaning |
|---|---|---|
| `name` | required | The name of the tab, unique among the module's tabs. |
| `for` | required | The type or display kind whose objects get the tab; `"*"` only under the exception described under [Object page](#object-page). |
| `page` | required | A page of the module with the level `tab`; it is the tab's content. |
| `title` | required | The title of the tab. |
| `titleKey` | optional | A text of the module's `.ftl` files that gives the title in the caller's language. |
| `requires` | optional | Who sees the tab, in the form of a page's `requires`. |
| `count` | optional | `{ type, ref }`: the tab shows the number of objects of `type` whose reference `ref` points to the object. |

New fields of a page (`PageDef`):

| Field | | Meaning |
|---|---|---|
| `icon` | required on `work` pages (from 0.13), optional on others | The icon of a `work` page in the sidebar. `typecat` refuses a `work` page without one (`page.no_icon`) and an `icon` that is no checked file of the module's `ui/icons/` (`icon.missing`); the server never refuses a module for it. |
| `instances` | optional (from 0.13) | `{ type, where? }`: one entry per readable object of the type (see [Instances](#instances)). |
| `view` | optional (from 0.13) | `{ tree }` or `{ list }` instead of a template (see [Building blocks](#building-blocks)). |
| `in` | optional (from 0.12.x) | On a `self` page: the frame page whose section the page becomes (see [Administration and My settings](#administration-and-my-settings)). |

An `icon` is a file of the module's package. It is resolved like the icons of `@defaultView`
([types.md](types.md)): a checked SVG file.

### Apps and the app launcher

Planned from 0.12.x, without instances (additive; the frame is today's).

* The server lists the apps of a caller with `GET ui/apps`, by the rules of the list of pages:
  only apps whose `requires` holds, with titles in the caller's language and an `ETag`.
* **Programs outside the instance** (satellites) always come with a module of their own, which
  registers their app. The frame offers no apps from the configuration of drones.
* **Page app:** the frame opens the page in `ui/app.html`: a header with the name and the person
  menu, no sidebar, no app launcher.
* **`url` app:** the address comes from the module's configuration (`url.config`) or, per instance,
  from a URL attribute of the instance object (`url.instanceAttr`, from 0.13), never from the
  package. The frame opens only `https:` and `http:` addresses, and the server lists no other. The
  link opens with `rel="noopener noreferrer"`. A `url` app **never** gets a token.

### Instances

From 0.13. A module with `instances` sets `minKernel`.

A page or an app may carry `instances: { type: "<ns>:<Type>", where?: "<named filter>" }`. The
caller gets one entry per object of that type it may **read**. Instances are objects, so rights
hold per instance: who cannot read a station sees neither its app nor its view nor its tab.

* **No instance:** the entry is absent. No empty row, no placeholder.
* **Many instances:** the server lists at most 50 per entry, sorted by display name (default
  view), and then sets `truncated: true`. Only readable instances count.
* **Groups:** from 6 instances of one page the frame shows a group: one row with the page title
  that expands to the instances. With `truncated` the group ends with "All …", which opens the
  frame's list of the instances (display name and icon per instance, a search). A click there
  opens the instance in the same place: work view, app, administration view or settings tab.
* **Everywhere the same:** the group rule holds in the sidebar, the app launcher, the
  administration tree and My settings.
* **Address:** `~` separates page and instance (`#p=scan/station~<id>`). Object ids contain no
  `~`; the frame encodes the id with `encodeURIComponent` all the same.
* **Context:** the page's components get `context.instance`, the id of the object.
* **`where`** names a [named filter](#named-filters), not a free expression.
* **Re-check:** with instances the `ETag` of the lists of pages and apps depends on data. The
  frame asks again as today: when the tab becomes visible after more than 60 seconds, and after
  its own changes. A 304 saves the transfer.

### Sidebar

From 0.13. The sidebar (navigation rail) is on every screen, also on administration, settings, the
object page and the search hits. Only app windows have none.

* **Order:** at the top the Inbox; then the work views, in the catalog order of the modules and
  per module in the order it declares them; at the bottom **Administration**, only when an
  administration view is listed. When the height is short the middle scrolls; Inbox and
  Administration stay.
* **One title rule:**
  * the page title (the text of `titleKey`, else `title`);
  * per instance "page title – instance title"; inside a group the instance title alone;
  * two rows with the same title get the module's title in brackets after it.

  The addition "<title> · <moduleTitle>" of today's header ends with the switch.
* **Icon:** the `icon` of the `work` page. Without one the frame takes the module's icon.
  `typecat` refuses a `work` page without `icon` (`page.no_icon`, from 0.13); the server never
  refuses a module for it.
* **Collapsed:** only the icons, each with its title as tooltip and `aria-label`.
* **What is shown:** the sidebar marks the work view shown. An object page marks the work view it
  was opened from, a direct link none.

### Start and the Inbox

From 0.13.

The frame starts with the first of these that applies:

1. the link it was opened with (`#p=`, `#o=`, `#s=`, or an old node address, see below);
2. the work or administration view last used, if it is still listed;
3. the Inbox;
4. the first work view;
5. **My settings**, tab Modules.

**The view last used** is kept in the browser (`localStorage`), per account and tenant. Only a
page address `#p=…` is kept, never the address of a node or an object. Signing out does not
remove it. At the start the frame checks it against the list of pages; a view that is no longer
listed is skipped.

**Old node addresses:** an address `#a=<aspect>&n=<node>` without `#p=` is redirected to the
object page `#o=<id>` of the node's object when the node is an object node (`o:<id>`); the aspect
part is dropped. That includes the stable object address `#a=_id&n=o:<id>`. If the node is not an
object node (a node `o:<id>` whose id is not a valid object id counts as none), or the object
cannot be read, the node selection is dropped and the frame starts with item 2 of the list. In
both cases the frame replaces the history entry with the address of what it shows, so the old
address does not stay in the address bar and Back does not return to it. With `#p=` the address
is unchanged: a page opened for a node (see [Building blocks](#building-blocks)). Until 0.13
the frame keeps showing the node in the tree of all aspects.

**The Inbox** is the page that `@displayKind({ page })` names on the type `tasks:Task` (see
[Display kinds](#display-kinds)). The frame finds it by that declaration, not by a name.

* The server lists the page only for callers who may read `tasks:Task`. Without that right, or
  when the module is not loaded, there is no Inbox and the sidebar starts with the first work
  view.
* **From 0.12.x** the server lists the page already; today's frame shows it like every `work`
  page, as a button in the header. Pinned to the top it comes with the sidebar in 0.13.
* **Counter:** none before 0.13. With 0.13 it comes as `count` of the page and counts only what
  the caller may read.

### Administration and My settings

From 0.13.

* **Administration** opens one central tree of the administration views: "This tenant" with the
  frame's own views (Modules, Drones), then one group per module, as in today's node
  Administration (see [Where the frame shows pages](#where-the-frame-shows-pages)), which it
  replaces.
* **My settings** shows the pages of the level `self` as tabs: the frame's own (Devices, Agents,
  Modules) and one per page of a module. It replaces the links of the person menu.
* **Agents:** the settings tab Agents (`_/agents`) replaces today's page "Invite an agent".
* **Sections in a frame tab:** a page of the level `self` may carry `in: "_/<frame page>"`
  (declaration from 0.12.x, shown with My settings from 0.13). It is then not a tab of its own
  but a section inside that frame page: the section's title is the page's title, its content the
  page's template, in which building blocks are allowed. Listing, rights, `requires` and
  instances are as for any page: sections are filtered like any page, and `GET /v1/ui/pages`
  lists the page with `in`. The frame shows the sections after its own content, in the catalog
  order of the modules, ties by module name. The declaration is additive: a server that does not
  know `in` ignores the field, and the page is then a tab of its own in My settings. A module
  needs no `minKernel` for it. Example: two modules that
  manage agents each add a section to Agents instead of a tab of their own.

  Frame pages that accept sections:

  | Frame page | Tab |
  |---|---|
  | `_/agents` | Agents |

  `typecat` checks `page.in_unknown` (the target is not on this list) and `page.in_level` (`in`
  on a page of another level than `self`).

  ```ts
  // i3cm/module.ts (planned)
  export const pages: PageDef[] = [
    { name: "my-agents", level: "self", title: "Coding agents", in: "_/agents" },
  ];
  ```
* **Settings of a module, one way:** the module declares `settingsType` in `module.ts`. The
  server lists the frame page `person-settings` for it, and the frame shows it as a tab with a
  form built from the fields of that type. Every person reads and writes **their own** settings
  object of the type (one per person and module); nobody but guardians reads another person's.
  There is no settings form for modules to place themselves. A module that needs more registers
  a `self` page of its own.
* **Settings of a module for the tenant** stay its configuration (`configType`), shown on the
  generic administration view `module`.

### Building blocks

From 0.13, except `<base-aspect-tree>`, `<base-folder>`, [`<base-room-seats>`](#seats-of-a-room),
[`<base-room-protect>`](#write-protection-of-rooms),
[`<base-protected-by>`](#objects-write-protected-by-a-room) and
[`<base-my-seats>`](#my-settings-and-my-seats), which are built. A module puts building blocks into the
template of a page as custom elements. Attributes are text; an object comes from `context`. All
building blocks use the default views, the rights and the error display of the frame.

**`<base-aspect-tree>`** shows the trees of aspects in a page, made of the frame's own tree code:
entries, children paged by `I3cm-Next` with "Load more", "(empty)", `aria-busy` while an entry
loads (and on the `fluent-tree` while it is opened to a node), keyboard and roles of
`fluent-tree`. The frame registers it for every page; its decisions
are in `ui/lib/aspect-tree.js`, without DOM and unit-tested (`ui/test/aspect-tree.test.mjs`).

| Attribute | Syntax | Meaning |
|---|---|---|
| `aspect` (required) | `<ns>:<aspect>`, several separated by spaces, or `*` | the aspects whose trees are shown; `*` is every aspect the person may read (`GET /v1/aspects`, as the tree of all aspects) |
| `room` | `<room id>` | not supported yet: the tree shows every room the person may read, and the frame logs a warning in the console |
| `detail` | `pane` (default), `page` or `none` | the detail beside the tree, the object of an object node, or no detail of its own |
| `switch` | `tabs` | the selector of several aspects as tabs instead of a `<select>`; any other value, or none, is the `<select>` |

```html
<template data-page="wiki" data-name="main">
  <base-aspect-tree aspect="*" detail="none"></base-aspect-tree>
  <wiki-viewer></wiki-viewer>
</template>
```

* **Aspects:** named aspects are shown in the order of the attribute, each once; an aspect the
  person may not read is left out. `*` shows every readable aspect in the order of
  `GET /v1/aspects`. Without an aspect to show the building block says "No entries.".
* **Several aspects:** a selector ("View", German "Sicht") above the tree, a labelled `<select>`. Choosing an
  aspect shows its tree as it was left with its root marked as selected, sets `context` to null,
  dispatches `select` with null and adds a history entry `&a=<aspect>` without `n`.
* **Tabs:** with `switch="tabs"` the selector is a `fluent-tablist` named "View", one tab per
  aspect in the order of the aspects shown (see above), and the tree below it is the tab panel.
  Choosing a tab does what choosing in the `<select>` does; the address, Back and Forward,
  `select()` and the start mark the tab of the aspect shown without switching again, and make it
  the list's single tab stop; if the focus is on another tab, it moves to the tab of the aspect
  shown. The focus stays on the tab chosen. The arrow keys, Home and End choose the tab they move
  to at once, as a click does, and the arrows wrap around at the ends; Alt with an arrow is left
  to the browser (Back and Forward). A `change` event of the tab list that switches nothing (its
  start, the frame's marking) stops at the list; listen to `select`. Tabs suit a few aspects; tabs
  that do not fit on one line wrap onto the next. A building block taken out of the document and
  put back, or moved in it, builds its tab list anew, on the aspect shown: do not keep
  references to the list or its tabs. With one aspect there are no tabs, as
  there is no `<select>`.
* **Every node is selectable:** objects, groups, folders, files and the root of an aspect (the
  node `""`, its top entry). A selection gives the page's components `context` anew (every
  module element of the page outside the building block, and `<base-action>` its `id` and
  `attrs`) and dispatches the event `select` on the building block, with the context as
  `detail` (a `CustomEvent` that does not bubble; listen on the element). When `select` is
  dispatched, the new address is in `location.hash` already. The page is not built anew.
* **The entry selected, chosen again:** a click or Enter on it dispatches `select` again with
  its context read anew, and drops `q` (the search) from the address, so that a list of hits
  shown for it closes. This replaces the history entry (`replaceState`, no second entry for the
  same node); without `q` nothing is written.
* **Context:** `{id, aspect, type, node, attrs}`. For an object or a group the frame reads
  `GET /v1/aspects/{aspect}/node`, as for a page opened for a node: `node` is the node of that
  answer. The root of a shown aspect, a folder and a file have no details (the kernel answers
  400 `aspect.bad_node`), so nothing is asked: the context is
  `{id: null, aspect, type: null, node, attrs: {}}`, `node` being the entry of the listing
  (`{node, displayName, …}`; a folder the tree lists is taken as it is, whatever its id; a file with `file: true` and `name`, the name as the frame takes it,
  `name`, else `displayName`). A node the person cannot read (403, 404, an answer without a
  node) gives `null` and the notice "This object is not available to you." above the page;
  400 `aspect.bad_node` gives `null` without a notice; another failure is named in the error
  bar.
* **Address:** the selection is the page's `a` and `n` (`f` for a file):
  `#p=<module>/<page>&a=<aspect>&n=<node>`, the address of a page opened for a node (see
  [Addresses](#addresses)). A node the person selects adds a history entry (`pushState`), so Back
  returns to the node before. Without `a` at the start the building block completes the address
  with `&a=<first aspect>` and replaces the entry (`replaceState`). A new node drops `v`, `q`,
  `filter` and `all` from the address; the same node keeps them; every other parameter stays in
  its place. Selecting the node of the address writes nothing.
* **Back and Forward:** the building block marks the history entries it writes and the one it
  starts on (`history.state`, the address is unchanged). Going to such an entry of the page shown
  selects the node of its address (an address with `a` and without `n`: the root of that aspect
  marked, `context` null), sets `context` anew from it and dispatches `select`; it writes no address and the page is not built anew. The context is set also when
  the tree cannot be opened to the node. Any other change of the address, a link among them,
  builds the page anew, as before. An entry that other code rewrites with `replaceState` and a
  state of its own (or null) loses the mark; Back to it builds the page anew.
* **The start:** the building block reads the address in a microtask after it is connected,
  so a component of the page may preset `a` (or `a` and `n`) with `history.replaceState` in its
  `connectedCallback`. Without `a` the first aspect is shown, collapsed, its root marked,
  `context` null. With `a` of an aspect shown, its tree opens to the node of `n` (without `n` its
  root is marked, `context` null); the
  frame has read the context for the page already, and no `select` is dispatched. An address
  naming an aspect the building block does not show selects nothing; the page's context holds
  all the same.
* **The stable object address** `a=_id&n=o:<id>` (an object opened directly): the tree of `_id`
  is not searched for the object (its root lists every object); nothing is selected in it, and
  the node is read and its context set as for any other node. This holds at the start, for Back
  and Forward and for `select()` (which resolves to false). Other aspects are opened to the node
  as below.
* **The root marked:** an address with `a` and without `n` marks the root of that aspect, the
  same way after a switch in the selector, after Back or Forward to such an entry and at the
  start (a reload); `context` is null then, the root is not taken as the node selected.
* **Focus:** when a page with the building block is built anew by a navigation (an address
  typed, a link followed, Back from the object page), the focus goes to the entry selected, else
  to the tree, once the tree is opened to the node; only if the focus is on the body then, so an
  input that has it keeps it. This happens once per navigation: a building block connected later
  to the same page does not take the focus.
* **The expander:** a click on the chevron of the entry selected only expands or collapses it:
  no `select` again, and `q` stays in the address.
* **Opening a node:** the tree expands the chain of nodes above it
  (`GET /v1/aspects/{aspect}/path`) entry by entry and reads on with "Load more", at most 20
  pages per level. A node it does not find is not selected; the context is set all the same. A
  newer selection, a click of the person, a switch of the aspect and Back or Forward end an
  opening still running: it selects nothing.
* **`select(aspect, node)`:** selects the node from code, in the tree and as `context`, and
  resolves to whether the tree shows it. It writes no address and dispatches no `select`. An
  aspect the building block does not show changes nothing (false).
* **`context`:** the property always holds the context of the node selected, `null` while none
  is: after the start the context the frame gave the page for the node of the address, after a
  selection, Back, Forward or `select()` the one set then. A further building block of the page
  holds the context of its own selection.
* **Detail `pane`:** beside the tree, in a region named "Details", the title of the node and the
  module's node template, chosen by `data-aspect` and `data-type` (see
  [Frame and modules](#frame-and-modules)), filled as in the detail pane. It is read again when a component in it reports a change (`i3cm-changed`). The
  tabs of the detail pane (Details, Contents, Index, Files, Versions) are not shown yet.
* **Detail `page`:** an object node opens its object, with an entry of its own in the history.
  Until the object page exists this is the stable object address `#a=_id&n=o:<id>`; with 0.13 it
  is `#o=<id>`. Other nodes are selected as with `none`, but `select` follows the reading of the
  node, with its context.
* **Detail `none`:** the building block draws only the tree. A component of the page shows the
  node, from `context` or from the `select` event. `select` is dispatched as soon as the address
  is written, before the node is read (`GET /v1/aspects/{aspect}/node`): its `detail` is the
  context of a node without details (the root, a folder, a file) and null for a node that is
  read; `context` follows when the answer is there, as for the other details. The order is
  thus: the address, `select`, then `context`, for every node, the root, a folder and a file
  included, and for Back and Forward: in a `select` listener `context` of the page's components
  is still the one before. With `pane` and `page` `select` follows `context`. When a newer choice
  overtakes the reading of a node, only the newer context is set (with `none` each choice dispatched its
  `select`); when the reading fails, the failure is shown and `context` is null.
* **One per page:** only the first building block of a page reads and writes the address, marks
  history entries and sets the page's `context`. A further one logs a warning in the console and
  works on its own: it shows its first aspect, selects without an address, keeps its selection in
  its own `context` property and dispatches `select`, and leaves the page's context alone.
* **The view last used** (see [Start and the Inbox](#start-and-the-inbox)) keeps only `#p=…`,
  never `a` or `n`.
* **Not yet:** `room`; the tabs in the pane; signals in trees (`data-signal`, below); reading the
  tree again after a write.

**`<base-folder>`** shows a folder of the kernel (`base:Folder`) in a page: on the left the tree of
folders, on the right the list of what is filed in the folder selected, and with `detail="pane"`
the entry selected beside it. It is built and registered for every page; it appears only where
the server names the feature `folders` in `GET /v1/version`. Against a server without it the
block shows "Not available on this server" and asks nothing more; a version that cannot be read
(no answer, an error) is a failure with "Try again", not "not available" (it reads through
`serverFeatures(api)`, see [Features of the server](#features-of-the-server)). Its
decisions are in
`ui/lib/folders.js` and `ui/lib/uploading.js`, without DOM and unit-tested
(`ui/test/folders.test.mjs`, `ui/test/uploading.test.mjs`); the element is
`ui/components/folder.js`.

Words: a **folder** here is a `base:Folder` of the kernel, with compartments, subfolders and
filed objects. The kernel shows a folder to whoever reads its folder part (a right on
`base:Folder` or on its folder type, see [api](api.md)); subfolders and compartments move with
their folder, and an object is filed in a folder once (filing it again changes nothing). An **aspect folder** is a sub node of an object in an aspect tree
(`f:<id>:<key>`, see [Detail pane](#frame-and-modules)); the two have nothing to do with each
other. The routes below are the kernel's, written without their prefix `/v1`.

| Attribute | Syntax | Meaning |
|---|---|---|
| `folder` | `<folder id>` | the root of the tree; without it the roots are the readable folders without a parent |
| `detail` | `pane` (default), `page` or `none` | the overview of the entry selected beside the list, the object opened on Enter, or only the event `select` |

```html
<template data-page="dms" data-name="documents">
  <base-folder detail="pane"></base-folder>
</template>
```

* **Tree:** the root from `folder` (`GET folders/{id}`), expanded, below it first the
  compartments in the order of the folder type (`compartments`, their `title` in the person's
  language), then the free subfolders by title. A folder is read with `GET folders/{id}` and,
  where it says `hasChildren: true`, the first page of its subfolders
  (`GET folders/{id}/children`, `{children, next}`; the compartments are among them, each naming
  its `compartment` key). A subfolder is shown expandable unless its entry says
  `hasChildren: false`; it is read when it is expanded. Subfolders the person cannot read are not
  in the answer and not counted. Without `folder` the roots come from `GET folders?q=&cursor=`
  (`{folders, next, typeTitles}`), with a search field and "Load more". A root that belongs to an
  object (`of`, `{id, title}`) shows the object's title after its own ("Files · Smith Ltd"),
  also in the folder picker; where `of` has no title (the person cannot read the object) nothing
  is added, never the id.
  When a page of subfolders names a `next`, the tree ends them with "More subfolders…", which
  reads the next page (`GET folders/{id}/children?cursor=<next>`).
* **Cursors** of the folder lists (roots, subfolders, entries, also in the folder picker) are
  opaque: the block passes on `next` as it came and counts the pages it has read of each list. A
  cursor the server does not know any more (`folder.bad_cursor`) discards what is shown of that
  list and reads it again from its first page, as many pages as were wanted (those shown and the
  one asked for; reading anew after a change elsewhere the same count as before), in the server's
  order: entries gone since are gone, and the next "Load more" reads on from the new cursor. The
  compartments of a folder stay first. This happens once per reading; a second refusal, or any
  other failure of that reading, is shown as any other (`readPages` in `ui/lib/folders.js`). An
  answer for a list no longer shown (another folder chosen meanwhile) is dropped. The focus goes
  to the first entry not shown before, else to "Load more" or "More subfolders…" again, else to
  the last entry.
* **List:** `GET folders/{id}/items?cursor=&q=` (`{items, hidden, next, typeTitles}`), the
  entries with icon, title and type, "Load more" right after the list while `next` names a next
  page (the `cursor` of the next request); after it the focus goes to the first entry added. The
  type shown is the entry's `type` where the answer names it (the kernel names it on every entry
  of the folder lists and of `items`: the first type of its own the caller reads). With an older
  server, or where it is `null`, the type is a guess from `types`, which the kernel lists by name with the
  supertypes: the first type of a module (not `base:`), else the first kernel type other than
  `base:Folder`, `base:Structure` and `base:Room`, else the first. An object with several module
  types may so show one that is not its own; the entry's `type` avoids that. The type is
  labelled with its title from `typeTitles` (the type name where the answer gives none); the
  filter over loaded entries matches that title. A folder filed in another one (`folder: true`, which the kernel sends
  for a folder of any folder type) has a folder mark and an arrow. Opening it changes the block to that folder (a
  history entry) when it lies under the root; the tree does not descend into it. A folder outside
  the root opens as an object, as with `detail="page"`. A deleted entry that a
  frozen folder keeps (`deleted: true`) is struck through with "deleted", cannot be opened and
  offers nothing.
* **Entries the person cannot read** are a line below the list (`role="note"`), never a row:
  "{n} more entries you cannot read" below entries, "{n} entries you cannot read" for an empty
  list, and with a search "In all, {n} entries in this folder you cannot read" (`hidden` is
  always the count of the whole folder). Each has its singular; at 0 there is no line. "This
  folder is empty." only when the list is empty and nothing is hidden; a search without hits is
  said by the search slot ("No hits for “{q}”"), the line about hidden entries below it.
* **Search:** a `<base-search-slot>` above the list. Where the server's lists take `q`
  ([search slot](#the-search-slot)), the server searches; otherwise only the loaded entries are
  filtered. The text is not in the address; choosing another folder clears it, choosing the same
  folder again keeps it.
* **Head:** the folder's title, the way to it from the root as links (`path`), "Frozen" for a
  frozen folder, and for a folder that is a room as well (`coincident: true`) the mark "Room",
  reachable by Tab, named "Room" and described as "Whatever is filed here is shared with everyone
  who has rights in this room" (also its tooltip). A room with a kind gets the link "Seats" to
  the room's object, where the server names the feature `seats`. A room protected against
  writing gets the badge "Write-protected", and a lock in the tree (feature `room-protect`, see
  [Write protection of rooms](#write-protection-of-rooms)).
* **Address:** the folder selected is `fo=<id>`; without `fo` the root is selected. The block
  writes only `fo`: every other parameter keeps its place, also `q` and `v`. Choosing a folder
  adds a history entry (`pushState`, marked in `history.state`); Back and Forward select the
  folder of the address without building the page anew, but only between entries of the page
  the block stands on (the block keeps the page of its start, `p` or `o` of the address, and
  `owns()` compares it with the address shown; the frame asks `owns()` before it opens a page).
  Selecting the folder of the address writes nothing; a newer choice ends an older one still
  reading. To show a folder of a deep link, the block takes its way from the top from `path` of
  `GET folders/{id}` (the readable ancestors, without the folder itself) and the folder; the root
  and the reading block are decided on that way. A folder that is not under the root selects the root
  and the address loses `fo` (`replaceState`). Without `folder`, the top of the way is shown in
  the tree also when it is not among the roots loaded. Deleting a subfolder replaces the entry of
  the history with that of its parent. A folder the
  person cannot read, or one that is gone (404), shows "This folder is not available to you."
  with the link "To the root". With several blocks on a page, the one whose root lies on the way
  to the folder reads `fo`, else the first; `fo` is written by the block in which a folder was
  chosen last.
* **Detail:** `pane` reads the entry chosen (`GET objects/{id}`) into a region "Details" beside
  the list, with "Open"; `page` opens the object on Enter or a double click; `none` only
  dispatches `select`. The property `context` holds `{id, title, type, typeTitle, types,
  folder}` of the entry selected (`type` the name, `typeTitle` its title as in the list) (null while none is); `select` carries it as `detail`. The selection, `context`,
  `select` and the detail area change together; another folder selects no entry (`select` with
  null). Further properties: `selected` (the folder selected), `rootId` (the root),
  `uploading`; methods `owns()`, `cancelUploads()` and `stay(url)`.
* **Actions:** until the frame has a ribbon and context menus for all blocks, the block shows
  its actions as buttons above the list in two groups, "Object" and "Folder" (in this order),
  and the same entries in a menu of its own (the menu key, Shift+F10 or a right click).
  * an entry selected: "Delete object…" (group Object), "File in…", "Move to…", "Remove from
    folder" (group Folder);
  * a folder selected: "Add…", "Upload…", "New subfolder", "Rename", "Delete subfolder…" (group
    Folder). The root of the block and compartments are neither renamed nor deleted here.
  * "Remove from folder" and "Delete object…" are always two entries: removing never deletes.
    At a folder that is a room, the titles of the module's operations (`operations` of
    `GET folders/{id}`) replace the frame's words for filing, removing, new subfolder, renaming
    and deleting a subfolder, never "Upload…" or "Delete object…".
  * One action at a time: while one runs (also while its question is open) the buttons wait and a
    second click, a key held down or a second drop does nothing. A key or the menu on a folder of
    the tree that is not selected selects it first. Another folder closes the menu and an open
    question; another entry closes a question about the entry before.
* **`_may`:** the block uses only what the server sends: `_may` of the folder (`file`, `unfile`,
  `upload`, `mkdir`, `rename`, `delete`), of each entry (`unfile`, `delete`) and of each
  subfolder and root (`rename`, `delete`, `mkdir`; while the folder itself is not read). Only an explicit `false` leaves an entry out; a missing value is unknown, the entry
  is offered and the server decides. A frozen folder offers no filing, removing, uploading, new
  subfolder, renaming or deleting. A target not read yet (in the folder picker, under the pointer
  while dragging) is read when it is chosen or after 300 ms over it.
* **Routes:** Add… and File in… `POST folders/{id}/items {object}`; Remove from folder
  `DELETE folders/{id}/items/{object}`; Move to… between two folders that are not rooms is one
  order (`POST /v1/orders`: `unlink` at `items` of the source, `link` of `base:Folder.items` at the
  target), else filing at the target, then removing at the source ("Now in both folders." when
  the second step fails); New subfolder `POST folders/{id}/children {name}` (the order's answer
  names the new folder as `created.folder`, which gets the focus); Rename
  `PATCH folders/{id} {name}`; Delete subfolder… `DELETE folders/{id}`, after a dry run
  (`?dry_run=true`) whose lines are shown as for an object; Delete object… the same way as the
  Details tab (see [Object forms](#object-forms), Delete; the parts are shared in
  `ui/lib/delete-dialog.js`): the dry run, the question naming the object ("Delete {name}?")
  with its lines and the folder line, an answer that cannot be read checked by reading the
  object, a refusal with the references in the way and "Show all". Move to… sends its order with
  an `Idempotency-Key`. Dragging an entry onto a folder of the tree files it there in addition;
  dropping it on the folder it came from does nothing.
* **After filing:** Add… and File in… say "Filed in {name}." in the result line (an own write
  ends the result line of the one before, so an old "Filed again." does not stay); after File
  in… the focus goes back to the entry, which stays in the folder shown.
* **Pickers:** "Add…" lists the types the folder accepts (`accepts`; a selector "Type" when there
  are several) from `GET /v1/types/{t}/objects?q=&prefix=true`, else the search
  (`GET /v1/search?q=`, from the first word: "Type a word to search."). "File in…" and "Move
  to…" show the roots with a search and "Load more", and their subfolders on request (with "More
  subfolders…" as in the tree); a folder whose `_may.file` is false cannot be chosen, a room
  carries the mark "Room". Each picker's list has one tab stop and is moved with the arrows,
  Home and End; in the folder picker Right and Left expand and collapse. The selector "Type" of
  "Add…" and the candidates show the titles of the types from the folder's `typeTitles` (the
  type name where it has none).
* **Rooms (coincident folders):** removing asks first ("Remove from {name}? The sharing through
  this room ends. …"; Delete opens the same question) and offers no Undo; moving out of a room
  asks the same question first; filing, adding and
  dragging into a room ask once per action ("File in {name}? Whatever is filed here becomes
  visible to everyone with rights in this room."). Uploading asks nothing: a module builds such a
  question in its own page. Deleting a subroom is a neutral question without lines. After
  removing or moving out of a room the block reads the room and the object again: a room the
  person cannot read any more shows "This folder is not available to you.", an object the person
  cannot read any more adds "The object is no longer available to you." to the status.
* **Undo:** removing from a folder that is not a room says "Removed from folder." and shows the
  button "Undo" beside the status (not inside the live region) while `_may.file` of the folder is
  not false. It stays until the next own write of the block (an action cancelled keeps it) or
  another folder is chosen; Undo (or Ctrl+Z, not Ctrl+Shift+Z) files the entry again ("Filed
  again.", the focus on it). A refused Undo shows the server's text in place of the status (with
  the link to the protecting room for `room.protected`, see Refusals); the button goes, the focus
  goes to the list.
* **Refusals:** every refusal shows the server's text and hint below the list (a refused delete of
  an object in its question). A refusal `room.protected` also links the protecting room there,
  and beside a refusal said in the result line (a refused Undo, a delete refused after the
  selection has moved on) while that refusal stands there; a refused upload shows the server's
  text at the row of its file, without the link
  (see [Objects write-protected by a room](#objects-write-protected-by-a-room)). `folder.coincident`
  (the kernel changes a folder that is a room only through the room, and its `_may` offers
  nothing there) leaves the folder read only in the block;
  `folder.compartment_fixed` and `object.frozen` read the folder again; `folder.item_unknown`
  reads the list again and says "The entry is gone.".
* **Changes:** after an own write the block reads the folder and its list again and dispatches
  `i3cm-changed`; an `i3cm-changed` of another component reads them again as well, after a pause
  of 250 ms (a burst is read once) and with as many pages as were loaded.
* **Keyboard:** the tree is `role="tree"`, the list `role="listbox"`; each has one tab stop.

| Key | Tree | List |
|---|---|---|
| Arrows, Home, End | move, expand and collapse | move |
| Enter | select the folder | open (by `detail`) |
| F2 | rename (subfolders, not compartments) | — |
| Delete | nothing | remove from folder (a room: the question) |
| Shift+Delete | delete subfolder… | delete object… |
| Ctrl+Z | undo while "Undo" is shown | the same |
| Menu key, Shift+F10 | the menu of the block | the same |

* **Focus:** after removing or deleting an entry the next entry, else the one before, else the
  message "empty" (for an empty list with hidden entries the line about them); after Undo the
  entry filed again; after deleting a subfolder its parent in the tree; after a new subfolder the
  new subfolder; a question or picker cancelled returns the focus to what started it (the button,
  or the entry the menu was opened on). The buttons, the result line, the error line and the
  rows of an upload are kept from one drawing to the next, so the focus and the live regions
  stay.

**Uploading into a folder.** "Upload…" (several files) or files dropped on the list upload into
the folder selected; files dropped on a folder of the tree upload there. No upload is offered
where `_may.upload` is false. The batch asks for one upload token (`POST /v1/upload-tokens`,
see [api](api.md#uploads)); a file larger than `maxSize` is refused at once ("Larger than the
{max} allowed here."), without sending. Each file goes to the token's `url` with
`Authorization: Upload <token>`: up to `maxPartSize` in one request (`?single=1&mediaType=`,
`X-Filename`), larger ones in a session with parts. `mediaType` is the browser's type of the
file, else `application/octet-stream`. The pickup ticket is then filed with
`POST folders/{id}/upload {ticket, filename}`; the answer names `object` and `readable`. The
kernel has no such route yet and answers `_may.upload: false` for every folder, so the block
offers no upload until it has one; the route and its answer are the frame's expectation.

* One file after the other, each with a row: waiting, uploading {p} % (a `role="progressbar"`
  with `aria-valuenow`; a file sent in one request has no progress to tell: "uploading…", an
  indeterminate bar), filed, refused; "Cancel" (named with the file) for files waiting or running:
  a running session is ended, a ticket not filed is given back; a file whose ticket is being
  filed cannot be cancelled any more. At the end the status says "{n} uploaded, {m} refused".
  The rows of a batch that ended go when another folder is chosen.
* `readable: false`: "Uploaded; filed in a place you cannot read", not an error; the list is read
  again and the line about entries one cannot read grows.
* A refused filing leaves the ticket valid: the block gives it back
  (`POST /v1/tickets/release`) and shows the server's text at the file; the others go on.
* `upload.token_expired`: a new token, and the file goes on where it stopped (a session at the
  part that failed; again only after progress, at most 5 times a file); `upload.too_many`: wait
  (2 s), then go on, at most 30 times; `upload.staging_full`: the batch halts with the server's
  text and "Try again"; files filed so far are read into the list. A halted batch is not running:
  cancelling its files left ends it, and a new upload cancels them. A session that ends otherwise
  than complete (a refusal, waiting, a halt) is ended at the server (`DELETE …/sessions/{id}`).
* The bytes do not go through the frame's `api`: an expired upload token (401) does not end the
  person's session. The frame gives the block its API prefix (`apiBase`, only to `<base-folder>`).
  A `url` of the token that is a path is checked as every path of the API and put after it; an
  absolute one is used only at the origin of the API; any other (another origin, `//host`) refuses
  the file with "The upload address is not one of the API.". `Accept-Language` goes along.
* While a batch runs, every way the frame leaves the page asks "Uploads are still running. Leaving
  cancels them." first: a changed address (a link, Back, Forward), a page opened from the tree or
  the work bar, a node of an aspect selected in the tree, and a search from the header. A file
  already being filed (its bytes are sent) does not count: it cannot be cancelled and ends by
  itself. Confirmed, the uploads are
  cancelled and the frame goes on; declined, the page stays and the tree goes back to what is
  shown. After a declined Back or Forward the block writes the page's address again as a new
  entry of the history, marked as its own (`stay(url)`), so the next Back is again within the
  page. The question itself is `leaveRefused(blocks, {ask, url})` in `ui/lib/folders.js`. A block
  taken out of the page cancels its uploads (also when signing out), and closing the window
  warns (`beforeunload`).

**Not yet in `<base-folder>`:** the folder sections on the object page (they come with the
object page: the folders of an object from `GET folders?of=<id>`, one section per folder,
collapsed when there are several, and the section whose root holds `fo` expanded); the ribbon
group "Folder" of the frame (the block shows its own buttons and menu until then); several
entries selected at once; titles of attributes in the detail area (it shows their names); after
another component's change, the subfolders read with "More subfolders…" are read anew from the
first page.

**`<base-kind-list>`** shows the list of a [display kind](#display-kinds): filter chips, a search,
grouping, and rows from the default view plus up to two fields, with the links "Object" and the
row's action.

| Attribute | Syntax | Meaning |
|---|---|---|
| `kind` (required) | `<ns>:<Type>` | a type with `@displayKind` |
| `filters` | `<ns>:<name> …`, separated by spaces | these chips are set when the list opens; default none |
| `origin` | `<ns>:<Type>,…` or `-` | only rows that carry one of these module types; `-` only rows without one |
| `where` | an expression in the kernel's filter language | a further condition the person cannot switch off |
| `object` | `<id>` | only rows about this object: it carries the kind itself, or the row's `concerns` holds it |

```html
<template data-page="tasks" data-name="inbox">
  <base-kind-list kind="tasks:Task" filters="tasks:mine tasks:open"></base-kind-list>
</template>
```

**`<base-signal>`** marks a state with a signal class of the colour scheme, so that "overdue" or
"approved" looks the same in every module. Planned: the frame builds it together with the colour
contract of icons, at the latest with the other building blocks in 0.13.

| Attribute | Syntax | Meaning |
|---|---|---|
| `key` | `<signal>` | a fixed signal class |
| `attr` | `<attribute>` | the class follows the value of this attribute of the object, by the mapping of its type (below) |
| `surface` | no value | puts the signal's surface colour behind the element |
| `label` | text | replaces the display name of the class |

* **One of `key` and `attr`** names the class.
* **What it shows:** the icon of the class in the colour `--i3cm-signal-<key>` and its display
  name in `--i3cm-signal-<key>-text`. The name and its meaning (shown as `title`) come from the
  texts of the colour scheme.
* **The signal keys** are these 16: `approved`, `critical`, `done`, `draft`, `error`, `hint`,
  `info`, `locked`, `neutral`, `new`, `ok`, `overdue`, `progress`, `rejected`, `waiting`,
  `warning`. They come from the same source as the colour scheme; there is no second list.
* **Unknown key:** shown as `neutral`. **A value without a mapping:** no signal.
* **Never on the header of a module.**
* **Until it is built,** text inside the element is the fallback:
  `<base-signal key="overdue">Overdue</base-signal>`.
* **The mapping is declared once, on the type:** the annotation
  `@signals({ <value>: "<signal>", … })` on an enum or boolean attribute. `typecat` checks that
  the values belong to the enum (or are `true` and `false`) and that the classes are among the
  16 signal keys. The catalog carries the mapping with the attribute. A subtype inherits the
  mapping; a `@signals` of its own on the attribute replaces it. The declaration is planned from
  0.12.x, together with the markers of display kinds and the colour contract of icons; a module
  that uses `@signals` sets `minKernel`.
* **In trees:** a node template carries `data-signal="<key>"` or
  `data-signal-attr="<attribute>"`; `<base-aspect-tree>` evaluates it (planned, with `<base-signal>`).

```ts
// types of a module (planned)
@signals({ in_progress: "progress", waiting: "waiting", done: "done", cancelled: "neutral" })
status!: "open" | "in_progress" | "waiting" | "done" | "cancelled";
```

A value without an entry shows no signal; the calm normal state (`open` here) gets none. Which
signal fits follows the guideline of the colour module
([signal classes](https://github.com/i3cm-org/i3cm-farben/blob/main/docs/developer/signal-classes.md)):
`done` is work finished, `ok` checked and passed, `approved` released by a person, `warning` needs
action, `waiting` someone else is on it; `overdue` takes precedence over a status signal.

```html
<base-signal attr="status"></base-signal>
<base-signal key="overdue" surface></base-signal>
```

* **Short form without a template:** a page may carry `view` instead of a template:
  `view: { tree: "<ns>:<aspect>" }` or `view: { list: "<display kind>" }`. The frame then shows
  only the building block, so a module with one tree needs no template for it. `tree` names an
  aspect, `list` a type with `@displayKind`.
* **Not building blocks:** the object page and the settings form are pages of the frame. There is
  no `<base-object-view>` and no `<base-settings-form>` for modules.
* **Transition:** until the switch the tree of all aspects stays. With 0.13 it ends. A module
  without a `work` page is then reached only through the views of other modules, the object page
  and the search. A module that is reached only through the tree today needs a work view by then;
  the short form is enough.

**Planned: editing in the attribute view.** At first the attribute view only shows values;
"Edit" opens the form of the object. A later version will let a person change a value in place
where the value is a plain attribute of the node's own object (`self.<attribute>`) and the
person may write that object. Saving writes that one object against the version that was read.
If the object changed in the meantime, or a check of the kernel or of a module rejects the
change, the view says so and keeps the input. Values that come from other objects, providers,
expressions or queries stay read-only, as do values that a module maintains itself and groups
added by other modules. Frozen objects stay read-only.

### Display kinds

Declarations and checks from 0.12.x, the list from 0.13.

A **display kind** is a type of a base module marked `@displayKind`. Modules **carry** it on their
objects and declare `@displays(X, { action?, fields? })` on the carrying type. There is no mapping
onto a display kind without carrying it. For objects of one kind all modules so use the same list
and the same rows.

```ts
// the base module (planned)
@displayKind({ page: "inbox", filters: ["mine", "open"] })
export class Task { /* … */ }

// a module that carries it (planned): a mailing waits for approval while `tasks:Task` is attached
@displays(Task, {
  action: { page: "approve", requires: { profiles: ["approver"] } },
  fields: ["recipientCount"],
})
export class Mailing { /* … */ }
```

* **First `tasks:Task` and `dms:Document`.** The base modules give the display kinds task and
  document. A further type follows when its module builds its list; no type is marked ahead of a
  list.
* **Carried types:** `@displays(X)` also holds for a type whose objects carry `X` only for a
  time (an attached part type, a facet). `typecat` checks only that the type **can** carry `X`
  (`displays.cannot_carry`). The rows of a list are the objects that carry `X` now.
* **Several kinds:** a type may declare several `@displays`, one per display kind.
* **Inheritance:** `@displays` holds for subtypes (`extends`), which carry the kind as well. A
  subtype may override `action` and `fields` with a `@displays` of its own.
* **`by`:** in an answer each row names the carrying types as a list,
  `by: [{type, label, fields}]`. It is sorted by the catalog order of the modules, within a
  module by the order of the types in the catalog, ties by module name. The first entry carries
  the action. `by` names only types of active modules that the caller may read.
* **Row:** the default view of the module's type (name, icon) and below it the message of the
  kind (`subject` of a task), plus at most two fields of `@displays`. Modules bring no row
  component. The link "Object" opens the [object page](#object-page).
* **Row on an object the caller cannot read:** when the caller may not read the part of the
  module's type, the row shows only the fields of the display kind (for a task the subject, the
  due date and who is responsible) with the icon of the display kind: no default view of the
  module's type, no link "Object", no `by`, no action.
* **Action:** at most one per row. `action.requires` has the form of a page's `requires`; the
  server sends `action` only when it holds. Without `requires` there is no check ahead: the
  server checks the call, and the frame shows the error. `action.page` may be any page of the
  module's own, of any level, also `moduleadmin`. Two checks, one on each side: the server sends
  `action` only when `action.requires` holds, and the frame shows it only when the target page is
  in the caller's list of pages, which the frame has. The page gets the object as
  `context.object`, and the object is part of the page's address,
  `#p=<module>/<page>&object=<id>`, so Back and links work.
* **Completing:** a row with an action is completed only in that action and shows no checkbox. A
  row without one is ticked off in the list. The server marks such a row `complete: true`, only
  when the caller may write the part of the display kind **and** no type on the object declares
  an action, not even one the caller cannot read, **and** the task carries no `role`. A task with
  `role` (the usual case for a task a module attaches) cannot be ticked off by anyone; without an
  action its row then has neither checkbox nor action, and the link "Object" remains.
* **Attached part type:** a task a module attaches to an existing object with `role` ends
  **only** when the module detaches the type or the object is deleted. The server refuses setting "done" or "cancelled" on
  it (`tasks.status_reserved`, from tasks 0.7.0), for every caller; the history of the object keeps what happened.
  A task attached with `assignees` only is closed like any task (ticked off, `doneAt` set) and
  stays on the object, closed. Attaching or detaching `tasks:Task` on an object whose type belongs
  to another module is refused unless the caller may write the whole object or acts as one of the
  modules involved (`tasks.part_reserved`, from tasks 0.7.0).
* **Who is responsible:** attaching `tasks:Task` to an **existing** object without `role` and
  without `assignees` is refused (`tasks.no_responsible`). An object created together with
  `tasks:Task`, such as a step of a project, needs neither.
* **Central list:** the list of a display kind is a work view of its base module with
  `<base-kind-list>`. For `tasks:Task` that is the Inbox. A module's own work view may show its
  tree with a `<base-kind-list>` beside it.

<a id="named-filters"></a>

**Named filters.** They exist today: `export const filters` in `module.ts`, each
`{ type, where }` ([modules.md](modules.md)). A module names its own as `@name`, others as
`@ns:name`. They hold for the type and its subtypes and are part of the catalog
(`GET /v1/catalog`), not of a tenant. `instances.where`, the chips of a list
(`@displayKind({ filters })`) and the attribute `filters` take only such names, never free
expressions: only a named filter may follow references. The frame reads these chips from the
catalog; they reveal nothing about objects. The chips for kind and origin are built only from the
filtered list of modules and the `by` values of the answer.

**Query.** There is no second object route and no directory of kinds (no `GET kinds`): the
catalog already carries `displayKind` and `displays`.

* **0.12.x:** `GET /v1/types/{type}/objects` with `where`, as today, and the search.
* **From 0.13:** when `{type}` carries `@displayKind`, the same route also takes `sort`, `by` and
  `q` and answers the blocks `by`, `view` and `action` per row.

### Object page

From 0.13. The object page belongs to the frame. Its address is
`#o=<id>[&t=<module>/<page>]`. It is shown in the content area; the sidebar stays. "Open object"
leads here from the search, from lists, from links and from trees with `detail="page"`.

* **Fixed tabs:** Overview (default view, fields), History and Links.
  * **History** shows only entries about parts the caller may read, and field values only with
    the right to read the part; otherwise only "changed" with time and person.
  * **Links** shows only targets the caller may read. Others are absent and not counted.
* **Tabs of modules:** `tabs: [{ name, for, page, title | titleKey, requires?, count? }]` in
  `module.ts`. `for` names a type or a display kind, `page` a page of the level `tab`,
  `count: { type, ref }` the objects of `type` whose reference `ref` points to the object. The
  tab's components get the object as `context.object`, as do those of a page opened as the
  action of a row (see [Contract of a page](#contract-of-a-page)).
* **Whose types:** a module adds tabs only to types of its own or of modules it lists in
  `requires`; `typecat` checks it (`tab.not_required`).
* **Tabs for all types:** `for: "*"` is the **only exception**. It is allowed to a module whose
  tab shows its **own** objects that point to the object through a reference to `AnyObject`;
  `count.ref` must be such a reference, and `typecat` checks it (`tab.any_needs_anyref`). The
  modules `tasks` (tab "Tasks") and `dms` (tab "Documents") are the first to use it. The tab "Tasks" is
  `<base-kind-list kind="tasks:Task" object="<id>">`.
* **Route:** `GET objects/{id}/tabs` answers per caller the tabs whose module is active and whose
  `requires` holds. A caller who may not read the object gets 404.
* **Counts:** a count covers only what the caller may read and appears only when the caller may
  read the counted type. The server counts up to 100; the frame then shows "99+".
* **Order:** Overview first, then the modules' tabs in the catalog order of the modules and per
  module in the order declared, then History and Links.
* **Unknown tab:** a tab in the address (`&t=`) that is not listed shows Overview, and the frame
  replaces the address without a new history entry.
* **No sections in pages of other modules.** A module adds to another module's objects through
  object tabs and through rows in lists of display kinds, nothing else.

### The two pages Modules

Planned from 0.12.x (additive; the frame is today's).

* **Administration view Modules** (`#p=_/modules`): the [module console](#module-console) stays
  and activates modules as today; there is no deactivation. It also shows the version, the state
  (`active`, `inactive`, `not_loaded` with the load error and its hint, `code_changed`, `stale`)
  and links to the module's administration views, documentation and changelog. A module that is
  not loaded shows name, version and error, no links. From 0.13 it stands under "This tenant" in
  the administration tree.
* **Settings tab Modules** (`#p=_/my-modules`, every person): the active modules the person sees,
  each with its version and links to its work views, its settings tabs and its documentation. No
  inactive modules.
* **Modules a person sees** are the modules with at least one entry listed for that person: a
  page, an app or a tab. Base modules without such an entry are not named.
* **One route:** `GET /v1/modules`, filtered per caller.
  * **From 0.12.x:** `GET /v1/modules?for=me` answers the filtered form: for a signed-in person
    the active modules the person sees, with `version`, `title`, `links` and `entries`; tenant
    administrators get everything as today. `entries` points to entries of the lists of pages
    and apps. Without `for=me` the answer stays as it is.
  * **From 0.13:** the filtered form is the default. `?all` answers **404** to a caller who is no
    tenant administrator, so the route reveals nothing. Tools run as administrators and see no
    change. Without sign-in there is no list of modules.
  * The filtered list does not name `requires`. The server still serves the files of every
    module under `/v1/ui/modules/{path}` without listing them; a module's script loads what it
    depends on by that path.
* **`module.links`:** a module may name `links: { docs, changelog }` in `module.ts`. The frame
  shows the changelog only as that address.

### Contract of a page

From 0.13 for `object` and `instance`; the rest holds today.

* **`context`** depends on where the page is opened:
  * `object`: a tab of the object page, or a page opened as the action of a row
    (`#p=<module>/<page>&object=<id>`, see [Display kinds](#display-kinds));
  * `instance`: an entry per instance;
  * `node`: a page opened for a node (`&a=<aspect>&n=<node>`, today, see
    [Addresses](#addresses)).
* **Navigation only by addresses:** `#o=<id>` opens the object page, `#p=…` a page. A page does
  not reach into the frame.
* **After its own writes** a page dispatches `i3cm-changed` on `document`; building blocks and
  the frame then read again.
* **States:** building blocks show their own empty, loading and error states, in the frame's
  form. A page without building blocks uses the frame's notice bar.

### Rights

The server applies these rules; the frame shows what it gets. The one exception is marked in the
row `action`.

| Where | Rule |
|---|---|
| lists of pages, apps and tabs | only entries whose `requires` holds, of active modules; per instance only readable objects |
| `truncated`, "All …" | count only readable instances |
| list of modules | filtered as described under [The two pages Modules](#the-two-pages-modules); `?all` is 404 for callers who are no tenant administrators (from 0.13) |
| `by` in rows | only types of active modules that the caller may read |
| row without the right to read the module's type | only the fields of the display kind; no `view`, no `by`, no `action`, no link "Object" |
| counts (tabs, Inbox) | cover only what is readable; no count without the right to read the counted type; at most 100 |
| `action` | sent only when `action.requires` holds; without `requires` the server checks at the call. The frame shows it only when the target page is in the caller's list of pages |
| `complete` | only when the caller may write the part of the display kind, no type on the object (readable or not) declares an action, and the task carries no `role` |
| tabs of an object | 404 when the caller may not read the object |
| History, Links | only parts and targets the caller may read |
| settings of a person | each person reads and writes only their own settings object |
| `url` apps | only `http:` and `https:`; never a token |
| view last used | kept in the browser per account and tenant, checked against the list at the start |

### Versions

| Part | From 0.12.x (additive) | From 0.13 (the switch) |
|---|---|---|
| Kernel | `apps`, the level `app` and `GET ui/apps`, without instances; `icon` on `work` pages (a warning of `typecat`); `module.links`; `in` on `self` pages (declared, checked and listed); `GET /v1/modules?for=me`; `@displayKind` and `@displays` with their checks; `@signals` with its check and the mapping in the catalog; the Inbox page listed | instances and `url.instanceAttr`; the generic pages `profiles`, `module` and `person-settings`; the level `tab`, `tabs` and `GET objects/{id}/tabs`; `GET /v1/types/{type}/objects` extended for display kinds; `GET /v1/modules` filtered by default; the short form `view`; `count` of a page |
| Frame | the pages Modules (the console extended, `my-modules`); the app launcher with apps without instances | sidebar with the Inbox pinned; administration tree; My settings with `person-settings`, the tab Agents and sections in frame tabs; object page; `<base-aspect-tree>` and `<base-kind-list>`; `<base-signal>` and `data-signal` (at the latest; with the colour contract of icons if that comes earlier); instance groups and the instance list; the end of the tree of all aspects |

The switch of the frame is one cut with 0.13. Before it only additive parts come, which today's
frame can already use.

## Search

The header holds a search field (`<base-search>`, `ui/components/search.js`): a form with
`role="search"` and a label ("Search objects"). Enter searches with the words typed; `/` moves the
focus to the field when no other field has it, Escape clears the field (and leaves it when it is
empty).

While the person types, the field suggests objects: from 3 characters on, about 150 ms after the
last key press, it asks `GET /v1/search?q=<words>&limit=8&prefix=true&views=declared` (the last
word also matches as the start of a word; view providers do not run) and shows up to eight hits
below the field, each with its title and type, and the room where the hit names one. The field
is then an ARIA combobox (a text input with `enterkeyhint="search"`, `role="combobox"`,
`aria-expanded`, `aria-controls`, `aria-activedescendant`) with a listbox of options, each named
by title, type and room. The arrow keys move through the suggestions, and typing drops the
highlight; Enter on one, or a click, opens its object like a hit (event `open`, the stable
address `#a=_id&n=o:<id>`). Enter without a highlighted suggestion shows all hits as before, also
while the suggestions are still waiting for their delay. Escape closes the suggestions and clears
the field; a second Escape leaves it. Searching, choosing, Escape and a new value forget the
suggestions; leaving the field closes them, cancels the request still running and keeps them for
a return with the arrow keys. An answer that arrives late, or after the field lost the focus, is
dropped. A suggestion that fails stays quiet and is not repeated after a 503 (Enter shows the
error with the hits). Hits without a valid id are left out. A polite live region says how many
there are ("8 of 37 hits" when more are found than offered). Keys of an input method that is
still composing are left to it. Typing adds no entry to the browser's history.

The hits take the place of the detail pane, beside the tree, like a page, at the address `#s=<words>`, so
Back from an object returns to them and the address can be kept. `<base-search-results>` asks
`GET /v1/search?q=<words>&limit=20` ([api.md](api.md#full-text-search)) and shows the hits best
first, each from the first entry of its `defaultViews` ([api.md](api.md#default-views)): the icon
(as a CSS mask, see above), the display name as a link, the type, the description
(`renderDescription`), the fields of a view provider as text and the views of the entry as links;
without a default view the hit's own `displayName` and first type stand in. Below, the `snippet`
with the matches the server put between `**` marked (`<mark>`, text only). Search hits do not name
the room of an object; a hit that carries `roomName` shows it. A click on the name opens the
object at its stable address `#a=_id&n=o:<id>` (planned from 0.13: the object page `#o=<id>`).

Above the list the number of matches (`total`, or "More than n" with `totalAtLeast`), or "No
results" for none. The frame does not send `all=true`: like the endpoint by default, it searches
only types that have a default view, so a module whose objects should be found gives its types
one. Because the endpoint warns about this only when `types` is named, an empty answer says so
("Only types that have a default view are searched.") and offers **Search all types**, which
repeats the query with `all=true` at the address `#s=<words>&all=1`. Above the number, a short
note lists what the answer warns about, so that few or no hits do not read as "nothing there":
the index still being built (`complete: false`, with `progress`), a rebuild running
(`rebuilding`), and each entry of `warnings` (`search.no_default_view`, `config.fallback`,
`config.unknown` in the frame's words; another id with the server's `description` and `hint`).

"More results" asks the next page with the marker of `I3cm-Next` (`after`); the last page has
none. When a later page fails, the error shows and the button stays, to try the same page again.
A new search cancels the request still running (`AbortController`), and an answer that arrives
late is dropped. After the first page the focus moves to the heading of the hits; the line with
the number is one live region (`role="status"`) for the page's life, so screen readers announce it.

The endpoint filters by rights; the frame shows what it answers. An error shows in place
(`role="alert"`): a refused query (400, e.g. `search.bad_query`) with the server's
description and hint (in the language the frame asked for, where the server has it), 404
`rights.denied` as "You may not search here.", 503 `search.unavailable` as "The search is not
available right now. Try again later.", `search.too_many_terms` and `search.query_too_long` in
the frame's words (at most 32 words, at most 1 KiB); 401 signs out, as every request of the frame does. The
snippet's marks are found by splitting at `**`, so a text that itself contains `**` may be marked
in the wrong places (text only, never mark-up). The texts are English and German, like the rest
of the frame (a test checks that each has a German entry).

### The search slot

`<base-search-slot>` (`ui/components/search-slot.js`) is the search field above a list, a tree or
a picker. It searches while the person types: from 2 characters on, about 150 ms after the last
key press (a text an input method is still composing once it is done); Enter (which submits no
form) and setting `value` search at once. A new text cancels
the request still running (`AbortController`), and an answer that arrives late is dropped. The
slot shows no hits itself; the list that holds it does. Below the field one polite live region,
which stays for the element's life, says how many hits there are ("3 hits", "More than 20 hits"
when the answer has a further page, "No hits for “…”") or why the search failed.

| Property, method or attribute | Meaning |
|---|---|
| `search` | `(text, signal) => Promise<{items, more, total?}>`: the list's own route; `more` says there is a further page, `total` (where the route counts its rows, as a tab does) how many rows there are in all. Without it the slot only reports the text |
| `report({n, more, loaded?})` | sets the line with the number for a holder that loads the hits itself; with `loaded` "{n} of {loaded} loaded entries" |
| `t` | the texts (English is the key); without it the frame's texts in the person's language. Set it only to override them |
| `min`, `delay` | characters before it asks (default 2), milliseconds after the last key press (default 150) |
| `value` | the text; setting it searches it at once |
| `label`, `placeholder` (attributes) | the accessible name (default "Search") and the placeholder (default "Search…", with `loaded` "Filter loaded entries…"), through `t` |
| `loaded` (attribute, no value) | the slot filters only the entries already loaded (a server whose lists take no `q`): it always shows the note "only loaded entries" below the field (also the field's description), and a result with `loaded` (the number of entries looked at) is counted as "{n} of {loaded} loaded entries" |

Events: `query` (detail: the trimmed text, when it is asked), `results` (detail:
`{text, items, more, total}`, `total` when the route says how many rows it holds; a result may
also carry `loaded`, see the attribute), `error` (detail: `{text, error}`), `clear` (the text was cleared or is
too short again: show everything), `leave` (Escape on an empty slot: a picker closes). The first
Escape clears the text and goes no further, so a surrounding dialog stays open; the second leaves
the slot and is left to the dialog, which closes as usual. A text too short, typed or set, fires
`clear` each time. Keys of an input method that is still composing are left to it. The logic without the
DOM (when a text is asked, the debounce, the hit count, what Escape does) is in
`ui/lib/search-slot.js`. A slot taken out of the document stops its search; one that is only
moved (a holder that renders anew puts it back at once) goes on.

**Where the frame shows it.** The server's lists take the words of a search as a filter: `q`
and `prefix=true` on `GET /v1/types/{type}/objects`, `/v1/rooms/{id}/objects`,
`/v1/objects/{id}/ends/{end}`, `/v1/aspects/{aspect}/tab` and `/children`
([api.md](api.md#search-slot-of-lists)). The answer is the list as without `q`, cut down to
what the search finds: the same order, the same paging, `total` and `I3cm-Next` count what is
left. The frame puts a slot

* above the Contents of a node (`children`: only the object nodes it finds, no groups or files;
  paged on with the cursor of `I3cm-Next`, a page may be short or empty and still go on, so
  "Load more" stays while there is a cursor; the count line says how many the first page shows,
  "More than {n} hits" when it goes on, "No hits so far; “Load more” reads on" for an empty
  page that goes on),
* above every tab of a node, list or grid (`tab`: paged by offset as before; the count line of
  a grid says `total`, that of a list without columns how many its first page shows; sorting and
  the download as CSV or XLSX keep the text, so they cover only what it finds),
* in the reference picker of the object form (`types/{type}/objects`, see above; "Load more"
  pages the hits on, the count line then counts what is loaded; a failed further page shows its
  error in the picker and "Load more" stays, to try again).

Clearing the slot (or a text shorter than 2 characters) shows the plain list again. An error
shows in the slot's line: `search.too_many_terms`, `search.query_too_long` and 503
`search.unavailable` in the frame's words, others with the server's description; the list
below does not repeat it.

The lists of devices, drones and modules and the version history have no slot: their routes
(`/v1/devices`, `/v1/drones`, `/v1/modules`, `/v1/objects/{id}/versions`) take no `q`.

**An older server** ignores `q` on these routes and answers the whole list, which must not look
searched. The frame therefore asks once per page (`listSearch(api)`). A kernel that names the
feature `list-search` in `GET /v1/version` takes the slot, and nothing more is asked (the version
is read once per `api` through the [features reader](#features-of-the-server)). Otherwise
(an older kernel, or no answer to that route) the frame sends `prefix=probe` to
`GET /v1/types/{type}/objects`, which a server that knows the slot refuses as a bad query string
(400 `request.invalid`, before it reads anything), while an older one ignores it. The frame
decides by the error id, never by the status alone: the older server answers 400 too, for the
probe's type it does not know (`type.unknown`), and a 400 without an id comes from something in
between (a proxy), not from the server; both count as no search on the server. Without that
answer the slot is shown all the same, but filters only the rows already loaded in the browser and
never sends `q`: it carries the attribute `loaded`, so its placeholder reads "Filter loaded
entries…" and the note "only loaded entries" stands below it from the start. From 2 characters
on, every word of the text (split at white space) must occur as a substring of what is shown of
a row, ignoring case and accents: in a list the display name, the badge and the secondary line;
in a grid the cells of the row. This is a plain text match in the browser, not the server's
search. The slot's line says "{n} of {m} loaded entries", and the list's own line below it
"{n} of {m} shown"; "Load more" of a list loads further pages as before, and the filter applies
to them (both lines count anew). A grid filters the page it shows; a page without a match keeps
its header (sorting stays possible) and says "No match among the loaded rows."; "Previous" and
"Next" page through the whole tab, and the download exports all rows, unfiltered. A first page
or a grid page that failed shows its error and no count. Clearing the slot shows every loaded
row again. The picker keeps its own filter of
what it loaded. No answer at all (no network, a server error) counts as no search on the server
this time and is asked again next time.

**In module code.** A module's own list passes the slot's text to its route with
`slotParams(text)` (`{ q, prefix: "true" }` for 2 characters or more, `{}` otherwise) or
`withSlot(path, text)` (from `@i3cm/ui`, logic in `ui/lib/search-slot.js`), and asks
`listSearch(api)` how the slot works. Where it is false, the module does as the frame: it sets
the attribute `loaded` and filters what it loaded with `loadedFilter(text)` (a predicate, null
for a text too short; `matchesLoaded(item, text)` for a single entry), instead of hiding the
slot:

```js
import { listSearch, withSlot, loadedFilter } from "@i3cm/ui";

const onServer = await listSearch(this.api);
const slot = document.createElement("base-search-slot");
slot.setAttribute("label", this.t("search-invoices"));   // the module's own text; the slot's come from the frame
if (onServer) {
  slot.search = async (text, signal) => {
    const r = await this.api(withSlot(`/v1/rooms/${room}/objects?limit=50`, text), { signal });
    const items = await r.json();
    this.show(items);                                   // the module shows the hits itself
    return { items, more: r.headers.get("I3cm-Next") != null };
  };
} else {
  slot.setAttribute("loaded", "");                      // "only loaded entries", no `q` is sent
  slot.search = async (text) => {
    const f = loadedFilter(text);
    const items = f ? this.loadedItems.filter(f) : this.loadedItems;
    this.show(items);
    return { items, loaded: this.loadedItems.length };  // "{n} of {loaded} loaded entries"
  };
}
slot.addEventListener("clear", () => this.showAll());
this.prepend(slot);
```

In the filtering case `search` returns `{ items, loaded }`: the entries kept and how many were
looked at; the slot counts them as "{n} of {loaded} loaded entries" (a `results` event follows
as usual).

A module whose list is a `<base-list-view>` or `<base-grid-view>` sets the view's `filter`
instead. Setting `filter` fires no `filtered` event: the view only fires it when a page arrives
under a filter ("Load more", another page of a grid), so `search` still returns the count of
what is loaded now, and the `filtered` events are passed on to the slot:

```js
slot.setAttribute("loaded", "");
slot.search = async (text) => {
  const f = (view.filter = loadedFilter(text));        // null: show every loaded row
  await view.ready;                                     // the first page
  const all = view.loaded;
  return { items: f ? all.filter(f) : all, loaded: all.length };
};
view.addEventListener("filtered", (ev) => {
  if (ev.detail.error) slot.say("");                    // a page failed: the view shows the error
  else slot.report(ev.detail);                          // { n, loaded } of the page that came
});
slot.addEventListener("clear", () => { view.filter = null; });
```

`aborted(error)` tells an aborted request (also one the frame's `api` wraps as a network error)
from a failure.

## Running it

`deploy/compose.ui.yaml` starts database, server and an nginx that serves `ui/` and passes `/v1`
to the server, so UI and API share one origin:

```sh
docker compose -f deploy/compose.ui.yaml -p i3cm-ui up --build -d
docker compose -f deploy/compose.ui.yaml -p i3cm-ui exec server i3cm-server init-tenant demo
python3 deploy/ui/seed-demo.py http://localhost:8090 <token>   # optional demo data
```

Open `http://localhost:8090/` and sign in with the token printed by `init-tenant` (valid one day;
`i3cm-server create-token demo admin` issues a longer one).
