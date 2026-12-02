import { ns, uniqueIn } from "@i3cm/lib";

/** A label whose code is unique in its room. */
@ns("example")
export class Label {
  @uniqueIn("room") code!: string;
}
