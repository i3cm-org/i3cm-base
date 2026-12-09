# 0036 — Two images for two platforms; mandatory modules bring what they require

- Status: proposed
- Date: 2026-12-09

## Context

Releases 0.12.1 to 0.12.3 published one image, `ghcr.io/i3cm-org/i3cm-base`, for linux/amd64
only. It declared `VOLUME /var/lib/i3cm/modules /var/lib/i3cm/data`, so a container run without
mounts left anonymous volumes behind, and the UI ran from a plain nginx image as root, with the
files of the checkout mounted into it. Controllers that start instances (i3cm-start) need images
they can pin by version and digest, for both server platforms, with labels that say what they are.

At the same time, more modules become mandatory (`mail`, `text`, the colour schemes), and they
require modules of their own (`mail` requires `dms`). A mandatory module was active in every tenant
by itself, but the modules it required were not: a mandatory module could be active in a tenant
where a module it builds on was not, and nothing brought a newly mandatory module's requirements
into existing tenants. While the start syncs many tenants, operators had no sign of it besides the
operator status call.

## Decision

1. Two images per release: `ghcr.io/i3cm-org/i3cm-kernel` (server, command line, catalog, typecat,
   bundled modules; entry point `i3cm-server`, command `serve`) and `ghcr.io/i3cm-org/i3cm-ui`
   (nginx without root, port 8080, the static UI, the API passed to the kernel). Each is one index
   for linux/amd64 and linux/arm64, tagged with the release's tag, never only `latest`, and signed
   by digest with cosign like the image before.
2. The kernel's Rust code is compiled on the build machine for the target platform (a cross
   toolchain and the target's OpenSSL from Debian's multiarch packages), not under emulation; only
   the few commands of the final stage run on the target platform. The UI image runs no command on
   the target platform at all.
3. Neither image declares a volume. The kernel image runs with a read-only root file system, no
   capabilities, `no-new-privileges`, uid 10001, a tmpfs on `/tmp` and the two mounted volumes; the
   UI image writes only to `/tmp` (its server block is written there at start). The compose files
   run both that way, and a CI job runs the kernel image so on every push.
4. Labels: `org.opencontainers.image.version`, `revision` and `source` (set by the build), `licenses`,
   `title`, `description`, `org.i3cm.role` (`kernel`, `ui`) and on the kernel
   `org.i3cm.kernel.features`, the list of `GET /v1/version` joined by commas. The label is written in
   the Dockerfile; a test keeps it equal to the list in the code.
5. **The old name is kept for one release.** 0.12.4 publishes the kernel image also as
   `ghcr.io/i3cm-org/i3cm-base:v0.12.4`: the same digest, signed under that name too. From 0.12.5 on
   only `i3cm-kernel` is published. The upgrade note asks operators to change their compose files
   and scripts with 0.12.4.
6. Every push builds both images (not published); the shared workflow of the organisation builds
   and releases them in two calls, one per image.
7. A mandatory module brings its `requires` chain: the modules a tenant has without activation are
   `base`, the modules mandatory there, and every module they require, directly or through others.
   This set is computed from the catalog wherever the kernel asks which modules are active (requests,
   the module sync, new tenants, withdrawing installs); nothing is stored. A module only for
   development tenants is never in the set of another tenant.
8. When a module becomes mandatory, or a mandatory module starts to require another one, the
   module sync at the next start activates it in every tenant: rooms, profiles, carriers, records,
   and its `activate` hooks, which run because the tenant has no version of it recorded yet. A
   failure holds the module in that tenant only; the tenant opens and the others go on. No upgrade
   command of its own is needed for the modules that become mandatory with 0.12.
9. `GET /health` stays 200 and answers JSON: `{"status": "ok"}`, and while the start's pass runs
   also `syncing` with the tenants of that pass that are done, waiting (running included) and
   failed (as a whole, or with a module held). It reads only the process's memory, never the
   database.
10. `I3CM_SYNC_PARALLEL` sets how many tenants a container syncs at a time, by default 4 and never
    more than the pool allows; the older name `I3CM_MODULE_SYNC_SLOTS` still counts when the new one
    is not set.

## Alternatives considered

- **Stop publishing `i3cm-base` at once:** simpler (no aliases in the release workflow), but every
  setup and controller pinned to the old name would find no 0.12.4 without warning. One release with
  both names gives a version in which to switch.
- **Build arm64 under emulation:** no cross toolchain, but a release build of the server under QEMU
  takes hours and exceeds the job limits.
- **Build each platform on its own runner and join the indexes:** fast and native, but needs a new
  job structure in the shared workflow; cross-compiling fits the existing single build.
- **The UI from the kernel image:** one image less, but the question is open; 0.12 keeps two.
- **Store the activation of required modules (`module_active`):** a required module would stay
  active when its mandatory module no longer requires it. Computing the set keeps it equal to the
  catalog and needs no migration; modules cannot be deactivated yet anyway.
- **A plain-text `/health` with a separate status route:** the body was `ok` and no client read it;
  JSON on the same route is what the container health check and controllers already call.

## Consequences

- Operators change image names and, for the UI, the container port (8080 instead of 80) with 0.12.4.
  A `docker run` that relied on the anonymous volumes of the old `VOLUME` line must mount named
  volumes before upgrading; the upgrade note says how to find them.
- The release workflow needs the shared workflow's support for several images in one run and for
  aliases; it is pinned to that commit.
- `GET /health` now answers JSON instead of the text `ok`.
- A module that becomes mandatory runs its `activate` hooks in tenants that have data already; its
  authors write them for that.
- After 0.12.4 the alias in the release job is removed.
