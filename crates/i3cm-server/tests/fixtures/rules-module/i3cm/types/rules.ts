import { ns, min, requires, Ref } from "@i3cm/lib";
import { Room, Carrier, Account, Group } from "@i3cm/base";

/** A project with its room and a room for its contracts. */
@ns("rules")
export class Project {
  title!: string;
  status?: string;
  room?: Ref<Room, "rulesProjects">;
  contracts?: Ref<Room, "rulesContracts">;
  /** Orders the hook runs (tests): as the caller, and as the module's carrier. */
  hookOps?: string;
  hookOpsSystem?: string;
}

/** A document of a project. */
@ns("rules")
export class Doc {
  title!: string;
  project?: Ref<Project, "docs">;
}

/** A card moved by its state. */
@ns("rules")
export class Card {
  title!: string;
  state?: string;
  hot?: string;
}

/** A pin lies in the rooms it names. */
@ns("rules")
export class Pin {
  title!: string;
  @min(1) at!: Ref<Room, "rulesPins">[];
}

/** A task given to accounts or groups. */
@ns("rules")
export class Task {
  title!: string;
  assignees?: Ref<Carrier, "rulesTasks">[];
}

/** A tray attached to an account or a group: the room its tasks lie in. */
@ns("rules")
@requires(Account, Group)
export class Tray {
  taskRoom?: Ref<Room, "rulesTrays">;
}
