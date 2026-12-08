import { ns, Ref } from "@i3cm/lib";
import { AgentAccount } from "@i3cm/base";

/** The pane of an agent: which agent it shows. */
@ns("panes")
export class Pane {
  title?: string;
  agent?: Ref<AgentAccount, "panes">;
}
