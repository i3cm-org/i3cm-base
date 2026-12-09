# 0038 — The command line and the controller's routes are a contract with fixed codes and an audit trail

- Status: proposed
- Date: 2026-12-08

## Context

A controller that starts and runs instances drives the kernel through `i3cm-server` commands
(create the first tenant, issue a start token, install packages) and through the routes of a host's
controller. It must repeat every step after an interruption and choose the next one without reading
text meant for people. Steps taken on the host left no trace in the kernel: a tenant, its first
token and the installation of a package happened outside the audit trail, and a request made with
the controller's start token looked the same as one the person made in a browser. The controller
also learned of a change to its desired state only at its next poll, and a key file trusted every
key for every package name.

## Decision

1. The commands that create something or hand out a secret (`init-tenant`, `create-token`,
   `invite`, `module install`, `worker install`) write one audit line each, after they did their
   work, in the tenant concerned or, for installations, in the operator tenant (`function` `cli`,
   tool `cli:<user>`, the host user cut to 64 characters without control characters). A line that
   cannot be written, also for want of a database connection, is reported, not hidden, and does not
   undo the command.
2. Exit codes are fixed per class (0 done, 1 other, 2 wrong call or input, 3 exists already,
   4 not found, 5 database, 6 refused), and `--json` answers with one object, errors included, also
   for a call the command line cannot parse (2, `usage`). A repeated `init-tenant` changes nothing
   and ends with 3. Without `--out`, `--json` puts the secret (`token`, `link`) in the object: the
   plain answer carried it on stdout before as well, and `--out` keeps it out of both.
3. Every transaction records the token its request came with, id and label as they were then, in
   `txn` (not in each audit line): the transaction-local settings an order sets when it begins fill
   the columns, so lines written in the same transaction by any code path name it without passing it
   along.
4. The controller may wait for a change in a long poll on the instance's generation of the desired
   state; between its reads (one a second, each taking a connection briefly) it holds no database
   connection. A change in the same container wakes it at once, one in another container within a
   second.
5. The kernel compares a host's report with its previous one and writes an audit line when the
   trusted lists, the kind of runtime, the mode or the development flag change; a new version of a
   list is not a change.
6. A trusted key may be bound to a package name prefix in the key file. The prefix holds up to a
   separator: `acme` covers `acme`, `acme-x` and `acme.x`, never `acmeevil`. The key file is checked
   and read at every check of a package, instead of being watched or reloaded on a call: one read
   per installation is cheap and leaves no window between a change and its use. A file that does
   not end with a newline counts as unreadable (it may be in the middle of being written), so a
   half-written file refuses instead of trusting more; the file is replaced by renaming.
7. A package that holds both a module and a worker manifest is refused when installed as a worker:
   which name a key's prefix is checked against would otherwise depend on the reader.

## Alternatives considered

- **Token id and label in every row of `txn_audit`:** more columns in the largest audit table for a
  value that is the same for every line of a transaction.
- **Exit codes derived from HTTP statuses:** the command line has no statuses, and the classes the
  controller acts on (exists, not found, database, refused) are fewer.
- **A stream of events instead of a long poll:** a connection per host that the proxy and the
  controller must keep alive; a long poll answers the same need with ordinary requests.
- **Watch the key file, or reload it on a call of the operator:** both leave a moment in which the
  file and the trust in force differ, and a watcher needs its own error handling; reading at every
  check has neither.
- **Undo a command whose audit line failed:** a token or tenant that exists would be removed after
  the controller may already have stored it; reporting the gap is safer.

## Consequences

- Controllers branch on exit codes and JSON instead of text; the codes cannot change without a new
  record.
- An installation on an instance without an operator tenant is in no audit trail.
- The generation is the instance's: a change for another host wakes a waiting controller too, which
  then reads its desired state.
- A malformed line in the key file stops commands and the start instead of being taken as a key.
  While the server runs, an installation through the operator routes answers 500
  `operator.trust_unreadable` instead; the details (path, line) go to the server log only.
- A key removed from the file stops nothing that is already loaded: modules and workers checked at
  the start keep running until the next start.
- An instance that accepts unsigned packages (both switches, see 0037) accepts a package signed by
  a bound key outside its prefix as well, with a warning.

## Not part of this decision

- Hosts named for outgoing connections of a drone, and the drone settings of a deployment: which
  names an operator must approve one by one is still open, and the list of settings is not named
  yet.
- A flag that marks a host as a development host, once set never cleared: it belongs with the
  routes of hosts and is left for a later step.
- A command that only renews the controller's token: the controller renews it over the API
  (`POST /v1/operator/hosts/me/token/renew`), without the command line.
