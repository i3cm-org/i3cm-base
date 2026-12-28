import { ns, indexed, unique, noFreeze, hasContent, requires, Int, DateTime, Enum } from "../lib";

/** Content the kernel kept for a person: a save of the person that the kernel refused (frozen,
 * lock lost, no right, outdated, refused by a hook, unreadable) lies as an open case in the
 * person's own room, the bytes as its content. Only the kernel creates it; the person reads it
 * and its earlier versions (`base:self`) and ends it through `accept`, `keep` or `discard`
 * (`POST /v1/save-conflicts/{id}/…`). */
@ns("base") @noFreeze @hasContent()
export class SavedDocument {}

/** Why a save did not reach its object. Written only by the kernel (`saveconflict.kernel_only`
 * for every other order). `original` is the id of the object the save was meant for, no
 * reference: the case neither protects the original nor reveals it. `session` is the public id
 * of the office pass the save came with (never its token). `saveKey` is the SHA-256 of account,
 * original and session: one open case per key, later refused saves of the same session become
 * versions of it. `taskPending` stays empty until a task is attached to cases. */
@ns("base") @noFreeze @requires(SavedDocument)
export class SaveConflict {
  @indexed original!: string;
  originalName?: string;
  session!: string;
  versionAtOpen?: Int;
  versionAtSave?: Int;
  reason!: Enum<"frozen" | "lock_lost" | "denied" | "outdated" | "hook" | "unreadable">;
  text!: string;
  source!: Enum<"wopi" | "api">;
  savedAt!: DateTime;
  @unique saveKey!: string;
  taskPending?: boolean;
}
