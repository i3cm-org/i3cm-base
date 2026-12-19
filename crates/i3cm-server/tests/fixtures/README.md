Test fixtures. `wopi-test-key*.der` are throwaway RSA keys (PKCS#1, DER) that play the
office's proof keys in the WOPI tests. They protect nothing and must never be used elsewhere.

`conditions-module/cond.json` is the catalog part of a minimal module with one right, for the test
of rights with conditions at start. `studio-modules/` is a modules directory with one installed
module (`archive`, mandatory: its sources and a template) that the studio tests build against and serve from.

`dms-copy/dms.json` and `tasks-copy/tasks.json` are the catalog parts of the copies of `dms` and
`tasks` that earlier images carried in `deploy/modules` (no version, no code); `tests/bundle.rs`
starts a tenant with them before it moves the tenant to the image's published packages.
