import { ns, hasContent, texts } from "@i3cm/lib";

/** A document with content, a summary text and a Markdown rendition (`md`, read by the example worker); hooks on content and text write log notes. */
@ns("example") @hasContent() @texts("summary:text/plain", "remark:text/plain", "md:text/markdown")
export class Doc {
  name!: string;
}
