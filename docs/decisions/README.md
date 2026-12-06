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
| [0004](0004-rights-from-profiles.md) | Rights come from profiles; data only decides where a right applies | accepted |
| [0005](0005-references-without-direction.md) | References have no direction | accepted |
| [0006](0006-files-only-through-uploads.md) | Files travel only through upload ids | accepted |
| [0007](0007-signed-module-packages.md) | Module packages are signed; development instances accept unsigned ones | accepted |
| [0008](0008-ui-frame-template-per-module.md) | The user interface is the kernel's frame, one template per module, and module code in the browser | accepted |
| [0009](0009-optimistic-writes-and-leases.md) | Optimistic writes with the version in the object, conflicts as results, and leases | accepted |
| [0010](0010-errors-name-the-next-step.md) | Every error names the next step | accepted |
| [0011](0011-no-silent-fallback.md) | No silent fallback | accepted |
| [0012](0012-state-outside-the-image.md) | State lives outside the image | accepted |
| [0013](0013-generators-with-origin-and-identity.md) | Recurring work runs as generators with an origin and an identity | accepted |
| [0014](0014-pages-by-level.md) | Pages per module by level, hooked into Administration by rights | proposed |
| [0015](0015-ui-static-files-through-the-api.md) | The user interface is static files that fill templates through the same API | accepted |
| [0016](0016-shared-markdown-renderer.md) | Markdown is rendered by one shared renderer with a fixed sanitiser profile | proposed |
