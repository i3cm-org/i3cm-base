# 0022 — Pages per module by level, hooked into Administration by rights

- Status: proposed
- Date: 2026-12-06
- Planned for: 0.12 (nothing of it is available yet)

## Context

Until now a module brings at most one tool page, shown as a button in the header to everyone who
sees one of the module's aspects. The frame's own pages (Modules, Drones, Devices) are fixed
buttons, and the frame itself probes a request to decide whether an administrator's button is
shown. That does not carry real modules: a mail module needs a page for its users, a page where
each person enters their own preferences, a page to set the module up in the tenant and a page to
assign people to its profiles. These pages are for different people and belong in different
places, and who may see them must follow the rights of the tenant, not a guess in the browser.
Administration spread over header buttons does not scale with the number of modules.

## Decision

1. A module brings several pages. Each page belongs to one of six **levels**: work, own
   settings, user administration, module administration, tenant administration and operation.
   Pages beyond the work level are optional.
2. A level is a place and an audience, not a right. A page may name the profile or right it
   needs to be seen; without one, every caller who sees the module sees the page. A profile
   counts at any room here: this is visibility, not a right, and a narrower condition needs a
   right with a room. What a page may do is still checked by the server for every order.
3. The server lists only the pages a caller may see, with their titles in the caller's language.
   The frame places what is listed and decides nothing about visibility; a page the caller may
   not see is simply absent.
4. The frame places pages by level: work pages in the header, own settings in the person menu,
   and the three administration levels in a node **Administration** of the navigation tree,
   grouped by module. Operation pages never reach the tenant frame: operator pages of modules
   are declared and listed on the operator page; showing their content there is not decided
   yet.
5. The frame's own pages are listed by the same rule. For every active module the frame is
   planned to bring generic pages for user administration and tenant administration, so a module
   does not have to build them; the user administration page waits for the kernel.
6. Module pages are declared in the module's TypeScript sources and their bodies stay templates
   in the module's one template file. The existing single tool page becomes the work page `main`,
   so modules written before keep working without change.

Open: the place of own settings in the person menu is still to be confirmed.

## Alternatives considered

- **Keep one tool page per module:** too narrow; settings, set-up and user administration would
  end up on one page for everyone, or in module code that checks rights in the browser.
- **The frame decides visibility from the catalog and probes:** it would repeat the server's
  rights logic in the browser, drift from it and reveal pages the caller may not use.
- **A separate administration application:** shared parts such as forms, the theme and the
  sign-in would have to be kept in sync, against the frame-and-template approach of
  [0008](0008-ui-frame-template-per-module.md).
- **Levels as rights:** a level would then grant something by itself; keeping it a place keeps
  rights in one system, the profiles ([0004](0004-rights-from-profiles.md)).

## Consequences

- Administration grows with the modules without new buttons: each module appears as one group
  under Administration, and only for people who may use one of its pages.
- The frame cannot start without the server's list of pages; there is deliberately no fallback
  ([0011](0011-no-silent-fallback.md)), so frame and server are released together.
- Generic pages give every module user administration and a tenant view for free, but they
  depend on answer formats of the kernel that have to be fixed first.
- Page bodies are not secret: templates are static files the server serves without a token to
  anyone who can reach it. Only data is protected, as before.
- Modules have one more thing to declare and check (`typecat check` reports unknown levels,
  missing titles and templates without declaration).
