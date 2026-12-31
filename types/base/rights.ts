import { ns, indexed, noFreeze, Ref } from "../lib";
import { Carrier } from "./parties";

/** Assignment of a profile to a carrier (an account or a group). It lies in the room it acts at
 * and ends with that room. With `profileRooms` (only at the root) each right of the profile acts
 * at the fixed room the profile names; otherwise every right acts at the assignment's room.
 * Profile, holder and `profileRooms` never change: end the assignment and create a new one.
 * `mask: "read"`: of the profile's rights only `read` acts (blocks still act). `origin` says where
 * it comes from: empty for an ordinary assignment, `agentCopy` for one the kernel made for an agent
 * a person invited (copied at the invitation, or added by that person later), `module:<m>` and
 * `rule:<m>:<r>` for one module code or a placement rule made. Both are set when the assignment is
 * created and never change. `origin` is set only by the kernel (`base.managed`); `mask` is `read`
 * or empty (`assignment.bad_mask`). `movedFrom`, set only by the kernel, names the room of the
 * assignment this one replaced (a room id; the room may be gone) when a module's carrier moved an assignment of the module's own
 * profile (it ended the old one in the same order). */
@ns("base") @noFreeze
export class Assignment {
  @indexed profile!: string;
  profileRooms?: boolean;
  mask?: string;
  origin?: string;
  movedFrom?: string;
  holder!: Ref<Carrier, "assignments">;
}
