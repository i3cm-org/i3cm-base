# Workers

A worker is a WebAssembly component that turns inputs into outputs: texts (`md`, `mdplain`, …),
files and a verdict (`ok`, `poor`, `empty`, `skipped`, `failed`). It never sees the database, the
network or the file system; everything goes through its host.

- In a **drone** the host offers tools: `run-tool` runs a command in a tool's container through a
  runner, `fetch-tool-file` brings back what it produced. The drone writes the results back through
  the API with its own token and rights.
- In the **kernel** a worker runs only as a **preview** (`POST /v1/workers/{name}/preview`), without
  tools, on inputs the caller may read, and nothing is stored. A worker that declares tools has no
  preview (`worker.needs_tools`).

## The world

`wit/worker/worker.wit`, package `i3cm:worker@0.1.0`:

- export `run(task: string, inputs: list<input-ref>) -> result<output, error>`; `task` is JSON,
  each `input-ref` names an input (`name`, `media-type`, `size`).
- imports `read-input(name, offset, len)` (at most 4 MiB per call), `write-output(name,
  media-type, bytes)`, `log(line)`, `run-tool(tool, cmd, args, env, files, timeout-s)`,
  `fetch-tool-file(tool, path)`.
- `output`: `verdict`, `texts` (text type → text), `blobs` (names written with `write-output`),
  `metrics` (name → number), `note`, `tool-version`.
- `error`: `error-id`, `description`, `hint` — like kernel errors; name the next step in `hint`.

Components built against another minor version of the world are refused at install
(`worker.bad_world`).

## The package

```
<name>-<version>.tar.gz      worker.json, worker.wasm, SHA256SUMS
<name>-<version>.tar.gz.sig  ed25519 signature over the SHA-256 of the package (hex)
```

`worker.json` has exactly these fields:

```json
{ "name": "mdplain", "version": "0.1.0", "world": "i3cm:worker@0.1.0",
  "description": "Cuts mdplain out of md and judges the result", "tools": [], "inputs": ["md"] }
```

`tools` lists the logical tool names the worker runs (`ocrmypdf`, …); empty means it runs anywhere,
also as a preview. `inputs` names the inputs by role: `content` is an object's content, any other
name is one of its texts (`md`, or with namespace `dms:md`). The host names the inputs accordingly:
in the preview, `{"name": "md", "object": "<id>"}` reads the object's text `md`, `{"name":
"content", "object": "<id>"}` its content; an input the worker does not declare is refused. Without
`inputs` the worker takes inputs of any name, and an object input is its content. Pack and sign with

```sh
node tools/typecat/pack.mjs worker <worker dir> --wasm <component.wasm> --out dist --key signing.pem
```

and install with `i3cm-server worker install` (see the operator guide). Drones fetch the installed
package with `GET /v1/workers/{name}/package` and verify the signature themselves.

## Example

`examples/worker-mdplain` cuts `mdplain` out of `md` and judges the result (characters per page,
replacement characters). Build it with

```sh
cargo build --release --target wasm32-wasip2 --manifest-path examples/worker-mdplain/Cargo.toml
```

Its task takes `pages`, `minCharsPerPage`, `maxReplacementRatio` and `minCharsTotal`; its input is
`md`.

### From source to a running worker

```sh
# needs Rust with the target wasm32-wasip2 (rustup target add wasm32-wasip2) and Node 20
make worker-example                                   # builds and packs dist/workers/mdplain-0.1.0.tar.gz
node tools/typecat/pack.mjs keygen keys               # once: keys/signing.pem (secret), keys/signing.pub
I3CM_SIGNING_KEY="$(cat keys/signing.pem)" make worker-example   # the same, signed (…tar.gz.sig)
docker compose -f deploy/compose.yaml cp dist/workers/. server:/tmp/workers/
docker compose -f deploy/compose.yaml exec server i3cm-server worker install /tmp/workers/mdplain-0.1.0.tar.gz
docker compose -f deploy/compose.yaml restart server  # workers are loaded at the start
curl -H "Authorization: Bearer $TOKEN" "$I3CM/v1/workers"   # mdplain, previewable, signature
```

An instance trusts the key of i3cm-org and the keys in `I3CM_TRUSTED_KEYS` (operator guide). A
development instance also takes an unsigned package, or one signed by another key; `GET
/v1/workers` then shows `signature.trusted: false`, and drones decide by their own keys.
