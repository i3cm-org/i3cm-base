# Bundled modules

The kernel image brings modules with it. At start the server copies them into the modules
directory (`I3CM_BUNDLED_MODULES` to `I3CM_MODULES_DIR`); see
[docs/operator/README.md](../../docs/operator/README.md#upgrades).

They come from two places, both read by the image build (`deploy/Dockerfile`, stage `modules`):

- **Published packages**, named in [`deploy/modules.lock.json`](../modules.lock.json): one entry
  per module, `{ "name", "version", "sha256", "url" }`, for example
  `{ "name": "dms", "version": "0.5.1", "sha256": "493bff72…", "url":
  "https://github.com/i3cm-org/i3cm-dms/releases/download/v0.5.1/dms-0.5.1.tar.gz" }`. Today the
  lock names `dms` 0.5.1 and `mail` 0.13.0 (which requires `dms`), both mandatory, each from its
  signed release package (the signature is the asset at the same URL with `.sig`). A module's
  `requires` names modules, not versions: the lock alone decides which version of `dms` comes
  with `mail`, so the two entries are changed together when one needs the other's newer version. `url` is
  the package's release asset (`<name>-<version>.tar.gz`, https only); `sha256` is the SHA-256 of
  that `.tar.gz` file itself (`sha256sum dms-0.5.1.tar.gz`), not a line of the package's
  `SHA256SUMS`, which lists the files inside it. The build fetches each package (it needs https
  access to every `url`) and refuses it when the checksum differs from the entry, a file differs
  from the package's `SHA256SUMS`, it holds another module or names another version in
  `module.json`, or it has files outside the module's own places (`ui/<name>.html`,
  `ui/<name>/`). It is unpacked with `tools/typecat/bundle.mjs`; nothing of these modules is kept
  in the repository. To bundle a new version, change its entry; to add a module, add one. A change
  takes effect with the next image build (`docker compose -f deploy/compose.yaml up -d --build`)
  and the start after it. A bundled module is active in tenants only when it is mandatory (or a
  mandatory module requires it); otherwise tenant administrators activate it. A module that the
  new image brings as mandatory for the first time is activated by the module sync in every
  existing tenant at that start, with the modules it requires. The mandatory modules `text` and
  the colour schemes (`colors`) get their entries here in a later release, once their signed
  packages are published; the transport modules of mail (`mail-smtp`, `mail-imap`, …) are
  not bundled.
- **Modules kept in this directory** until they have a published package: `tasks` and `office`.
  `SOURCES` names where each comes from; `tools/bundle-modules.sh` exports them from
  their repositories and writes the files here (`<name>.json`, `<name>.wasm`, `ui/`, `src/`). Once
  a module has a published package, its files here are removed and it gets an entry in the lock
  file instead. A module is in one place only: the build stops when both name it.
