# Documentation

Where to start, by what you want to do. A running server also describes itself at
`/guide/agents` and `/openapi.json` (and at `/` when you reach the server directly; behind the UI
proxy `/` is the UI, see [operator/README.md](operator/README.md)).

| You want to | Read |
|---|---|
| Understand how the parts fit together | [architecture.md](architecture.md), then [decisions/](decisions/README.md) for why |
| Run an instance | [operator/README.md](operator/README.md), [operator/configuration.md](operator/configuration.md) |
| Run several containers, deploy a new version | [operator/tenants-and-modules.md](operator/tenants-and-modules.md#module-sync-and-several-containers) (module sync), [operator/README.md](operator/README.md#upgrades) (upgrades) |
| Add an online office (Collabora, ONLYOFFICE) | [operator/configuration.md](operator/configuration.md#online-office-offers) (settings), [operator/office.md](operator/office.md) (production) |
| See what changed in a release | [../CHANGELOG.md](../CHANGELOG.md) |
| Set up a tenant, groups and rights | [tenant-admin/README.md](tenant-admin/README.md), [tenant-admin/profiles-and-rights.md](tenant-admin/profiles-and-rights.md) |
| Write a module | [developer/types.md](developer/types.md), [developer/modules.md](developer/modules.md), [developer/ui.md](developer/ui.md) |
| Call the API from a program or an agent | [developer/api.md](developer/api.md), [developer/tools.md](developer/tools.md) |

## Quickstart: from a new tenant to a first object

With `deploy/compose.ui.yaml` the API is at `http://localhost:8090` (with `deploy/compose.yaml` at
`http://localhost:8480`). Create a tenant and keep the start token it prints (valid one day):

```sh
# on the host that runs the containers (find the server container with `docker ps` if your
# compose project has another name than i3cm-ui)
docker compose -f deploy/compose.ui.yaml -p i3cm-ui exec server i3cm-server init-tenant acme
export SERVER=http://localhost:8090 TOKEN=<start token>
H="Authorization: Bearer $TOKEN"
curl -H "$H" $SERVER/v1/me                      # who am I; _tenant names the tenant
curl -H "$H" $SERVER/v1/rooms                   # {"root": "<id>", "tasks": "<id>", "dms": "<id>"}
curl -H "$H" $SERVER/v1/types                   # types of the active modules, required attributes
curl -H "$H" $SERVER/v1/types/tasks:Task        # one type in full (value types, enum values)
```

A new tenant has the modules `base`, `tasks`, `dms` and `mail` active; others are installed but must be
activated (`POST /v1/modules/{name}/activate`). Create a task in the room `tasks`, read it, change it
with the version you read:

```sh
ROOM=$(curl -s -H "$H" $SERVER/v1/rooms | python3 -c 'import json,sys; print(json.load(sys.stdin)["tasks"])')
curl -s -H "$H" -H 'Content-Type: application/json' -X POST $SERVER/v1/objects \
  -d '{"room": "'$ROOM'", "types": {"tasks:Task": {"subject": "First task", "status": "open"}}}'
# {"txn": 81960, "dry_run": false, "created": {"new": "<id>"}, "links": []}
curl -s -H "$H" $SERVER/v1/objects/<id>         # "_version": 81960, also in the ETag header
curl -s -H "$H" -H 'Content-Type: application/json' -H 'If-Match: "81960"' -X PATCH $SERVER/v1/objects/<id> \
  -d '{"types": {"tasks:Task": {"status": "done"}}}'
# {"txn": 81961, ...}: the txn of a write is the object's new version
```

Versions are transaction numbers of the tenant, not counters per object: they are large and grow
with every write anywhere in the tenant. The `txn` in the answer of a write is the new `_version`
of every object the write changed.

A filter in a list goes URL-encoded; curl does it with `-G --data-urlencode`:

```sh
curl -s -G -H "$H" $SERVER/v1/types/tasks:Task/objects --data-urlencode "where=status = 'open'"
curl -s -H "$H" $SERVER/v1/filters             # named filters you can use (for events, rights, views)
```

A file goes through an upload, then one order creates the document and attaches the file with the
ticket the upload answered (one request takes up to 64 MiB; larger files go through a session, see
*Uploads*):

```sh
UT=$(curl -s -H "$H" -X POST $SERVER/v1/upload-tokens)
TK=$(curl -s -H "Authorization: Upload $(echo "$UT" | python3 -c 'import json,sys; print(json.load(sys.stdin)["token"])')" \
  -H 'X-Filename: letter.pdf' -X POST --data-binary @letter.pdf \
  "$(echo "$UT" | python3 -c 'import json,sys; print(json.load(sys.stdin)["url"])')?single=1&mediaType=application/pdf" \
  | python3 -c 'import json,sys; print(json.load(sys.stdin)["ticket"])')
DMS=$(curl -s -H "$H" $SERVER/v1/rooms | python3 -c 'import json,sys; print(json.load(sys.stdin)["dms"])')
curl -s -H "$H" -H 'Content-Type: application/json' -X POST $SERVER/v1/orders -d '{"ops": [
  {"op": "create", "ref": "d", "room": "'$DMS'", "types": {"dms:Document": {"title": "Letter"}}},
  {"op": "content", "id": "d", "ticket": "'$TK'"}]}'
```

Request bodies and answers of these calls are in [developer/api.md](developer/api.md) (*Objects:
bodies and answers*).

## First tasks with the API

Each task needs only the API reference ([developer/api.md](developer/api.md)) and a token. They are
the usual first steps of an integration and a good check that the documentation is enough:

1. **Upload a file and attach it to a new object** in one order: section *Uploads*, then *Orders*.
2. **Follow a named filter** (`GET /v1/filters` lists them, for example `dms:needsMd`): read its events and resume after `events.gone`: *Events of a named
   filter*, *Filters*.
3. **Lock two objects, change them, release one:** *Locks*.
4. **Write with the version you read** and handle a conflict: *Versions and conflicts*.
5. **Create a generator that clones a template** every month, with a date rule, and look at its
   next run without waiting for it (`GET /v1/generators/{id}/preview`): *Generators*.

Limits (sizes, counts, time limits) are listed in one place: *Limits* in the API reference. Every
error carries a `hint` with the next step.
