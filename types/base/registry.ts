import { ns, unique, indexed, noFreeze, Ref, Struct } from "../lib";
import { Room } from "./rooms";

/** A module active in the tenant, `base` and the mandatory modules included. The module sync
 * writes it from the installed package (`base.managed` for everyone else); it lies in the park room
 * of `base`. `version` is the version whose lifecycle hooks ran in the tenant, `packageSha256` the
 * SHA-256 of the installed package file (none for a module of the server's own catalog),
 * `rulesHash` the hash of the placement rules, assurances and rooms the tenant applied (written when
 * a rules run is done; none for a module without rules). `park` is the module's
 * park room. */
@ns("base") @noFreeze
export class Module {
  @unique @indexed name!: string;
  version?: string;
  packageSha256?: string;
  mandatory?: boolean;
  rulesHash?: string;
  park?: Ref<Room, "parkOf", "0..1">;
}

/** A profile of a module as the tenant holds it, written by the module sync (`base.managed` for
 * everyone else); it lies in the park room of `base`. Each right names its sign, its arts and
 * types (comma-separated) and its fixed room as the module declares it (`root`, a room path,
 * `park`; none: the room of the assignment). */
@ns("base") @noFreeze
export class Profile {
  @unique @indexed name!: string;
  guardian?: boolean;
  includes?: string[];
  rights?: Struct<{ sign: string; arts: string; types: string; room?: string }>[];
  module?: Ref<Module, "profiles">;
}

/** Marks an object the module sync created for a module: a declared room (`<module>:<path>`), a
 * carrier (its name, `<module>:<name>`) or the drone account the kernel made for a drone form
 * (`<module>:drone:<form>`). The park room carries none; `Module.park` names it. An upgrade finds
 * the object again by `key`. Written by the kernel only (`base.managed`), which also places, moves
 * and deletes such a room or carrier; a registered drone account stays the tenant's to delete. */
@ns("base")
export class Registered {
  @unique @indexed key!: string;
  module?: Ref<Module, "registered">;
}
