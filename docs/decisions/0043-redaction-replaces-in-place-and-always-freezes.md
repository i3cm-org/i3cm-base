# 0043 — Redaction replaces values in place, in every version, and always freezes

- Status: proposed
- Date: 2026-12-09

## Context

The kernel keeps every version of an object. Purging an object (`purge-object`) removes it with its
whole history, which is too much when only some values must go (a name, a note, the file of a
document) and the object, its links and its place in the history of others must stay. A provisional
form of redaction is needed now; a form that keeps the old versions intact and still hides the
values is left for later.

## Decision

1. **In place.** A redaction replaces the named attributes in every row of the object's type
   tables, the named texts in every row of its texts and the content in every content version.
   `null` removes a value, or removes a text from every version. No version and no id is added for the
   replaced values; references, types, placements, rooms and rights stay. Parts are redacted one by
   one.
2. **Only the operator,** on the command line (`i3cm-server redact --tenant --file --who`) and on
   the operator routes for people (`POST /v1/operator/tenants/{id}/redact`), never through the
   object API. A reason is required.
3. **Always frozen.** The redacted object is frozen with its current parts, as `freeze` does: one
   new state row, so `_version` rises and the history lists the redaction. An object frozen
   already gets the version without a new state. Objects whose type is never frozen otherwise
   (`@noFreeze`: accounts, groups, rooms) are frozen as well, but only when the operator confirms
   it (`--freeze-structure`, `"freezeStructure": true`); without it nothing is written
   (`redact.freeze_structure`). Only a redaction freezes them; `freeze` keeps answering
   `object.no_freeze`.
4. **Checked like a write.** A replacement must fit its attribute (`redact.invalid_value`), a
   required attribute cannot be removed (`redact.required`), unique attributes stay unique
   (`value.not_unique`, `integrity.not_unique`), and only attributes, texts and content the object
   carried in some version can be named (`redact.unknown_attribute`).
5. **Logged without old values.** The redaction is a transaction of the tenant (`function` `redact`,
   numbered like every write, an audit line `object.redacted`) and an entry in `purge_log` with that
   transaction, the replacements as the rows now hold them (per table, columns in camel case), the
   texts, the reason and who. The hash of a replacement content is the one hash the log holds.
6. **A form a restore can apply.** The entry names the replacements per table
   (`summary.values`), so a backup that reads the tenant's transactions can carry it and a restore
   can apply it to every version before it. Texts are in `summary.texts` (text type → replacement
   or `null`), because a text table holds several text types per object and a replacement per
   table would reach all of them. Backups as they are today (a database dump) keep the old values.
7. **Content.** The replacement comes as a pickup ticket of the tenant and follows the content
   rules of an order (a type with content, a media type, the media type the type declares). Tickets on each replaced
   file and the object's office autosaves are dropped. With `deleteBlob` each replaced file that
   nothing else names is removed right after the commit, after counting the rows that name it
   again as the collector does, also a file from before 0.12 in the shared place when no tenant
   names it; a file still named stays and the answer says `blobShared`.
8. **Derived data goes with it.** The object's full-text index rows are built anew and stored
   answers of idempotent orders naming it are dropped, in the same transaction.
9. **`purge-object`** becomes a numbered transaction of the tenant (`function` `purge`) that its log
   entry names, so a backup carries purges as well.

## Alternatives considered

- **A new version holding the replacements, the old ones hidden from readers.** Keeps the history
  intact, but the old values stay in the database and in every backup; it needs a reading rule for
  every path to old versions. Left for a later form of redaction.
- **Purging the object and creating a copy with the replacements.** New ids break every reference
  to the object and its place in the history of other objects.
- **Not freezing objects whose type is never frozen** (the redaction logged, the object left
  changeable). A redacted value could be written again by anyone with the right to write; the
  confirmation flag keeps the freezing from happening by accident instead.
- **Texts in `summary.values` like the attributes.** The text table holds every text type of an
  object, so one replacement per table would overwrite all its texts in a restore.

## Consequences

- **A redacted object can never be deleted or purged**, nor can a whole it is a part of or what it
  points to through data ends, because it is frozen. If an object must go entirely, the operator
  purges it instead of redacting it; `purge-object` is not changed.
- A backup taken before keeps the old values; restoring it brings them back, and the operator
  redacts again.
- Not reached: old row versions the database keeps until vacuum, WAL archives and replicas, the
  server's log output, earlier audit lines, other objects holding the same value, what modules and
  drones stored, and copies outside the instance.
- A redacted account can never change again. The confirmation flag makes the operator name that
  consequence each time.
- The search index of the redacted objects is rebuilt in the same transaction.
