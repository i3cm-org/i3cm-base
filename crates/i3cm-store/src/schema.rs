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

pub fn ref_table(r: &RefDef) -> String {
    format!("r_{}", ident(&r.name.replace([':', '.'], "_")))
}

/// Quoted column name of an attribute.
pub fn col(name: &str) -> String {
    format!("\"{}\"", name.replace('"', ""))
}

pub const SYSTEM: &str = r#"
CREATE TABLE IF NOT EXISTS tenant (id uuid PRIMARY KEY, name text UNIQUE NOT NULL, root_room uuid, created_at timestamptz NOT NULL DEFAULT now());
DO $$ BEGIN IF NOT EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema = current_schema() AND table_name = 'tenant' AND column_name = 'development') THEN ALTER TABLE tenant ADD COLUMN development boolean NOT NULL DEFAULT false; END IF; END $$;
ALTER TABLE tenant ADD COLUMN IF NOT EXISTS time_zone text;
CREATE SEQUENCE IF NOT EXISTS txn_seq;
CREATE TABLE IF NOT EXISTS txn (tenant_id uuid NOT NULL, id bigint NOT NULL, at timestamptz NOT NULL DEFAULT now(), account uuid, PRIMARY KEY (tenant_id, id));
DO $$ BEGIN IF NOT EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema = current_schema() AND table_name = 'txn' AND column_name = 'seq') THEN ALTER TABLE txn ADD COLUMN seq bigint; END IF; END $$;
CREATE UNIQUE INDEX IF NOT EXISTS txn_seq_per_tenant ON txn (tenant_id, seq) WHERE seq IS NOT NULL;
CREATE TABLE IF NOT EXISTS tenant_clock (tenant_id uuid PRIMARY KEY, seq bigint NOT NULL);
CREATE TABLE IF NOT EXISTS object (tenant_id uuid NOT NULL, id uuid NOT NULL, created_by uuid, created_at timestamptz NOT NULL DEFAULT now(), created_txn bigint NOT NULL, PRIMARY KEY (tenant_id, id));
ALTER TABLE object ADD COLUMN IF NOT EXISTS last_txn bigint;
CREATE TABLE IF NOT EXISTS object_change (tenant_id uuid NOT NULL, object_id uuid NOT NULL, txn bigint NOT NULL, PRIMARY KEY (tenant_id, object_id, txn));
CREATE TABLE IF NOT EXISTS lease (tenant_id uuid NOT NULL, id text NOT NULL, object_id uuid NOT NULL, mode text NOT NULL, holder uuid NOT NULL, expires_at timestamptz NOT NULL, created_at timestamptz NOT NULL DEFAULT now(), PRIMARY KEY (tenant_id, id, object_id));
CREATE INDEX IF NOT EXISTS lease_object ON lease (tenant_id, object_id);
ALTER TABLE lease ADD COLUMN IF NOT EXISTS scope text NOT NULL DEFAULT 'all';
ALTER TABLE lease ADD COLUMN IF NOT EXISTS wopi_lock_id text;
-- a part (`@partOf`) locked with its whole: guarded, but not counted against the account's limit
ALTER TABLE lease ADD COLUMN IF NOT EXISTS part boolean NOT NULL DEFAULT false;
CREATE TABLE IF NOT EXISTS wopi_session (tenant_id uuid NOT NULL, hash text PRIMARY KEY, account uuid NOT NULL, object_id uuid NOT NULL, mode text NOT NULL, expires_at timestamptz NOT NULL);
CREATE TABLE IF NOT EXISTS wopi_buffer (tenant_id uuid NOT NULL, object_id uuid NOT NULL, sha256 text NOT NULL, size bigint NOT NULL, media_type text NOT NULL, lease_id text NOT NULL, account uuid NOT NULL, updated_at timestamptz NOT NULL DEFAULT now(), PRIMARY KEY (tenant_id, object_id));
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
CREATE TABLE IF NOT EXISTS token (hash text PRIMARY KEY, tenant_id uuid NOT NULL, account uuid NOT NULL, created_at timestamptz NOT NULL DEFAULT now());
DO $$ BEGIN IF NOT EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema = current_schema() AND table_name = 'token' AND column_name = 'id') THEN ALTER TABLE token ADD COLUMN id uuid NOT NULL DEFAULT gen_random_uuid(); END IF; END $$;
DO $$ BEGIN IF NOT EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema = current_schema() AND table_name = 'token' AND column_name = 'label') THEN ALTER TABLE token ADD COLUMN label text; END IF; END $$;
DO $$ BEGIN IF NOT EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema = current_schema() AND table_name = 'token' AND column_name = 'expires_at') THEN ALTER TABLE token ADD COLUMN expires_at timestamptz; END IF; END $$;
DO $$ BEGIN IF NOT EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema = current_schema() AND table_name = 'token' AND column_name = 'revoked_at') THEN ALTER TABLE token ADD COLUMN revoked_at timestamptz; END IF; END $$;
DO $$ BEGIN IF NOT EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema = current_schema() AND table_name = 'token' AND column_name = 'last_used') THEN ALTER TABLE token ADD COLUMN last_used timestamptz; END IF; END $$;
CREATE UNIQUE INDEX IF NOT EXISTS token_id ON token (id);
CREATE INDEX IF NOT EXISTS token_account ON token (tenant_id, account);
DO $$ BEGIN IF NOT EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema = current_schema() AND table_name = 'token' AND column_name = 'kind') THEN ALTER TABLE token ADD COLUMN kind text NOT NULL DEFAULT 'bearer'; END IF; END $$;
CREATE TABLE IF NOT EXISTS invitation (id uuid PRIMARY KEY DEFAULT gen_random_uuid(), tenant_id uuid NOT NULL, account uuid NOT NULL, hash text UNIQUE NOT NULL, created_by uuid NOT NULL, created_at timestamptz NOT NULL DEFAULT now(), expires_at timestamptz NOT NULL, used_at timestamptz, revoked_at timestamptz, device uuid);
CREATE INDEX IF NOT EXISTS invitation_account ON invitation (tenant_id, account);
DO $$ BEGIN IF NOT EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema = current_schema() AND table_name = 'invitation' AND column_name = 'device_expires_at') THEN ALTER TABLE invitation ADD COLUMN device_expires_at timestamptz; END IF; END $$;
DO $$ BEGIN IF NOT EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema = current_schema() AND table_name = 'profile_right' AND column_name = 'cond') THEN ALTER TABLE profile_right ADD COLUMN cond text; END IF; END $$;
DO $$ BEGIN
  IF NOT EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema = current_schema() AND table_name = 'txn' AND column_name = 'module') THEN
    ALTER TABLE txn ADD COLUMN module text, ADD COLUMN function text, ADD COLUMN tool text;
  END IF;
END $$;
CREATE TABLE IF NOT EXISTS txn_audit (tenant_id uuid NOT NULL, txn bigint NOT NULL, seq int NOT NULL, depth int NOT NULL, module text, function text, identity uuid NOT NULL, action text NOT NULL, target text, PRIMARY KEY (tenant_id, txn, seq));
CREATE TABLE IF NOT EXISTS module_install (name text PRIMARY KEY, version text NOT NULL, sha256 text NOT NULL, installed_at timestamptz NOT NULL DEFAULT now(), catalog jsonb NOT NULL);
-- every package ever installed per module (module_install holds the latest): a container whose
-- kept package is an earlier one (its own modules volume, blue/green, a volume restored apart from
-- the database) still finds it accepted; its signature is checked under the current trust anyway
CREATE TABLE IF NOT EXISTS module_install_history (name text NOT NULL, version text NOT NULL, sha256 text NOT NULL, installed_at timestamptz NOT NULL DEFAULT now(), PRIMARY KEY (name, sha256));
INSERT INTO module_install_history (name, version, sha256, installed_at) SELECT name, version, sha256, installed_at FROM module_install ON CONFLICT DO NOTHING;
CREATE TABLE IF NOT EXISTS module_active (tenant_id uuid NOT NULL, name text NOT NULL, activated_at timestamptz NOT NULL DEFAULT now(), txn bigint, PRIMARY KEY (tenant_id, name));
-- the module version a tenant last ran its lifecycle hooks for (`on: activate`, `on: upgrade`)
CREATE TABLE IF NOT EXISTS module_version (tenant_id uuid NOT NULL, name text NOT NULL, version text, PRIMARY KEY (tenant_id, name));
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
-- serving instances: a generation from the sequence (strictly increasing, no clock), the catalog
-- they run, a heartbeat
CREATE SEQUENCE IF NOT EXISTS server_generation;
CREATE TABLE IF NOT EXISTS server_instance (generation bigint PRIMARY KEY, catalog text NOT NULL, host text, started_at timestamptz NOT NULL DEFAULT now(), last_seen timestamptz NOT NULL DEFAULT now());
-- secrets of the instance, created on first use (`worker_cache`: HMAC key of precompiled workers)
CREATE TABLE IF NOT EXISTS instance_secret (name text PRIMARY KEY, value bytea NOT NULL, created_at timestamptz NOT NULL DEFAULT now());
CREATE TABLE IF NOT EXISTS module_held (tenant_id uuid NOT NULL, catalog text NOT NULL, module text NOT NULL, error_id text NOT NULL, held_at timestamptz NOT NULL DEFAULT now(), PRIMARY KEY (tenant_id, catalog, module));
CREATE TABLE IF NOT EXISTS module_carrier (tenant_id uuid NOT NULL, module text NOT NULL, name text NOT NULL, account uuid NOT NULL, PRIMARY KEY (tenant_id, name));
CREATE TABLE IF NOT EXISTS schedule_run (tenant_id uuid NOT NULL, module text NOT NULL, op text NOT NULL, due timestamptz NOT NULL, done_at timestamptz, worker text, result text, PRIMARY KEY (tenant_id, module, op, due));
CREATE INDEX IF NOT EXISTS schedule_run_open ON schedule_run (due) WHERE done_at IS NULL;
CREATE TABLE IF NOT EXISTS generator (tenant_id uuid NOT NULL, id uuid NOT NULL, origin text NOT NULL, module text, name text, identity uuid NOT NULL, owner uuid, rrule text NOT NULL, target jsonb NOT NULL, rules jsonb NOT NULL DEFAULT '{}', state text NOT NULL DEFAULT 'active', failures int NOT NULL DEFAULT 0, runs bigint NOT NULL DEFAULT 0, since timestamptz NOT NULL DEFAULT now(), created_at timestamptz NOT NULL DEFAULT now(), updated_at timestamptz NOT NULL DEFAULT now(), PRIMARY KEY (tenant_id, id));
CREATE UNIQUE INDEX IF NOT EXISTS generator_module_name ON generator (tenant_id, module, name) WHERE origin = 'module';
CREATE INDEX IF NOT EXISTS generator_owner ON generator (tenant_id, owner) WHERE origin = 'user';
CREATE TABLE IF NOT EXISTS generator_template (tenant_id uuid NOT NULL, generator_id uuid NOT NULL, id uuid NOT NULL, ord int NOT NULL, data jsonb NOT NULL, PRIMARY KEY (tenant_id, generator_id, id));
CREATE TABLE IF NOT EXISTS generator_run (tenant_id uuid NOT NULL, generator_id uuid NOT NULL, due timestamptz NOT NULL, done_at timestamptz, worker text, result text, error jsonb, created jsonb, PRIMARY KEY (tenant_id, generator_id, due));
CREATE INDEX IF NOT EXISTS generator_run_open ON generator_run (due) WHERE done_at IS NULL;
CREATE TABLE IF NOT EXISTS generator_notice (tenant_id uuid NOT NULL, generator_id uuid NOT NULL, error jsonb NOT NULL, count int NOT NULL, updated_at timestamptz NOT NULL DEFAULT now(), PRIMARY KEY (tenant_id, generator_id));
CREATE TABLE IF NOT EXISTS module_room (tenant_id uuid NOT NULL, name text NOT NULL, room_id uuid NOT NULL, PRIMARY KEY (tenant_id, name));
"#;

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
    m.catalog.types.iter().flat_map(|t| {
        let tb = type_table(t);
        t.attributes.iter().map(move |a| (tb.clone(), a.name.replace('"', ""), Col::of(&a.vt).sql(a.list)))
    }).collect()
}

pub fn catalog_ddl(m: &Model) -> Vec<String> {
    let mut out = Vec::new();
    for t in &m.catalog.types {
        let tb = type_table(t);
        out.push(format!(
            "CREATE TABLE IF NOT EXISTS {tb} (tenant_id uuid NOT NULL, object_id uuid NOT NULL, valid_from bigint NOT NULL, valid_to bigint, deleted_at timestamptz, PRIMARY KEY (tenant_id, object_id, valid_from))"
        ));
        out.push(format!("CREATE UNIQUE INDEX IF NOT EXISTS {tb}_cur ON {tb} (tenant_id, object_id) WHERE valid_to IS NULL"));
        // default order of lists (and keyset paging over it)
        out.push(format!("CREATE INDEX IF NOT EXISTS {tb}_order ON {tb} (tenant_id, valid_from, object_id) WHERE valid_to IS NULL AND deleted_at IS NULL"));
        for a in &t.attributes {
            let sql = Col::of(&a.vt).sql(a.list);
            out.push(add_column(&tb, &a.name, sql));
            if a.unique && !a.list {
                out.push(format!(
                    "CREATE UNIQUE INDEX IF NOT EXISTS {tb}_{}_u ON {tb} (tenant_id, {}) WHERE valid_to IS NULL AND deleted_at IS NULL",
                    ident(&a.name), col(&a.name)
                ));
            } else if a.indexed && !a.list && Col::of(&a.vt) != Col::Json {
                out.push(format!(
                    "CREATE INDEX IF NOT EXISTS {tb}_{}_i ON {tb} (tenant_id, {}, object_id) WHERE valid_to IS NULL AND deleted_at IS NULL",
                    ident(&a.name), col(&a.name)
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
    }
    out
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
