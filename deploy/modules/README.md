# Bundled modules

The kernel image brings modules with it. At start the server copies them into the modules
directory (`I3CM_BUNDLED_MODULES` to `I3CM_MODULES_DIR`); see
[docs/operator/README.md](../../docs/operator/README.md#upgrades).

They come from two places, both read by the image build (`deploy/Dockerfile`, stage `modules`):

- **Published packages**, named in [`deploy/modules.lock.json`](../modules.lock.json): one entry
  per module, `{ "name", "version", "sha256", "url" }`. `url` is the package's release asset
  (`<name>-<version>.tar.gz`), `sha256` its checksum. The build fetches each package, refuses it
  when the checksum differs from the entry or a file differs from the package's `SHA256SUMS`, and
  unpacks it with `tools/typecat/bundle.mjs`. Nothing of these modules is kept in the repository.
  To bundle a new version, change its entry; to add a module, add one.
- **Modules kept in this directory** until they have a published package: `tasks`, `dms` and
  `office`. `SOURCES` names where each comes from; `tools/bundle-modules.sh` exports them from
  their repositories and writes the files here (`<name>.json`, `<name>.wasm`, `ui/`, `src/`). Once
  a module has a published package, its files here are removed and it gets an entry in the lock
  file instead. A module is in one place only: the build stops when both name it.
