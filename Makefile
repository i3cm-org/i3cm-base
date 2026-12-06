.PHONY: catalog test test-typecat test-ui clippy doccheck loadtest dev worker-example wit-package

catalog:
	cd tools/typecat && npm ci --no-audit --no-fund >/dev/null
	node tools/typecat/typecat.mjs types --out catalog.json

test-typecat:
	cd tools/typecat && npm test

test-ui:
	node --test ui/test/*.test.mjs

clippy: catalog
	cargo clippy --workspace --all-targets -- -D warnings

doccheck:
	node tools/doccheck.mjs

test: catalog test-typecat test-ui doccheck
	cargo test --workspace

loadtest: catalog
	cargo run --release -p i3cm-loadtest -- --embedded

dev: catalog
	cargo run -p i3cm-server -- dev

# The example worker as an installable package in dist/workers (signed when I3CM_SIGNING_KEY holds a
# PEM key, see docs/developer/workers.md)
worker-example:
	cargo build --release --target wasm32-wasip2 --manifest-path examples/worker-mdplain/Cargo.toml
	mkdir -p dist/workers
	node tools/typecat/pack.mjs worker examples/worker-mdplain --wasm examples/worker-mdplain/target/wasm32-wasip2/release/i3cm_worker_mdplain.wasm --out dist/workers

# The WIT interfaces of this version as a package for module repos to pin (dist/i3cm-wit-<version>.tar.gz
# and its .sha256; the same tag gives the same bytes), see docs/developer/modules.md
wit-package:
	node tools/typecat/pack.mjs wit . --out dist
