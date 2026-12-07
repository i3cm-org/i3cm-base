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
export interface Context { id: string | null; aspect: string; type: string; node: Record<string, unknown> | null; attrs: Record<string, unknown> }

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
