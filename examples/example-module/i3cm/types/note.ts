import { ns, indexed, searchable, defaultView, requires, retries, Ref, Enum, DateTime } from "@i3cm/lib";

/** A short note, written by people or by the module itself. In mixed lists it shows with the
 * title of the note above it and how many notes hang below it: the view provider `describeNote`
 * reads them with the rights of whoever looks. */
@ns("example")
@defaultView({ icon: "note.svg", provider: "describeNote" })
export class Note {
  @indexed @searchable title!: string;
  author?: string;
  @indexed status?: Enum<"open" | "done">;
  /** Set by the after-update hook when the status becomes `done`. */
  doneAt?: DateTime;
  @indexed due?: DateTime;
  /** Notes can hang below another note. */
  parent?: Ref<Note, "children">;
}

/** Review work on a note, a processing type: whoever does the work (a drone, module code) reports
 * a failed attempt with `fail`; after the second one the kernel attaches the generated failure
 * type `example:ReviewFailure`. */
@ns("example") @requires(Note) @retries(2)
export class Review {}
