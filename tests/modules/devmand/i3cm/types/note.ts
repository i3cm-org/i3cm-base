import { ns } from "@i3cm/lib";

/** A note that only exists in development tenants. */
@ns("devmand")
export class Note {
  title!: string;
}
