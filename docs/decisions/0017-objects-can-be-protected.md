# 0017 — Objects can be protected: delete locks, freezing, derived texts

- Status: accepted
- Date: 2026-12-06

## Context

Objects shared by several modules or people must not disappear while others rely on them.
Bookkeeping and records need objects that can no longer change, only be corrected by a new object.
Some texts of a document (renderings, OCR) arise only after the document is final.

## Decision

1. **Delete lock:** a shared lock with an expiry that whoever may read an object can take. It stops
   deletion and lets reading and writing through.
2. **Freezing** is final: there is no thawing, not even by the administrator. `freeze` is a right of
   its own, with a module hook. A type can freeze its objects on creation (`@autoFreeze`).
   Structural base types (rooms, groups, memberships, accounts, among others) never freeze.
3. A frozen object takes its data ends and its parts with it; lookup ends stay free. What a frozen
   object points to cannot be deleted. (Changed with 0.13: deleting is a mark, not content. A
   frozen object as a whole and what it points to may be deleted; a part of a frozen whole goes
   only with its whole. The frozen version stays readable through the frozen object.)
4. **Derived texts** are declared per text type. They may still be written on a frozen object, with
   the right `derive`. On an object that is not frozen, `write` suffices as well; whether `derive`
   will be required there too is an open question.
5. Checks run in this order: read, then the right, then frozen.
6. The kernel knows no category of personal data. Duties such as erasure are carried out by modules
   and by the operator's tools.

## Alternatives considered

- **Thawing by an administrator:** a frozen record could then be changed after all, which defeats
  the purpose.
- **Exclusive delete locks:** one module could block others from protecting the same object.

## Consequences

- Blocked deletes and links that cannot be ended are the price of finality.
- Modules must declare their derived texts and give their workers `derive`.
- How a frozen object can be redacted for legal reasons is not decided yet (open question).
