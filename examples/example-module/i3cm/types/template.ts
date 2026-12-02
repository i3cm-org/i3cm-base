import { ns, indexed } from "@i3cm/lib";

/** A template the module sets up itself on activation and upgrade, found by its purpose. */
@ns("example")
export class Template {
  @indexed purpose!: string;
  title!: string;
}
