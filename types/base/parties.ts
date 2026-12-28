import { ns, abstractType, requires, indexed, unique, texts, noGrep, noFreeze, defaultView, iconWeight, Ref, Formatted, LocalDate, Int } from "../lib";

@ns("base") @defaultView({ icon: "person.svg" }) @iconWeight(600)
export class Person {
  @indexed lastName!: string;
  firstName?: string;
  birthDate?: LocalDate;
}

@ns("base") @defaultView({ icon: "company.svg" }) @iconWeight(600)
export class Company {
  @indexed name!: string;
}

/** Rights carrier: something that can hold profiles. */
@ns("base") @abstractType @noFreeze
export abstract class Carrier {}

@ns("base") @defaultView({ icon: "group.svg" }) @iconWeight(500)
export class Group extends Carrier {
  @unique @indexed name!: string;
  /** A seat group (`<module>:<kind>/<seat>`): the kernel's group of the holders of a seat at a
   * room, named `seat:<room>:<seat>`. Only the kernel writes it, its assignments and its
   * memberships (`seat.kernel_only`). */
  @indexed seat?: string;
}

@ns("base") @abstractType
export abstract class Account extends Carrier {
  @unique @indexed login!: string;
  email?: Formatted<"email">;
  /** A deactivated account keeps its data, but its tokens no longer work. */
  deactivated?: boolean;
}

/** Login of a person; attached to the person object itself. */
@ns("base") @requires(Person) @defaultView({ icon: "account.svg" }) @iconWeight(300)
export class PersonAccount extends Account {}

/** Login of a machine or agent (module worker, drone). */
@ns("base") @defaultView({ icon: "agent.svg" }) @iconWeight(300)
export class AgentAccount extends Account {
  purpose?: string;
  /** The person who invited the agent through the invitation dialog (`POST /v1/agent-invitations`).
   * Also the person who asked a module to make the account (`origin` `module:…`). Set by the
   * kernel when it creates the account, changed only through its module (`set-sponsor`) and otherwise
   * never (`base.managed`). Accounts made otherwise have none. */
  sponsor?: Ref<PersonAccount, "sponsored">;
  /** `module:<name>` for an agent account a module made through its carrier
   * (`create-agent-account`): the module manages it, its sponsor hands it out, it never grants.
   * Set by the kernel and never changed (`base.managed`); accounts made otherwise have none. */
  origin?: string;
  /** For an agent account a module made: who switched it off last, `module`
   * (`deactivate-account`), `sponsor` (with its sponsor, deactivated or deleted) or `admin`
   * (outside the module). Module code switches on again only what it switched off itself. Set by
   * the kernel only (`base.managed`). */
  deactivatedBy?: string;
}

/** The record of an agent invited by a person: who invited whom, and in which mode (`own`: a copy
 * of the person's rights without granting and administration; `read`: the same copy, read only).
 * It is proof of the invitation, not a way for rights: the agent's rights are its own
 * assignments, copied when it was invited. An agent account with a record, in any state, is a
 * delegated account. `state`: `active`, `revoked` (the person revoked it) or `personDeleted`.
 * Written only by the kernel (`base.managed`); it lies in the park room of `base`. */
@ns("base") @noFreeze
export class Delegation {
  mode!: string;
  state!: string;
  label?: string;
  person?: Ref<PersonAccount, "delegations">;
  agent?: Ref<AgentAccount, "delegation", "0..1">;
}

/** Account of a drone: a worker outside the kernel that finds its work through named filters.
 * Created by a tenant administrator with tailored profiles; never holds the right to grant. */
@ns("base") @defaultView({ icon: "drone.svg" }) @iconWeight(300)
export class DroneAccount extends AgentAccount {}

/** Configuration of a drone, attached to its account and shown in the control panel: the named
 * filters it works on (`ns:name`), the worker it runs, how many items at once and how often it
 * polls; `paused` (default false) stops it from fetching new work: a lock by filter answers
 * empty, locks it holds stay. Free settings go into the text `settings` (JSON object). No
 * credentials here: keys such as `password`, `secret` or `token` in the settings are refused;
 * credentials stay in the environment of the drone. */
@ns("base") @requires(DroneAccount) @texts("settings:application/json") @noGrep("settings") @noFreeze
export class DroneConfig {
  filters?: string[];
  worker?: string;
  concurrency?: Int;
  pollSeconds?: Int;
  paused?: boolean;
}

/** Membership of a carrier in a group (technical, distinct from business memberships). */
@ns("base") @noFreeze @defaultView({ icon: "membership.svg" }) @iconWeight(100)
export class GroupMembership {
  group!: Ref<Group, "memberships">;
  member!: Ref<Carrier, "groupMemberships">;
}
