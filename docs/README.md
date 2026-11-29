# Documentation

Where to start, by what you want to do. A running server also describes itself at `/`,
`/guide/agents` and `/openapi.json`.

| You want to | Read |
|---|---|
| Understand how the parts fit together | [architecture.md](architecture.md), then [decisions/](decisions/README.md) for why |
| Run an instance | [operator/README.md](operator/README.md), [operator/configuration.md](operator/configuration.md) |
| Set up a tenant, groups and rights | [tenant-admin/README.md](tenant-admin/README.md), [tenant-admin/profiles-and-rights.md](tenant-admin/profiles-and-rights.md) |
| Write a module | [developer/types.md](developer/types.md), [developer/modules.md](developer/modules.md), [developer/ui.md](developer/ui.md) |
| Call the API from a program or an agent | [developer/api.md](developer/api.md), [developer/tools.md](developer/tools.md) |

## First tasks with the API

Each task needs only the API reference ([developer/api.md](developer/api.md)) and a token. They are
the usual first steps of an integration and a good check that the documentation is enough:

1. **Upload a file and attach it to a new object** in one order: section *Uploads*, then *Orders*.
2. **Follow a named filter:** read its events and resume after `events.gone`: *Events of a named
   filter*, *Filters and rights conditions*.
3. **Lock two objects, change them, release one:** *Locks*.
4. **Write with the version you read** and handle a conflict: *Versions and conflicts*.
5. **Create a generator that clones a template** every month, with a date rule: *Generators*.

Limits (sizes, counts, time limits) are listed in one place: *Limits* in the API reference. Every
error carries a `hint` with the next step.
