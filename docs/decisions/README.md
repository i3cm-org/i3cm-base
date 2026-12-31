# Architecture decisions

Decisions that shape the product, in the format of MADR (Markdown Architectural Decision
Records). Each record states its context, the decision, the alternatives considered and the
consequences. A record is never rewritten in substance: a later decision supersedes it and the
old record points to its successor.

New records start from [the template](0000-template.md).

| Record | Decision | Status |
|---|---|---|
| [0001](0001-rest-api-with-self-description.md) | A REST API that describes itself, not a single RPC endpoint | accepted |
| [0002](0002-module-code-as-webassembly.md) | Module code runs as WebAssembly components inside the kernel | accepted |
| [0003](0003-types-in-typescript.md) | Types, aspects and profiles are declared in TypeScript and compiled to a catalog | accepted |
| [0004](0004-rights-from-profiles.md) | Rights come from profiles; data only decides where a right applies | superseded by 0014 |
| [0005](0005-references-without-direction.md) | References have no direction | superseded by 0015 |
| [0006](0006-files-only-through-uploads.md) | Files travel only through upload ids | superseded by 0016 |
| [0007](0007-signed-module-packages.md) | Module packages are signed; development instances accept unsigned ones | accepted; point 3 superseded by [0037](0037-unsigned-packages-need-a-second-switch-and-module-code-is-precompiled.md) |
| [0008](0008-ui-frame-template-per-module.md) | The user interface is the kernel's frame, one template per module, and module code in the browser | accepted |
| [0009](0009-optimistic-writes-and-leases.md) | Optimistic writes with the version in the object, conflicts as results, and leases | accepted |
| [0010](0010-errors-name-the-next-step.md) | Every error names the next step | accepted |
| [0011](0011-no-silent-fallback.md) | No silent fallback | accepted |
| [0012](0012-state-outside-the-image.md) | State lives outside the image | accepted |
| [0013](0013-generators-with-origin-and-identity.md) | Recurring work runs as generators with an origin and an identity | accepted |
| [0014](0014-rights-act-at-rooms.md) | Rights act at rooms; profiles carry no conditions | accepted |
| [0015](0015-references-are-directed.md) | References are directed: each end is data or a lookup | accepted |
| [0016](0016-contents-are-blobs-per-tenant.md) | Contents are blobs by hash per tenant; uploading carries no rights | accepted |
| [0017](0017-objects-can-be-protected.md) | Objects can be protected: delete locks, freezing, derived texts | accepted |
| [0018](0018-parts-take-the-rights-of-their-whole.md) | Parts take the rights of their whole | accepted |
| [0019](0019-placements-are-equal.md) | Placements are equal; moving objects is the business of modules | accepted |
| [0020](0020-stored-content-is-never-run-as-a-page.md) | Stored content is never run as a page | accepted |
| [0021](0021-products-depend-only-on-the-kernel.md) | Products depend only on the kernel; shared libraries live in the kernel repository | accepted |
| [0022](0022-pages-by-level.md) | Pages per module by level, hooked into Administration by rights | proposed |
| [0023](0023-ui-static-files-through-the-api.md) | The user interface is static files that fill templates through the same API | accepted |
| [0024](0024-shared-markdown-renderer.md) | Markdown is rendered by one shared renderer with a fixed sanitiser profile | proposed |
| [0025](0025-assignments-are-objects-and-park-rooms-belong-to-their-module.md) | Assignments are objects with limits on granting; park rooms belong to their module | proposed |
| [0026](0026-modules-and-profiles-are-objects.md) | Modules, profiles and what modules register are objects | proposed |
| [0027](0027-qr-codes-from-a-library-with-our-own-epc-payload.md) | QR codes come from a library; the kernel writes the EPC payload itself | proposed |
| [0028](0028-one-operator-tenant-and-operator-sessions.md) | The operator works in one operator tenant, with sessions the browser cookie cannot open | proposed |
| [0029](0029-hosts-deployments-and-a-bridge-with-acknowledgement.md) | Hosts and deployments are objects of the operator tenant; drone tokens cross over a bridge with acknowledgement | proposed |
| [0030](0030-direct-operations-and-agent-panes-through-their-module.md) | Some operations run only on an account's own request; agent panes go through their module | proposed |
| [0031](0031-view-providers-assemble-default-views-with-the-callers-rights.md) | View providers assemble default views in module code, with the caller's rights | proposed |
| [0032](0032-agents-a-person-invites-get-a-copy-of-their-rights.md) | Agents a person invites get a copy of the person's rights, never administration | proposed |
| [0033](0033-catalog-and-installs-through-objects.md) | The catalog and installs are objects; a new package waits for the operator's window | proposed |
| [0034](0034-earlier-states-need-history-and-frozen-objects-pin-what-they-point-to.md) | Earlier states need the right `history`; a frozen object pins what it points to | proposed |
| [0035](0035-tokens-and-invitations-are-objects.md) | Tokens and invitations are objects; the index of their hashes is derived from them | proposed |
| [0036](0036-two-images-and-mandatory-modules-bring-what-they-require.md) | Two images for two platforms, the old image name for one release; mandatory modules bring what they require | proposed |
| [0037](0037-unsigned-packages-need-a-second-switch-and-module-code-is-precompiled.md) | Unsigned packages need a switch of their own; module code is precompiled like workers | proposed |
| [0038](0038-command-line-and-controller-contract.md) | The command line and the controller's routes are a contract with fixed codes and an audit trail | proposed |
| [0039](0039-development-mode-later-per-tenant-and-one-way.md) | Development mode can be switched on later, per tenant, and never off | proposed |
| [0040](0040-modules-make-agent-accounts-for-the-person-who-asks.md) | Modules make agent accounts for the person who asks; secret answers are never kept | proposed |
| [0041](0041-generators-and-tenant-settings-are-objects.md) | Generators, their templates and the settings of a tenant are objects; each run is a version | proposed |
| [0042](0042-backup-reads-transactions-restore-in-two-phases.md) | Backup reads the tenant's numbered transactions; restore writes rows, then contents | proposed |
| [0043](0043-redaction-replaces-in-place-and-always-freezes.md) | Redaction replaces values in place, in every version, and always freezes | proposed |
| [0044](0044-upgrade-012-checks-and-completes-the-start-migration.md) | `upgrade-012` checks and completes the migration the start makes | proposed |
| [0045](0045-a-module-gives-another-modules-agent-a-profile-of-its-own.md) | A module gives another module's agent account a profile of its own, at the sponsor's request | proposed |
| [0046](0046-facets-move-with-their-host-by-consent.md) | Facets move with their host when their module consents (`@movesWithHost`) | superseded: moving needs the right on `*` or on one original type, every other type goes along |
| [0047](0047-accept-then-attach-a-part-type-drones-finish.md) | Accept, attach a part type, let drones finish; no queue, clients stay simple | proposed |
| [0048](0048-modules-register-entries-the-frame-decides-how-they-behave.md) | Modules register apps, work views, administration views, settings and object tabs; the frame decides how they behave | accepted |
| [0049](0049-a-refused-save-becomes-a-save-conflict-document.md) | A refused save becomes a document of its own with a save conflict and a task | proposed |

Records 0014 to 0022 and 0024 to 0046 belong to milestone 0.12, which is in progress: what they decide is built on the
development line, not yet in a release. "Proposed" means built that way but not settled. Record 0023 writes down an earlier decision
that the frame has followed since before 0.12. Record 0048 is decided and not built yet: its
additive parts are planned from 0.12.x, the switch of the frame for 0.13. Record 0049 is
planned for 0.13; its first build step is built, the second is not yet.
