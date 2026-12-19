import { ns, requires, imprintsOn, Ref } from "@i3cm/lib";
import { Room } from "@i3cm/base";

/** A host with a room. */
@ns("hookends")
export class Host {
  title!: string;
  room?: Ref<Room, "hookendsHosts">;
}

/** A facet on the host with a room of its own: `room` names two ends at both. */
@ns("hookends")
@requires(Host)
export class Facet {
  room?: Ref<Room, "hookendsFacets">;
  desk?: Ref<Room, "hookendsDesks">;
}

/** Imprints on the host, with a room of its own as well. */
@ns("hookends")
@imprintsOn(Host)
export class Stamp {
  room?: Ref<Room, "hookendsStamps">;
}

/** Unrelated to the host: its `room` is the only one it can reach. */
@ns("hookends")
export class Other {
  title!: string;
  room?: Ref<Room, "hookendsOthers">;
}

/** A supertype and a subtype that takes over its end. */
@ns("hookends")
export class Base {
  title!: string;
  owner?: Ref<Room, "hookendsOwners">;
}

@ns("hookends")
export class Sub extends Base {
  note?: string;
}
