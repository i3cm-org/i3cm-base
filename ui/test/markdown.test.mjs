// Index and Markdown files: content must not act. The marked step and the link classification are
// tested here without a browser; DOMPurify itself needs a DOM, so only its configuration is checked.
import { test } from "node:test";
import assert from "node:assert/strict";
import { renderHtml, classifyLink, imageSource, isApiPath, harden, splitFrontMatter, PURIFY_CONFIG, ALLOWED_URI_REGEXP } from "../lib/markdown.js";

const opts = { origin: "https://app.example", base: "https://app.example/ui/index.html", wiki: true };
const render = (md, o = {}) => renderHtml(md, { ...opts, ...o });
/** Every tag marked produced. */
const tags = (html) => html.match(/<[a-z][^>]*>/gi) ?? [];
const SAFE_URI = /^(?:https:\/\/(?!app\.example[/:]|app\.example$)|mailto:|#link:|\/(?!\/|v1\/|v1$))/;

/** The output has no active markup: no script-like tags, no handlers, no style, only safe addresses. */
function assertInert(html, what) {
  for (const t of tags(html)) {
    const bare = t.replace(/"[^"]*"/g, '""'); // attribute names only, values are escaped text
    assert.doesNotMatch(t, /^<(?:script|style|svg|math|iframe|object|embed|form|input|button|textarea|select|base|meta|link)\b/i, `${what}: tag ${t}`);
    assert.doesNotMatch(bare, /\son[a-z]+\s*=/i, `${what}: handler in ${t}`);
    assert.doesNotMatch(bare, /\sstyle\s*=/i, `${what}: style in ${t}`);
    for (const [, v] of t.matchAll(/\s(?:href|src|action|formaction|xlink:href)="([^"]*)"/gi)) {
      const value = v.replace(/&amp;/g, "&");
      assert.match(value, SAFE_URI, `${what}: address ${v}`);
    }
  }
}

const XSS = {
  "script tag": "<script>alert(1)</script>",
  "script inline": "text <script>alert(1)</script> more",
  "img onerror": '<img src=x onerror="alert(1)">',
  "onclick in html block": '<div onclick="alert(1)">click</div>',
  "svg onload": "<svg onload=alert(1)><circle r=5></circle></svg>",
  "svg script": "<svg><script>alert(1)</script></svg>",
  "math": '<math><mi xlink:href="javascript:alert(1)">x</mi></math>',
  "style tag": "<style>body{display:none}</style>",
  "style attribute": '<p style="background:url(javascript:alert(1))">x</p>',
  "iframe": '<iframe src="https://evil.example"></iframe>',
  "form": '<form action="https://evil.example"><input name=a><button>go</button></form>',
  "object": '<object data="https://evil.example/x.swf"></object>',
  "html comment block": "<!-- <script>alert(1)</script> -->",
  "javascript link": "[x](javascript:alert(1))",
  "javascript mixed case": "[x](JaVaScRiPt:alert(1))",
  "javascript entity": "[x](&#106;avascript:alert(1))",
  "javascript hex entity": "[x](&#x6A;&#x61;vascript:alert(1))",
  "javascript entity colon": "[x](javascript&colon;alert(1))",
  "javascript tab": "[x](<java\tscript:alert(1)>)",
  "javascript leading space": "[x](< javascript:alert(1)>)",
  "javascript newline entity": "[x](java&#10;script:alert(1))",
  "data link": "[x](data:text/html;base64,PHNjcmlwdD5hbGVydCgxKTwvc2NyaXB0Pg==)",
  "vbscript link": "[x](vbscript:msgbox(1))",
  "javascript autolink": "<javascript:alert(1)>",
  "javascript reference": "[x][r]\n\n[r]: javascript:alert(1)",
  "javascript image": "![x](javascript:alert(1))",
  "data image": "![x](data:image/svg+xml;base64,PHN2Zz48L3N2Zz4=)",
  "external image": "![x](https://evil.example/track.png)",
  "api image": "![x](/v1/aspects/a/file?node=n&name=f)",
  "api link": "[file](/v1/aspects/x/file?node=n&name=a.html)",
  "api link relative": "[file](../v1/aspects/x/file)",
  "api link absolute same origin": "[file](https://app.example/v1/aspects/x/file)",
  "protocol-relative": "[x](//evil.example/x)",
  "backslash host": "[x](\\\\evil.example/x)",
  "http link": "[x](http://evil.example/)",
  "link title quote": '[x](https://ok.example "a\\" onmouseover=\\"alert(1)")',
  "label html": "[<img src=x onerror=alert(1)>](https://ok.example)",
  "wiki label html": "[[a|<img src=x onerror=alert(1)>]]",
  "wiki target quote": '[[a" onclick="alert(1)|x]]',
};

for (const [name, md] of Object.entries(XSS)) {
  test(`XSS corpus: ${name}`, () => assertInert(render(md), name));
}

test("raw HTML is shown as text", () => {
  const html = render("<div>hi</div>\n\ntext <b>bold</b>");
  assert.match(html, /&lt;div&gt;hi&lt;\/div&gt;/);
  assert.match(html, /&lt;b&gt;bold&lt;\/b&gt;/);
  assert.doesNotMatch(html, /<b>|<div>/);
});

test("links to the API are not links", () => {
  for (const md of [XSS["api link"], XSS["api link relative"], XSS["api link absolute same origin"]]) {
    const html = render(md);
    assert.doesNotMatch(html, /<a\b/, md);
    assert.match(html, /<span class="md-blocked" title="[^"]+">file<\/span>/, md);
  }
  assert.doesNotMatch(render(XSS["api image"]), /<img/);
});

test("other schemes and protocol-relative links become text", () => {
  for (const k of ["javascript link", "javascript entity", "data link", "vbscript link", "protocol-relative", "backslash host", "http link"]) {
    assert.doesNotMatch(render(XSS[k]), /<a\b/, k);
  }
});

test("external https links open in a new tab without opener and referrer", () => {
  const html = render("[docs](https://docs.example/a?b=1&c=2)");
  assert.match(html, /<a href="https:\/\/docs\.example\/a\?b=1&amp;c=2" target="_blank" rel="noopener noreferrer">docs<\/a>/);
  assert.match(render("<https://docs.example/>"), /target="_blank" rel="noopener noreferrer"/);
  assert.match(render("see https://docs.example/x"), /target="_blank" rel="noopener noreferrer"/);
});

test("mailto links stay links", () => {
  assert.match(render("[mail](mailto:a@b.example)"), /<a href="mailto:a@b\.example">mail<\/a>/);
});

test("[[target|label]] and [[target]] become node links", () => {
  assert.match(render("see [[sub/page|the page]]"), /<a class="link" href="#link:sub%2Fpage">the page<\/a>/);
  assert.match(render("see [[sub/page]]"), /<a class="link" href="#link:sub%2Fpage">sub\/page<\/a>/);
  assert.match(render("[[/_id/0b5c6f1e-1111-4222-8333-944445555666]]"), /href="#link:%2F_id%2F0b5c6f1e-1111-4222-8333-944445555666"/);
});

test("[[...]] in code spans and code blocks stays literal", () => {
  const span = render("use `[[a|b]]` here");
  assert.match(span, /<code>\[\[a\|b\]\]<\/code>/);
  assert.doesNotMatch(span, /#link:/);
  const fenced = render("```\n[[a|b]]\n[[c]]\n```");
  assert.match(fenced, /\[\[a\|b\]\]\n\[\[c\]\]/);
  assert.doesNotMatch(fenced, /#link:/);
  const indented = render("text\n\n    [[a|b]]\n");
  assert.doesNotMatch(indented, /#link:/);
  // outside the code in the same paragraph it is still a link
  assert.match(render("`[[x]]` and [[y]]"), /<code>\[\[x\]\]<\/code> and <a class="link" href="#link:y">y<\/a>/);
});

test("relative links are node targets, never addresses", () => {
  assert.match(render("[p](sub/page)"), /<a class="link" href="#link:sub%2Fpage">p<\/a>/);
  assert.match(render("[p](sub/page?x=1#h)"), /href="#link:sub%2Fpage"/);
  // without node links (Markdown files) they are text
  assert.doesNotMatch(render("[p](sub/page)", { wiki: false }), /<a\b/);
  assert.doesNotMatch(render("[[sub/page]]", { wiki: false }), /<a\b/);
  // plain fragments do not move the frame's address
  assert.doesNotMatch(render("[top](#a=_id&n=x)"), /<a\b/);
});

test("images load only from relative paths outside the API", () => {
  assert.match(render("![logo](img/logo.png)"), /<img src="\/ui\/img\/logo\.png" alt="logo">/);
  assert.equal(render("![t](https://evil.example/t.png)").includes("<img"), false);
  assert.equal(imageSource("/v1/aspects/a/file", opts), null);
  assert.equal(imageSource("//evil.example/x.png", opts), null);
  assert.equal(imageSource("#link:x", opts), null);
  assert.equal(imageSource("data:image/png;base64,AAAA", opts), null);
});

test("classifyLink", () => {
  const k = (h) => classifyLink(h, opts).kind;
  assert.equal(k("https://other.example/x"), "external");
  assert.equal(k("HTTPS://other.example/x"), "external");
  assert.equal(k("https://app.example/ui/x"), "inert");
  assert.equal(k("https://app.example/v1/aspects/a/file"), "api");
  assert.equal(k("/v1/aspects/a/file?x"), "api");
  assert.equal(k("/V1/x"), "api"); // compared case-folded: the server may accept it
  assert.equal(k("../v1/aspects/a/file"), "api");
  assert.equal(k("/v1"), "api");
  assert.equal(k("mailto:a@b.example"), "mailto");
  assert.equal(k("#link:a%2Fb"), "wiki");
  assert.equal(classifyLink("#link:a%2Fb", opts).target, "a/b");
  assert.equal(k("#link:%E0%A4%A"), "inert");
  for (const h of ["javascript:alert(1)", " JavaScript:alert(1)", "java\tscript:alert(1)", "java\nscript:x", "&#106;avascript:x", "&#x6a;avascript:x",
    "&#0000106avascript:x", "javascript&colon;x", "data:text/html,x", "vbscript:x", "file:///etc/passwd", "ftp://x.example", "http://x.example",
    "//evil.example", "\\\\evil.example", "/\\evil.example", "", "#", "#top", "?q=1", "blob:https://app.example/1"]) {
    assert.ok(["inert"].includes(k(h)), `${JSON.stringify(h)} is ${k(h)}`);
  }
});

test("the DOMPurify configuration is fixed", () => {
  assert.deepEqual(PURIFY_CONFIG.USE_PROFILES, { html: true });
  for (const t of ["style", "svg", "math", "iframe", "object", "embed", "form", "input", "button", "textarea", "select"]) assert.ok(PURIFY_CONFIG.FORBID_TAGS.includes(t), t);
  assert.ok(PURIFY_CONFIG.FORBID_ATTR.includes("style"));
  assert.equal(PURIFY_CONFIG.ALLOW_DATA_ATTR, false);
  assert.equal(PURIFY_CONFIG.ALLOWED_URI_REGEXP, ALLOWED_URI_REGEXP);
  assert.ok(Object.isFrozen(PURIFY_CONFIG));
  for (const ok of ["https://x.example", "mailto:a@b", "#link:x", "/ui/a.png", "img/a.png", "a", "a/b:c"]) assert.match(ok, ALLOWED_URI_REGEXP, ok);
  for (const bad of ["javascript:x", "JAVASCRIPT:x", "data:x", "vbscript:x", "http://x", "//evil", "/\\evil", "\\\\evil", "blob:x", "ftp:x"]) assert.doesNotMatch(bad, ALLOWED_URI_REGEXP, bad);
});

/** A minimal DOM for harden: anchors and images with attributes, replaced by spans or text. */
function fakeTree(items) {
  const doc = { createElement: (tag) => node(tag, {}) };
  const root = { kids: [], ownerDocument: doc, querySelectorAll: (sel) => root.kids.filter((k) => k.localName === sel) };
  function node(tag, attrs, text = "") {
    const n = { localName: tag, attrs: { ...attrs }, textContent: text,
      getAttribute: (a) => n.attrs[a] ?? null, getAttributeNames: () => Object.keys(n.attrs), setAttribute: (a, v) => { n.attrs[a] = String(v); }, removeAttribute: (a) => { delete n.attrs[a]; },
      replaceWith: (x) => { root.kids[root.kids.indexOf(n)] = x; } };
    return n;
  }
  for (const [tag, attrs, text] of items) root.kids.push(node(tag, attrs, text));
  return root;
}

test("harden checks links and images of the sanitized fragment once more", () => {
  const root = harden(fakeTree([
    ["a", { href: "https://other.example/x", target: "_self" }, "ext"],
    ["a", { href: "/v1/aspects/a/file" }, "api"],
    ["a", { href: "javascript:alert(1)" }, "js"],
    ["a", { href: "#link:a" }, "wiki"],
    ["img", { src: "https://evil.example/t.png", alt: "t" }],
    ["img", { src: "/v1/aspects/a/file", alt: "f" }],
    ["img", { src: "img/ok.png", alt: "ok" }],
  ]), opts);
  const [ext, api, js, wiki, img1, img2, img3] = root.kids;
  assert.deepEqual([ext.attrs.target, ext.attrs.rel], ["_blank", "noopener noreferrer"]);
  for (const s of [api, js]) { assert.equal(s.localName, "span"); assert.equal(s.attrs.class, "md-blocked"); assert.equal(s.attrs.href, undefined); }
  assert.equal(api.textContent, "api");
  assert.equal(wiki.attrs.href, "#link:a");
  assert.deepEqual([img1, img2], ["t", "f"]);
  assert.equal(img3.attrs.src, "/ui/img/ok.png");
  // only the attributes the elements need are kept
  const extra = harden(fakeTree([
    ["a", { href: "https://other.example/x", download: "x", ping: "https://evil.example", onclick: "alert(1)", id: "a" }, "ext"],
    ["img", { src: "img/ok.png", alt: "ok", srcset: "https://evil.example/t.png 1x", onerror: "alert(1)", width: "1" }],
  ]), opts);
  assert.deepEqual(Object.keys(extra.kids[0].attrs).sort(), ["href", "rel", "target"]);
  assert.deepEqual(Object.keys(extra.kids[1].attrs).sort(), ["alt", "src"]);
  // without node links a #link: is text too
  assert.equal(harden(fakeTree([["a", { href: "#link:a" }, "w"]]), { ...opts, wiki: false }).kids[0].localName, "span");
});

test("images: \"text\" emits no img element, only the alternative text", () => {
  const md = "![a drawing](picture.png) and ![remote](https://evil.example/t.png \"t\")";
  const html = render(md, { images: "text" });
  assert.doesNotMatch(html, /<img/);
  assert.match(html, /a drawing and remote/);
  assertInert(html, "images text");
  // reference images, linked images, images in tables and raw HTML give no img either
  const more = render([
    "![r][ref]", "", "[![l](pic.png)](https://x.example)", "", "| a |", "|---|", "| ![c](pic.png) |", "",
    "<img src=pic.png>", "", "[ref]: pic.png",
  ].join("\n"), { images: "text" });
  assert.doesNotMatch(more, /<img/);
  assert.match(more, /<a [^>]*>l<\/a>/);
  assert.match(more, />c</);
  assert.match(more, /&lt;img/);
  // without the option the image on the own origin stays
  assert.match(render(md), /<img src="\/ui\/picture\.png" alt="a drawing">/);
  // harden turns any img that got through into text as well, even an allowed one
  const root = harden(fakeTree([["img", { src: "img/ok.png", alt: "ok" }], ["img", { src: "img/x.png" }]]), { ...opts, images: "text" });
  assert.deepEqual(root.kids, ["ok", ""]);
  // any other value fails rather than showing images
  for (const v of ["Text", "none", false, null]) {
    assert.throws(() => render(md, { images: v }), TypeError, String(v));
    assert.throws(() => harden(fakeTree([]), { ...opts, images: v }), TypeError, String(v));
  }
});

test("front matter is split off", () => {
  assert.deepEqual(splitFrontMatter("---\ntitle: x\n---\n# H"), { front: "title: x", body: "# H" });
  assert.deepEqual(splitFrontMatter("# H"), { front: "", body: "# H" });
});

test("API paths are recognised in other spellings", () => {
  for (const p of ["/v1", "/v1/", "/V1/files/1", "/%76%31/files/1", "/v1%2ffiles/1", "/v1%2Ffiles/1", "/%2576%2531/x", "/v1;x/files",
    "/v1\\files", "//v1/files", "/a/../v1/x", "/a%2f..%2fv1/x", "/%zz%76%31", "/%E0%A4%A"]) assert.ok(isApiPath(p), p);
  for (const p of ["/", "/ui/a.png", "/v10/x", "/v2/x", "/docs/v1/x", "/v1x"]) assert.equal(isApiPath(p), false, p);
  for (const h of ["/%76%31/files/1", "/v1%2ffiles/1", "/V1/files/1", "https://app.example/%76%31/x"]) assert.equal(classifyLink(h, opts).kind, "api", h);
});

test("images: no API in other spellings, no escapes, never //host", () => {
  for (const src of ["/%76%31/files/1", "/v1%2ffiles/1", "/V1/files/1", "/v1;x/files", "img/%61.png", "/.//evil.example/a.png", "/./\\evil.example/a.png"]) {
    assert.equal(imageSource(src, opts), null, src);
    assert.doesNotMatch(render(`![x](${src})`), /<img/, src);
  }
  assert.equal(imageSource("img/a.png?x=1", opts), "/ui/img/a.png?x=1");
});

test("link text and alt text are escaped once", () => {
  const auto = render("<http://a.example/?x=1&y=2>");
  assert.match(auto, /x=1&amp;y=2/);
  assert.doesNotMatch(auto, /&amp;amp;/);
  const ext = render("<https://a.example/?x=1&y=2>");
  assert.match(ext, />https:\/\/a\.example\/\?x=1&amp;y=2<\/a>/);
  assert.doesNotMatch(render("see https://a.example/?x=1&y=2"), /&amp;amp;/);
  const alt = render("![a < b & c](img/x.png)");
  assert.match(alt, /alt="a &lt; b &amp; c"/);
  assert.doesNotMatch(alt, /&amp;(?:lt|amp);/);
  const dropped = render("![a < b & c](https://evil.example/x.png)");
  assert.match(dropped, /a &lt; b &amp; c/);
  assert.doesNotMatch(dropped, /&amp;(?:lt|amp);/);
  assert.doesNotMatch(render("[a < b & c](https://a.example/)"), /&amp;(?:lt|amp);/);
});

// ---- mode "description" (default views) ----
/** The kernel's masking of attribute values (i18n.rs, mask_markdown): a backslash before every
 *  ASCII punctuation character, white space runs as one space. */
const mask = (s) => String(s).split(/\s+/).filter(Boolean).map((w) => w.replace(/[!-/:-@[-`{-~]/g, (c) => `\\${c}`)).join(" ");
const describe = (md) => renderHtml(md, { ...opts, wiki: false, description: true });
const text = (html) => html.replace(/<[^>]*>/g, "").replace(/&lt;/g, "<").replace(/&gt;/g, ">").replace(/&quot;/g, '"').replace(/&#39;/g, "'").replace(/&amp;/g, "&").trim();

test("description: masked values stay literal text whatever they hold", () => {
  const values = ["**fett**", "[[x]]", "[[x|y]]", "[x](/_id/1)", "`code`", "<script>alert(1)</script>", "# head", "- item", "1. one",
    "> quote", "___", "a_b_c", "~~del~~", "&amp; &lt;", "![alt](/img.png)", "https://example.org/x", "<https://example.org>", "| a | b |", "\\", "x\ny\n\n# z"];
  for (const v of values) {
    const html = describe(`Value **${mask(v)}** here`);
    assertInert(html, v);
    assert.equal(tags(html).filter((t) => !/^<\/?(p|strong)>$/.test(t)).length, 0, `${v}: ${html}`);
    assert.equal(text(html), `Value ${v.split(/\s+/).filter(Boolean).join(" ")} here`, v);
  }
});

test("description: the message's own mark-up shows; links, images, tables and node targets do not act", () => {
  const html = describe("Card **bold** *em* `code`\n\n- one\n- two\n\n[link](https://example.org) ![alt text](/x.png) [[node]]\n\n| a | b |\n|---|---|\n| 1 | 2 |");
  assert.match(html, /<strong>bold<\/strong>/);
  assert.match(html, /<em>em<\/em>/);
  assert.match(html, /<code>code<\/code>/);
  assert.match(html, /<ul>\s*<li>one<\/li>/);
  assert.doesNotMatch(html, /<a\b|<img\b|<table\b/);
  assert.match(html, /link alt text \[\[node\]\]/);
  assertInert(html, "description");
});
