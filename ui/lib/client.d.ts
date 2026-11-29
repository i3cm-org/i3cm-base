// Types of ui/lib/client.js.
/** The frame's authenticated fetch (rejects with ApiError). */
export type Api = (path: string, init?: RequestInit) => Promise<Response>;
export interface Versioned<T = Record<string, unknown>> { id: string; version: number; value: T }
/** A save either wrote (saved) or met a newer version (conflict: the current state, null if unreadable). */
export type SaveResult<T = Record<string, unknown>> = { saved: Versioned<T>; conflict?: undefined } | { saved?: undefined; conflict: Versioned<T> | null };
export class ConflictError extends Error { current: Versioned | null }
export interface Lock { id: string; objects: string[]; expires: string | null; release(some?: string[]): Promise<void> }
export interface Client {
  get<T = Record<string, unknown>>(id: string): Promise<Versioned<T>>;
  save<T = Record<string, unknown>>(obj: Versioned<T>, changes: Record<string, Record<string, unknown>>, opts?: { lock?: Lock | string }): Promise<SaveResult<T>>;
  throwOnConflict<T>(result: SaveResult<T>): Versioned<T>;
  retry<T = Record<string, unknown>>(id: string, change: (current: Versioned<T>) => Record<string, Record<string, unknown>>, opts?: { times?: number }): Promise<Versioned<T>>;
  lock(ids: string[], opts?: { mode?: "write" | "read"; ttl?: number }): Promise<Lock>;
}
export function client(api: Api): Client;
