# 0048 — Modules register apps, work views, administration views, settings and object tabs; the frame decides how they behave

- Status: accepted
- Date: 2026-12-20
- Planned for: additive parts from 0.12.x, the switch of the frame with 0.13 (nothing of it is built yet)

## Context

The frame shows one tree with the aspects of every module, page buttons in the header and a node
Administration at the end of that tree ([0008](0008-ui-frame-template-per-module.md),
[0022](0022-pages-by-level.md)). That treats a module as a view: every module that brings an aspect
takes a place in the tree, whether or not anybody works there. It does not carry real tenants:

- A person works in a few activities (mail, documents, tasks), not in a tree of all modules.
- Some modules need a surface of their own in a window (a scanner station, an online office),
  some need one entry per object (one per station), some need nothing visible at all.
- Objects of one kind look different in every module. A task of the mail module and a task of the
  project module should stand in one list and behave the same.
- An object has no page of its own. Modules cannot add to what is shown for an object of another
  module.
- Every list must be filtered per caller by the server, and no count may reveal what a caller
  cannot read.

This record extends 0008. The frame is still the kernel's, each module still brings one template
file and its own browser code, and that code still talks only through the frame's API. What changes
is where a module's parts appear.

Routes that do not exist yet are written relative to `/v1` in this record (`GET ui/apps`).

## Decision

1. **A module is not a view.** A module registers entries; the frame decides where they appear and
   how they behave. No kind is mandatory, and a module may register nothing. The kinds:

   | Kind | Declared as | Place in the frame |
   |---|---|---|
   | App | `apps[]` in `module.ts`; target a page of the level `app`, or a `url` | app launcher; opens in a window of its own |
   | Work view | page of the level `work`, with `icon` | one row of the sidebar |
   | Administration view | page of the level `useradmin`, `moduleadmin` or `tenantadmin` | the central tree under Administration |
   | Settings tab | page of the level `self`; or `settingsType`, for which the server lists the frame page `person-settings` | a tab of "My settings" |
   | Object tab | `tabs[]` in `module.ts`; target a page of the level `tab` | a tab of the object page |

   Pages of the level `operator` never reach a tenant's frame. The frame itself registers nothing;
   it shows fixed entries: the Inbox when it is listed, Administration, the settings tabs Devices,
   Agents and Modules, and the administration view Modules.
2. **A work view is an activity, not a folder.** A row of the sidebar is something a person does:
   handle mail, file documents, do tasks. Folders, mailboxes and rooms are content of a work view.
   An app is a surface of its own in a new window, without the sidebar; a work view is work inside
   the frame.
3. **One address form.** Every page is `#p=<module>/<page>[~<instance>]`; where it appears follows
   from its level, which the frame knows from the list of pages. The object page is
   `#o=<id>[&t=<module>/<page>]`. Stored links stay valid.
4. **Apps.** A page app opens in `ui/app.html` with a header (name, person menu), without sidebar
   and app launcher. A `url` app takes its address from the module's configuration (`url.config`)
   or from an attribute of the instance (`url.instanceAttr`), never from the package; only `http:`
   and `https:` are opened, with `rel="noopener noreferrer"`, and such an app never gets a token.
5. **Instances are objects.** A page or app may declare `instances: { type, where? }`; the caller
   gets one entry per object of that type it may read. Rights are per instance. No instance, no
   entry. The server lists at most 50 per entry, sorted by display name, then `truncated: true`.
   From 6 instances the frame groups them; with `truncated` the group ends with "All …", which
   opens the frame's list of the instances. The same rule holds in the sidebar, the app launcher,
   the administration tree and "My settings". The page gets `context.instance`.
6. **Sidebar and start.** The sidebar is on every screen but app windows. Top: the Inbox. Then the
   work views in the catalog order of the modules, a module's in the order it declares them.
   Bottom: Administration, only when an administration view is listed. One title rule: the page
   title; per instance "page title – instance title", inside a group the instance title alone; two
   equal titles get the module's title in brackets. The icon is the page's `icon`, else the
   module's icon. Collapsed, the sidebar shows icons with the title as tooltip and `aria-label`.
   The frame starts with a link if one is given, else the view last used (kept in the browser per
   account and tenant, also across sign-out, and used only while it is still listed), else the
   Inbox, else the first work view, else "My settings", tab Modules.
7. **The Inbox** is the page that `@displayKind({ page })` names on the type `tasks:Task`. The
   server lists it only for callers who may read `tasks:Task`. It has no counter before 0.13.
8. **Building blocks.** The frame brings building blocks a module puts into its pages:
   `<base-aspect-tree>` (the tree of one or more aspects, with the detail beside it or on the
   object page) and `<base-kind-list>` (the list of a display kind). A page may use the short form
   `view: { tree: … }` or `view: { list: … }` instead of a template. The object page and the
   settings form are pages of the frame, not building blocks. The tree of all modules' aspects
   ends with the switch: a module without a work view is then reached only through other modules'
   views, the object page and the search.
9. **Display kinds.** A type of a base module marked `@displayKind` is a display kind (first only
   `tasks:Task`). A module's type that carries it declares `@displays(X, { action?, fields? })`;
   there is no mapping without carrying. `typecat` checks only that the type can carry `X`
   (`displays.cannot_carry`); rows are the objects that carry `X` now. A type may display several
   kinds, and the declaration holds for its subtypes, which may override it. A row is the default
   view of the module's type plus at most two fields; a caller who cannot read the module's part
   sees only the fields of the display kind. A row has at most one action, offered only when its
   `action.requires` holds. A list may complete a row only when the caller may write the display
   kind's part and no type on the object declares an action. A part type attached to an existing
   object ends only by detaching it. Filters of lists are the named filters of `module.ts`
   (`export const filters`), never free expressions. Lists are asked with
   `GET /v1/types/{type}/objects`, which is extended for display kinds; there is no second object
   route and no directory of kinds.
10. **Object page.** The frame owns it. Fixed tabs: Overview, History, Links, each showing only
    what the caller may read. Modules add tabs with `tabs[]`, only on types of their own or of the
    modules they require; the server lists them per caller (`GET objects/{id}/tabs`). The one
    exception is `for: "*"`, allowed to a module whose tab shows its own objects that point to the
    object through a reference to `AnyObject`; the modules `tasks` (tab "Tasks") and `dms` (tab
    "Documents") are the first to use it. Order: Overview, the modules' tabs in catalog order,
    History, Links. An unknown tab in the address shows Overview. Counts cover only what the
    caller may read and stop at 100 ("99+").
11. **Two pages "Modules".** The module console stays the administration view (it activates, there
    is no deactivation) and also shows version, state and links. Every person gets a settings tab
    "Modules" (`my-modules`) with the active modules that have an entry for them. Both read
    `GET /v1/modules`: filtered per caller with `?for=me` first, by default from 0.13, when `?all`
    answers 404 to callers who are no tenant administrators.
12. **Contract of a page.** A page gets `context` with `object`, `instance` or `node`, navigates
    only by addresses, and reports its own writes with the event `i3cm-changed`. Building blocks
    show their own empty, loading and error states.
13. **Sections in a frame tab.** A page of the level `self` may name a frame page with
    `in: "_/<frame page>"`. It is then a section inside that tab of "My settings" instead of a tab
    of its own: titled by the page, filled from its template, listed and checked like any page.
    The frame shows sections after its own content, in catalog order of the modules (ties by
    module name), and keeps the list of frame pages that accept them; for now only Agents
    (`_/agents`).
14. **Signals.** Equal states look the same in every module. A type maps the values of an enum or
    boolean attribute to one of the 16 signal classes of the colour scheme with `@signals`, once,
    and the catalog carries the mapping. The frame's building block `<base-signal>` shows the
    class with the scheme's icon, colour and name; node templates name it with `data-signal` or
    `data-signal-attr`. Modules choose a class, never a colour. The keys come from the same source
    as the colour scheme. A subtype inherits the mapping and may replace it. The declaration comes
    from 0.12.x; the building block is built with the colour contract of icons, at the latest
    with the other building blocks in 0.13.
15. **Two steps.** Parts that already work in today's frame come additively in 0.12.x: apps and
    the app launcher without instances, `icon` on work pages, `module.links`, the filtered module
    list, `@displayKind`, `@displays` and `@signals`, `in` on `self` pages (shown from 0.13). The frame
    switches with 0.13: sidebar, administration tree, "My settings", object page, building blocks
    and the short form `view`, instances, object tabs, the `count` of a page, and the end of the
    tree of all aspects.

The details are in [ui.md](../developer/ui.md#the-frame-from-registrations).

## Alternatives considered

- **Keep the tree of all aspects and add a sidebar beside it:** two navigations for the same
  things; modules would still count as views.
- **One sidebar row per module:** a module with nothing to work in would take a row, and a module
  with two activities could not show both.
- **Instances from values of the configuration:** there is one configuration per tenant and module,
  so rights per instance would need a second rule. An object per instance brings them.
- **A row component per module in lists of a display kind:** equal things would look different
  again. Rows come from the default view; a row component can follow when a case needs it.
- **A mapping onto a display kind without carrying it:** the list would need a rule of its own for
  rights and filters. Carrying the type uses the rules objects already have.
- **A second object route and a directory of display kinds:** a second rule for information the
  type list and the catalog already give.
- **A filtered module list as a route of its own:** two lists of modules with different rules.
  One route, filtered per caller, is enough.
- **Sections of one module inside pages of another:** dropped until a case needs them. Modules
  add to other modules through object tabs and rows of display kinds.
- **The view last used cleared at sign-out:** it is kept per account and tenant and checked against
  the list at the start, so nothing is shown that is no longer listed.
- **A settings form and an object view as building blocks for modules:** one way is enough: a
  module declares `settingsType`, and the frame shows the form; the object page is the frame's.

## Consequences

Modules that are reached only through the tree of all aspects need a work view before 0.13; the
short form with `<base-aspect-tree>` is enough. Modules that use `instances`, `tabs`, `@signals` or
the levels `app` and `tab` set `minKernel`, because older servers refuse unknown levels. `typecat` warns about
a work page without `icon` from 0.12.x and refuses it from 0.13; the server never refuses a module
for it.

Lists of pages and apps depend on data once they carry instances, so their `ETag` changes with
objects, not only with the catalog. `GET /v1/modules` answers less to callers who are no tenant
administrators from 0.13; tools run as administrators and see no change.

Two modules that manage agents each add a section to the tab Agents instead of a tab of their own,
so "My settings" does not grow a tab per module for the same subject. Every frame page that accepts
sections is a promise of the frame: the list starts with one and grows only by decision. A server
that does not know `in` ignores it and the page stays a tab of its own, so a module needs no
`minKernel` for it.

The frame grows: sidebar, administration tree, object page, the building blocks and the instance
list are its code, and modules get less freedom in how lists and objects look. In return equal
things look and behave the same in every module, and what a caller may see is decided in one place,
the server.
