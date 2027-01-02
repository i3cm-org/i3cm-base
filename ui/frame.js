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
import { seatSections, sectionFor } from "./components/room-seats.js";
import "./components/my-seats.js";
// the building block <base-operation-form> (one operation with the parameters typed in)
import "./components/operation-form.js";
import { wireOperationForms } from "./lib/operation-wiring.js";
import { protectedRefusal } from "./components/room-protect.js";
// the search field of the header and its hits
import "./components/search.js";
import "./components/search-slot.js";
// the building block <base-folder> (folders of the kernel) for the templates of pages
import "./components/folder.js";
import { focusesSearch, searchHref, searchFromHash, showSearchIn } from "./lib/search.js";
import { answerOf, writtenOf, refreshPlan, matchEntries, unknownWrite } from "./lib/action-result.js";
import { splitOp, fillParams } from "./lib/actions.js";
import { el, ApiError, wire, translator, inviteFromHash, fileActions, objectHref } from "./lib/i3cm-ui.js";
import { CONSOLE_DE, SEARCH_DE, BLOCKS_DE, FOLDER_DE, SEATS_DE, PROTECT_DE, FORM_DE, INVITE_DE } from "./lib/texts-de.js";
import { inviteRunner, addressRestore } from "./lib/invite-run.js";
import { setFrameTexts, fill } from "./lib/frame-texts.js";
import { renderMarkdown, splitFrontMatter } from "./lib/markdown.js";
import { shownValues, moduleText, confirmText, hasDetails } from "./lib/templates.js";
import { placePages, ADMIN_LEVELS, settingsTabs } from "./lib/pages.js";
import { pageNav, pageAddress, readAddress, aspectModule, scopeOf, setScope, startError, moduleLoads as keptLoads, ADMIN_PAGE, SETTINGS_PAGE } from "./lib/pagenav.js";
import { apiCaller } from "./lib/api-call.js";
import { treeActivation, fromExpander } from "./lib/tree-activation.js";
import { describeFailure } from "./lib/failure.js";
import { offersEdit, offersDelete, deleteSummary, deleteLines, folderCount, folderLine } from "./lib/deleting.js";
import { referencedRefusal } from "./lib/blockers.js";
import { leaveRefused as leaveQuestion } from "./lib/folders.js";
import { blockersList as sharedBlockersList, objectGone as objectGoneAt, readAnswer } from "./lib/delete-dialog.js";
import { updatedModules } from "./lib/modules.js";
import { readPages, listPager, entryKey, rowKeys } from "./lib/paging.js";
import { listSearch, slotParams, aborted, loadedFilter, forgetListSearch } from "./lib/search-slot.js";
import { serverFeatures, forgetFeatures, hasFeature } from "./lib/features.js";
import { iconCss } from "./lib/icons.js";
import { aspectTreeNav, treeAspects, treeDetail, treeSwitch, tabSwitch, markTab, buildFocus } from "./lib/aspect-tree.js";
import { seatGroupIcon, typesOfObject } from "./lib/seats.js";
import { ProtectionCache, RoomMarks, roomTypes, ROOM_ONLY, PROTECT_FEATURE, ProtectedLineGate } from "./lib/room-protect.js";
import { toolTokenRequest, toolTtl, endsEarly, TOOL_PURPOSE, TOOL_LABEL_MAX, TOOL_TTL_MAX } from "./lib/tool-token.js";

const PAGE = 50;
const $ = (s) => document.querySelector(s);

// ---- language of the frame ------------------------------------------------------------------
// The frame speaks the browser's language when it has texts for it (German), otherwise English,
// and asks the API for hints in the same language: one language on a page.
const uiLang = (navigator.language || "en").toLowerCase().startsWith("de") ? "de" : "en";
const UI_DE = {
  ...CONSOLE_DE,
  ...SEARCH_DE,
  ...BLOCKS_DE,
  ...FOLDER_DE,
  ...SEATS_DE,
  ...PROTECT_DE,
  ...FORM_DE,
  ...INVITE_DE,
  "The workspace is being brought to the installed version; retrying…": "Der Arbeitsbereich wird auf die installierte Version gebracht; neuer Versuch…",
  "Token": "Token", "Sign in": "Anmelden", "Sign out": "Abmelden", "Dark": "Dunkel", "Light": "Hell", "Devices": "Geräte",
  "Light or dark": "Hell oder dunkel", "Devices and sign-in links": "Geräte und Anmeldelinks",
  "Select an entry in the tree.": "Wähle einen Eintrag im Baum.", "View": "Sicht",
  "People sign in by opening the invitation link they were sent. A token": "Personen melden sich an, indem sie den Einladungslink öffnen, den sie bekommen haben. Ein Token",
  "can be pasted here instead; it is kept for this page only.": "kann stattdessen hier eingefügt werden; es gilt nur für diese Seite.",
  "The token was not accepted.": "Das Token wurde nicht angenommen.",
  "{n} shown": "{n} angezeigt", "{n} of {m} shown": "{n} von {m} angezeigt", "No match among the loaded rows.": "Kein Treffer unter den geladenen Zeilen.", "{from}–{to} of {total}": "{from}–{to} von {total}", "0 rows": "0 Zeilen", "(empty)": "(leer)", "Exporting {format}…": "{format} wird exportiert…",
  "Load more": "Mehr laden", "Load more ({n} shown)…": "Mehr laden ({n} angezeigt)…", "Error: {e}": "Fehler: {e}", "List": "Liste", "No entries.": "Keine Einträge.", "Download as XLSX": "Als XLSX herunterladen",
  "Download as CSV": "Als CSV herunterladen", "Previous": "Zurück", "Next": "Weiter", "Preview": "Vorschau", "Details": "Details",
  "Attribute": "Attribut", "Value": "Wert", "Contents": "Inhalt", "Index": "Index", "Files": "Dateien", "Front matter": "Front Matter", "Not found:": "Nicht gefunden:", "Not found in the first {n} entries:": "Nicht gefunden in den ersten {n} Einträgen:", "This link is not opened here.": "Dieser Link wird hier nicht geöffnet.",
  "Markdown source": "Markdown-Quelle", "This node has no files.": "Dieser Knoten hat keine Dateien.", "Download": "Herunterladen",
  "No preview for this type.": "Keine Vorschau für diesen Typ.",
  "Versions": "Versionen", "Time": "Zeit", "Account": "Konto", "current": "aktuell", "Show": "Zeigen", "Changes": "Änderungen", "{n} versions": "{n} Versionen",
  "Compare A with B": "A mit B vergleichen", "only changes": "nur Änderungen", "No versions.": "Keine Versionen.", "State at version {v}": "Stand zu Version {v}",
  "deleted": "gelöscht", "Type": "Typ", "type": "Typ", "Version {a} → {b}": "Version {a} → {b}", "{added} added, {removed} removed, {changed} changed": "{added} hinzugefügt, {removed} entfernt, {changed} geändert",
  "Version {v}": "Version {v}", "added": "hinzugefügt", "removed": "entfernt", "changed": "geändert", "same": "gleich", "own": "eigen", "implied": "mitgebracht", "Side A, version {v}": "Seite A, Version {v}", "Side B, version {v}": "Seite B, Version {v}",
  "Changed": "Geändert", "created": "angelegt", "deleted or restored": "gelöscht oder wiederhergestellt", "frozen": "eingefroren", "Show version {v}": "Version {v} zeigen", "(selected)": "(ausgewählt)", "attributes": "Attribute", "types": "Typen", "content": "Inhalt", "texts": "Texte", "references": "Referenzen", "not visible to you": "für Sie nicht sichtbar", "No differences.": "Keine Unterschiede.",
  "Edit": "Bearbeiten", "The form is still loading.": "Das Formular lädt noch.", "Someone else saved this object meanwhile. Correct the marked fields, then save again to merge.": "Jemand anderes hat dieses Objekt inzwischen gespeichert. Korrigiere die markierten Felder und speichere erneut, um zusammenzuführen.", "implied, read only": "mitgebracht, nur lesbar", "Format": "Format", "one JSON value per line": "ein JSON-Wert je Zeile",
  "too large to show here": "zu groß, um es hier zu zeigen", "The answer cannot be saved as a file.": "Die Antwort lässt sich nicht als Datei speichern.", "The browser did not offer the file for saving.": "Der Browser hat die Datei nicht zum Speichern angeboten.", "text": "Text", "file": "Datei", "Open": "Öffnen", "Done.": "Erledigt.", "Downloading": "Wird heruntergeladen",
  "Enter true or false.": "Gib true oder false ein.", "The number is too large for this form.": "Die Zahl ist für dieses Formular zu groß.", "Conflicts": "Konflikte",
  "Someone else saved this object meanwhile, and its current state cannot be read.": "Jemand anderes hat dieses Objekt inzwischen gespeichert, und sein aktueller Stand ist nicht lesbar.",
  "Only the first {n} targets are shown and kept.": "Nur die ersten {n} Ziele werden gezeigt und behalten.", "New object": "Neues Objekt", "New…": "Neu…", "Create an object": "Ein Objekt anlegen", "Open the new object": "Das neue Objekt öffnen", "Start": "Beginnen",
  "New {types}": "Neu: {types}", "Version {v} as read": "Gelesen in Version {v}", "Create": "Anlegen", "Save": "Speichern", "Check": "Prüfen",
  "Lock while editing": "Beim Bearbeiten sperren", "Release lock": "Sperre freigeben", "Nothing changed.": "Nichts geändert.",
  "The check passed: saving would succeed now.": "Die Prüfung ist bestanden: Speichern würde jetzt gelingen.", "Created.": "Angelegt.", "Saved.": "Gespeichert.",
  "Delete…": "Löschen…", "Delete": "Löschen", "Checking…": "Wird geprüft…", "Delete this object?": "Dieses Objekt löschen?", "Deleted.": "Gelöscht.",
  "The answer of the server could not be read, and the object is not known to be gone.": "Die Antwort des Servers ist nicht lesbar, und es ist nicht bekannt, dass das Objekt gelöscht ist.",
  "1 part is deleted with it.": "1 Teil wird mitgelöscht.", "{n} parts are deleted with it.": "{n} Teile werden mitgelöscht.",
  "1 reference ends.": "1 Verweis endet.", "{n} references end.": "{n} Verweise enden.",
  "{n} further changes concern objects you cannot read.": "{n} weitere Änderungen betreffen Objekte, die du nicht lesen kannst.",
  "The server lists only the first of them.": "Der Server nennt nur die ersten davon.",
  "1 reference stands in the way:": "1 Verweis steht im Weg:", "{n} references stand in the way:": "{n} Verweise stehen im Weg:",
  "At least {n} references stand in the way:": "Mindestens {n} Verweise stehen im Weg:",
  "References you cannot see stand in the way.": "Verweise, die du nicht sehen kannst, stehen im Weg.",
  "Further references you cannot see stand in the way as well.": "Weitere Verweise, die du nicht sehen kannst, stehen ebenfalls im Weg.",
  "People who chose this object in their settings have to choose something else first.": "Wer dieses Objekt in den eigenen Einstellungen gewählt hat, muss zuerst etwas anderes wählen.",
  "References in the way": "Verweise im Weg", "Show all": "Alle zeigen", "object": "Objekt",
  "field {field}": "Feld {field}", "points at {target}": "zeigt auf {target}", "pending in open transaction {tx}": "ausstehend in offener Transaktion {tx}",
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
  "Administration": "Verwaltung", "Users": "Benutzer", "Tenant": "Mandant", "This tenant": "Dieser Mandant",
  "This page is not available.": "Diese Seite ist nicht verfügbar.", "This page is not available in this version of the frame.": "Diese Seite gibt es in dieser Version des Rahmens nicht.",
  "This page of the module is missing:": "Diese Seite des Moduls fehlt:", "Person menu": "Personenmenü",
  "More": "Mehr", "User administration": "Benutzerverwaltung", "Module administration": "Modulverwaltung", "Tenant administration": "Mandantenverwaltung",
  "This page is no longer available to you. Changes may be refused.": "Diese Seite steht dir nicht mehr zur Verfügung. Änderungen können abgelehnt werden.",
  "This object is not available to you.": "Dieses Objekt steht dir nicht zur Verfügung.",
  "The list of pages could not be checked:": "Die Liste der Seiten konnte nicht geprüft werden:",
  "{module} was updated. Reload the page to use the new version.": "{module} wurde aktualisiert. Lade die Seite neu, um die neue Version zu verwenden.",
  "The new modules could not be loaded:": "Die neuen Module konnten nicht geladen werden:",
  "The file of module {module} could not be loaded:": "Die Datei des Moduls {module} konnte nicht geladen werden:",
  "Profiles of {module}": "Profile von {module}", "{module} in this tenant": "{module} in diesem Mandanten",
  "network failure": "Netzwerkfehler", "HTTP {status}, no error body": "HTTP {status}, ohne Fehlerbeschreibung",
  "the answer is not a list of pages": "die Antwort ist keine Liste von Seiten", "the answer is not JSON": "die Antwort ist kein JSON",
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
  "No open conflicts.": "Keine offenen Konflikte.", "Conflict: {name}": "Konflikt: {name}",
  "Open conflict: {name}": "Konflikt öffnen: {name}", "{n} bytes": "{n} Bytes", "1 byte": "1 Byte", "Actions": "Handlungen", "Open conflicts": "Offene Konflikte", "Keep": "Behalten",
  "A token for a tool of your own": "Ein Token für ein eigenes Werkzeug", "Issued for": "Ausgestellt für",
  "Empty: the server names it “personal tool”.": "Leer: Der Server nennt es „personal tool“.", "Valid for (days, at most {n})": "Gültig für (Tage, höchstens {n})",
  "This token acts with your rights. Paste it only into a program of your own.": "Dieses Token handelt mit deinen Rechten. Füge es nur in ein eigenes Programm ein.",
  "This token acts with your rights. Paste it only into a program of your own; never send it to anyone.": "Dieses Token handelt mit deinen Rechten. Füge es nur in ein eigenes Programm ein und schicke es nie an jemanden.",
  "This page was opened by a link, and the label came with it. Issue a token only if you asked for one yourself.": "Diese Seite wurde über einen Link geöffnet, die Bezeichnung kam mit ihm. Stelle ein Token nur aus, wenn du selbst eines wolltest.",
  "The server sent no token.": "Der Server hat kein Token geschickt.",
  "A token issued after you left the page could not be revoked:": "Ein Token, das nach dem Verlassen der Seite ausgestellt wurde, konnte nicht widerrufen werden:",
  "Issue": "Ausstellen", "Copy": "Kopieren", "Copied.": "Kopiert.", "Your token": "Dein Token",
  "Enter whole days from 1 to {n}.": "Gib ganze Tage von 1 bis {n} ein.",
  "Copy the token now: it is not shown again.": "Kopiere das Token jetzt: Es wird nicht wieder angezeigt.",
  "Valid until {date}.": "Gültig bis {date}.", "The server named no end.": "Der Server hat kein Ende genannt.",
  "That is earlier than the {n} days asked: a token issued here ends no later than your current sign-in.": "Das ist früher als die gewünschten {n} Tage: Ein hier ausgestelltes Token endet spätestens mit deiner aktuellen Anmeldung.",
  "This kernel cannot do that yet.": "Dieser Kern kann das noch nicht.",
  "The features of the server could not be read:": "Die Merkmale des Servers konnten nicht gelesen werden:",
  "This address asks for a kind of token this page does not issue.": "Diese Adresse verlangt eine Art Token, die diese Seite nicht ausstellt.",
  "Copying failed; select the token and copy it yourself.": "Kopieren fehlgeschlagen; markiere das Token und kopiere es selbst.",
  "Document": "Dokument", "Why": "Grund", "Saved": "Gespeichert", "Size": "Größe", "Back": "Zurück",
  "the document is gone or you may no longer read it": "das Dokument ist weg oder du darfst es nicht mehr lesen",
  "you may no longer write the document": "du darfst das Dokument nicht mehr schreiben",
  "the document was frozen": "das Dokument wurde eingefroren",
  "someone else held the document, or your session had ended": "jemand anderes hatte das Dokument in Arbeit, oder deine Sitzung war abgelaufen",
  "someone else saved the document in between": "jemand anderes hat das Dokument zwischendurch gespeichert",
  "a module refused the content": "ein Modul hat den Inhalt abgelehnt",
  "Your changes did not reach the document: this is a conflict. What you saved is kept here; it cannot be edited. Accept it as the document's next version (it replaces the current content) or discard it. To merge the two, download it, work your changes into the document, then discard the conflict. You can also keep it as a new document; if the document can no longer be read, that is the way to keep your work.":
    "Deine Änderungen sind nicht im Dokument angekommen: Das ist ein Konflikt. Dein gespeicherter Stand wird hier aufbewahrt; bearbeiten lässt er sich nicht. Übernimm ihn als nächste Fassung des Dokuments (der aktuelle Inhalt wird dabei ersetzt) oder verwirf ihn. Willst du beides zusammenführen, lade ihn herunter, arbeite deine Änderungen in das Dokument ein und verwirf dann den Konflikt. Du kannst ihn auch als neues Dokument behalten; ist das Dokument nicht mehr lesbar, bewahrst du so deine Arbeit.",
  "Accept": "Übernehmen", "Keep as a new document": "Als neues Dokument behalten", "Discard": "Verwerfen",
  "Room (id)": "Raum (ID)", "Types (comma-separated)": "Typen (durch Komma getrennt)",
  "Accept this conflict as the document's next version? It replaces the current content.": "Diesen Konflikt als nächste Fassung übernehmen? Er ersetzt den aktuellen Inhalt.",
  "Discard this conflict for good?": "Diesen Konflikt endgültig verwerfen?",
  "Version of the document now:": "Fassung des Dokuments jetzt:", "The document cannot be read.": "Das Dokument ist nicht lesbar.",
};
/** A text of the frame in its language (English is the key). */
const T = (en) => (uiLang === "de" && UI_DE[en]) || en;
// building blocks without a `t` of their own (also where module code places them) use these texts
setFrameTexts(T);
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
  $("#theme-toggle").title = T("Light or dark");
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
/** The aspects the person may read (GET /v1/aspects, the source of the frame's tree). */
let aspectList = [];
const authHeaders = () => ({ "X-I3cm-Request": "1", ...(token ? { Authorization: `Bearer ${token}` } : {}) });
// A tenant still brought to the installed module versions after a deploy answers 503 with
// Retry-After: the call is repeated after that time, for at most a minute (lib/api-call.js).
// While calls wait for such a retry, a notice says so (shown as long as one call waits).
let syncingWaits = 0;
function syncingNotice(d) {
  syncingWaits = Math.max(0, syncingWaits + d);
  const n = document.getElementById("syncing");
  if (n) n.hidden = syncingWaits === 0;
}
// only paths of the API; a 401 ends the session (not one begun after the call); `{ retry: false }`
// sends a request exactly once. `nav` is read when a call is made, never while this file loads.
const api = apiCaller({ fetch: (u, i) => fetch(u, i), base: config.apiBase, headers: () => ({ ...authHeaders(), "Accept-Language": uiLang }),
  waiting: syncingNotice, unauthorized: () => resetSession(), session: () => nav.session });
const q = (o) => new URLSearchParams(o).toString();
// The children of a node are paged by key: `after` is the server's `I3cm-Next`, passed back
// unchanged; a short or empty page is not the end. A cursor is `{ after }` or, with a server that
// does not name the next page, `{ offset }` after a full page
// (see lib/paging.js). `pos` is the number of rows read before the cursor.
// `text` is the search slot's text (`q` and `prefix`, lib/search-slot.js): only object nodes it
// finds, paged the same way; `signal` aborts the request.
const childPage = (a, node, c, limit, text = "", signal = null) => api(`/v1/aspects/${encodeURIComponent(a)}/children?${q({ node,
  ...(c?.after != null ? { after: c.after } : {}), ...(c?.offset != null ? { offset: c.offset } : {}), limit, ...slotParams(text) })}`, signal ? { signal } : {})
  .then(async (r) => ({ rows: await r.json(), headers: r.headers }));
const readChildren = (a, node, { cursor = null, pos = 0, limit = PAGE, until, maxPages = 20, text = "", signal = null } = {}) =>
  readPages((c) => childPage(a, node, c, limit, text, signal), { cursor, pos, pageSize: limit, until, maxPages });
const nodeDetail = (a, node) => api(`/v1/aspects/${encodeURIComponent(a)}/node?${q({ node })}`).then((r) => r.json());
const nodeIndex = (a, node, name) => api(`/v1/aspects/${encodeURIComponent(a)}/index?${q(name ? { node, name } : { node })}`).then((r) => r.text());
const fileOf = (a, node, name) => api(`/v1/aspects/${encodeURIComponent(a)}/file?${q({ node, name })}`);

// ---- sign in ----------------------------------------------------------------------------
function show(id) { for (const s of ["#loading", "#login", "#invite-offer", "#app"]) $(s).hidden = s !== id; }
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
/**
 * Wipe what belongs to the signed-in person and show nothing: the pasted token, the list of pages
 * with its ETag, the page or node shown, tree, header and menus, the catalog, the state and load
 * errors of modules, the notices above a page. Every request still running becomes stale.
 */
function clearSession({ keepOffer = false } = {}) {
  token = null; store("token"); $("#token").value = ""; savedNote = null;
  nav.clear(); moduleFiles.clear(); forgetFeatures(api); forgetListSearch(api); if (!keepOffer) invites.leave();
  catalogPromise = null; loadedModules.clear(); wired.clear(); moduleTexts.clear(); moduleInfo = new Map(); moduleI18n = new Map(); noTemplate = new Set(); moduleTemplate = new Map(); moduleVersions = new Map(); lastAction = null; treeAfterChange.clear(); clearTimeout(treeTimer); roomMarks.reset(); roomTypesRead = null;
  $("#module-templates").replaceChildren(); $("#module-errors").replaceChildren(); $("#module-errors").hidden = true;
  current = null; $("#search").value = ""; searchResults?.abort(); $("#new").hidden = true; workButtons = []; mySettings = []; settingsRead = null; $("#pages").replaceChildren(); $("#more-pages").replaceChildren(); $("#more").hidden = true; $("#self-pages").replaceChildren();
  $("#tree").replaceChildren(); aspectList = []; $("#user").textContent = "";
  $("#view").hidden = true; $("#hint").hidden = false; delete $("#view").dataset.module;
  for (const s of ["#title", "#meta", "#summary", "#tabs", "#panels"]) $(s).replaceChildren();
  closeMenu(); hidePage();
}
/**
 * Sign-out and a 401: clearSession, then the sign-in screen. An invitation's offer shown needs no
 * session: a 401 of a start still running clears the session but leaves the offer standing.
 */
function resetSession() {
  const keepOffer = invites.offering();
  clearSession({ keepOffer });
  if (!keepOffer) show("#login");
}
$("#login form").addEventListener("submit", async (ev) => {
  ev.preventDefault();
  // a new sign-in starts from nothing (also overtaking a start still running); the field is
  // emptied with the rest of the session, so its value is read first
  const pasted = $("#token").value.trim();
  clearSession();
  token = pasted;
  $("#login-error").textContent = "";
  try { await start(); }
  catch (e) { show("#login"); $("#login-error").textContent = e.error_id === "auth.not_signed_in" ? T("The token was not accepted.") : startError(e, T); }
});
$("#logout").addEventListener("click", () => signOut());
// the menus of the header (person menu, "More") close with Escape and with a click elsewhere
const MENUS = ["#person", "#more"];
document.addEventListener("keydown", (e) => {
  if (e.key !== "Escape") return;
  for (const m of MENUS.map($)) if (m.open) { m.open = false; m.querySelector("summary").focus(); }
});
document.addEventListener("click", (e) => { for (const m of MENUS.map($)) if (!m.contains(e.target)) m.open = false; });
/** Close the menus of the header (each a <details>). */
function closeMenu() { for (const m of MENUS.map($)) m.open = false; }
// Light/Dark is an entry of the person menu
// a person menu opened after a failed read of the tabs of My settings asks again
$("#person").addEventListener("toggle", () => { if ($("#person").open && !$("#app").hidden && !mySettings.length) readSettings().catch(() => {}); });
$("#theme-toggle").addEventListener("click", () => { dark = !dark; store("dark", dark ? "1" : "0"); applyTheme(); closeMenu(); $("#user").focus(); });

// ---- tree --------------------------------------------------------------------------------
/** Entry data of every tree item, so a click or a link can find it again. */
const info = new WeakMap();

function treeItem(aspect, entry, parentName, key) {
  // plain text as label: the tree only reacts to clicks whose target is the tree item itself
  const item = el("fluent-tree-item", {}, entry.displayName, entry.count != null ? el("span", { slot: "aside", class: "count" }, entry.count) : null);
  info.set(item, { aspect, entry, parentName, key });
  roomMarks.mark(item, entry);
  if (!entry.file) {
    item.append(el("fluent-tree-item", { slot: "item", class: "placeholder" }, T("Loading…")));
    // expanded: its children are read, and the rooms below that a new reading passed over are marked
    item.addEventListener("toggle", (ev) => { if (ev.target === item && item.expanded) { expand(item); roomMarks.reveal(item.querySelectorAll("fluent-tree-item")); } });
  }
  return item;
}

/**
 * The protection of the rooms the trees show (lib/room-protect.js): read once per room while the
 * tree is shown, a few at a time, only for entries that are rooms (base:Room and the module types
 * that are rooms, from the catalog) and only where the server has `room-protect`; a read that
 * fails shows nothing. Answers of an older generation (before a new reading, a new start or a
 * sign-out) are dropped.
 */
const protectMarks = new ProtectionCache(api, (a) => hasFeature(a, PROTECT_FEATURE));
/** The room types of the catalog, read once (only on a server with the feature); base:Room alone when it cannot be read. */
let roomTypesRead = null;
const roomTypesOnce = () => (roomTypesRead ??= hasFeature(api, PROTECT_FEATURE)
  .then((yes) => (yes ? catalogOnce().then(roomTypes, () => { roomTypesRead = null; return ROOM_ONLY; }) : ROOM_ONLY), () => { roomTypesRead = null; return ROOM_ONLY; }));
/** Whether a tree item is not shown: an entry above it is collapsed. */
const underCollapsed = (item) => { for (let p = item.parentElement; p; p = p.parentElement) if (p.localName === "fluent-tree-item" && !p.expanded) return true; return false; };
/**
 * A lock after the name of a tree item whose room is protected (text for screen readers; no
 * tooltip: the lock takes no clicks, so that a click on it reaches the entry, see index.html).
 */
function putProtectMark(item, on) {
  const had = item.querySelector(":scope > .protect-mark");
  if (!on) { had?.remove(); return; }
  if (had) return;
  item.insertBefore(el("span", { slot: "end", class: "protect-mark" },
    el("span", { "aria-hidden": "true" }, "🔒"), el("span", { class: "sr-only" }, ` ${T("write-protected")}`)), item.querySelector(":scope > [slot=\"item\"]"));
}
const roomMarks = new RoomMarks(protectMarks, { rooms: roomTypesOnce, put: putProtectMark, entryOf: (item) => info.get(item)?.entry ?? null, hidden: underCollapsed });
/** A protection may have changed: the marks of the rooms in every tree shown (the frame's and those of pages) are read anew. */
function remarkRooms() { roomMarks.remark(document.querySelectorAll("fluent-tree-item")); }
/** The protection of one room is read again where the trees show it. */
function remarkRoom(id) {
  if (!id) return;
  roomMarks.drop(id);
  const key = String(id).toLowerCase();
  // shown: marked now; under a collapsed entry: marked once shown (a lock there may be stale)
  for (const item of document.querySelectorAll("fluent-tree-item")) if (String(info.get(item)?.entry?.id ?? "").toLowerCase() === key) {
    if (underCollapsed(item)) roomMarks.defer(item); else roomMarks.mark(item);
  }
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
/** The key of a tree item: the one it was made with, else from its entry. */
const itemKey = (c) => info.get(c).key ?? entryKey(info.get(c).entry);
/** Whether the focus may move to what was loaded: it is nowhere, or still within `box`. */
const focusFree = (box) => { const a = document.activeElement; return !a || a === document.body || !!box?.contains(a); };
/** The entries a tree item shows (not its placeholders or "Load more"). */
const entriesOf = (item) => [...item.children].filter((c) => info.get(c)?.entry);
/** Mark a tree item as loading while one of its reads runs (`i.busy` counts them). */
const busyMark = (item, i) => { if (i.busy) item.setAttribute("aria-busy", "true"); else item.removeAttribute("aria-busy"); };
/** "(empty)" under a tree item that shows no entries and whose list has ended. */
function emptyMark(item, i) {
  item.querySelectorAll(":scope > .placeholder").forEach((x) => x.remove());
  if (i.next == null && !entriesOf(item).length) item.append(el("fluent-tree-item", { slot: "item", class: "placeholder empty" }, T("(empty)")));
}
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
  i.busy = (i.busy ?? 0) + 1; i.dirty = false; busyMark(item, i);
  try {
    // as many rows as were loaded, following the server's cursor
    const want = Math.max(1, i.loadedTo ?? 0);
    const { rows: page, next } = await readChildren(i.aspect, i.entry.node, { until: (rs) => rs.length >= want, maxPages: Math.ceil(want / PAGE) + 20 });
    if (!item.isConnected) return;
    // read only in part (the page cap was reached first): what was not read again is not gone
    const whole = next == null || page.length >= want;
    const kids = entriesOf(item);
    const byKey = new Map(kids.map((c) => [itemKey(c), c]));
    const occ = new Map(), keys = rowKeys(page, occ);
    const fresh = new Map(page.map((e, n) => [keys[n], e]));
    // an entry gone is removed, unless the node shown is it or lies below it
    const shown = current?.entry;
    const holdsShown = (c) => !!shown && [c, ...c.querySelectorAll("fluent-tree-item")].some((x) => info.get(x)?.entry === shown);
    const listed = new Set(keys);
    const m = matchEntries([...byKey.keys()], keys, new Set([...byKey].filter(([k, c]) => !listed.has(k) && (!whole || holdsShown(c))).map(([k]) => k)));
    for (const k of m.remove) byKey.get(k).remove();
    const more = item.querySelector(":scope > .more");
    let prev = null;
    for (const k of m.order) {
      const e = fresh.get(k);
      let c = byKey.get(k);
      if (c) {
        const was = info.get(c).entry;
        const kind = (x) => JSON.stringify([x.id ?? null, x.type ?? null, x.types ?? null, x.coincident ?? null]);
        const moved = kind(was) !== kind({ ...was, ...e });
        Object.assign(was, e);
        // its protection is read again only when the entry is another room or of other types now
        // (a change of protection is followed by a remark, which reads the marks anew)
        if (moved && e.id) { roomMarks.drop(e.id); roomMarks.mark(c); }
        const text = [...c.childNodes].find((n) => n.nodeType === 3);
        if (text && text.data !== e.displayName) text.data = e.displayName;
        const count = c.querySelector(":scope > .count");
        if (e.count != null) { if (!count) c.append(el("span", { slot: "aside", class: "count" }, e.count)); else if (count.textContent !== String(e.count)) count.textContent = e.count; }
        else count?.remove();
      } else c = Object.assign(treeItem(i.aspect, e, i.entry.name, k), { slot: "item" });
      // in the server's order; an item is moved only when it is not in place already
      const at = prev ? prev.nextElementSibling : item.querySelector(":scope > fluent-tree-item");
      if (at !== c) item.insertBefore(c, at ?? more);
      prev = c;
    }
    i.loadedTo = page.length; i.next = next; i.occ = occ;
    // a list that ends now has no "Load more"; one that grew past a page gets one
    if (next == null) more?.remove();
    else if (more) more.textContent = moreText(item);
    else item.append(moreItem(item));
    emptyMark(item, i);
  } catch { /* the tree stays as it was */ }
  finally { i.busy--; busyMark(item, i); if (!i.busy && i.dirty) refreshItem(item); }
}

/** The text of "Load more" under a tree item, with the number of entries shown. */
const moreText = (item) => T("Load more ({n} shown)…").replace("{n}", entriesOf(item).length);

/** "Load more" under a tree item: reads on after what is loaded at the time of the click. */
function moreItem(item) {
  const i = info.get(item);
  const more = el("fluent-tree-item", { slot: "item", class: "more" }, moreText(item));
  // not while the item loads or is matched: the cursor is only known after that. The focus moves
  // from here to the first entry added, else to the new "Load more", else to the item.
  const go = () => {
    if (i.busy) return;
    const focused = document.activeElement === more;
    more.textContent = "Loading…";
    // the focus is not taken from where the person moved it meanwhile
    expand(item, true).then((first) => { if (focused && focusFree(item)) (first ?? item.querySelector(":scope > .more") ?? item).focus(); });
  };
  more.addEventListener("click", (ev) => { ev.stopPropagation(); go(); });
  // Enter and Space load (Space does not select it); the tree does not see these keys
  more.addEventListener("keydown", (ev) => { if (ev.key !== "Enter" && ev.key !== " ") return; ev.preventDefault(); ev.stopPropagation(); go(); });
  info.set(more, { more: true });
  return more;
}

/**
 * Load the children of a tree item; with `more` the next page after what is loaded. Resolves to
 * the first tree item added, or null.
 */
async function expand(item, more = false) {
  const i = info.get(item);
  if (i.loaded && !more) return null;
  i.loaded = true;
  // the read running, so that one who needs its entries can wait for it (`<base-aspect-tree>`)
  const run = expandRead(item, i, more);
  i.reading = run;
  try { return await run; } finally { if (i.reading === run) i.reading = null; }
}
async function expandRead(item, i, more) {
  i.busy = (i.busy ?? 0) + 1; busyMark(item, i);
  let first = null;
  try {
    // an empty page with a cursor reads on (at most 20 pages per click)
    const pos = more ? i.loadedTo ?? 0 : 0;
    const { rows: page, next } = await readChildren(i.aspect, i.entry.node, { cursor: more ? i.next : null, pos, until: (rs) => rs.length > 0 });
    item.querySelectorAll(":scope > .placeholder, :scope > .more").forEach((x) => x.remove());
    // an entry already shown (the list moved meanwhile) is not added twice
    const shownKeys = new Set(entriesOf(item).map(itemKey));
    if (!more || !i.occ) i.occ = new Map();
    const keys = rowKeys(page, i.occ);
    for (const [n, c] of page.entries()) {
      const k = keys[n];
      if (shownKeys.has(k)) continue;
      shownKeys.add(k);
      const added = Object.assign(treeItem(i.aspect, c, i.entry.name, k), { slot: "item" });
      item.append(added); first ??= added;
    }
    i.loadedTo = pos + page.length; i.next = next;
    if (next != null) item.append(moreItem(item));
    emptyMark(item, i);
  } catch (e) {
    const m = more && item.querySelector(":scope > .more");
    // a failed "Load more" stays and can be clicked again; what is loaded stays loaded
    if (m) m.textContent = `${moreText(item)} ${T("Error: {e}").replace("{e}", () => e.message)}`;
    else {
      i.loaded = false;
      item.querySelectorAll(":scope > .placeholder").forEach((x) => (x.textContent = T("Error: {e}").replace("{e}", () => e.message)));
    }
  } finally { i.busy--; busyMark(item, i); if (!i.busy && i.dirty && i.loaded) refreshItem(item); }
  return first;
}

// Pages open by activation, not by a change of the selection: a click on their entry (leaf, group,
// the node Administration) or Enter on it, also when the entry is selected already; one gesture
// opens once. Nodes of aspects open when the person selects them (`change`), not when the frame does;
// the node entry still selected while a page opened for it is shown shows its node again when
// activated (it reports no `change`). Space only selects: an entry of a page selected by it opens
// nothing, and the tree goes back to what is shown.
/** Selections the frame set itself (item -> value): the `change` they cause opens nothing. */
const frameSet = new WeakMap();
/** The entry the tree selects for what is shown (null: none); set by the frame and by the person's selection of a node. */
let treeShown = null;
// a gesture of the person: a selection the frame set on this entry earlier is forgotten, so that
// the `change` it causes is the person's even if the component never reported the frame's own
const activation = treeActivation($("#tree"), {
  pageOf: (item) => info.get(item)?.page ?? null, open: (page) => openPageSafe(page, { push: true }),
  entry: (item) => {
    const i = info.get(item);
    if (item.selected && !$("#page").hidden && i?.entry && !i.page && !i.more) { if (leaveRefused()) { treeBack(); return; } treeShown = item; select(i.aspect, i.entry, i.parentName); }
  },
  acting: (item) => frameSet.delete(item),
});
$("#tree").addEventListener("change", (ev) => {
  const item = ev.target?.closest?.("fluent-tree-item") ?? null;
  if (!item) return;
  if (!personSelected(item)) return;
  if (!item.selected) return;
  const i = info.get(item);
  if (i?.page) { if (!activation.activated(item)) selectInTree(treeShown?.isConnected ? treeShown : null); return; }
  if (!i || i.more || !i.entry) return;
  // uploads still running on the page shown: declined, the tree goes back to what is shown
  if (leaveRefused()) { treeBack(); return; }
  treeShown = item;
  select(i.aspect, i.entry, i.parentName);
});
/** Select one tree entry (or none) as the frame, with the groups above it expanded; this opens nothing. */
function selectInTree(target) {
  treeShown = target;
  markSelected($("#tree"), target);
}
/** Select one entry of `tree` (or none) without the person: the `change` it causes is ignored (frameSet). */
function markSelected(tree, target) {
  const set = (item, value) => { if (item.selected !== value) { frameSet.set(item, value); item.selected = value; } };
  // the property, not the attribute: the component reflects it later
  for (const item of tree.querySelectorAll("fluent-tree-item")) if (item !== target && item.selected) set(item, false);
  if (!target) return;
  for (let p = target.parentElement; p?.localName === "fluent-tree-item"; p = p.parentElement) p.expanded = true;
  set(target, true);
}
/** Whether a selection in `tree` is the person's: not one the frame set itself (that mark is taken). */
function personSelected(item) {
  if (frameSet.has(item) && frameSet.get(item) === item.selected) { frameSet.delete(item); return false; }
  return true;
}
/** The tree entry selected (null: none). */
const selectedInTree = () => [...$("#tree").querySelectorAll("fluent-tree-item")].find((item) => item.selected) ?? null;

// ---- frame web components (modules rely on them) ------------------------------------------
const ICONS = {
  node: '<svg width="20" height="20" viewBox="0 0 20 20" fill="currentColor"><path d="M2 5.5A1.5 1.5 0 0 1 3.5 4h4l1.5 1.5h7.5A1.5 1.5 0 0 1 18 7v7.5a1.5 1.5 0 0 1-1.5 1.5h-13A1.5 1.5 0 0 1 2 14.5z"/></svg>',
  object: '<svg width="20" height="20" viewBox="0 0 20 20" fill="currentColor"><path d="M4 3.5A1.5 1.5 0 0 1 5.5 2h9A1.5 1.5 0 0 1 16 3.5v13a1.5 1.5 0 0 1-1.5 1.5h-9A1.5 1.5 0 0 1 4 16.5zM7 6h6v1H7zm0 3h6v1H7zm0 3h4v1H7z"/></svg>',
  file: '<svg width="20" height="20" viewBox="0 0 20 20" fill="currentColor"><path d="M5 2h6l4 4v10.5A1.5 1.5 0 0 1 13.5 18h-8A1.5 1.5 0 0 1 4 16.5v-13A1.5 1.5 0 0 1 5.5 2zm6 1v3h3z"/></svg>',
  // a seat of a room (a seat group in a list): a chair
  seat: '<svg width="20" height="20" viewBox="0 0 20 20" fill="currentColor"><path d="M6 2.5A1.5 1.5 0 0 1 7.5 1h5A1.5 1.5 0 0 1 14 2.5V10h1a1 1 0 0 1 1 1v1.5a1 1 0 0 1-1 1h-.5V18h-1.5v-4.5h-7V18H5.5v-4.5H5a1 1 0 0 1-1-1V11a1 1 0 0 1 1-1h1z"/></svg>',
};

/**
 * <base-list-view>: items with icon, display name and a secondary line; paged with T("Load more"),
 * selectable with mouse and keyboard; fires `open` with the item.
 * Set `source = async (offset, limit) => items` (item: {displayName, secondary?, badge?, icon?}):
 * "Load more" while a page is full. A list paged by key answers `{ items, next }` instead: `next`
 * comes back as the third argument (null for the first page) and "Load more" is offered while it
 * is not null, also after a short page. An answer that comes after a reload is dropped
 * (lib/paging.js, listPager). `ready` is the promise of the first page of the current source:
 * `{ items, more }`, `{ error }`, or null when another source came meanwhile (the search slot
 * above a list waits for it, see searchableList).
 * `filter` (a predicate over the loaded items, null: all) hides the rows it rejects without asking
 * the server, also those "Load more" adds; `loaded` is every item loaded. A page added under a
 * filter fires `filtered` (detail: { n, loaded }), so that a slot can count anew.
 */
class BaseListView extends HTMLElement {
  pageSize = 50;
  _filter = null;
  get loaded() { return this.items ?? []; }
  get filter() { return this._filter; }
  set filter(fn) { this._filter = typeof fn === "function" ? fn : null; this.applyFilter(); }
  /** Hide the rows the filter rejects; the row that takes the focus (tabindex 0) is a shown one,
   *  and the line below the list counts the rows shown. */
  applyFilter() {
    if (!this.ul) return;
    const lis = [...this.ul.children];
    for (const li of lis) { li.hidden = !!this._filter && !this._filter(li._item); if (li.hidden) li.tabIndex = -1; }
    const shown = lis.filter((li) => !li.hidden);
    if (shown.length && !shown.some((li) => li.tabIndex === 0)) shown[0].tabIndex = 0;
    // while a page loads the line is a spinner, after an error the error: the next page counts
    this.foot?.querySelector(".lv-count")?.replaceWith(this.countLine());
  }
  /** The line below the list: "{n} shown", under a filter "{n} of {m} shown", or "No entries.". */
  countLine() {
    const m = this.items?.length ?? 0;
    if (!m) return el("span", { class: "lv-count empty" }, T("No entries."));
    if (!this._filter) return el("span", { class: "lv-count gv-info" }, T("{n} shown").replace("{n}", m));
    return el("span", { class: "lv-count gv-info" }, fill(T("{n} of {m} shown"), { n: this.items.filter(this._filter).length, m }));
  }
  set source(fn) {
    // the old source's answers still on their way are dropped
    this.pager?.reset();
    this._source = fn;
    this.pager = listPager((...a) => fn(...a), () => this.pageSize);
    this.ready = this.reload();
  }
  async reload() {
    this.pager?.reset();
    this.items = []; this.replaceChildren(this.ul = el("ul", { class: "lv", role: "listbox", "aria-label": this.getAttribute("label") || T("List") }), this.foot = el("div", { class: "lv-foot" }));
    this.ul.addEventListener("keydown", (ev) => this.key(ev));
    return this.pager ? this.more() : null;
  }
  async more() {
    const focused = !!this.foot.querySelector("fluent-button") && this.foot.contains(document.activeElement);
    this.foot.replaceChildren(el("fluent-spinner", { size: "tiny" }));
    this.ul.setAttribute("aria-busy", "true");
    const ul = this.ul, foot = this.foot, pager = this.pager;
    let r;
    try { r = await pager.more(); }
    catch (e) {
      // a request aborted because a newer one replaced it: that one shows
      if (aborted(e) || this.ul !== ul || this.pager !== pager) return null;
      ul.removeAttribute("aria-busy"); foot.replaceChildren(errorView(e, "span"));
      return { error: e };
    }
    if (!r || this.pager !== pager || this.ul !== ul) return null; // a reload or another source came meanwhile
    ul.removeAttribute("aria-busy");
    const page = r.items, before = this.items.length;
    for (const it of page) {
      const li = el("li", { role: "option", tabindex: this.items.length ? "-1" : "0", "aria-selected": "false" },
        el("span", { class: "icon" }), el("span", { class: "primary" }, it.displayName),
        it.badge != null ? el("span", { class: "badge" }, it.badge) : null, el("span", { class: "secondary" }, it.secondary || ""));
      li.querySelector(".icon").innerHTML = ICONS[seatGroupIcon(it)] || ICONS.object;
      li.addEventListener("click", () => this.choose(li, it, true));
      li._item = it;
      this.items.push(it); this.ul.append(li);
    }
    if (this._filter) {
      this.applyFilter();
      this.dispatchEvent(new CustomEvent("filtered", { detail: { n: this.items.filter(this._filter).length, loaded: this.items.length } }));
    }
    this.foot.replaceChildren(this.countLine(),
      r.more ? el("fluent-button", { size: "small", onclick: () => this.more() }, T("Load more")) : "");
    // after "Load more" the focus goes to the first row added that is shown, else to the new
    // "Load more", else (the last page, all its rows filtered out) to the last row shown, else
    // to the list itself: never to nothing
    if (focused && focusFree(this.foot)) {
      const lis = [...this.ul.children], btn = this.foot.querySelector("fluent-button");
      const li = lis.slice(before).find((x) => !x.hidden) ?? (btn ? null : lis.filter((x) => !x.hidden).pop());
      if (li) { for (const x of lis) x.tabIndex = -1; li.tabIndex = 0; li.focus(); }
      else if (btn) btn.focus();
      else { this.ul.tabIndex = -1; this.ul.focus(); }
    }
    return r;
  }
  choose(li, it, open) {
    this.ul.querySelectorAll("li").forEach((x) => { x.setAttribute("aria-selected", x === li ? "true" : "false"); x.tabIndex = x === li ? 0 : -1; });
    li.focus();
    if (open) this.dispatchEvent(new CustomEvent("open", { detail: it }));
  }
  key(ev) {
    const lis = [...this.ul.children].filter((li) => !li.hidden), i = lis.indexOf(document.activeElement);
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
 * `filter` (a predicate over the rows of the page shown, null: all) shows only the rows it keeps,
 * without asking the server; paging and the download still cover every row. `loaded` is the rows
 * of the page (none after a page failed); `loading`: a page is on its way (a filter set meanwhile
 * applies when it arrives). A page shown under a filter fires `filtered` (detail: { n, loaded }),
 * a page that failed under a filter `filtered` with { error } (setting `filter` fires nothing).
 */
class BaseGridView extends HTMLElement {
  pageSize = 25; offset = 0; sort = null; desc = false; _filter = null; last = null; loading = false;
  get loaded() { return this.last?.rows ?? []; }
  get filter() { return this._filter; }
  /** The old page is not drawn anew while the next one loads: that one comes with the filter. */
  set filter(fn) { this._filter = typeof fn === "function" ? fn : null; if (this.last && !this.loading) this.render(this.last); }
  set source(fn) { this._source = fn; this.offset = 0; this.last = null; this.ready = this.load(); }
  async load() {
    const bar = el("div", { class: "gv-bar" },
      this.info = el("span", { class: "gv-info" }, T("Loading…")), el("span", { class: "spacer" }),
      el("fluent-button", { size: "small", onclick: () => this.export("xlsx") }, T("Download as XLSX")),
      el("fluent-button", { size: "small", onclick: () => this.export("csv") }, T("Download as CSV")));
    const page = el("div", { class: "lv-foot" },
      this.prev = el("fluent-button", { size: "small", onclick: () => { this.offset = Math.max(0, this.offset - this.pageSize); this.fill(); } }, T("Previous")),
      this.next = el("fluent-button", { size: "small", onclick: () => { this.offset += this.pageSize; this.fill(); } }, T("Next")));
    this.replaceChildren(el("div", { class: "gv" }, bar, this.tableBox = el("div"), page));
    return this.fill();
  }
  /** Shows the page at `offset`; resolves to its answer `{ rows, total }`, `{ error }`, or null
   *  when another source or page came meanwhile. */
  async fill() {
    let r;
    const src = this._source, seq = this.seq = (this.seq ?? 0) + 1;
    this.loading = true;
    try { r = await src({ offset: this.offset, limit: this.pageSize, sort: this.sort, desc: this.desc }); }
    catch (e) {
      if (seq === this.seq) this.loading = false;
      if (aborted(e) || seq !== this.seq) return null;
      this.last = null; this.tableBox.replaceChildren(errorView(e));
      if (this._filter) this.dispatchEvent(new CustomEvent("filtered", { detail: { error: e } }));
      return { error: e };
    }
    if (seq !== this.seq) return null;
    this.loading = false;
    this.last = r;
    this.render(r);
    if (this._filter) this.dispatchEvent(new CustomEvent("filtered", { detail: { n: r.rows.filter(this._filter).length, loaded: r.rows.length } }));
    return r;
  }
  /** The table of the answer `r`, only the rows the filter keeps; the line and paging count all.
   *  A filter that keeps none leaves the header (sorting stays) and says so. */
  render(r) {
    const rows = this._filter ? r.rows.filter(this._filter) : r.rows;
    const head = el("tr", {}, this.columns.map((c, i) => el("th", { onclick: () => this.sortBy(i), "aria-sort": this.sort === i ? (this.desc ? "descending" : "ascending") : "none" },
      c, this.sort === i ? el("span", { class: "dir" }, this.desc ? "▼" : "▲") : null)));
    const body = rows.map((row) => el("tr", { onclick: () => this.dispatchEvent(new CustomEvent("open", { detail: row })) },
      (row.cells.length ? row.cells : [row.displayName]).map((c) => el("td", {}, fmt(c)))));
    if (!r.rows.length) this.tableBox.replaceChildren(el("p", { class: "empty" }, T("No entries.")));
    else this.tableBox.replaceChildren(el("table", {}, el("thead", {}, head), el("tbody", {}, body)),
      rows.length ? "" : el("p", { class: "empty" }, T("No match among the loaded rows.")));
    this.info.textContent = r.total ? fill(T("{from}–{to} of {total}"), { from: this.offset + 1, to: this.offset + r.rows.length, total: r.total }) : T("0 rows");
    this.prev.disabled = this.offset === 0; this.next.disabled = this.offset + r.rows.length >= r.total;
  }
  sortBy(i) { if (this.sort === i) this.desc = !this.desc; else { this.sort = i; this.desc = false; } this.offset = 0; this.fill(); }
  async export(format) {
    this.info.textContent = T("Exporting {format}…").replace("{format}", format.toUpperCase());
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
  out.addEventListener("open", (ev) => { location.hash = pageAddress({ a: "_id", n: `o:${ev.detail}` }); });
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
    // the link to a protecting room under a refusal: beside the message, not in its live region
    // (a link that comes later would say the refusal again)
    this.roomLine = el("span", { class: "action-room" });
    this.out = actionResult(this.getAttribute("op"), this.api);
    this.append(this.btn, this.msg, this.roomLine, this.out);
    if (this._pending !== undefined) { this.out.result = this._pending; this._pending = undefined; }
  }
  /** Show an answer of the operation (also after the frame showed the node again). */
  set result(answer) { if (this.out) this.out.result = answer; else this._pending = answer; }
  async run() {
    const name = splitOp(this.getAttribute("op"));
    if (!name) { this.msg.textContent = "op must be module/op"; this.roomLine.replaceChildren(); return; }
    const [module, op] = name;
    // the question in the user's language: data-confirm-label names a text of the module
    const question = confirmText(this.getAttribute("data-confirm-label"), this.getAttribute("confirm"), textsOf(module));
    if (question && !window.confirm(question)) return;
    let params = {};
    try { params = fillParams(JSON.parse(this.getAttribute("params") || "{}"), this.context); }
    catch { this.msg.textContent = "params is not JSON"; this.roomLine.replaceChildren(); return; }
    this.btn.disabled = true; this.msg.textContent = "…"; this.roomLine.replaceChildren(); this.result = null;
    this.dispatchEvent(new CustomEvent("started", { bubbles: true }));
    try {
      const r = await this.api(`/v1/modules/${encodeURIComponent(module)}/ops/${encodeURIComponent(op)}`, { method: "POST", headers: { "Content-Type": "application/json", "Idempotency-Key": globalThis.crypto?.randomUUID?.() ?? `${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}` }, body: JSON.stringify(params) });
      // JSON or text; a success without a body is an empty answer ("Done."), an unreadable body none
      const result = answerOf(await r.text().catch(() => null));
      this.msg.textContent = "";
      this.result = result;
      this.dispatchEvent(new CustomEvent("done", { detail: result, bubbles: true }));
    } catch (e) {
      this.msg.replaceChildren(errorView(e, "span", { link: false }));
      this.roomLine.replaceChildren(refusalRoom(e, this.context?.id ?? null) ?? "");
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
/** What GET /v1/modules says about a module's template file (`template`: true, false or absent). */
let moduleTemplate = new Map();
/** The version of every module as GET /v1/modules reported it (a changed one asks for a reload). */
let moduleVersions = new Map();
/** Take an answer of GET /v1/modules: browser code, texts, template files, versions. */
function applyModules(mods) {
  moduleInfo = new Map(mods.filter((m) => m.active && m.ui).map((m) => [m.name, { ui: m.ui, i18n: m.i18n ?? {} }]));
  // texts also of modules without browser code (templates, actions, tool pages), where the server sends them
  moduleI18n = new Map(mods.filter((m) => m.active && m.i18n).map((m) => [m.name, m.i18n]));
  noTemplate = new Set(mods.filter((m) => m.template === false).map((m) => m.name));
  moduleTemplate = new Map(mods.map((m) => [m.name, m.template]));
  moduleVersions = new Map(mods.map((m) => [m.name, m.version ?? null]));
  moduleTexts.clear();
}
/**
 * The load of every module begun in this session: a second call waits for the first (also a page
 * that needs the module while it loads). A template file that could not be fetched is named in the
 * error bar and asked for again at the next trigger; a load of a previous session adds nothing.
 */
const moduleFiles = keptLoads(loadModuleNow);
const loadModule = (ns) => moduleFiles.load(ns);
async function loadModuleNow(ns) {
  const session = nav.session;
  const gone = () => session !== nav.session;
  loadedModules.add(ns);
  let failure = null;
  if (!noTemplate.has(ns)) {
    try {
      const r = await fetch(`modules/${encodeURIComponent(ns)}.html`, { cache: "no-cache" });
      if (gone()) return;
      if (r.ok) {
        const doc = new DOMParser().parseFromString(await r.text(), "text/html");
        if (gone()) return;
        // appended only when all are read: a failure halfway leaves none behind for the next attempt
        const take = [];
        for (const t of doc.querySelectorAll("template[data-aspect][data-type], template[data-page]")) {
          // code belongs in the module's components (ui/*.ts); code inside a snippet is allowed but strongly
          // discouraged, because the snippet is cloned for every object: warn, keep it
          const code = [...t.content.querySelectorAll("script, iframe, object, embed")].length +
            [...t.content.querySelectorAll("*")].filter((x) => [...x.attributes].some((a) => /^on/i.test(a.name) || /^\s*javascript:/i.test(a.value))).length;
          if (code) console.warn(`i3cm: modules/${ns}.html: ${code} element(s) with code in template ${t.dataset.page ?? `${t.dataset.aspect}/${t.dataset.type}`}; put code into a component (ui/*.ts)`);
          // a module brings only its own pages
          if (t.dataset.page != null && t.dataset.page !== ns) { console.warn(`i3cm: modules/${ns}.html: page template of another module (${t.dataset.page}) ignored`); continue; }
          take.push(document.importNode(t, true));
        }
        $("#module-templates").append(...take);
      // a module without a template file that does not say so (`template` unknown) is not an error
      } else if (r.status !== 404 || moduleTemplate.get(ns) === true) failure = new ApiError(r.status, {});
    } catch (e) { if (gone()) return; failure = e; }
    barMessage(`file:${ns}`, failure ? `${T("The file of module {module} could not be loaded:").replace("{module}", ns)} ${describeFailure(failure, T)}` : null);
  }
  // browser code: no silent fallback; a module whose code does not load says so
  const info = moduleInfo.get(ns);
  if (info?.ui && !gone()) {
    try { await import(`./modules/${encodeURIComponent(ns)}/${encodeURIComponent(info.ui)}`); }
    catch (e) { if (!gone()) moduleFailed(ns, e); }
  }
  // asked for again at the next trigger
  if (failure) { loadedModules.delete(ns); throw failure; }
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
/**
 * An error as shown in the frame: the message and, below it, the next step (`hint`); a refusal
 * `room.protected` also links the protecting room (components/room-protect.js) unless `link` is
 * false (the caller puts it elsewhere).
 */
function errorView(e, tag = "div", { link = true } = {}) {
  const hint = e?.hint ?? null;
  return el(tag, { class: "error" }, e?.message ?? String(e), hint ? el("div", { class: "error-hint" }, hint) : null, link ? refusalRoom(e) : null);
}
/** The link to the protecting room under a refusal `room.protected` (not for `self`), or null. */
const refusalRoom = (e, self = null) => protectedRefusal(e, { api, t: T, lang: navigator.language || "en", self });
// a form of an operation (in a page, a snippet, or put in later by module code) asks for its wiring
// when it is connected, as <base-action> is wired (actionResult): the api, the frame's texts, the
// texts of the module of its operation, "Open" through the address and the frame's download; a
// picker of its own gets the api and the texts. This is the only place that wires them
wireOperationForms(document, { api, t: T, textsOf, save: (blob, name) => (save(blob, name), true) });
function wireModules(root, context) {
  const lang = navigator.language || "en";
  const t = textsOf;
  for (const w of [...wired]) if (!w.isConnected) wired.delete(w);
  wire(root, (e) => { wired.add(e); return { api, context, lang, theme: dark ? "dark" : "light", t: t(nsOf(e.localName)), catalog: catalogOnce }; });
}
// a component wrote: show the current state again
document.addEventListener("i3cm-changed", (ev) => {
  // the protection of a room changed: it writes no version and reads itself again; the node is not
  // shown anew, only the marks in the trees, the other blocks of protection and what the Details
  // tab offers are read again (also while a page or a form is shown)
  const source = ev.composedPath?.()[0] ?? ev.target;
  if (source?.localName === "base-room-protect") {
    remarkRooms();
    // the other blocks of protection shown (the Details and a template may show the same room, or
    // one below it) read themselves again; the Details tab what the caller may do with its object
    for (const b of document.querySelectorAll("base-room-protect")) if (b !== source) Promise.resolve(b.load()).catch(() => {});
    detailsChanged?.();
    return;
  }
  // a seat left in My seats can take pages away: the list is checked again
  if ((ev.composedPath?.()[0] ?? ev.target)?.localName === "base-my-seats") { nav.recheck({ after: true }).catch(() => {}); return; }
  if (!$("#page").hidden) return;
  // an open form keeps its edits and its lock: only its own save shows the object again
  const form = formOpen();
  if (form && !form.contains(ev.target) && ev.target !== form) return;
  if (!current) return;
  const { aspect, entry, parentName } = current;
  treeAfterWrite(aspect, entry);
  // a block of seats a module put into its template reads its seats again itself: showing the
  // node anew would take its focus and its announcement
  if ((ev.composedPath?.()[0] ?? ev.target)?.localName === "base-room-seats") return;
  select(aspect, entry, parentName);
});
/** After a write on the node shown: the tree too, names and counts of the entries that show the
 *  node, and what lies below it; writes in quick succession (a component that saves as one types)
 *  read the tree once. */
function treeAfterWrite(aspect, entry) {
  const id = entry.id ?? (entry.node?.startsWith("o:") ? entry.node.slice(2) : null);
  for (const item of refreshPlan(unknownWrite(id), id, loadedItems(aspect, entry)).reload) treeAfterChange.add(item);
  clearTimeout(treeTimer);
  // the marks of protected rooms too: a write may have moved a room under a protected one
  treeTimer = setTimeout(() => { const items = [...treeAfterChange]; treeAfterChange.clear(); Promise.all(items.map(refreshItem)).then(remarkRooms); }, 300);
}
// a block of seats a module put into its template or page: the room is gone for the caller after
// a write (the sections of the Details tab handle this themselves); the focus goes to the heading
// of the node, or to the first heading of the page
document.addEventListener("seats-gone", () => {
  // on a page: its first heading that is shown (not inside something hidden), else the page itself
  const shown = (e) => { for (let x = e; x; x = x.parentElement) if (x.hidden) return false; return true; };
  const page = $("#page-content");
  const h = !$("#page").hidden ? [...page.querySelectorAll("h1, h2, h3")].find(shown) ?? page.firstElementChild ?? page : current ? $("#title") : null;
  if (!h) return;
  if (!h.hasAttribute("tabindex")) h.setAttribute("tabindex", "-1");
  h.focus();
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
// ---- pages: of modules (<template data-page="<ns>" data-name="<name>">) and of the frame, by level ----
// The server lists the pages the caller may see (GET /v1/ui/pages); the frame only places them:
// work in the header, own settings in the person menu, the administration levels under Administration.
// What an address shows, the start, the re-checks and the account switch are decided in
// lib/pagenav.js; here they are rendered. A page stands in the place of the detail pane, beside the tree.
function pageTemplates() { return [...$("#module-templates").querySelectorAll("template[data-page]")].map((t) => ({ page: t.dataset.page, name: t.dataset.name, el: t })); }
/**
 * Another view is opened (a page, a node, the search hits, a tool's form): the messages of the view
 * left go from the bar, and so does the error of an earlier invitation.
 */
function viewChanged() { barMessage("open", null); invites.navigated(); }
/** A message in the frame's error bar, one per kind; without text the message of that kind goes. */
function barMessage(kind, text) {
  const bar = $("#module-errors");
  for (const x of [...bar.children]) if (x.dataset.kind === kind) x.remove();
  if (text) bar.append(el("div", { class: "error", "data-kind": kind }, text));
  bar.hidden = !bar.children.length;
}
/** Dropping is not silent: one warning per answer names the entries the frame cannot place. */
function warnDropped(dropped) {
  if (dropped.length) console.warn(`i3cm: GET /v1/ui/pages: ${dropped.length} entr${dropped.length === 1 ? "y" : "ies"} left out (cannot be placed): ${dropped.join(", ")}`);
}
/** The frame's own pages for the whole tenant (the overview of the administration aside). */
const FRAME_PAGES = {
  devices: () => showDevices(),
  "save-conflicts": () => showSaveConflicts(),
  "invite-agent": () => showAgents().catch((e) => barMessage("open", errText(e))),
  drones: () => showDrones(),
  modules: () => showModules(),
};
const nav = pageNav({
  api, fetch: (u, i) => fetch(u, i), base: config.apiBase, headers: () => ({ ...authHeaders(), "Accept-Language": uiLang }),
  history, location, loadModule, templates: pageTemplates, framePages: Object.keys(FRAME_PAGES),
  changed: () => { if (!$("#app").hidden) pagesChanged(); },
  failed: (e) => barMessage("pages", e ? `${T("The list of pages could not be checked:")} ${describeFailure(e, T)}` : null),
  warn: warnDropped, unauthorized: () => resetSession(), readable: () => aspectList,
  settings: () => mySettings.length > 0,
  // while it waits, the page area says so
  readSettings: () => { pageArea().replaceChildren(el("p", { class: "gv-info", "aria-busy": "true" }, T("Loading…"))); return readSettings(); },
});
/** The list changed: navigation and menus anew, the bar of a page that dropped out, a shown overview anew. */
function pagesChanged() {
  renderPages();
  // the overview first: drawn anew it would clear the bar of a page that dropped out
  if (nav.shown === ADMIN_PAGE.key && !$("#page").hidden) showAdmin();
  markShownPage();
}
/** Open a page; a failure is shown in the error bar, never lost. */
function openPageSafe(key, opts) { return openPage(key, opts).catch((e) => { if (e?.status !== 401) barMessage("open", describeFailure(e, T)); }); }
/** The title of a page as the server resolved it (with the module's title where two in one place are equal). */
function pageTitle(p) { return p.label ?? p.title; }
/**
 * The icon of a page (`icon` of the pages answer) as a decorative mask in the colour of the text,
 * or null when the page has none or its address fails the check; the title stays the name.
 */
function pageIcon(p, attrs = {}) {
  const css = iconCss(config.apiBase, p.icon);
  if (!css) return null;
  const s = el("span", { class: "page-icon", "aria-hidden": "true", ...attrs });
  s.style.setProperty("--page-icon", css);
  return s;
}
/**
 * A link to a page (menus, overview); a link to the page already in the address opens it again (no
 * hashchange then). Chosen in a menu, the menu closes and the focus goes to the menu's own button.
 */
function pageLink(p, attrs = {}) {
  const href = pageAddress({ p: p.key });
  return el("a", { href, "data-key": p.key, ...attrs, onclick: (e) => {
    const menu = e.currentTarget.closest("details");
    closeMenu();
    menu?.querySelector("summary")?.focus();
    if (location.hash === href) { e.preventDefault(); openPageSafe(p.key); }
  } }, pageIcon(p), pageTitle(p));
}
/** The buttons of the `work` pages in the answer's order; those that do not fit go into "More". */
let workButtons = [];
/** The tabs of "My settings" (lib/pages.js settingsTabs), read at the start; none: no "My settings". */
let mySettings = [];
let settingsRead = null;
/**
 * Read the tabs of "My settings" from the features of GET /v1/version (lib/features.js, shared with
 * every caller; nothing waits for it but an address of My settings). Resolves to whether there is a
 * tab; rejects when the version could not be read (or drawing the tabs failed). Only a failed read
 * is asked again (when the person menu opens and before the address of My settings is refused); an
 * answer is kept for the session.
 */
function readSettings() {
  const session = nav.session;
  if (settingsRead) return settingsRead;
  const read = settingsRead = serverFeatures(api).then((f) => {
    if (session !== nav.session) return false;
    const tabs = settingsTabs([...f]), had = mySettings.length;
    mySettings = tabs;
    if (tabs.length !== had && !$("#app").hidden) {
      // a header button or menu entry that has the focus keeps it (a button may move into "More")
      const boxes = ["#self-pages", "#pages", "#more-pages"], a = document.activeElement;
      const box = boxes.find((b) => $(b).contains(a)), key = box ? a.closest?.("[data-key]")?.dataset.key : null;
      renderPages();
      if (key) {
        const at = (b) => $(b).querySelector(`[data-key="${CSS.escape(key)}"]`);
        (at(box) ?? boxes.map(at).find(Boolean))?.focus();
      }
    }
    return tabs.length > 0;
  }).catch((e) => {
    if (settingsRead === read) settingsRead = null;
    throw e;
  });
  return read;
}
function renderPages() {
  const { work, self, admin } = placePages(nav.pages, uiLang);
  workButtons = work.map((p) => ({ page: p, button: el("fluent-button", { appearance: "transparent", "data-key": p.key, onclick: () => openPageSafe(p.key, { push: true }) }, pageIcon(p, { slot: "start" }), pageTitle(p)) }));
  fitHeader();
  // "My settings" first in the person menu, when the frame has a tab for it
  const own = mySettings.length && !self.some((p) => p.key === SETTINGS_PAGE.key) ? [{ ...SETTINGS_PAGE, label: T("My settings") }] : [];
  $("#self-pages").replaceChildren(...[...own, ...self].map((p) => pageLink(p, { class: "menu-item" })));
  adminNode(admin);
  markCurrent();
}
/**
 * The node "Administration" at the end of the tree: one child per group (the frame's own pages
 * first, then the modules by title), the pages below; node and groups open the overview. Updated in
 * place: entries that stay keep what is expanded, selected and focused.
 */
function adminNode(groups) {
  const tree = $("#tree");
  let node = tree.querySelector(":scope > .admin-node");
  if (!groups.length) { node?.remove(); return; }
  if (!node) { node = el("fluent-tree-item", { class: "admin-node" }, T("Administration")); info.set(node, { page: ADMIN_PAGE.key }); tree.append(node); }
  else if (node.nextElementSibling) tree.append(node);
  syncItems(node, groups.map((g) => ({
    key: `group:${g.module ?? ""}`, label: g.title ?? T("This tenant"),
    make: () => { const it = setScope(el("fluent-tree-item", { slot: "item" }), g.module); info.set(it, { page: ADMIN_PAGE.key }); return it; },
    kids: g.pages.map((p) => ({ key: `page:${p.key}`, label: pageTitle(p), icon: p, make: () => { const it = el("fluent-tree-item", { slot: "item" }); info.set(it, { page: p.key }); return it; } })),
  })));
}
/**
 * Make the tree items below `parent` those wanted ({key, label, icon, make, kids}), in order, reusing
 * the items there; `icon` (a page) puts its icon in the item's `start` slot.
 */
function syncItems(parent, wanted) {
  const have = new Map([...parent.children].filter((c) => c.localName === "fluent-tree-item" && c.dataset.key).map((c) => [c.dataset.key, c]));
  let prev = null;
  for (const w of wanted) {
    let it = have.get(w.key);
    if (!it) { it = w.make(); it.dataset.key = w.key; }
    have.delete(w.key);
    const label = [...it.childNodes].find((x) => x.nodeType === 3);
    if (!label) it.prepend(w.label); else if (label.data !== w.label) label.data = w.label;
    if (w.icon !== undefined) {
      const was = it.querySelector(":scope > .page-icon"), mark = w.icon && pageIcon(w.icon, { slot: "start" });
      if (!mark) was?.remove();
      else if (!was) it.prepend(mark);
      else if (was.style.getPropertyValue("--page-icon") !== mark.style.getPropertyValue("--page-icon")) was.replaceWith(mark);
    }
    if (w.kids) syncItems(it, w.kids);
    const at = prev ? prev.nextElementSibling : parent.querySelector(":scope > fluent-tree-item");
    if (at !== it) parent.insertBefore(it, at);
    prev = it;
  }
  for (const it of have.values()) it.remove();
}
/** Header overflow: the `work` buttons that do not fit the width go into the menu "More", in the same order. */
function fitHeader() {
  // a button with the focus keeps it while it stays in the header (a resize puts the buttons anew)
  const focused = $("#pages").contains(document.activeElement) ? document.activeElement : null;
  splitHeader();
  if (focused?.isConnected && document.activeElement !== focused) focused.focus();
}
function splitHeader() {
  const box = $("#pages"), more = $("#more"), list = $("#more-pages");
  box.replaceChildren(...workButtons.map((w) => w.button));
  list.replaceChildren(); more.hidden = true;
  if ($("#app").hidden || box.scrollWidth <= box.clientWidth) return markCurrent();
  more.hidden = false;
  const moved = [];
  while (box.lastElementChild && box.scrollWidth > box.clientWidth) { moved.unshift(box.lastElementChild); box.lastElementChild.remove(); }
  list.replaceChildren(...moved.map((b) => pageLink(workButtons.find((w) => w.button === b).page, { class: "menu-item" })));
  markCurrent();
}
window.addEventListener("resize", () => fitHeader());
/** The header button or menu entry of the page shown carries aria-current="page". */
function markCurrent() {
  const key = $("#page").hidden ? null : nav.shown;
  for (const e of document.querySelectorAll("#pages [data-key], #self-pages [data-key], #more-pages [data-key]"))
    if (e.dataset.key === key) e.setAttribute("aria-current", "page"); else e.removeAttribute("aria-current");
}
/** The bar above the next page shown (back to Administration); taken by pageArea. */
let pageBar = null;
/** A notice above a page, in a live region that is always there (announced when its text is set). */
function pageNotice(sel, text) {
  const n = $(sel), t = text ?? "";
  if (n.textContent !== t) n.textContent = t;
  n.classList.toggle("error", !!text);
}
/** Show #page in the place of the detail pane (the tree stays); returns the element the page goes into (with `data-module` for a page of a module). */
function pageArea(module = null) {
  $("#detail").hidden = true;
  $("#page").hidden = false;
  $("#page-bar").replaceChildren(...(pageBar ? [pageBar] : []));
  pageBar = null;
  pageNotice("#page-gone", null); pageNotice("#page-notice", null);
  const body = setScope(el("div", { class: "page-body" }), module);
  $("#page-content").replaceChildren(body);
  return body;
}
/** A shown page that is no longer listed stays (unsaved input is kept), with a bar above it; listed again, the bar goes. */
function markShownPage() {
  pageNotice("#page-gone", !$("#page").hidden && nav.gone() ? T("This page is no longer available to you. Changes may be refused.") : null);
}
/**
 * Open a page by its address (`p` of the hash; `<ns>` alone is the page main of 0.11). `push`: a
 * new entry in the history (a click), else an address given stays as it is. `a` and `n`: the node
 * the page is opened for (its components get it as `context`).
 */
async function openPage(key, { push = false, a = null, n = null, navigated = false } = {}) {
  // uploads still running on the page shown: asked first (an address change asked already)
  if (push && leaveRefused()) { treeBack(); markCurrent(); return; }
  current = null;
  viewChanged();
  const view = await nav.resolve({ p: key, a, n }, { push });
  if (view.stale) return;
  const p = view.page;
  pageBar = view.bar ? adminBar(view.bar) : null;
  if (view.show === "not-available") pageArea().replaceChildren(el("p", { class: "empty" }, T("This page is not available.")));
  else if (view.show === "admin") showAdmin();
  else if (view.show === "settings") showSettings();
  else if (view.show === "frame") FRAME_PAGES[p.name]();
  else if (view.show === "frame-missing") pageArea(scopeOf({ page: p })).replaceChildren(el("p", { class: "empty" }, T("This page is not available in this version of the frame.")), ...(view.about ? [el("p", {}, aboutPage(p, view.about))] : []));
  else if (view.show === "missing") pageArea(p.module).replaceChildren(el("p", { class: "empty" }, `${T("This page of the module is missing:")} ${p.module}/${p.name}`));
  else {
    showPage(p.module, view.template.el, view.context, { navigated });
    if (view.notice) pageNotice("#page-notice", T("This object is not available to you."));
    if (view.failure) barMessage("open", describeFailure(view.failure, T));
  }
  markShownPage();
  markCurrent();
  showInTree(view, a, n);
}
/** What a frame page about a module is, while this frame does not have it ("Profiles of <moduleTitle>"). */
function aboutPage(p, moduleTitle) {
  if (p.name === "profiles") return T("Profiles of {module}").replace("{module}", moduleTitle);
  if (p.name === "module") return T("{module} in this tenant").replace("{module}", moduleTitle);
  return `${p.title} · ${moduleTitle}`;
}
/**
 * The tree shows what is shown: a page under Administration its leaf (group expanded), the overview
 * the node; a page opened for the node selected keeps that selection; any other page none.
 */
function showInTree(view, a, n) {
  const p = view.page, tree = $("#tree");
  if (view.show === "admin") return selectInTree(tree.querySelector(":scope > .admin-node"));
  if (p && ADMIN_LEVELS.includes(p.level)) return selectInTree(tree.querySelector(`:scope > .admin-node fluent-tree-item[data-key="page:${CSS.escape(p.key)}"]`));
  if (p && !p.frame && a && n) {
    const i = info.get(selectedInTree());
    if (i?.entry && i.aspect === a && i.entry.node === n) return;
  }
  selectInTree(null);
}
/** The line back to Administration above a page of an administration level ({group, title} of lib/pagenav.js). */
function adminBar({ group, title }) {
  return el("nav", { class: "page-bar", "aria-label": T("Administration") },
    el("a", { href: pageAddress({ p: ADMIN_PAGE.key }) }, T("Administration")), ...(group ? [" › ", group] : []), " › ", title);
}
/** Show the template of a module page; every element of it with an `api` property gets the authenticated fetch. */
function showPage(ns, t, context = null, { navigated = false } = {}) {
  const page = pageArea(ns);
  // the context of the node of the address, for a building block of the page (<base-aspect-tree>)
  page.i3cmContext = context;
  // built by a navigation (a typed address, Back or Forward): the building block takes the focus
  page.i3cmNavigated = navigated;
  page.replaceChildren(t.content.cloneNode(true));
  // data-label="<key>": a text of the module's .ftl files in the user's language (else the element's own text)
  const tr = textsOf(ns);
  for (const e of page.querySelectorAll("[data-label]")) { const s = moduleText(e.dataset.label, tr); if (s != null) e.textContent = s; }
  for (const e of page.querySelectorAll("*")) { if (e.localName === "base-folder") e.apiBase = config.apiBase; if ("api" in e) e.api = api; }
  if (context) page.querySelectorAll("base-action").forEach((e) => { e.context = { id: context.id, attrs: context.attrs }; });
  wireModules(page, context);
}
/** Administration: the pages of the administration levels, the frame's first, then by module title, each with its level. */
function showAdmin() {
  const levelName = { useradmin: T("User administration"), moduleadmin: T("Module administration"), tenantadmin: T("Tenant administration") };
  const groups = placePages(nav.pages, uiLang).admin;
  pageArea().replaceChildren(el("h2", {}, T("Administration")),
    ...groups.map((g) => setScope(el("section", { class: "admin-group" },
      el("h3", {}, g.title ?? T("This tenant")),
      el("ul", {}, g.pages.map((p) => el("li", {}, pageLink(p), el("span", { class: "count" }, levelName[p.level]))))), g.module)));
}
/** The detail pane again in place of the page. */
function hidePage() {
  nav.hide();
  $("#page").hidden = true;
  $("#page-bar").replaceChildren(); $("#page-content").replaceChildren();
  pageNotice("#page-gone", null); pageNotice("#page-notice", null);
  pageBar = null;
  $("#detail").hidden = false;
  markCurrent();
}

// ---- building block <base-aspect-tree> for the templates of pages ------------------------------
/** The building block of the page shown that drives the address (the first on the page), or null. */
const pageTree = () => ($("#page").hidden ? null : $("#page-content").querySelector("base-aspect-tree"));
let treeSeq = 0;
/**
 * <base-aspect-tree aspect="<ns>:<aspect> …|*" detail="pane|page|none" switch="tabs">: the trees of aspects in a
 * page, made of the frame's tree code (entries, paging, "Load more", busy marks). The decisions
 * (aspects, address, context) are in lib/aspect-tree.js. A selection sets `context` on the page's
 * components and dispatches `select`; `select(aspect, node)` selects from code. Several aspects
 * are chosen in a <select>, with switch="tabs" in a tab list.
 */
class BaseAspectTree extends HTMLElement {
  #renew = null;
  constructor() { super(); this.onPop = () => { this.nav?.popstate().catch((e) => console.error("i3cm: <base-aspect-tree> Back or Forward failed", e)); }; }
  connectedCallback() {
    window.addEventListener("popstate", this.onPop);
    // connected again: the tab list is built anew (its own start resets the tab stops, and its
    // arrow keys stay dead once it was out of the document)
    if (!this.nav) this.build(); else this.#renew?.();
  }
  disconnectedCallback() { window.removeEventListener("popstate", this.onPop); }
  /** The context last given to the page's components (undefined before the first selection). */
  get context() { return this.nav?.context; }
  /** Select a node from code (in the tree, as context); no address, no `select` event. Resolves to whether the tree shows it. */
  select(aspect, node) { return this.nav ? this.nav.select(aspect, node) : Promise.resolve(false); }
  /** Whether this block owns the history entry shown (Back or Forward between its nodes: it selects the node itself). */
  owns() { return !!this.nav?.owns(); }
  build() {
    const aspects = treeAspects(this.getAttribute("aspect"), aspectList);
    const detail = treeDetail(this.getAttribute("detail"));
    if (this.hasAttribute("room")) console.warn("i3cm: <base-aspect-tree room> is not supported yet; the tree shows every room the person may read");
    this.dataset.detail = detail;
    const trees = new Map();
    const id = `at-${++treeSeq}`;
    // several aspects: a labelled <select>, or with switch="tabs" a tab list whose panel is the tree
    const several = aspects.length > 1, asTabs = several && treeSwitch(this.getAttribute("switch")) === "tabs";
    const tabId = (name) => `${id}-tab-${aspects.findIndex((a) => a.name === name)}`;
    const box = el("div", asTabs ? { class: "at-tree", id: `${id}-panel`, role: "tabpanel" } : { class: "at-tree" });
    const chooser = several && !asTabs ? el("select", { id, class: "of-input" }, aspects.map((a) => el("option", { value: a.name }, a.displayName || a.name))) : null;
    // the aspect whose tree is shown (none before the address is read)
    let shownName = null;
    const failed = (what) => (e) => console.error(`i3cm: <base-aspect-tree> ${what} failed`, e);
    // lists replaced by a new one: they switch nothing
    const retired = new WeakSet();
    // a tab list, its tab `active` marked from its start (the list reports that start as a change)
    const makeTabs = (active) => {
      const l = el("fluent-tablist", { class: "at-tabs", "aria-label": T("View"), ...(active ? { activeid: tabId(active) } : {}) },
        aspects.map((a) => el("fluent-tab", { id: tabId(a.name), "data-aspect": a.name }, a.displayName || a.name)));
      // the list reports every change of its active tab, its own start and the frame's marking
      // among them: only a tab other than the aspect shown switches
      l.addEventListener("change", (ev) => {
        if (ev.target !== l) return;
        const name = l === tablist && !retired.has(l) ? tabSwitch(ev, l, shownName) : null;
        // a change the person did not make does not leave the building block
        if (!name) { ev.stopPropagation(); return; }
        this.nav.switchTo(name).catch(failed("switching the aspect"));
      });
      // Alt with an arrow is Back or Forward of the browser, not a move in the list
      l.addEventListener("keydown", (ev) => { if (ev.altKey) ev.stopPropagation(); }, true);
      // a click on a tab chooses it, also when the focus stood on it already (the list then reports nothing)
      l.addEventListener("click", (ev) => {
        const tab = ev.target?.closest?.("fluent-tab");
        if (tab && l.contains(tab) && l.activeid !== tab.id) l.activeid = tab.id;
      });
      return l;
    };
    let tablist = asTabs ? makeTabs(null) : null;
    // a section with a name is a region of the page
    this.pane = detail === "pane" ? el("section", { class: "at-pane", "aria-label": T("Details") }, el("p", { class: "empty" }, T("Select an entry in the tree."))) : null;
    this.replaceChildren(el("div", { class: "at-nav" }, chooser ? el("div", { class: "at-choose" }, el("label", { for: id }, T("View")), chooser) : tablist, box), this.pane ?? "");
    if (!aspects.length) { box.replaceChildren(el("p", { class: "empty" }, T("No entries."))); return; }
    const treeOf = (name) => {
      if (trees.has(name)) return trees.get(name);
      const a = aspects.find((x) => x.name === name);
      const root = aspectItem(a);
      const tree = el("fluent-tree", { size: "small", "aria-label": a.displayName || a.name }, root);
      tree.addEventListener("change", (ev) => {
        const item = ev.target?.closest?.("fluent-tree-item") ?? null;
        if (!item || !personSelected(item) || !item.selected) return;
        const i = info.get(item);
        if (!i || i.more || !i.entry) return;
        this.nav.choose(i.aspect, i.entry).catch((e) => console.error("i3cm: <base-aspect-tree> selection failed", e));
      });
      // a gesture of the person: a selection the frame set on this entry earlier is forgotten; a
      // click or Enter on the entry selected already (no `change`) selects it again; a click on
      // its expander only expands or collapses it (the search, `q`, stays)
      treeActivation(tree, {
        pageOf: () => null, open: () => {}, acting: (item) => frameSet.delete(item), ignore: fromExpander,
        entry: (item) => {
          const i = info.get(item);
          if (!item.selected || !i || i.more || !i.entry) return;
          this.nav.choose(i.aspect, i.entry).catch((e) => console.error("i3cm: <base-aspect-tree> selection failed", e));
        },
      });
      const t = { tree, root };
      trees.set(name, t);
      return t;
    };
    // the tree being opened to a node is busy (as an entry is while it loads)
    const busy = (tree, d) => {
      tree.marking = (tree.marking ?? 0) + d;
      if (tree.marking > 0) tree.setAttribute("aria-busy", "true"); else tree.removeAttribute("aria-busy");
    };
    // only the first building block of the page drives its address; another is shown on its own
    const drives = () => pageTree() === this;
    // the list on the document only: it looks its tabs up there
    const remark = () => {
      if (tablist?.isConnected && shownName) markTab(tablist, [...tablist.querySelectorAll("fluent-tab")], tabId(shownName), document.activeElement);
    };
    // connected again: the old list starts once more and is then replaced by a new one that starts
    // on the aspect shown; the tab stop is set after that start
    // (a tab focused meanwhile keeps the focus, on the tab of the aspect shown)
    this.#renew = () => {
      if (!tablist) return;
      const old = tablist;
      retired.add(old);
      queueMicrotask(() => {
        if (tablist !== old) return;
        const focused = old.contains(document.activeElement);
        tablist = makeTabs(shownName);
        old.replaceWith(tablist);
        queueMicrotask(() => {
          remark();
          if (focused && tablist.isConnected && shownName) document.getElementById(tabId(shownName))?.focus();
        });
      });
    };
    if (!drives()) console.warn("i3cm: a further <base-aspect-tree> on this page writes and reads no address and sets no context of the page");
    const page = () => this.closest(".page-body");
    this.nav = aspectTreeNav({
      api, history, location, key: () => nav.shown, aspects, detail,
      tree: {
        show: (name) => {
          box.replaceChildren(treeOf(name).tree);
          shownName = name;
          if (chooser && chooser.value !== name) chooser.value = name;
          if (tablist) {
            box.setAttribute("aria-labelledby", tabId(name));
            // a list out of the document cannot mark a tab (it looks the tabs up in its document)
            remark();
          }
        },
        clear: () => { for (const t of trees.values()) markSelected(t.tree, null); },
        mark: async (target, live) => {
          const t = treeOf(target.aspect);
          busy(t.tree, 1);
          try { return await this.mark(t, target, trees, live); }
          finally { busy(t.tree, -1); }
        },
      },
      apply: (r) => {
        if (r.setContext) {
          setPageContext(this, page(), r.context);
          if (page()) {
            pageNotice("#page-notice", r.notice ? T("This object is not available to you.") : null);
            barMessage("open", r.failure ? describeFailure(r.failure, T) : null);
          }
        }
        if (this.pane) this.drawPane(r, aspects);
      },
      selected: (context) => this.dispatchEvent(new CustomEvent("select", { detail: context })),
      open: (oid) => { location.hash = objectHref(oid); },
      drives, given: () => page()?.i3cmContext ?? null,
    });
    if (chooser) chooser.addEventListener("change", () => this.nav.switchTo(chooser.value).catch(failed("switching the aspect")));
    // a component in the pane wrote: the node is read again (an operation's answer stays shown)
    // (blocks of seats and of the protection read themselves again: showing the node anew would take their focus)
    this.pane?.addEventListener("i3cm-changed", (ev) => {
      const from = (ev.composedPath?.()[0] ?? ev.target)?.localName;
      if (from === "base-room-protect" || from === "base-room-seats") return;
      this.nav.again().catch(failed("reading the node"));
    });
    // the address is read after the page's components were connected, so one of them may preset
    // `a` (replaceState) in its connectedCallback
    const navigated = drives() && !!page()?.i3cmNavigated;
    // taken once: a block connected later on the same page does not take the focus
    if (navigated) page().i3cmNavigated = false;
    queueMicrotask(() => {
      if (!this.isConnected) return;
      this.nav.start().then(() => { if (navigated && this.isConnected) this.focusTree(box); }, failed("start"));
    });
  }
  /**
   * After a page built by a navigation, the focus would be on the body: it goes to the entry
   * selected, else to the tree. A focus elsewhere (an input) stays.
   */
  focusTree(box, frames = 5) {
    // the entry expanded just now is drawn a frame later; focus() on an entry not drawn does nothing
    const raf = globalThis.requestAnimationFrame ?? ((f) => setTimeout(f, 16));
    raf(() => {
      if (!this.isConnected) return;
      const item = [...(box.querySelector("fluent-tree")?.querySelectorAll("fluent-tree-item") ?? [])].find((x) => x.selected);
      if (item && !item.getClientRects().length && frames > 1) return this.focusTree(box, frames - 1);
      this.focusNow(box);
    });
  }
  focusNow(box) {
    const tree = box.querySelector("fluent-tree");
    if (!tree) return;
    const item = [...tree.querySelectorAll("fluent-tree-item")].find((x) => x.selected) ?? null;
    const a = document.activeElement;
    const to = buildFocus({ navigated: true, idle: !a || a === document.body, selected: !!item });
    if (to === "entry") item.focus();
    else if (to === "tree") {
      tree.focus();
      // a tree that takes no focus itself: its first entry (the root)
      if (!tree.contains(document.activeElement)) tree.querySelector("fluent-tree-item")?.focus();
    }
  }
  /**
   * Select `target` in its tree: the chain of nodes above it (GET /v1/aspects/{a}/path) is expanded
   * entry by entry, reading on with "Load more" (at most 20 pages per level) where an entry is
   * not on the pages read; true when the tree shows the node, else nothing is selected.
   */
  async mark({ tree, root }, { aspect, node, file }, trees, live) {
    const done = (item) => {
      if (!live()) return false;
      for (const t of trees.values()) if (t.tree !== tree) markSelected(t.tree, null);
      markSelected(tree, item);
      item?.scrollIntoView?.({ block: "nearest" });
      return !!item;
    };
    let steps = [];
    if (node !== "") {
      try { steps = (await (await api(`/v1/aspects/${encodeURIComponent(aspect)}/path?${q({ node })}`)).json()).map((c) => c?.node); }
      catch { return done(null); }
      if (!live()) return false;
      if (steps.at(-1) !== node) steps.push(node);
    }
    let item = root;
    for (const step of steps) {
      item = await childEntry(item, (e) => !e.file && e.node === step);
      if (!live()) return false;
      if (!item) return done(null);
    }
    if (file != null) {
      item = await childEntry(item, (e) => !!e.file && (e.name || e.displayName) === file);
      if (!live()) return false;
    }
    return done(item);
  }
  /** The detail in the pane: the title and the module's template of the node (data-aspect, data-type). */
  drawPane(r, aspects) {
    const { target, detail } = r;
    if (!target) { this.pane.replaceChildren(el("p", { class: "empty" }, T("Select an entry in the tree."))); return; }
    const a = aspects.find((x) => x.name === target.aspect);
    const title = detail?.node?.displayName || target.entry?.displayName || target.file || (target.node === "" ? a?.displayName || target.aspect : target.node);
    const summary = detail ? moduleSummary(target.aspect, detail.node?.type ?? target.entry?.type, detail) : null;
    setScope(this.pane, scopeOf({ aspect: target.aspect }));
    this.pane.replaceChildren(el("h2", {}, title), r.failure ? errorView(r.failure) : r.notice ? el("p", { class: "empty" }, T("This object is not available to you.")) : "", summary ?? "");
    if (summary) wireModules(this.pane, summary.i3cmContext);
    // the frame's own blocks in the template (wire() leaves base-* alone): the api and the texts
    if (summary) for (const e of this.pane.querySelectorAll("base-room-seats, base-room-protect, base-protected-by")) Object.assign(e, { t: T, api });
  }
}
customElements.define("base-aspect-tree", BaseAspectTree);
/** The entry below a tree item that `hit` takes, its children read (and read on, page by page) as needed. */
async function childEntry(item, hit, maxMore = 20) {
  const i = info.get(item);
  if (!i || i.more) return null;
  await (i.reading ?? expand(item));
  for (let k = 0; ; k++) {
    const kid = entriesOf(item).find((c) => hit(info.get(c).entry));
    if (kid) return kid;
    if (!i.loaded || i.next == null || k >= maxMore) return null;
    await (i.reading ?? expand(item, true));
  }
}
/** Give the components of a page `context` anew (not those in the building block's own pane). */
function setPageContext(block, scope, context) {
  if (!scope) return;
  wire(scope, (e) => (block.contains(e) ? {} : { context }));
  for (const e of scope.querySelectorAll("base-action")) if (!block.contains(e)) e.context = context ? { id: context.id, attrs: context.attrs } : { id: null, attrs: {} };
}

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
  // uploads still running on the page shown: asked first; declined, nothing changes
  if (leaveRefused()) return;
  // the note after a delete belongs to this entry only, and is taken at once (any later return drops it)
  const note = deletedNote?.entry === entry ? deletedNote.text : null;
  deletedNote = null;
  // a page still opening gives way to the node, which takes the page's place (with its message)
  nav.hide(); viewChanged();
  // a node chosen while a page (or the search hits) is shown gets an entry of its own, so Back returns there
  const fromPage = !$("#page").hidden;
  if (fromPage) hidePage();
  current = { aspect, entry, parentName };
  // the protection of the room chosen is read again for its mark in the trees
  if (entry.id) remarkRoom(entry.id);
  // the detail pane of a module's aspect carries the module (hook for its colours)
  setScope($("#view"), scopeOf({ aspect }));
  const h = pageAddress({ a: aspect, n: entry.node, ...(entry.file ? { f: entry.name || entry.displayName } : {}) });
  if (location.hash !== h) history[fromPage ? "pushState" : "replaceState"](null, "", h);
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
  // the entry shown after deleting an object below it says so once
  if (note) $("#summary").prepend(el("div", { class: "of-note of-ok", role: "status" }, note));
  if (summary) wireModules($("#summary"), summary.i3cmContext);
  // the frame's own blocks in a template (wire() leaves base-* alone): the api and the texts, as on pages
  if (summary) for (const e of $("#summary").querySelectorAll("base-room-seats, base-room-protect, base-protected-by")) Object.assign(e, { t: T, api });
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
      // the marks once the entries are matched (one read per room, not one before and one after)
      Promise.all(plan.reload.map(refreshItem)).then(remarkRooms);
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
  // the node this view belongs to: after deleting, the frame goes to the entry above it
  const here = current;
  const ask = el("div");
  const editBtn = el("fluent-button", { size: "small", onclick: () => edit() }, T("Edit"));
  const del = el("fluent-button", { size: "small", hidden: true, onclick: () => askDelete(id, here, ask, del, editBtn) }, T("Delete…"));
  // shown once the read settles, unless the server says the caller may not delete it (a missing
  // `_may`, or a read that failed, is unknown: the button is shown and the server decides)
  const object = api(`/v1/objects/${encodeURIComponent(id)}`).then((r) => r.json());
  // what the caller may do now (`_may`): Edit unless the server says no write, Delete likewise
  const offers = (o) => { editBtn.hidden = !offersEdit(o); del.hidden = !offersDelete(o); };
  object.then(offers, () => { del.hidden = false; });
  const show = () => box.replaceChildren(
    note ? el("div", { class: "of-note of-ok", role: "status" }, note.text, ...note.warnings.map((w) => el("div", { class: "error-hint" }, typeof w === "string" ? w : w.description ?? w.error_id ?? ""))) : "",
    el("div", { class: "of-bar" }, editBtn, del),
    ask,
    table([T("Attribute"), T("Value")], detail.attributes, (r, c) => (c === T("Attribute") ? r.label : shownValues(r))));
  // the seats of the room the object is served by, or of the room itself (only on a server with
  // seats); after a write there the attributes are read again (derived fields), unless a form is
  // open or another node is shown by the time the answer comes
  const stale = () => !!formOpen() || current !== here;
  // counts the reads of the object after a change of protection (detailsChanged)
  let rereads = 0;
  const seats = objectSeats(id, here, object, () => (stale() ? null : nodeDetail(here.aspect, here.entry.node).then((d) => { if (stale()) return; detail = d; show(); }, () => {})));
  const edit = () => {
    // an open confirmation does not survive the form
    ask.replaceChildren(); del.disabled = false;
    const f = el("base-object-form");
    Object.assign(f, { api, t: T, lang: navigator.language || "en", seatTitles: seats.titles });
    f.addEventListener("seats-show", (ev) => seats.focus(ev.detail?.kind));
    // cancelled: the object as it is now (someone may have changed it meanwhile)
    f.addEventListener("cancel", () => { if (current) select(current.aspect, current.entry, current.parentName); else show(); });
    f.addEventListener("saved", (ev) => { savedNote = { id, text: T(ev.detail.mode === "create" ? "Created." : "Saved."), warnings: ev.detail.answer?.warnings ?? [] }; });
    box.replaceChildren(f);
    // the protection cannot be changed while the form is open (the form is written against the state
    // it read): neither here nor in a block the template shows
    protection.disabled(true);
    for (const b of $("#summary").querySelectorAll("base-room-protect")) b.disabled = true;
    f.edit(id).then(() => f.focusFirst());
  };
  // a protection changed (here, in a template block, or of a room above): what the caller may do
  // with the object is read again (a protected room takes away writing and deleting); with a form
  // open, or another node shown, nothing (the frame's listener calls it)
  detailsChanged = () => {
    if (stale()) return;
    // reads may overlap (two changes in a row): only the answer of the newest counts
    const n = ++rereads;
    api(`/v1/objects/${encodeURIComponent(id)}`).then((r) => r.json()).then((o) => { if (!stale() && n === rereads) { offers(o); guarded.update(o); } }, () => {});
  };
  const protection = roomProtection(id, object);
  const guarded = protectedBy(object);
  show();
  return el("div", {}, guarded.box, box, protection.box, seats.box);
}
/** The Details tab shown last: what the caller may do with its object is read again (a protection changed). */
let detailsChanged = null;
/**
 * The write protection of a room shown in its Details (components/room-protect.js), above its
 * seats: only for an object that is a room (base:Room or a module type that is one, from the
 * catalog), only on a server with `room-protect` (the block asks nothing else then). `object` is
 * the object's answer as the Details tab read it; after a change the frame's listener for
 * `i3cm-changed` reads the rest again. Returns `{ box, disabled(on) }`: `disabled` keeps the
 * block's buttons from working (an open form).
 */
function roomProtection(id, object) {
  const box = el("div", { class: "room-protect" });
  let block = null, off = false;
  Promise.all([object, roomTypesOnce()]).then(([o, rooms]) => {
    if (!typesOfObject(o).some((t) => rooms.has(t))) return;
    const b = document.createElement("base-room-protect");
    b.setAttribute("room", id);
    b.t = T; b.lang = navigator.language || "en"; b.disabled = off;
    box.append(b);
    block = b;
    b.api = api;
  }, () => {});
  return { box, disabled: (on) => { off = !!on; if (block) block.disabled = off; } };
}
/**
 * The line of an object that a protected room keeps from being written, at the top of its Details
 * (components/room-protect.js): only when the object's answer carries `protectedBy` (the kernel
 * says it; the frame never works it out from placements, and asks nothing more without it) and
 * only for an object that is not a room (a room has its block). `update(o)` takes the object read
 * again (a protection changed): the line follows, or goes.
 */
function protectedBy(object) {
  const box = el("div", { class: "object-protect" });
  let line = null;
  // the decision is lib/room-protect.js's: the line only for an object that is not a room, from
  // `protectedBy` of the latest answer; here only what it shows
  const gate = new ProtectedLineGate((by) => {
    if (!line) {
      line = document.createElement("base-protected-by");
      line.t = T; line.lang = navigator.language || "en";
      line.setAttribute("room", by);
      box.append(line);
      line.api = api;
      return;
    }
    line.show(by);
  });
  Promise.all([object, roomTypesOnce()]).then(([o, rooms]) => { gate.first(o); gate.types(typesOfObject(o).some((t) => rooms.has(t))); }, () => {});
  return { box, update: (o) => gate.object(o) };
}
/**
 * The sections "Seats" below the details of an object (lib/seats.js, components/room-seats.js):
 * `box`, the seat titles of its rooms for derived fields (`titles`, "kind/seat" → title, filled as
 * the sections load) and `focus(kind)`, which moves to the section of that room kind (else the
 * first). `object` is the object's answer as the Details tab read it (one read for both). Writes in
 * a section read the attributes again (`reread`) instead of showing the whole node anew, so the
 * focus and the announcement of the section stay.
 */
function objectSeats(id, here, object, reread) {
  const box = el("div", { class: "seat-sections" }), titles = new Map();
  box.addEventListener("i3cm-changed", (ev) => { ev.stopPropagation(); if (current === here) { treeAfterWrite(here.aspect, here.entry); reread(); } });
  // handled here (onGone), not by the frame's listener for blocks of modules
  box.addEventListener("seats-gone", (ev) => ev.stopPropagation());
  seatSections(box, { api, catalog: catalogOnce, id, object, t: T,
    onLoaded: (m) => { for (const [k, v] of m) titles.set(k, v); formOpen()?.render?.(); },
    // the room is gone for the caller after a write: the attributes are read again and the focus
    // goes to the heading of the object, if it is still the one shown
    onGone: () => {
      if (current !== here) return;
      reread();
      const h = $("#title"); h.setAttribute("tabindex", "-1"); h.focus();
    } }).catch(() => {});
  return { box, titles, focus: (kind) => sectionFor(box, kind)?.focusHeading() };
}
/**
 * "Delete…" on an object page: a dry run first, then what it would do and a confirmation in `slot`;
 * a refusal shows the server's description and hint (e.g. a module that still holds the object).
 * After deleting, the tree is read again and the frame shows the entry above the object.
 */
async function askDelete(id, here, slot, button, editButton = null) {
  const path = `/v1/objects/${encodeURIComponent(id)}`;
  // the button takes the focus once it is enabled again (Fluent updates `disabled` after a frame)
  // `paging`: the reading of all blockers, aborted when the refusal closes or is replaced
  let paging = null;
  const stopPaging = () => { paging?.abort(); paging = null; };
  const close = () => { stopPaging(); slot.replaceChildren(); button.disabled = false; requestAnimationFrame(() => button.focus()); };
  const cancel = el("fluent-button", { size: "small", onclick: close }, T("Cancel"));
  // `ran`: the delete itself was sent (a refusal of the mere check is dropped once the view is gone)
  const refused = (e, ran = false) => {
    cancel.disabled = false; if (editButton) editButton.disabled = false;
    // the view was shown again meanwhile: the refusal of a delete that was sent is not lost
    if (!slot.isConnected) { if (ran) barMessage("open", describeFailure(e, T)); return; }
    stopPaging();
    // references in the way of the delete: which objects, as links (all of them on request)
    const view = referencedRefusal(e);
    if (view) paging = new AbortController();
    // only the refusal is read out at once; the list of references is read when the person goes to it
    // the folders the object lies in (a server with folders names them; they never stand in the way)
    const inFolders = folderLine(folderCount(e), T);
    const box = el("div", { class: "of-note" }, el("div", { class: "error", role: "alert" }, describeFailure(e, T)),
      refusalRoom(e, id),
      inFolders ? el("div", {}, inFolders) : "",
      view ? blockersList(id, view, paging.signal, cancel) : "", el("div", { class: "of-bar" }, cancel));
    // Escape closes the refusal as it closes the confirmation
    box.addEventListener("keydown", (ev) => { if (ev.key === "Escape" && !cancel.disabled) { ev.preventDefault(); ev.stopPropagation(); close(); } });
    slot.replaceChildren(box);
    cancel.focus();
  };
  button.disabled = true;
  slot.replaceChildren(el("div", { class: "of-note", role: "status" }, T("Checking…")));
  let answer;
  try { answer = await readAnswer(await api(`${path}?dry_run=true`, { method: "DELETE" })); }
  catch (e) { refused(e); return; }
  if (answer === undefined) {
    // an answer that cannot be read says nothing: only the object itself tells whether it is gone
    if (await objectGone(path)) deleted(id, here, null);
    else refused(new Error(T("The answer of the server could not be read, and the object is not known to be gone.")));
    return;
  }
  const s = deleteSummary(answer, id);
  // a server that ignored dry_run has deleted the object already: say so, do not ask
  // (also when the person left meanwhile: the tree is read again)
  if (!s.dry) { deleted(id, here, answer); return; }
  if (!slot.isConnected) return;
  const go = el("fluent-button", { size: "small", appearance: "primary", onclick: async () => {
    go.disabled = true; cancel.disabled = true; if (editButton) editButton.disabled = true;
    let done;
    try { done = await readAnswer(await api(path, { method: "DELETE" })); }
    catch (e) { refused(e, true); return; }
    // an answer that cannot be read is checked as in the dry run
    if (done === undefined && !(await objectGone(path))) { refused(new Error(T("The answer of the server could not be read, and the object is not known to be gone.")), true); return; }
    deleted(id, here, done ?? null);
  } }, T("Delete"));
  const n = ++deleteSeq;
  const head = el("strong", { id: `delete-q-${n}` }, T("Delete this object?"));
  const lines = el("div", { id: `delete-d-${n}` }, ...deleteLines(s, T).map((l) => el("div", {}, l)));
  // what the delete would do is read out with the question
  const box = el("div", { class: "of-note", role: "group", "aria-labelledby": head.id, "aria-describedby": lines.id },
    head, lines, el("div", { class: "of-bar" }, go, cancel));
  box.addEventListener("keydown", (ev) => { if (ev.key === "Escape" && !cancel.disabled) { ev.preventDefault(); ev.stopPropagation(); close(); } });
  slot.replaceChildren(box);
  // the safe choice has the focus: Enter does not delete by accident
  cancel.focus();
}
let deleteSeq = 0;
/** The references in the way of deleting `id` (lib/delete-dialog.js), read with the frame's api. */
const blockersList = (id, view, signal, cancel = null) => sharedBlockersList({ api, T, id, view, signal, cancel });
/** Whether an object is gone (lib/delete-dialog.js). */
const objectGone = (path) => objectGoneAt(api, path);
/** The object is gone: read the tree again and show the entry above it, with a note. */
function deleted(id, here, answer) {
  if (!here) return;
  const same = (i) => i && (i.entry === here.entry || (i.aspect === here.aspect && here.entry.node && i.entry?.node === here.entry.node));
  const items = [...$("#tree").querySelectorAll("fluent-tree-item")];
  const own = new Set(items.filter((x) => same(info.get(x))));
  const plan = refreshPlan(writtenOf(answer) ?? unknownWrite(id), id, loadedItems(here.aspect, here.entry));
  const item = [...own][0];
  const parent = item?.parentElement?.localName === "fluent-tree-item" ? item.parentElement : null;
  const up = parent ? info.get(parent) : null;
  // only while the deleted object is still shown: the frame goes on from there
  const shown = current?.entry === here.entry;
  if (shown && up) {
    // the entry above is shown first, so the refresh may remove the entry of the deleted object
    deletedNote = { entry: up.entry, text: T("Deleted.") };
    selectInTree(parent); select(up.aspect, up.entry, up.parentName);
    parent.focus();
  } else if (shown) {
    // opened from elsewhere (a list, a link, the address): nothing of the object stays shown
    current = null; selectInTree(null);
    history.replaceState(null, "", location.pathname + location.search);
    // the title keeps the name of the object, the note below says it is gone
    for (const x of ["#meta", "#summary", "#tabs", "#panels"]) $(x).replaceChildren();
    $("#summary").append(el("div", { class: "of-note of-ok", role: "status" }, T("Deleted.")));
    $("#title").tabIndex = -1; $("#title").focus();
  }
  // the marks once the entries are matched (a deleted room may have protected what lay below it)
  const refreshes = plan.reload.filter((it) => !own.has(it)).map(refreshItem);
  if (parent && !plan.reload.includes(parent)) refreshes.push(refreshItem(parent));
  Promise.all(refreshes).then(remarkRooms);
}
/** The note after deleting an object, shown once above the entry the frame goes to (and only there). */
let deletedNote = null;
/** The object form open in the detail pane, if any. */
function formOpen() { const f = $("#panels")?.querySelector("base-object-form"); return f?.isConnected ? f : null; }
/** The note of the last save, shown once by the details of that object. */
let savedNote = null;

/** A page to create an object: types and room, then the form. */
async function showCreate() {
  current = null;
  nav.hide();
  const page = pageArea();
  markCurrent(); selectInTree(null);
  const msg = el("div", { class: "error", role: "status" });
  let types = [], rooms = {};
  try { [types, rooms] = await Promise.all([api("/v1/types").then((r) => r.json()), api("/v1/rooms").then((r) => r.json())]); }
  catch (e) { page.replaceChildren(errorView(e)); return; }
  const typeSel = el("select", { class: "of-input", id: "new-type", "aria-label": T("Type") }, types.filter((x) => !x.abstract).map((x) => el("option", { value: x.type }, x.type)));
  const roomSel = el("select", { class: "of-input", id: "new-room", "aria-label": T("Room") }, Object.entries(rooms).map(([n, id]) => el("option", { value: id }, n)));
  const slot = el("div");
  const start = () => {
    const f = el("base-object-form");
    Object.assign(f, { api, t: T, lang: navigator.language || "en" });
    f.addEventListener("saved", (ev) => { msg.replaceChildren(el("a", { class: "link", href: pageAddress({ a: "_id", n: `o:${ev.detail.id}` }) }, T("Open the new object"))); });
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
  // paged by key; an empty page with a cursor reads on (at most 20 pages per click); with a text
  // of the search slot only the object nodes it finds, paged the same way
  const source = (text, signal) => (offset, limit, cursor) => readChildren(aspect, entry.node, { cursor, pos: offset, limit, until: (rs) => rs.length > 0, text, signal })
    .then(({ rows, next }) => ({ next, items: rows.map((c) => ({ ...c, icon: c.file ? "file" : c.id ? "object" : "node", badge: c.count,
      secondary: [c.type, c.file && c.size != null ? `${c.size} bytes` : null, c.changedAt && new Date(c.changedAt).toLocaleString()].filter(Boolean).join(" · ") })) }));
  lv.addEventListener("open", (ev) => select(aspect, ev.detail, entry.name));
  return searchableList(lv, T("Contents"), (text, signal) => { lv.source = source(text, signal); });
}

/**
 * A list of the frame with the search slot above it. `show(text, signal)` gives the list the
 * source for `text` ("" for the whole list; `signal` aborts its first request); it is called with
 * "" at once. Where the server's lists take `q` (listSearch) the slot searches on the server: the
 * count line says how many rows the first page has (a tab: how many there are), or why the search
 * failed; clearing the slot shows the whole list again. An older server ignores `q`, and a list it
 * did not filter must not look searched: there the slot (attribute `loaded`) sets the list's
 * `filter` to the rows already loaded, says so, and asks the server nothing.
 */
function searchableList(list, name, show) {
  const box = el("div", { class: "searchable" }, list);
  let shown = "";
  show("", null);
  listSearch(api).then((ok) => {
    const slot = el("base-search-slot", { label: T("Search in {list}").replace("{list}", name), loaded: !ok });
    slot.t = T;
    if (ok) {
      slot.search = async (text, signal) => {
        shown = text;
        show(text, signal);
        const r = await list.ready;
        // a failed search is told once, in the slot's line, not also under the list
        if (r?.error) { (list.foot ?? list.tableBox)?.replaceChildren(); throw r.error; }
        if (!r) return null;
        // a tab knows its total, a list only whether there is a further page
        return r.total != null ? { items: r.rows ?? [], total: r.total } : { items: list.items ?? r.items, more: !!r.more };
      };
      slot.addEventListener("clear", () => { if (shown !== "") { shown = ""; show("", null); } });
    } else {
      slot.search = async (text) => {
        const f = list.filter = loadedFilter(text);
        const r = await list.ready;
        // nothing loaded (the first page failed, its error stands below), or a page of a grid on
        // its way (it counts when it arrives, `filtered`): no count
        if (!r || r.error || list.loading || (list.localName === "base-grid-view" && !list.last)) return null;
        const all = list.loaded;
        return { items: f ? all.filter(f) : all, loaded: all.length };
      };
      // "Load more" or another page of a grid: the line counts the rows loaded now (none after
      // a page failed: its error stands in the grid)
      list.addEventListener("filtered", (ev) => { if (ev.detail?.error) slot.say(""); else slot.report(ev.detail); });
      slot.addEventListener("clear", () => { list.filter = null; });
    }
    box.prepend(slot);
  });
  return box;
}

/** A tab of the aspect: with columns a grid, without a list (frame components). */
function tabView(aspect, node, t) {
  const base = `/v1/aspects/${encodeURIComponent(aspect)}/tab?`;
  // `text`: the search slot's text; the rows it finds count for total, sorting, paging and export
  let text = "";
  const page = (o, signal) => api(base + q({ node, tab: t.key, ...o, ...slotParams(text) }), signal ? { signal } : {}).then((r) => r.json());
  const open = (row) => select(aspect, { node: row.node, file: false, displayName: row.displayName, type: row.type });
  if (!t.columns.length) {
    const lv = el("base-list-view", { label: t.label });
    lv.addEventListener("open", (ev) => open(ev.detail));
    // a list knows no total: the count line says how many the first page shows
    return searchableList(lv, t.label, (s, signal) => {
      text = s;
      lv.source = (offset, limit) => page({ offset, limit }, signal).then((p) => p.rows.map((r) => ({ ...r, icon: "object", secondary: r.type })));
    });
  }
  const gv = el("base-grid-view", { label: t.label });
  gv.columns = t.columns;
  gv.exporter = async (format) => {
    const r = await api(base + q({ node, tab: t.key, format, ...slotParams(text) }));
    const name = /filename="([^"]+)"/.exec(r.headers.get("content-disposition") || "")?.[1] || `${t.key}.${format}`;
    save(await r.blob(), name);
  };
  gv.addEventListener("open", (ev) => open(ev.detail));
  return searchableList(gv, t.label, (s, signal) => {
    text = s;
    gv.source = ({ offset, limit, sort, desc }) => page({ offset, limit, ...(sort != null ? { sort, desc } : {}) }, signal);
  });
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
    follow(aspect, entry, decodeURIComponent(a.getAttribute("href").slice(6)), (t, cut) => note.replaceChildren(`${cut != null ? T("Not found in the first {n} entries:").replace("{n}", cut) : T("Not found:")} ${t}`));
  }));
  return el("div", {}, front ? el("details", {}, el("summary", {}, T("Front matter")), el("pre", {}, front)) : null, note, box,
    el("details", {}, el("summary", {}, T("Markdown source")), el("pre", {}, md)));
}

const FOLLOW_PAGES = 200;
/**
 * Follow a link of an index: `/_id/<id>` or a path below the node's own directory. A name not found
 * calls `missing(target)`, or `missing(target, n)` when the children were read only up to the cap
 * (`n` entries) and the list goes on.
 */
async function follow(aspect, entry, target, missing) {
  const m = target.match(/^\/_id\/([0-9a-f-]{36})$/);
  if (m) return select("_id", { node: `o:${m[1]}`, displayName: m[1], name: m[1], file: false });
  const parts = target.split("/");
  const own = entry.name || entry.displayName;
  if (parts[0] === own) parts.shift();
  let node = entry, name = own;
  for (const p of parts) {
    // the children are read page by page until the name is found (at most FOLLOW_PAGES pages)
    const hit = (c) => c.name === p || c.displayName === p;
    const { rows, next } = await readChildren(aspect, node.node, { until: (rs) => rs.some(hit), maxPages: FOLLOW_PAGES });
    const found = rows.find(hit);
    if (!found) return next != null ? missing(target, rows.length) : missing(target);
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
/** The tree item of an aspect; the branch of a module's aspect carries the module. */
function aspectItem(a) {
  const it = treeItem(a.name, { node: "", file: false, displayName: a.displayName || a.name, name: a.displayName || a.name }, "");
  return setScope(it, scopeOf({ aspect: a.name }));
}
/** The modules to load for these aspects: those of the aspects and those with browser code. */
const moduleNames = (aspects) => new Set([...aspects.map((a) => aspectModule(a.name)).filter(Boolean), ...moduleInfo.keys()]);
/**
 * Start the app for the signed-in account (lib/pagenav.js decides the requests; every failure stops
 * the start). A start overtaken by a clearing of the session or by a newer start renders nothing.
 */
async function start(still = () => true) {
  const r = await nav.start({ modules: async (mods, aspects) => { applyModules(mods); await Promise.all([...moduleNames(aspects)].map(loadModule)); } });
  // overtaken, or an invitation shown its offer meanwhile: that offer stays
  if (!r || !still()) return;
  $("#user").textContent = r.me.displayName || r.me.types?.[0]?.displayName || T("Account");
  aspectList = r.aspects;
  roomMarks.reset();
  $("#tree").replaceChildren(...r.aspects.map(aspectItem));
  renderPages();
  $("#new").hidden = false;
  show("#app");
  fitHeader();
  // the tabs of "My settings" follow the server's features: read beside the start, not before it
  readSettings().catch(() => {});
  const h = readAddress(location.hash);
  const tool = toolTokenRequest(location.hash);
  if (tool) showToolToken(tool);
  else if (h.p) openPageSafe(h.p, { a: h.a, n: h.n });
  else if (searchFromHash(location.hash)) { const sh = searchFromHash(location.hash); showSearch(sh.query, { keep: true, all: sh.all }); }
  else if (h.a) select(h.a, { node: h.n || "", file: !!h.f, name: h.f || undefined, displayName: h.f || h.a }, "");
}
/** A start whose failure is shown on the sign-in screen (no silent fallback; a 401 shows it without text). */
const runStart = () => {
  const still = invites.startGuard();
  return start(still).catch((e) => { if (!still()) return; show("#login"); if (e?.status !== 401) $("#login-error").textContent = startError(e, T); });
};
/**
 * Leaving the page shown while a <base-folder> on it uploads files (lib/folders.js leaveRefused):
 * asked first; confirmed, the uploads are cancelled; declined, the page stays, and after Back or
 * Forward (`oldURL`) its address is written again as the block's entry. Whether it was declined.
 * Every way to another page asks: the address (hashchange), openPage with push, select.
 */
function leaveRefused(oldURL = null) {
  if ($("#page").hidden) return false;
  return leaveQuestion($("#page-content").querySelectorAll("base-folder"), { ask: () => confirm(T("Uploads are still running. Leaving cancels them.")), url: oldURL });
}
/** The tree back to the entry of what is shown (after a declined leaving). */
const treeBack = () => selectInTree(treeShown?.isConnected ? treeShown : null);
window.addEventListener("hashchange", (ev) => {
  // an invitation link opened in a tab that is already open
  const inv = inviteFromHash(location.hash);
  // a tool's address open when the invitation came: opened again after the sign-in
  if (inv) { const back = ev.oldURL ? new URL(ev.oldURL).hash : ""; return redeemInvite(inv, toolTokenRequest(back) ? back : null); }
  // another address: the error of an earlier invitation goes from the bar
  invites.navigated();
  // before the app runs the start opens the address
  if ($("#app").hidden) return;
  // Back or Forward between the nodes of a building block: it selects the node itself (popstate)
  if (pageTree()?.owns()) return;
  // Back or Forward between the folders of a <base-folder>: it selects the folder itself (popstate)
  if (!$("#page").hidden && [...$("#page-content").querySelectorAll("base-folder")].some((f) => f.owns?.())) return;
  // uploads still running on the page: leaving asks first (links, the tree, Back and Forward alike)
  if (leaveRefused(ev.oldURL)) return;
  const tool = toolTokenRequest(location.hash);
  if (tool) return showToolToken(tool);
  const h = readAddress(location.hash);
  if (h.p) return openPageSafe(h.p, { a: h.a, n: h.n, navigated: true });
  const sh = searchFromHash(location.hash);
  if (sh) return showSearch(sh.query, { keep: true, all: sh.all });
  // the page gives way: an entry of a page selected in the tree is no longer what is shown (the
  // frame does not search the tree for the node; a node entry the person selected stays)
  if (!$("#page").hidden) { const sel = selectedInTree(); if (sel && info.get(sel)?.page) selectInTree(null); }
  if (h.a && (h.a !== current?.aspect || h.n !== current?.entry.node))
    select(h.a, { node: h.n || "", file: !!h.f, name: h.f || undefined, displayName: h.f || h.a }, "");
  else if (!h.a && !$("#page").hidden) hidePage();
});
// the tab visible again after more than a minute hidden: the list of pages may have changed
document.addEventListener("visibilitychange", () => { if (nav.visibility(document.visibilityState) && !$("#app").hidden) nav.recheck(); });

// ---- a module activated or installed during the session ------------------------------------
/**
 * Read modules and aspects again, add new aspects to the tree (open and selected items stay), load
 * templates, code and texts of modules not loaded yet, re-check the list of pages. Code once loaded
 * cannot be unloaded: a module whose version changed asks for a reload instead.
 */
async function refreshModules() {
  if ($("#app").hidden) return;
  const session = nav.session;
  const gone = () => session !== nav.session || $("#app").hidden;
  try {
    const mods = await (await api("/v1/modules")).json();
    if (gone()) return;
    for (const ns of updatedModules(moduleVersions, mods, loadedModules)) barMessage(`updated:${ns}`, T("{module} was updated. Reload the page to use the new version.").replace("{module}", ns));
    applyModules(mods);
    const aspects = await (await api("/v1/aspects")).json();
    if (gone()) return;
    aspectList = aspects;
    const tree = $("#tree"), admin = tree.querySelector(":scope > .admin-node");
    const shown = new Set([...tree.children].map((c) => info.get(c)).filter((i) => i && !i.page && i.entry?.node === "").map((i) => i.aspect));
    for (const a of aspects) if (!shown.has(a.name)) tree.insertBefore(aspectItem(a), admin);
    await Promise.all([...moduleNames(aspects)].map(loadModule));
    if (gone()) return;
    barMessage("refresh", null);
  } catch (e) {
    if (e?.status === 401 || gone()) return;
    barMessage("refresh", `${T("The new modules could not be loaded:")} ${describeFailure(e, T)}`);
  }
  // after a change: a re-check that was already running may predate it, so one more follows
  await nav.recheck({ after: true });
}
/** One refresh after another: a trigger while one runs is done after it. */
let refreshing = Promise.resolve();
const refreshAfterChange = () => (refreshing = refreshing.then(refreshModules, refreshModules));
// the module console reports an activation
document.addEventListener("activated", (ev) => { if (ev.target?.localName === "base-module-console") refreshAfterChange(); });

// ---- invitation and devices --------------------------------------------------------------
/**
 * Redeem `#invite=<secret>`: the fragment goes at once; a signed-in browser asks first. Declined,
 * a running app stays as it is. Confirmed, the session is cleared and the loading screen shown
 * before the invitation is redeemed (lib/pagenav.js); a refusal shows the sign-in screen with it.
 * A server that names whom an invitation signs in gets it looked up first: a browser not signed
 * in shows "Sign in this browser as <name>" and redeems only on the click; a refusal of the
 * look-up leaves a running or signed-in app as it is, with the error in the bar. A newer link
 * takes over from one still running (lib/invite-run.js).
 */
const invites = inviteRunner({
  nav, t: T, show, bar: barMessage,
  appShown: () => !$("#app").hidden,
  loginError: (text, { add = false } = {}) => { const e = $("#login-error"); e.textContent = add && e.textContent ? `${e.textContent} ${text}` : text; },
  ask: (text) => confirm(text),
  clear: () => clearSession(),
  start: () => runStart(),
  offerBox: () => $("#invite-offer"),
  deviceName: (navigator.userAgentData?.platform || navigator.platform || "browser").slice(0, 100),
});
function redeemInvite(secret, back = null) {
  // the tool's address the invitation replaced comes back whatever the outcome (nav.invite drops it);
  // without one, the address an older link replaced is handed on
  return invites.redeem(secret, { restore: addressRestore(back, { location, history }) });
}
/**
 * "My settings" (`#p=_/settings`): one tab per tab the frame has (lib/pages.js settingsTabs), each
 * filled when it is first chosen. Today: "My seats" (<base-my-seats>), with the feature `seats`.
 */
function showSettings() {
  current = null;
  const page = pageArea();
  // the tab names the block: its heading is there for a screen reader and as a focus target only
  const make = { seats: () => el("base-my-seats", { level: "3", "hide-heading": true }) };
  const tl = el("fluent-tablist", { class: "settings-tabs", "aria-label": T("My settings") });
  const panels = el("div", { class: "settings-panels" });
  for (const tab of mySettings) {
    const id = `settings-tab-${tab.name}`;
    tl.append(el("fluent-tab", { id }, T(tab.title)));
    panels.append(el("div", { class: "panel", id: `${id}-panel`, role: "tabpanel", "aria-labelledby": id, "data-tab": tab.name, hidden: true }));
  }
  const activate = (id) => {
    for (const p of panels.children) {
      p.hidden = p.id !== `${id}-panel`;
      if (p.hidden || p.firstElementChild) continue;
      const block = make[p.dataset.tab]?.();
      if (!block) continue;
      block.t = T;
      p.append(block);
      block.api = api;
    }
  };
  tl.addEventListener("change", () => activate(tl.activeid));
  page.replaceChildren(el("h2", {}, T("My settings")), tl, panels);
  activate(tl.firstElementChild?.id);
  requestAnimationFrame(() => (tl.activeid = tl.firstElementChild?.id));
}
const fmtTime = (t) => (t ? new Date(t).toLocaleString(navigator.language) : "—");
/** Devices of this account, an invitation for another device, open invitations. */
async function showDevices() {
  current = null;
  const page = pageArea();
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
  try { await render(); } catch (e) { page.replaceChildren(errorView(e)); }
}

/** Why the kernel refused a save, as the person reads it: the frame's own words, for a
 *  kernel that sends no `reasonText` (or none for this reason). */
const SAVE_REASONS = {
  unreadable: "the document is gone or you may no longer read it",
  denied: "you may no longer write the document",
  frozen: "the document was frozen",
  lock_lost: "someone else held the document, or your session had ended",
  outdated: "someone else saved the document in between",
  hook: "a module refused the content",
};
/** The person's open conflicts (refused saves the kernel kept), and one of them with
 *  accept, keep and discard. A conflict cannot be edited: the page says so. */
async function showSaveConflicts(caseId) {
  current = null;
  const page = pageArea();
  const msg = el("div", { class: "error", role: "status" });
  const json = (body) => ({ method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body ?? {}) });
  const run = (f) => async () => {
    try { await f(); } catch (e) { msg.textContent = errText(e); }
  };
  const title = (c) => c.originalName || c.filename || c.original;
  // the kernel's sentence in the person's language, so page and API say the same
  const why = (c) => (typeof c.reasonText === "string" && c.reasonText.trim() ? c.reasonText.trim() : T(SAVE_REASONS[c.reason] ?? c.reason));
  // the kernel's detail in brackets, unless it only repeats the reason
  const more = (c, reason) => (c.text && (uiLang !== "de" || c.reason === "hook") && c.text.trim().toLowerCase() !== reason.toLowerCase() ? ` (${c.text})` : "");
  const size = (n) => (n == null ? "" : Number(n) === 1 ? T("1 byte") : fill(T("{n} bytes"), { n: Number(n ?? 0).toLocaleString(uiLang) }));
  // after a change of view the focus goes to the new heading (the pressed button is gone)
  const focusHeading = () => page.querySelector("h2")?.focus?.();
  const list = async () => {
    const cases = (await (await api("/v1/save-conflicts?limit=500")).json()).cases ?? [];
    page.replaceChildren(
      el("h2", { tabindex: "-1", class: "sc-heading" }, T("Conflicts")),
      cases.length
        ? el("table", {}, el("caption", { class: "sr-only" }, T("Open conflicts")),
          el("thead", {}, el("tr", {}, ...[T("Document"), T("Why"), T("Saved"), T("Size"), T("Actions")].map((h) => el("th", { scope: "col" }, h)))),
          el("tbody", {}, ...cases.map((c) => el("tr", {},
            el("td", {}, title(c)), el("td", {}, why(c)), el("td", {}, fmtTime(c.savedAt)), el("td", { class: "sc-size" }, size(c.size)),
            el("td", {}, el("fluent-button", { size: "small", "aria-label": fill(T("Open conflict: {name}"), { name: title(c) }), onclick: () => one(c.id) }, T("Open")))))))
        : el("p", { class: "empty" }, T("No open conflicts.")),
      msg,
    );
    focusHeading();
  };
  const one = async (id, typed = null) => {
    msg.textContent = "";
    const c = ((await (await api("/v1/save-conflicts?limit=500")).json()).cases ?? []).find((x) => x.id === id);
    if (!c) return list();
    // the original as the person may read it now: its version (for accept), rooms and types
    let orig = null;
    try { orig = await (await api(`/v1/objects/${encodeURIComponent(c.original)}`)).json(); } catch { orig = null; }
    // plain inputs with a visible label (the frame registers no text-field element)
    const field = (label, value) => { const input = el("input", { type: "text", class: "of-input", autocomplete: "off", value }); return [input, el("label", { class: "sc-field" }, label, " ", input)]; };
    // shown anew after a refusal, the fields keep what was typed
    const [room, roomField] = field(T("Room (id)"), typed?.room ?? orig?.room ?? "");
    const [types, typesField] = field(T("Types (comma-separated)"), typed?.types ?? (orig?.types ?? []).filter((x) => !x.implied).map((x) => x.type).join(", "));
    const [name, nameField] = field(T("Name"), typed?.name ?? c.originalName ?? "");
    const done = () => { msg.textContent = ""; list(); };
    page.replaceChildren(
      el("h2", { tabindex: "-1", class: "sc-heading" }, fill(T("Conflict: {name}"), { name: title(c) })),
      el("p", {}, T("Your changes did not reach the document: this is a conflict. What you saved is kept here; it cannot be edited. Accept it as the document's next version (it replaces the current content) or discard it. To merge the two, download it, work your changes into the document, then discard the conflict. You can also keep it as a new document; if the document can no longer be read, that is the way to keep your work.")),
      el("p", {}, `${T("Why")}: ${why(c)}${more(c, why(c))} · ${fmtTime(c.savedAt)} · ${size(c.size)} `,
        el("fluent-button", { size: "small", onclick: run(async () => save(await (await api(`/v1/objects/${encodeURIComponent(c.id)}/content`)).blob(), c.filename || "content")) }, T("Download"))),
      el("p", {}, orig ? `${T("Version of the document now:")} ${orig._version}` : T("The document cannot be read.")),
      orig ? el("fluent-button", { appearance: "primary", onclick: async () => {
        if (!confirm(T("Accept this conflict as the document's next version? It replaces the current content."))) return;
        try { await api(`/v1/save-conflicts/${c.id}/accept`, json({ expectVersion: orig._version })); }
        catch (e) {
          // refused (for instance the document changed meanwhile): show the conflict anew with the
          // document's version now, and the reason
          const text = errText(e);
          // a changed document, a newer save in the conflict or an ended conflict: read it anew
          // (an ended one goes back to the list); otherwise the view and what was typed stay
          if (["version.changed", "order.retry", "saveconflict.not_found"].includes(e?.error_id)) try { await one(c.id, { room: room.value, types: types.value, name: name.value }); } catch { /* the message below still says why */ }
          msg.textContent = text;
          return;
        }
        done();
      } }, T("Accept")) : "", " ",
      el("fluent-button", { onclick: run(async () => {
        if (!confirm(T("Discard this conflict for good?"))) return;
        await api(`/v1/save-conflicts/${c.id}/discard`, json());
        done();
      }) }, T("Discard")),
      el("div", { role: "group", "aria-labelledby": "sc-keep" },
        el("h3", { id: "sc-keep" }, T("Keep as a new document")),
        roomField, " ", typesField, " ", nameField, " ",
        el("fluent-button", { onclick: run(async () => {
          const body = { room: room.value.trim(), types: types.value.split(",").map((s) => s.trim()).filter(Boolean) };
          if (name.value.trim()) body.name = name.value.trim();
          await api(`/v1/save-conflicts/${c.id}/keep`, json(body));
          done();
        }) }, T("Keep"))),
      el("fluent-button", { onclick: () => list() }, T("Back")),
      msg,
    );
    focusHeading();
  };
  try { await (caseId ? one(caseId) : list()); } catch (e) { page.replaceChildren(errorView(e)); }
}

/** Agents the person invited with a copy of their rights: list, renew, revoke, invite. */
async function showAgents() {
  current = null;
  const page = pageArea();
  const msg = el("div", { class: "error", role: "status" });
  const label = el("input", { type: "text", class: "of-input", maxlength: "100" });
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
      el("label", { class: "sc-field" }, T("Label"), " ", label), " ", mode, " ",
      el("fluent-button", { appearance: "primary", onclick: run(async () => {
        const i = await (await post("/v1/agent-invitations", { label: label.value, mode: mode.value })).json();
        // the secret is shown once and kept nowhere in the page
        msg.replaceChildren(T("Give the agent this secret once; it is shown only now and valid for 60 minutes:"), " ", el("code", {}, i.secret), " ", el("code", {}, i.url));
        render();
      }) }, T("Invite")),
      msg,
    );
  };
  await render();
}

/**
 * A token for a tool of the person's own (`#tokens/new?purpose=personal-tool&label=…`, also
 * `#token=new&…`; the UI image sends `/_/tokens/new?…` here). The address comes from outside, so nothing is issued on opening:
 * the page names who issues, takes label and days, and issues on "Issue" only
 * (`POST /v1/tokens` with `purpose` `personal-tool`). The token is shown once, kept nowhere, with
 * the end the server gave; the address goes, so a reload does not offer the form again.
 */
async function showToolToken(req) {
  current = null;
  // no page of the list is shown (menus unmarked, an open still running is overtaken), no tree entry
  nav.hide(); pageBar = null; selectInTree(null); viewChanged();
  const page = pageArea();
  markCurrent();
  const heading = el("h2", { tabindex: "-1", class: "sc-heading" }, T("A token for a tool of your own"));
  // a page left meanwhile (another address, the session ended) is not drawn again
  const done = (...body) => { if (!page.isConnected) return; page.replaceChildren(heading, ...body); heading.focus?.(); };
  if (req.purpose !== TOOL_PURPOSE) return done(el("p", { class: "error", role: "alert" }, T("This address asks for a kind of token this page does not issue.")));
  let features;
  try { features = await serverFeatures(api); }
  catch (e) { return done(el("p", { class: "error", role: "alert" }, `${T("The features of the server could not be read:")} ${describeFailure(e, T)}`)); }
  if (!features.has("personal-tool-tokens")) return done(el("p", { class: "error", role: "alert" }, T("This kernel cannot do that yet.")));
  const msg = el("div", { class: "error", role: "alert", id: "tt-msg" });
  const label = el("input", { type: "text", class: "of-input", autocomplete: "off", maxlength: String(TOOL_LABEL_MAX), value: req.label, "aria-describedby": "tt-label-note" });
  const days = el("input", { type: "number", class: "of-input", min: "1", max: String(TOOL_TTL_MAX), step: "1", value: String(TOOL_TTL_MAX), autocomplete: "off", "aria-describedby": "tt-msg" });
  const issue = el("fluent-button", { appearance: "primary" }, T("Issue"));
  issue.addEventListener("click", async () => {
    if (issue.disabled) return;
    const ttl = toolTtl(days.value);
    days.setAttribute("aria-invalid", String(ttl == null));
    if (ttl == null) { msg.textContent = fill(T("Enter whole days from 1 to {n}."), { n: TOOL_TTL_MAX }); days.focus(); return; }
    msg.textContent = "";
    issue.disabled = true;
    const asked = Date.now(), shownAt = location.hash, session = nav.session;
    let t, served = asked;
    try {
      const r = await api("/v1/tokens", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ purpose: TOOL_PURPOSE, label: label.value.trim(), ttl }) });
      // the server's time of the answer, so a browser clock that is off does not move the note
      const d = Date.parse(r.headers?.get?.("Date") ?? "");
      if (Number.isFinite(d)) served = d;
      t = await r.json();
    } catch (e) { issue.disabled = false; if (e?.status !== 401) msg.textContent = errText(e); return; }
    // the page was left while it was issued (another address, also one still opening, or the
    // session ended): nobody saw the token and the frame lists none, so in the same session it is
    // revoked at once; the address of what is shown stays
    if (!page.isConnected || location.hash !== shownAt || nav.session !== session) {
      if (t?.id && nav.session === session) api(`/v1/tokens/${encodeURIComponent(t.id)}`, { method: "DELETE" })
        .catch((e) => { if (e?.status !== 401) barMessage("tool-token", `${T("A token issued after you left the page could not be revoked:")} ${describeFailure(e, T)}`); });
      return;
    }
    if (!t?.token) { issue.disabled = false; msg.textContent = T("The server sent no token."); return; }
    // the token in a read-only field (selectable) and on "Copy"; nowhere else in the page
    const secret = el("input", { type: "text", class: "of-input tt-secret", readonly: true, value: t.token ?? "", "aria-label": T("Your token"), "aria-describedby": "tt-once tt-end tt-early", autocomplete: "off", spellcheck: "false" });
    const copied = el("span", { role: "status" });
    const copy = el("fluent-button", {}, T("Copy"));
    copy.addEventListener("click", async () => {
      try { await navigator.clipboard.writeText(secret.value); copied.textContent = T("Copied."); }
      catch { secret.select(); copied.textContent = T("Copying failed; select the token and copy it yourself."); }
    });
    const end = Date.parse(t.expiresAt ?? "");
    history.replaceState(null, "", location.pathname + location.search);
    done(
      el("p", { class: "tt-warning", id: "tt-once" }, T("Copy the token now: it is not shown again.")),
      el("div", { class: "tt-row" }, secret, " ", copy, " ", copied),
      el("p", { id: "tt-end" }, Number.isFinite(end) ? fill(T("Valid until {date}."), { date: fmtTime(end) }) : T("The server named no end.")),
      endsEarly(t.expiresAt, ttl, served) ? el("p", { class: "tt-note", id: "tt-early" }, fill(T("That is earlier than the {n} days asked: a token issued here ends no later than your current sign-in."), { n: ttl })) : "",
      el("p", {}, T("This token acts with your rights. Paste it only into a program of your own; never send it to anyone.")),
    );
    // the field takes the focus: its description reads the warning and the end
    secret.focus(); secret.select();
  });
  done(
    el("p", {}, `${T("Issued for")}: `, el("strong", {}, $("#user").textContent || T("Account"))),
    el("p", { class: "tt-warning" }, T("This token acts with your rights. Paste it only into a program of your own.")),
    req.label ? el("p", {}, T("This page was opened by a link, and the label came with it. Issue a token only if you asked for one yourself.")) : "",
    el("div", { class: "tt-row" },
      el("div", { class: "tt-field" }, el("label", { class: "sc-field" }, T("Label"), " ", label), el("span", { id: "tt-label-note", class: "tt-note" }, T("Empty: the server names it “personal tool”."))),
      el("label", { class: "sc-field" }, fill(T("Valid for (days, at most {n})"), { n: TOOL_TTL_MAX }), " ", days)),
    issue,
    msg,
  );
}

// ---- control panel (tenant administrators) -----------------------------------------------
const errText = (e) => `${e.message}${e.hint ? " — " + e.hint : ""}`;
const queueText = (q) => q.errorId ? `${q.filter}: ${q.errorId}` : `${q.filter}: ${q.more ? T("more than") + " " : ""}${q.open}`;
/** Drones with state, contact, locks, queue and errors; switch off/on, new token; workers. */
async function showDrones(openId) {
  current = null;
  const page = pageArea();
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
  try { await render(openId); } catch (e) { page.replaceChildren(errorView(e)); }
}

// ---- module console (tenant administrators); installing is on operator.html, a page without module code ----
function showModules() {
  current = null;
  const c = el("base-module-console");
  Object.assign(c, { api, t: T });
  pageArea().replaceChildren(c);
}

// ---- search (GET /v1/search): the field in the header, the hits on the frame's page ----------
/** One results element for the page's life (its live region stays); made at the first search. */
let searchResults = null;
/** Show the hits of `query` instead of the detail pane, at the address `#s=<query>` (so Back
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
  // the hits take the place of the detail pane beside the tree, like a page (no page is shown then)
  nav.hide(); pageBar = null; viewChanged();
  showSearchIn({ page: pageArea(), main: $("#detail"), field: $("#search"), results: searchResults, loc: location, hist: history }, query, { keep, all });
  selectInTree(null); markCurrent();
}
$("#search").t = T;
// suggestions while typing come from the same endpoint; one opens its object like a hit
$("#search").api = api;
// uploads still running on the page shown: asked first, as for every way off the page
$("#search").addEventListener("query", (ev) => { if (leaveRefused()) return; showSearch(ev.detail); });
$("#search").addEventListener("open", (ev) => { location.hash = ev.detail.href; });
// "/" moves to the search field when no field has the focus
document.addEventListener("keydown", (ev) => {
  if ($("#app").hidden || !focusesSearch(ev, document.activeElement)) return;
  ev.preventDefault();
  $("#search").focus();
});

let invite = inviteFromHash(location.hash);
// handed over: the secret is not held here any longer
if (invite) { redeemInvite(invite); invite = null; }
// signed in by the device cookie, or not
// a start that fails for another reason than a missing session says why (no silent fallback)
else runStart();
