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

/** An entry of the catalog: what the instance may install. Lies in the park room of `base` in the
 * operator tenant, written by the controller's account from its checked lists (one call per
 * `source`) and offered by an operator (`offered`); never deleted, `withdrawn` when the list no
 * longer names it. `kind` is `package` (a module package, with `sha256` and `length`) or `image`
 * (with `digest`). `roles` says what it is (`module`, `kernel`, `database`, `start`, …);
 * `requires` the modules a package needs. */
@ns("base") @noFreeze
export class RegistryEntry {
  @indexed source!: string;
  kind!: string;
  @indexed name!: string;
  version!: string;
  digest?: string;
  sha256?: string;
  length?: Int;
  roles?: string[];
  requires?: string[];
  offered?: boolean;
  withdrawn?: boolean;
}

/** An install: module `name` in `version` for this tenant. Lies in the park room of `base` of the
 * tenant, created through `POST /v1/installs` (or the file system) and changed only by the
 * kernel and the controller of a host. `state`: `requested`, `fetching`, `waiting_restart`,
 * `syncing`, `active`, `failed` (with `error` and `next`). `newPackage`: the package was not on the
 * instance when it was requested (it needs a restart); `confirmed`: an operator confirmed the
 * restart for it outside the window (`confirmedAt`, valid a day); `sha256`: of the catalog's
 * package; `host`: the id of the host whose controller serves it, from its first step. */
@ns("base") @noFreeze
export class Install {
  @indexed name!: string;
  version!: string;
  source?: string;
  state!: string;
  error?: string;
  next?: string;
  newPackage?: boolean;
  confirmed?: boolean;
  confirmedAt?: DateTime;
  requestedBy?: string;
  sha256?: string;
  host?: string;
}
