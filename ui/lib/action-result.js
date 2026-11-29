// The answer of a module operation as the frame shows it (<base-action>). Operations answer any JSON;
// these fields have a meaning for the frame, everything else is shown as details:
//   message      text for the person (or messageKey: a key of the module's texts, with messageArgs)
//   files        [{ object, name? }]                        the content of an object to download
//                [{ object, text, name? }]                  a text of an object (text type, e.g. dms:mdplain)
//                [{ name, mediaType?, base64 }]             small bytes in the answer itself
//   open         an object id the person may open next
// Only paths of the frame's API are built (ids are encoded); nothing here fetches.

const MAX_INLINE = 1024 * 1024;

/** Read an operation's answer: { message, messageKey, messageArgs, files, open, rest } (rest: the other fields). */
export function readResult(answer) {
  const out = { message: null, messageKey: null, messageArgs: {}, files: [], open: null, rest: null, raw: answer };
  if (answer == null) return out;
  if (typeof answer !== "object" || Array.isArray(answer)) { out.rest = answer; return out; }
  const rest = { ...answer };
  if (typeof answer.message === "string") { out.message = answer.message; delete rest.message; }
  if (typeof answer.messageKey === "string") {
    out.messageKey = answer.messageKey; delete rest.messageKey;
    if (answer.messageArgs && typeof answer.messageArgs === "object") { out.messageArgs = answer.messageArgs; delete rest.messageArgs; }
  }
  if (Array.isArray(answer.files)) {
    out.files = answer.files.map(fileOf).filter(Boolean);
    delete rest.files;
  }
  if (typeof answer.open === "string" && /^[0-9a-f-]{36}$/i.test(answer.open)) { out.open = answer.open; delete rest.open; }
  out.rest = Object.keys(rest).length ? rest : null;
  return out;
}

/** One entry of `files` as { kind, path?, name, mediaType?, base64? } or null when it is not understood. */
export function fileOf(f) {
  if (!f || typeof f !== "object") return null;
  const id = typeof f.object === "string" && /^[0-9a-f-]{36}$/i.test(f.object) ? f.object : null;
  const name = typeof f.name === "string" && f.name.trim() ? f.name.trim().replace(/[\\/]/g, "_") : null;
  if (id && typeof f.text === "string" && /^[\w-]+:[\w.-]+$/.test(f.text))
    return { kind: "text", path: `/v1/objects/${encodeURIComponent(id)}/texts/${encodeURIComponent(f.text)}`, name: name ?? `${f.text.split(":")[1]}`, object: id };
  if (id) return { kind: "content", path: `/v1/objects/${encodeURIComponent(id)}/content`, name, object: id };
  if (typeof f.base64 === "string" && name) {
    if (f.base64.length > Math.ceil(MAX_INLINE / 3) * 4) return { kind: "too-large", name };
    return { kind: "inline", name, mediaType: typeof f.mediaType === "string" ? f.mediaType : "application/octet-stream", base64: f.base64 };
  }
  return null;
}

/** The file name a download answer names (Content-Disposition), else the fallback. */
export function fileName(disposition, fallback) {
  const star = /filename\*=UTF-8''([^;]+)/i.exec(disposition ?? "");
  if (star) try { return decodeURIComponent(star[1]); } catch {}
  const plain = /filename="?([^";]+)"?/i.exec(disposition ?? "");
  return (plain?.[1] ?? fallback ?? "download").replace(/[\\/]/g, "_");
}

/** Bytes of a base64 string. */
export function bytesOf(base64) {
  const bin = atob(base64);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}
