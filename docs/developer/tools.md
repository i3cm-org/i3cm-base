# Tools and file system

Agents work with the data as with files: one program, `i3cm`, is the FUSE driver (reading
and writing) and the Unix tools at the same time. What it does depends on the name it is called by.

## Setup

```sh
i3cm links ~/.local/i3cm-bin                      # links: grep, ls, …, sort, uniq, cut, i3cm-grep, …, i3cm-init, i3cm-mount, i3cm-cd
export PATH="$HOME/.local/i3cm-bin:$PATH"         # first in PATH, in addition to the system tools
i3cm-init --server https://erp.example.org --tenant acme < token.txt
i3cm-mount ~/erp &                                # optional: needs /dev/fuse
```

`i3cm-init` checks the token (`GET /v1/me`) and writes two files to
`$XDG_CONFIG_HOME/i3cm/` (default `~/.config/i3cm/`, directory 0700): `config.toml`
with server, tenant and the language of display names (from `LANG` or `--lang`), and `token`
(0600) with the token alone. The token is read from stdin or `--token-file`, never from the
command line. A token for an agent comes from `POST /v1/tokens` (see the API reference).

Sources have a fixed rank: the environment (`I3CM_SERVER`, `I3CM_TENANT`, `I3CM_TOKEN_FILE`)
first, then the files. The higher source wins; when it covers a value of a lower one, the
program says so on stderr (`i3cm: token from I3CM_TOKEN_FILE covers the one in …/token`).
`i3cm config` prints every setting with its source (the token itself is never shown);
`i3cm --version` prints the version and the source revision (also `GET /v1/version`).

A token belongs to exactly one tenant. Besides `token`, tokens for further servers and tenants
live in `tokens/<host>[:<port>]/<tenant>` in the same directory (directories 0700, files 0600;
the port only if it is not the scheme's default). `i3cm studio register --token-file` stores
them there (see below).

## Layout

The mount (and the tree the tools see) has one directory per aspect, with its index beside it:

```
/_id/<uuid>/…            every object by its id (the directory lists nothing)
/_type/mail:Mail/…        objects by type
/mail:mailbox/2026-11-24/anna@example.org - Offer/
                          mail.eml  mail.md  attachments/
/mail:mailbox/2026-11-24/anna@example.org - Offer.md     the object file (index)
/_registry/<name>/<version>  /_registry/<name>/latest   what the operator offers (read only)
/_installed/<name>                                     the tenant's installs (JSON with state)
```

A node of an aspect is a directory `<name>/` with its index `<name>.md` beside it; a file is a
file. Names are display names with `/` replaced by `_`; equal names in one directory take the
fallback name of their aspect's name rule if it has one (mailbox: with the time received), and
names that still collide get ` ~2`, ` ~3` in object id order, so a name always opens the same
object. A file of an object shows the same inode in every view
(content and texts) and `nlink` 2, so `find -samefile`, `du` and `tar` see one file.

The driver fetches a directory completely (paged internally) and reads the small files of a
directory in one request: a program reading recursively costs requests per directory, not per
file. Kernel caches hold entries for `--ttl` seconds (default 5).

## Writing

A file written in the mount is sent when the last descriptor that opened it for writing is
closed, or earlier on `fsync`: the content or text behind it, or, for an object's index
`<name>.md`, the changed values in its front matter. Closing one of several descriptors (a
duplicate, as a shell's `echo x > f` closes one before it writes) sends nothing. Opening with
`O_TRUNC` empties only the buffer (the mount needs the kernel's atomic `O_TRUNC` and does not
start without it); `truncate` by path with no write handle open is sent at once. Each send is
one order on the server, so rights and checks apply as always. A file copied into a folder whose
view declares `dropType` creates an object at its first send; later sends (after an `fsync`, or
after opening the name again) write that object's content. A call the server refuses with a
conflict it asks to repeat (409 `order.retry`, `tenant.busy` or `server.busy`) is tried up to five
times in all, 25 ms to 400 ms apart, before it counts as refused. A tenant that answers 503 with
`Retry-After` (`tenant.syncing` after a deploy) is waited for, for at most a minute per call.

**`close` reports no error.** The kernel hands the last close to the mount after `close` has
returned, so the bytes reach the server a moment later (through the mount they read back at
once) and a refusal cannot reach the program. To wait for the send and see a refusal, call
`fsync` on the writing descriptor (`dd conv=fsync`, `fsync(2)`); it fails with an I/O error. Every
refusal, also of a send at the last close, is appended to `/.i3cm-errors` at the root of the
mount; a send refused on `fsync` is tried once more at the last close. Buffers still unsent when
the mount ends are sent then. Files of objects cannot be removed through the mount (`rm` fails
with `EPERM`). Editors that save by writing a new file and renaming it are not supported; write
in place (`>`, `cp`, `sed -i`, `tee`).

`mv _registry/<m> _installed/<m>` (or `_installed/<m>@<version>`, or moving a version's file)
installs a module, as `POST /v1/installs` does; the target must be named after the module.
`rm _installed/<m>` takes an install back. Each is one request; a refusal fails with an I/O error
and lands in `/.i3cm-errors` (one line each, control characters replaced). Two installs of one
module (a failed one and a new one) show as `<m>@<version>`, with `~<first characters of the id>`
when the versions are the same.

`sed -i` on files of the mount runs on the server (GNU sed in sandbox mode: no `e`, `r`, `w`)
as **one order over all files**: all or nothing.

## Tools

`ls`, `cat`, `head`, `tail`, `wc`, `stat`, `grep`, `find`, `tree`, `sed`. Called by their plain names (links
first in `PATH`), they check whether the paths lie in a i3cm mount (file system type
`fuse.i3cm`):

* yes: the tool calls the server directly, one request per call, and prints like GNU;
* no: it hands over to the next program of that name in `PATH`;
* both mixed: error.

As `i3cm-<tool>` (or `i3cm <tool>`) they work without a mount on tree paths such as
`/mail:mailbox/2026-11-24`, relative to the working path: `I3CM_PWD`, else the path set with
`i3cm-cd <path>` for this shell session (kept in `$XDG_STATE_HOME/i3cm/pwd-<session>`), else
`/`; for example in containers without FUSE.

`sort`, `uniq` and `cut` run locally as usual (the system programs, all their options): files in
a mount, or tree paths for `i3cm-sort` etc., are fetched in one request and given to the
program on standard input.

Options (anything else is an error that lists these, never a silent fallback):

| Tool | Options |
|---|---|
| `ls` | `-l -a -1 -R`, `--all`, `--recursive` |
| `cat`, `stat` | none |
| `head` | `-n N`, `-c N`, `-N`, `--lines=N`, `--bytes=N` |
| `tail` | as `head`, `+N` counts from the start |
| `wc` | `-l -w -c`, `--lines`, `--words`, `--bytes` |
| `grep` | `-r -R -i -n -l -c -v -w -F -E -e PATTERN -A N -B N -C N` and the long forms |
| `find` | `-name -iname -path -type f\|d -maxdepth -mindepth -print`, one `-exec CMD {} ;` or `+` |
| `tree` | `-L N -d -a` |
| `sed` | `-e SCRIPT -n -E -r -i` and the long forms |

`grep -r` searches the texts of objects and the indexes, not binary content (a text type is
excluded with the class decorator `@noGrep("ocr.txt")`). A file named on the command line is always
searched. A trigram index (PostgreSQL extension `pg_trgm`) prefilters literal patterns; without
the extension the prefilter scans the texts. `grep -w` with a single word of letters and digits
(`grep -rw invoice`) takes its files from the full-text index instead (the word as a whole word, in
any case), as long as the tenant's index is complete, no rebuild of the whole tenant is open and
it searches with `simple`; otherwise the trigram prefilter. While a rebuild of some types is open,
the texts of their objects it has not reached are read as well. The index splits words exactly
where `-w` sees word boundaries or more often (`100 m²` holds the word `m`, as `grep -w m`
matches it). A prefilter only narrows the files that are read, it never drops a match: the
answer is the same either way. The JSON answer of `POST /v1/tools/grep` names the path taken in
`prefilter`: `search`, `trigram` or `scan`. `find -exec` runs our tools on the server (`;`
per file, `+` once); another program runs locally per file through the mount. Standard input
is not supported; `grep` without files hands over to the system tool.

A call that walks the tree (`find`, `grep -r`, `ls -R`, `tree`, and what `find -exec` runs) lists
at most 20,000 entries (a directory is read only up to what is left of that) and takes at most
30 s (checked before every listing, lookup and read, and a slow read is cut off at the deadline);
beyond either it answers `tools.too_large`
(`params.limit`: `nodes` or `time`) instead of a partial result. Narrow it: `-maxdepth N`, a deeper
working directory or path (a group of a view), or a more specific view. Groups of a view are listed
by the database, not object by object.

## Studio: module repository and development tenant

In a module repository (recognised by `i3cm/module.ts`, searched from the working directory
upwards) the program copies the declarative part, the files below `i3cm/`, to and from a
development tenant. There it is a `studio:ModuleSource` with one `studio:SourceFile` per file
(path, content, and the SHA-256 of the disk state at the last load or save).

```sh
i3cm studio status        # per file: same, changed in tenant, changed on disk, changed on both sides,
                          # new in tenant, deleted on disk, only on disk
i3cm studio load          # make the tenant equal to the disk
i3cm studio save          # make the disk equal to the tenant (only below i3cm/, never ops/)
```

Each repository can name its own server and development tenant:

```sh
i3cm studio register --tenant acme-dev [--server https://dev.example.org] [--token-file token.txt]
i3cm -C ~/src/my-module studio status     # -C <path> instead of cd, as with git (studio and scaffold)
```

`register` writes `.i3cm/studio.toml` in the repository with server and tenant (never a token;
a `token` key there is refused) and adds `.i3cm/` to `.gitignore` if it is missing. Without
`--server` it takes the server from `I3CM_SERVER` or `config.toml`. With `--token-file` it stores
the token in `tokens/<host>/<tenant>`. When it has a token, it checks with `GET /v1/me` that the
token belongs to the named tenant and that this is a development tenant; otherwise it writes
nothing.

`load`, `save` and `status` take server and tenant each from the environment (`I3CM_SERVER`,
`I3CM_TENANT`), then `.i3cm/studio.toml`, then `config.toml`, with the usual notice on stderr
when a value covers another. The token comes from `I3CM_TOKEN_FILE`, else from
`tokens/<host>/<tenant>`, else from `token`, but only if server and tenant are the ones in
`config.toml`. Before reading or writing, the commands check that the token's tenant
(`_tenant.name` of `GET /v1/me`) is the configured one and a development tenant, and stop
with exit code 3 otherwise. `status` starts with a line naming server and tenant and where they
come from. In a repository with `.i3cm/studio.toml`, `i3cm config` shows these values.

There is no merging; versions, branches and merges are git's. `load` stops (exit code 3) when it
would throw away changes made in the tenant since the last load or save, `save` when it would
throw away changes made on disk; `--force` goes on. Hidden files and `node_modules` are not
copied. `load` uploads the contents of new and changed files first (see [Uploads](api.md#uploads); up
to 64 MiB per file; a larger one stops it before the first upload) and then writes structure, contents
and hashes in one order (all or nothing). A reverse proxy must pass `/upload/` on as well: the uploads
go to the configured server. An upload is repeated a few times when no answer comes or the error may
pass, unless it took longer than about a minute and a half already; an attempt whose answer was lost
leaves a ticket that expires by itself.
If the server refuses the order, the command gives the uploads up again.

`load` deletes the files in the tenant that are gone from the disk. When a live object refers to one of
them, the server refuses the whole order (`object.referenced`, see
[Deleting](api.md#references-rights-and-deletion)) and nothing is loaded. The command then names the
references you may read, with the file, type and id of the referring object and the field, and says when
there are others:

```text
live references point at what the order deletes (409 object.referenced); nothing was loaded
  i3cm/types/old.ts: referred to by tasks:Task 6d780f6b-… (concerns)
remove these references or keep the files, then load again
```

`load` and `save` send their order again with the same `Idempotency-Key`, for about a minute, when the
server asks for it (`order.retry`, `tenant.busy`, `server.busy`) or the outcome is not known: no
answer, a gateway or internal error (a few minutes when the server accepts requests but does not
answer them). If the outcome is still not known, the command says that the order may have gone
through or is still running. The uploads of such a `load` stay until they expire (24 hours, see
`I3CM_TICKET_TTL`) and count against the account's 8 GiB of unattached bytes until then. New files
are created in the module's room (the first room of its container, for a new module the room
`studio`). `save` refuses to write or delete through a symbolic link: if the repository
directory, `i3cm/` or anything below it on the way to a file, the file itself included, is one, it
stops with `<path>: is a symbolic link; not written through it` before it changes anything.

The files of a module in the tenant are read in pages of 500, each file once by its id. The server
leaves out files the caller cannot read, so a short page is not the last: reading ends at an empty
page or at a page that brings no new id. After 500 pages the command stops with
`more than 500 pages of files; the server may ignore offset`.

## Scaffolds

Frames for the IDE, written into the module repository:

```sh
i3cm scaffold ops --lang rust            # ops/: WebAssembly component against the kernel's WIT world, with a test
i3cm scaffold ui [--code]                # i3cm/ui/<module>.html: one template per aspect and node type
i3cm scaffold worker --lang rust NAME    # workers/NAME/: a worker against the kernel's WIT world for workers
```

Existing files are not overwritten without `--force`; the command then names them and writes
nothing. The WIT files are the ones the program was built with (`wit/module.wit` and
`wit/worker/worker.wit` of the kernel).

Names are checked before anything is generated, because they end up in paths, tags and code. The
module name (`name` in `i3cm/module.ts`) starts with a letter, continues with letters, digits, `_`
or `-` (ASCII) and has at most 64 characters; otherwise every scaffold stops with
`"<name>": a module name for scaffolds has letters, digits, _ and -, starts with a letter, at most
64 characters`. For `ops`, each operation name starts with a letter or `_`, continues with letters,
digits, `_` or `-` and has at most 64 characters; otherwise the command stops with
`operation "<name>": an operation name for scaffolds starts with a letter or _, then letters,
digits, _ and -, at most 64 characters`. Nothing is written in either case.

Files are written only inside the repository and never through a symbolic link. If the repository
directory or an existing part of the way to a file, the file itself included, is a symbolic link,
the command stops with `<path>: is a symbolic link; not written through it`, also with `--force`,
and writes nothing.

`i3cm/module.ts` is read by nesting level, after comments are removed: only `export const` at the
top level starts a declaration, only the entries directly in a list count, and only an entry's own
keys are read. `export` inside a string and keys of nested objects (`meta: { name: "…" }`) are
ignored.

`ops` writes `ops/Cargo.toml`, `ops/src/lib.rs`, `ops/wit/module.wit`, `ops/README.md` and
`ops/.gitignore`. It reads `i3cm/module.ts`: `run` gets one branch per operation declared in
`operations`, each calling a function of its own (`checkLoan` becomes `op_check_loan`) that
answers `{}` until it is filled in. The doc comment of a function names the hooks and schedules
that run the operation, e.g. `Run by hook: before create lend:Loan.` or
`Run by schedule: FREQ=DAILY;BYHOUR=7.`. An unknown operation is answered with
`<module>.unknown_operation` (status 404). The helper `error(id, description, params, hint, status)`
builds the error object `{error_id, description, params, hint, status}`; `hint` names the caller's
next step, `status` is the HTTP status (400, 404, 409 or 422). Without declared operations the
scaffold keeps one example operation `hello`. The crate is named `i3cm-<module>`; the README
in `ops/` holds the build commands.

`ui` reads the aspects in `i3cm/aspects/` and writes one `<template data-aspect data-type>` per
node type. Aspect and type names are escaped in the attributes; the class of the element inside
comes from the type name in lower case, with every character other than letters, digits, `_` and
`-` replaced by `-` (`lend:Loan` becomes `lend-loan`). With `--code` it also writes
`i3cm/ui/<module>.ts`, the entry of the module's browser code (see ui.md), with one component
`<module>-summary` on `I3cmElement` that shows the display name of the object; the first template
uses it.

`worker` writes `workers/NAME/` with `Cargo.toml`, `worker.json`, `src/lib.rs`, `wit/worker.wit`,
`README.md` and `.gitignore`. The name has lower case letters, digits and `-`, starts with a
letter and has at most 64 characters. The worker declares one input `content` and no tools; its
`run` reads the input in pieces and answers the size as the metric `bytes`. The generated
`read_all` asks for `PIECE` bytes (1 MiB) per call until an empty piece and stops at `MAX_INPUT`
(64 MiB) or after `MAX_READS` (4096) calls, so a host that does not reach the end of the input
cannot keep the worker reading: a larger input is answered with `worker.input_too_large`, an
input that does not end within the calls with `worker.input_unreadable`. The limits are constants
in `src/lib.rs`. The rule itself and `read_all` are plain functions with unit tests
(`cargo test`). The README holds the build and pack commands; workers.md describes the interface.

## API

The tools are reachable without the program:

```
POST /v1/tools/grep   {"cwd": "/mail:mailbox", "paths": ["."], "options": {"recursive": true, "patterns": ["invoice"], "lineNumber": true}}
POST /v1/tools/exec   {"cwd": "/mail:mailbox", "argv": ["grep", "-rn", "invoice", "."]}
```

Both answer `{"status": 0, "records": [...]}` with records such as
`{"kind": "match", "path": "./2026-11-24/…/mail.md", "line": 3, "text": "…"}` (`listing`,
`data` with base64, `counts`, `stat`, `binary`, `name`, `count`, `context`, `separator`,
`treeLine`, `treeSummary`, `written`, `error`); `exec` adds `stdout`
and `stderr` as the tool prints them. Option names of the typed form: `long`, `all`,
`recursive`, `lines`, `bytes`, `fromStart`, `countLines`, `countWords`, `countBytes`,
`patterns`, `ignoreCase`, `lineNumber`, `filesWithMatches`, `count`, `invert`, `word`, `fixed`,
`extended`, `afterContext`, `beforeContext`, `tests`, `maxdepth`, `mindepth`, `exec`, `level`,
`dirsOnly`, `scripts`, `inPlace`, `quiet`. `GET /v1/metrics` counts requests.

## Limits

Two programs writing the same file at the same time share one buffer, as with a local file;
the content sent is what the file holds when one of them closes it.

A directory cannot be a hard link in Linux: directories of the same object
in different places have different inodes; their files share them. Loops in a view (an object
below itself, possible in `_type`) are reported by `find` and skipped by `grep -r` and `ls -R`.

A worker from `i3cm scaffold worker` reads one input up to `MAX_INPUT` (64 MiB) in at most
`MAX_READS` (4096) calls; both are constants of the generated crate and can be changed there.
