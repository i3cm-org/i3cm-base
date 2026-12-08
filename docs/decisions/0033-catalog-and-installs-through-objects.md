# 0033 — The catalog and installs are objects; a new package waits for the operator's window

- Status: proposed
- Date: 2026-12-08

## Context

Until now only the operator installs modules, from a package file or a registry, and tenants
activate what is installed. With an operator tenant and hosts driven by a controller
(`i3cm-start`, [0029](0029-hosts-deployments-and-a-bridge-with-acknowledgement.md)), a tenant's
administrator should be able to ask for a module without a ticket to the operator, and the
controller should fetch and check packages. Two things stand in the way. A new package needs a
restart of the kernel, which interrupts every tenant of the instance, so one tenant must not be
able to trigger it at will. And what may be installed at all is the operator's decision, not a
tenant's.

## Decision

1. The catalog is `base:RegistryEntry` objects in the park room of `base` in the operator tenant,
   written only by the controller of a host, one whole list per source and call. The call names
   the signed list's version as an integer (`listVersion`). A lower version is refused, and so is
   the same version with other content. Missing entries become `withdrawn`, never deleted, so an
   install keeps pointing at what it was made from. A package entry carries `sha256` and
   `length`, an image entry `digest`; the other is refused. An entry keeps its check values for
   good: the same kind, name and version with other bytes is refused, so an offer the operator
   made always names the artefact they saw. Names, versions and sources start with a letter or
   digit and never hold `..`, because the controller may use them in paths.
2. Offering is a flag that only a person with `base:operator` sets. `I3CM_REGISTRY_OFFER_DEFAULT`
   (`all` or `none`, default `none`) says whether new entries are offered at once; the single-user
   installation sets `all`. An operator can reset a source (its version is forgotten, its entries
   withdrawn), so that a list version written by mistake does not lock the source for good.
3. Every signed-in caller reads the offered entries through `GET /v1/registry`, a projection
   without ids or flags. The objects of the operator tenant stay out of reach. An empty answer
   says `nothing_offered`, so that an administrator does not take it for an error.
4. An install is a `base:Install` object in the park room of `base` of the tenant, made by
   `POST /v1/installs`. The kernel checks everything in the same request: the right, the offer,
   withdrawal and source (`dev` only on a development instance), an existing install of the
   module, the required modules, and another version of the package on the instance or in work for
   any tenant (under a lock per package name, so two tenants asking for two versions at once do not
   both pass). The tenant's administrators install, and every account to which the new profile
   `base:installer` is assigned itself at the root; only an administrator assigns it, and only
   there, because it acts for the whole tenant.
5. A tenant's own install of a module is reported (`install.exists`) before a version conflict. It
   answers the request the tenant made, and a version conflict would send them to the operator for
   nothing. A version conflict names only the version on the instance, never another tenant's
   install.
6. Without a version, the version on the instance is taken when it is offered, else the newest
   offered release. A pre-release is never chosen unless it is named.
7. A package that is in the modules directory in the requested version (the package the operator
   installed in that version with the catalog's `sha256`, or a loaded module naming that version)
   is activated at once, without a host and without a restart. A module loaded without a version
   counts as no version.
8. A new package is carried out by the controller: `fetching`, `waiting_restart`, `syncing`. The
   controller may fetch at any time; the kernel accepts `waiting_restart` only within the window of
   the host that serves the install, or within 24 hours after a person with `base:operator`
   confirmed that one install (`install.window_closed`). It is not enough that the controller is
   trusted to respect it. A confirmation ends after a day and when the install fails, so it never
   covers an attempt months later. A tenant requests at most 3 new packages in 24 hours; taken back
   and failed installs count, otherwise taking back and requesting again would get round it. The
   host's desired state lists the installs in work once per package, so several tenants share one
   fetch and one restart; whether a restart is allowed is given per install, as the kernel checks
   it.
9. The first host whose controller moves an install serves it; other hosts no longer see it and
   cannot move it. Every step of the controller (writing the catalog, moving an install) takes the
   host's lock and checks that the token is still valid and the account still the host's, as the
   other controller steps do.
10. After the restart the module sync carries out every install whose package arrived: `active`,
    or `failed` with the activation's error. The controller's `syncing` also does this when the
    package is already there.
11. Taking back works while an install is not active. Active installs stay (`install.active`)
    because modules cannot be deactivated yet; mandatory ones answer `install.mandatory`. The
    kernel, the database and the controller are in the catalog but never installed this way
    (`install.not_installable`).
12. Every change is audited in the tenant (account, `host:<name>`, `operator:<login>`, kernel).
    The controller's and the operator's changes are audited in the operator tenant too. An operator
    lists every tenant's installs (`GET /v1/operator/installs`) to find the one to confirm.
13. The `i3cm` mount maps this to `/_registry` and `/_installed`: `mv` makes the same request as
    the API, `rm` the same deletion, and a refusal is a line in `/.i3cm-errors`.

## Alternatives considered

- **A kernel table for the catalog:** simpler, but outside the audit, the object API and the
  backup, and the operator could not look at it with the tools for objects.
- **Delete withdrawn entries:** smaller catalog, but installs would point at nothing, and a list
  rolled back by mistake would leave no trace.
- **Accept changed bytes for a known version and ask for a new offer:** keeps the list flowing,
  but the same name and version would mean two artefacts over time; refusing keeps a version one
  artefact.
- **Let the controller decide when to restart:** fewer checks in the kernel, but a controller
  taken over, or a mistake in it, would restart the instance at a tenant's request.
- **Install new packages without a restart:** not possible in 0.12. The kernel loads modules only
  at start.
- **No limit per tenant:** the window already protects the instance. But a tenant could fill the
  host's queue and the modules directory with packages nobody uses.
- **Report the version conflict first:** the instance-wide check before the tenant's own, but less
  useful to a tenant that already has the module.
- **The newest version, pre-releases included:** simplest, but a tenant that just wants the module
  would get a release candidate, or a version conflict where the version on the instance would do.
- **A confirmation without expiry:** fewer steps for the operator, but a restart could follow
  months after the operator's decision.
- **An upper limit for the list version instead of a reset:** no new route, but any limit is
  arbitrary, and a wrong value below it still locks the source.

## Consequences

- An operator decides twice: what is offered, and when the instance may restart. Neither is a
  tenant's.
- Accounts invited from another tenant do not exist yet. When they come, they must be kept from
  installing (no copy of `base:installer`, the install routes closed to them).
- A changed version of a package for all tenants stays a person's decision through
  `i3cm-server module install`.
- A controller that published wrong bytes under a version must publish a new version.
- That some tenant installs another version of a module is visible to others as a conflict, though
  not which tenant or version.
- The catalog grows with every list. Withdrawn entries stay until a later clean-up decides
  otherwise.
