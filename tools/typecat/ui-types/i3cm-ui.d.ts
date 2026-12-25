// Declarations of "@i3cm/ui", the frame's building blocks for module browser code
// (implementation: ui/lib/i3cm-ui.js of the frame).
export type Attrs = Record<string, string | number | boolean | null | undefined | ((ev: Event) => void)>;
export function el(tag: string, attrs?: Attrs | null, ...kids: Array<Node | string | number | null | undefined | Array<Node | string>>): HTMLElement;
export function svg(tag: string, attrs?: Attrs | null, ...kids: Array<Node | string | number | null | undefined | Array<Node | string>>): SVGElement;

/** An error answer of the API. */
export class ApiError extends Error {
  constructor(status: number, body?: { error_id?: string; description?: string; hint?: string; params?: Record<string, unknown> });
  status: number;
  error_id: string | null;
  description: string | null;
  hint: string | null;
  params: Record<string, unknown>;
  static from(response: Response): Promise<ApiError>;
}

/** Authenticated fetch of the frame: resolves with the Response, rejects with ApiError. */
export type Api = (path: string, init?: RequestInit) => Promise<Response>;
/** The object a snippet shows. */
/** What a page's components are given. For the root of an aspect, a folder and a file (no details
 *  of their own) `id` and `type` are null, `attrs` empty and `node` the entry of the listing. */
export interface Context { id: string | null; aspect: string; type: string | null; node: Record<string, unknown> | null; attrs: Record<string, unknown> }

/** Base class for module components; the frame sets the properties after insertion and calls update(). */
export class I3cmElement extends HTMLElement {
  api: Api;
  context: Context | null;
  lang: string;
  theme: "light" | "dark";
  t: (key: string, args?: Record<string, unknown>) => string;
  catalog: () => Promise<unknown>;
  update(): void;
  changed(detail?: Record<string, unknown>): void;
}

export function parseFtl(text: string): Record<string, string>;
export function translator(i18n?: Record<string, string>, lang?: string): (key: string, args?: Record<string, unknown>) => string;
export function wire(root: ParentNode, props: Record<string, unknown>): number;
/** The stable address of an object in the frame: `#a=_id&n=o:<id>`. */
export function objectHref(id: string): string;
/** Open an object in the frame (the view `_id`). */
export function open(id: string): string;
/** The address of a page of a module: `#p=<module>/<name>`, with `a`, `n`, `v` appended (encoded) where given.
 *  Module names: a letter, then letters, digits, `_`, `-`; page names: a lower-case letter, then lower-case letters, digits, `-`;
 *  anything else throws a TypeError.
 *  Today the frame opens only the page `main` of a module (the same as `#p=<module>`). */
export function pageHref(module: string, name?: string, params?: { a?: string; n?: string; v?: string | number }): string;

/** Options of renderMarkdown: the page's origin and base (default: location); `wiki` follows node targets; `t` translates notes. */
export interface MarkdownOptions { origin?: string; base?: string; wiki?: boolean; t?: (key: string, args?: Record<string, unknown>) => string }
/** Markdown as a sanitized DocumentFragment: raw HTML shown as text, links and images checked. */
export function renderMarkdown(md: string, opts?: MarkdownOptions): DocumentFragment;
/** Front matter (a `---` block at the start) and the rest of the Markdown. */
export function splitFrontMatter(md: string): { front: string; body: string };

/** Every row of a list route paged with `offset` and `limit` (type lists, reference ends), following
 *  `I3cm-Next` where the server sends it; `truncated` when rows were left unread after `maxPages` pages.
 *  Not for the objects of a room (a short page there is not the end) or routes paged by key (object versions, `after=`, `where=`):
 *  a path to `/versions` or with `after=`, `where=`, `offset=` or `limit=` throws a TypeError. Offset paging may repeat or skip rows that change meanwhile.
 *  `pageSize` is 1 to 1000 (the server's largest page). */
export function fetchAll<T = unknown>(api: Api, path: string, opts?: { pageSize?: number; maxPages?: number }): Promise<{ items: T[]; truncated: boolean }>;
/** The objects with the given object ids (UUIDs), read with POST /v1/objects/batch in batches of `size` (1 to 200);
 *  in the order of the ids; ids compared in lower case, one given twice is read once; missing or unreadable ids are left out. */
export function loadBatches<T = Record<string, unknown>>(api: Api, ids: string[], opts?: { size?: number }): Promise<T[]>;
/** The title of a tool page template: `data-title-key` from the module's texts, else `data-title`. */
export function toolPageTitle(template: HTMLElement, t?: (key: string) => string): string;

/** An action on a file of an object, offered by module code next to the file in the frame. */
export interface FileAction {
  /** The button text (English); with `module` and `labelKey` the module's text in the user's language. */
  label: string;
  /** The module offering the action: shown only while the module is active in the tenant. */
  module?: string;
  /** Key of the button text in the module's texts (i18n). */
  labelKey?: string;
  applies(file: { id: string; name: string; api: Api }): boolean | Promise<boolean>;
  run(ctx: { id: string; name: string; api: Api; show: (element: Node) => void }): void | Promise<void>;
}
export const fileActions: FileAction[];
export function registerFileAction(action: FileAction): void;

/** One module of a catalog for a tool page's left column (`packages`): names of its types,
 *  aspects, profiles, rooms, operations, named filters and carriers, and its hooks and schedules
 *  (`name` the operation they run, `nth` its count among entries naming it). */
export interface Package {
  name: string;
  requires: string[];
  /** The module `packages` was asked for as editable. */
  editable: boolean;
  types: string[];
  aspects: string[];
  profiles: string[];
  rooms: string[];
  operations: string[];
  hooks: Array<{ name: string; label: string; nth: number }>;
  schedules: Array<{ name: string; label: string; nth: number }>;
  filters: string[];
  carriers: string[];
}
/** The modules of a catalog (as from `GET /v1/catalog` or a check's `catalog`), the editable one first, then by name. */
export function packages(catalog: { modules?: unknown[]; types?: unknown[] }, editable?: string | null): Package[];

/** An issue as `<base-issue-list>` shows it. `file` is relative to `i3cm/` for the own module,
 *  `<module>:<path>` for another module's file, null without one. */
export interface Issue {
  severity: "error" | "warning" | "info";
  source: string;
  errorId: string;
  description: string;
  params: Record<string, unknown>;
  file: string | null;
  line: number | null;
  column: number | null;
}
/** One issue of `POST /v1/catalog/check` as an {@link Issue}; files of `ownModule` lose their `<module>:` prefix. */
export function fromCheckApi(
  issue: { severity?: string; source?: string; error_id?: string; description?: string; params?: Record<string, unknown>; file?: string | null; line?: number | null; column?: number | null },
  ownModule?: string | null,
): Issue;
/** Where a check's `positions` place a declaration (`kind` `type` or `aspect`); null when unknown or in another module. */
export function positionOf(
  positions: Record<string, { file: string; line?: number; column?: number }> | null | undefined,
  kind: "type" | "aspect",
  name: string,
  ownModule?: string | null,
): { file: string | null; line: number; column: number } | null;
/** Editor mode of a source file: `aspect` below `aspects/`, `view` below `ui/`, else `type`. */
export function modeOf(path: string | null | undefined): "type" | "aspect" | "view";
/** Highlighting language of a file name: `.ts`/`.js` TypeScript, `.html` HTML, else plain. */
export function languageOf(path: string | null | undefined): "typescript" | "html" | "plain";
/** The declaration "set reference" inserts: `name!: Ref<Target, "end">;`. */
export function referenceSnippet(targetLocal: string, ownEnd?: string, oppositeEnd?: string): string;

/** `<base-code-editor>`: a plain text editor with highlighting, line numbers and markers.
 *  Attributes: `language` (`typescript`, `html`, `plain`), `readonly`, `label` (accessible name),
 *  `mode` (a word the frame maps to a background: `type`, `aspect`, `view`). The background is the
 *  CSS variable `--ce-bg` on the element; a page sets it to give its own modes their background.
 *  Events: `change` (after typing, debounced), `save` (Ctrl+S / Cmd+S). */
export interface BaseCodeEditor extends HTMLElement {
  /** The texts (key → text in the person's language); without it the frame's texts. Setting null returns to the frame's texts. */
  get t(): (key: string) => string;
  set t(texts: ((key: string) => string) | null);
  value: string;
  markers: Array<{ line: number; severity: "error" | "warning" | "info"; message: string }>;
  /** Changed since `value` was last set or `markSaved()` was called. */
  readonly dirty: boolean;
  markSaved(): void;
  reveal(line: number, column?: number): void;
  insert(text: string): void;
  /** Line and column of the caret (1-based). */
  caret(): { line: number; column: number };
}
/** `<base-diagram>`: a simplified UML class diagram of catalog types. Attribute `storage-key`
 *  keeps shown types and moved boxes in localStorage. Events: `open-type` (`detail: { name }`),
 *  `change` when the shown set changes. */
export interface BaseDiagram extends HTMLElement {
  /** The texts (key → text in the person's language); without it the frame's texts. Setting null returns to the frame's texts. */
  get t(): (key: string) => string;
  set t(texts: ((key: string) => string) | null);
  /** The catalog to draw from (as from `GET /v1/catalog`). */
  catalog: unknown;
  readonly shown: string[];
  show(...names: string[]): void;
  hide(name: string): void;
  expand(name: string, direction: "referenced" | "referencing"): void;
  /** The next type the user clicks (for "set reference"); null when Escape cancels. */
  pick(prompt?: string): Promise<string | null>;
}
/** The query parameters of the search slot for a list's route: `{ q, prefix: "true" }` for a text of
 *  at least `min` characters (trimmed; default 2), else `{}` (the plain list). `prefix: false` leaves
 *  `prefix` out (whole words only). */
export function slotParams(text: string | null | undefined, opts?: { prefix?: boolean; min?: number }): { q?: string; prefix?: "true" };
/** `path` with the parameters of `slotParams(text, opts)` added after the query it already has. */
export function withSlot(path: string, text: string | null | undefined, opts?: { prefix?: boolean; min?: number }): string;
/** Whether the server's lists take the search slot; asked once per `api` and kept. */
export function listSearch(api: Api): Promise<boolean>;
/** Whether `e` is only the abort of a request a newer one replaced. */
export function aborted(e: unknown): boolean;

/** `<base-search-slot>`: the search field above a list, a tree or a picker. It searches while the
 *  person types (from `min` characters, about `delay` ms after the last key); Enter and setting
 *  `value` search at once. Attributes `label`, `placeholder`. Events: `query` (`detail`: the
 *  text), `results` (`detail`: `{ text, items, more, total }`), `error` (`detail`:
 *  `{ text, error }`), `clear`, `leave`. */
export interface BaseSearchSlot extends HTMLElement {
  /** The texts (key → text in the person's language). */
  t: (key: string) => string;
  /** The list's own route; without `total` the slot only reports the text. */
  search: ((text: string, signal: AbortSignal) => Promise<{ items: unknown[]; more?: boolean; total?: number }>) | null;
  min: number;
  delay: number;
  value: string;
  /** For a holder that loads by itself: how many hits there are. */
  report(counts?: { n?: number; more?: boolean }): void;
  focus(): void;
}
/** `<base-issue-list>`: issues sorted by severity, file and line, with a summary. Event `reveal`
 *  (`detail`: the chosen {@link Issue}). */
export interface BaseIssueList extends HTMLElement {
  /** The texts (key → text in the person's language); without it the frame's texts. Setting null returns to the frame's texts. */
  get t(): (key: string) => string;
  set t(texts: ((key: string) => string) | null);
  issues: Issue[];
  /** A line shown instead of the list (e.g. while a check runs); cleared by setting `issues`. */
  note: string;
}
/** `<base-source-workbench>`: edit source files stored as objects, check them with the server,
 *  show the catalog as packages and as a diagram; built from `<base-diagram>`,
 *  `<base-code-editor>` and `<base-issue-list>`. Configured by attributes (see the UI guide). */
export interface BaseSourceWorkbench extends HTMLElement {
  /** The texts, handed on to its parts; without it the frame's texts. Setting null returns to the frame's texts. */
  get t(): (key: string) => string;
  set t(texts: ((key: string) => string) | null);
}
/** `<base-aspect-tree>`: the trees of aspects in a page (attributes `aspect`, `room`, `detail`; see the
 *  UI guide). Event `select` (`detail`: the {@link Context} of the node selected, or null; does not
 *  bubble), dispatched when the address already names the node. */
export interface BaseAspectTree extends HTMLElement {
  /** The context last given to the page's components (undefined before the first selection). */
  readonly context: Context | null | undefined;
  /** Select a node from code: in the tree and as context, without an address or a `select` event.
   *  Resolves to whether the tree shows it. */
  select(aspect: string, node: string): Promise<boolean>;
  /** Whether this block owns the history entry shown (Back or Forward between its nodes). */
  owns(): boolean;
}
declare global {
  interface HTMLElementTagNameMap {
    "base-aspect-tree": BaseAspectTree;
    "base-code-editor": BaseCodeEditor;
    "base-diagram": BaseDiagram;
    "base-issue-list": BaseIssueList;
    "base-search-slot": BaseSearchSlot;
    "base-source-workbench": BaseSourceWorkbench;
  }
}
