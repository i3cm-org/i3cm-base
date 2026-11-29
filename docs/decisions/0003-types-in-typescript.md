# 0003 — Types, aspects and profiles are declared in TypeScript and compiled to a catalog

- Status: accepted
- Date: 2026-11-24

## Context

Module authors describe data types, references, views (aspects), profiles and filters. The description must be checkable before installation and readable by people and agents.

## Decision

1. A module declares everything in TypeScript files with decorators (`types/`, `module.ts`).
2. `typecat` compiles them into a JSON catalog and checks names, paths and filters; `typecat check` can also ask the server's catalog check.
3. The kernel reads only the catalog, never the TypeScript.

## Alternatives considered

- **YAML or JSON by hand:** no editor support, no type checking of paths.
- **A schema language of our own:** another language to learn and to tool.

## Consequences

Authors get completion and type errors in their editor. The catalog format is a contract between `typecat` and the kernel and is versioned with it.
