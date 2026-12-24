# Workers

A worker is a WebAssembly component that turns inputs into outputs: texts (`md`, `mdplain`, …),
files and a verdict (`ok`, `poor`, `empty`, `skipped`, `failed`). It never sees the database, the
network or the file system; everything goes through its host.

- In a **drone** the host offers tools: `run-tool` runs a command in a tool's container through a
  runner, `fetch-tool-file` brings back what it produced. The drone writes the results back through
  the API with its own token and rights.
- When the work of a drone fails, the drone reports it with `POST /v1/objects/{id}/fail` after its
  order rolled back; the kernel counts the attempts of the processing type (`@retries`) and,
  at the limit or for a final failure (`"final": true`, such as a package above the unpacker's
  limits), attaches the failure type and lists the object for the administrators (see
  [api.md](api.md#failures-of-processing-work)). The drone counts nothing itself.
- In the **kernel** a worker runs without tools, on inputs the caller may read: as a **preview**
  (`POST /v1/workers/{name}/preview`), where nothing is stored, or from **module code** with
  `run-worker` (WIT `i3cm:module@0.7.0` and later), inside the module's order: each file the worker
  writes comes back as a pickup ticket that the same order attaches as content. A worker that declares
  tools runs in neither (`worker.needs_tools`).

Limits in the kernel: 256 MiB of memory (`worker.out_of_memory` when the worker needs more), 16
inputs and 64 MiB of inputs, 32 output files, 1 MiB of log; outputs 64 MiB in the preview and 16 MiB
from module code (`worker.too_large`); 10 s in the preview, the rest of the order's deadline from
module code (`worker.timeout`). Workers compute on threads of their own, never on the threads that
serve requests: at most `I3CM_WORKER_SLOTS` (4) at the same time in a process, previews and module
code together; module code runs one worker at a time per order (`worker.busy`).

The kernel compiles a worker once per package and wasmtime version and keeps the native code on
the modules volume (`workers/.cache/<package sha256>-<engine>.cwasm`, mode 0600 in a directory of
mode 0700); the next start loads it from there in milliseconds instead of compiling again. Each
file carries an HMAC-SHA256 under a random secret of the instance kept in the database (created
on first use, shared by all containers on the database) over the package's SHA-256, the engine
hash and the code, so a file is valid only for the package and wasmtime it was made for. The kernel reads a file once, without
following links and only when it belongs to the server's user and nobody else may write it,
checks the HMAC over the bytes read and loads the code from those bytes; a file that fails any of
this is removed and the worker compiled again. The cache is used only after the package's
signature check. At the start, the files of a package whose signature check fails or that is no
longer trusted are removed at once; other files of this wasmtime that no worker of the process
uses (a package replaced) go once they are unchanged for an hour (another live container of the
same version may still use a younger one; every hit refreshes a file's time), temporary files
after an hour, and
files of other wasmtime versions after 30 days unchanged, so containers of two versions can share
the volume. `I3CM_WORKER_CACHE=off` (or `I3CM_WASM_CACHE=off`, which also covers module code)
turns the cache off (every start compiles, nothing is cleaned up). The directory holds at most
`I3CM_WASM_CACHE_MAX_MB` (default 2048) MiB in all; above it the oldest files unchanged for an hour
go at the start, files in use stay. If `.cache` is not the server's own directory (a link,
another owner, writable by group or others), the kernel neither reads, writes nor cleans up there
and compiles every worker (logged).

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

The file is part of the kernel's WIT package `i3cm-wit-<version>.tar.gz` (`wit/worker/worker.wit`
there). A worker repo can pin that archive by version and SHA-256 instead of copying the file, see
[modules.md](modules.md#the-wit-interfaces-as-a-package).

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

A package is at most 32 MiB (`MAX_PACKAGE_BYTES`); a larger one is refused at install and at load.
What usually makes a worker large is embedded fonts (a typesetting worker with its font files
compiled in). Keep fonts out of the component: take them as inputs (a font object or upload passed
with the task, read with `read-input`), or ship a smaller subset; the package then stays small and
the fonts can change without a new package.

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
# needs Rust with the target wasm32-wasip2 (rustup target add wasm32-wasip2) and Node 22
make worker-example                                   # builds and packs dist/workers/mdplain-0.1.0.tar.gz
node tools/typecat/pack.mjs keygen keys               # once: keys/signing.pem (secret), keys/signing.pub
I3CM_SIGNING_KEY="$(cat keys/signing.pem)" make worker-example   # the same, signed (…tar.gz.sig)
docker compose -f deploy/compose.yaml cp dist/workers/. server:/tmp/workers/
docker compose -f deploy/compose.yaml exec server i3cm-server worker install /tmp/workers/mdplain-0.1.0.tar.gz
docker compose -f deploy/compose.yaml restart server  # workers are loaded at the start
curl -H "Authorization: Bearer $TOKEN" "$I3CM/v1/workers"   # mdplain, previewable, signature
```

An instance trusts the key of i3cm-org and the keys in `I3CM_TRUSTED_KEYS` (operator guide). An
instance that allows unsigned packages (both `I3CM_ALLOW_DEVELOPMENT` and
`I3CM_ALLOW_UNSIGNED_PACKAGES`) also takes an unsigned package, or one signed by another key; `GET
/v1/workers` then shows `signature.trusted: false`, and drones decide by their own keys.
