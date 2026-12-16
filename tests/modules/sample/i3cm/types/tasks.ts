import { ns, indexed, defaultView, iconWeight, Ref, Text, DateTime, Enum, AnyObject } from "@i3cm/lib";
import { Carrier, Person } from "@i3cm/base";

@ns("sample") @defaultView({ icon: "task.svg", iconRule: { attr: "status", map: { open: "task-open.svg", done: "task-done.svg" } } }) @iconWeight(400)
export class Task {
  @indexed subject!: string;
  description?: Text<"MD" | "HTML">;
  @indexed due?: DateTime;
  @indexed status!: Enum<"open" | "in_progress" | "done">;
  origin?: string;
  assignees!: Ref<Carrier, "tasks">[];
  editor?: Ref<Person, "editedTasks">;
  concerns!: Ref<AnyObject, "concernedBy">[];
}
