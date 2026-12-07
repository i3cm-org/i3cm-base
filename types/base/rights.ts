import { ns, indexed, noFreeze, Ref } from "../lib";
import { Carrier } from "./parties";

/** Assignment of a profile to a carrier (an account or a group). It lies in the room it acts at
 * and ends with that room. With `profileRooms` (only at the root) each right of the profile acts
 * at the fixed room the profile names; otherwise every right acts at the assignment's room.
 * Profile, holder and `profileRooms` never change: end the assignment and create a new one. */
@ns("base") @noFreeze
export class Assignment {
  @indexed profile!: string;
  profileRooms?: boolean;
  holder!: Ref<Carrier, "assignments">;
}
