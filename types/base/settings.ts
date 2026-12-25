import { ns, abstractType, noFreeze, Ref, AnyObject, DateTime } from "../lib";
import { PersonAccount } from "./parties";

/** Settings of one person for one module. A module declares at most one subtype with its own
 * attributes (`export class Settings extends PersonSettings { … }`). The object lies in the
 * person's own room, a room outside the tree under the root that only the person reaches: the
 * kernel assigns `base:self` there. One object per person and module, created at the first write
 * (`PUT /v1/settings/{module}` or an order creating it in the person's room); it ends with the
 * account. */
@ns("base") @abstractType @noFreeze
export abstract class PersonSettings {
  person?: Ref<PersonAccount, "settings">;
}

/** Configuration of one module in the tenant. A module declares at most one subtype with its
 * settings; the tenant holds at most one live object of it (`config.exists`). The module decides
 * where it lies (a room it declares under the root) and who writes it (its profiles).
 * `colorScheme` names the color scheme chosen for the module; the kernel does not check the
 * target's type (the color scheme module does, in a hook). The link protects its target: the
 * target is not deleted while a configuration names it (`object.referenced`). */
@ns("base") @abstractType @noFreeze
export abstract class ModuleConfig {
  colorScheme?: Ref<AnyObject, "colorSchemeOf">;
}

/** The settings of the tenant: one object per tenant in the park room of `base`, written only by
 * the kernel (`base.managed`): `timeZone` through `PUT /v1/tenant/time-zone` (empty: the server's
 * `I3CM_TIMEZONE`), `development` and `developmentSince` when the tenant is created as or switched
 * to a development tenant (one way), `searchConfigs` through `PUT /v1/tenant/search-configs`
 * (empty: the server's default). `base:admin` reads it through the object API. The kernel keeps
 * the same values beside the tenant's name, derived from this object, for the requests that read
 * them. */
@ns("base") @noFreeze
export class TenantSettings {
  timeZone?: string;
  development?: boolean;
  developmentSince?: DateTime;
  searchConfigs?: string[];
}
