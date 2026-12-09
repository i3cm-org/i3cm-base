// The frame of the i3cm UI: sign-in, tree, detail pane, module templates and module code.
// Loaded as a file (no inline script), so that the page runs under script-src 'self'.
import "./vendor/fluentui-web-components-3.2.1/web-components-all.min.js";
import { setTheme } from "./vendor/fluentui-web-components-3.2.1/web-components-all.min.js";
import { createLightTheme, createDarkTheme } from "./vendor/fluentui-tokens-1.0.0-alpha.24/lib/index.js";
// frame components for tool pages; modules use them from their templates (no module code)
import "./components/code-editor.js";
import "./components/diagram.js";
import "./components/issue-list.js";
import "./components/source-workbench.js";
// frame components for people: module console
import "./components/module-console.js";
import "./components/version-history.js";
import "./components/object-form.js";
import "./components/action-result.js";
// the search field of the header and its hits
import "./components/search.js";
import { focusesSearch, searchHref, searchFromHash, showSearchIn } from "./lib/search.js";
import { answerOf, writtenOf, refreshPlan, matchEntries, unknownWrite } from "./lib/action-result.js";
import { splitOp, fillParams } from "./lib/actions.js";
import { el, ApiError, wire, translator, apiPath, inviteFromHash, fileActions, toolPageTitle } from "./lib/i3cm-ui.js";
import { CONSOLE_DE } from "./lib/texts-de.js";
import { renderMarkdown, splitFrontMatter } from "./lib/markdown.js";
import { shownValues, moduleText, confirmText, hasDetails } from "./lib/templates.js";

const PAGE = 50;
const $ = (s) => document.querySelector(s);

// ---- language of the frame ------------------------------------------------------------------
// The frame speaks the browser's language when it has texts for it (German), otherwise English,
// and asks the API for hints in the same language: one language on a page.
const uiLang = (navigator.language || "en").toLowerCase().startsWith("de") ? "de" : "en";
const UI_DE = {
  ...CONSOLE_DE,
  "The workspace is being brought to the installed version; retrying…": "Der Arbeitsbereich wird auf die installierte Version gebracht; neuer Versuch…",
  "Token": "Token", "Sign in": "Anmelden", "Sign out": "Abmelden", "Dark": "Dunkel", "Light": "Hell", "Devices": "Geräte",
  "Light or dark": "Hell oder dunkel", "Devices and sign-in links": "Geräte und Anmeldelinks",
  "Select an entry in the tree.": "Wähle einen Eintrag im Baum.",
  "People sign in by opening the invitation link they were sent. A token": "Personen melden sich an, indem sie den Einladungslink öffnen, den sie bekommen haben. Ein Token",
  "can be pasted here instead; it is kept for this page only.": "kann stattdessen hier eingefügt werden; es gilt nur für diese Seite.",
  "The token was not accepted.": "Das Token wurde nicht angenommen.",
  "Load more": "Mehr laden", "List": "Liste", "No entries.": "Keine Einträge.", "Download as XLSX": "Als XLSX herunterladen",
  "Download as CSV": "Als CSV herunterladen", "Previous": "Zurück", "Next": "Weiter", "Preview": "Vorschau", "Details": "Details",
  "Attribute": "Attribut", "Value": "Wert", "Contents": "Inhalt", "Index": "Index", "Files": "Dateien", "Front matter": "Front Matter", "Not found:": "Nicht gefunden:", "This link is not opened here.": "Dieser Link wird hier nicht geöffnet.",
  "Markdown source": "Markdown-Quelle", "This node has no files.": "Dieser Knoten hat keine Dateien.", "Download": "Herunterladen",
  "No preview for this type.": "Keine Vorschau für diesen Typ.",
  "This browser is signed in already. Switch it to the invited account?": "Dieser Browser ist schon angemeldet. Zum eingeladenen Konto wechseln?",
  "Versions": "Versionen", "Time": "Zeit", "Account": "Konto", "current": "aktuell", "Show": "Zeigen", "Changes": "Änderungen", "{n} versions": "{n} Versionen",
  "Compare A with B": "A mit B vergleichen", "only changes": "nur Änderungen", "No versions.": "Keine Versionen.", "State at version {v}": "Stand zu Version {v}",
  "deleted": "gelöscht", "Type": "Typ", "type": "Typ", "Version {a} → {b}": "Version {a} → {b}", "{added} added, {removed} removed, {changed} changed": "{added} hinzugefügt, {removed} entfernt, {changed} geändert",
  "Version {v}": "Version {v}", "added": "hinzugefügt", "removed": "entfernt", "changed": "geändert", "same": "gleich", "own": "eigen", "implied": "mitgebracht", "Side A, version {v}": "Seite A, Version {v}", "Side B, version {v}": "Seite B, Version {v}",
  "Changed": "Geändert", "created": "angelegt", "deleted or restored": "gelöscht oder wiederhergestellt", "frozen": "eingefroren", "Show version {v}": "Version {v} zeigen", "(selected)": "(ausgewählt)", "This page is not available.": "Diese Seite ist nicht verfügbar.", "attributes": "Attribute", "types": "Typen", "content": "Inhalt", "texts": "Texte", "references": "Referenzen", "not visible to you": "für Sie nicht sichtbar", "No differences.": "Keine Unterschiede.",
  "Edit": "Bearbeiten", "The form is still loading.": "Das Formular lädt noch.", "Someone else saved this object meanwhile. Correct the marked fields, then save again to merge.": "Jemand anderes hat dieses Objekt inzwischen gespeichert. Korrigiere die markierten Felder und speichere erneut, um zusammenzuführen.", "implied, read only": "mitgebracht, nur lesbar", "Format": "Format", "one JSON value per line": "ein JSON-Wert je Zeile",
  "too large to show here": "zu groß, um es hier zu zeigen", "The answer cannot be saved as a file.": "Die Antwort lässt sich nicht als Datei speichern.", "The browser did not offer the file for saving.": "Der Browser hat die Datei nicht zum Speichern angeboten.", "text": "Text", "file": "Datei", "Open": "Öffnen", "Done.": "Erledigt.", "Downloading": "Wird heruntergeladen",
  "Enter true or false.": "Gib true oder false ein.", "The number is too large for this form.": "Die Zahl ist für dieses Formular zu groß.", "Conflicts": "Konflikte",
  "Someone else saved this object meanwhile, and its current state cannot be read.": "Jemand anderes hat dieses Objekt inzwischen gespeichert, und sein aktueller Stand ist nicht lesbar.",
  "Only the first {n} targets are shown and kept.": "Nur die ersten {n} Ziele werden gezeigt und behalten.", "New object": "Neues Objekt", "New…": "Neu…", "Create an object": "Ein Objekt anlegen", "Open the new object": "Das neue Objekt öffnen", "Start": "Beginnen",
  "New {types}": "Neu: {types}", "Version {v} as read": "Gelesen in Version {v}", "Create": "Anlegen", "Save": "Speichern", "Check": "Prüfen",
  "Lock while editing": "Beim Bearbeiten sperren", "Release lock": "Sperre freigeben", "Nothing changed.": "Nichts geändert.",
  "The check passed: saving would succeed now.": "Die Prüfung ist bestanden: Speichern würde jetzt gelingen.", "Created.": "Angelegt.", "Saved.": "Gespeichert.",
  "Locked for you until {time}.": "Für dich gesperrt bis {time}.",
  "Being edited in an online office until {time} (attributes stay writable).": "Wird bis {time} in einem Online-Office bearbeitet (Attribute bleiben schreibbar).",
  "Locked by someone else until {time}.": "Von jemand anderem gesperrt bis {time}.",
  "The lock was not presented or has expired. Lock again and save.": "Die Sperre wurde nicht mitgeschickt oder ist abgelaufen. Sperre erneut und speichere.",
  "Someone else holds a lock on this object until {time}. Saving is possible after that.": "Jemand anderes hält bis {time} eine Sperre auf diesem Objekt. Danach kann gespeichert werden.",
  "Someone else saved this object meanwhile (now version {v}).": "Jemand anderes hat dieses Objekt inzwischen gespeichert (jetzt Version {v}).",
  "Their changes are in the form; your changes are kept. Check and save again.": "Deren Änderungen sind im Formular, deine bleiben erhalten. Prüfe und speichere erneut.",
  "Changed by them": "Von ihnen geändert", "Both changed these fields; decide which value counts:": "Beide haben diese Felder geändert; entscheide, welcher Wert gilt:",
  "Field": "Feld", "Theirs": "Deren", "Yours": "Deiner", "Take theirs": "Deren übernehmen", "Keep mine": "Meinen behalten", "required": "Pflicht",
  "one value per line": "ein Wert je Zeile", "currency": "Währung", "object id": "Objekt-Kennung", "filter loaded entries": "geladene Einträge filtern",
  "Remove {name}": "{name} entfernen", "Add": "Hinzufügen", "Done": "Fertig", "Change…": "Ändern…", "Choose…": "Auswählen…",
  "Enter an amount like 12.50.": "Gib einen Betrag wie 12.50 ein.", "Enter a currency code like EUR.": "Gib einen Währungscode wie EUR ein.",
  "Enter a whole number.": "Gib eine ganze Zahl ein.", "Enter a number.": "Gib eine Zahl ein.", "Enter a date and time.": "Gib Datum und Uhrzeit ein.", "Enter valid JSON.": "Gib gültiges JSON ein.",
  "Action": "Aktion", "Reach": "Reichweite", "Transaction": "Transaktion",
  "Name": "Name", "Signed in": "Angemeldet", "Last used": "Zuletzt genutzt", "Expires": "Läuft ab", "Revoke": "Widerrufen",
  "Add a device": "Gerät hinzufügen", "Open the link once on the other device. It is valid for 72 hours.": "Öffne den Link einmal auf dem anderen Gerät. Er gilt 72 Stunden.",
  "Create a sign-in link": "Anmeldelink erstellen", "Open invitations": "Offene Einladungen", "until": "bis", "device": "Gerät",
  " (this browser)": " (dieser Browser)",
  "Agents": "Agenten", "Invite an agent": "Agent einladen", "Your agents": "Deine Agenten", "Label": "Bezeichnung", "Mode": "Modus",
  "own rights": "eigene Rechte", "read only": "nur lesend", "Invite": "Einladen", "Renew": "Verlängern",
  "Token until": "Token bis", "holds more than you now": "hat mehr als du jetzt",
  "Give the agent this secret once; it is shown only now and valid for 60 minutes:": "Gib dem Agenten dieses Geheimnis einmal; es wird nur jetzt gezeigt und gilt 60 Minuten:",
  "The agent gets a copy of your rights as they are now, never administration or the right to grant.": "Der Agent bekommt eine Kopie deiner jetzigen Rechte, nie Verwaltung oder das Recht, Rechte zu vergeben.",
  "Drones": "Drohnen", "Drones and workers": "Drohnen und Worker", "Workers": "Worker", "State": "Zustand", "Last contact": "Letzter Kontakt",
  "Locks": "Sperren", "Queue": "Warteschlange", "Errors": "Fehler", "Profiles": "Profile", "Configuration": "Konfiguration",
  "active": "aktiv", "idle": "ruhend", "deactivated": "abgeschaltet", "Switch off": "Abschalten", "Switch on": "Einschalten",
  "New token": "Neues Token", "Switch off this drone? Its token stops working at once.": "Diese Drohne abschalten? Ihr Token wirkt sofort nicht mehr.",
  "Issue a new token? The old one stops working at once.": "Ein neues Token ausstellen? Das alte wirkt sofort nicht mehr.",
  "The new token is shown only now:": "Das neue Token wird nur jetzt angezeigt:", "Used by": "Genutzt von", "installed": "installiert",
  "not installed": "nicht installiert", "Settings": "Einstellungen", "Version": "Version", "Signature": "Signatur", "signed": "signiert", "signed, not trusted": "signiert, nicht vertraut", "unsigned": "unsigniert", "not loaded": "nicht geladen", "No drones.": "Keine Drohnen.", "No workers.": "Keine Worker.", "more than": "mehr als",
  "Search…": "Suchen…", "Search objects": "Objekte durchsuchen", "Search results": "Suchergebnisse", "Search results for “{q}”": "Suchergebnisse für „{q}“",
  "Enter a word to search.": "Gib ein Wort ein, um zu suchen.", "Searching…": "Suche läuft…", "More results": "Weitere Ergebnisse",
  "No results for “{q}”.": "Keine Ergebnisse für „{q}“.", "1 result": "1 Ergebnis", "{n} results": "{n} Ergebnisse", "More than {n} results": "Mehr als {n} Ergebnisse",
  "The search index is still being built ({p} %); results may be missing.": "Der Suchindex wird noch aufgebaut ({p} %); Ergebnisse können fehlen.",
  "The search index is being rebuilt; some objects may be missing or out of date.": "Der Suchindex wird neu aufgebaut; manche Objekte können fehlen oder veraltet sein.",
  "The types searched have no default view, so their objects are not found.": "Die durchsuchten Typen haben keine Standardansicht, daher werden ihre Objekte nicht gefunden.",
  "A language setting of the search is not available; another stands in, so some word forms may not be found.": "Eine Spracheinstellung der Suche ist nicht verfügbar; eine andere springt ein, daher werden manche Wortformen eventuell nicht gefunden.",
  "A language setting of the search is not known to the database and was left out.": "Eine Spracheinstellung der Suche ist der Datenbank unbekannt und wurde weggelassen.",
  "Note from the search: {id}": "Hinweis der Suche: {id}",
  "Search results for “{q}” in all types": "Suchergebnisse für „{q}“ in allen Typen", "Only types that have a default view are searched.": "Durchsucht werden nur Typen mit einer Standardansicht.",
  "Search all types": "Alle Typen durchsuchen", "The search is not available right now. Try again later.": "Die Suche ist gerade nicht verfügbar. Versuche es später erneut.",
  "Sign in again to search.": "Melde dich erneut an, um zu suchen.", "You may not search here.": "Du darfst hier nicht suchen.", "The search failed.": "Die Suche ist fehlgeschlagen.",
};
/** A text of the frame in its language (English is the key). */
const T = (en) => (uiLang === "de" && UI_DE[en]) || en;
// static texts of the page (elements marked data-t)
for (const e of document.querySelectorAll("[data-t]")) e.textContent = T(e.dataset.t || e.textContent.trim());
for (const e of document.querySelectorAll("[data-t-title]")) e.title = T(e.title);
document.documentElement.lang = uiLang;
// ---- configuration and theme --------------------------------------------------------------
let config = { apiBase: "", appName: "i3cm", brandColor: "#0f6cbd" };
try { config = { ...config, ...(await (await fetch("config.json", { cache: "no-cache" })).json()) }; } catch {}

function hex(c) { return [1, 3, 5].map((i) => parseInt(c.slice(i, i + 2), 16)); }
function mix(a, b, t) { return "#" + a.map((x, i) => Math.round(x + (b[i] - x) * t).toString(16).padStart(2, "0")).join(""); }
/** Brand ramp 10 (darkest) .. 160 (lightest) around the configured colour at 80. */
function brandRamp(color) {
  const c = hex(color), ramp = {};
  for (let k = 10; k <= 160; k += 10) {
    const t = (k - 80) / 80;
    ramp[k] = t < 0 ? mix(c, [0, 0, 0], -t * 0.8) : mix(c, [255, 255, 255], t * 0.9);
  }
  return ramp;
}
const brand = brandRamp(/^#[0-9a-f]{6}$/i.test(config.brandColor) ? config.brandColor : "#0f6cbd");
const store = (k, v) => { try { v === undefined ? sessionStorage.removeItem(k) : sessionStorage.setItem(k, v); } catch {} };
const load = (k) => { try { return sessionStorage.getItem(k); } catch { return null; } };
/** Module components the frame gave its properties (for theme changes). */
const wired = new Set();
let dark = load("dark") ? load("dark") === "1" : matchMedia("(prefers-color-scheme: dark)").matches;
function applyTheme() {
  setTheme(dark ? createDarkTheme(brand) : createLightTheme(brand));
  document.documentElement.style.colorScheme = dark ? "dark" : "light";
  $("#theme-toggle").textContent = dark ? T("Light") : T("Dark");
  // module components follow the theme
  for (const e of wired) e.theme = dark ? "dark" : "light";
  document.dispatchEvent(new CustomEvent("i3cm-theme", { detail: { theme: dark ? "dark" : "light" } }));
}
applyTheme();
document.querySelectorAll(".app-name").forEach((e) => (e.textContent = config.appName));
document.title = config.appName;

// ---- API ---------------------------------------------------------------------------------
// People sign in through an invitation: the device token is an HTTP-only cookie the frame never
// sees. A pasted token (operators, tests) is kept in memory only, for this page.
let token = null;
const authHeaders = () => ({ "X-I3cm-Request": "1", ...(token ? { Authorization: `Bearer ${token}` } : {}) });
// A tenant still brought to the installed module versions after a deploy answers 503 with
// Retry-After: the call is repeated after that time, for at most a minute (a body that is a
// stream cannot be sent twice and is not repeated).
const RETRY_BUDGET_MS = 60000;
// While calls wait for such a retry, a notice says so (shown as long as one call waits).
let syncingWaits = 0;
function syncingNotice(d) {
  syncingWaits = Math.max(0, syncingWaits + d);
  const n = document.getElementById("syncing");
  if (n) n.hidden = syncingWaits === 0;
}
async function api(path, opts = {}) {
  // only paths of the API: nothing goes to another host
  const url = config.apiBase + apiPath(path);
  const init = () => ({ credentials: "same-origin", ...opts, headers: { ...authHeaders(), "Accept-Language": uiLang, ...(opts.headers || {}) } });
  const started = Date.now();
  let r = await fetch(url, init());
  while (r.status === 503 && !(typeof ReadableStream !== "undefined" && opts.body instanceof ReadableStream)) {
    const raw = parseInt(r.headers.get("Retry-After") || "", 10);
    if (!(raw > 0)) break;
    const secs = Math.min(30, raw);
    if (Date.now() - started + secs * 1000 > RETRY_BUDGET_MS) break;
    syncingNotice(+1);
    try {
      await new Promise((ok) => setTimeout(ok, secs * 1000));
      r = await fetch(url, init());
    } finally {
      syncingNotice(-1);
    }
  }
  if (r.status === 401) { resetSession(); throw new ApiError(401, { error_id: "auth.not_signed_in", description: "not signed in" }); }
  // errors carry status, error_id, description, hint and params (module code: instanceof ApiError)
  if (!r.ok) throw await ApiError.from(r);
  return r;
}
const q = (o) => new URLSearchParams(o).toString();
const children = (a, node, offset) => api(`/v1/aspects/${encodeURIComponent(a)}/children?${q({ node, offset, limit: PAGE })}`).then((r) => r.json());
const nodeDetail = (a, node) => api(`/v1/aspects/${encodeURIComponent(a)}/node?${q({ node })}`).then((r) => r.json());
const nodeIndex = (a, node, name) => api(`/v1/aspects/${encodeURIComponent(a)}/index?${q(name ? { node, name } : { node })}`).then((r) => r.text());
const fileOf = (a, node, name) => api(`/v1/aspects/${encodeURIComponent(a)}/file?${q({ node, name })}`);

// ---- sign in ----------------------------------------------------------------------------
function show(id) { for (const s of ["#loading", "#login", "#app"]) $(s).hidden = s !== id; }
/** Sign out: the server removes the cookie and revokes the device where it may. */
async function signOut() {
  let note = "";
  try {
    const r = await fetch(config.apiBase + "/v1/session/signout", { method: "POST", credentials: "same-origin", headers: authHeaders() });
    const v = await r.json().catch(() => ({}));
    if (!r.ok) note = `Signed out in this browser, but the device could not be revoked (${v.error_id || r.status}); revoke it under Devices from another device.`;
    else if (v.revoked === false && v.reason) note = `Signed out in this browser. The device stays valid (${v.reason}): ${v.hint || ""}`;
  } catch {}
  resetSession();
  $("#login-error").textContent = note;
}
function resetSession() {
  token = null; store("token");
  // nothing of the previous session stays: catalog, module code state, templates, load errors
  catalogPromise = null; loadedModules.clear(); wired.clear(); moduleTexts.clear(); moduleInfo = new Map(); moduleI18n = new Map(); lastAction = null; treeAfterChange.clear(); clearTimeout(treeTimer);
  $("#module-templates").replaceChildren(); $("#module-errors").replaceChildren(); $("#module-errors").hidden = true;
  // nor the open node, the tool page buttons and the open page
  current = null; $("#search").value = ""; searchResults?.abort(); $("#new").hidden = true; $("#pages").replaceChildren(); $("#page").replaceChildren(); $("#drones").hidden = true; $("#modules").hidden = true; $("#agents").hidden = true;
  show("#login");
}
$("#login form").addEventListener("submit", async (ev) => {
  ev.preventDefault();
  token = $("#token").value.trim();
  $("#login-error").textContent = "";
  try { await start(); }
  catch (e) { $("#login-error").textContent = e.error_id === "auth.not_signed_in" ? T("The token was not accepted.") : e.message; }
});
$("#logout").addEventListener("click", () => signOut());
$("#theme-toggle").addEventListener("click", () => { dark = !dark; store("dark", dark ? "1" : "0"); applyTheme(); });

// ---- tree --------------------------------------------------------------------------------
/** Entry data of every tree item, so a click or a link can find it again. */
const info = new WeakMap();

function treeItem(aspect, entry, parentName) {
  // plain text as label: the tree only reacts to clicks whose target is the tree item itself
  const item = el("fluent-tree-item", {}, entry.displayName, entry.count != null ? el("span", { slot: "aside", class: "count" }, entry.count) : null);
  info.set(item, { aspect, entry, parentName });
  if (!entry.file) {
    item.append(el("fluent-tree-item", { slot: "item", class: "placeholder" }, "Loading…"));
    item.addEventListener("toggle", (ev) => { if (ev.target === item && item.expanded) expand(item); });
  }
  return item;
}

/** The tree items whose children are loaded (and not being loaded): what an operation may have changed below them. */
function loadedItems(aspect, entry) {
  const out = [];
  for (const item of $("#tree").querySelectorAll("fluent-tree-item")) {
    const i = info.get(item);
    if (!i || i.more || !i.loaded) continue;
    const childIds = [...item.children].map((c) => info.get(c)?.entry?.id).filter(Boolean);
    // the entry of the node the operation ran on (also when it was opened from elsewhere)
    const mine = i.entry === entry || (i.aspect === aspect && entry.node && i.entry.node === entry.node);
    const parent = item.parentElement?.localName === "fluent-tree-item" ? item.parentElement : null;
    out.push({ key: item, id: i.entry.id ?? null, childIds, current: !!mine, parentKey: parent });
  }
  return out;
}
const entryKey = (e) => (e.id ? `id:${String(e.id).toLowerCase()}` : `n:${e.node ?? e.name ?? e.displayName}`);
/**
 * Read the children of a tree item again, as many pages as were loaded, and match them with the
 * items there: labels and counts are updated in place (the entries keep their identity, so
 * expanded children, the selection and the node shown stay), new entries are added, entries gone
 * are removed (not the one shown) and the order follows the server. An item still loading is
 * marked and matched once more when its load is done.
 */
async function refreshItem(item) {
  const i = info.get(item);
  if (!i || i.more || !i.loaded) return;
  if (i.busy) { i.dirty = true; return; }
  i.busy = (i.busy ?? 0) + 1; i.dirty = false;
  try {
    const page = [];
    let last = [];
    for (let off = 0; off < Math.max(PAGE, i.loadedTo ?? 0); off += PAGE) {
      last = await children(i.aspect, i.entry.node, off);
      page.push(...last);
      if (last.length < PAGE) break;
    }
    if (!item.isConnected) return;
    const kids = [...item.children].filter((c) => info.get(c)?.entry);
    const byKey = new Map(kids.map((c) => [entryKey(info.get(c).entry), c]));
    const fresh = new Map(page.map((e) => [entryKey(e), e]));
    // an entry gone is removed, unless the node shown is it or lies below it
    const shown = current?.entry;
    const holdsShown = (c) => !!shown && [c, ...c.querySelectorAll("fluent-tree-item")].some((x) => info.get(x)?.entry === shown);
    const keys = page.map(entryKey), listed = new Set(keys);
    const m = matchEntries([...byKey.keys()], keys, new Set([...byKey].filter(([k, c]) => !listed.has(k) && holdsShown(c)).map(([k]) => k)));
    for (const k of m.remove) byKey.get(k).remove();
    item.querySelectorAll(":scope > .placeholder").forEach((x) => x.remove());
    const more = item.querySelector(":scope > .more");
    let prev = null;
    for (const k of m.order) {
      const e = fresh.get(k);
      let c = byKey.get(k);
      if (c) {
        Object.assign(info.get(c).entry, e);
        const text = [...c.childNodes].find((n) => n.nodeType === 3);
        if (text && text.data !== e.displayName) text.data = e.displayName;
        const count = c.querySelector(":scope > .count");
        if (e.count != null) { if (!count) c.append(el("span", { slot: "aside", class: "count" }, e.count)); else if (count.textContent !== String(e.count)) count.textContent = e.count; }
        else count?.remove();
      } else c = Object.assign(treeItem(i.aspect, e, i.entry.name), { slot: "item" });
      // in the server's order; an item is moved only when it is not in place already
      const at = prev ? prev.nextElementSibling : item.querySelector(":scope > fluent-tree-item");
      if (at !== c) item.insertBefore(c, at ?? more);
      prev = c;
    }
    i.loadedTo = page.length;
    // a list that ends now has no "Load more"; one that grew past a page gets one
    if (last.length < PAGE) more?.remove();
    else if (more) more.textContent = `Load more (${i.loadedTo} shown)…`;
    else item.append(moreItem(item));
    if (!item.querySelector(":scope > fluent-tree-item")) item.append(el("fluent-tree-item", { slot: "item", class: "placeholder empty" }, "(empty)"));
  } catch { /* the tree stays as it was */ }
  finally { i.busy--; if (!i.busy && i.dirty) refreshItem(item); }
}

/** "Load more" under a tree item: reads the next page from what is loaded at the time of the click. */
function moreItem(item) {
  const i = info.get(item);
  const more = el("fluent-tree-item", { slot: "item", class: "more" }, `Load more (${i.loadedTo} shown)…`);
  // not while the item loads or is matched: the offset is only known after that
  more.addEventListener("click", (ev) => { ev.stopPropagation(); if (i.busy) return; more.textContent = "Loading…"; expand(item, i.loadedTo); });
  info.set(more, { more: true });
  return more;
}

async function expand(item, offset = 0) {
  const i = info.get(item);
  if (i.loaded && offset === 0) return;
  i.loaded = true;
  i.busy = (i.busy ?? 0) + 1;
  try {
    const page = await children(i.aspect, i.entry.node, offset);
    item.querySelectorAll(":scope > .placeholder, :scope > .more").forEach((x) => x.remove());
    // an entry already shown (the list moved meanwhile) is not added twice
    const shownKeys = new Set([...item.children].map((c) => info.get(c)?.entry).filter(Boolean).map(entryKey));
    for (const c of page) if (!shownKeys.has(entryKey(c))) item.append(Object.assign(treeItem(i.aspect, c, i.entry.name), { slot: "item" }));
    i.loadedTo = Math.max(i.loadedTo ?? 0, offset + page.length);
    if (page.length === PAGE) item.append(moreItem(item));
    if (offset === 0 && page.length === 0) {
      item.querySelectorAll(":scope > .placeholder").forEach((x) => x.remove());
      item.append(el("fluent-tree-item", { slot: "item", class: "placeholder empty" }, "(empty)"));
    }
  } catch (e) {
    i.loaded = false;
    item.querySelectorAll(":scope > .placeholder").forEach((x) => (x.textContent = `Error: ${e.message}`));
  } finally { i.busy--; if (!i.busy && i.dirty && i.loaded) refreshItem(item); }
}

$("#tree").addEventListener("change", (ev) => {
  const item = ev.target.closest?.("fluent-tree-item");
  if (!item?.selected) return;
  const i = info.get(item);
  if (!i || i.more || !i.entry) return;
  select(i.aspect, i.entry, i.parentName);
});

// ---- frame web components (modules rely on them) ------------------------------------------
const ICONS = {
  node: '<svg width="20" height="20" viewBox="0 0 20 20" fill="currentColor"><path d="M2 5.5A1.5 1.5 0 0 1 3.5 4h4l1.5 1.5h7.5A1.5 1.5 0 0 1 18 7v7.5a1.5 1.5 0 0 1-1.5 1.5h-13A1.5 1.5 0 0 1 2 14.5z"/></svg>',
  object: '<svg width="20" height="20" viewBox="0 0 20 20" fill="currentColor"><path d="M4 3.5A1.5 1.5 0 0 1 5.5 2h9A1.5 1.5 0 0 1 16 3.5v13a1.5 1.5 0 0 1-1.5 1.5h-9A1.5 1.5 0 0 1 4 16.5zM7 6h6v1H7zm0 3h6v1H7zm0 3h4v1H7z"/></svg>',
  file: '<svg width="20" height="20" viewBox="0 0 20 20" fill="currentColor"><path d="M5 2h6l4 4v10.5A1.5 1.5 0 0 1 13.5 18h-8A1.5 1.5 0 0 1 4 16.5v-13A1.5 1.5 0 0 1 5.5 2zm6 1v3h3z"/></svg>',
};

/**
 * <base-list-view>: items with icon, display name and a secondary line; paged with T("Load more"),
 * selectable with mouse and keyboard; fires `open` with the item.
 * Set `source = async (offset, limit) => items` (item: {displayName, secondary?, badge?, icon?}).
 */
class BaseListView extends HTMLElement {
  pageSize = 50;
  set source(fn) { this._source = fn; this.reload(); }
  async reload() {
    this.items = []; this.replaceChildren(this.ul = el("ul", { class: "lv", role: "listbox", "aria-label": this.getAttribute("label") || T("List") }), this.foot = el("div", { class: "lv-foot" }));
    this.ul.addEventListener("keydown", (ev) => this.key(ev));
    await this.more();
  }
  async more() {
    this.foot.replaceChildren(el("fluent-spinner", { size: "tiny" }));
    let page;
    try { page = await this._source(this.items.length, this.pageSize); }
    catch (e) { this.foot.replaceChildren(errorView(e, "span")); return; }
    for (const it of page) {
      const li = el("li", { role: "option", tabindex: this.items.length ? "-1" : "0", "aria-selected": "false" },
        el("span", { class: "icon" }), el("span", { class: "primary" }, it.displayName),
        it.badge != null ? el("span", { class: "badge" }, it.badge) : null, el("span", { class: "secondary" }, it.secondary || ""));
      li.querySelector(".icon").innerHTML = ICONS[it.icon] || ICONS.object;
      li.addEventListener("click", () => this.choose(li, it, true));
      li._item = it;
      this.items.push(it); this.ul.append(li);
    }
    this.foot.replaceChildren(
      this.items.length ? el("span", { class: "gv-info" }, `${this.items.length} shown`) : el("span", { class: "empty" }, T("No entries.")),
      page.length === this.pageSize ? el("fluent-button", { size: "small", onclick: () => this.more() }, T("Load more")) : "");
  }
  choose(li, it, open) {
    this.ul.querySelectorAll("li").forEach((x) => { x.setAttribute("aria-selected", x === li ? "true" : "false"); x.tabIndex = x === li ? 0 : -1; });
    li.focus();
    if (open) this.dispatchEvent(new CustomEvent("open", { detail: it }));
  }
  key(ev) {
    const lis = [...this.ul.children], i = lis.indexOf(document.activeElement);
    const go = (j) => { ev.preventDefault(); if (lis[j]) this.choose(lis[j], lis[j]._item, false); };
    if (ev.key === "ArrowDown") go(i + 1); else if (ev.key === "ArrowUp") go(i - 1);
    else if (ev.key === "Home") go(0); else if (ev.key === "End") go(lis.length - 1);
    else if (ev.key === "Enter" && i >= 0) this.choose(lis[i], lis[i]._item, true);
  }
}
customElements.define("base-list-view", BaseListView);

/**
 * <base-grid-view>: columns, paging and sorting done by the server; fires `open` with a row.
 * Always offers "Download as XLSX / CSV" for all rows (exported by the server, not the client).
 * Set `columns`, then `source = async ({offset, limit, sort, desc}) => ({rows, total})` and
 * `exporter = async (format) => void`.
 */
class BaseGridView extends HTMLElement {
  pageSize = 25; offset = 0; sort = null; desc = false;
  set source(fn) { this._source = fn; this.offset = 0; this.load(); }
  async load() {
    const bar = el("div", { class: "gv-bar" },
      this.info = el("span", { class: "gv-info" }, "Loading…"), el("span", { class: "spacer" }),
      el("fluent-button", { size: "small", onclick: () => this.export("xlsx") }, T("Download as XLSX")),
      el("fluent-button", { size: "small", onclick: () => this.export("csv") }, T("Download as CSV")));
    const page = el("div", { class: "lv-foot" },
      this.prev = el("fluent-button", { size: "small", onclick: () => { this.offset = Math.max(0, this.offset - this.pageSize); this.fill(); } }, T("Previous")),
      this.next = el("fluent-button", { size: "small", onclick: () => { this.offset += this.pageSize; this.fill(); } }, T("Next")));
    this.replaceChildren(el("div", { class: "gv" }, bar, this.tableBox = el("div"), page));
    await this.fill();
  }
  async fill() {
    let r;
    try { r = await this._source({ offset: this.offset, limit: this.pageSize, sort: this.sort, desc: this.desc }); }
    catch (e) { this.tableBox.replaceChildren(errorView(e)); return; }
    const head = el("tr", {}, this.columns.map((c, i) => el("th", { onclick: () => this.sortBy(i), "aria-sort": this.sort === i ? (this.desc ? "descending" : "ascending") : "none" },
      c, this.sort === i ? el("span", { class: "dir" }, this.desc ? "▼" : "▲") : null)));
    const body = r.rows.map((row) => el("tr", { onclick: () => this.dispatchEvent(new CustomEvent("open", { detail: row })) },
      (row.cells.length ? row.cells : [row.displayName]).map((c) => el("td", {}, fmt(c)))));
    this.tableBox.replaceChildren(r.rows.length ? el("table", {}, el("thead", {}, head), el("tbody", {}, body)) : el("p", { class: "empty" }, T("No entries.")));
    this.info.textContent = r.total ? `${this.offset + 1}–${this.offset + r.rows.length} of ${r.total}` : "0 rows";
    this.prev.disabled = this.offset === 0; this.next.disabled = this.offset + r.rows.length >= r.total;
  }
  sortBy(i) { if (this.sort === i) this.desc = !this.desc; else { this.sort = i; this.desc = false; } this.offset = 0; this.fill(); }
  async export(format) {
    this.info.textContent = `Exporting ${format.toUpperCase()}…`;
    try { await this.exporter(format); } catch (e) { alert(e.message); }
    this.fill();
  }
}
customElements.define("base-grid-view", BaseGridView);

/** The answer area of an operation `op` (`module/op`): texts of its module, downloads, "Open". */
function actionResult(op, call = api) {
  const out = el("base-action-result");
  Object.assign(out, { api: call, t: T, mt: textsOf(splitOp(op)?.[0] ?? ""), save: (blob, name) => (save(blob, name), true) });
  // through the address, so that Back returns here and the link can be kept
  out.addEventListener("open", (ev) => { location.hash = q({ a: "_id", n: `o:${ev.detail}` }); });
  return out;
}
/**
 * <base-action op="tasks/complete" params='{"id": "{id}"}' confirm="…">Done</base-action>: a button in a
 * module snippet that runs an operation of a module (POST /v1/modules/{module}/ops/{op}) without code
 * of its own. `{id}` and `{<attribute key>}` in `params` take values of the shown node (a whole string
 * "{x}" keeps the value's type). Errors of the server are shown next to the button; after success it
 * fires `done` and the frame reloads the node. The server checks everything, as for any order.
 */
class BaseAction extends HTMLElement {
  // properties set before the upgrade (snippets are filled while still detached) are kept
  constructor() { super(); this.context ??= { id: null, attrs: {} }; this.api ??= api; }
  connectedCallback() {
    if (this.btn) return;
    const label = this.textContent.trim() || this.getAttribute("op") || "Run";
    this.textContent = "";
    this.btn = el("fluent-button", { appearance: this.getAttribute("appearance") || "outline", onclick: () => this.run() }, label);
    this.msg = el("span", { class: "action-msg", role: "status" });
    this.out = actionResult(this.getAttribute("op"), this.api);
    this.append(this.btn, this.msg, this.out);
    if (this._pending !== undefined) { this.out.result = this._pending; this._pending = undefined; }
  }
  /** Show an answer of the operation (also after the frame showed the node again). */
  set result(answer) { if (this.out) this.out.result = answer; else this._pending = answer; }
  async run() {
    const name = splitOp(this.getAttribute("op"));
    if (!name) { this.msg.textContent = "op must be module/op"; return; }
    const [module, op] = name;
    // the question in the user's language: data-confirm-label names a text of the module
    const question = confirmText(this.getAttribute("data-confirm-label"), this.getAttribute("confirm"), textsOf(module));
    if (question && !window.confirm(question)) return;
    let params = {};
    try { params = fillParams(JSON.parse(this.getAttribute("params") || "{}"), this.context); }
    catch { this.msg.textContent = "params is not JSON"; return; }
    this.btn.disabled = true; this.msg.textContent = "…"; this.result = null;
    this.dispatchEvent(new CustomEvent("started", { bubbles: true }));
    try {
      const r = await this.api(`/v1/modules/${encodeURIComponent(module)}/ops/${encodeURIComponent(op)}`, { method: "POST", headers: { "Content-Type": "application/json", "Idempotency-Key": globalThis.crypto?.randomUUID?.() ?? `${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}` }, body: JSON.stringify(params) });
      // JSON or text; a success without a body is an empty answer ("Done."), an unreadable body none
      const result = answerOf(await r.text().catch(() => null));
      this.msg.textContent = "";
      this.result = result;
      this.dispatchEvent(new CustomEvent("done", { detail: result, bubbles: true }));
    } catch (e) {
      this.msg.replaceChildren(errorView(e, "span"));
      this.dispatchEvent(new CustomEvent("failed", { detail: e.message, bubbles: true }));
    } finally { this.btn.disabled = false; }
  }
}
customElements.define("base-action", BaseAction);

// ---- module templates: one HTML file per module; code goes into its components (ui/*.js) ---------
const loadedModules = new Set();
/** Active modules with browser code: name -> { ui, i18n } (from GET /v1/modules). */
let moduleInfo = new Map();
/** Texts of every active module the server sends them for: name -> { lang: ftl }. */
let moduleI18n = new Map();
/** Modules the server reports without a template file (GET /v1/modules `template: false`): not asked for. */
let noTemplate = new Set();
async function loadModule(ns) {
  if (loadedModules.has(ns)) return;
  loadedModules.add(ns);
  try {
    if (noTemplate.has(ns)) throw null;
    const r = await fetch(`modules/${encodeURIComponent(ns)}.html`, { cache: "no-cache" });
    if (r.ok) {
      const doc = new DOMParser().parseFromString(await r.text(), "text/html");
      for (const t of doc.querySelectorAll("template[data-aspect][data-type], template[data-page]")) {
        // code belongs in the module's components (ui/*.ts); code inside a snippet is allowed but strongly
        // discouraged, because the snippet is cloned for every object: warn, keep it
        const code = [...t.content.querySelectorAll("script, iframe, object, embed")].length +
          [...t.content.querySelectorAll("*")].filter((x) => [...x.attributes].some((a) => /^on/i.test(a.name) || /^\s*javascript:/i.test(a.value))).length;
        if (code) console.warn(`i3cm: modules/${ns}.html: ${code} element(s) with code in template ${t.dataset.page ?? `${t.dataset.aspect}/${t.dataset.type}`}; put code into a component (ui/*.ts)`);
        $("#module-templates").append(document.importNode(t, true));
      }
    }
  } catch {}
  // browser code: no silent fallback; a module whose code does not load says so
  const info = moduleInfo.get(ns);
  if (info?.ui) {
    try { await import(`./modules/${encodeURIComponent(ns)}/${encodeURIComponent(info.ui)}`); }
    catch (e) { moduleFailed(ns, e); }
  }
}
function moduleFailed(ns, e) {
  console.error(`i3cm: code of module ${ns} did not load`, e);
  $("#module-errors").append(el("div", { class: "error module-error", "data-module": ns }, `The code of module ${ns} did not load: ${e?.message ?? e}. Its views may be incomplete.`));
  $("#module-errors").hidden = false;
}
/** Give module components inside root the frame's properties (api, context, lang, theme, t, catalog). */
let catalogPromise = null;
// a failed read is not kept: the next caller asks again
const catalogOnce = () => (catalogPromise ??= api("/v1/catalog").then((r) => r.json()).catch((e) => { catalogPromise = null; throw e; }));
/** The module of a component tag: the longest active namespace `<ns>-` it starts with. */
const nsOf = (tag) => [...moduleInfo.keys()].filter((ns) => tag.startsWith(`${ns}-`)).sort((a, b) => b.length - a.length)[0] ?? tag.split("-")[0];
/** The translator of a module's texts (cached per module). */
const moduleTexts = new Map();
function textsOf(ns) {
  if (!moduleTexts.has(ns)) moduleTexts.set(ns, translator(moduleI18n.get(ns) ?? {}, navigator.language || "en"));
  return moduleTexts.get(ns);
}
/** An error as shown in the frame: the message and, below it, the next step (`hint`). */
function errorView(e, tag = "div") {
  const hint = e?.hint ?? null;
  return el(tag, { class: "error" }, e?.message ?? String(e), hint ? el("div", { class: "error-hint" }, hint) : null);
}
function wireModules(root, context) {
  const lang = navigator.language || "en";
  const t = textsOf;
  for (const w of [...wired]) if (!w.isConnected) wired.delete(w);
  wire(root, (e) => { wired.add(e); return { api, context, lang, theme: dark ? "dark" : "light", t: t(nsOf(e.localName)), catalog: catalogOnce }; });
}
// a component wrote: show the current state again
document.addEventListener("i3cm-changed", (ev) => {
  if (!$("#page").hidden) return;
  // an open form keeps its edits and its lock: only its own save shows the object again
  const form = formOpen();
  if (form && !form.contains(ev.target) && ev.target !== form) return;
  if (!current) return;
  const { aspect, entry, parentName } = current;
  // the tree too: names and counts of the entries that show the node, and what lies below it;
  // writes in quick succession (a component that saves as one types) read the tree once
  const id = entry.id ?? (entry.node?.startsWith("o:") ? entry.node.slice(2) : null);
  for (const item of refreshPlan(unknownWrite(id), id, loadedItems(aspect, entry)).reload) treeAfterChange.add(item);
  clearTimeout(treeTimer);
  treeTimer = setTimeout(() => { const items = [...treeAfterChange]; treeAfterChange.clear(); items.forEach(refreshItem); }, 300);
  select(aspect, entry, parentName);
});
/** Tree items to read again after components wrote, collected over a short pause. */
const treeAfterChange = new Set();
let treeTimer = null;
/** Fill a module template: `data-attr` takes the attribute values by key (enum values as their texts), `data-field` a field of the node. */
function moduleSummary(aspect, type, detail) {
  // data-aspect names the aspect with or without its namespace ("tasks:mine" or "mine")
  const local = aspect.includes(":") ? aspect.slice(aspect.indexOf(":") + 1) : aspect;
  const t = [...$("#module-templates").querySelectorAll("template")].find((x) => (x.dataset.aspect === aspect || x.dataset.aspect === local) && x.dataset.type === type);
  if (!t) return null;
  const frag = t.content.cloneNode(true);
  const attrs = Object.fromEntries((detail.attributes || []).map((a) => [a.key, a]));
  frag.querySelectorAll("[data-attr]").forEach((e) => (e.textContent = fmt(shownValues(attrs[e.dataset.attr]))));
  // a label of an attribute, or (no such attribute) the module's text <ns>-<aspect>--label-<key>
  const ns = aspect.includes(":") ? aspect.slice(0, aspect.indexOf(":")) : (type || "").split(":")[0];
  const tr = ns ? textsOf(ns) : null;
  frag.querySelectorAll("[data-label]").forEach((e) => {
    const k = e.dataset.label;
    if (attrs[k]?.label) { e.textContent = attrs[k].label; return; }
    const msg = `${ns}-${local}--label-${k}`;
    const text = tr ? tr(msg) : msg;
    if (text !== msg) e.textContent = text;
  });
  frag.querySelectorAll("[data-field]").forEach((e) => (e.textContent = fmt(detail.node?.[e.dataset.field])));
  // actions get the values of the node for their parameters
  const values = Object.fromEntries((detail.attributes || []).map((a) => [a.key, Array.isArray(a.values) && a.values.length <= 1 ? a.values[0] : a.values]));
  frag.querySelectorAll("base-action").forEach((e) => { e.context = { id: detail.node?.id ?? null, attrs: values }; });
  frag.i3cmContext = { id: detail.node?.id ?? null, aspect, type, node: detail.node ?? null, attrs: values };
  return frag;
}

// ---- tool pages: a module template <template data-page="<ns>" data-title="…"> built from frame components ----
function pageTemplates() { return [...$("#module-templates").querySelectorAll("template[data-page]")]; }
function pageButtons() {
  $("#pages").replaceChildren(...pageTemplates().map((t) =>
    el("fluent-button", { appearance: "transparent", onclick: () => showPage(t.dataset.page) }, pageTitle(t))));
}
/** The title of a tool page, from the module's texts when the template names a key. */
function pageTitle(t) { return toolPageTitle(t, textsOf(t.dataset.page)); }
/** Show a tool page; every element of it with an `api` property gets the authenticated fetch.
 *  `<ns>/main` is the module's page as well. From an address (`keep`) the address stays as it was
 *  given while it names this page; a click on a page button sets `#p=<ns>`.
 *  A page that does not exist here (another name than `main`, or no such module page) shows a notice. */
function showPage(key, { keep = false } = {}) {
  const ns = /^[^/]+\/main$/.test(key) ? key.slice(0, -"/main".length) : key;
  const t = pageTemplates().find((x) => x.dataset.page === ns);
  // before sign-in the modules are not loaded yet: the page opens once the frame starts
  if (!t && $("#app").hidden) return;
  current = null;
  const h = `#${q({ p: key })}`;
  if (keep ? new URLSearchParams(location.hash.slice(1)).get("p") !== key : location.hash !== h) history.replaceState(null, "", h);
  const page = $("#page");
  document.querySelector("main").hidden = true;
  page.hidden = false;
  if (!t) return page.replaceChildren(el("p", { class: "error", role: "alert" }, T("This page is not available.")));
  page.replaceChildren(t.content.cloneNode(true));
  // data-label="<key>": a text of the module's .ftl files in the user's language (else the element's own text)
  const tr = textsOf(ns);
  for (const e of page.querySelectorAll("[data-label]")) { const s = moduleText(e.dataset.label, tr); if (s != null) e.textContent = s; }
  for (const e of page.querySelectorAll("*")) if ("api" in e) e.api = api;
  wireModules(page, null);
}
function hidePage() { $("#page").hidden = true; $("#page").replaceChildren(); document.querySelector("main").hidden = false; }

// ---- detail pane with tabs -----------------------------------------------------------------
let tabSeq = 0;
function tabs(list) {
  const tl = $("#tabs"), panels = $("#panels");
  tl.replaceChildren(); panels.replaceChildren();
  list.forEach(([label, render]) => {
    const id = `tab-${++tabSeq}`;
    const panel = el("div", { class: "panel", id: `${id}-panel`, role: "tabpanel", "aria-labelledby": id, hidden: true });
    panel._render = render;
    tl.append(el("fluent-tab", { id }, label));
    panels.append(panel);
  });
  const activate = async (id) => {
    for (const p of panels.children) p.hidden = p.id !== `${id}-panel`;
    const p = document.getElementById(`${id}-panel`);
    if (p && p._render) { const r = p._render; p._render = null; p.append(el("fluent-spinner", { size: "tiny" })); try { const c = await r(); p.replaceChildren(c); } catch (e) { p.replaceChildren(errorView(e)); } }
  };
  tl.onchange = () => activate(tl.activeid);
  activate(tl.firstElementChild?.id);
  requestAnimationFrame(() => (tl.activeid = tl.firstElementChild?.id));
}

function table(columns, rows, cell = (r, c) => r[c]) {
  if (!rows.length) return el("p", { class: "empty" }, T("No entries."));
  return el("table", {}, el("thead", {}, el("tr", {}, columns.map((c) => el("th", {}, c)))),
    el("tbody", {}, rows.map((r) => el("tr", {}, columns.map((c) => el("td", {}, fmt(cell(r, c))))))));
}
function fmt(v) {
  if (v == null) return "";
  if (Array.isArray(v)) return v.map(fmt).join(", ");
  if (typeof v === "object") return v.amount != null && v.currency ? `${v.amount} ${v.currency}` : v.content ?? JSON.stringify(v);
  return String(v);
}

let current = null;
/** The answer of the last operation run from a node's template: { key: node|op|params, answer }. */
let lastAction = null;
async function select(aspect, entry, parentName) {
  if (!$("#page").hidden) hidePage();
  current = { aspect, entry, parentName };
  const h = `#${q({ a: aspect, n: entry.node, ...(entry.file ? { f: entry.name || entry.displayName } : {}) })}`;
  if (location.hash !== h) history.replaceState(null, "", h);
  $("#hint").hidden = true; $("#view").hidden = false;
  $("#title").textContent = entry.displayName || aspect;
  $("#meta").textContent = [entry.type, entry.id, entry.changedAt && new Date(entry.changedAt).toLocaleString(), entry.size != null && `${entry.size} bytes`].filter(Boolean).join(" · ");
  // a file has no template: what the node before showed above the tabs goes
  if (entry.file) { $("#summary").replaceChildren(); return tabs([["Preview", () => preview(aspect, entry.node, entry.name || entry.displayName)]]); }
  let detail;
  // the entry of a view and a folder of an object have no details; everything else asks the server
  try { detail = entry.node && hasDetails(entry.node) ? await nodeDetail(aspect, entry.node) : { attributes: [], tabs: [], files: [] }; }
  catch (e) { detail = { attributes: [], tabs: [], files: [], error: e }; }
  if (current?.entry !== entry) return;
  if (detail.node?.displayName) $("#title").textContent = detail.node.displayName;
  const isObject = !!(detail.node?.id || entry.id);
  // a node the server could not show says so instead of its template (the tabs below may still work)
  const summary = detail.error ? null : moduleSummary(aspect, detail.node?.type ?? entry.type, detail);
  $("#summary").replaceChildren(summary ?? (detail.error ? errorView(detail.error) : ""));
  if (summary) wireModules($("#summary"), summary.i3cmContext);
  // after an operation the node is shown again once; its answer stays under the button that ran it
  // (by position in the template), and is forgotten when another node is shown; an open form keeps
  // its edits and its lock, so then the node is not shown again
  const pending = lastAction;
  lastAction = null;
  // the node could not be read again after an operation (it may be gone): its answer stays, under the error
  const nodeKey = `${aspect}|${entry.node ?? entry.id ?? entry.name ?? ""}|`;
  if (detail.error && pending?.key.startsWith(nodeKey)) {
    const out = actionResult(pending.op);
    $("#summary").append(out);
    out.result = pending.answer;
    requestAnimationFrame(() => out.focusResult());
  }
  $("#summary").querySelectorAll("base-action").forEach((b, i) => {
    const key = `${nodeKey}${i}|${b.getAttribute("op")}|${b.getAttribute("params") ?? ""}`;
    if (pending?.key === key) { b.result = pending.answer; requestAnimationFrame(() => b.out?.focusResult()); }
    b.addEventListener("started", () => { lastAction = null; });
    // kept only for the reload that follows; with a form open there is none, the answer stays where it is
    // what the operation wrote (`_written`) says what to show again: the node shown if it or what
    // is below it changed, and the tree entries that list changed objects; without it, the node
    b.addEventListener("done", (ev) => {
      // the tree is matched also when another node is shown by now; the node only if it still is
      const shown = current?.entry === entry;
      const plan = refreshPlan(writtenOf(ev.detail), detail.node?.id ?? entry.id ?? null, loadedItems(aspect, entry));
      for (const item of plan.reload) refreshItem(item);
      if (shown && plan.node && !formOpen()) { lastAction = { key, answer: ev.detail, op: b.getAttribute("op") }; select(aspect, entry, parentName); }
    });
  });
  tabs([
    // without its details an object offers no Details and Files (they would be empty), only its versions
    ...(isObject && !detail.error ? [[T("Details"), async () => detailsView(detail, detail.node?.id ?? entry.id)]] : []),
    ...(detail.tabs || []).map((t) => [t.label, async () => tabView(aspect, entry.node, t)]),
    [T("Contents"), async () => contentsView(aspect, entry)],
    [T("Index"), async () => indexView(aspect, entry, await nodeIndex(aspect, entry.node, entry.name))],
    ...(isObject && !detail.error ? [[T("Files"), async () => filesView(aspect, entry.node, detail.files || [], detail.node?.id ?? entry.id)]] : []),
    ...(isObject ? [[T("Versions"), async () => versionsView(detail.node?.id ?? entry.id)]] : []),
  ]);
  if (isObject) showLocks(detail.node?.id ?? entry.id, entry);
}

/** The attributes of an object, with "Edit": a form from the type definitions (the server checks the order). */
function detailsView(detail, id) {
  const box = el("div");
  // a note of the last save of this object survives the frame showing the object again
  const note = savedNote?.id === id ? savedNote : null;
  savedNote = null;
  const show = () => box.replaceChildren(
    note ? el("div", { class: "of-note of-ok", role: "status" }, note.text, ...note.warnings.map((w) => el("div", { class: "error-hint" }, typeof w === "string" ? w : w.description ?? w.error_id ?? ""))) : "",
    el("div", { class: "of-bar" }, el("fluent-button", { size: "small", onclick: edit }, T("Edit"))),
    table([T("Attribute"), T("Value")], detail.attributes, (r, c) => (c === T("Attribute") ? r.label : shownValues(r))));
  const edit = () => {
    const f = el("base-object-form");
    Object.assign(f, { api, t: T, lang: navigator.language || "en" });
    // cancelled: the object as it is now (someone may have changed it meanwhile)
    f.addEventListener("cancel", () => { if (current) select(current.aspect, current.entry, current.parentName); else show(); });
    f.addEventListener("saved", (ev) => { savedNote = { id, text: T(ev.detail.mode === "create" ? "Created." : "Saved."), warnings: ev.detail.answer?.warnings ?? [] }; });
    box.replaceChildren(f);
    f.edit(id).then(() => f.focusFirst());
  };
  show();
  return box;
}
/** The object form open in the detail pane, if any. */
function formOpen() { const f = $("#panels")?.querySelector("base-object-form"); return f?.isConnected ? f : null; }
/** The note of the last save, shown once by the details of that object. */
let savedNote = null;

/** A page to create an object: types and room, then the form. */
async function showCreate() {
  current = null;
  const page = $("#page");
  const msg = el("div", { class: "error", role: "status" });
  document.querySelector("main").hidden = true;
  page.hidden = false;
  let types = [], rooms = {};
  try { [types, rooms] = await Promise.all([api("/v1/types").then((r) => r.json()), api("/v1/rooms").then((r) => r.json())]); }
  catch (e) { page.replaceChildren(errorView(e)); return; }
  const typeSel = el("select", { class: "of-input", id: "new-type", "aria-label": T("Type") }, types.filter((x) => !x.abstract).map((x) => el("option", { value: x.type }, x.type)));
  const roomSel = el("select", { class: "of-input", id: "new-room", "aria-label": T("Room") }, Object.entries(rooms).map(([n, id]) => el("option", { value: id }, n)));
  const slot = el("div");
  const start = () => {
    const f = el("base-object-form");
    Object.assign(f, { api, t: T, lang: navigator.language || "en" });
    f.addEventListener("saved", (ev) => { msg.replaceChildren(el("a", { class: "link", href: `#${q({ a: "_id", n: `o:${ev.detail.id}` })}` }, T("Open the new object"))); });
    f.addEventListener("cancel", () => slot.replaceChildren());
    slot.replaceChildren(f);
    f.create({ types: [typeSel.value], room: roomSel.value }).then(() => f.focusFirst());
  };
  page.replaceChildren(el("h2", {}, T("New object")),
    el("div", { class: "of-bar" }, el("label", { for: "new-type" }, T("Type")), typeSel, el("label", { for: "new-room" }, T("Room")), roomSel,
      el("fluent-button", { appearance: "primary", onclick: start }, T("Start"))),
    msg, slot);
}
$("#new").addEventListener("click", () => showCreate());

/** The versions of an object: list, a state of the past, comparison of two versions. */
function versionsView(id) {
  const h = el("base-version-history");
  Object.assign(h, { api, t: T, lang: navigator.language || "en" });
  h.objectId = id;
  return h;
}

/** Children of a node as a list; opening an item shows it here. */
function contentsView(aspect, entry) {
  const lv = el("base-list-view", { label: T("Contents") });
  lv.source = (offset, limit) => api(`/v1/aspects/${encodeURIComponent(aspect)}/children?${q({ node: entry.node, offset, limit })}`).then((r) => r.json())
    .then((xs) => xs.map((c) => ({ ...c, icon: c.file ? "file" : c.id ? "object" : "node", badge: c.count,
      secondary: [c.type, c.file && c.size != null ? `${c.size} bytes` : null, c.changedAt && new Date(c.changedAt).toLocaleString()].filter(Boolean).join(" · ") })));
  lv.addEventListener("open", (ev) => select(aspect, ev.detail, entry.name));
  return lv;
}

/** A tab of the aspect: with columns a grid, without a list (frame components). */
function tabView(aspect, node, t) {
  const base = `/v1/aspects/${encodeURIComponent(aspect)}/tab?`;
  const page = (o) => api(base + q({ node, tab: t.key, ...o })).then((r) => r.json());
  const open = (row) => select(aspect, { node: row.node, file: false, displayName: row.displayName, type: row.type });
  if (!t.columns.length) {
    const lv = el("base-list-view", { label: t.label });
    lv.source = (offset, limit) => page({ offset, limit }).then((p) => p.rows.map((r) => ({ ...r, icon: "object", secondary: r.type })));
    lv.addEventListener("open", (ev) => open(ev.detail));
    return lv;
  }
  const gv = el("base-grid-view", { label: t.label });
  gv.columns = t.columns;
  gv.exporter = async (format) => {
    const r = await api(base + q({ node, tab: t.key, format }));
    const name = /filename="([^"]+)"/.exec(r.headers.get("content-disposition") || "")?.[1] || `${t.key}.${format}`;
    save(await r.blob(), name);
  };
  gv.source = ({ offset, limit, sort, desc }) => page({ offset, limit, ...(sort != null ? { sort, desc } : {}) });
  gv.addEventListener("open", (ev) => open(ev.detail));
  return gv;
}

function indexView(aspect, entry, md) {
  const { front, body } = splitFrontMatter(md);
  const box = el("div", { class: "md" });
  // links are classified in lib/markdown.js: `#link:` targets are followed here, external https
  // links open in a new tab, API addresses and other schemes are shown as text
  box.append(renderMarkdown(body, { wiki: true, t: T }));
  const note = el("div", { class: "error", role: "status" });
  box.querySelectorAll('a[href^="#link:"]').forEach((a) => a.addEventListener("click", (ev) => {
    ev.preventDefault(); note.replaceChildren();
    follow(aspect, entry, decodeURIComponent(a.getAttribute("href").slice(6)), (t) => note.replaceChildren(`${T("Not found:")} ${t}`));
  }));
  return el("div", {}, front ? el("details", {}, el("summary", {}, T("Front matter")), el("pre", {}, front)) : null, note, box,
    el("details", {}, el("summary", {}, T("Markdown source")), el("pre", {}, md)));
}

/** Follow a link of an index: `/_id/<id>` or a path below the node's own directory. */
async function follow(aspect, entry, target, missing) {
  const m = target.match(/^\/_id\/([0-9a-f-]{36})$/);
  if (m) return select("_id", { node: `o:${m[1]}`, displayName: m[1], name: m[1], file: false });
  const parts = target.split("/");
  const own = entry.name || entry.displayName;
  if (parts[0] === own) parts.shift();
  let node = entry, name = own;
  for (const p of parts) {
    let found = null;
    for (let off = 0; !found; off += PAGE) {
      const page = await children(aspect, node.node, off);
      found = page.find((c) => c.name === p || c.displayName === p);
      if (page.length < PAGE) break;
    }
    if (!found) return missing(target);
    name = node.name; node = found;
  }
  select(aspect, node, name);
}

function filesView(aspect, node, files, id) {
  if (!files.length) return el("p", { class: "empty" }, T("This node has no files."));
  const out = el("div", { class: "preview" });
  return el("div", {}, el("ul", { class: "files" }, files.map((f) => el("li", {},
    el("a", { class: "link", onclick: async () => out.replaceChildren(await preview(aspect, node, f)) }, f),
    el("fluent-button", { size: "small", onclick: () => download(aspect, node, f) }, T("Download")),
    moduleFileActions(id, f, out)))), out);
}

/** Buttons of the file actions module code registered (registerFileAction) for this file. */
function moduleFileActions(id, name, out) {
  const box = el("span", { class: "file-actions" });
  if (!id) return box;
  // applies may answer later (it may ask the API); buttons appear when it says yes. Module code
  // stays loaded in the page: an action of a module not active in this tenant is not offered
  for (const a of fileActions) {
    if (a.module && !moduleInfo.has(a.module)) continue;
    const label = a.module && a.labelKey ? textsOf(a.module)(a.labelKey) : a.label;
    Promise.resolve().then(() => a.applies({ id, name, api })).then((yes) => {
      if (!yes) return;
      box.append(el("fluent-button", { size: "small", onclick: async () => {
        // what the action shows is wired like any module element (api, texts, language, theme)
        try { await a.run({ id, name, api, show: (e) => { out.replaceChildren(...[e].filter((x) => x != null)); wireModules(out, {}); } }); }
        catch (e) { out.replaceChildren(errorView(e)); }
      } }, label && label !== a.labelKey ? label : a.label));
    }).catch(() => {});
  }
  return box;
}

/** Who locks the object and how: `content` means an online office edits the file (attributes stay writable). */
async function showLocks(id, entry) {
  if (!id) return;
  let locks = [];
  try { locks = (await (await api(`/v1/objects/${encodeURIComponent(id)}/locks`)).json()).locks ?? []; } catch { return; }
  if (current?.entry !== entry || !locks.length) return;
  const text = locks.map((l) => `${l.scope === "content" ? "being edited in an online office (content locked, attributes writable)" : `locked (${l.mode})`}${l.mine ? " by you" : ""} until ${new Date(l.expires).toLocaleString()}`).join("; ");
  $("#meta").append(el("div", { class: "lock-info", "data-scope": locks.map((l) => l.scope).join(" ") }, text));
}

async function preview(aspect, node, name) {
  const r = await fileOf(aspect, node, name);
  const type = r.headers.get("content-type") || "application/octet-stream";
  const blob = await r.blob();
  const wrap = el("div", {}, el("div", { class: "meta" }, `${name} · ${type} · ${blob.size} bytes `,
    el("fluent-button", { size: "small", onclick: () => save(blob, name) }, T("Download"))));
  if (type.startsWith("image/")) wrap.append(el("img", { src: URL.createObjectURL(blob), alt: name }));
  else if (type.startsWith("text/html")) wrap.append(el("iframe", { sandbox: "", srcdoc: await blob.text() }));
  else if (type.startsWith("text/markdown")) { const d = el("div", { class: "md" }); d.append(renderMarkdown(await blob.text(), { t: T })); wrap.append(d); }
  else if (type.startsWith("text/") || type.includes("rfc822") || type.includes("json")) wrap.append(el("pre", {}, await blob.text()));
  else if (type === "application/pdf") wrap.append(el("iframe", { src: URL.createObjectURL(blob) }));
  else wrap.append(el("p", { class: "empty" }, T("No preview for this type.")));
  return wrap;
}
async function download(aspect, node, name) { save(await (await fileOf(aspect, node, name)).blob(), name); }
/** Offer bytes for saving. Typed as octet-stream, whatever the server called them, so the browser
 *  saves them and never shows them in a page of this origin; the object URL is revoked afterwards. */
function save(blob, name) {
  const url = URL.createObjectURL(new Blob([blob], { type: "application/octet-stream" }));
  const a = el("a", { href: url, download: name });
  document.body.append(a); a.click(); a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 30000);
}

// ---- start -------------------------------------------------------------------------------
async function start() {
  const me = await (await api("/v1/me")).json();
  $("#user").textContent = me.displayName || me.types?.[0]?.displayName || "";
  const aspects = await (await api("/v1/aspects")).json();
  const mods = await api("/v1/modules").then((r) => r.json()).catch(() => []);
  moduleInfo = new Map(mods.filter((m) => m.active && m.ui).map((m) => [m.name, { ui: m.ui, i18n: m.i18n ?? {} }]));
  // texts also of modules without browser code (templates, actions, tool pages), where the server sends them
  moduleI18n = new Map(mods.filter((m) => m.active && m.i18n).map((m) => [m.name, m.i18n]));
  noTemplate = new Set(mods.filter((m) => m.template === false).map((m) => m.name));
  const names = new Set([...aspects.filter((a) => a.name.includes(":")).map((a) => a.name.split(":")[0]), ...moduleInfo.keys()]);
  await Promise.all([...names].map(loadModule));
  const tree = $("#tree");
  tree.replaceChildren(...aspects.map((a) => treeItem(a.name, { node: "", file: false, displayName: a.displayName || a.name, name: a.displayName || a.name }, "")));
  pageButtons();
  // the control panel only for tenant administrators (others get 404 and see no button)
  const admin = await fetch(config.apiBase + "/v1/workers", { credentials: "same-origin", headers: { ...authHeaders(), "Accept-Language": uiLang } }).then((r) => r.ok).catch(() => false);
  $("#drones").hidden = !admin; $("#modules").hidden = !admin;
  // the agents page for people who may invite agents (the server lists the frame page for them)
  const framePages = await api("/v1/ui/pages").then((r) => r.json()).catch(() => []);
  $("#agents").hidden = !(Array.isArray(framePages) ? framePages : framePages.pages ?? []).some((p) => p.frame && p.name === "invite-agent");
  $("#new").hidden = false;
  show("#app");
  const h = new URLSearchParams(location.hash.slice(1));
  if (h.get("p")) showPage(h.get("p"), { keep: true });
  else if (searchFromHash(location.hash)) { const sh = searchFromHash(location.hash); showSearch(sh.query, { keep: true, all: sh.all }); }
  else if (h.get("a")) select(h.get("a"), { node: h.get("n") || "", file: !!h.get("f"), name: h.get("f") || undefined, displayName: h.get("f") || h.get("a") }, "");
}
window.addEventListener("hashchange", () => {
  // an invitation link opened in a tab that is already open
  const inv = inviteFromHash(location.hash);
  if (inv) return redeemInvite(inv).catch(() => show("#login"));
  const h = new URLSearchParams(location.hash.slice(1));
  if (h.get("p")) return showPage(h.get("p"), { keep: true });
  const sh = searchFromHash(location.hash);
  if (sh) return showSearch(sh.query, { keep: true, all: sh.all });
  if (h.get("a") && (h.get("a") !== current?.aspect || h.get("n") !== current?.entry.node))
    select(h.get("a"), { node: h.get("n") || "", file: !!h.get("f"), name: h.get("f") || undefined, displayName: h.get("f") || h.get("a") }, "");
});

// ---- invitation and devices --------------------------------------------------------------
/** Redeem `#invite=<secret>`: the fragment goes at once; a signed-in browser asks first. */
async function redeemInvite(secret) {
  history.replaceState(null, "", location.pathname + location.search);
  const signedIn = await fetch(config.apiBase + "/v1/me", { credentials: "same-origin" }).then((r) => r.ok).catch(() => false);
  if (signedIn && !confirm(T("This browser is signed in already. Switch it to the invited account?"))) return start();
  const deviceName = (navigator.userAgentData?.platform || navigator.platform || "browser").slice(0, 100);
  const r = await fetch(config.apiBase + "/v1/invitations/redeem", {
    method: "POST", credentials: "same-origin",
    headers: { "Content-Type": "application/json", "X-I3cm-Request": "1", "Accept-Language": uiLang },
    body: JSON.stringify({ secret, deviceName, replace: signedIn }),
  });
  if (!r.ok) {
    const e = await ApiError.from(r);
    show("#login");
    $("#login-error").textContent = `${e.message}${e.hint ? " — " + e.hint : ""}`;
    return;
  }
  return start();
}
const fmtTime = (t) => (t ? new Date(t).toLocaleString(navigator.language) : "—");
/** Devices of this account, an invitation for another device, open invitations. */
async function showDevices() {
  current = null;
  const page = $("#page");
  const msg = el("div", { class: "error", role: "status" });
  const render = async () => {
    const devices = await (await api("/v1/devices")).json();
    const invitations = (await (await api("/v1/invitations")).json()).filter((i) => i.state === "open");
    const revoke = (path) => async () => {
      try { await api(path, { method: "DELETE" }); msg.textContent = ""; render(); }
      catch (e) { msg.textContent = `${e.message}${e.hint ? " — " + e.hint : ""}`; }
    };
    page.replaceChildren(
      el("h2", {}, T("Devices")),
      el("table", {}, el("tr", {}, ...["Name", T("Signed in"), T("Last used"), T("Expires"), ""].map((h) => el("th", {}, h))),
        ...devices.filter((d) => !d.revokedAt).map((d) => el("tr", {},
          el("td", {}, d.name || T("device"), d.current ? T(" (this browser)") : ""), el("td", {}, fmtTime(d.createdAt)), el("td", {}, fmtTime(d.lastUsed)), el("td", {}, fmtTime(d.expiresAt)),
          el("td", {}, el("fluent-button", { size: "small", onclick: revoke(`/v1/devices/${d.id}`) }, T("Revoke")))))),
      el("h2", {}, T("Add a device")),
      el("p", {}, T("Open the link once on the other device. It is valid for 72 hours.")),
      el("fluent-button", { appearance: "primary", onclick: async () => {
        try {
          const i = await (await api("/v1/invitations", { method: "POST", headers: { "Content-Type": "application/json" }, body: "{}" })).json();
          const link = i.link.startsWith("/") ? location.origin + i.link : i.link;
          msg.replaceChildren(el("code", {}, link));
          navigator.clipboard?.writeText(link).catch(() => {});
          render();
        } catch (e) { msg.textContent = `${e.message}${e.hint ? " — " + e.hint : ""}`; }
      } }, T("Create a sign-in link")),
      msg,
      invitations.length ? el("h2", {}, T("Open invitations")) : "",
      ...invitations.map((i) => el("div", {}, `${T("until")} ${fmtTime(i.expiresAt)} `, el("fluent-button", { size: "small", onclick: revoke(`/v1/invitations/${i.id}`) }, T("Revoke")))),
    );
  };
  document.querySelector("main").hidden = true;
  page.hidden = false;
  await render();
}
$("#devices").addEventListener("click", () => showDevices().catch((e) => { $("#page").textContent = e.message; }));

/** Agents the person invited with a copy of their rights: list, renew, revoke, invite. */
async function showAgents() {
  current = null;
  const page = $("#page");
  const msg = el("div", { class: "error", role: "status" });
  const label = el("fluent-text-field", { placeholder: T("Label"), maxlength: "100" });
  const mode = el("select", {}, el("option", { value: "own" }, T("own rights")), el("option", { value: "read" }, T("read only")));
  const run = (f) => async () => {
    try { await f(); } catch (e) { msg.textContent = errText(e); }
  };
  const render = async () => {
    const list = (await (await api("/v1/agent-invitations")).json()).filter((i) => i.delegation !== "revoked" && i.state !== "revoked");
    const post = (path, body) => api(path, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body ?? {}) });
    page.replaceChildren(
      el("h2", {}, T("Your agents")),
      el("table", {}, el("tr", {}, ...[T("Label"), T("Mode"), T("State"), T("Last used"), T("Token until"), ""].map((h) => el("th", {}, h))),
        ...list.map((i) => el("tr", {},
          el("td", {}, i.label || "", i.copyWider ? ` (${T("holds more than you now")})` : ""),
          el("td", {}, i.mode === "own" ? T("own rights") : T("read only")),
          el("td", {}, i.active ? T("active") : T("deactivated")),
          el("td", {}, fmtTime(i.lastUsed)), el("td", {}, fmtTime(i.tokenExpires)),
          el("td", {},
            el("fluent-button", { size: "small", onclick: run(async () => { await post(`/v1/agent-invitations/${i.id}/renew`); msg.textContent = ""; render(); }) }, T("Renew")), " ",
            el("fluent-button", { size: "small", onclick: run(async () => { await api(`/v1/agent-invitations/${i.id}`, { method: "DELETE" }); msg.textContent = ""; render(); }) }, T("Revoke")))))),
      el("h2", {}, T("Invite an agent")),
      el("p", {}, T("The agent gets a copy of your rights as they are now, never administration or the right to grant.")),
      label, " ", mode, " ",
      el("fluent-button", { appearance: "primary", onclick: run(async () => {
        const i = await (await post("/v1/agent-invitations", { label: label.value, mode: mode.value })).json();
        // the secret is shown once and kept nowhere in the page
        msg.replaceChildren(T("Give the agent this secret once; it is shown only now and valid for 60 minutes:"), " ", el("code", {}, i.secret), " ", el("code", {}, i.url));
        render();
      }) }, T("Invite")),
      msg,
    );
  };
  document.querySelector("main").hidden = true;
  page.hidden = false;
  await render();
}
$("#agents").addEventListener("click", () => showAgents().catch((e) => { $("#page").textContent = errText(e); }));

// ---- control panel (tenant administrators) -----------------------------------------------
const errText = (e) => `${e.message}${e.hint ? " — " + e.hint : ""}`;
const queueText = (q) => q.errorId ? `${q.filter}: ${q.errorId}` : `${q.filter}: ${q.more ? T("more than") + " " : ""}${q.open}`;
/** Drones with state, contact, locks, queue and errors; switch off/on, new token; workers. */
async function showDrones(openId) {
  current = null;
  const page = $("#page");
  const msg = el("div", { class: "error", role: "status" });
  const render = async (detailId) => {
    const drones = await (await api("/v1/drones")).json();
    const workers = await (await api("/v1/workers")).json();
    const act = (d, path, question) => async () => {
      if (question && !confirm(T(question))) return;
      try {
        const v = await (await api(`/v1/drones/${d.id}/${path}`, { method: "POST", headers: { "Content-Type": "application/json" }, body: "{}" })).json();
        msg.replaceChildren(v.token ? el("span", {}, `${d.name}: ${T("The new token is shown only now:")} `, el("code", {}, v.token.token)) : "");
        await render(d.id);
      } catch (e) { msg.textContent = errText(e); }
    };
    const detail = drones.find((d) => d.id === detailId);
    page.replaceChildren(
      el("h2", {}, T("Drones")),
      drones.length ? el("table", { class: "drones" }, el("tr", {}, ...["Name", T("State"), T("Last contact"), T("Locks"), T("Queue"), T("Errors"), ""].map((h) => el("th", {}, h))),
        ...drones.map((d) => el("tr", { "data-drone": d.id },
          el("td", {}, el("a", { href: "#", onclick: (ev) => { ev.preventDefault(); msg.replaceChildren(); render(d.id); } }, d.name)),
          el("td", { class: `state-${d.state}` }, T(d.state)), el("td", {}, fmtTime(d.lastContact)), el("td", {}, String(d.openLocks)),
          el("td", {}, d.queue.map(queueText).join(", ") || "—"), el("td", {}, String(d.errors.length)),
          el("td", {}, d.deactivated
            ? el("fluent-button", { size: "small", onclick: act(d, "activate") }, T("Switch on"))
            : el("fluent-button", { size: "small", onclick: act(d, "deactivate", "Switch off this drone? Its token stops working at once.") }, T("Switch off")),
            " ", el("fluent-button", { size: "small", onclick: act(d, "rotate-token", "Issue a new token? The old one stops working at once.") }, T("New token")))))) : el("p", {}, T("No drones.")),
      msg,
      detail ? el("section", { class: "drone-detail" },
        el("h3", {}, detail.name),
        el("p", {}, `${T("Profiles")}: ${detail.profiles.join(", ") || "—"}`),
        el("p", {}, `${T("Configuration")}: ${detail.config ? JSON.stringify({ filters: detail.config.filters, worker: detail.config.worker, concurrency: detail.config.concurrency, pollSeconds: detail.config.pollSeconds }) : "—"}`),
        detail.config?.settings ? el("p", {}, `${T("Settings")}: ${JSON.stringify(detail.config.settings)}`) : "",
        el("ul", {}, ...detail.queue.map((q) => el("li", {}, queueText(q), q.description ? ` — ${q.description}` : ""))),
        el("h4", {}, T("Errors")),
        el("ul", { class: "drone-errors" }, ...detail.errors.map((e) => el("li", {}, `${fmtTime(e.at)} ${e.errorId}: ${e.description}`, e.hint ? el("div", { class: "hint" }, e.hint) : "")))) : "",
      el("h2", {}, T("Workers")),
      workers.length ? el("table", {}, el("tr", {}, ...["Name", T("Version"), T("State"), T("Signature"), T("Used by")].map((h) => el("th", {}, h))),
        ...workers.map((w) => el("tr", {}, el("td", {}, w.name), el("td", {}, w.version || "—"),
          el("td", {}, w.loadError ? `${T("not loaded")}: ${w.loadError}` : T(w.installed ? "installed" : "not installed")),
          el("td", {}, w.signature ? T(w.signature.trusted ? "signed" : w.signature.signed ? "signed, not trusted" : "unsigned") : "—"),
          el("td", {}, w.drones.map((id) => drones.find((d) => d.id === id)?.name || id).join(", "))))) : el("p", {}, T("No workers.")),
    );
  };
  document.querySelector("main").hidden = true;
  page.hidden = false;
  await render(openId);
}
$("#drones").addEventListener("click", () => showDrones().catch((e) => { $("#page").textContent = errText(e); }));

// ---- module console (tenant administrators); installing is on operator.html, a page without module code ----
function showModules() {
  current = null;
  const page = $("#page");
  const c = el("base-module-console");
  Object.assign(c, { api, t: T });
  page.replaceChildren(c);
  document.querySelector("main").hidden = true;
  page.hidden = false;
}
$("#modules").addEventListener("click", () => showModules());

// ---- search (GET /v1/search): the field in the header, the hits on the frame's page ----------
/** One results element for the page's life (its live region stays); made at the first search. */
let searchResults = null;
/** Show the hits of `query` instead of tree and detail pane, at the address `#s=<query>` (so Back
 *  from an object returns to them). A hit opens its object at the stable address `#a=_id&n=o:<id>`. */
function showSearch(query, { keep = false, all = false } = {}) {
  if ($("#app").hidden) return;
  current = null;
  if (!searchResults) {
    searchResults = el("base-search-results");
    Object.assign(searchResults, { api, t: T, iconBase: config.apiBase });
    searchResults.addEventListener("open", (ev) => { location.hash = ev.detail.href; });
    // "Search all types": the address says so, so that Back and a kept link search the same
    searchResults.addEventListener("searchall", (ev) => history.replaceState(null, "", searchHref(ev.detail, true)));
  }
  showSearchIn({ page: $("#page"), main: document.querySelector("main"), field: $("#search"), results: searchResults, loc: location, hist: history }, query, { keep, all });
}
$("#search").t = T;
$("#search").addEventListener("query", (ev) => showSearch(ev.detail));
// "/" moves to the search field when no field has the focus
document.addEventListener("keydown", (ev) => {
  if ($("#app").hidden || !focusesSearch(ev, document.activeElement)) return;
  ev.preventDefault();
  $("#search").focus();
});

const invite = inviteFromHash(location.hash);
if (invite) redeemInvite(invite).catch(() => show("#login"));
// signed in by the device cookie, or not
else start().catch(() => show("#login"));
