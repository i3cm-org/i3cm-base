// The operator page: the module console in operator mode (registry and installation). No sign-in of a
// tenant, no module templates or module code: the operator secret is seen only by this page's code.
import "./vendor/fluentui-web-components-3.2.1/web-components-all.min.js";
import { setTheme } from "./vendor/fluentui-web-components-3.2.1/web-components-all.min.js";
import { createLightTheme, createDarkTheme } from "./vendor/fluentui-tokens-1.0.0-alpha.24/lib/index.js";
import "./components/module-console.js";
import { apiPath } from "./lib/i3cm-ui.js";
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
const c = document.querySelector("base-module-console");
Object.assign(c, { operatorApi, t: T });
c.render();
