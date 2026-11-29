// Versioned objects, conflicts as results and locks over the frame's api (TypeScript: client.d.ts).
//   import { client } from "./lib/client.js";
//   const c = client(api);
//   const doc = await c.get(id);                       // { id, version, value }
//   const r = await c.save(doc, { title: "New" });     // { saved: Versioned } or { conflict: Versioned | null }
//   if (r.conflict) …                                  // nothing was written; r.conflict is the current state
//   c.throwOnConflict(r)                               // the saved object, or throws ConflictError
//   await c.retry(id, (cur) => ({ count: cur.value.count + 1 }))   // reread and reapply on conflict
//   const lock = await c.lock([a, b], { mode: "write", ttl: 60 }); … await lock.release();
import { ApiError } from "./api-error.js";

export class ConflictError extends Error {
  constructor(current) { super("the object changed since it was read (version.changed)"); this.name = "ConflictError"; this.current = current; }
}

const versioned = (o) => ({ id: o.id ?? o._id, version: o._version, value: o });

export function client(api) {
  const json = { "Content-Type": "application/json" };
  const c = {
    /** Read an object with its version. */
    async get(id) { return versioned(await (await api(`/v1/objects/${encodeURIComponent(id)}`)).json()); },
    /** Write changes against the version that was read: never throws for a conflict, returns it. */
    async save(obj, changes, { lock } = {}) {
      const headers = { ...json, "If-Match": `"${obj.version}"`, ...(lock ? { "I3cm-Lock": lock.id ?? lock } : {}) };
      try {
        const r = await api(`/v1/objects/${encodeURIComponent(obj.id)}`, { method: "PATCH", headers, body: JSON.stringify(changes) });
        return { saved: versioned(await r.json()) };
      } catch (e) {
        if (e instanceof ApiError && e.error_id === "version.changed") {
          // params.objects: per changed object {id, expected, current, object} (object: the current state)
          const hit = (e.params?.objects ?? []).find((x) => x.id === obj.id);
          return { conflict: hit?.object ? versioned(hit.object) : null };
        }
        throw e;
      }
    },
    /** The saved object of a save result, or a ConflictError. */
    throwOnConflict(result) { if (result.conflict !== undefined) throw new ConflictError(result.conflict); return result.saved; },
    /** Read, apply change(current) and save; on a conflict reread and try again (at most `times`). */
    async retry(id, change, { times = 3 } = {}) {
      let cur = await c.get(id);
      for (let i = 0; ; i++) {
        const r = await c.save(cur, change(cur));
        if (r.saved) return r.saved;
        if (i + 1 >= times) throw new ConflictError(r.conflict);
        cur = r.conflict ?? (await c.get(id));
      }
    },
    /** Lock objects (write or read) for ttl seconds; release() frees all or some of them. */
    async lock(ids, { mode = "write", ttl = 60 } = {}) {
      const r = await (await api("/v1/locks", { method: "POST", headers: json, body: JSON.stringify({ objects: ids, mode, ttl }) })).json();
      const id = r.lock;
      return {
        id, objects: r.objects ?? ids, expires: r.expires ?? null,
        /** Release the whole lock, or only `some` of its objects. */
        release: async (some) => {
          if (some) await api(`/v1/locks/${encodeURIComponent(id)}/release`, { method: "POST", headers: json, body: JSON.stringify({ ids: some }) });
          else await api(`/v1/locks/${encodeURIComponent(id)}`, { method: "DELETE" });
        },
      };
    },
  };
  return c;
}
