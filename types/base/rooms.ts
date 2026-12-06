import { ns, indexed, noFreeze, Ref } from "../lib";

/** Room: carrier of rights; every object lives in exactly one room. */
@ns("base") @noFreeze
export class Room {
  @indexed name!: string;
  parent?: Ref<Room, "children">;
}
