# Bundled modules

The kernel image brings modules with it. At start the server copies them into the modules
directory (`I3CM_BUNDLED_MODULES` to `I3CM_MODULES_DIR`); see
[docs/operator/README.md](../../docs/operator/README.md#upgrades).

They come from two places, both read by the image build (`deploy/Dockerfile`, stage `modules`):

- **Published packages**, named in [`deploy/modules.lock.json`](../modules.lock.json), which
  says which modules and versions the image bundles. One entry per module:
  `{ "name": "<name>", "version": "<version>", "sha256": "<64 hex digits>" }`.
  - The package is the module's release asset in i3cm-org,
    `https://github.com/i3cm-org/i3cm-<name>/releases/download/v<version>/<name>-<version>.tar.gz`,
    and its signature is the same URL with `.sig`. An entry may name another `"url"` for a
    package released elsewhere in i3cm-org; it must lie below `https://github.com/i3cm-org/`.
  - `sha256` is the SHA-256 of that `.tar.gz` file itself (`sha256sum <name>-<version>.tar.gz`),
    not a line of the package's `SHA256SUMS`, which lists the files inside it.
  - The build (`tools/typecat/bundle.mjs`) fetches each package and its signature; it needs https
    access to github.com. It refuses the package when the checksum differs from the entry, the
    signature is not one by the key of i3cm-org (`deploy/keys/i3cm-org.pub`, the key the server
    trusts), a file differs from the package's `SHA256SUMS`, it holds another module or names
    another version in `module.json`, or it has files outside the module's own places
    (`ui/<name>.html`, `ui/<name>/`). Nothing of these modules is kept in the repository.
  - To bundle a new version, change `version` and `sha256` of its entry; to add a module, add
    one. A change takes effect with the next image build
    (`docker compose -f deploy/compose.yaml up -d --build`) and the start after it.
  - A module's `requires` names modules, not versions: the lock alone decides which version of a
    required module comes with the module that requires it. Change both entries together when
    one needs the other's newer version.
  - A bundled module is active in tenants only when it is mandatory (or a mandatory module
    requires it); otherwise tenant administrators activate it. A module that the new image
    brings as mandatory for the first time is activated by the module sync in every existing
    tenant at that start, with the modules it requires.
  - The mandatory modules `text` and the colour schemes (`colors`) get their entries here in a
    later release, once their signed packages are published; the transport modules of mail
    (`mail-smtp`, `mail-imap`, …) are not bundled.
- **Modules kept in this directory** until they have a published package: `tasks` and `office`.
  `SOURCES` names where each comes from; `tools/bundle-modules.sh` exports them from
  their repositories and writes the files here (`<name>.json`, `<name>.wasm`, `ui/`, `src/`). Once
  a module has a published package, its files here are removed and it gets an entry in the lock
  file instead. A module is in one place only: the build stops when both name it.
