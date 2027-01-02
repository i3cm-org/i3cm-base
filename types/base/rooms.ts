import { ns, abstractType, indexed, noFreeze, noClone, partOf, weak, defaultView, iconWeight, Ref, AnyObject } from "../lib";

/** Structure: what orders the objects of a tenant, a room or a folder. Abstract: an object is a
 * structure through `base:Room` or `base:Folder` (or both: a coincident structure). Modules do not
 * derive from it (`type.structural_subtype`), and rights never name it (`rights.structure_type`):
 * its part (`name`) follows the right on `base:Room`, else on `base:Folder` of the same object. */
@ns("base") @abstractType
export abstract class Structure {
  @indexed name!: string;
}

/** Room: carrier of rights; every object lies in at least one room, a room in its parent.
 * `kind`: the room kind (`<module>:<kind>`, `roomKinds` in module.ts) whose seats the room has;
 * set when the room is created or once later by the kind's module (its lifecycle hooks, or the
 * carrier that created the room), then fixed
 * (`room.kind_fixed`). */
@ns("base") @noFreeze @defaultView({ icon: "room.svg" }) @iconWeight(500)
export class Room extends Structure {
  parent?: Ref<Room, "children">;
  @indexed kind?: string;
}

/** Folder: orders objects without giving rights. A sub-folder is a part of its parent folder
 * (`parent`); a top folder may be a part of the object it belongs to (`of`, or a narrower
 * `@partOf` reference of a module's folder type), never both (`folder.two_wholes`). Filing an
 * object is a link in `items`: a reference that protects nothing (`@weak`); the folder's end is a
 * datum (write on the folder), the object's end `_folders` a lookup (read on the object).
 * `compartment` is the key of a compartment a folder type declares; only the kernel sets it. An
 * object carrying `base:Room` and `base:Folder` is a coincident structure: its content are its
 * placements, and the kernel keeps its `parent` equal to the room's parent. */
@ns("base") @defaultView({ icon: "folder.svg" }) @iconWeight(400)
export class Folder extends Structure {
  @partOf parent?: Ref<Folder, "children">;
  @partOf of?: Ref<AnyObject, "_ownFolders">;
  @weak @noClone items?: Ref<AnyObject, "_folders">[];
  compartment?: string;
}
