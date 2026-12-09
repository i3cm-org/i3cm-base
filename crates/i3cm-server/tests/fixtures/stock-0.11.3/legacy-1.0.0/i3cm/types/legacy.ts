import { ns, partOf, indexed, Ref } from "@i3cm/lib";

/** A folder of sheets (upgrade fixture). */
@ns("legacy")
export class Folder {
  @indexed name!: string;
}

/** A sheet, part of its folder without inheriting its rights (as before 0.12). */
@ns("legacy")
export class Sheet {
  @indexed title!: string;
  @partOf folder?: Ref<Folder, "sheets">;
}
