# Templates and mail: `i3cm-text`

The kernel crate `i3cm-text` (`crates/i3cm-text`) has three features for module code:

- `template`: named JSON objects run through a template and come out as Text, HTML, Markdown,
  Typst or LaTeX, every value escaped for that target.
- `compose`: building a mail. Markdown, text or HTML, optionally in a letterhead, becomes the HTML
  part and the text part, and those become the finished MIME message.
- `merge`: mail merge (Serienbrief). One mail per data set from a template, built with `compose`.

Nothing in them does I/O, reads a clock or uses chance. Every file comes in as bytes, every result
goes out as a `String` or `Vec<u8>`. All of it builds for `wasm32-wasip2` and runs inside module
code (see [modules.md](modules.md)).

## Depending on it

```toml
[dependencies]
i3cm-text = { git = "https://github.com/i3cm-org/i3cm-base.git", tag = "v<version>", default-features = false, features = ["template"] }
serde_json = "1"
```

Pin a tag or a `rev` that carries the feature you name. The data is `serde_json::Value`, so the
module needs `serde_json` itself.

| Feature | Brings | Module | Extra dependencies |
|---|---|---|---|
| `serde` (default) | `Serialize`/`Deserialize` on `Target`, `Format`, `Images` (names in lowercase) | | `serde` |
| `html` | `html_to_md` (HTML to Markdown), `promote_headers` | crate root | `htmd` |
| `template` | templates | `i3cm_text::template` | `minijinja`, `serde_json` |
| `compose` | mail parts and MIME message; includes `template` and `html` | `i3cm_text::compose` | `css-inline`, `cssparser`, `lol_html`, `imagesize` |
| `svg` | SVG images rasterized in `compose`; includes `compose` | | `resvg` |
| `merge` | mail merge; includes `compose` | `i3cm_text::merge` | none |

`compose`, `svg` and `merge` are off by default because they are large (CSS inliner, HTML
rewriter, SVG rasterizer). A module that only fills templates takes `template` alone; one that
builds mails without SVG images takes `compose` without `svg`, and an SVG image is then an
`Asset` error.

## `template`

### Data and language

The data is a JSON object of name → value: `{"member": {...}, "club": {...}}`. The template uses
it as `{{ member.lastName }}`. The language is MiniJinja (Jinja2: `{{ … }}`, `{% if %}`,
`{% for %}`, macros, filters). Anything other than an object is `ErrorKind::Data`.

```rust
use i3cm_text::template::{Missing, Target, Template};
use serde_json::json;

let t = Template::new(
    "Dear {{ member.firstName }} {{ member.lastName }},\n\nyour club: **{{ club.name|oneline }}**\n",
    Target::Markdown,
)?;
assert_eq!(t.names(), ["club", "member"]);
assert_eq!(t.paths(), ["club.name", "member.firstName", "member.lastName"]);

let data = json!({
    "member": {"firstName": "Ada", "lastName": "L*vel_ace"},
    "club": {"name": "Chess\n& Go"}
});
assert!(t.check(&data).is_empty());
assert_eq!(t.render(&data)?, "Dear Ada L\\*vel\\_ace,\n\nyour club: **Chess &amp; Go**");
```

`Template::new(source, target)` checks the template once; `render(&data)` then renders any number
of data sets. `template::render(source, target, &data)` does both for a one-off. One newline at
the end of the template is not written (MiniJinja's default).

### Targets and escaping

What a placeholder writes is escaped for the `Target`. The template's own text is not touched.

| `Target` | `from_name` | Escaping of a value |
|---|---|---|
| `Text` | `txt`, `text` | none: the value as it is |
| `Html` | `html`, `htm`, `xml` | `& < > " '` as entities |
| `Markdown` | `md`, `markdown` | `& < > "` as entities, every other ASCII punctuation character with a backslash |
| `Typst` | `typ`, `typst` | every ASCII punctuation character with a backslash |
| `Latex` | `tex`, `latex` | `\ { } $ & # ^ _ ~ %` as commands or escaped; `< > \|` as text commands; `[ ]` in braces; `-` followed by `{}` |

`Target::from_name` also takes a file name with one of these extensions. `Target::escape(self, &str)`
and the functions `escape_html`, `escape_markdown`, `escape_typst`, `escape_latex` are public.

In Markdown, Typst and LaTeX, and only there, a value is also read line by line:

- A line break becomes a line break of the target (a hard break in Markdown and Typst, `\\{}` in
  LaTeX).
- Empty lines go, so a value never starts a new paragraph.
- Each line loses blanks at both ends, so a value cannot indent itself into a code block.
- Tabs become spaces; other control characters are removed.

In HTML and Text none of this happens: line breaks, tabs and control characters of a value stay
as they are (in HTML a line break is a line break of the source; `|br` makes `<br>` of it).

### Where placeholders are safe

The escaping is that of running text. There no value can change the structure, in every target.
Inside other constructs the template author decides:

- HTML: attributes in double or single quotes are safe. URLs belong through `|url`.
- Markdown: link targets (use `|url`) and code spans (the escapes show there).
- Typst: strings, math and raw blocks. A bad value there is a compile error, not code.
- LaTeX: arguments of commands that take no text.

A value the template author marks with `|safe` is written as it is.

### Filters

Besides MiniJinja's own:

- `oneline` joins the lines of a value with spaces. Use it where a break would end a structure (a
  heading, a table row).
- `br` writes the lines with `<br>` between them, each line escaped. HTML only; in other targets
  the value is treated as usual.
- `url` lets only `http://`, `https://`, `mailto:` and `tel:` addresses without blanks or control
  characters through. Anything else fails the render (`ErrorKind::Other`).

`escape`/`e` and `tojson` do not write a value past the target: their result is escaped for the
target like any other value.

### Missing values

`Missing::Error` (default): a name or attribute the data lacks is an error
(`ErrorKind::Missing`). The error does not name the value: its message is
`a value the data lacks`, with the line of the template. To learn which names are missing, ask
`check(&data)` before rendering. This also holds for `{% if x %}` (ask `{% if x is defined %}` or
use `|default`), for a missing value given to `|e`, `|escape`, `|tojson`, `|list` or `|join`, for
a list or map holding one when it is written or given to those filters (`{{ [nope] }}`, `{'a':
nope}`, down to 32 levels and 1 000 items), for an item lacking the attribute `join` is given
(`users|join(',', attribute='nick')`), and for an operation on one (`nope + 1`, `range(nope)`).
`Missing::Empty`: a missing value writes nothing, and `{% if x %}` is false.

```rust
let t = t.with_missing(Missing::Empty)?;
```

`null` writes nothing in either mode.

### Checking before a long run

- `names()`: the top-level names the template takes from the data (`member`), sorted. Names the
  template sets itself (`{% set %}`, loop variables) and MiniJinja's globals (`range`) are not
  among them.
- `paths()`: the names with the attributes used (`member.lastName`), sorted. A name used as a
  whole stays alone. Attributes of loop variables are not listed.
- `check(&data)`: the `paths()` the data lacks. It does not look at conditions: a path used only
  under `{% if x is defined %}` is still reported when the data lacks it.

### Budget and output limit

Each render has a budget of work and an output limit:

| | Default | Change |
|---|---|---|
| work (MiniJinja fuel, about one unit per instruction) | `DEFAULT_FUEL` = 200 000 | `with_fuel(u64)` |
| output, everything written, template text included | `DEFAULT_MAX_OUTPUT` = 16 MiB | `with_max_output(usize)` |

Beyond either the render fails with `ErrorKind::Budget`. Values built inside the template (`~`, `*`
on strings) are not counted until they are written. A caller that runs templates of untrusted
authors also bounds memory and time.

### Errors

`template::Error` has `kind`, `line` (where MiniJinja knows it) and `message`.

| `ErrorKind` | Meaning |
|---|---|
| `Syntax` | the template does not parse |
| `Missing` | the data lacks a name or attribute the template uses |
| `Budget` | the work budget or the output limit is exhausted |
| `Data` | the data is not an object of names |
| `Other` | anything else: a wrong type in an expression, a value `url` refused |

A caller rendering many data sets skips the set on `Missing` and stops on the others. `compose`
and `merge` have kinds of their own (see [Errors of a mail](#errors-of-a-mail)).

## `compose`

```text
md   → markdown_to_html ───────┐
txt  → text_to_html ───────────┼→ letterhead → HTML post-processing → Parts
html → (as it is) ─────────────┘
text part: markdown_to_text (md), the text itself (txt), html_to_text (html), or own text
Parts + Message (+ attachments) → build → message bytes
```

### `Body`

`Body::new(format, source)` sets the defaults; the fields are public.

| Field | Default | Meaning |
|---|---|---|
| `format: Format` | | `Md`, `Html` or `Txt`. `Format::detect(name) -> Result<Format, Error>` reads it from a file name or from `md`, `markdown`, `html`, `htm`, `txt`, `text` |
| `source: String` | | the body; CRLF and CR become LF |
| `placeholders: bool` | `false` | whether `source` and `text` are templates filled from the data. `false` takes them literally |
| `letterhead: Option<Letterhead>` | `None` | the frame the body is put into |
| `preheader: Option<String>` | `None` | hidden preview text at the top of the HTML part. Always a template (target Text, then escaped for HTML), also with `placeholders` off |
| `images: Images` | `Embed` | `Embed`: images are assets and become `cid:` parts. `Link`: images stay links to absolute URLs, nothing is embedded |
| `text: Option<String>` | `None` | an own text part instead of the derived one |
| `text_only: bool` | `false` | only a text part, no HTML |
| `text_width: usize` | 78 | line width of a text part derived from an HTML body |

With `placeholders` on, the body is filled with the target of its format (`Md` → Markdown, `Html`
→ HTML, `Txt` → Text), the own text with Text. So a value cannot bring Markdown or HTML of its
own. The data is an object of name → value, or `Null` for none.

`Body::fields()` lists the top-level names the mail takes from the data, sorted, without
`content`: those of preheader and letterhead always, those of body and own text only with
`placeholders` on.

### Errors of a mail

Everything in `compose` and `merge` fails with `compose::Error { kind, message }`. The message is
one line naming the part or field and what went wrong (`subject: …`, `to[2]: not an address`,
`image logo.png: …`). `ErrorKind` is `#[non_exhaustive]`:

| `ErrorKind` | About |
|---|---|
| `Missing` | a placeholder names a value the data lacks |
| `Template` | a template (subject, body, own text, preheader, letterhead) does not parse or fails while rendering; the data is not an object of names, or has a value named as the letterhead's slot |
| `Content` | the body or letterhead: an unknown format, a letterhead without its slot, HTML or CSS the post-processing cannot handle |
| `Asset` | an image, stylesheet or font: not among the assets, remote while embedding, relative while linking, not an image, of an unsupported type, an invalid SVG |
| `Limit` | HTML nested too deep or too large, too many images, an SVG too large |
| `Field` | a field of the message: an address, a message id, the date, a header, a content id, a control character |

- A missing value is always an error; there is no `Missing::Empty` here. So an empty column must
  be present in the data as `""` or `null`, and an optional value needs `|default` or
  `is defined` in the template.
- Its message is `body: a value the data lacks (line 1)` (or `subject:`, `text:`, `preheader:`,
  `layout.html:`, `layout.txt:`). It names the part and the line, not the value.
- A mailing loop skips a data set on `ErrorKind::Missing` and stops on the others: a broken
  template or a missing asset fails for every data set.

### `Letterhead` and `Assets`

`Letterhead::new(html, txt) -> Result<Letterhead, Error>` takes `layout.html` and optionally
`layout.txt`. Both are templates and must use `{{ content }}`, or `new` fails. They may use
values of the data too (`{{ sender.name }}`), with or without `placeholders`. Without
`layout.txt` the text part is the content alone.

With a letterhead the name `content` is reserved for the slot: a data set that has a value of
that name is refused (`ErrorKind::Template`; the error says that `content` is the letterhead's
slot and asks to rename it). A column `content` of a CSV list is the usual cause. Without a letterhead the name is free.

With a letterhead, an HTML body gives the content of its `<body>`; the `<style>` blocks and
stylesheet links of its `<head>` move into the letterhead's head. Without a letterhead an HTML
body is used as it is, and a Markdown body gets a minimal document around it. A `Txt` body without
a letterhead gives a text-only mail (`Parts::html` is `None`). With a letterhead a `Txt` body
goes through `text_to_html`: escaped, a blank line is a paragraph, a line break is `<br>`, and
`http(s)://` URLs and mail addresses become links.

`Assets` holds every image, stylesheet and font by the name the body or letterhead uses
(`assets.insert(name, bytes, media_type)`). `./a.png`, `a.png` and `/a.png` name the same asset;
query and fragment are ignored (`normalize_name`). Font files (`.ttf`, `.otf`, `.ttc`) are used for
text in SVG images (feature `svg`).

### `render` → `Parts`

```rust
pub fn render(t: &Body, values: &Data, assets: &Assets) -> Result<Parts, Error>
```

`Parts` has `html: Option<String>`, `text: String`, `images: Vec<InlineImage>` (in the order of
first use, each once; `cid`, `filename`, `bytes`, `media_type`) and `warnings: Vec<String>`.
Warnings are advisory: the mail is built all the same. Show or log them for the author: what was
removed from the HTML, web-font rules removed, images without alt text, SVG rasterized without
fonts, an HTML part above 102 KB (Gmail clips there).

### Markdown rules

The rules below are the ones mail drafts use. `markdown_to_html`, `markdown_to_text` and `link_allowed` are
public.

- CommonMark with tables and strikethrough. Task lists are off: `- [ ] a` stays text.
- Raw HTML in the source is escaped, never passed through. An HTML block becomes a paragraph of
  its own text.
- A single line break is a line break (`<br>`).
- A link or image to `javascript:`, `vbscript:`, `file:` or `data:` (other than `data:image/` gif,
  png, jpeg or webp) is not rendered as a link. Its Markdown stays in the output as literal text.
  The target is judged after entities are decoded, with blanks and control characters removed.
- Block quotes and lists nest at most 32 deep; deeper ones keep their text, not their nesting.
  The items of such a list are kept apart by a line break.

The text part comes from the same parse: headings and emphasis lose their markers, links keep
their target (`Text <https://…>`, not doubled when the text is the target), images read
`Alt <src>`, list items keep markers and numbers, quotations keep `> `, code keeps its content
without fences, table cells are joined with ` | `, paragraphs are a blank line apart. It is not
wrapped.

### HTML post-processing

Applied to the HTML part of every format:

- Removed with their content: `script`, `iframe`, `frame`, `frameset`, `object`, `embed`,
  `applet`, `form`, `input`, `button`, `select`, `textarea`, `base`, `meta[http-equiv]`, `svg`,
  `math`, `noscript`, `template`, `xmp`, `plaintext`, `noembed`, `noframes`. Inline SVG goes; an
  SVG image belongs in an asset.
- Removed: every `on…` attribute. Removed: a URL attribute (`href`, `src`, `action`, `formaction`,
  `poster`, `background`, `cite`, `data`, `srcset`, `ping`, `…:href` and others) whose target
  `link_allowed` refuses. The value is checked after the HTML parser and the entity decoding, so
  `&#106;avascript:` is caught.
- CSS is inlined into `style` attributes; `<style>` blocks stay for media queries. With `Embed`,
  linked stylesheets are assets and are inlined too; `@import` and `@font-face` rules in them are
  dropped, and a relative `url()` in a stylesheet in a folder (`css/site.css`: `url(img/bg.png)`)
  names the asset relative to that folder (`css/img/bg.png`).
- With `Embed`: every `<img>` is loaded from the assets (or its `data:` URL) and its `src`
  becomes `cid:imgN`. PNG, JPEG, GIF and WebP pass as they are; SVG is rasterized to PNG at twice
  the display size (with the feature `svg`, else an `Asset` error); any other type is an error (`image a.bmp: unsupported image type …`), as is
  an image that is not among the assets. `srcset`, `sizes` and `<picture><source>` go. An empty
  `src` and a `cid:` one are left alone.
- The display size comes from the `width` and `height` attributes only, as whole numbers with an
  optional `px`. One of them scales the other; none gives the image's own size. Percentages and
  sizes in CSS are ignored. The result is written back as `width` and `height`, and for SVG it
  sets the size of the raster.
- With `Embed`, a remote reference (`http:`, `https:`, `//`) is an error: an `<img>`, a linked
  stylesheet, and an attribute a client loads without a click (`src` outside `<img>`, `poster`,
  `background`, `data`, `dynsrc`, `lowsrc`, `icon`). For those attributes a reference is remote
  as a URL parser reads it: any scheme but `cid:` and `data:`, or `//`, after leading blanks and
  controls, tabs and line breaks are dropped and with `\` read as `/` (`https:/x`, `\\host`,
  `ftp:`); a local name there (`<td background="bg.png">`) is embedded like an image. URL
  attributes and an image's `src` are decoded as an HTML5 parser decodes them; one that cannot be
  read safely goes (an image `src`: `Content` error). `<image>` goes. Also with `Embed` only, `srcset`, `imagesrcset`, `sizes`, `ping` and `attributionsrc`
  are removed from every element, and every `<link>` left after the stylesheets are inlined is removed (`preload`,
  `icon`, a `rel` the stylesheet selector did not match), each with a warning.
- With `Link`: an `<img>` needs `http://`, `https://`, `//…` or `data:`, else it is an error; an
  empty `src` and a `cid:` one are left alone. A linked stylesheet stays a `<link>` for the mail
  client to load; it is not inlined.
- Tables get `border="0" cellpadding="0" cellspacing="0"` where they lack them (Outlook).
- The preheader is put first into `<body>` as a hidden `<div>`.
- Comments are removed. A conditional comment (`<!--[if mso]>…<![endif]-->`), which Outlook
  reads as HTML, is removed with a warning when embedding. With `Link` it stays when its markup,
  parsed as HTML, is harmless: no element the body may not hold (and no `link`, `style`), no
  `on…` attribute, every URL attribute readable, allowed by `link_allowed` and not a UNC path, and
  CSS in `style` attributes with allowed targets, plain property names and no `expression()`,
  `behavior` or `-moz-binding` (also with comments taken out, as old IE reads it). The pair
  `<!--[if !mso]><!-->` … `<!--<![endif]-->` stays with `Link`.

CSS `url(…)` in `style` attributes and `<style>` blocks (after inlining, so rules of stylesheet
assets too). References are found with the CSS tokenizer css-inline uses (`cssparser`), so they
are read as a browser reads them: escapes resolved (`u\72l(` is `url(`, `\68 ttps:` is `https:`),
comments, strings, `<!--` and bad urls as the CSS syntax specification has them, and a function
whose name only ends in `url` (`\41 url(`) is no `url(`. Comments and strings are no references
and no rules (`content: "@import x"` stays). A target is judged without its tabs and line breaks,
as a URL parser reads it. CSS nested deeper than 64 blocks is refused (`Limit`). A property name
that after its escapes holds a blank, a control or one of `" ' < > & = \ `` ` `` (`x\22 href:`) is
refused (`Content`) in `style` attributes, `<style>` blocks and stylesheet assets, each and all
`<style>` blocks and assets read as one text (as css-inline joins them), before inlining. A name
counts in declaration position only (first in a block or after `;` or `}`, then `:`), so an
escaped class name before `:hover` is fine. The reason: css-inline writes merged names unescaped into the `style` attribute, where such a
character would end it. A `style`
attribute is decoded as an HTML5 parser decodes it (`&#39z` is `'z`, `&quot=` stays) and always
written back with `&` escaped, so the client reads the text that was checked. Where the decoding
cannot be told without the full table of named references (`&eacute;`, a legacy name such as
`&quot` without `;` before a blank) and the value still holds such a reference after inlining
(css-inline usually writes it decoded), it is refused (`Content`): write the character itself.

| Target of `url(…)` | `Embed` | `Link` |
|---|---|---|
| one `link_allowed` refuses (`javascript:`, `data:text/html`, …) | emptied (`url()`, or `url("")` when quoted), with a warning | the same |
| `#id`, `cid:`, `about:`, `tel:`, `mailto:`, `data:image/…`, empty | stays | stays |
| a local name (`bg.png`) | embedded as a `cid:` part, shared with an `<img>` of the same asset that has no `width` or `height`; `Asset` error when it is not among the assets or not an image | stays |
| remote, or any other scheme (`ftp:`) | `Asset` error | stays |

A string a loader takes (`image-set("…")`, `image()`, `cross-fade()`, `src()`, `element()`, with
`-webkit-` or `-moz-`, and `@import "…"`) is emptied to `""` with a warning when `link_allowed`
refuses it, in either mode. With `Embed`, `@import` and `@font-face` rules of a `<style>` block
are stripped with a warning, as in stylesheet assets. What then remains of `@import` or such a
function is refused (`Content`): only `url()` is embedded. With `Link` nothing is stripped or
embedded; only the rows marked "the same" above apply.

Everything removed is named in `Parts::warnings`; it is not an error.

### `build`

```rust
pub fn build(m: &Message, parts: &Parts, attachments: &[Attachment]) -> Result<Vec<u8>, Error>
```

`Message::new(from, subject, date, message_id)` sets the required fields; the others are public.

| Field | Meaning |
|---|---|
| `from: Address` | `Address::new(email)` or `Address::named(name, email)` |
| `sender: Option<Address>` | `Sender`, when someone sends on behalf of `from` |
| `reply_to`, `to`, `cc`, `bcc: Vec<Address>` | |
| `write_bcc: bool` | whether the `Bcc` header is written: yes for a draft, no (default) for a mail to send |
| `subject: String` | |
| `date: i64` | seconds since 1970 (UTC), written as `+0000`; years 1900 to 9999 |
| `message_id: String` | `left@right` without angle brackets; also the seed of the boundaries |
| `in_reply_to: Option<String>`, `references: Vec<String>` | message ids, without angle brackets |
| `headers: Vec<(String, String)>` | further headers, in order |

`Message::recipients()` gives the envelope recipients: `to`, `cc` and `bcc`, each address once.
With only blind copies the message says `To: undisclosed-recipients:;`. `build` does not require
a recipient: without `to`, `cc` and `bcc` the message has no `To` header (a draft). A module that
sends checks `recipients()` itself.

An `Attachment` has `name`, `media_type: Option<String>` (from the name with `media_type_for` when
`None`) and `data`. Attachments are base64, with one exception: `message/rfc822` (given, or an
`.eml` by its name) is written as `message/rfc822` in `7bit` when it is ASCII with lines up to
998 characters, has no control characters but tab, starts with a header line, has CRLF line ends
(a message with LF only is converted) and does not contain the boundary text. Otherwise it goes
as `application/octet-stream` in base64, as do other `message/*`, `multipart/*` and a media type
that is not `type/subtype`.

**Content ids.** `render` names the images `img1`, `img2`, … in every mail. `build` makes these
unique per mail: `img1.<seed>@<domain of the Message-ID>` (`i3cm.invalid` when the domain is not
a plain dot-atom), in the `Content-ID` headers and where the HTML refers to them: in the
attributes `src`, `style`, `background`, `poster`, `dynsrc` and `lowsrc` and in `<style>` blocks,
the scheme in any case (`CID:img1`). Other attributes (`href`, `alt`) and text stay. Ids of
another form in `Parts::images` are the caller's and stay as they are.

**Deterministic.** `Date` and `Message-ID` come from the caller and are never made up. The
boundaries derive from the `Message-ID` (`=_i3cm_<hash>_<n>`). The same input gives the same
bytes, so a caller can fingerprint a message and compare it later.

**Structure.**

| Content | Structure |
|---|---|
| text only | `text/plain` |
| text and HTML | `multipart/alternative`, text first |
| HTML with images | the HTML part becomes `multipart/related` inside the alternative |
| HTML, empty text, no images | a single `text/html` part |
| with attachments | `multipart/mixed` around the lot; nothing but attachments has no body part |

Text parts are `7bit` when they are ASCII with lines up to 76 characters, `quoted-printable`
otherwise. Images and attachments are `base64` (but see `message/rfc822` above). Header lines are folded at 78 characters. A subject
or display name that is not plain ASCII, or has 10 or more blanks in a row, is written as RFC 2047
encoded words, a file name as RFC 2231.

**Custom headers.** A name is ASCII letters, digits and `-`. Headers the builder writes itself are
refused: `From`, `Sender`, `Reply-To`, `To`, `Cc`, `Bcc`, `Subject`, `Date`, `Message-ID`,
`In-Reply-To`, `References`, `MIME-Version`, `Return-Path`, `Received` and every `Content-…`.
A value is taken as structured: ASCII, written as given, folded at blanks (`List-Unsubscribe`).
Only `X-` headers take non-ASCII text, which is written as encoded words. A value with 100 or
more blanks in a row is refused.

**Checked, not cleaned.** The error names the field: `subject: control character`,
`to[2]: not an address`, `message_id: not a message id …`, `header Subject: written by the builder itself`,
`image logo.png: is not among the assets`. Nothing is silently fixed; the caller cleans what comes
from elsewhere first.

### HTML back to text and Markdown

- `html_to_text(html, width) -> Result<String, Error>`: headings underlined, links followed by a
  numbered reference with their target, images by their alt text; scripts, styles and comments go.
  Lines are wrapped at `width`, held between 20 and 998.
- `html_to_markdown(html) -> Result<String, Error>`: Markdown without active or invisible content,
  for a reply quoting an HTML mail or to edit an HTML body as Markdown. HTML nested deeper than
  128 levels comes back as plain text; beyond 2 000 levels or 400 000 tags it is an error.

### Limits

| Limit | Value | Beyond it |
|---|---|---|
| HTML nesting (a body, a letterhead with its content, input of `html_to_text`) | 200 elements | error (`body: …` without a letterhead, `layout.html: …` with one) |
| HTML tags per document | 400 000 | error |
| HTML nesting, input of `html_to_markdown` | 128 / 2 000 levels | plain text / error |
| Markdown quotes and lists | 32 levels | text kept, nesting dropped |
| one SVG image, rasterized | 40 million pixels | error |
| all SVG images of a mail | 80 million pixels | error |
| different images per mail (source and size) | 100 | error |
| address, message id, content id | 254 characters | error |
| custom header: name / unbroken word of the value / blanks in a row | 76 / 900 / 99 characters | error |
| letterhead, body, subject as templates | budget and output limit of `template` | error |

The size of the message is the caller's to check.

### Example

```rust
use i3cm_text::compose::{self, Address, Assets, Attachment, Body, Format, Letterhead, Message};
use serde_json::json;

let mut assets = Assets::default();
assets.insert("css/site.css", b"p { color: #333 }".to_vec(), None);

let mut body = Body::new(Format::Md, "# Hello\n\nSee [the site](https://example.org).\n");
body.letterhead = Some(Letterhead::new(
    "<html><head><link rel=\"stylesheet\" href=\"css/site.css\"></head>\
     <body>{{ content }}<p>{{ sender.name }}</p></body></html>",
    Some("{{ content }}\n-- \n{{ sender.name }}\n"),
)?);
body.preheader = Some("News from {{ sender.name }}".into());

let parts = compose::render(&body, &json!({"sender": {"name": "Club & Co"}}), &assets)?;

let mut m = Message::new(
    Address::named("Club Office", "office@example.org"),
    "Invitation",
    1_780_000_000,                      // from the host's clock, not made up here
    "20260528.1@example.org",
);
m.to.push(Address::new("ada@example.net"));
m.headers.push(("List-Unsubscribe".into(), "<https://example.org/u/1>".into()));

let agenda = Attachment { name: "agenda.pdf".into(), media_type: None, data: pdf_bytes };
let bytes: Vec<u8> = compose::build(&m, &parts, &[agenda])?;
```

## `merge`

`merge::Template` is what all mails of a mailing share: the subject template and a `Body` with
`placeholders` on. `merge::Template::new(format, body, subject)` builds it; set letterhead,
preheader, images and own text on `template.body`.

- `fields()`: the top-level names subject and body take from the data, sorted, without `content`.
  Compare them with the columns of the list before anything is rendered: that names what is
  missing, which the error of a render does not.
- `merge::render(&template, &data, &assets) -> Result<Rendered, Error>`: the mail of one data set.
  `Rendered` has `subject: String` and `parts: Parts`. The subject is filled with target Text; a
  control character in it is an error (`ErrorKind::Field`). On `ErrorKind::Missing` skip the data
  set; on any other kind stop (see [Errors of a mail](#errors-of-a-mail)).
- The message itself is `compose::build` with the rendered subject, once per recipient.

In a Markdown body a line break of a value is a line break of the mail. In an HTML body use `|br`,
in a heading `|oneline`.

```rust
use i3cm_text::compose::{self, Address, Assets, Message};
use i3cm_text::merge;
use serde_json::json;

let t = merge::Template::new(
    merge::Format::Md,
    "Dear {{ member.name }},\n\nyour fee is {{ fee }} EUR.\n",
    "Fee {{ year }} for {{ member.name }}",
);
assert_eq!(t.fields()?, ["fee", "member", "year"]);

let assets = Assets::default();
let rows = [json!({"member": {"name": "Ada", "email": "ada@example.net"}, "fee": 40, "year": 2027})];
for (i, row) in rows.iter().enumerate() {
    let r = merge::render(&t, row, &assets)?;
    let mut m = Message::new(
        Address::new("office@example.org"),
        r.subject.clone(),
        now,                                        // Unix seconds from the caller
        format!("fee-2027.{i}@example.org"),        // unique per mail, from the caller
    );
    m.to.push(Address::new(row["member"]["email"].as_str().unwrap_or_default()));
    let bytes = compose::build(&m, &r.parts, &[])?;
    // hand `bytes` to whatever sends or stores the mail
}
```

## Known differences and open points

- **HTML blocks in Markdown** are escaped as a whole. Markdown inside them is not rendered:
  `<div>` / `**x**` / `</div>` shows `**x**` literally. Other renderers such as markdown-it render it.
- **Strikethrough** also takes a single tilde: `~x~` is struck through, as `~~x~~` is.
- **No mixed image mode.** `Images` is `Embed` or `Link` for the whole mail; one mail cannot embed
  some images and link others.
- **`merge` prepares nothing once per mailing.** Each data set renders fully: templates are parsed,
  CSS is inlined, images are loaded and SVG is rasterized again for every mail.
- **Linked stylesheets with `Images::Link`** stay links; only `<style>` blocks are inlined there,
  and many mail clients do not load a linked stylesheet.
- **An unclosed `<svg>` or `<math>`** (or another container that is removed) takes everything
  after it along: the rest of the mail is gone. The warning names the element.
- **Missing values in edge cases.** `{{ 'lit'.nope }}` is `Missing` although no value of the
  data is concerned. A list holding a missing value that is turned into text another way
  (`[nope]|string`, `'a' ~ [nope]`, `[nope]|safe`), and with `Missing::Empty` any list or map
  holding one, writes `undefined` for it; so does a list or map with more than 1 000 items
  before the one that is missing.
- **Missing values behind an iterator.** `[1, nope]|reverse|join(',')` writes an empty piece:
  values a filter yields one by one are not looked into.
- **Loads outside CSS and URL attributes.** The legacy IE `filter:progid:…(src='https://…')`
  stays with `Embed`; no current mail client loads it. With `Link`, a string reaching a loader
  through `var()` (`--x:'javascript:…'; background:image-set(var(--x) 1x)`) is not judged; no
  current engine runs it.
- **Strings rewritten by css-inline.** Inlined CSS has `"` turned into `'`, so a string holding
  `'` (`content:"a'b"`) can come out broken. The result is checked again after inlining.
- **Inlining cost.** css-inline matches every rule against every element; a body with many
  thousands of both takes seconds.
