# Tenant administration

A tenant administrator manages one tenant: which modules are active, who may do what, and which tokens
agents get. All of it goes through the same API as everything else; `init-tenant` gives the first login
(`admin`, member of the group `admins` with the guardian profile) and a start token valid for one day.

| Page | Content |
|---|---|
| this page | modules, groups, tokens for agents |
| [profiles-and-rights.md](profiles-and-rights.md) | profiles, rooms, placements, rights |

## Modules

```sh
curl -H "Authorization: Bearer $TOKEN" $SERVER/v1/modules
curl -X POST -H "Authorization: Bearer $TOKEN" $SERVER/v1/modules/mail/activate
```

`GET /v1/modules` lists the modules the operator installed, with `mandatory`, `developmentOnly`, whether
they are active in the tenant, and their operations. Activating needs the right to grant rights at the
root room. It checks that the required modules are active, creates the module's rooms, profiles and
carriers (agent accounts of the module), applies the module's imprinting rules to existing objects, all
or nothing, then its placement rules (if any) over the existing objects; if those fail (for example
`module.assurance_failed`), activation answers the error, the module stays active but waits
(`module.upgrade_pending`), and the operator's next sync applies them. It reports the rights it brings: `red` where they reach the root room or types of other
modules, `green` otherwise. It also records the module, its profiles and the rooms and carriers
it brought as objects (`base:Module`, `base:Profile`, `base:Registered`, see
[profiles and rights](profiles-and-rights.md#park-rooms)). Activated modules stay active; there is no deactivation (**open question:**
whether there ever will be one is not settled yet). Types and views of
modules that are not active do not exist for the tenant.

The mandatory modules `tasks` (tasks and deadlines), `dms` (documents) and `mail` (mail) are
active from the start.

### Installing a module

With an instance that has an operator tenant you request modules yourself. `GET /v1/registry`
lists what the operator offers (an empty list says `nothing_offered`). `POST /v1/installs`
`{"name": "crm"}` (or with `"version"`) requests it; `GET /v1/installs` shows the state. In the
`i3cm` mount the same is `ls _registry`, `mv _registry/crm _installed/crm` (or
`_installed/crm@1.2.0`) and `rm _installed/crm`; `cat _installed/crm` shows the install with its
`state` and `next`, and refusals are in `/.i3cm-errors`.

* Without a version you get the version already on the instance if it is offered, else the newest
  offered release; a pre-release (`2.0.0-rc.1`) only when you name it.
* A module whose package is already on the instance is active at once.
* A new package waits until the operator's restart window, or until the operator confirms it,
  because the restart interrupts every tenant; `next` says what it waits for (no host, the
  controller, or the operator's restart window). Your tenant requests at most 3 new packages a day;
  taken back and failed requests count.
* You can take an install back while it is not active; an active module stays (modules cannot be
  deactivated yet), and so do mandatory ones.
* Besides you, an account to which the profile `base:installer` is assigned directly (not through a
  group), at the root room, may install, for example an agent you trust with it. Only an
  administrator assigns it, and only at the root.

Refusals and what they mean are in the [API](../developer/api.md#catalog-and-installs)
(`install.exists`, `install.requires`, `install.version_conflict`, `install.rate`, …). Every request,
every step of the host and the activation are in your audit.

## Groups

Groups are objects of type `base:Group`; membership is an object `base:GroupMembership` between a group
and a carrier (an account or another group). Writing a membership needs the right to grant rights,
because it changes rights.

```json
{"ops": [
  {"op": "create", "ref": "g", "room": "<root room id>", "types": {"base:Group": {"name": "accounting"}}},
  {"op": "create", "ref": "m", "room": "<root room id>", "types": {"base:GroupMembership": {}}},
  {"op": "link", "reference": "base:GroupMembership.group", "from": "m", "to": "g"},
  {"op": "link", "reference": "base:GroupMembership.member", "from": "m", "to": "<account id>"}
]}
```

`GET /v1/me/groups` and `GET /v1/groups/{id}/members?transitive=true` show the result.

## Profile assignments

`POST /v1/assignments` gives a profile to a group or an account; `GET /v1/assignments` lists the
current assignments (optionally `?carrier=<id>`, each with `mask`, `origin` and `movedFrom`),
`DELETE /v1/assignments/{id}` ends one. All three need the right to grant rights.

## Deactivating accounts and the last administrator

An account is deactivated by setting `deactivated: true` on it (an ordinary update); it keeps its data
and memberships, but its tokens are refused (`auth.account_inactive`) until `deactivated` is set back to
`false`.

```json
{"ops": [{"op": "update", "id": "<account id>", "types": {"base:PersonAccount": {"deactivated": true}}}]}
```

Deactivating a person leaves the agents they invited working: an agent keeps its own rights, so
work it does for others does not stop with its person. To switch the agents off as well, confirm it
in the same order, `"confirm": ["agents"]` (on `PATCH /v1/objects/{id}` the header
`I3cm-Confirm: agents`):

```json
{"ops": [{"op": "update", "id": "<account id>", "types": {"base:PersonAccount": {"deactivated": true}}}],
 "confirm": ["agents"]}
```

The confirmation counts in the order that switches the person off; for a person switched off
already, revoke the agents (`DELETE /v1/agent-invitations/{id}`). If the account may be
compromised, confirm `agents` right away: agents invited with it keep working otherwise.

Switching the person on again does not switch such agents on: you or the person reactivate each one
(`POST /v1/agent-invitations/{id}/reactivate`). An agent a person invited lies in the park room of
`base`, so this update does not reach it; revoke it instead (`DELETE /v1/agent-invitations/{id}`).
Deactivating or deleting a person also deactivates the agent accounts modules made for that person;
only you switch those on again, while the person is active
([agent accounts of modules](profiles-and-rights.md#agent-accounts-of-modules)).

A tenant always keeps an administrator who can get in: an active person account that may grant rights
on all types at the root room and holds a valid token or device (not revoked, not expired, used within
90 days). An order that would remove the last one (deleting or deactivating the account, detaching its
account type, deleting its group or membership, unlinking the membership, ending or overriding its
profile assignment with `block` rights) is refused with `tenant.last_admin`, and so is revoking
that administrator's last token or device. The same measure applies everywhere: deactivating the start
administrator while the second one has not yet redeemed an invitation is refused. Make another person an
administrator and let them sign in first. If all administrators lost their way in anyway, the operator
issues a new start token (`i3cm-server create-token`).

## Time zone

`today()` in views and filters is the calendar day in the tenant's time zone. Set
it as a tenant administrator with `PUT /v1/tenant/time-zone {"timeZone": "Europe/Berlin"}` (an IANA
name, with summer time); `{"timeZone": null}` falls back to the server's `I3CM_TIMEZONE`, else UTC.
`GET /v1/me` shows it under `_tenant.timeZone`. The change is in force from the next query and is
audited; an unknown name is refused (`tenant.bad_time_zone`).

## Inviting people

A person is one object with two parts: `base:Person` (the person) and `base:PersonAccount` (the
login; it requires the person part). Create both in one step, in the root room:

```sh
curl -X POST -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
     -d '{"room": "<root room id>", "types": {"base:Person": {"lastName": "Berg", "firstName": "Anna"},
          "base:PersonAccount": {"login": "anna", "email": "anna@example.org"}}}' $SERVER/v1/objects
```

`login` is unique in the tenant. The answer names the new object (`created.new`): that is the
account to invite. `GET /v1/rooms` names the root room (`init-tenant` printed its id as well).

To make the person an administrator, add the account to the group `admins` (its id: `init-tenant`
printed it as `admin_group`, or `GET /v1/me/groups` as an administrator):

```json
{"ops": [
  {"op": "create", "ref": "m", "room": "<root room id>", "types": {"base:GroupMembership": {}}},
  {"op": "link", "reference": "base:GroupMembership.group", "from": "m", "to": "<admins group id>"},
  {"op": "link", "reference": "base:GroupMembership.member", "from": "m", "to": "<account id>"}
]}
```

Then invite the person. Until they have redeemed the invitation they have no way in: the protection
of the last administrator (above) counts only administrators who can sign in.

People sign in through a link, without a password: `POST /v1/invitations {"account": "<person account id>"}`
(only administrators invite others, and only person accounts) answers a `link` valid for 72 hours
(`ttl` in hours, at most 720). Send it to the person; it works once, and the browser that opens it
becomes a device of that person. `GET /v1/invitations` lists open, used, revoked and expired
invitations, `DELETE /v1/invitations/{id}` revokes one. `GET /v1/devices?account=<id>` lists a person's
devices and `DELETE /v1/devices/{id}` revokes a lost one at once. A person adds another device of their
own in the web interface (Devices, "Create a sign-in link"). The last administrator's last device or
token cannot be revoked (`tenant.last_admin`). A deactivated or deleted account cannot be invited
(`invitation.inactive`: activate it first); agent and drone accounts get tokens instead
(`invitation.not_human`).

A link is used up by the first browser that redeems it. Some mail filters open every link of a mail
in a real browser before the person sees it. The kernel lets a user interface show whom a link signs
in and redeem it only on a click (kernel feature `invitation-peek`). The bundled web interface does
so: opening the link shows "Sign in this browser as <name>" with the tenant, and only the button
redeems it, so a mail filter that opens the link uses nothing up. With an older kernel, which lacks
the feature, the interface redeems the link when it opens, as before. If a link is reported as already
used although the person never clicked it, look at the person's devices (`GET /v1/devices?account=<id>`),
revoke the one they do not know (`DELETE /v1/devices/{id}`), and send a new invitation.

### A tenant the operator created for you

When the operator of the instance creates your tenant through the operator routes, no start token
or invitation passes through the operator. Make a secret yourself and give the operator only its
hash:

```sh
i3cm claim new --out ~/my-tenant.claim    # prints the SHA-256 (64 hexadecimal digits)
```

`i3cm` is the agent program of the kernel; `claim new` needs no server, no token and no network.
The hash is not secret, but it must reach the operator unchanged: whoever replaces it on the way
becomes your tenant's administrator. Send it over a channel that shows it comes from you, and
compare the first and last eight digits with the operator by phone or in person.

Once the operator has created the tenant with that hash, open `https://<instance>/#invite=<secret>`
(the secret is the content of the file) within 7 days: the browser becomes a device of the tenant's
first administrator. Then delete the file. The secret works once; anything else answers
`claim.invalid`. If the claim lapsed or the file is lost, make a new secret and give the operator
its hash: they give the tenant a new claim, as long as nobody redeemed one.

## Tokens for agents

An agent gets an account of its own (`base:AgentAccount`) with small profiles cut to its task, and a
token for that account:

```sh
curl -X POST -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
     -d '{"account": "<agent account id>", "label": "invoice agent", "ttl": 30}' $SERVER/v1/tokens
```

The answer shows the token once. `ttl` is in days (default 90, at most 365); a token unused for 90 days
lapses. `GET /v1/tokens` lists tokens without their secrets (`?account=` filters); it lists the device
tokens of signed-in people as well (with the device name as label and `kind` `device`; tokens have `kind` `bearer`), so filter by
`kind` or `account` when looking for agent tokens. `DELETE /v1/tokens/{id}` revokes one at once;
revoking a token that is already revoked answers `revoked` again (nothing changes). Anyone may issue a token for themselves without `account`; it never outlives the token
used to issue it.

The agent stores it with `i3cm-init --server … --tenant … < token.txt` and finds everything else in the
server's self-description (`GET /guide/agents`).

### Agents people invite themselves

A person who holds `base:agentInviter` invites agents of their own and gives them a copy of their
own rights at that moment (`POST /v1/agent-invitations`; the **Agents** page of the browser,
listed as *Invite an agent*, shows them). A person has at most 20 agents that are not revoked
(`agent.limit`). Assign the profile at the root to person accounts only:

```sh
curl -X POST -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
     -d '{"profile": "base:agentInviter", "carrier": "<person account id>"}' $SERVER/v1/assignments
```

What such an agent never gets, whatever you or the person assign: `grant`, the guardian role,
`base:admin`, `base:operator`, `base:installer`, `base:agentInviter`, `base:backupReader`, any
profile that carries `grant` (a working profile that also carries `grant` gives it nothing; assign
one without `grant`), and a group membership. Apart from these, an agent invited with the person's
own rights keeps everything else, also `delete`, `freeze`, `place` and `remove`. Choose read mode or
shorten the copy to give less. Blocks on the person act on their agents. Its orders record the
person in the audit trail (`on_behalf_of` in `txn` and `txn_audit`); no route shows it yet.

To find a person's agents, list `GET /v1/agent-invitations?person=<person account id>`: each entry
has the invitation `id` (the one revoke and reactivate take), the agent `account`, its `state`,
`active` and `copyWider`. `GET /v1/assignments?carrier=<agent account id>` lists what the agent
holds. You can end any of its assignments (`DELETE /v1/assignments/{id}`), add one
(`POST /v1/assignments`, with `"mask": "read"` for an agent invited read only), revoke it
(`DELETE /v1/agent-invitations/{id}`) and reactivate it
(`POST /v1/agent-invitations/{id}/reactivate`).

**A copy does not follow the person.** When you take a right from a person (an assignment ends,
they leave a group), their agents keep it; the person's list and yours (`?person=`) show
`copyWider`. End the agent's assignments yourself or revoke the agent. Rights the person gains
never reach an agent. Only deleting the person, or deactivating them with `"confirm": ["agents"]`,
stops the agents at once; deleting also ends their copied assignments and marks the record
`personDeleted`. After a module update the
module sync names each agent whose copied profile now carries `grant` and so gives it nothing.
Details: [API](../developer/api.md#agents-a-person-invites) and
[profiles and rights](profiles-and-rights.md#agents-people-invite).

## Panes of agents

A module that runs agents may let people look at an agent's terminal and type into it
(`i3cm showpane`, `i3cm sendkeys`). Looking needs `read`, typing `write` on the agent's pane object;
the module gives these to whoever started the agent, and the agent registers the object itself.
Typing takes a token of the person's own, not the browser sign-in. Every input stands word for
word in the audit trail, with who typed it; every look leaves a line too (at most one a minute per
person and agent). Tell people never to type secrets into a pane: they stay in the audit and in
every backup.

## Drone accounts

Programs that work for the tenant on their own (text recognition, conversion, import) get a drone
account: `POST /v1/drones {"name": "ocr-1", "profiles": ["dms:renderer"]}` creates it with its
profiles and answers a token once (`GET /v1/profiles` lists the profiles of your modules). A drone never grants rights or issues tokens, whatever its
profiles say. Attach `base:DroneConfig` to name the filters it works on and its worker (no
credentials: they stay in the drone's environment).

A module that brings its own drone creates the account itself when you activate it:
`drone:<module>:<form>`, without profiles. Give it the profiles the module's documentation names
and its `base:DroneConfig`; the operator of the instance approves where it runs, and the drone gets
its token on the host, never through you. While the operator runs it, the account cannot be
deleted and gets no **New token** (`deployment.active`): a token from you would leave the drone on
the host without one. **Switch off** works as for any drone; it runs again once you switch it on.
If you delete the account before the operator approved the deployment, the kernel makes a new one
(`drone:<module>:<form>:<suffix>`) when the operator approves it.

Your audit shows what happens to it: lines from `operator:<login>` when the operator approves or
stops the drone, and from `bridge:<host>` when its token is issued or acknowledged on the host
(never the token itself). The state of the deployment is the operator's; the **Drones** page shows
the drone as idle until it runs.

The control panel is the **Drones** page in the browser (shown to tenant administrators only) and
`GET /v1/drones` in the API: state (active, idle, switched off), last contact, open locks, the
queue per configured filter, the last errors with a hint, and the workers in use. **Switch off**
stops a drone at once (its token no longer works, its locks are released, open event streams end
within 30 s); **New token** issues a token once and revokes the old one at once. See the developer
API reference, section "Drone accounts", for the requests.

Running drones day to day:

* A queue that grows while the drone is **idle** (no contact for three poll intervals, at least 5 minutes) means the drone
  or its tool is down: look at its last errors, then at the tool's container (`docs/operator/configuration.md`,
  Tools for drones). Infrastructure failures (tool or runner unreachable) release the lock and write
  nothing, so the object comes back into the queue by itself.
* A drone that was away for more than a day gets `events.gone` and reads its filter again; nothing
  is lost, it only takes one listing longer.
* Switch a drone off before you change its profiles or configuration, switch it on again afterwards;
  rotate its token when a machine that held it is no longer trusted.
