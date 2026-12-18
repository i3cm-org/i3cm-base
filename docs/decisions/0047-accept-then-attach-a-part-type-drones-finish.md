# 0047 — Accept, attach a part type, let drones finish

- Status: proposed
- Date: 2026-12-18

## Context

Modules take content from outside: mails, documents, scans, files from tools and add-ons. Many of
those are larger or harder than one order may handle. Module code reads at most 16 MiB per order
(`MAX_MODULE_CONTENT`) and has a time limit, while an upload may be far larger (`MAX_UPLOAD_SIZE`,
set by the operator for self-defence only).

If a module rejects what it cannot handle at once, every client has to know the module's limits and
work around them: split, convert, retry, wait. Each client then carries a part of the module, and a
simple client cannot exist.

The usual answer is a job queue next to the data. A queue is a second truth: jobs get lost, run
twice, or outlive the object they were for, and the state of the work is visible only in the
queue, not where the object lies.

Objects can carry several types, and modules attach facets to objects of other modules. That is
enough to carry pending work without a queue.

## Decision

1. **Clients are simple.** A client uploads the content through the kernel's uploads and gives one
   order: "take this upload as X at Y". Then it is done. It does not split, convert, wait for or
   poll anything.
2. **An order does only work that is bounded independently of the content.** It checks rights,
   takes the content from the upload, creates the object and attaches one part type (a facet) for
   each piece of processing still due. The kernel knows the size from the upload.
3. **Work that depends on the content is done by drones.** A drone finds its work through a named
   condition on the part type, locks it, hands its result in through operations of the module,
   and then detaches the part type or records a failure with a counter. Several drones may work
   on one object in sequence (the condition of the next step requires the result of the previous
   one, or the previous drone attaches the next part type) or in parallel (several part types,
   each with its own condition and lock). Limits apply to drones, not to clients.
4. **An order is rejected only for reasons the client can fix:** rights, target, the form of the
   order, a duplicate. A limit of the module's processing (content size, time, parser) is never a
   reason to reject. What the module cannot do at once it accepts and marks.
5. **Shortcuts are allowed but invisible.** A module may process small content within the order
   when that safely fits the limits. The answer to the client is the same. If the shortcut fails,
   the module falls back to (2) instead of rejecting.
6. **The client contract describes only the client's way.** The contract between a module and its
   drones (jobs, results, failure states) is a separate document a client never needs to read.
7. **No queue.** Pending work is partly finished state at the object, visible in terms of the
   module and the processing, under the object's own rights.
8. **Reuse without a special API.** To use another module's processing, attach its part type to
   your object; its drones do the rest. The state of the work may live in a record object of the
   processing module when the object itself cannot change (frozen) or when drones should not write
   to it; the part type is still what starts the work.

## Alternatives considered

- **Reject above a limit and let clients prepare the content:** every client becomes part of the
  module; simple clients (a mail add-on, a script) cannot be written.
- **A job queue next to the objects:** a second truth with its own failure modes, and the state of
  work is not visible where users look.
- **Process everything within the order:** bounded by the order's limits; large content fails.

## Consequences

- Module operations that take content from outside accept every size the kernel's uploads accept.
- Each kind of processing is a part type with named conditions, a drone contract and a failure
  state with a counter. The first drone built after this record, the mail cutter (part type
  `mail:CutRecord`, conditions `@mail:needsCut` and `@mail:readyToCut`), is the reference for later
  ones.
- Client contracts shrink to "upload, hand in, done".
