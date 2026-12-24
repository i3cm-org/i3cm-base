import { ns, abstractType, noFreeze, indexed, DateTime, Text } from "../lib";

/** A failure of processing work: the interface of every failure type. The kernel generates one
 * failure type per processing type (a class with `@retries`, named `<Type>Failure`, extends this
 * one) and alone attaches, changes and detaches it (`failure.kernel_only` for every other
 * order). It is attached after the last attempt (`@retries`, default 3) or at once when the
 * attempt was reported as final, and keeps the object from being frozen until the failure is
 * resolved (retry or discard, `POST /v1/failures/{id}/{type}/retry|discard`). Each failure type
 * carries the same fields itself (so failures of several processing types can hang on one
 * object): `message` (required), `tool`, `toolVersion`, `failedAt`, `attempts`, `final`,
 * `processingType`, `context`, `resolution`, `resolvedAt`, `resolvedBy`. `message` is a short
 * text without content of the object; `processingType` the type whose work failed; `context` its
 * failure context; its log is the `base:FailureLog` with the same `object` and `processingType`. `resolution` (`discarded`) with
 * `resolvedAt` and `resolvedBy` stays on a result object whose work was discarded. */
@ns("base") @abstractType @noFreeze
export abstract class Failure {}

/** The technical log of a failure: an object of the kernel in the park room of `base`, written
 * only by the kernel (`base.managed`), read through the failure list. `object` is the object whose
 * work failed, `processingType` and `context` as on the failure. `log` holds only technical
 * details (step, error code, ids), never content of the object; at most 64 KiB. */
@ns("base") @noFreeze
export class FailureLog {
  @indexed object!: string;
  processingType!: string;
  context!: string;
  log?: Text<"TXT">;
  resolvedAt?: DateTime;
}
