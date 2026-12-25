import { ns } from "@i3cm/lib";
import { PersonSettings } from "@i3cm/base";

/** A document agents work on. */
@ns("agents")
export class Doc {
  title?: string;
}

/** A facet of an archived document: detaching it lifts what the document names (a hook). */
@ns("agents")
export class Archived {
  reason?: string;
}

/** A note, read at the module's room. */
@ns("agents")
export class Note {
  title?: string;
}

/** What a person sets for themselves: makes the person's own room. */
@ns("agents")
export class Prefs extends PersonSettings {
  signature?: string;
}
