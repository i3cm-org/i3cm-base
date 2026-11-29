import { ns, indexed } from "@i3cm/lib";

/** Something to greet. */
@ns("test")
export class Greeting {
  @indexed label!: string;
}
