# i3cm example module

A complete i3cm module: types, a profile, a carrier, operations, a hook and a schedule, with its
code as a WebAssembly component written in Rust.

```
i3cm/          module.ts, types/, i18n/   (declarative part, read by typecat)
ops/           Rust crate, built with: cargo build --release --target wasm32-wasip2
wit/           the 0.7.0 world (default build)
wit-0.6/       the 0.6.6 world, for `--features v06` (the kernel's test that 0.6 components keep running)
wit-0.9/       the 0.9.0 world, for `--features v09` (`search`)
wit-0.10/      the 0.10.0 world, for `--features v10` (`search`, `qr`, `may` with a fallback room)
wit-0.11/      the 0.11.0 world, for `--features v11` (as 0.10, with the agent accounts of the module)
wit-0.12/      the 0.12.0 world, for `--features v12` (as 0.11, with `modules` and `tenant-time`)
wit-0.13/      the 0.13.0 world, for `--features v13` (as 0.12, with explicit transactions, `fail`, `may-with`, `blockers` and `get-with`)
```

Releases: a tag `v*` builds and signs `example-<version>.tar.gz` (see
`.github/workflows/release.yml`); the operator installs it with
`i3cm-server module install <package> --trusted <public key>`.

License: Apache-2.0.
