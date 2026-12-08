import { ns, abstractType, noFreeze, Ref, AnyObject } from "../lib";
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
 * target's type (the color scheme module does, in a hook). Deleting the target ends the link. */
@ns("base") @abstractType @noFreeze
export abstract class ModuleConfig {
  colorScheme?: Ref<AnyObject, "colorSchemeOf">;
}
