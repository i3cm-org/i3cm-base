import { ns, indexed, unique, noFreeze, Int, DateTime } from "../lib";

/** A token: a bearer token (`kind` `bearer`), a device (`device`, its cookie) or an operator
 * session (`operator`). Lies in the park room of `base` and is written only by the kernel, through
 * its routes and commands (`base.managed` for every order). `hash` is the SHA-256 of its secret,
 * never the secret: a sign-in hashes the secret it is shown and never accepts a hash; the kernel
 * derives its index of hashes (`token_hash`) from it, so a tenant restored whole under its id lets
 * its tokens in again. `account` is the
 * account it lets in; `fromSession`: a request signed in through a browser session made it (never
 * valid at operator routes); `parent`: the token an operator session was opened with (it ends with
 * it); `provisional`: issued over the bridge or by a controller's renewal and not yet
 * acknowledged; `purpose`: `personal-tool` for a person's token for a tool of their own (it issues
 * no tokens, devices or invitations and revokes none but itself), empty for any other. */
@ns("base") @noFreeze
export class Token {
  @unique hash!: string;
  @indexed account!: string;
  kind!: string;
  label?: string;
  expiresAt?: DateTime;
  revokedAt?: DateTime;
  fromSession?: boolean;
  parent?: string;
  provisional?: boolean;
  purpose?: string;
}

/** An invitation: a one-time link for a new device of a person account (`kind` `device`), for an
 * agent a person invites (`agent`, with `label`, `mode`, `tokenDays` as asked; `mode` `module`
 * for a redemption code a module issued for one of its agent accounts; the redemption
 * attempts after use are a counter of the kernel, not an attribute), or (`claim`) the claim of a
 * new tenant's administrator. Lies in the park room of `base` and is written only by the kernel
 * (`base.managed` for every order); `hash` as for a token.
 * `createdBy` is the account that invited; `device` the token its redemption made;
 * `deviceExpiresAt` the latest expiry of that device (a self-invitation never outlives the token
 * it was made with). */
@ns("base") @noFreeze
export class Invitation {
  @unique hash!: string;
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
  tokenDays?: Int;
}
