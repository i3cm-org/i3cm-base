import { ns, indexed, noFreeze, Int, DateTime } from "../lib";

/** A token: a bearer token (`kind` `bearer`), a device (`device`, its cookie) or an operator
 * session (`operator`). Lies in the park room of `base` and is written only by the kernel, through
 * the routes for tokens, devices, invitations, drones, hosts and operator sessions (`base.managed`
 * for every order). The hash of its secret is not here: it lives in the kernel's table
 * `token_hash`, so that neither the object nor a backup of it carries a secret. `account` is the
 * account it lets in; `fromSession`: a request signed in through a browser session made it (never
 * valid at operator routes); `parent`: the token an operator session was opened with (it ends with
 * it); `provisional`: issued over the bridge or by a controller's renewal and not yet
 * acknowledged. */
@ns("base") @noFreeze
export class Token {
  @indexed account!: string;
  kind!: string;
  label?: string;
  expiresAt?: DateTime;
  revokedAt?: DateTime;
  fromSession?: boolean;
  parent?: string;
  provisional?: boolean;
}

/** An invitation: a one-time link for a new device of a person account (`kind` `device`), for an
 * agent a person invites (`agent`, with `label`, `mode`, `tokenDays` as asked and the redemption
 * attempts after use, `attemptsAfterUse`), or (`claim`) the claim of a new tenant's administrator. Lies in the park room of `base` and is written only by the
 * kernel (`base.managed` for every order); the hash of its secret lives in `token_hash`, not here.
 * `createdBy` is the account that invited; `device` the token its redemption made;
 * `deviceExpiresAt` the latest expiry of that device (a self-invitation never outlives the token
 * it was made with). */
@ns("base") @noFreeze
export class Invitation {
  @indexed account!: string;
  createdBy?: string;
  expiresAt!: DateTime;
  usedAt?: DateTime;
  revokedAt?: DateTime;
  device?: string;
  deviceExpiresAt?: DateTime;
  claim?: boolean;
  kind?: string;
  label?: string;
  mode?: string;
  attemptsAfterUse?: Int;
  tokenDays?: Int;
}
