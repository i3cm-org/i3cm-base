# 0031 — View providers assemble default views in module code, with the caller's rights

- Status: proposed
- Date: 2026-12-08

## Context

A type's default view shows an object in a mixed list (search hits, the header of a viewer, any
list of ids): an icon, the display name, a description in Markdown and the views it opens in. It
is declared on the type with `@defaultView` and filled from the object's own attributes by the
module's Fluent messages. That cannot pull values from other objects (the sender's name instead of
its id, the title of the project a document concerns) and cannot compute anything (a count, a
sum, a state derived from several attributes). The declaration should stay the normal case, but a
module needs a way to assemble the display from other attributes and from linked objects in code.

Constraints:

- Module code must not show a caller anything the caller may not read, also not by caching.
- Lists of 100 to 200 objects must stay fast; a slow or broken module must not break the list.
- Hidden objects stay hidden as everywhere else.
- Components built against older WIT worlds keep running unchanged.

## Decision

1. **Annotation.** `@defaultView({ icon, iconRule?, views?, provider? })`: `provider` names an
   operation of the module that declares the type (`op` or `ns:op`, kept as `ns:op` in the
   catalog). It must be marked `dataSource: true` and must not be `hookOnly`. `typecat` refuses
   anything else (`defaultView.provider_unknown`, `defaultView.provider_not_data_source`), and so
   does the server when it loads the catalog. A subtype without its own `@defaultView` inherits the
   provider with the rest of the view.
2. **A module operation, no new WIT function.** The provider is an ordinary data-source operation
   reached through the existing `run` export. A new export in the WIT world would have to be
   implemented by every component built against it, and the provider needs nothing the host
   interface does not already offer (`get`, `query`, `ends`, `search`, `person-settings`).
   The current world, `i3cm:module@0.10.0`, was released with kernel 0.12.2 and is frozen; view
   providers need no change to it. Components of every supported WIT version can be providers.
3. **One call per provider and type, per request.** The kernel builds the declared entries first.
   Then, for each (provider, type), it calls the provider once with every object of the request
   that is not cached: `{"type", "lang", "aspect", "objects": [{"id", "values"}]}`, where `values`
   are the readable attributes the Fluent messages see. A list of 200 objects of one type is one
   call.
4. **The caller's rights.** The provider runs in the identity of the caller, read only (every
   write is refused with `module.read_only`), on a transaction of its own that is rolled back. It
   gets only the objects the caller has an entry for, and reads everything else through the
   host functions, which check the caller's rights. It never runs as the module's carrier.
5. **Hidden objects.** The objects asked for by id count as in the rest of the route: a hidden
   one only for a caller who may hide it. The provider itself runs with the request's own
   context, so its reads by id and its lists treat hidden objects exactly as for the caller.
   Hiding and showing again now give the order a commit number, like any other write.
6. **The answer.** `{"objects": {"<id>": {"values": {...}, "fields": [{"key", "value"}]}}}`.
   `values` (text of at most 1000 characters, numbers, booleans or null, at most 50 per object,
   names of at most 64 letters, digits and `_`) become extra variables of the name
   and description messages, and override attributes of the same name. They are masked in the
   Markdown like every placeable. `fields` (at most 20 per object, plain text) come out as
   `fields: [{"key", "label", "value"}]`, with the label taken from the module's message
   `<ns>-<Type>--field-<key>`. An answer that names an object it was not given, or breaks a limit
   or the shape, is refused as a whole (`defaultView.provider_bad_answer`).
7. **Budget and fallback.** All providers of one request share 2 s (`PROVIDER_BUDGET`). A
   provider that fails, traps, writes, answers badly or runs out of time leaves its entries as
   declared, and each such entry says so: `provider: {"op", "state": "failed" | "timeout",
   "error"}`. The server logs a warning. Nothing falls back silently.
8. **Cache.** Answers are kept for at most 60 s per process, keyed on tenant, account, the
   tenant's commit number, the modules active in the tenant, language, aspect, `hidden`, whether
   the person made the request, provider, type and object. Any committed
   write in the tenant gives a new commit number: a changed value or link of any object, a new or
   removed assignment, a hidden object. A cached entry says `cached: true`. Failures are not
   cached.

## Alternatives considered

- **A cache keyed on the object's version:** the display depends on other objects (the sender's
  name) and on the caller's rights. A key on the object's own version would serve stale values
  after the linked object changed, and an old answer after an assignment was removed. The tenant's
  commit number covers both, at the price of fewer hits in busy tenants.
- **Run the provider as the module's carrier:** it could show values the caller may not read.
  Refused.
- **A new export `describe` in the WIT world:** breaks every component that does not implement
  it, and offers nothing a data-source operation does not.
- **One call per object:** 100 instances and transactions for one list. One call per type keeps
  the cost per request flat and lets the provider read shared linked objects once.
- **Let the provider return finished Markdown:** values from other objects would reach the
  description unmasked. The provider returns values; the module's message carries the mark-up.

## Consequences

- Modules get computed and linked display values without giving up the declaration: the Fluent
  message stays the template, code only fills in values and fields.
- A list with a provider costs one module call per type on the first request; repeated requests
  in an unchanged tenant come from the cache. In tenants with many writes the cache helps little,
  and the provider's speed decides.
- A broken provider shows up in every entry it touches (`provider.state`) and in the server log,
  and the list still answers.
- Hiding and showing objects now count as writing transactions of the tenant (they get a commit
  number).
- Providers of one request run one after another; a slow one can use up the time of the others.
  Each call opens a database transaction of its own beside the request's.
- A provider is also callable as `POST /v1/modules/{m}/ops/{op}`, with that caller's rights.
- The cache is held in each process, bounded by entries and by bytes (64 MiB); the oldest answers
  go first.
- Not covered yet: the frame's own lists and trees do not render default views; the icon cannot
  be chosen by a provider.
