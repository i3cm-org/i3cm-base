import { ns, indexed, noFreeze, defaultView, iconWeight, Ref } from "../lib";

/** Room: carrier of rights; every object lives in exactly one room. */
@ns("base") @noFreeze @defaultView({ icon: "room.svg" }) @iconWeight(500)
export class Room {
  @indexed name!: string;
  parent?: Ref<Room, "children">;
}
