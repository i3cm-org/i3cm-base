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
   `length`, an image entry `digest`; the other is refused.
2. Offering is a flag that only a person with `base:operator` sets. `I3CM_REGISTRY_OFFER_DEFAULT`
   (`all` or `none`, default `none`) says whether new entries are offered at once; the single-user
   installation sets `all`.
3. Every signed-in caller reads the offered entries through `GET /v1/registry`, a projection
   without ids or flags. The objects of the operator tenant stay out of reach. An empty answer
   says `nothing_offered`, so that an administrator does not take it for an error.
4. An install is a `base:Install` object in the park room of `base` of the tenant, made by
   `POST /v1/installs`. The kernel checks everything in the same request: the right, the offer,
   withdrawal and source (`dev` only on a development instance), an existing install of the
   module, another version of the package on the instance or in work, and the required modules.
   The tenant's administrators install, and every account that holds the new profile
   `base:installer` itself.
5. A package that is in the modules directory in the requested version is activated at once,
   without a host and without a restart.
6. A new package is carried out by the controller: `fetching`, `waiting_restart`, `syncing`. The
   kernel accepts `waiting_restart` only within the host's `restartWindow` or after a person with
   `base:operator` confirmed that one install (`install.window_closed`). It is not enough that the
   controller is trusted to respect it. A tenant requests at most 3 new packages in 24 hours;
   taken back installs count, otherwise taking back and requesting again would get round it. The
   host's desired state lists the installs in work once per package, so several tenants share one
   fetch and one restart.
7. After the restart the module sync carries out every install whose package arrived: `active`,
   or `failed` with the activation's error. The controller's `syncing` also does this when the
   package is already there.
8. A tenant's own install of a module is reported (`install.exists`) before a version conflict.
   It answers the request the tenant made, and a version conflict would send them to the operator
   for nothing.
9. Taking back works while an install is not active. Active installs stay (`install.active`)
   because modules cannot be deactivated yet; mandatory ones answer `install.mandatory`. The
   kernel, the database and the controller are in the catalog but never installed this way
   (`install.not_installable`).
10. Every change is audited in the tenant (account, `host:<name>`, `operator:<login>`, kernel).
    The controller's and the operator's changes are audited in the operator tenant too.
11. The `i3cm` mount maps this to `/_registry` and `/_installed`: `mv` makes the same request as
    the API, `rm` the same deletion, and a refusal is a line in `/.i3cm-errors`.

## Alternatives considered

- **A kernel table for the catalog:** simpler, but outside the audit, the object API and the
  backup, and the operator could not look at it with the tools for objects.
- **Delete withdrawn entries:** smaller catalog, but installs would point at nothing, and a list
  rolled back by mistake would leave no trace.
- **Let the controller decide when to restart:** fewer checks in the kernel, but a controller
  taken over, or a mistake in it, would restart the instance at a tenant's request.
- **Install new packages without a restart:** not possible in 0.12. The kernel loads modules only
  at start.
- **No limit per tenant:** the window already protects the instance. But a tenant could fill the
  host's queue and the modules directory with packages nobody uses.
- **Report the version conflict first:** strictly the order of the checks in the specification,
  but less useful to a tenant that already has the module.

## Consequences

- An operator decides twice: what is offered, and when the instance may restart. Neither is a
  tenant's.
- Accounts invited from another tenant do not exist yet. When they come, they must be kept from
  installing (no copy of `base:installer`, the install routes closed to them).
- A changed version of a package for all tenants stays a person's decision through
  `i3cm-server module install`.
- The catalog grows with every list. Withdrawn entries stay until a later clean-up decides
  otherwise.
