# 0039 — Development mode can be switched on later, per tenant, and never off

- Status: proposed
- Date: 2026-12-09

## Context

Until now a tenant was a development tenant only if it was created as one
(`init-tenant --development` on an instance with `I3CM_ALLOW_DEVELOPMENT=true`). An organisation
that starts with an ordinary tenant and later wants the studio, a module only for development
tenants or on-demand schedules in it had to create a second tenant and move everything over.

Development mode loosens several things inside a tenant: modules with `developmentOnly` can be
activated and modules with `mandatory: "development"` are active, any signed-in account may run the
source check and read the sources of every installed module, tenant administrators run schedules on
demand, purging no longer asks for the tenant's name, and on a plain-HTTP development instance or an
office proof check in log mode, cookies and office calls are treated more loosely. Unsigned packages
are not part of it: they are an instance-wide matter behind a second switch
(`I3CM_ALLOW_UNSIGNED_PACKAGES`, record 0037).

## Decision

1. An existing tenant can be switched to development mode, one tenant at a time: on the command
   line `i3cm-server set-development <tenant> --confirm <tenant>`, and over the operator routes for
   people `PUT /v1/operator/tenants/{id}/development` with `{"development": true, "confirm":
   "<tenant name>"}`. Both follow the existing patterns: the command line like `purge-tenant`
   (confirmation by name, fixed exit codes, `--json`), the route like the other tenant routes of the
   operator (a person holding `base:operator`, an operator session, or the operator secret).
2. Only on an instance that allows development tenants (`tenant.development_not_allowed`, refused
   like `init-tenant --development` there). The operator tenant is never switched
   (`tenant.development_operator`), just as `init-tenant --operator` and `--development` exclude
   each other.
3. The switch is one way. `--off`, `"development": false` and `DELETE` on the route are always
   `tenant.development_one_way`, whatever the tenant and the instance. A tenant that is a development
   tenant already answers `unchanged` and needs no confirmation.
4. The switch and its audit line (`tenant.development_on`, target `<id> <name>`) are written in one
   transaction in the tenant, with `function` `cli` and the tool `cli:<user>`, or `operator` and
   `operator:<login>`; the operator route also writes a line in the operator tenant. A repeat that
   changes nothing is audited too, marked `unchanged`.
5. The tenant keeps `development_since`: the time of the switch, or its creation for a tenant
   created as a development tenant (filled in for existing ones on the first start). It shows in
   `GET /v1/operator/tenants` (`development`, `developmentSince`) and in `_tenant` of `GET /v1/me`.
6. Right after the switch the module sync runs for the tenant, as for a new tenant, so that modules
   mandatory in development tenants have their rooms, profiles and carriers at once. A failure is
   reported as a warning and repeated at the next start; repeating the switch runs the sync again,
   which also completes a switch whose process ended before its sync.
7. Whether an instance allows development tenants is a property of the store, read from
   `I3CM_ALLOW_DEVELOPMENT` when it connects and settable by the server and by tests, so that the
   route needs no environment lookup of its own and tests need not change the process environment.

## Why it never goes back

Once in development mode, a tenant may hold data written by modules or schedules nobody reviewed,
by an office whose proof was not checked, or after looser checks of sources. The kernel records who
wrote what, but it cannot tell from the data itself whether a given object depends on something
that only development mode allowed. Switching back would present all of it as production data
again. The honest way back is a new ordinary tenant into which the operator moves the data that is
still trusted; `developmentSince` says from when on the old tenant's data cannot be taken as
production data.

## Alternatives considered

- **A switch in both directions:** simple to build, but it would let a tenant shed its development
  past silently, the opposite of what the flag is for.
- **Only the command line:** fits the host-only view of `init-tenant --development`, but the
  operator routes for people already create tenants and give claims; an operator without a shell on
  the host (or the controller of a host) would have no way.
- **Switching without confirmation:** every other irreversible command (`purge-tenant`,
  `purge-object` outside development tenants) asks for the tenant's name; this one changes what
  can be trusted in the tenant for good.
- **Marking the tenant's sync record stale in the switch, so that every container syncs it again:**
  would close the tenant (`tenant.syncing`) in running containers until their next start when the
  switch comes from the command line in another process; the direct sync plus the repeatable switch
  avoid that.

## Consequences

- A tenant can lose its standing as production data with one confirmed command; the audit line in
  the tenant, and `developmentSince`, keep that visible.
- Purging such a tenant or its objects no longer asks for the name: an operator who switches a
  tenant also makes it easier to remove.
- Modules that already act on `ctx.development` see the new value with the next request; nothing
  has to be restarted. Containers other than the one that switched serve the modules mandatory in
  development tenants once the sync of the switching process has committed.
- Nothing changes for unsigned packages: they still need both switches on the instance.
