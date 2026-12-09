import { ns, indexed, noFreeze, Int, DateTime, Struct } from "../lib";

/** A generator: after a recurrence rule (`rrule`) it runs an operation of a module or clones its
 * templates, as the account `identity`, with that account's rights at each run. Lies in the park
 * room of `base` and is written only by the kernel, through the routes `/v1/generators…`, the
 * host function `generator` of module code and the scheduler (`base.managed` for every order); no
 * profile reads it through the object API, the routes check its origin.
 *
 * `origin` is `module`, `tenant` or `user` and decides who changes it; `module` names the module
 * (module generators, and tenant generators by the module of their carrier); `identity` and
 * `owner` are account ids (`owner` for user generators). `target` is the JSON text of
 * `{"op": "ns:op", "params": {…}}` or `{"clone": true, "room": "<room id>"}`, `rules` the JSON text
 * of the rules that set attributes of clones. `state` is `active` or `resting`; `since`: runs due
 * before it are not made up.
 *
 * Each run is a version: `lastRun` (`due`, `doneAt`, `result`: `ok`, `conflict`, `skipped` or an
 * error id, `error` as JSON text), `runs` (successful runs), `failures` (in a row) and `notice` (the
 * open notice of a failure, `error` as JSON text) change with it. The list of recent runs is read
 * from the versions; exactly once per occurrence is the comparison of `lastRun.due` under the lock
 * of the object. Who ran it (the container) and what a run created stay out of the object. */
@ns("base") @noFreeze
export class Generator {
  origin!: string;
  @indexed module?: string;
  name?: string;
  @indexed identity!: string;
  @indexed owner?: string;
  rrule!: string;
  target!: string;
  rules?: string;
  state!: string;
  failures?: Int;
  runs?: Int;
  since!: DateTime;
  lastRun?: Struct<{ due: DateTime; doneAt?: DateTime; result?: string; error?: string }>;
  notice?: Struct<{ error: string; count: Int; updatedAt: DateTime }>;
}

/** A template of a generator that clones: one object a run creates, with the attributes per type,
 * texts and links of `data` (the JSON text of `{"types": {…}, "texts": {…}, "links": […]}`).
 * `generator` is the id of its generator (it ends with it), `ord` its place among the generator's
 * templates. `contentFrom` names the object whose content a clone takes: a run reads that object's
 * content at the time of the run (no hash is kept). Lies in the park room of `base`, written only
 * by the kernel like its generator; no profile reads it through the object API. */
@ns("base") @noFreeze
export class GeneratorTemplate {
  @indexed generator!: string;
  ord!: Int;
  data!: string;
  contentFrom?: string;
}
