import { ns, indexed } from "@i3cm/lib";

/** A filed document. */
@ns("archive")
export class Document {
  @indexed title!: string;
}
