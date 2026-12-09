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
   are the readable attributes the Fluent messages see (values over 4 KiB of JSON left out, the
   whole input at most 1 MiB). A list of 200 objects of one type is one call. The provider may
   get fewer objects than the page (the others cached), so it computes each object on its own.
4. **The caller's rights.** The provider runs in the identity of the caller, read only (every
   write is refused with `module.read_only`), on a transaction of its own that is rolled back. It
   gets only the objects the caller has an entry for, and reads everything else through the
   host functions, which check the caller's rights. It never runs as the module's carrier.
5. **Hidden objects.** The objects asked for by id count as in the rest of the route: a hidden
   one only for a caller who may hide it. The provider itself runs with the request's own
   context, so its reads by id and its lists treat hidden objects exactly as for the caller.
   Every order with `hide` or `unhide`, even one that changes nothing, now takes the next number
   of the tenant's sequence (its `txn`; no version of the object, so later versions may skip it).
6. **The answer.** `{"objects": {"<id>": {"values": {...}, "fields": [{"key", "value"}]}}}`.
   `values` (text of at most 1000 characters, numbers, booleans or null, at most 50 per object,
   names of at most 64 letters, digits and `_`) become extra variables of the name
   and description messages, and override attributes of the same name. They are masked in the
   Markdown like every placeable. `fields` (at most 20 per object, plain text) come out as
   `fields: [{"key", "label", "value"}]`, with the label taken from the module's message
   `<ns>-<Type>--field-<key>`. An answer that names an object it was not given, or breaks a limit
   or the shape, is refused as a whole (`defaultView.provider_bad_answer`). An error the module
   returns itself is reported as the kernel's `defaultView.provider_failed`, with the module's id
   apart in `moduleError` (checked charset, at most 64 characters), so it cannot pose as a kernel
   error.
7. **Budget and fallback.** All providers of one request share 2 s (`PROVIDER_BUDGET`). A
   provider that fails, traps, writes, answers badly or runs out of time leaves its entries as
   declared, and each such entry says so: `provider: {"op", "state": "failed" | "timeout",
   "cached", "error", "moduleError"?}`. The server logs a warning. Nothing falls back silently.
   The guest's code yields its thread every 10 ms tick and is interrupted at the deadline, so a
   loop without host calls holds no thread that serves requests; its frame has at most 64 MiB of
   memory. At most a quarter of the database pool (at least one) runs providers at once per
   process; waiting for a slot counts against the budget (`defaultView.provider_busy`). A client
   can skip providers with `views=declared` (`state` `skipped`).
8. **Cache.** Answers are kept for at most 60 s per process, keyed on tenant, account, the
   number of the tenant's sequence, a fingerprint of the caller's rights as loaded for the request
   (carriers, profiles, rights, assigned rooms, the modules not active, the hiding settings),
   language, aspect, `hidden`, whether the person made the request itself (as for
   `person-settings`), provider, type and object. Any committed write in the tenant gives a new
   number: a changed value or link of any object, a new or removed assignment or membership,
   hiding or showing an object, activating a module. The fingerprint keeps a request whose rights
   were loaded before such a commit, but which reads the number after it, from filling or using
   the entry of the newer rights. A cached entry says `cached: true`. Failures and timeouts are
   kept for 30 s with the same key, so a broken provider is not called for every list. What is
   not a commit of the tenant (the clock, module code replaced in a development tenant, the
   outside world) shows once an answer has aged out.

## Alternatives considered

- **A cache keyed on the object's version:** the display depends on other objects (the sender's
  name) and on the caller's rights. A key on the object's own version would serve stale values
  after the linked object changed, and an old answer after an assignment was removed. The number
  of the tenant's sequence covers both, at the price of fewer hits in busy tenants. A key on the
  versions of everything the provider read would be exact, but needs the host to record every
  read; not now.
- **Run the provider as the module's carrier:** one answer per object would serve every caller,
  so the cache would hit far more often, and the provider could count or name objects regardless
  of who looks. But its values reach the caller: it would show titles, names and counts of
  objects the caller may not read, and a shared cache would carry them to every caller. Refused;
  the price is a cache per account and fewer hits.
- **A new export `describe` in the WIT world:** needs a new world version (0.10.0 is frozen), so
  only components rebuilt against it could be providers, and every component built against it
  would have to implement the export, even without a default view. It offers nothing a
  data-source operation reached through `run` does not.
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
- Orders that hide or show objects now take a number of the tenant's sequence, also when they
  change nothing; versions written afterwards may skip it.
- Providers of one request run one after another; a slow one can use up the time of the others.
  Each call opens a database transaction of its own beside the request's.
- A provider is also callable as `POST /v1/modules/{m}/ops/{op}`, with that caller's rights.
- The cache is held in each process, bounded by entries and by bytes (64 MiB); the oldest answers
  go first.
- Every frame of module code (orders and hooks too) now yields its thread at each tick until its
  deadline, instead of only trapping at the deadline.
- Not covered yet: the frame's own lists and trees do not render default views; the icon cannot
  be chosen by a provider.
