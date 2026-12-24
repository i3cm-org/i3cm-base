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
   request of its own: `POST /v1/modules/{m}/ops/{op}` or a function at a node. Any account counts:
   a person, an agent, a drone, a token of a module carrier. Refused with `operation.direct_only`
   (409): every `call` and `call-data` from module code, also from the operation's own module and
   also through `impersonate`; hooks; schedules (also a schedule run on demand); generators. typecat
   and the server's catalog check refuse a `directOnly` operation that is `hookOnly` or that a hook
   or schedule names (typecat as `typecat.direct_only_hook` and `typecat.direct_only_schedule`, the
   server as `operation.direct_only`, like its other load errors); a generator cannot name one. The
   rule counts calls of the operation's own module too: the same code could do the work itself,
   but a hook or schedule must not reach the operation through a helper of its module.
2. **`humanOnly`** means `directOnly`, and the account is a person's (`base:PersonAccount` and not
   `base:AgentAccount`). Agent accounts, drones and carriers are refused with
   `operation.human_only` (409), also when their request is direct.
3. **The browser counts as the person at these operations and at the snapshot, not for typing.**
   A request with the device cookie, and a token made in a browser session, are the person's own
   requests at `directOnly` and `humanOnly` operations and at `GET /v1/agents/{a}/pane`: rights
   come from ordinary rooms, and a page of any active module could already do whatever the person
   may do in the tenant. Typing into a pane is more than tenant data, it acts on the agent's host;
   so `POST /v1/agents/{a}/pane/keys` refuses both with `pane.token_required` (403), as the
   operator routes refuse them ([0028](0028-one-operator-tenant-and-operator-sessions.md)). People
   type through the command line or another client with a token of their own. A way to type from
   the browser, with a confirmation page code cannot give, is left open.
4. **A module offers panes** with `export const pane = { type, show, keys }`: a type of its own
   with exactly one reference to `base:AgentAccount` or a subtype (from the type to the account),
   and two of its operations, both `directOnly` or `humanOnly` (`pane.not_direct` otherwise).
   **The agent registers its pane:** for `GET /v1/agents/{a}/pane` and
   `POST /v1/agents/{a}/pane/keys` the kernel looks in every active provider for objects of that
   type (or a subtype) linked to the account, and counts a link only when the agent account wrote
   it (the account of the link's order). A link anybody else made, even an administrator or the
   module's carrier, is ignored: it neither takes the pane over nor makes it ambiguous. The agent's
   harness registers the pane with the agent's token, which is the real use; a carrier or an
   administrator registering for it would let them redirect input. Of those objects only the ones
   the caller reads count. None gives `pane.no_provider` (404), whether no module offers a pane,
   the agent registered none, or the caller reads none. More than one gives `pane.ambiguous` (409):
   the kernel does not guess which object is meant. Input needs `write` on the object
   (`rights.denied`); the kernel adds no right of its own. The kernel asks before it opens the
   operation's order, and again inside it: the same object, and `write` for input. A right
   withdrawn before the order takes the tenant's write turn stops the input.
5. **What the operations get:** `show` gets `{agent, object}`, `keys` gets
   `{agent, object, keys, enter}`, as the kernel resolved them. Both run in the caller's identity,
   as a request of the caller's own. They run only from the pane routes: the kernel marks the
   order it opens there, and the operation route, a function at a node and everything else answer
   `operation.pane_only` (409); the length limit, the write check and the audit line cannot be
   gone around. Their answer is passed on as it is, without `_written`. `i3cm showpane` prints its
   `text`, or the answer as JSON.
6. **Audit.** (Changed with 0.13: the line names the length of the input, `{agent, length,
   enter}`, never its text, and input asks `write` on the declared pane type only.) Each input
   writes a line `pane.keys` with `{agent, keys, enter}` word for word, in
   the operation's own order. When the operation fails, the line goes with it. An input refused
   before (too long, no right, no pane, a browser token) leaves no line. At most 1,024 characters
   (Unicode scalar values, not bytes) per request (`pane.keys_too_long`, 400), so the whole input
   fits the line. A snapshot writes a line `pane.show` with `{agent}` and no content, at most one
   a minute per caller and agent, committed before the snapshot is taken, so every snapshot
   delivered has a line in its minute. Each server process counts this on its own, so with several
   containers each may write one a minute.
7. `POST …/pane/keys` takes an `Idempotency-Key` like any operation; a collision with another order
   (`order.retry`) is repeated once. `GET /v1/version` lists the feature `agent-panes`. The path
   names the agent by its account id; there is no lookup by login.

## Alternatives considered

- **Allow calls from the operation's own module:** only calls from other modules would be refused.
  Allowing them would let a hook or a schedule reach the operation through a helper of the module,
  so they are refused too.
- **A right of its own for panes:** rights come from rooms on objects; the provider's object is
  where the module grants them (to whoever started the agent, with the right to pass it on).
- **Let the browser type as well:** see point 3. Page code of any module could then type into
  every pane the person may write; a confirmation page code cannot give is needed first.
- **Count links by the provider's carrier or by `write` on the agent account:** both let someone
  other than the agent decide where its input goes. The agent registering itself is enough for the
  real use.
- **Record `pane.show` through the database (one a minute across all containers):** the audit table
  has no index by time. A memo per process costs nothing. The line itself is what lets a viewer be
  traced, and every process still writes at least one a minute; the limit only keeps the audit
  readable, so a few extra lines across containers or after a restart do no harm.

## Consequences

- A module that runs agents declares its pane type, lets its agents register their pane, gives the
  starter `write` on the object, and marks its two operations `directOnly`. How the input reaches the drone stays its business.
- Inputs stand in the audit and so in every backup. A secret typed into a pane lies there.
  Sealed inputs are left for later.
- `base` and the shipped modules do not yet have operations that create assignments, memberships,
  tokens or accounts through a carrier. Marking such operations `humanOnly`, and the typecat
  warning `operation.grants_without_human`, come with the invitation of agents.
