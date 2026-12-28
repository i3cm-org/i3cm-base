// The operator page: the module console in operator mode (registry and installation). No sign-in of a
// tenant, no module templates or module code. It refuses to run inside a frame or when opened by
// another window, so code of the frame cannot script it; a browser extension or other code that
// runs in every page of the origin is beyond what a page can guard against.
// Opened inside a frame or by another window (module code of the frame shares this origin and could
// script such a page): refuse before the console is mounted. The server also sends frame-ancestors 'none'.
if (window.top !== window || window.opener) {
  document.body.textContent = "Open this page directly in its own tab, not from another page or inside a frame.";
  throw new Error("operator page: opened inside a frame or by another window");
}
import "./vendor/fluentui-web-components-3.2.1/web-components-all.min.js";
import { setTheme } from "./vendor/fluentui-web-components-3.2.1/web-components-all.min.js";
import { createLightTheme, createDarkTheme } from "./vendor/fluentui-tokens-1.0.0-alpha.24/lib/index.js";
import "./components/module-console.js";
import { apiPath } from "./lib/api-path.js";
import { CONSOLE_DE } from "./lib/texts-de.js";

const lang = (navigator.language || "en").toLowerCase().startsWith("de") ? "de" : "en";
const T = (en) => (lang === "de" && CONSOLE_DE[en]) || en;
document.documentElement.lang = lang;
let config = { apiBase: "", appName: "i3cm" };
try { config = { ...config, ...(await (await fetch("config.json", { cache: "no-cache" })).json()) }; } catch {}
// the brand ramp as the frame derives it from config.brandColor (10 darkest .. 160 lightest, colour at 80)
const hex = (c) => [1, 3, 5].map((i) => parseInt(c.slice(i, i + 2), 16));
const mix = (a, b, t) => "#" + a.map((x, i) => Math.round(x + (b[i] - x) * t).toString(16).padStart(2, "0")).join("");
const base = hex(/^#[0-9a-f]{6}$/i.test(config.brandColor ?? "") ? config.brandColor : "#0f6cbd");
const brand = {};
for (let k = 10; k <= 160; k += 10) { const t = (k - 80) / 80; brand[k] = t < 0 ? mix(base, [0, 0, 0], -t * 0.8) : mix(base, [255, 255, 255], t * 0.9); }
setTheme(matchMedia("(prefers-color-scheme: dark)").matches ? createDarkTheme(brand) : createLightTheme(brand));
document.querySelectorAll(".app-name").forEach((e) => (e.textContent = config.appName));
document.querySelector("#title").textContent = T("Operator");
document.title = `${config.appName} · ${T("Operator")}`;

/** The operator surface: no cookie, no tenant token; the console adds the operator secret. */
const operatorApi = (path, opts = {}) => fetch(config.apiBase + apiPath(path), { ...opts, credentials: "omit", headers: { "Accept-Language": lang, ...(opts.headers || {}) } });
// mounted only now, with its texts and fetch in place: nothing typed is lost to a later re-render
const c = document.createElement("base-module-console");
c.setAttribute("mode", "operator");
Object.assign(c, { operatorApi, t: T });
document.querySelector("main").append(c);
// the server's features (no secret needed) decide whether the console shows withdrawals and the
// sync view; read after mounting, for at most 10 seconds (the console asks again before an
// installation while they are unknown, and installs after the plain question when it cannot read them)
operatorApi("/v1/version", globalThis.AbortSignal?.timeout ? { signal: AbortSignal.timeout(10000) } : {})
  .then((r) => (r.ok ? r.json() : null))
  // no render here: it would empty a secret being typed; the next render shows what they enable
  .then((v) => { if (c.features == null && Array.isArray(v?.features)) c.features = v.features; }, () => {});
