import { ns, unique, indexed, noFreeze, Int, DateTime } from "../lib";

/** A machine that runs drones for the instance, driven by its controller (`i3cm-start`). Lies in
 * the park room of `base` in the operator tenant and is written only through the operator routes
 * (`base.managed` for every order). `account` is the agent account of the controller (one per
 * host). `restartWindow` is when a new module package may restart the kernel: `always`, or
 * `HH:MM-HH:MM` in UTC; none: only after an operator confirms the install. `confirmGeneration` is
 * the generation of the desired state an operator confirmed after the controller held. */
@ns("base") @noFreeze
export class Host {
  @unique @indexed name!: string;
  account?: string;
  restartWindow?: string;
  confirmGeneration?: Int;
  memoryBudgetMb?: Int;
  diskBudgetMb?: Int;
  maxDeployments?: Int;
}

/** A deployment: one drone of one tenant on one host. Lies in the park room of `base` in the
 * operator tenant and is written only through the operator routes (`base.managed` for every
 * order). `host` is the host object (none while no host is chosen), `tenant` the tenant the drone serves, `drone` its drone
 * account there, `module` and `form` the module and the drone form of its package. `state`:
 * `requested` (made when a module with a drone form is activated; waits for an operator),
 * `approved` (an operator approved it), `running` (its first bridge token was acknowledged),
 * `stopped` (an operator stopped it). `egress` is the approved outbound targets (`host:port`, at
 * most 30), `hostChange` when it was moved to its host, `recoverAllowed` the operator's mark for
 * one bridge token with the reason `recover`. */
@ns("base") @noFreeze
export class Deployment {
  @indexed host?: string;
  @indexed tenant!: string;
  @indexed drone?: string;
  module!: string;
  form!: string;
  state!: string;
  egress?: string[];
  hostChange?: DateTime;
  recoverAllowed?: boolean;
  formTrusted?: boolean;
}
