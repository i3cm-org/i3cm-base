# 0023 — The user interface is static files that fill templates through the same API

- Status: accepted
- Date: 2026-11-27

## Context

Every module needs views, and there will be many modules, written by different people. The
views must not need a UI framework that every module author has to learn and keep up with, nor
pages rendered by the server, which would put a second way of reading data beside the API.
Whatever a person can do in the browser, an agent or a script must be able to do as well, with
the same rights and the same checks.

## Decision

1. The frame is static HTML and JavaScript (plain ES modules), served as files; the module
   templates and optional module code are fetched as files too. There is no build step for the
   frame and no rendering on the server.
2. All data comes through the public REST API with the caller's credentials, the same API that
   agents and programs use.
3. Every check is made in the server. The browser holds no rules: it shows what the server
   answers and sends orders the server checks again.

## Alternatives considered

- **A single-page framework with a build step:** a toolchain for the frame and for every module
  author, and a second place where behaviour lives.
- **Pages rendered by the server:** a second path to the data beside the API, which agents and
  scripts would not share; every view would need server code.

## Consequences

- Deploying the frame is copying a directory; there is nothing to build.
- Anything the user interface can do, a script can do through the API, because the interface has
  no other way in.
- The interface cannot know in advance what a caller may do; it learns it from the server's
  answers.
- The component library is currently Fluent 2 Web Components; it is an implementation choice of
  the frame and may change without changing this decision.
