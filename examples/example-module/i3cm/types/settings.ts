import { ns, Text, Ref } from "@i3cm/lib";
import { PersonSettings, ModuleConfig } from "@i3cm/base";
import { Label } from "./label";

/** What each person sets for the module for themselves (`PUT /v1/settings/example`). */
@ns("example")
export class Settings extends PersonSettings {
  signature?: Text<"MD">;
  notify?: boolean;
  /** A label the person likes best; any object type would do. */
  favourite?: Ref<Label, "favouriteOf">;
}

/** The module's configuration in the tenant: one object, in the room `example`. Its color scheme
 * (`colorScheme`) must be a label here, which the hook `checkScheme` checks. */
@ns("example")
export class Config extends ModuleConfig {
  greeting?: string;
}
