# Browser UI (test app)

`ui/` is a static artifact: one HTML document (`index.html`), the frame's code in `frame.js`, the
frame components in `ui/components/` and their logic in `ui/lib/` (plain ES modules), a public `config.json`, and
vendored libraries under `ui/vendor/` (versions and licences in `ui/vendor/VERSIONS.md`). There
is no build step and no server-side rendering. Deploying is copying the directory.

* **Data only through the public API.** The document holds form and hydration logic; every value
  is fetched at runtime with the caller's token (`/v1/me`, `/v1/aspects`, `children`, `node`,
  `index`, `file`). The client checks nothing; the server decides what a caller may see.
* **Token:** pasted on the sign-in screen and kept in `sessionStorage` of the browser tab.
* **Address:** the state is in the fragment, `#a=<aspect>&n=<node>[&f=<file>]`. The server knows
  one entry point and needs no rewrite rules.
* **Components:** Fluent 2 Web Components (`@fluentui/web-components`), themed with
  `@fluentui/tokens`. `config.json` sets `apiBase` (empty: same origin), `appName` and
  `brandColor`; the brand ramp of the theme is derived from that colour. Light and dark follow
  the system and can be switched.

## Frame and modules

`index.html` is the **frame** of the base: sign-in, theme, tree, detail pane and the web components
modules rely on. The frame speaks the browser's language where it has texts (German, otherwise
English) and asks the API for error hints in that same language (`Accept-Language`), so a page does
not mix languages; display names of types and views follow the instance's `I3CM_LANG`. Each module delivers **one** file `modules/<namespace>.html` with `<template>`
elements (no data) and, if it needs them, its own components (below); the frame loads both for every
active namespace. Frame and module files do not overlap. The server serves the files of the installed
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
(`displayName`, `type`, ...). `modules/base.html` holds the templates of the module `base`
(mailbox, recipients).

## Code of a module in the browser

A module may bring its own web components and further code for the browser:

* **Sources:** `i3cm/ui/<ns>.ts` is the entry, further files beside it (`i3cm/ui/**/*.ts`, also `.js`).
  `pack.mjs` translates each file on its own into an ES module (no bundling) under `ui/<ns>/` of the
  package, listed in `SHA256SUMS`; relative imports of `.ts` files become `.js`. `typecat … --ui-out`
  and `tools/bundle-modules.sh` do the same into `ui/modules/<ns>/`. The catalog names the entry
  (`"ui": "<ns>.js"` at the module; `GET /v1/modules` gives `ui` and the module's texts for active
  modules).
* **Loading:** after the templates the frame imports `modules/<ns>/<ns>.js` of every active module that
  has an entry. If that fails, a visible message names the module above the tree (no silent fallback);
  the rest of the UI keeps working.
* **Imports:** `"@i3cm/ui"` (import map of the frame) and the module's own files, nothing else.
  `@i3cm/ui` offers `el`, `svg`, `ApiError`, `I3cmElement`, `translator`/`parseFtl`, `wire` and
  `registerFileAction({ label, applies, run, module?, labelKey? })`: a button next to the files of an
  object where `applies({ id, name, api })` is (or resolves to) true; `run({ id, name, api, show })` may
  put an element into the file's preview area with `show`, which wires it like any module element
  (the module `office` opens files this way). With `module` the button appears only while that module
  is active in the tenant; `labelKey` names the button text in the module's texts (`label` is the
  English fallback);
  TypeScript declarations: `tools/typecat/ui-types/i3cm-ui.d.ts`. The frame's components
  (`<base-action>`, `<base-grid-view>`, Fluent) are used by their tags.
* **Checks** (`typecat check`, the studio, `POST /v1/catalog/check`; `pack` refuses): `ui.compile_error`
  (does not parse or type-check against the DOM and `@i3cm/ui`), `ui.tag_name` (a tag outside the
  namespace: tags start with `<ns>-` and are literal), `ui.import` (any other import).
* **What a component gets:** every custom element of a snippet or page (except `fluent-*` and `base-*`)
  gets, once it is in the document and defined, the properties `api` (the frame's authenticated fetch;
  errors are `ApiError` with `status`, `error_id`, `description`, `hint`, `params`), `context`
  (`{id, aspect, type, node, attrs}` of the object; `null` on pages), `lang` (the browser's language),
  `theme` (`"light"`/`"dark"`, set again on every switch; the document also gets the event
  `i3cm-theme`), `t(key, args)` (texts from the module's `.ftl` files, language with fallback to `en`)
  and `catalog()` (the catalog, fetched once on request). Extending `I3cmElement` turns these into one
  `update()` call per change.
* **After a write** a component dispatches `i3cm-changed` (`this.changed()`); the frame shows the
  selected node again.
* **Same API, same rights:** module code talks to the server only through `api`; the server checks
  every order: logic in the client never has the last word.
* **Content Security Policy:** the page runs under `script-src 'self'` plus the hash of its import map
  (`deploy/ui/nginx.conf`, kept together by `ui/test/csp.test.mjs`): no inline scripts, no `eval`, in
  the frame and in module code. A module that needs a further library ships it as its own file.
  `default-src`, `connect-src` and `form-action` are `'self'`: code in the page talks only to its own
  origin, and `api(path)` accepts only paths that start with `/` (the token never goes to another host).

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
DOM for `I3cmElement`), `fakeApi(routes)` (answers like the frame's `api`, `ApiError` for errors, records
`calls`) and `settle()`; `ui/test/component.test.mjs` is the pattern. The fixture module
`tools/typecat/test/fixtures/test-module` shows sources, template and texts.

**Versioned writes in the browser:** `ui/lib/client.js` (`client.d.ts`) reads objects with their version,
returns a conflict as a result (`{saved}` or `{conflict}` with the current state, `null` when it
cannot be read: test with `"conflict" in r`), offers `throwOnConflict`, `retry` and locks with full
or partial release. `save(obj, {"ns:Type": {attr: value}})` sends an order (`POST /v1/orders` with
`expectVersions` and an `Idempotency-Key`), so the module hooks run, and reads the object again.

## Components of the frame

* `<base-list-view>`: items with icon, display name and a secondary line, paged with
  "Load more", selectable by mouse and keyboard (arrows, Home, End, Enter), fires `open`.
* `<base-action>`: a button that runs an operation of a module (see Actions).
* `<base-grid-view>`: columns, server-side paging (25 rows) and sorting by clicking a column
  header (ascending, descending), fires `open` for a row. It **always** offers "Download as
  XLSX" and "Download as CSV"; the export contains **all** rows and is made by the server
  (`GET /v1/aspects/{aspect}/tab?…&format=xlsx|csv`), so agents get the same through the API.

### Module console

`<base-module-console>` (`ui/components/module-console.js`) lists the modules of the tenant,
activates them and installs further ones from the registry. The frame opens it with the
**Modules** button in the header (`#modules`), instead of tree and detail pane.

* **Who sees the button:** tenant administrators. The frame uses the same probe as for the Drones
  button: it is shown when `GET /v1/workers` answers with a 2xx status; any error hides it. This
  only decides whether the button is shown. The activation itself needs the `grant` right at the
  root room, and the server decides that.
* **Module list:** from `GET /v1/modules`: name, state (active or not), kind (mandatory,
  development only, with code), required modules, and "Activate…" for the inactive ones.
* **Preview of an activation:** per module that will be activated, the rooms, the profiles with
  their includes, the carriers with their profiles, the types that imprint themselves on existing
  objects, and every right of the module's profiles. Rights are coloured as the server colours
  them: **red** for a plus right outside the module's own rooms (the root room or a room of another
  module) or on types of other modules or `*`, **green** otherwise; minus and block rights are
  always green. A red right names its reason as text. Development-only modules are named in the
  preview; the server refuses them outside a development tenant (`module.development_only`).
* **Accepting red rights:** if the preview has red rights, a checkbox must be ticked before
  "Activate" sends anything.
* **Required modules:** inactive modules the chosen one requires are activated first, in
  dependency order, each with its own preview; the chosen module comes last. A required module
  that is not installed, or a cycle, blocks the activation. The chain stops at the first refusal;
  what was activated before it stays active.
* **Preview and answer:** the preview is computed in the browser from `GET /v1/catalog`. The
  answer of `POST /v1/modules/{name}/activate` is authoritative: the console shows the transaction,
  rooms, carriers, the number of objects that received imprinted types and the rights the server
  granted, and compares these rights with the preview. Differences are shown (a right only on the
  server, only in the preview, or with another colour). New views appear after reloading the page.
* **Installing:** a second panel talks to the operator surface (`GET /v1/operator/registry`,
  `POST /v1/operator/modules/install`, see api.md). It asks for the operator secret, keeps it only
  in the component's memory (not in `sessionStorage`, gone with the page or with "Forget the
  secret") and sends it as `Authorization: Bearer …` without cookies and without the tenant token.
  A 401 there forgets the secret, so the form asks again; it does not sign the user out.
  Installing works only if the operator enabled the operator surface and a registry
  (`I3CM_OPERATOR_TOKEN`, a modules directory, `I3CM_REGISTRY`; see
  [api.md](api.md#operator-surface) and the
  [operator configuration](../operator/configuration.md)); otherwise the server's error is shown
  (for example `operator.no_registry`). The registry is
  shown per module with its required modules and whether a module of that name is installed; a
  version can be chosen per entry (the newest by default). A confirmation is asked before
  installing, and warnings of the install answer are shown. An installation takes effect after
  the next start of the server: until then the entry shows "after the next start", and the module
  is then activated per tenant.

Properties set by the frame: `api` (the frame's authenticated fetch), `operatorApi`
(`(path, init) => Response`: a fetch to the configured API base, `config.apiBase` plus the path,
which need not be the page's origin, with `credentials: "omit"`, no tenant token and only
`Accept-Language` plus the caller's headers) and `t` (the frame's texts; the English text is the
key). Events, both bubbling: `activated` (detail: the server's answers, one per activated module,
each with the `differences` to the preview; it fires after a partial chain too, and the detail
then lists only the modules that succeeded) and `installed` (detail: the server's answer).

The logic without DOM is in `ui/lib/modules.js`: `rightsPreview(catalog, name)` (rights with
colour and reasons), `activationPlan(catalog, name)` (rooms, profiles, carriers, imprinting
types), `activationOrder(modules, name)` (`{order, missing, cycle}`),
`compareRights(preview, answered)`, `registryView(registry, installed)` and
`compareVersions(a, b)` (numeric per part; a release sorts above its prerelease).
`ui/test/modules.test.mjs` tests these and the component itself with `fakeApi`.

Known limits: the server has no dry run of an activation, so the preview is the client's reading
of the catalog and not a promise; what counts is the answer of the activation, which is why the
two are compared. `GET /v1/modules` does not report installed versions, so the registry table
says only installed yes or no, not which version, and cannot tell whether an update is available.

## Actions

`<base-action>` runs an operation of a module from a snippet, without code of the module:

```html
<template data-aspect="tasks:mine" data-type="tasks:Task">
  <span data-attr="subject"></span>
  <base-action op="tasks/complete" params='{"id": "{id}"}' confirm="Mark as done?">Done</base-action>
</template>
```

`op` is `module/op`; `params` is JSON where `{id}` (the node's object) and `{<key>}` (an attribute of
the aspect node) are filled in; a string that is exactly one placeholder keeps the value's type.
The button calls `POST /v1/modules/{module}/ops/{op}`; the server checks the operation as any
order, an error is shown next to the button, and after success the node is loaded again (events
`done` and `failed`). `confirm` (optional) asks first, `appearance` sets the button style.

## Tool pages

Besides templates for nodes, a module file may hold **one page template**
`<template data-page="<ns>" data-title="…">`. The frame shows a button with the title in the
header and, when it is pressed (address `#p=<ns>`), the page instead of tree and detail pane.
The page is built from components (see the recommendation above on code in snippets); the frame hands every element that has an `api`
property its authenticated `fetch`, so all data still comes from the public API. A page is
offered when its module has at least one aspect in the tenant (inactive modules have none).

```html
<template data-page="studio" data-title="Studio">
  <base-source-workbench container-type="studio:ModuleSource" name-attr="name"
    file-type="studio:SourceFile" path-attr="path" file-end="files"
    file-reference="studio:SourceFile.module" room="studio" check="/v1/catalog/check">
  </base-source-workbench>
</template>
```

### Components for tool pages

* `<base-code-editor>`: plain text editor with highlighting (`language`: `typescript`, `html`,
  `plain`), line numbers, markers per line (`markers = [{line, severity, message}]`), `readonly`,
  and a `mode` word that the stylesheet maps to a background (`type`, `aspect`, `view`). Methods
  `reveal(line, column)` and `insert(text)`; events `change` (debounced) and `save` (Ctrl+S). It
  is a textarea under a highlighted copy, so editing, undo and input methods are the browser's.
* `<base-diagram>`: simplified UML class diagram of catalog types (`catalog = …`): boxes with
  attributes, references with both end names and cardinalities, generalisation, part-of, and
  dashed prerequisites. The context menu shows referenced or referencing types, hides a type or
  opens it (`open-type` event); `pick()` waits for the user to click a type. Boxes can be moved;
  with `storage-key`, shown types and positions are kept in `localStorage`.
* `<base-issue-list>`: problems of a check sorted by severity, file and line, with a summary;
  fires `reveal` with the chosen issue.
* `<base-source-workbench>`: the three components put together for source files stored as
  objects with content: a container type per module, a file type with a path attribute. Left the
  packages of the catalog (types, aspects, profiles, rooms; the edited module writable, the
  others read only), in the middle the editor with the modes type (`types/`, `module.ts`),
  aspect (`aspects/`) and view (`ui/`), right the issues, above the diagram. Saving writes the
  contents of all changed files in one order (`content` operations, all or nothing); a new file
  is created, linked and filled in one order, a deleted one is an order too. The unsaved state of all files is sent to `check` (`POST /v1/catalog/check`, see
  api.md) after each change; its answer `{catalog, issues, positions}` feeds packages, diagram,
  issues and jumps to declarations (while there are errors the last good catalog stays).
  Without `check` (or if the server lacks it) the installed catalog (`GET /v1/catalog`) is shown,
  and declarations are found in the sources by name. Elements of other modules open read only
  from their sources (`GET /v1/modules/{name}/sources`).

The logic without DOM (catalog index, diagram model, layout, highlighting, issue conversion,
finding declarations) lives in `ui/lib/` and has unit tests: `node --test ui/test/*.test.mjs` (Node's test runner,
no dependencies).

## Layout

Left, a tree: the built-in views and every aspect at the top, children loaded when a node is
expanded, 50 at a time with "Load more". Right, the selected entry, the module template if there
is one, and tabs:

| Tab | Source |
|---|---|
| Details | attributes from `node` (objects only) |
| one per aspect tab | `tab`: with `columns` a grid view, without a list view; a row opens its object |
| Contents | the children of the node as a list view (also the type lists of `_type`) |
| Index | the Markdown index from `index`; `[[target\|label]]` links open their node (relative paths are walked with `children`, `/_id/<id>` opens the object in the `_id` view) |
| Files | the files of an object, with preview and download |

Files are previewed by type (text, Markdown, sandboxed HTML, images, PDF) or downloaded.

Known limits: the tree has no virtual scrolling (Fluent's tree renders every loaded item; paging
keeps it bounded); opening a node by link or address does not expand the tree to it; columns
cannot be resized; there is no data grid in Fluent Web Components, so `base-grid-view` renders a
plain table styled with the theme tokens.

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
