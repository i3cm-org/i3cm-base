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
}

/** Account of a drone: a worker outside the kernel that finds its work through named filters.
 * Created by a tenant administrator with tailored profiles; never holds the right to grant. */
@ns("base") @defaultView({ icon: "drone.svg" }) @iconWeight(300)
export class DroneAccount extends AgentAccount {}

/** Configuration of a drone, attached to its account and shown in the control panel: the named
 * filters it works on (`ns:name`), the worker it runs, how many items at once and how often it
 * polls. Free settings go into the text `settings` (JSON object). No credentials here: keys such
 * as `password`, `secret` or `token` in the settings are refused; credentials stay in the
 * environment of the drone. */
@ns("base") @requires(DroneAccount) @texts("settings:application/json") @noGrep("settings") @noFreeze
export class DroneConfig {
  filters?: string[];
  worker?: string;
  concurrency?: Int;
  pollSeconds?: Int;
}

/** Membership of a carrier in a group (technical, distinct from business memberships). */
@ns("base") @noFreeze @defaultView({ icon: "membership.svg" }) @iconWeight(100)
export class GroupMembership {
  group!: Ref<Group, "memberships">;
  member!: Ref<Carrier, "groupMemberships">;
}
