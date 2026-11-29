// Versioned objects, conflicts as results and locks over the frame's api (TypeScript: client.d.ts).
//   import { client } from "./lib/client.js";
//   const c = client(api);
//   const doc = await c.get(id);                                        // { id, version, value }
//   const r = await c.save(doc, { "tasks:Task": { title: "New" } });    // { saved: Versioned } or { conflict: Versioned | null }
//   if ("conflict" in r) …                                             // nothing was written; r.conflict is the current state (null if unreadable)
//   c.throwOnConflict(r)                                                // the saved object, or throws ConflictError
//   await c.retry(id, (cur) => ({ "tasks:Task": { count: cur.value.count + 1 } }))   // reread and reapply on conflict
//   const lock = await c.lock([a, b], { mode: "write", ttl: 60 }); … await lock.release();
// save() sends an order (POST /v1/orders) with expectVersions and an Idempotency-Key, so module
// hooks run and a repeat after a lost answer does not write twice; changes are per type.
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
    /** Write changes ({ "ns:Type": { attr: value } }) against the version that was read: never
     *  throws for a conflict, returns it. The saved object is read again (hooks may have changed it). */
    async save(obj, changes, { lock } = {}) {
      const order = { ops: [{ op: "update", id: obj.id, types: changes }], expectVersions: { [obj.id]: obj.version } };
      if (lock) order.locks = [lock.id ?? lock];
      const key = globalThis.crypto?.randomUUID?.() ?? `${Date.now()}-${Math.random().toString(16).slice(2)}`;
      try {
        await api("/v1/orders", { method: "POST", headers: { ...json, "Idempotency-Key": key }, body: JSON.stringify(order) });
      } catch (e) {
        if (e instanceof ApiError && e.error_id === "version.changed") {
          // params.objects: per changed object {id, expected, current, object} (object: the current state)
          const hit = (e.params?.objects ?? []).find((x) => x.id === obj.id);
          return { conflict: hit?.object ? versioned(hit.object) : null };
        }
        throw e;
      }
      return { saved: await c.get(obj.id) };
    },
    /** The saved object of a save result, or a ConflictError. */
    throwOnConflict(result) { if (result.conflict !== undefined) throw new ConflictError(result.conflict); return result.saved; },
    /** Read, apply change(current) and save; on a conflict reread and try again (at most `times`). */
    async retry(id, change, { times = 3 } = {}) {
      let cur = await c.get(id);
      for (let i = 0; ; i++) {
        const r = await c.save(cur, change(cur));
        if (!("conflict" in r)) return r.saved;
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
