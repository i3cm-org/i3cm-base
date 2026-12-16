# 0037 — Unsigned packages need a switch of their own; module code is precompiled like workers

- Status: proposed
- Date: 2026-12-08

## Context

Until now `I3CM_ALLOW_DEVELOPMENT` did two things at once: it allowed development tenants, and it
made the instance accept module and worker packages without a trusted signature. An operator who
wants the studio for module authors does not necessarily want unsigned code on the instance, and
the two risks differ: a development tenant is a tenant with looser checks, an unsigned package is
code and rights definitions of unknown origin. With the key of i3cm-org now built into the server
(`deploy/keys/i3cm-org.pub`), signed packages are the normal case, and the exception should be
asked for by name.

Separately, every start compiled the code of every module from WebAssembly, which costs seconds per
module and is paid again at every restart after an install. Workers already have a cache of
precompiled code, signed with the instance's secret.

## Decision

1. `I3CM_ALLOW_DEVELOPMENT` allows development tenants, nothing more.
2. `I3CM_ALLOW_UNSIGNED_PACKAGES` admits packages without a trusted signature, and only together
   with the first switch. It covers module packages (command line and operator routes, and at the
   start, where they load marked untrusted), worker packages, and catalog entries of the source
   `dev`. Set alone, it stops the start and every command with a message, rather than being
   ignored. Every refusal of an unsigned package names both switches: at install (command line and
   operator routes), at the start (`module.untrusted`, worker load errors) and in the catalog
   (`install.not_offered` with `source: dev`).
3. Module code is precompiled and kept in `<modules dir>/.cache/<sha256>-<engine hash>.cwasm`,
   with the same format, checks and cleanup as the worker cache: an HMAC under the instance's
   secret from the database, files written to a temporary file and renamed, a damaged or foreign
   file removed and compiled again, never a start error. Containers of the same user on one modules
   volume and one database share the files. The secret is one of its own (`wasm_cache` in
   `instance_secret`), and file names come from a SHA-256 over the engine's compatibility hash, so
   they stay the same across Rust releases.
4. The file is named after the SHA-256 of the module code that is compiled, not of the package:
   bundled modules have no package, and a new package with other code gets another name anyway. The
   engine hash for module code also covers the kernel version number, so another kernel version
   never loads code precompiled by a different one (development builds of the same version share
   files; wasmtime's own hash covers the code generation). Files of other versions stay 30 days for
   a rolling deploy.
5. Each cache directory (module code, workers) holds at most `I3CM_WASM_CACHE_MAX_MB` MiB (default
   2048) in all, files in use and files of other versions included. Above it, the oldest files go
   first at the start, but never a file a component of the container uses, nor one changed or hit
   within the hour (another container may use it); those stay even above the bound, with a warning.
   A precompiled module is typically a few MiB to some tens of MiB, so the default leaves room for
   several versions of every module of an instance.
6. `I3CM_WASM_CACHE=off` turns off both caches; `I3CM_WORKER_CACHE=off` keeps its meaning (workers
   only). A cache that is off reads, writes and removes nothing, so a container started without it
   does not empty the cache of the others.
7. `deploy/compose.yaml` shows the two switches only in a comment: it is the demo of a production
   setup, not a development instance. Tests set both switches where they need unsigned packages.

## Alternatives considered

- **One switch, as before:** simpler, but an instance with development tenants could not refuse
  unsigned code, and the built-in key would protect nothing on such instances.
- **The second switch on its own, without development:** would allow unsigned code on a production
  instance with nothing else marking it as a development instance; refused at the start instead.
- **Keying the cache by the package's SHA-256:** what the worker cache does; module code from the
  image's bundle has no package, and the code's own hash says exactly what was compiled.
- **No size bound:** the age rules already remove what is not used, but a volume shared by many
  versions over a month could grow large.
- **A size bound that also removes young files of other containers:** two versions sharing a volume
  would delete each other's files at every start, exactly in the rolling deploy the cache is for.

## Consequences

- Breaking for existing development instances: after the upgrade they refuse unsigned packages
  until `I3CM_ALLOW_UNSIGNED_PACKAGES=true` is set. The changelog and the operator documentation
  say so.
- Restarts load module code in milliseconds instead of compiling it; the log line `module loaded`
  says `precompiled=true`. After the upgrade every module and worker compiles once more (new file
  names, new key).
- Numbers 0034 to 0036 are reserved for records of other work of the same milestone.
- The instance's secret now also vouches for precompiled module code: a database dump together
  with write access to the modules volume is enough to plant native code, as it already was for
  workers.
