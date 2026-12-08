# 0030 — Some operations run only on an account's own request; agent panes go through their module

- Status: proposed
- Date: 2026-12-08

## Context

Agents run as drones on hosts, in terminal panes. People who started an agent, and people they
let in, need to look at its pane and type into it: to answer a question, to wake it up. The kernel
knows neither panes nor hosts; a module (the one that runs the agents) does. Typing into an agent's
pane is close to a shell on its host, so two things must hold:

- only someone with a right on that agent types, and every input can be read afterwards;
- no code acting on its own reaches the input: not module code calling around, not a hook, not a
  schedule or generator. An operation that hands out rights through a module carrier needs the same
  guard against agent accounts, which ask with someone else's rights.

## Decision

1. **`directOnly` on an operation.** The kernel runs it only when an account started it with a
   request of its own: `POST /v1/modules/{m}/ops/{op}`, a function at a node, the pane routes. Any
   account counts: a person, an agent, a drone, a token of a module carrier. Refused with
   `operation.direct_only` (409): every `call` and `call-data` from module code, also from the
   operation's own module and also through `impersonate`; hooks; schedules (also a schedule run on
   demand); generators. typecat and the server's catalog check refuse a `directOnly` operation that
   is `hookOnly` or that a hook or schedule names; a generator cannot name one. The rule counts
   calls of the operation's own module too: the same code could do the work itself, but a hook or
   schedule must not reach the operation through a helper of its module.
2. **`humanOnly`** means `directOnly`, and the account is a person's (`base:PersonAccount` and not
   `base:AgentAccount`). Agent accounts, drones and carriers are refused with
   `operation.human_only` (409), also when their request is direct.
3. **The browser counts as the person.** A request with the device cookie, and a token made in a
   browser session, are the person's own requests at these operations and at the pane routes.
   This is unlike the operator routes ([0028](0028-one-operator-tenant-and-operator-sessions.md)).
   Pane rights come from ordinary rooms, and a page of any active module could already do whatever
   the person may do in the tenant. Refusing the cookie would keep panes out of the frame, while
   the command line still works with a token.
4. **A module offers panes** with `export const pane = { type, show, keys }`: a type of its own
   with exactly one reference to `base:AgentAccount` or a subtype (from the type to the account),
   and two of its operations, both `directOnly` or `humanOnly` (`pane.not_direct` otherwise). For
   `GET /v1/agents/{a}/pane` and `POST /v1/agents/{a}/pane/keys` the kernel looks in every active
   provider for objects of that type (or a subtype) linked to the account. Only objects the caller
   reads count. None gives `pane.no_provider` (404), whether no module offers a pane or the caller
   reads none. More than one gives `pane.ambiguous` (409), an error the specification did not
   name. Input needs `write` on the object (`rights.denied`); the kernel adds no right of its own.
   The kernel asks the rights just before it opens the operation's order, not inside it: a right
   withdrawn in that moment still lets one input through, and that input is audited.
5. **What the operations get:** `show` gets `{agent, object}`, `keys` gets
   `{agent, object, keys, enter}`. Both run in the caller's identity, as a request of the caller's
   own. Their answer is passed on as it is, without `_written`. `i3cm showpane` prints its `text`,
   or the answer as JSON.
6. **Audit.** Each input writes a line `pane.keys` with `{agent, keys, enter}` word for word, in
   the operation's own order. When the operation fails, the line goes with it. An input refused
   before (too long, no right, no pane) leaves no line. At most 1,024 characters (Unicode scalar
   values, not bytes) per request (`pane.keys_too_long`, 400), so the whole input fits the line. A
   snapshot writes a line `pane.show` with `{agent}` and no content, at most one a minute per
   caller and agent. Each server process counts this on its own and only after the snapshot
   succeeded, so with several containers each may write one a minute.
7. `POST …/pane/keys` takes an `Idempotency-Key` like any operation; a collision with another order
   (`order.retry`) is repeated once. `GET /v1/version` lists the feature `agent-panes`. The path
   names the agent by its account id; there is no lookup by login.

## Alternatives considered

- **Allow calls from the operation's own module:** the specification only excludes foreign module
  code. Allowing them would let a hook or a schedule reach the operation through a helper of the
  module, so they are refused.
- **A right of its own for panes:** rights come from rooms on objects; the provider's object is
  where the module grants them (to whoever started the agent, with the right to pass it on).
- **Refuse the device cookie as the operator routes do:** see point 3. If module pages turn out to
  be a risk for panes, the pane routes can take the operator rule later without changing modules.
- **Record `pane.show` through the database (one a minute across all containers):** the audit table
  has no index by time. A memo per process costs nothing, and the rule is about noise in the audit,
  not about security.

## Consequences

- A module that runs agents declares its pane type, gives the starter `write` on the object, and
  marks its two operations `directOnly`. How the input reaches the drone stays its business.
- Inputs stand in the audit and so in every backup. A secret typed into a pane lies there.
  Sealed inputs are left for later.
- `base` and the shipped modules do not yet have operations that create assignments, memberships,
  tokens or accounts through a carrier. Marking such operations `humanOnly`, and the typecat
  warning `operation.grants_without_human`, come with the invitation of agents.
