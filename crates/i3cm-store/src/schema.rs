//! Database schema: system tables plus one table per type and per reference (generated
//! from the catalog). All statements are idempotent.

use i3cm_core::catalog::{Model, RefDef, TypeDef};
use i3cm_core::values::Col;

pub fn ident(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' }).collect()
}

pub fn type_table(t: &TypeDef) -> String {
    format!("t_{}_{}", ident(&t.ns), ident(&t.local))
}

/// the state of an object (deletion mark, placements, their ancestors): a function, because PL/pgSQL
/// keeps the plan per connection; the same query sent as text is planned anew on every call, and
/// views of many objects (a page of an end) call it once per object. `i3cm_placements` adds the
/// origins of the placements per room; `i3cm_state` stays for servers of earlier versions.
pub const STATE_FUNCTIONS: [&str; 4] = [
    r#"CREATE OR REPLACE FUNCTION i3cm_state(t uuid, o uuid) RETURNS TABLE (deleted_at timestamptz, room_id uuid, anc_id uuid) LANGUAGE plpgsql STABLE AS $f$
BEGIN
  RETURN QUERY SELECT s.deleted_at, p.room_id, a.anc_id FROM (SELECT x.deleted_at FROM object_state x WHERE x.tenant_id=t AND x.object_id=o AND x.valid_to IS NULL) s
    LEFT JOIN LATERAL (SELECT y.room_id FROM object_room y WHERE y.tenant_id=t AND y.object_id=o AND y.valid_to IS NULL) p ON true
    LEFT JOIN LATERAL (SELECT z.anc_id, z.depth FROM room_anc z WHERE z.tenant_id=t AND z.room_id=p.room_id) a ON true
    ORDER BY p.room_id, a.depth DESC;
END $f$"#,
    r#"CREATE OR REPLACE FUNCTION i3cm_state_at(t uuid, o uuid, v bigint) RETURNS TABLE (deleted_at timestamptz, room_id uuid, anc_id uuid) LANGUAGE plpgsql STABLE AS $f$
BEGIN
  RETURN QUERY SELECT s.deleted_at, p.room_id, a.anc_id FROM (SELECT x.deleted_at FROM object_state x WHERE x.tenant_id=t AND x.object_id=o AND x.valid_from <= v AND (x.valid_to IS NULL OR x.valid_to > v)) s
    LEFT JOIN LATERAL (SELECT y.room_id FROM object_room y WHERE y.tenant_id=t AND y.object_id=o AND y.valid_from <= v AND (y.valid_to IS NULL OR y.valid_to > v)) p ON true
    LEFT JOIN LATERAL (SELECT z.anc_id, z.depth FROM room_anc z WHERE z.tenant_id=t AND z.room_id=p.room_id) a ON true
    ORDER BY p.room_id, a.depth DESC;
END $f$"#,
    r#"CREATE OR REPLACE FUNCTION i3cm_placements(t uuid, o uuid) RETURNS TABLE (deleted_at timestamptz, room_id uuid, anc_id uuid, origins text[]) LANGUAGE plpgsql STABLE AS $f$
BEGIN
  RETURN QUERY SELECT s.deleted_at, p.room_id, a.anc_id, p.origins FROM (SELECT x.deleted_at FROM object_state x WHERE x.tenant_id=t AND x.object_id=o AND x.valid_to IS NULL) s
    LEFT JOIN LATERAL (SELECT y.room_id, array_agg(y.origin ORDER BY y.origin) AS origins FROM object_room y WHERE y.tenant_id=t AND y.object_id=o AND y.valid_to IS NULL GROUP BY y.room_id) p ON true
    LEFT JOIN LATERAL (SELECT z.anc_id, z.depth FROM room_anc z WHERE z.tenant_id=t AND z.room_id=p.room_id) a ON true
    ORDER BY p.room_id, a.depth DESC;
END $f$"#,
    r#"CREATE OR REPLACE FUNCTION i3cm_placements_at(t uuid, o uuid, v bigint) RETURNS TABLE (deleted_at timestamptz, room_id uuid, anc_id uuid, origins text[]) LANGUAGE plpgsql STABLE AS $f$
BEGIN
  RETURN QUERY SELECT s.deleted_at, p.room_id, a.anc_id, p.origins FROM (SELECT x.deleted_at FROM object_state x WHERE x.tenant_id=t AND x.object_id=o AND x.valid_from <= v AND (x.valid_to IS NULL OR x.valid_to > v)) s
    LEFT JOIN LATERAL (SELECT y.room_id, array_agg(y.origin ORDER BY y.origin) AS origins FROM object_room y WHERE y.tenant_id=t AND y.object_id=o AND y.valid_from <= v AND (y.valid_to IS NULL OR y.valid_to > v) GROUP BY y.room_id) p ON true
    LEFT JOIN LATERAL (SELECT z.anc_id, z.depth FROM room_anc z WHERE z.tenant_id=t AND z.room_id=p.room_id) a ON true
    ORDER BY p.room_id, a.depth DESC;
END $f$"#,
];

pub fn ref_table(r: &RefDef) -> String {
    format!("r_{}", ident(&r.name.replace([':', '.'], "_")))
}

/// Quoted column name of an attribute.
pub fn col(name: &str) -> String {
    format!("\"{}\"", name.replace('"', ""))
}

/// The kernel's tables. Each statement runs once per database and is recorded by its fingerprint
/// (`schema_ensure`): edit a comment freely, but any other edit of a statement makes it a new one
/// that runs once more on every database. Undo an earlier statement with a later one (a
/// `DROP INDEX` after its `CREATE INDEX` is recognised and keeps the earlier one from running
/// again), never by editing it. A statement added again with the same text after its undo never
/// runs (its fingerprint is recorded): to redo something, write a changed statement. Comment lines
/// and whitespace do not count, also inside string literals and `$$` bodies. (A database set up by a version before 0.12.5, which recorded one
/// fingerprint of the whole schema, is taken over without DDL only while this text and the catalog
/// statements are byte for byte the ones that version recorded.)
pub const SYSTEM: &str = r#"
CREATE TABLE IF NOT EXISTS tenant (id uuid PRIMARY KEY, name text UNIQUE NOT NULL, root_room uuid, created_at timestamptz NOT NULL DEFAULT now());
DO $$ BEGIN IF NOT EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema = current_schema() AND table_name = 'tenant' AND column_name = 'development') THEN ALTER TABLE tenant ADD COLUMN development boolean NOT NULL DEFAULT false; END IF; END $$;
ALTER TABLE tenant ADD COLUMN IF NOT EXISTS time_zone text;
ALTER TABLE tenant ADD COLUMN IF NOT EXISTS life_id uuid NOT NULL DEFAULT gen_random_uuid();
-- since when a tenant is a development tenant (its creation, or the one-way switch)
ALTER TABLE tenant ADD COLUMN IF NOT EXISTS development_since timestamptz;
UPDATE tenant SET development_since = created_at WHERE development AND development_since IS NULL;
-- the operator tenant of the instance: at most one (created with `init-tenant --operator`)
DO $$ BEGIN IF NOT EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema = current_schema() AND table_name = 'tenant' AND column_name = 'operator') THEN ALTER TABLE tenant ADD COLUMN operator boolean NOT NULL DEFAULT false; END IF; END $$;
DO $$ BEGIN IF NOT EXISTS (SELECT 1 FROM pg_indexes WHERE schemaname = current_schema() AND indexname = 'tenant_one_operator') THEN CREATE UNIQUE INDEX tenant_one_operator ON tenant ((true)) WHERE operator; END IF; END $$;
CREATE SEQUENCE IF NOT EXISTS txn_seq;
CREATE TABLE IF NOT EXISTS txn (tenant_id uuid NOT NULL, id bigint NOT NULL, at timestamptz NOT NULL DEFAULT now(), account uuid, PRIMARY KEY (tenant_id, id));
DO $$ BEGIN IF NOT EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema = current_schema() AND table_name = 'txn' AND column_name = 'seq') THEN ALTER TABLE txn ADD COLUMN seq bigint; END IF; END $$;
CREATE UNIQUE INDEX IF NOT EXISTS txn_seq_per_tenant ON txn (tenant_id, seq) WHERE seq IS NOT NULL;
CREATE TABLE IF NOT EXISTS tenant_clock (tenant_id uuid PRIMARY KEY, seq bigint NOT NULL);
CREATE TABLE IF NOT EXISTS object (tenant_id uuid NOT NULL, id uuid NOT NULL, created_by uuid, created_at timestamptz NOT NULL DEFAULT now(), created_txn bigint NOT NULL, PRIMARY KEY (tenant_id, id));
ALTER TABLE object ADD COLUMN IF NOT EXISTS last_txn bigint;
CREATE TABLE IF NOT EXISTS object_change (tenant_id uuid NOT NULL, object_id uuid NOT NULL, txn bigint NOT NULL, PRIMARY KEY (tenant_id, object_id, txn));
-- what changed: 0 a version of the object (`_version`), 1 a placement
DO $$ BEGIN IF NOT EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema = current_schema() AND table_name = 'object_change' AND column_name = 'kind') THEN
  ALTER TABLE object_change ADD COLUMN kind smallint NOT NULL DEFAULT 0;
  ALTER TABLE object_change DROP CONSTRAINT object_change_pkey;
  ALTER TABLE object_change ADD PRIMARY KEY (tenant_id, object_id, txn, kind);
END IF; END $$;
CREATE TABLE IF NOT EXISTS lease (tenant_id uuid NOT NULL, id text NOT NULL, object_id uuid NOT NULL, mode text NOT NULL, holder uuid NOT NULL, expires_at timestamptz NOT NULL, created_at timestamptz NOT NULL DEFAULT now(), PRIMARY KEY (tenant_id, id, object_id));
CREATE INDEX IF NOT EXISTS lease_object ON lease (tenant_id, object_id);
ALTER TABLE lease ADD COLUMN IF NOT EXISTS scope text NOT NULL DEFAULT 'all';
ALTER TABLE lease ADD COLUMN IF NOT EXISTS wopi_lock_id text;
-- a part (`@partOf`) locked with its whole: guarded, but not counted against the account's limit
ALTER TABLE lease ADD COLUMN IF NOT EXISTS part boolean NOT NULL DEFAULT false;
CREATE TABLE IF NOT EXISTS wopi_session (tenant_id uuid NOT NULL, hash text PRIMARY KEY, account uuid NOT NULL, object_id uuid NOT NULL, mode text NOT NULL, expires_at timestamptz NOT NULL);
CREATE TABLE IF NOT EXISTS wopi_buffer (tenant_id uuid NOT NULL, object_id uuid NOT NULL, sha256 text NOT NULL, size bigint NOT NULL, media_type text NOT NULL, lease_id text NOT NULL, account uuid NOT NULL, updated_at timestamptz NOT NULL DEFAULT now(), PRIMARY KEY (tenant_id, object_id));
-- a pass has a public id beside its token (a save conflict names it as its session), the version
-- the editor stands on (set when the pass is issued, moved by each save of the pass) and the
-- name, file name and media type the person saw; passes issued before get an id, the rest empty
ALTER TABLE wopi_session ADD COLUMN IF NOT EXISTS id uuid NOT NULL DEFAULT gen_random_uuid();
ALTER TABLE wopi_session ADD COLUMN IF NOT EXISTS version_at_open bigint;
ALTER TABLE wopi_session ADD COLUMN IF NOT EXISTS name text;
ALTER TABLE wopi_session ADD COLUMN IF NOT EXISTS filename text;
ALTER TABLE wopi_session ADD COLUMN IF NOT EXISTS media_type text;
-- the pass that last wrote an autosave buffer (empty for buffers written before)
ALTER TABLE wopi_buffer ADD COLUMN IF NOT EXISTS session uuid;
-- breaking a lock is a transaction of its own (`function = 'break'`) with a line in `txn_audit`;
-- `lease_break` keeps the breaks recorded before and is no longer written
CREATE TABLE IF NOT EXISTS lease_break (tenant_id uuid NOT NULL, lease text NOT NULL, broken_by uuid NOT NULL, holder uuid NOT NULL, at timestamptz NOT NULL DEFAULT now());
CREATE SEQUENCE IF NOT EXISTS filter_event_seq;
CREATE TABLE IF NOT EXISTS filter_event (seq bigint PRIMARY KEY DEFAULT nextval('filter_event_seq'), tenant_id uuid NOT NULL, filter text NOT NULL, object_id uuid NOT NULL, kind text NOT NULL, type_name text NOT NULL, room_id uuid, at timestamptz NOT NULL DEFAULT now());
CREATE INDEX IF NOT EXISTS filter_event_by ON filter_event (tenant_id, filter, seq);
CREATE TABLE IF NOT EXISTS filter_event_pruned (tenant_id uuid PRIMARY KEY, upto bigint NOT NULL);
ALTER TABLE filter_event ALTER COLUMN seq DROP DEFAULT;
DO $$ BEGIN IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'filter_event_tenant_seq') THEN ALTER TABLE filter_event DROP CONSTRAINT IF EXISTS filter_event_pkey; DELETE FROM filter_event; ALTER TABLE filter_event ADD CONSTRAINT filter_event_tenant_seq PRIMARY KEY (tenant_id, seq); END IF; END $$;
CREATE TABLE IF NOT EXISTS purge_log (id bigserial PRIMARY KEY, at timestamptz NOT NULL DEFAULT now(), tenant_id uuid NOT NULL, kind text NOT NULL, target text NOT NULL, who text NOT NULL, summary jsonb NOT NULL);
CREATE TABLE IF NOT EXISTS filter_event_gone (tenant_id uuid NOT NULL, filter text NOT NULL, upto bigint NOT NULL, PRIMARY KEY (tenant_id, filter));
CREATE TABLE IF NOT EXISTS drone_error (tenant_id uuid NOT NULL, account uuid NOT NULL, at timestamptz NOT NULL DEFAULT now(), error_id text NOT NULL, description text NOT NULL);
CREATE INDEX IF NOT EXISTS drone_error_by ON drone_error (tenant_id, account, at);
CREATE TABLE IF NOT EXISTS object_state (tenant_id uuid NOT NULL, object_id uuid NOT NULL, room_id uuid NOT NULL, deleted_at timestamptz, valid_from bigint NOT NULL, valid_to bigint, PRIMARY KEY (tenant_id, object_id, valid_from));
CREATE UNIQUE INDEX IF NOT EXISTS object_state_cur ON object_state (tenant_id, object_id) WHERE valid_to IS NULL;
CREATE INDEX IF NOT EXISTS object_state_room ON object_state (tenant_id, room_id) WHERE valid_to IS NULL AND deleted_at IS NULL;
CREATE INDEX IF NOT EXISTS object_state_room_id ON object_state (tenant_id, room_id, object_id) WHERE valid_to IS NULL AND deleted_at IS NULL;
-- placements: an object lies in one or more rooms (`origin`: '' its own, 'whole:<reference>:<level>'
-- through the whole it is a part of); a room lies in its parent; versioned like the object's state
CREATE TABLE IF NOT EXISTS object_room (tenant_id uuid NOT NULL, object_id uuid NOT NULL, room_id uuid NOT NULL, origin text NOT NULL DEFAULT '', valid_from bigint NOT NULL, valid_to bigint, PRIMARY KEY (tenant_id, object_id, room_id, origin, valid_from));
CREATE UNIQUE INDEX IF NOT EXISTS object_room_cur ON object_room (tenant_id, object_id, room_id, origin) WHERE valid_to IS NULL;
-- object_id only included: as a key column the planner skip-scans this index for lookups by
-- object while the statistics of a growing tenant are stale
DROP INDEX IF EXISTS object_room_by_room;
DROP INDEX IF EXISTS object_room_in_room;
CREATE INDEX IF NOT EXISTS object_room_listed ON object_room (tenant_id, room_id, valid_from, object_id) INCLUDE (origin) WHERE valid_to IS NULL;
-- ancestors of every room (derived from the placements of rooms, not versioned): one row for the
-- room itself (depth 0) and one per ancestor
CREATE TABLE IF NOT EXISTS room_anc (tenant_id uuid NOT NULL, room_id uuid NOT NULL, anc_id uuid NOT NULL, depth int NOT NULL, PRIMARY KEY (tenant_id, room_id, anc_id));
CREATE INDEX IF NOT EXISTS room_anc_down ON room_anc (tenant_id, anc_id, room_id);
-- the room of an object's state is replaced by its placements
ALTER TABLE object_state ALTER COLUMN room_id DROP NOT NULL;
-- a frozen object keeps its data (derived texts excepted); freezing is a new state row
DO $$ BEGIN IF NOT EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema = current_schema() AND table_name = 'object_state' AND column_name = 'frozen') THEN ALTER TABLE object_state ADD COLUMN frozen boolean NOT NULL DEFAULT false; END IF; END $$;
-- its indexes would only mislead the planner (every new row has no room)
DROP INDEX IF EXISTS object_state_room;
DROP INDEX IF EXISTS object_state_room_id;
-- one-time data migrations already done (by name)
CREATE TABLE IF NOT EXISTS kern_migration (name text PRIMARY KEY, done_at timestamptz NOT NULL DEFAULT now());
CREATE TABLE IF NOT EXISTS object_type (tenant_id uuid NOT NULL, object_id uuid NOT NULL, type_name text NOT NULL, implied boolean NOT NULL, deleted_at timestamptz, valid_from bigint NOT NULL, valid_to bigint, PRIMARY KEY (tenant_id, object_id, type_name, valid_from));
CREATE INDEX IF NOT EXISTS object_type_cur ON object_type (tenant_id, object_id) WHERE valid_to IS NULL;
CREATE TABLE IF NOT EXISTS blob (sha256 text PRIMARY KEY, data bytea NOT NULL);
ALTER TABLE blob ADD COLUMN IF NOT EXISTS stored_at timestamptz NOT NULL DEFAULT now();
CREATE TABLE IF NOT EXISTS upload (id text PRIMARY KEY, tenant_id uuid NOT NULL, account uuid NOT NULL, state text NOT NULL, created_at timestamptz NOT NULL DEFAULT now(), expires_at timestamptz NOT NULL, sha256 text, size bigint, expect_sha256 text, consumed_txn bigint, updated_at timestamptz NOT NULL DEFAULT now());
ALTER TABLE upload ADD COLUMN IF NOT EXISTS updated_at timestamptz NOT NULL DEFAULT now();
ALTER TABLE upload ADD COLUMN IF NOT EXISTS media_type text;
ALTER TABLE upload ADD COLUMN IF NOT EXISTS filename text;
CREATE INDEX IF NOT EXISTS upload_owner ON upload (tenant_id, account, state);
CREATE INDEX IF NOT EXISTS upload_expiry ON upload (expires_at);
CREATE TABLE IF NOT EXISTS upload_part (upload_id text NOT NULL, n int NOT NULL, sha256 text NOT NULL, size bigint NOT NULL, PRIMARY KEY (upload_id, n));
CREATE TABLE IF NOT EXISTS idempotency (tenant_id uuid NOT NULL, account uuid NOT NULL, key text NOT NULL, scope text NOT NULL, body_sha text NOT NULL, state text NOT NULL, status int, response jsonb, created_at timestamptz NOT NULL DEFAULT now(), PRIMARY KEY (tenant_id, account, key));
CREATE INDEX IF NOT EXISTS idempotency_age ON idempotency (created_at);
CREATE TABLE IF NOT EXISTS content (tenant_id uuid NOT NULL, object_id uuid NOT NULL, sha256 text NOT NULL, media_type text NOT NULL, size bigint NOT NULL, filename text, valid_from bigint NOT NULL, valid_to bigint, PRIMARY KEY (tenant_id, object_id, valid_from));
CREATE TABLE IF NOT EXISTS text_part (tenant_id uuid NOT NULL, object_id uuid NOT NULL, text_type text NOT NULL, content text NOT NULL, media_type text NOT NULL, valid_from bigint NOT NULL, valid_to bigint, PRIMARY KEY (tenant_id, object_id, text_type, valid_from));
CREATE TABLE IF NOT EXISTS profile (tenant_id uuid NOT NULL, name text NOT NULL, guardian boolean NOT NULL, PRIMARY KEY (tenant_id, name));
CREATE TABLE IF NOT EXISTS profile_right (tenant_id uuid NOT NULL, profile text NOT NULL, idx int NOT NULL, sign text NOT NULL, arts text[] NOT NULL, types text[] NOT NULL, room_id uuid NOT NULL, PRIMARY KEY (tenant_id, profile, idx));
CREATE TABLE IF NOT EXISTS profile_include (tenant_id uuid NOT NULL, profile text NOT NULL, includes text NOT NULL, PRIMARY KEY (tenant_id, profile, includes));
CREATE TABLE IF NOT EXISTS assignment (tenant_id uuid NOT NULL, id uuid NOT NULL, profile text NOT NULL, carrier uuid NOT NULL, valid_from bigint NOT NULL, valid_to bigint, PRIMARY KEY (tenant_id, id, valid_from));
CREATE INDEX IF NOT EXISTS assignment_cur ON assignment (tenant_id, carrier) WHERE valid_to IS NULL;
-- the room an assignment acts at; NULL: each right at the fixed room the profile names
ALTER TABLE assignment ADD COLUMN IF NOT EXISTS room_id uuid;
-- assignments are objects (`base:Assignment`); `room_grant` is derived from them in the same
-- transaction: one row per live assignment with a live holder (the rows of `assignment` are moved
-- into objects once, see `migrate_assignments`)
CREATE TABLE IF NOT EXISTS room_grant (tenant_id uuid NOT NULL, assignment_id uuid NOT NULL, holder uuid NOT NULL, room_id uuid NOT NULL, profile text NOT NULL, profile_rooms boolean NOT NULL, PRIMARY KEY (tenant_id, assignment_id));
CREATE INDEX IF NOT EXISTS room_grant_holder ON room_grant (tenant_id, holder);
CREATE INDEX IF NOT EXISTS room_grant_room ON room_grant (tenant_id, room_id);
-- a right without a fixed room acts only at the room of an assignment
ALTER TABLE profile_right ALTER COLUMN room_id DROP NOT NULL;
-- tokens and invitations are objects (`base:Token`, `base:Invitation`) carrying the hash of their
-- secret, never the secret; this table is derived from them (written with each object, rebuilt
-- at start and on demand, `rebuild_token_hash`) and keyed by the hash for the sign-in. The row
-- stays while the object exists, also when the token or invitation is revoked, used or expired
-- (the sign-in tells a revoked token from an unknown one). The former tables `token` and
-- `invitation` are moved into objects at start (`migrate_credentials`) and then renamed
-- `token_moved` and `invitation_moved`; rows that cannot be moved stay in `credentials_unmoved`.
CREATE TABLE IF NOT EXISTS token_hash (hash text PRIMARY KEY, tenant_id uuid NOT NULL, kind text NOT NULL, object_id uuid NOT NULL, account uuid NOT NULL);
CREATE UNIQUE INDEX IF NOT EXISTS token_hash_object ON token_hash (tenant_id, object_id);
CREATE INDEX IF NOT EXISTS token_hash_account ON token_hash (tenant_id, account);
-- when a token was last used: fleeting, not part of the object
CREATE TABLE IF NOT EXISTS credentials_unmoved (tenant_id uuid NOT NULL, kind text NOT NULL, reason text NOT NULL, row jsonb NOT NULL, at timestamptz NOT NULL DEFAULT now());
CREATE TABLE IF NOT EXISTS token_use (tenant_id uuid NOT NULL, object_id uuid NOT NULL, last_used timestamptz NOT NULL, PRIMARY KEY (tenant_id, object_id));
-- redemption attempts after an agent invitation was used (shown to its sponsor): a counter, not a
-- version of the object, so that repeating a used secret writes no history
CREATE TABLE IF NOT EXISTS invitation_attempt (tenant_id uuid NOT NULL, object_id uuid NOT NULL, attempts int NOT NULL, PRIMARY KEY (tenant_id, object_id));
-- hosts of the operator tenant: the controller's lock and its last report (never secrets)
CREATE TABLE IF NOT EXISTS host_state (host uuid PRIMARY KEY, lock_holder text, lock_until timestamptz, report jsonb, reported_at timestamptz);
-- the generation of the desired state of the hosts: rises with every change, never falls
CREATE TABLE IF NOT EXISTS host_generation (id int PRIMARY KEY DEFAULT 1 CHECK (id = 1), generation bigint NOT NULL);
INSERT INTO host_generation (id, generation) VALUES (1, 1) ON CONFLICT (id) DO NOTHING;
-- the catalog: the last list version written per source
CREATE TABLE IF NOT EXISTS registry_source (source text PRIMARY KEY, list_version bigint NOT NULL, updated_at timestamptz NOT NULL DEFAULT now());
-- every install requested (also removed ones): its tenant, and the limit on new packages per day
CREATE TABLE IF NOT EXISTS install_request (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, name text NOT NULL, version text NOT NULL, new_package boolean NOT NULL, created_at timestamptz NOT NULL DEFAULT now());
CREATE INDEX IF NOT EXISTS install_request_tenant ON install_request (tenant_id, created_at);
-- tokens issued over the bridge: per deployment, the token in the drone's tenant, the reason, how
-- often a provisional token was replaced, and when it was acknowledged or ended unacknowledged
-- a controller's renewal of its own token: the old one ends at the first use of the new one
CREATE TABLE IF NOT EXISTS host_renewal (token uuid PRIMARY KEY, old uuid NOT NULL, host uuid NOT NULL, issued_at timestamptz NOT NULL DEFAULT now(), used_at timestamptz);
CREATE TABLE IF NOT EXISTS bridge_token (token uuid PRIMARY KEY, deployment uuid NOT NULL, tenant_id uuid NOT NULL, account uuid NOT NULL, reason text NOT NULL, issued_at timestamptz NOT NULL DEFAULT now(), expires_at timestamptz NOT NULL, replaces int NOT NULL DEFAULT 0, acked_at timestamptz, ended_at timestamptz);
CREATE INDEX IF NOT EXISTS bridge_token_deployment ON bridge_token (deployment, issued_at);
DO $$ BEGIN IF NOT EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema = current_schema() AND table_name = 'profile_right' AND column_name = 'cond') THEN ALTER TABLE profile_right ADD COLUMN cond text; END IF; END $$;
DO $$ BEGIN
  IF NOT EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema = current_schema() AND table_name = 'txn' AND column_name = 'module') THEN
    ALTER TABLE txn ADD COLUMN module text, ADD COLUMN function text, ADD COLUMN tool text;
  END IF;
END $$;
-- the token the request of a transaction came with, and its label then (NULL: the kernel's own
-- work, the command line): taken from the transaction-local settings `i3cm.token` and
-- `i3cm.token_label` an order sets when it begins, so every row of `txn` it writes names them
DO $$ BEGIN
  IF NOT EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema = current_schema() AND table_name = 'txn' AND column_name = 'token_id') THEN
    ALTER TABLE txn ADD COLUMN token_id uuid DEFAULT nullif(current_setting('i3cm.token', true), '')::uuid,
                    ADD COLUMN token_label text DEFAULT nullif(current_setting('i3cm.token_label', true), '');
  END IF;
END $$;
CREATE TABLE IF NOT EXISTS txn_audit (tenant_id uuid NOT NULL, txn bigint NOT NULL, seq int NOT NULL, depth int NOT NULL, module text, function text, identity uuid NOT NULL, action text NOT NULL, target text, PRIMARY KEY (tenant_id, txn, seq));
-- an order of an agent a person invited is made on the person's behalf (the sponsor): recorded
-- with the order and with each of its audit lines
ALTER TABLE txn ADD COLUMN IF NOT EXISTS on_behalf_of uuid;
ALTER TABLE txn_audit ADD COLUMN IF NOT EXISTS on_behalf_of uuid;
-- an assignment with the mask `read`: only `read` of its profile's rights acts (blocks still act)
ALTER TABLE room_grant ADD COLUMN IF NOT EXISTS read_only boolean NOT NULL DEFAULT false;
CREATE TABLE IF NOT EXISTS module_install (name text PRIMARY KEY, version text NOT NULL, sha256 text NOT NULL, installed_at timestamptz NOT NULL DEFAULT now(), catalog jsonb NOT NULL);
-- every package ever installed per module (module_install holds the latest): a container whose
-- kept package is an earlier one (its own modules volume, blue/green, a volume restored apart from
-- the database) still finds it accepted; its signature is checked under the current trust anyway
CREATE TABLE IF NOT EXISTS module_install_history (name text NOT NULL, version text NOT NULL, sha256 text NOT NULL, installed_at timestamptz NOT NULL DEFAULT now(), PRIMARY KEY (name, sha256));
INSERT INTO module_install_history (name, version, sha256, installed_at) SELECT name, version, sha256, installed_at FROM module_install ON CONFLICT DO NOTHING;
CREATE TABLE IF NOT EXISTS module_active (tenant_id uuid NOT NULL, name text NOT NULL, activated_at timestamptz NOT NULL DEFAULT now(), txn bigint, PRIMARY KEY (tenant_id, name));
-- the module version a tenant last ran its lifecycle hooks for (`on: activate`, `on: upgrade`)
CREATE TABLE IF NOT EXISTS module_version (tenant_id uuid NOT NULL, name text NOT NULL, version text, PRIMARY KEY (tenant_id, name));
-- `sections`: the state of lifecycle hooks that answered `more` (the module waits until they end)
ALTER TABLE module_version ADD COLUMN IF NOT EXISTS sections jsonb;
-- the tenants whose module sync ran for a catalog (fingerprint); `state`: complete, held_modules
-- (open, failed modules held), stale (another catalog synced the tenant since); `complete` is
-- kept for older servers
CREATE TABLE IF NOT EXISTS tenant_sync (tenant_id uuid NOT NULL, catalog text NOT NULL, complete boolean NOT NULL, synced_at timestamptz NOT NULL DEFAULT now(), PRIMARY KEY (tenant_id, catalog));
ALTER TABLE tenant_sync ADD COLUMN IF NOT EXISTS state text;
ALTER TABLE tenant_sync ALTER COLUMN state SET DEFAULT 'complete';
UPDATE tenant_sync SET state = CASE WHEN complete THEN 'complete' ELSE 'stale' END WHERE state IS NULL;
ALTER TABLE tenant_sync ALTER COLUMN state SET NOT NULL;
-- `epoch` (0.11.1 previews) is not used any more
ALTER TABLE tenant_sync DROP COLUMN IF EXISTS epoch;
-- the generation of the latest serving instance that recorded the catalog (NULL: a tool or the
-- command line, counts as oldest)
ALTER TABLE tenant_sync ADD COLUMN IF NOT EXISTS generation bigint;
-- what the last sync for the catalog reported beyond its changes (`frozenSkipped`,
-- `requiresUnmet`, `partsWidened`), kept for `upgrade-012`; NULL when it reported none of them
ALTER TABLE tenant_sync ADD COLUMN IF NOT EXISTS report jsonb;
-- profiles a module sync replaced whose rows of an earlier package carried a condition, a minus
-- right or a block the new package lacks (their assignments act without it from then on), for
-- `upgrade-012`
CREATE TABLE IF NOT EXISTS profile_replaced (tenant_id uuid NOT NULL, profile text NOT NULL, reason text NOT NULL, blocks boolean NOT NULL, replaced_at timestamptz NOT NULL DEFAULT now(), PRIMARY KEY (tenant_id, profile));
-- profiles whose assignments give less or more since 0.12 (a condition, a minus right, a removed
-- block, a module not loaded), accepted per tenant by the operator with
-- `upgrade-012 --accept-dropped`
CREATE TABLE IF NOT EXISTS upgrade_accept (tenant_id uuid NOT NULL, profile text NOT NULL, reason text NOT NULL, accepted_by text NOT NULL, accepted_at timestamptz NOT NULL DEFAULT now(), PRIMARY KEY (tenant_id, profile));
-- serving instances: a generation from the sequence (strictly increasing, no clock), the catalog
-- they run, a heartbeat
CREATE SEQUENCE IF NOT EXISTS server_generation;
CREATE TABLE IF NOT EXISTS server_instance (generation bigint PRIMARY KEY, catalog text NOT NULL, host text, started_at timestamptz NOT NULL DEFAULT now(), last_seen timestamptz NOT NULL DEFAULT now());
-- the liveness the instance counts with (its `I3CM_INSTANCE_ALIVE`), so that others judge its
-- heartbeat by it
ALTER TABLE server_instance ADD COLUMN IF NOT EXISTS alive_secs integer;
-- secrets of the instance, created on first use (`worker_cache`: HMAC key of precompiled workers)
CREATE TABLE IF NOT EXISTS instance_secret (name text PRIMARY KEY, value bytea NOT NULL, created_at timestamptz NOT NULL DEFAULT now());
CREATE TABLE IF NOT EXISTS module_held (tenant_id uuid NOT NULL, catalog text NOT NULL, module text NOT NULL, error_id text NOT NULL, held_at timestamptz NOT NULL DEFAULT now(), PRIMARY KEY (tenant_id, catalog, module));
CREATE TABLE IF NOT EXISTS module_carrier (tenant_id uuid NOT NULL, module text NOT NULL, name text NOT NULL, account uuid NOT NULL, PRIMARY KEY (tenant_id, name));
-- generators and their templates are objects (`base:Generator`, `base:GeneratorTemplate`), each
-- run a version of its generator with what it created; the rows of the former tables
-- `generator`, `generator_template`, `generator_run` and `generator_notice` are moved into
-- objects at start (`migrate_generators`, each tenant recorded in `kern_migration`), and the
-- tables, with all their rows, are then renamed `*_moved`; rows that cannot be moved are copied
-- to `generators_unmoved` (not tried again).
CREATE TABLE IF NOT EXISTS generators_unmoved (tenant_id uuid NOT NULL, kind text NOT NULL, reason text NOT NULL, row jsonb NOT NULL, at timestamptz NOT NULL DEFAULT now());
CREATE TABLE IF NOT EXISTS module_room (tenant_id uuid NOT NULL, name text NOT NULL, room_id uuid NOT NULL, PRIMARY KEY (tenant_id, name));
-- hidden objects (their parts are hidden through them, computed when read): the current state
-- only, no version of the object; hiding and showing again are lines in txn_audit
CREATE TABLE IF NOT EXISTS object_hidden (tenant_id uuid NOT NULL, object_id uuid NOT NULL, at timestamptz NOT NULL DEFAULT now(), by_account uuid NOT NULL, on_behalf_of uuid, reason text, PRIMARY KEY (tenant_id, object_id));
DO $$ BEGIN IF EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema = current_schema() AND table_name = 'object_hidden' AND column_name = 'txn') THEN ALTER TABLE object_hidden DROP COLUMN txn; END IF; END $$;
-- rooms protected against writing: a path through one of them grants only reading, earlier
-- versions, derived texts and the protection itself (to everyone but the kernel); the current
-- state only, no version of the room; protecting and lifting are lines in txn_audit
CREATE TABLE IF NOT EXISTS room_protect (tenant_id uuid NOT NULL, room_id uuid NOT NULL, at timestamptz NOT NULL DEFAULT now(), by_account uuid NOT NULL, on_behalf_of uuid, PRIMARY KEY (tenant_id, room_id));
-- objects a placement rule passed over because its move would have gone into or out of the
-- protected room `room_id` (or one below it): the order that lifts that protection applies the
-- rules to them again. A row too many only makes the rules look once more.
CREATE TABLE IF NOT EXISTS rules_deferred (tenant_id uuid NOT NULL, room_id uuid NOT NULL, object_id uuid NOT NULL, PRIMARY KEY (tenant_id, room_id, object_id));
-- the own room of a person account (outside the tree under the root), created at its first use
CREATE TABLE IF NOT EXISTS person_room (tenant_id uuid NOT NULL, account uuid NOT NULL, room_id uuid NOT NULL, PRIMARY KEY (tenant_id, account));
CREATE UNIQUE INDEX IF NOT EXISTS person_room_room ON person_room (tenant_id, room_id);
-- backup: the reader finds the changes of a transaction through these indexes (objects changed,
-- objects created, purges and redactions), and the tables a module sync writes name the transaction that wrote
-- their row
CREATE INDEX IF NOT EXISTS object_change_txn ON object_change (tenant_id, txn);
CREATE INDEX IF NOT EXISTS object_created ON object (tenant_id, created_txn);
ALTER TABLE purge_log ADD COLUMN IF NOT EXISTS txn bigint;
CREATE INDEX IF NOT EXISTS purge_log_txn ON purge_log (tenant_id, txn) WHERE txn IS NOT NULL;
ALTER TABLE module_room ADD COLUMN IF NOT EXISTS txn bigint;
ALTER TABLE module_carrier ADD COLUMN IF NOT EXISTS txn bigint;
ALTER TABLE module_version ADD COLUMN IF NOT EXISTS txn bigint;
-- a tenant restored without its contents yet (phase rows done, phase contents to come)
CREATE TABLE IF NOT EXISTS restore_pending (tenant_id uuid PRIMARY KEY, until bigint NOT NULL, started_at timestamptz NOT NULL DEFAULT now());
ALTER TABLE restore_pending ADD COLUMN IF NOT EXISTS origin_tenant uuid;
ALTER TABLE restore_pending ADD COLUMN IF NOT EXISTS origin text;
CREATE INDEX IF NOT EXISTS restore_pending_origin ON restore_pending (origin);
-- blobs per tenant by hash and size, counted: content rows (every version), autosave buffers and valid pickup tickets
CREATE TABLE IF NOT EXISTS tenant_blob (tenant_id uuid NOT NULL, sha256 text NOT NULL, size bigint NOT NULL, refs bigint NOT NULL DEFAULT 0, stored_at timestamptz NOT NULL DEFAULT now(), unref_at timestamptz, PRIMARY KEY (tenant_id, sha256, size));
CREATE INDEX IF NOT EXISTS tenant_blob_orphans ON tenant_blob (tenant_id, unref_at) WHERE refs = 0;
-- pickup tickets (volatile): a completed upload or a reused content, attached once by whoever holds the ticket
CREATE TABLE IF NOT EXISTS pickup (ticket_hash text PRIMARY KEY, tenant_id uuid NOT NULL, sha256 text NOT NULL, size bigint NOT NULL, media_type text, filename text, issued_by uuid, staged boolean NOT NULL, expires_at timestamptz NOT NULL);
CREATE INDEX IF NOT EXISTS pickup_blob ON pickup (tenant_id, sha256, size);
CREATE INDEX IF NOT EXISTS pickup_expiry ON pickup (expires_at);
CREATE INDEX IF NOT EXISTS pickup_issuer ON pickup (tenant_id, issued_by) WHERE staged;
-- a ticket an order of an explicit transaction took: removed at its end, valid again after a rollback or abort
ALTER TABLE pickup ADD COLUMN IF NOT EXISTS held_tx uuid;
CREATE INDEX IF NOT EXISTS pickup_held ON pickup (tenant_id, held_tx) WHERE held_tx IS NOT NULL;
-- upload sessions in parts (volatile)
CREATE TABLE IF NOT EXISTS upload_session (id text PRIMARY KEY, tenant_id uuid NOT NULL, token_id text NOT NULL, issued_by uuid NOT NULL, bytes bigint NOT NULL DEFAULT 0, created_at timestamptz NOT NULL DEFAULT now(), expires_at timestamptz NOT NULL);
CREATE INDEX IF NOT EXISTS upload_session_issuer ON upload_session (tenant_id, issued_by);
CREATE INDEX IF NOT EXISTS content_blob ON content (tenant_id, sha256);
CREATE INDEX IF NOT EXISTS wopi_buffer_blob ON wopi_buffer (tenant_id, sha256);
-- the counter of a tenant blob follows the rows that name it: an increment creates or locks the
-- row (the collector holds it while it removes the file), a decrement never creates one
CREATE OR REPLACE FUNCTION tenant_blob_adjust(t uuid, h text, s bigint, d bigint) RETURNS void LANGUAGE plpgsql AS $$
BEGIN
  IF t IS NULL OR h IS NULL OR s IS NULL OR d = 0 THEN RETURN; END IF;
  IF d > 0 THEN
    INSERT INTO tenant_blob AS b (tenant_id, sha256, size, refs) VALUES (t, h, s, d)
      ON CONFLICT (tenant_id, sha256, size) DO UPDATE SET refs = b.refs + d, unref_at = NULL;
  ELSE
    UPDATE tenant_blob SET refs = greatest(refs + d, 0), unref_at = CASE WHEN refs + d <= 0 THEN now() ELSE NULL END
      WHERE tenant_id = t AND sha256 = h AND size = s;
  END IF;
END $$;
CREATE OR REPLACE FUNCTION tenant_blob_count() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  IF TG_OP IN ('UPDATE', 'DELETE') THEN
    IF TG_TABLE_NAME = 'generator_template' THEN
      PERFORM tenant_blob_adjust(OLD.tenant_id, OLD.data->'content'->>'sha256', (OLD.data->'content'->>'size')::bigint, -1);
    ELSE
      PERFORM tenant_blob_adjust(OLD.tenant_id, OLD.sha256, OLD.size, -1);
    END IF;
  END IF;
  IF TG_OP IN ('UPDATE', 'INSERT') THEN
    IF TG_TABLE_NAME = 'generator_template' THEN
      PERFORM tenant_blob_adjust(NEW.tenant_id, NEW.data->'content'->>'sha256', (NEW.data->'content'->>'size')::bigint, 1);
    ELSE
      PERFORM tenant_blob_adjust(NEW.tenant_id, NEW.sha256, NEW.size, 1);
    END IF;
  END IF;
  RETURN NULL;
END $$;
CREATE OR REPLACE TRIGGER content_blob_count AFTER INSERT OR DELETE OR UPDATE OF tenant_id, sha256, size ON content FOR EACH ROW EXECUTE FUNCTION tenant_blob_count();
CREATE OR REPLACE TRIGGER wopi_buffer_blob_count AFTER INSERT OR DELETE OR UPDATE OF tenant_id, sha256, size ON wopi_buffer FOR EACH ROW EXECUTE FUNCTION tenant_blob_count();
CREATE OR REPLACE TRIGGER pickup_blob_count AFTER INSERT OR DELETE OR UPDATE OF tenant_id, sha256, size ON pickup FOR EACH ROW EXECUTE FUNCTION tenant_blob_count();
-- templates of an earlier version name blobs by hash until they are moved into objects
DO $$ BEGIN
IF to_regclass('generator_template') IS NOT NULL THEN
  CREATE OR REPLACE TRIGGER generator_template_blob_count AFTER INSERT OR DELETE OR UPDATE OF tenant_id, data ON generator_template FOR EACH ROW EXECUTE FUNCTION tenant_blob_count();
END IF;
END $$;
-- rows of module tables without their transaction (written before
-- they named it, or by an older process during an upgrade): stamped at every start, see
-- `Store::stamp_unnumbered`; these indexes keep the search cheap when there are none
CREATE INDEX IF NOT EXISTS module_room_unstamped ON module_room (tenant_id) WHERE txn IS NULL;
CREATE INDEX IF NOT EXISTS module_carrier_unstamped ON module_carrier (tenant_id) WHERE txn IS NULL;
CREATE INDEX IF NOT EXISTS module_version_unstamped ON module_version (tenant_id) WHERE txn IS NULL;
CREATE INDEX IF NOT EXISTS module_active_unstamped ON module_active (tenant_id) WHERE txn IS NULL;
-- the sign-in looks up whether a token's account is a module's carrier (it never signs in)
CREATE INDEX IF NOT EXISTS module_carrier_account ON module_carrier (tenant_id, account);
-- once: count the rows written before blobs were counted per tenant; the writers wait meanwhile,
-- so every row is counted exactly once (the triggers count from here on; a new database has no
-- templates of an earlier version)
DO $$ BEGIN
IF NOT EXISTS (SELECT 1 FROM kern_migration WHERE name='blob-count-0.12') THEN
  IF to_regclass('generator_template') IS NULL THEN
    CREATE TEMP TABLE generator_template (tenant_id uuid, data jsonb) ON COMMIT DROP;
  END IF;
  LOCK TABLE content, wopi_buffer, pickup, generator_template IN SHARE MODE;
  INSERT INTO tenant_blob AS b (tenant_id, sha256, size, refs)
    SELECT tenant_id, sha256, size, count(*) FROM (
      SELECT tenant_id, sha256, size FROM content
      UNION ALL SELECT tenant_id, sha256, size FROM wopi_buffer
      UNION ALL SELECT tenant_id, sha256, size FROM pickup
      UNION ALL SELECT tenant_id, data->'content'->>'sha256', (data->'content'->>'size')::bigint FROM generator_template WHERE data->'content'->>'sha256' IS NOT NULL
    ) x GROUP BY tenant_id, sha256, size
    ON CONFLICT (tenant_id, sha256, size) DO UPDATE SET refs = EXCLUDED.refs, unref_at = NULL;
  UPDATE tenant_blob b SET refs = 0, unref_at = coalesce(b.unref_at, now())
    WHERE NOT EXISTS (SELECT 1 FROM content c WHERE c.tenant_id=b.tenant_id AND c.sha256=b.sha256 AND c.size=b.size)
      AND NOT EXISTS (SELECT 1 FROM wopi_buffer w WHERE w.tenant_id=b.tenant_id AND w.sha256=b.sha256 AND w.size=b.size)
      AND NOT EXISTS (SELECT 1 FROM pickup k WHERE k.tenant_id=b.tenant_id AND k.sha256=b.sha256 AND k.size=b.size)
      AND NOT EXISTS (SELECT 1 FROM generator_template g WHERE g.tenant_id=b.tenant_id AND g.data->'content'->>'sha256'=b.sha256 AND (g.data->'content'->>'size')::bigint=b.size);
  INSERT INTO kern_migration (name) VALUES ('blob-count-0.12');
END IF;
END $$;
-- full-text search: one row per object, type part and text search configuration, derived from
-- the current state (not backed up; `reindex-search` rebuilds it)
CREATE TABLE IF NOT EXISTS search_doc (tenant_id uuid NOT NULL, object_id uuid NOT NULL, type text NOT NULL, cfg text NOT NULL, tsv tsvector NOT NULL, updated_txn bigint NOT NULL, truncated boolean NOT NULL DEFAULT false, PRIMARY KEY (tenant_id, object_id, type, cfg));
-- rebuilds of the search index per tenant: the whole tenant (`scope` '') or the objects of some
-- types; `first`: the first build of the tenant (the search answers `complete: false` meanwhile)
CREATE TABLE IF NOT EXISTS search_state (tenant_id uuid NOT NULL, scope text NOT NULL, types text[], configs text[] NOT NULL, first boolean NOT NULL DEFAULT false, cursor uuid, done bigint NOT NULL DEFAULT 0, total bigint NOT NULL DEFAULT 0, started_at timestamptz NOT NULL DEFAULT now(), finished_at timestamptz, PRIMARY KEY (tenant_id, scope));
-- a batch that failed: the rebuild waits until `retry_at` (longer after each failure), the
-- other rebuilds go on meanwhile
ALTER TABLE search_state ADD COLUMN IF NOT EXISTS failures int NOT NULL DEFAULT 0;
ALTER TABLE search_state ADD COLUMN IF NOT EXISTS retry_at timestamptz;
ALTER TABLE search_state ADD COLUMN IF NOT EXISTS last_error text;
-- the text search configurations of a tenant (NULL: the server's default)
ALTER TABLE tenant ADD COLUMN IF NOT EXISTS search_configs text[];
-- the tsvector of a row from texts by weight; on `string is too long for tsvector` the texts of
-- weight D, then C, are halved (at character boundaries) until it fits
CREATE OR REPLACE FUNCTION i3cm_search_tsv(cfg regconfig, a text, b text, c text, d text, OUT tsv tsvector, OUT truncated boolean) LANGUAGE plpgsql STABLE AS $$
BEGIN
  truncated := false;
  LOOP
    BEGIN
      tsv := setweight(to_tsvector(cfg, coalesce(a, '')), 'A') || setweight(to_tsvector(cfg, coalesce(b, '')), 'B')
        || setweight(to_tsvector(cfg, coalesce(c, '')), 'C') || setweight(to_tsvector(cfg, coalesce(d, '')), 'D');
      RETURN;
    EXCEPTION WHEN program_limit_exceeded THEN
      truncated := true;
      IF length(coalesce(d, '')) > 0 THEN d := left(d, length(d) / 2);
      ELSIF length(coalesce(c, '')) > 0 THEN c := left(c, length(c) / 2);
      ELSIF length(coalesce(b, '')) > 0 THEN b := left(b, length(b) / 2);
      ELSE RAISE;
      END IF;
    END;
  END LOOP;
END $$;
-- explicit transactions: one row each; volatile, not an object (see docs/developer/transactions.md)
CREATE TABLE IF NOT EXISTS tx (tenant_id uuid NOT NULL, id uuid NOT NULL, owner uuid NOT NULL, module text, state text NOT NULL, deadline timestamptz NOT NULL, objects bigint NOT NULL DEFAULT 0, expect jsonb NOT NULL DEFAULT '{}'::jsonb, lease text NOT NULL, cause text, error jsonb, created_at timestamptz NOT NULL DEFAULT now(), ended_at timestamptz, txn bigint, PRIMARY KEY (tenant_id, id));
DROP INDEX IF EXISTS tx_open;
CREATE INDEX IF NOT EXISTS tx_live ON tx (deadline) WHERE state IN ('open', 'ending');
CREATE INDEX IF NOT EXISTS tx_owner ON tx (tenant_id, owner, state);
-- the objects an open transaction wrote: flags for its end, change kinds, the version before it
CREATE TABLE IF NOT EXISTS tx_object (tenant_id uuid NOT NULL, tx uuid NOT NULL, object_id uuid NOT NULL, flags int NOT NULL DEFAULT 0, kinds smallint[] NOT NULL DEFAULT '{}', before bigint, before_set boolean NOT NULL DEFAULT false, PRIMARY KEY (tenant_id, tx, object_id));
-- the requests of a transaction (their transaction numbers; their audit lines move to the end)
CREATE TABLE IF NOT EXISTS tx_call (tenant_id uuid NOT NULL, tx uuid NOT NULL, txn bigint NOT NULL, PRIMARY KEY (tenant_id, tx, txn));
-- what a request changed, for the transaction hooks at the end
ALTER TABLE tx_call ADD COLUMN IF NOT EXISTS changes jsonb;
-- limits of explicit transactions per tenant (NULL: the server's default)
ALTER TABLE tenant ADD COLUMN IF NOT EXISTS tx_ttl_max integer;
ALTER TABLE tenant ADD COLUMN IF NOT EXISTS tx_objects_max bigint;
ALTER TABLE tenant ADD COLUMN IF NOT EXISTS tx_open_max integer;
-- rows written while `i3cm.tx` names a transaction: new rows are pending, closed valid rows are
-- marked to close at its end; what cannot be parked again is refused
CREATE OR REPLACE FUNCTION i3cm_tx_row() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE t uuid := nullif(current_setting('i3cm.tx', true), '')::uuid;
BEGIN
  IF TG_OP = 'INSERT' THEN
    NEW.pending_tx := t;
    NEW.closing_tx := NULL;
    RETURN NEW;
  ELSIF TG_OP = 'DELETE' THEN
    IF OLD.pending_tx IS DISTINCT FROM t THEN
      RAISE EXCEPTION 'tx.unsupported: deleting a valid version of % in a transaction', TG_TABLE_NAME USING ERRCODE = 'I3T01';
    END IF;
    RETURN OLD;
  END IF;
  IF OLD.pending_tx = t THEN
    RETURN NEW;
  END IF;
  IF OLD.pending_tx IS NOT NULL OR (to_jsonb(NEW) - 'valid_to' - 'closing_tx') IS DISTINCT FROM (to_jsonb(OLD) - 'valid_to' - 'closing_tx') THEN
    RAISE EXCEPTION 'tx.unsupported: changing a valid version of % in place in a transaction', TG_TABLE_NAME USING ERRCODE = 'I3T01';
  END IF;
  IF OLD.valid_to IS NULL AND NEW.valid_to IS NOT NULL THEN
    NEW.closing_tx := t;
  ELSIF NEW.valid_to IS NULL THEN
    NEW.closing_tx := NULL;
  END IF;
  RETURN NEW;
END $$;
-- derived tables without versions cannot be parked: refused inside a transaction
CREATE OR REPLACE FUNCTION i3cm_tx_refuse() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  RAISE EXCEPTION 'tx.unsupported: % cannot be written in a transaction', TG_TABLE_NAME USING ERRCODE = 'I3T01';
END $$;
CREATE OR REPLACE TRIGGER i3cm_tx BEFORE INSERT OR UPDATE OR DELETE ON room_anc FOR EACH ROW WHEN (current_setting('i3cm.tx', true) <> '') EXECUTE FUNCTION i3cm_tx_refuse();
CREATE OR REPLACE TRIGGER i3cm_tx BEFORE INSERT OR UPDATE OR DELETE ON room_grant FOR EACH ROW WHEN (current_setting('i3cm.tx', true) <> '') EXECUTE FUNCTION i3cm_tx_refuse();
CREATE OR REPLACE TRIGGER i3cm_tx BEFORE INSERT OR UPDATE OR DELETE ON person_room FOR EACH ROW WHEN (current_setting('i3cm.tx', true) <> '') EXECUTE FUNCTION i3cm_tx_refuse();
CREATE OR REPLACE TRIGGER i3cm_tx BEFORE INSERT OR UPDATE OR DELETE ON token_hash FOR EACH ROW WHEN (current_setting('i3cm.tx', true) <> '') EXECUTE FUNCTION i3cm_tx_refuse();
CREATE OR REPLACE TRIGGER i3cm_tx BEFORE INSERT OR UPDATE OR DELETE ON object_hidden FOR EACH ROW WHEN (current_setting('i3cm.tx', true) <> '') EXECUTE FUNCTION i3cm_tx_refuse();
CREATE OR REPLACE TRIGGER i3cm_tx BEFORE INSERT OR UPDATE OR DELETE ON room_protect FOR EACH ROW WHEN (current_setting('i3cm.tx', true) <> '') EXECUTE FUNCTION i3cm_tx_refuse();
CREATE OR REPLACE TRIGGER i3cm_tx BEFORE INSERT OR UPDATE OR DELETE ON module_room FOR EACH ROW WHEN (current_setting('i3cm.tx', true) <> '') EXECUTE FUNCTION i3cm_tx_refuse();
CREATE OR REPLACE TRIGGER i3cm_tx BEFORE INSERT OR UPDATE OR DELETE ON module_carrier FOR EACH ROW WHEN (current_setting('i3cm.tx', true) <> '') EXECUTE FUNCTION i3cm_tx_refuse();
CREATE OR REPLACE TRIGGER i3cm_tx BEFORE INSERT OR UPDATE OR DELETE ON module_version FOR EACH ROW WHEN (current_setting('i3cm.tx', true) <> '') EXECUTE FUNCTION i3cm_tx_refuse();
CREATE OR REPLACE TRIGGER i3cm_tx BEFORE INSERT OR UPDATE OR DELETE ON module_active FOR EACH ROW WHEN (current_setting('i3cm.tx', true) <> '') EXECUTE FUNCTION i3cm_tx_refuse();
-- the version of an object before the transaction (`last_txn`), kept for parking and the end
CREATE OR REPLACE FUNCTION i3cm_tx_object() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE t uuid := nullif(current_setting('i3cm.tx', true), '')::uuid;
BEGIN
  INSERT INTO tx_object AS o (tenant_id, tx, object_id, before, before_set) VALUES (OLD.tenant_id, t, OLD.id, OLD.last_txn, true)
    ON CONFLICT (tenant_id, tx, object_id) DO UPDATE SET before = CASE WHEN o.before_set THEN o.before ELSE EXCLUDED.before END, before_set = true;
  RETURN NEW;
END $$;
CREATE OR REPLACE TRIGGER i3cm_tx BEFORE UPDATE OF last_txn ON object FOR EACH ROW WHEN (current_setting('i3cm.tx', true) <> '' AND OLD.last_txn IS DISTINCT FROM NEW.last_txn) EXECUTE FUNCTION i3cm_tx_object();
-- one step over the versioned tables of transaction `x`: `apply` (pending versions current, ended
-- ones closed at `n`), `park` (back to the state between requests), `switch` (valid from `n`),
-- `discard` (rollback)
CREATE OR REPLACE FUNCTION i3cm_tx_shift(t uuid, x uuid, step text, n bigint, tables text[]) RETURNS void LANGUAGE plpgsql AS $$
DECLARE tb text;
BEGIN
  PERFORM set_config('i3cm.tx', '', true);
  FOREACH tb IN ARRAY tables LOOP
    IF step = 'apply' THEN
      EXECUTE format('UPDATE %I SET valid_to = $3 WHERE tenant_id = $1 AND closing_tx = $2', tb) USING t, x, n;
      -- pending versions start at this request's number: no version overlaps the one it ends
      EXECUTE format('UPDATE %I SET valid_to = NULL, valid_from = $3 WHERE tenant_id = $1 AND pending_tx = $2', tb) USING t, x, n;
    ELSIF step = 'park' THEN
      EXECUTE format('DELETE FROM %I WHERE tenant_id = $1 AND pending_tx = $2 AND valid_to IS NOT NULL', tb) USING t, x;
      EXECUTE format('UPDATE %I SET valid_to = valid_from WHERE tenant_id = $1 AND pending_tx = $2', tb) USING t, x;
      EXECUTE format('UPDATE %I SET valid_to = NULL WHERE tenant_id = $1 AND closing_tx = $2', tb) USING t, x;
    ELSIF step = 'switch' THEN
      EXECUTE format('DELETE FROM %I WHERE tenant_id = $1 AND pending_tx = $2 AND valid_to IS NOT NULL', tb) USING t, x;
      EXECUTE format('UPDATE %I SET valid_to = $3, closing_tx = NULL WHERE tenant_id = $1 AND closing_tx = $2', tb) USING t, x, n;
      EXECUTE format('UPDATE %I SET valid_from = $3, pending_tx = NULL WHERE tenant_id = $1 AND pending_tx = $2', tb) USING t, x, n;
    ELSIF step = 'discard' THEN
      EXECUTE format('DELETE FROM %I WHERE tenant_id = $1 AND pending_tx = $2', tb) USING t, x;
      EXECUTE format('UPDATE %I SET closing_tx = NULL WHERE tenant_id = $1 AND closing_tx = $2', tb) USING t, x;
    ELSE
      RAISE EXCEPTION 'i3cm_tx_shift: unknown step %', step;
    END IF;
  END LOOP;
END $$;
-- failed attempts of processing work per object and processing type (`fail`, expired locks)
CREATE TABLE IF NOT EXISTS failure_attempt (tenant_id uuid NOT NULL, object_id uuid NOT NULL, type_name text NOT NULL, attempts int NOT NULL, retry_after timestamptz, message text NOT NULL, at timestamptz NOT NULL DEFAULT now(), PRIMARY KEY (tenant_id, object_id, type_name));
-- the processing type a lock by filter took the object for: an expired lock counts an attempt
ALTER TABLE lease ADD COLUMN IF NOT EXISTS work_type text;
-- the named filter of that lock: the expiry counts only while the object still stands in it
-- (`work_type` '' once the expiry was counted, '!' before the type once `fail` of its holder
-- counted the attempt: a repeat of that report is the same attempt)
ALTER TABLE lease ADD COLUMN IF NOT EXISTS work_filter text;
"#;

/// Backfills of `SYSTEM` that run at every start as well (cheap, idempotent): during a rolling
/// update a server of an earlier version may still write rows without the value they fill in.
/// (`tenant_sync.state` needs none: the column is NOT NULL with a default.)
pub const BACKFILLS: &str = "UPDATE tenant SET development_since = created_at WHERE development AND development_since IS NULL;";

/// The GIN index of the full-text search: per tenant and configuration first, so a search reads
/// only its own tenant (needs the extension btree_gin). No pending list (`fastupdate`): its
/// flush would land on one writer.
pub const SEARCH_INDEX: &str = "CREATE EXTENSION IF NOT EXISTS btree_gin; \
CREATE INDEX IF NOT EXISTS search_doc_tsv ON search_doc USING gin (tenant_id, cfg, tsv) WITH (fastupdate = off);";

/// The configuration `german_compound`: German with a Hunspell dictionary that splits compound
/// words (`de_de.dict`, `de_de.affix` in the server's `tsearch_data` directory), then the German
/// stemmer for words the dictionary does not know.
pub const GERMAN_COMPOUND: &str = "DO $$ BEGIN
IF NOT EXISTS (SELECT 1 FROM pg_ts_dict WHERE dictname = 'german_hunspell') THEN
  CREATE TEXT SEARCH DICTIONARY german_hunspell (TEMPLATE = ispell, DictFile = de_de, AffFile = de_de, StopWords = german);
END IF;
IF NOT EXISTS (SELECT 1 FROM pg_ts_config WHERE cfgname = 'german_compound') THEN
  CREATE TEXT SEARCH CONFIGURATION german_compound (COPY = pg_catalog.german);
  ALTER TEXT SEARCH CONFIGURATION german_compound ALTER MAPPING FOR asciiword, asciihword, hword_asciipart, word, hword, hword_part WITH german_hunspell, german_stem;
END IF;
END $$;";

/// Trigram index for the search prefilter of `grep` (needs the extension pg_trgm; without it
/// the prefilter query scans the texts).
pub const TRIGRAM: &str = "CREATE EXTENSION IF NOT EXISTS pg_trgm; \
CREATE INDEX IF NOT EXISTS text_part_trgm ON text_part USING gin (content gin_trgm_ops) WHERE valid_to IS NULL;";

/// DDL for all catalog types and references.
/// Add a column only if it is missing: `ALTER TABLE` takes an exclusive lock even with
/// `IF NOT EXISTS`, which would queue behind open orders when another container starts.
fn add_column(tb: &str, name: &str, sql: &str) -> String {
    format!(
        "DO $$ BEGIN IF NOT EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema = current_schema() AND table_name = '{}' AND column_name = '{}') THEN ALTER TABLE {tb} ADD COLUMN {} {sql}; END IF; END $$",
        tb.trim_matches('"').replace('\'', ""),
        name.replace('\'', ""),
        col(name)
    )
}

/// The columns a catalog expects on its type tables: (table, column, SQL type). An install
/// compares them with the columns that exist: `catalog_ddl` only adds missing columns, so an
/// attribute dropped by an earlier version and declared again with another value type would
/// silently get the old column.
pub fn expected_columns(m: &Model) -> Vec<(String, String, &'static str)> {
    m.catalog
        .types
        .iter()
        .flat_map(|t| {
            let tb = type_table(t);
            t.attributes.iter().map(move |a| (tb.clone(), a.name.replace('"', ""), Col::of(&a.vt).sql(a.list)))
        })
        .collect()
}

/// Prefix of the unique indexes that keep one live configuration per tenant: a violation of one of
/// them is `config.exists`.
pub const CONFIG_INDEX_PREFIX: &str = "config_one_";

/// Name of the configuration index of a type table: the prefix and a hash of the table, so the
/// name stays whole within the 63 bytes of a PostgreSQL identifier for any type name.
pub fn config_index_name(table: &str) -> String {
    let h = <sha2::Sha256 as sha2::Digest>::digest(table.as_bytes());
    format!("{CONFIG_INDEX_PREFIX}{}", &hex::encode(h)[..24])
}

/// Name of the prefix index (`startsWith`) of an attribute: `<table>_<attribute>_p` while that
/// fits the 63 bytes of a PostgreSQL identifier, else `prefix_` and a hash of table and
/// attribute, so a long name is never cut into the name of another index.
pub fn prefix_index_name(table: &str, attr: &str) -> String {
    let plain = format!("{table}_{}_p", ident(attr));
    if plain.len() <= 63 {
        return plain;
    }
    let h = <sha2::Sha256 as sha2::Digest>::digest(format!("{table}\0{attr}").as_bytes());
    format!("prefix_{}", &hex::encode(h)[..24])
}

/// The configuration types (strict subtypes of `base:ModuleConfig`) with their table and index.
pub fn config_indexes(m: &Model) -> Vec<(String, String, String)> {
    m.catalog
        .types
        .iter()
        .filter(|t| t.name != i3cm_core::catalog::MODULE_CONFIG && m.is_a(&t.name, i3cm_core::catalog::MODULE_CONFIG))
        .map(|t| {
            let tb = type_table(t);
            let ix = config_index_name(&tb);
            (t.name.clone(), tb, ix)
        })
        .collect()
}

/// The statement making the configuration index of `t` (none for other types). It does not fail
/// where a tenant holds two live configurations: that would stop the start of every tenant.
/// Where it leaves the index out, the statement is not recorded (`schema_ensure` checks the index
/// after a statement with an exception handler), so every open tries it again; keep the handler.
fn config_index_ddl(m: &Model, t: &TypeDef) -> Option<String> {
    if t.name == i3cm_core::catalog::MODULE_CONFIG || !m.is_a(&t.name, i3cm_core::catalog::MODULE_CONFIG) {
        return None;
    }
    let tb = type_table(t);
    Some(format!(
        "DO $$ BEGIN CREATE UNIQUE INDEX IF NOT EXISTS {} ON {tb} (tenant_id) WHERE valid_to IS NULL AND deleted_at IS NULL; \
         EXCEPTION WHEN unique_violation THEN NULL; END $$",
        config_index_name(&tb)
    ))
}

/// The versioned tables of the kernel beside the type and reference tables: with those, the
/// tables whose rows an explicit transaction marks (`pending_tx`, `closing_tx`).
pub const VERSIONED: [&str; 5] = ["object_state", "object_type", "object_room", "content", "text_part"];

/// Every table an explicit transaction writes versions in (see `docs/developer/transactions.md`).
pub fn versioned_tables(m: &Model) -> Vec<String> {
    let mut out: Vec<String> = VERSIONED.iter().map(|t| t.to_string()).collect();
    out.extend(m.catalog.types.iter().map(type_table));
    out.extend(m.catalog.references.iter().map(ref_table));
    out
}

/// A name of at most 63 bytes for an object of the table `table`: the prefix and a hash.
fn hashed_name(prefix: &str, table: &str) -> String {
    let h = <sha2::Sha256 as sha2::Digest>::digest(table.as_bytes());
    format!("{prefix}{}", &hex::encode(h)[..24])
}

/// The marks of explicit transactions on a versioned table: the columns, their indexes and the
/// row trigger that sets them while `i3cm.tx` names a transaction.
fn tx_ddl(tb: &str) -> Vec<String> {
    vec![
        add_column(tb, "pending_tx", "uuid"),
        add_column(tb, "closing_tx", "uuid"),
        format!("CREATE INDEX IF NOT EXISTS {} ON {tb} (tenant_id, pending_tx) WHERE pending_tx IS NOT NULL", hashed_name("txp_", tb)),
        format!("CREATE INDEX IF NOT EXISTS {} ON {tb} (tenant_id, closing_tx) WHERE closing_tx IS NOT NULL", hashed_name("txc_", tb)),
        format!(
            "CREATE OR REPLACE TRIGGER i3cm_tx BEFORE INSERT OR UPDATE OR DELETE ON {tb} FOR EACH ROW WHEN (current_setting('i3cm.tx', true) <> '') EXECUTE FUNCTION i3cm_tx_row()"
        ),
    ]
}

/// A pending `@unique` value counts as taken: an insert of the same value, or an update to it, by
/// anyone but the transaction that holds it is refused with `value.reserved` (SQLSTATE `I3R01`,
/// the holder's deadline in the detail). The index finds the pending rows of the attribute. Only
/// while a transaction of the tenant is open (or ending) is there anything to check: then writes of
/// one value run one after the other (an advisory lock on the value in a canonical form that does
/// not depend on settings of the session), so the later one sees the earlier one's pending row.
/// Orders of a tenant without open transactions take no lock.
fn reserve_ddl(tb: &str, attr: &str, sql: &str) -> Vec<String> {
    let key = format!("{tb}.{attr}");
    let (f, ix, c) = (hashed_name("i3cm_rsv_", &key), hashed_name("rsv_", &key), col(attr));
    let kq = key.replace('\'', "");
    // the value as text the same in every session (no DateStyle, TimeZone, extra_float_digits;
    // equal numbers with another scale alike)
    let canon = match sql {
        "numeric" => format!("trim_scale(NEW.{c})::text"),
        "date" => format!("(NEW.{c} - DATE '2000-01-01')::text"),
        "timestamptz" | "time" => format!("trim_scale(extract(epoch FROM NEW.{c}))::text"),
        "boolean" => format!("CASE WHEN NEW.{c} THEN 't' ELSE 'f' END"),
        _ => format!("NEW.{c}::text"),
    };
    let when = format!("NEW.valid_to IS NULL AND NEW.deleted_at IS NULL AND NEW.{c} IS NOT NULL");
    vec![
        format!("CREATE INDEX IF NOT EXISTS {ix} ON {tb} (tenant_id, {c}) WHERE pending_tx IS NOT NULL"),
        format!(
            "CREATE OR REPLACE FUNCTION {f}() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE o uuid; d timestamptz;
BEGIN
  IF coalesce(current_setting('i3cm.tx', true), '') = ''
     AND NOT EXISTS (SELECT 1 FROM tx WHERE tenant_id = NEW.tenant_id AND state IN ('open', 'ending')) THEN
    RETURN NEW;
  END IF;
  PERFORM pg_advisory_xact_lock(hashtextextended('i3cm.rsv:{kq}:' || NEW.tenant_id::text || ':' || {canon}, 0));
  SELECT x.pending_tx INTO o FROM {tb} x WHERE x.tenant_id = NEW.tenant_id AND x.{c} = NEW.{c} AND x.pending_tx IS NOT NULL
    AND x.pending_tx IS DISTINCT FROM nullif(current_setting('i3cm.tx', true), '')::uuid AND x.object_id <> NEW.object_id AND x.deleted_at IS NULL LIMIT 1;
  IF o IS NOT NULL THEN
    SELECT deadline INTO d FROM tx WHERE tenant_id = NEW.tenant_id AND id = o;
    RAISE EXCEPTION 'value.reserved' USING ERRCODE = 'I3R01', DETAIL = coalesce(to_char(d AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"'), ''), HINT = '{}';
  END IF;
  RETURN NEW;
END $$",
            attr.replace('\'', "")
        ),
        format!("CREATE OR REPLACE TRIGGER i3cm_rsv_{} BEFORE INSERT ON {tb} FOR EACH ROW WHEN ({when}) EXECUTE FUNCTION {f}()", ident(attr)),
        format!(
            "CREATE OR REPLACE TRIGGER i3cm_rsvu_{} BEFORE UPDATE OF {c} ON {tb} FOR EACH ROW WHEN ({when} AND NEW.{c} IS DISTINCT FROM OLD.{c}) EXECUTE FUNCTION {f}()",
            ident(attr)
        ),
    ]
}

/// The statement that gives the current rows of a type table the deletion mark of their object
/// where the object is deleted and the row is not marked (objects deleted before deleting marked
/// the rows of their types). It changes the rows in place, without a version, and finds nothing
/// to do once it ran: the schema runs it once per table. No transaction carries the change, so a
/// backup begun before does not get it: the restore applies the same rule (`mark_deleted`).
pub fn deleted_rows_backfill(tb: &str) -> String {
    format!(
        "UPDATE {tb} x SET deleted_at = s.deleted_at FROM object_state s \
         WHERE s.tenant_id=x.tenant_id AND s.object_id=x.object_id AND s.valid_to IS NULL AND s.deleted_at IS NOT NULL \
         AND x.valid_to IS NULL AND x.deleted_at IS NULL"
    )
}

pub fn catalog_ddl(m: &Model) -> Vec<String> {
    let mut out: Vec<String> = STATE_FUNCTIONS.iter().map(|f| f.to_string()).collect();
    for tb in VERSIONED {
        out.extend(tx_ddl(tb));
    }
    // `@identifying` values (defining type, attribute): deleted objects still hold them, found
    // through an index of the deleted rows
    let mut identifying: std::collections::BTreeSet<(String, String)> = m
        .catalog
        .types
        .iter()
        .flat_map(|t| t.attributes.iter().filter(|a| a.identifying && !a.list).map(move |a| (t.name.clone(), a.name.clone())))
        .collect();
    for t in &m.catalog.types {
        for a in &t.identifying {
            if let Some(d) = m.defining_type(&t.name, a) {
                identifying.insert((d.name.clone(), a.clone()));
            }
        }
    }
    for t in &m.catalog.types {
        let tb = type_table(t);
        out.push(format!(
            "CREATE TABLE IF NOT EXISTS {tb} (tenant_id uuid NOT NULL, object_id uuid NOT NULL, valid_from bigint NOT NULL, valid_to bigint, deleted_at timestamptz, PRIMARY KEY (tenant_id, object_id, valid_from))"
        ));
        out.push(format!("CREATE UNIQUE INDEX IF NOT EXISTS {tb}_cur ON {tb} (tenant_id, object_id) WHERE valid_to IS NULL"));
        // once, before the indexes below: rows of objects deleted by an earlier version (which
        // left the rows of the types unmarked) get the mark of the object
        out.push(deleted_rows_backfill(&tb));
        // default order of lists (and keyset paging over it)
        out.push(format!(
            "CREATE INDEX IF NOT EXISTS {tb}_order ON {tb} (tenant_id, valid_from, object_id) WHERE valid_to IS NULL AND deleted_at IS NULL"
        ));
        // one live configuration of a module per tenant (`config.exists`): of two orders creating
        // one at the same time, one gets through. Where a tenant already holds two, the index
        // cannot be made: the statement leaves it out, and every start tries again and names the
        // tenants (`Store::check_config_indexes`)
        if let Some(stmt) = config_index_ddl(m, t) {
            out.push(stmt);
        }
        out.extend(tx_ddl(&tb));
        for a in &t.attributes {
            let sql = Col::of(&a.vt).sql(a.list);
            out.push(add_column(&tb, &a.name, sql));
            if a.unique && !a.list {
                out.push(format!(
                    "CREATE UNIQUE INDEX IF NOT EXISTS {tb}_{}_u ON {tb} (tenant_id, {}) WHERE valid_to IS NULL AND deleted_at IS NULL",
                    ident(&a.name),
                    col(&a.name)
                ));
                out.extend(reserve_ddl(&tb, &a.name, sql));
            }
            if identifying.contains(&(t.name.clone(), a.name.clone())) && Col::of(&a.vt) != Col::Json {
                out.push(format!(
                    "CREATE INDEX IF NOT EXISTS {tb}_{}_d ON {tb} (tenant_id, {}) WHERE valid_to IS NULL AND deleted_at IS NOT NULL",
                    ident(&a.name),
                    col(&a.name)
                ));
            }
            if !a.unique && a.indexed && !a.list && Col::of(&a.vt) != Col::Json {
                out.push(format!(
                    "CREATE INDEX IF NOT EXISTS {tb}_{}_i ON {tb} (tenant_id, {}, object_id) WHERE valid_to IS NULL AND deleted_at IS NULL",
                    ident(&a.name),
                    col(&a.name)
                ));
            }
            // the prefix comparison of the filter language (`name.startsWith('ab')`, ignoring
            // case) on an indexed or unique text attribute
            if (a.indexed || a.unique) && !a.list && Col::of(&a.vt) == Col::Text {
                out.push(format!(
                    "CREATE INDEX IF NOT EXISTS {} ON {tb} (tenant_id, lower({}) text_pattern_ops) WHERE valid_to IS NULL AND deleted_at IS NULL",
                    prefix_index_name(&tb, &a.name),
                    col(&a.name)
                ));
            }
        }
    }
    for r in &m.catalog.references {
        let tb = ref_table(r);
        out.push(format!(
            "CREATE TABLE IF NOT EXISTS {tb} (tenant_id uuid NOT NULL, id uuid NOT NULL, a_id uuid NOT NULL, b_id uuid NOT NULL, rank int, valid_from bigint NOT NULL, valid_to bigint, PRIMARY KEY (tenant_id, id, valid_from))"
        ));
        out.push(add_column(&tb, "seq", "bigserial"));
        out.push(format!("CREATE INDEX IF NOT EXISTS {tb}_a ON {tb} (tenant_id, a_id) WHERE valid_to IS NULL"));
        out.push(format!("CREATE INDEX IF NOT EXISTS {tb}_b ON {tb} (tenant_id, b_id) WHERE valid_to IS NULL"));
        // links opened and closed by a transaction (backup)
        out.push(format!("CREATE INDEX IF NOT EXISTS {tb}_from ON {tb} (tenant_id, valid_from)"));
        out.push(format!("CREATE INDEX IF NOT EXISTS {tb}_to ON {tb} (tenant_id, valid_to) WHERE valid_to IS NOT NULL"));
        out.extend(tx_ddl(&tb));
    }
    if let (Some(room), Some(structure)) = (m.type_def(i3cm_core::catalog::ROOM), m.type_def(i3cm_core::catalog::STRUCTURE)) {
        out.push(structure_name_migration(&type_table(room), &type_table(structure)));
        // the folder lists page by name
        let st = type_table(structure);
        out.push(format!(
            "CREATE INDEX IF NOT EXISTS {st}_name_order ON {st} (tenant_id, lower(coalesce(\"name\", '')), object_id) WHERE valid_to IS NULL"
        ));
    }
    if let Some(parent) = m.ref_def("base:Room.parent") {
        out.push(rooms_migration(&ref_table(parent), m.catalog.references.iter().filter(|r| r.part_of).map(ref_table).collect()));
    }
    // finds the placements an earlier version made through wholes (see `whole_origin_conversion`)
    out.push(
        "CREATE INDEX IF NOT EXISTS object_room_legacy_whole ON object_room (tenant_id) WHERE origin='whole' AND valid_to IS NULL"
            .to_string(),
    );
    out
}

/// At every start, while there are any: placements through a whole made by an earlier version
/// (origin `whole`) get the reference and level they come through (`whole:<reference>:<level>`),
/// level by level from the wholes that lie in the room on their own. Rows that fit no reference
/// of the loaded model stay and are tried again at the next start; the next change of the part's
/// wholes closes them.
pub fn whole_origin_conversion(m: &Model) -> String {
    let parts: Vec<(String, String)> = m.catalog.references.iter().filter(|r| r.part_of).map(|r| (r.name.clone(), ref_table(r))).collect();
    let per_ref = parts
        .iter()
        .map(|(name, tb)| {
            let name = name.replace('\'', "''");
            format!(
                "    INSERT INTO object_room (tenant_id, object_id, room_id, origin, valid_from)
      SELECT DISTINCT p.tenant_id, p.object_id, p.room_id, 'whole:{name}:' || lvl, p.valid_from FROM object_room p
      JOIN {tb} l ON l.tenant_id=p.tenant_id AND l.a_id=p.object_id AND l.valid_to IS NULL
      JOIN object_room w ON w.tenant_id=p.tenant_id AND w.object_id=l.b_id AND w.room_id=p.room_id AND w.valid_to IS NULL
      WHERE p.origin='whole' AND p.valid_to IS NULL
        AND (CASE WHEN lvl=1 THEN NOT starts_with(w.origin, 'whole') ELSE starts_with(w.origin, 'whole:') AND w.origin ~ (':' || (lvl-1) || '$') END)
        AND NOT EXISTS (SELECT 1 FROM object_room q WHERE q.tenant_id=p.tenant_id AND q.object_id=p.object_id AND q.room_id=p.room_id
          AND q.valid_to IS NULL AND starts_with(q.origin, 'whole:{name}:'))
      ON CONFLICT DO NOTHING;
"
            )
        })
        .collect::<String>();
    format!(
        "DO $$ BEGIN
IF to_regclass('object_room') IS NOT NULL AND EXISTS (SELECT 1 FROM object_room WHERE origin='whole' AND valid_to IS NULL) THEN
  FOR lvl IN 1..16 LOOP
{per_ref}  END LOOP;
  DELETE FROM object_room p WHERE p.origin='whole' AND p.valid_to IS NULL
    AND EXISTS (SELECT 1 FROM object_room q WHERE q.tenant_id=p.tenant_id AND q.object_id=p.object_id AND q.room_id=p.room_id AND q.valid_to IS NULL AND starts_with(q.origin, 'whole:'));
END IF;
END $$;"
    )
}

/// Once per database: the names of rooms move from the rows of `base:Room` to those of
/// `base:Structure`, which declares `name` since rooms and folders share it (every version, so
/// reads at an earlier version find the name as well). A database without a column `name` at the
/// rooms (set up by this version) has nothing to move. The old column stays, unused.
fn structure_name_migration(room: &str, structure: &str) -> String {
    format!(
        "DO $$ BEGIN
IF to_regclass('kern_migration') IS NOT NULL AND NOT EXISTS (SELECT 1 FROM kern_migration WHERE name='structure-name-0.13')
  AND EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema = current_schema() AND table_name = '{room}' AND column_name = 'name') THEN
  INSERT INTO {structure} (tenant_id, object_id, valid_from, valid_to, deleted_at, pending_tx, closing_tx, \"name\")
    SELECT tenant_id, object_id, valid_from, valid_to, deleted_at, pending_tx, closing_tx, \"name\" FROM {room} ON CONFLICT DO NOTHING;
  -- the search index finds the name under the part that holds it now (the rights on it are
  -- those on the room); the next rebuild of an object writes its rows anew
  IF to_regclass('search_doc') IS NOT NULL THEN
    INSERT INTO search_doc (tenant_id, object_id, type, cfg, tsv, updated_txn, truncated)
      SELECT tenant_id, object_id, 'base:Structure', cfg, tsv, updated_txn, truncated FROM search_doc WHERE type = 'base:Room' ON CONFLICT DO NOTHING;
  END IF;
  INSERT INTO kern_migration (name) VALUES ('structure-name-0.13');
END IF;
END $$;"
    )
}

/// Once per database: placements and the room tree from the data of an earlier version (one room
/// per object in `object_state.room_id`, the room tree in `base:Room.parent`). Every room gets its
/// row of depth 0 and its ancestors along the parent links; a room whose chain does not reach the
/// root (no parent, or a cycle) is hung under the root. A room lies in its parent, every other
/// object in its room: a part through its whole (`origin = 'whole'`), the rest on its own.
fn rooms_migration(parent: &str, parts: Vec<String>) -> String {
    let is_part = if parts.is_empty() {
        "false".to_string()
    } else {
        parts
            .iter()
            .map(|tb| format!("EXISTS (SELECT 1 FROM {tb} l WHERE l.tenant_id=s.tenant_id AND l.a_id=s.object_id AND l.valid_to IS NULL)"))
            .collect::<Vec<_>>()
            .join(" OR ")
    };
    format!(
        "DO $$ BEGIN
IF to_regclass('kern_migration') IS NOT NULL AND to_regclass('room_anc') IS NOT NULL AND NOT EXISTS (SELECT 1 FROM kern_migration WHERE name='rooms-0.12') THEN
  INSERT INTO room_anc (tenant_id, room_id, anc_id, depth)
    SELECT t.tenant_id, t.object_id, t.object_id, 0 FROM object_type t WHERE t.type_name='base:Room' AND t.valid_to IS NULL AND t.deleted_at IS NULL ON CONFLICT DO NOTHING;
  INSERT INTO room_anc (tenant_id, room_id, anc_id, depth)
    WITH RECURSIVE up(tenant_id, room_id, anc_id, depth) AS (
      SELECT p.tenant_id, p.a_id, p.b_id, 1 FROM {parent} p WHERE p.valid_to IS NULL AND p.a_id <> p.b_id
      UNION ALL
      SELECT u.tenant_id, u.room_id, p.b_id, u.depth + 1 FROM up u JOIN {parent} p ON p.tenant_id=u.tenant_id AND p.a_id=u.anc_id AND p.valid_to IS NULL
      WHERE u.depth < 64 AND p.b_id <> u.room_id)
    SELECT tenant_id, room_id, anc_id, min(depth) FROM up GROUP BY tenant_id, room_id, anc_id ON CONFLICT DO NOTHING;
  -- chains that miss the root: hung directly under it
  DELETE FROM room_anc a USING tenant t WHERE a.tenant_id=t.id AND a.depth > 0 AND a.room_id <> t.root_room
    AND NOT EXISTS (SELECT 1 FROM room_anc r WHERE r.tenant_id=a.tenant_id AND r.room_id=a.room_id AND r.anc_id=t.root_room);
  INSERT INTO room_anc (tenant_id, room_id, anc_id, depth)
    SELECT a.tenant_id, a.room_id, t.root_room, 1 FROM room_anc a JOIN tenant t ON t.id=a.tenant_id
    WHERE a.depth=0 AND a.room_id <> t.root_room
      AND NOT EXISTS (SELECT 1 FROM room_anc r WHERE r.tenant_id=a.tenant_id AND r.room_id=a.room_id AND r.depth > 0)
    ON CONFLICT DO NOTHING;
  -- placements: a room in its parent, the rest in its room
  -- valid from the object's creation, so reads at an earlier version find the placement
  INSERT INTO object_room (tenant_id, object_id, room_id, origin, valid_from)
    SELECT a.tenant_id, a.room_id, a.anc_id, '', o.created_txn FROM room_anc a
    JOIN object o ON o.tenant_id=a.tenant_id AND o.id=a.room_id
    WHERE a.depth=1 ON CONFLICT DO NOTHING;
  -- every other object lies in its room on its own; a part also through its whole (as a part
  -- created now does), so detaching it leaves it where it is
  INSERT INTO object_room (tenant_id, object_id, room_id, origin, valid_from)
    SELECT s.tenant_id, s.object_id, s.room_id, '', o.created_txn FROM object_state s JOIN object o ON o.tenant_id=s.tenant_id AND o.id=s.object_id
    WHERE s.valid_to IS NULL AND s.room_id IS NOT NULL
      AND NOT EXISTS (SELECT 1 FROM room_anc a WHERE a.tenant_id=s.tenant_id AND a.room_id=s.object_id AND a.depth=0)
    ON CONFLICT DO NOTHING;
  INSERT INTO object_room (tenant_id, object_id, room_id, origin, valid_from)
    SELECT s.tenant_id, s.object_id, s.room_id, 'whole', o.created_txn FROM object_state s JOIN object o ON o.tenant_id=s.tenant_id AND o.id=s.object_id
    WHERE s.valid_to IS NULL AND s.room_id IS NOT NULL AND ({is_part})
      AND NOT EXISTS (SELECT 1 FROM room_anc a WHERE a.tenant_id=s.tenant_id AND a.room_id=s.object_id AND a.depth=0)
    ON CONFLICT DO NOTHING;

  INSERT INTO kern_migration (name) VALUES ('rooms-0.12');
END IF;
END $$;"
    )
}

/// Split a script into statements (lines ending with `;`, `DO $$ … $$;` blocks kept whole).
pub fn statements(script: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    let mut dollars = 0;
    for line in script.lines() {
        if line.trim().is_empty() && cur.is_empty() {
            continue;
        }
        cur.push_str(line);
        cur.push('\n');
        dollars += line.matches("$$").count();
        if dollars % 2 == 0 && line.trim_end().ends_with(';') {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_index_names_stay_whole_and_apart() {
        assert_eq!(prefix_index_name("t_s_page", "code"), "t_s_page_code_p");
        let table = format!("t_{}_{}", "n".repeat(30), "t".repeat(25));
        let (a, b) = (prefix_index_name(&table, &"a".repeat(40)), prefix_index_name(&table, &format!("{}b", "a".repeat(39))));
        assert!(a.len() <= 63 && b.len() <= 63, "{a} {b}");
        assert_ne!(a, b, "long names that share their start");
    }

    #[test]
    fn configuration_index_names_stay_whole() {
        let long = format!("t_{}_{}", "n".repeat(60), "Config".repeat(20));
        for table in ["t_x_Config", long.as_str()] {
            let name = config_index_name(table);
            assert!(name.starts_with(CONFIG_INDEX_PREFIX) && name.len() <= 63, "{name}");
        }
        assert_ne!(config_index_name("t_a_Config"), config_index_name("t_b_Config"));
    }
}
