import { ns } from "@i3cm/lib";

/** A task an agent works on. */
@ns("crew")
export class Task {
  title?: string;
}

/** Creating one runs a hook that asks for an agent account. */
@ns("crew")
export class Trigger {
  title?: string;
}
