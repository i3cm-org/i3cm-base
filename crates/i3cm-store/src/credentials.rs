//! Tokens and invitations as objects.
//!
//! - Every token (bearer token, device, operator session, provisional token of the bridge or of a
//!   controller's renewal) is an object `base:Token`; every invitation (a device invitation, an
//!   agent invitation, a claim of a new tenant's administrator) an object `base:Invitation`. Both
//!   lie in the park room of `base`, carry `@noFreeze` and are written only by the kernel
//!   (`base.managed` for every order). Each change is a version with its transaction and `seq`.
//! - The object carries the hash of its secret (`hash`, `@unique`), never the secret: a sign-in
//!   hashes the secret it is shown and never accepts a hash. So a backup of the objects holds the
//!   hashes, and a tenant restored whole under its id lets its tokens in again.
//! - `token_hash` is derived from the objects, keyed by the hash (a sign-in and a redemption know
//!   only the hash, not the tenant): written with each object in the same transaction, and
//!   rebuilt from the objects at every start (after a restore too) and on demand
//!   ([`crate::Store::rebuild_token_hash`]). Its row stays while the object exists, also when the
//!   token or invitation is revoked, used or expired: the sign-in tells a revoked token from an
//!   unknown one.
//! - When a token was last used is fleeting and stays in `token_use`; the redemption attempts after
//!   an agent invitation was used are a counter in `invitation_attempt`.
//!
//! The kernel reads both through [`TOKENS`] and [`INVITATIONS`]: the current version of every
//! object with the columns of the former tables `token` and `invitation`. It writes them with
//! [`CredWrite`], inside the transaction of the route that changes them.

use crate::context::db;
use crate::schema::type_table;
use crate::session::{Session, clock};
use chrono::{DateTime, SecondsFormat, Utc};
use i3cm_core::catalog::Model;
use i3cm_core::{BaseError, Result};
use serde_json::{Map, Value};
use std::collections::BTreeSet;
use tokio_postgres::GenericClient;
use uuid::Uuid;

pub const TOKEN: &str = "base:Token";
pub const INVITATION: &str = "base:Invitation";

/// `token_hash.kind` of a token and of an invitation.
pub const HASH_TOKEN: &str = "token";
pub const HASH_INVITATION: &str = "invitation";

/// The current tokens with the columns of the former table `token`: `hash`, `tenant_id`, `id`,
/// `account`, `label`, `created_at`, `expires_at`, `revoked_at`, `last_used`, `kind`,
/// `from_session`, `parent`, `provisional`, `purpose`. Used as `FROM {TOKENS} t`.
pub(crate) const TOKENS: &str = "(SELECT x.\"hash\" AS hash, x.tenant_id, x.object_id AS id, x.\"account\"::uuid AS account, x.\"label\" AS label, o.created_at, \
     x.\"expiresAt\" AS expires_at, x.\"revokedAt\" AS revoked_at, u.last_used, x.\"kind\" AS kind, coalesce(x.\"fromSession\", false) AS from_session, \
     x.\"parent\"::uuid AS parent, coalesce(x.\"provisional\", false) AS provisional, x.\"purpose\" AS purpose \
     FROM t_base_token x JOIN object o ON o.tenant_id=x.tenant_id AND o.id=x.object_id \
     LEFT JOIN token_use u ON u.tenant_id=x.tenant_id AND u.object_id=x.object_id \
     WHERE x.valid_to IS NULL AND x.deleted_at IS NULL)";

/// The current invitations with the columns of the former table `invitation`: `id`, `tenant_id`,
/// `account`, `hash`, `created_by`, `created_at`, `expires_at`, `used_at`, `revoked_at`, `device`,
/// `device_expires_at`, `claim`, `kind` (`device` or `agent`), `label`, `mode`, `attempts_after_use`,
/// `token_days`. Used as `FROM {INVITATIONS} i`.
pub(crate) const INVITATIONS: &str = "(SELECT x.object_id AS id, x.tenant_id, x.\"account\"::uuid AS account, x.\"hash\" AS hash, x.\"createdBy\"::uuid AS created_by, o.created_at, \
     x.\"expiresAt\" AS expires_at, x.\"usedAt\" AS used_at, x.\"revokedAt\" AS revoked_at, x.\"device\"::uuid AS device, \
     x.\"deviceExpiresAt\" AS device_expires_at, coalesce(x.\"claim\", false) AS claim, coalesce(x.\"kind\", 'device') AS kind, x.\"label\" AS label, \
     x.\"mode\" AS mode, coalesce(a.attempts, 0) AS attempts_after_use, x.\"tokenDays\"::int AS token_days \
     FROM t_base_invitation x JOIN object o ON o.tenant_id=x.tenant_id AND o.id=x.object_id \
     LEFT JOIN invitation_attempt a ON a.tenant_id=x.tenant_id AND a.object_id=x.object_id \
     WHERE x.valid_to IS NULL AND x.deleted_at IS NULL)";

/// The purpose of a person's token for a tool of their own (`POST /v1/tokens`, `purpose`).
pub const PURPOSE_PERSONAL_TOOL: &str = "personal-tool";

/// How a purpose is shown (token list, audit trail).
pub fn purpose_shown(purpose: &str) -> &str {
    match purpose {
        PURPOSE_PERSONAL_TOOL => "personal tool",
        p => p,
    }
}

/// Whether `account` is a module's carrier (its acting account) in `tenant`.
pub(crate) async fn is_carrier<C: GenericClient>(c: &C, tenant: Uuid, account: Uuid) -> Result<bool> {
    Ok(c.query_opt("SELECT 1 FROM module_carrier WHERE tenant_id=$1 AND account=$2", &[&tenant, &account]).await.map_err(db)?.is_some())
}

/// A token, device, invitation or sign-in for a module's carrier: refused (403).
pub fn carrier_refused(account: Uuid) -> BaseError {
    BaseError::new(
        i3cm_core::ErrorKind::Forbidden,
        "token.carrier_refused",
        "a module's carrier acts only through the module's code; it gets no token, device, invitation or sign-in",
    )
    .with("account", account.to_string())
}

/// A request with a personal tool's token that would issue a token, device or invitation, or
/// revoke a credential other than that token: refused (403).
pub fn tool_cannot_issue() -> BaseError {
    BaseError::new(
        i3cm_core::ErrorKind::Forbidden,
        "token.tool_cannot_issue",
        "a personal tool's token issues no tokens, devices or invitations and revokes no other credential",
    )
}

/// `token.tool_cannot_issue` when the request came with a personal tool's token (the store's own
/// check behind the route guard).
pub fn refuse_personal_tool(ctx: &crate::context::Ctx) -> Result<()> {
    if ctx.personal_tool { Err(tool_cannot_issue()) } else { Ok(()) }
}

/// A value of a date-time attribute.
pub(crate) fn ts(t: DateTime<Utc>) -> Value {
    Value::String(t.to_rfc3339_opts(SecondsFormat::Micros, true))
}

/// A value of an id attribute (accounts, tokens).
pub(crate) fn id(u: Uuid) -> Value {
    Value::String(u.to_string())
}

/// The values of a new object or a change, as attribute name and value.
pub(crate) fn values<const N: usize>(pairs: [(&str, Value); N]) -> Map<String, Value> {
    pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}

fn retry(id: Uuid) -> BaseError {
    BaseError::conflict("order.retry", "a later order changed this object first").with("id", id.to_string()).hint("repeat the request")
}

/// A write of tokens and invitations of one tenant, inside an open database transaction.
///
/// It writes under a transaction of its own in the tenant (`function = 'credentials'`), numbered
/// when it first writes, after the objects it changes are locked: the tenant's clock stays locked
/// from then on until the commit, as for an audit line in a second tenant. Inside an open order
/// that has written already ([`CredWrite::in_order`]) it writes under the order's transaction.
pub(crate) struct CredWrite {
    tenant: Uuid,
    by: Uuid,
    function: &'static str,
    txn: Option<i64>,
    park: Option<Uuid>,
    now: Option<DateTime<Utc>>,
    /// A token for a module's carrier is made anyway (tests only, see
    /// `Store::test_token_unguarded`).
    carriers: bool,
}

impl CredWrite {
    /// A write by `by` (an account, or nil for the kernel) in `tenant`.
    pub(crate) fn new(tenant: Uuid, by: Uuid) -> Self {
        CredWrite { tenant, by, function: "credentials", txn: None, park: None, now: None, carriers: false }
    }

    /// A write inside the open order `sess` in its tenant: under the order's transaction once the
    /// order wrote an object (before, the order may still take a newer number), else under one of
    /// its own.
    pub(crate) fn in_order(sess: &mut Session, tenant: Uuid, by: Uuid) -> Self {
        let mut w = Self::new(tenant, by);
        if !sess.written().is_empty() {
            w.txn = Some(sess.txn);
            sess.mark_wrote();
        }
        w
    }

    pub(crate) fn upgrade(tenant: Uuid) -> Self {
        CredWrite { function: "upgrade", ..Self::new(tenant, Uuid::nil()) }
    }

    /// The same write, which also makes a token for a module's carrier (tests only).
    #[cfg(feature = "test-hooks")]
    pub(crate) fn carriers(mut self) -> Self {
        self.carriers = true;
        self
    }

    /// The transaction the write numbered, once it wrote.
    pub(crate) fn txn(&self) -> Option<i64> {
        self.txn
    }

    /// The same write recorded under another function name (`txn.function`) when it takes a
    /// transaction of its own.
    pub(crate) fn function(mut self, f: &'static str) -> Self {
        self.function = f;
        self
    }

    /// A write under the transaction `txn` of an open order (see `Session::kernel_lock`): it
    /// takes no number of its own.
    pub(crate) fn at(tenant: Uuid, by: Uuid, txn: i64) -> Self {
        CredWrite { txn: Some(txn), ..Self::new(tenant, by) }
    }

    /// The tenant the write is in.
    pub(crate) fn tenant(&self) -> Uuid {
        self.tenant
    }

    /// The transaction time of the write (`now()` of the database).
    pub(crate) async fn now<C: GenericClient>(&mut self, c: &C) -> Result<DateTime<Utc>> {
        if let Some(n) = self.now {
            return Ok(n);
        }
        let n: DateTime<Utc> = c.query_one("SELECT now()", &[]).await.map_err(db)?.get(0);
        self.now = Some(n);
        Ok(n)
    }

    /// Lock the objects `ids` (in id order) as orders lock what they change. Objects that do not
    /// exist are passed over.
    pub(crate) async fn lock<C: GenericClient>(&mut self, c: &C, ids: &[Uuid]) -> Result<()> {
        let mut want: Vec<Uuid> = ids.to_vec();
        want.sort();
        want.dedup();
        if want.is_empty() {
            return Ok(());
        }
        let rows = c
            .query(
                "SELECT id, coalesce(last_txn, created_txn) FROM object WHERE tenant_id=$1 AND id = ANY($2) ORDER BY id FOR UPDATE",
                &[&self.tenant, &want],
            )
            .await
            .map_err(db)?;
        if let Some(txn) = self.txn
            && let Some(r) = rows.iter().find(|r| r.get::<_, i64>(1) > txn)
        {
            return Err(retry(r.get(0)));
        }
        Ok(())
    }

    async fn number<C: GenericClient>(&mut self, c: &C) -> Result<i64> {
        if let Some(t) = self.txn {
            return Ok(t);
        }
        // the tenant's write turn first, then the number: numbers rise in commit order within the
        // tenant (a turn held too long by another writer is `tenant.busy`)
        // (inside an order its own wait limit for locks stays as it was)
        let before: String = c.query_one("SELECT current_setting('lock_timeout')", &[]).await.map_err(db)?.get(0);
        let (txn, seq) = clock(c, self.tenant).await?;
        c.execute("SELECT set_config('lock_timeout', $1, true)", &[&before]).await.map_err(db)?;
        c.execute(
            "INSERT INTO txn (tenant_id, id, account, function, seq) VALUES ($1,$2,$3,$4,$5)",
            &[&self.tenant, &txn, &self.by, &self.function, &seq],
        )
        .await
        .map_err(db)?;
        self.txn = Some(txn);
        Ok(txn)
    }

    async fn park<C: GenericClient>(&mut self, c: &C) -> Result<Uuid> {
        if let Some(p) = self.park {
            return Ok(p);
        }
        let p: Uuid = c
            .query_opt("SELECT room_id FROM module_room WHERE tenant_id=$1 AND name='base:park'", &[&self.tenant])
            .await
            .map_err(db)?
            .map(|r| r.get(0))
            .ok_or_else(|| BaseError::internal("the tenant has no park room of base yet"))?;
        self.park = Some(p);
        Ok(p)
    }

    /// Create a token or invitation (`t`) with `values` and the hash of its secret (in the object
    /// and in `token_hash`).
    pub(crate) async fn create<C: GenericClient>(
        &mut self,
        c: &C,
        m: &Model,
        t: &str,
        hash: &str,
        values: Map<String, Value>,
    ) -> Result<Uuid> {
        // a module's carrier acts only through the module's code: it never gets a token or an
        // invitation (the move of an earlier version's rows passes here; the start revokes them)
        if !self.carriers
            && let Some(account) = values.get("account").and_then(Value::as_str).and_then(|s| Uuid::parse_str(s).ok())
            && is_carrier(c, self.tenant, account).await?
        {
            return Err(carrier_refused(account));
        }
        let id = Uuid::new_v4();
        self.create_with(c, m, t, id, hash, values).await?;
        Ok(id)
    }

    async fn create_with<C: GenericClient>(
        &mut self,
        c: &C,
        m: &Model,
        t: &str,
        id: Uuid,
        hash: &str,
        mut values: Map<String, Value>,
    ) -> Result<()> {
        values.insert("hash".into(), Value::String(hash.to_string()));
        let account: Uuid = values
            .get("account")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or_else(|| BaseError::internal("a token or invitation names its account"))?;
        let kind = if t == TOKEN { HASH_TOKEN } else { HASH_INVITATION };
        // an account that reads backups only gets tokens that expire within 90 days
        if t == TOKEN {
            let expires = values
                .get("expiresAt")
                .and_then(Value::as_str)
                .and_then(|x| DateTime::parse_from_rfc3339(x).ok())
                .map(|d| d.with_timezone(&Utc));
            crate::backup::check_backup_ttl(c, self.tenant, account, expires).await?;
        }
        self.create_object(c, m, t, id, values).await?;
        c.execute(
            "INSERT INTO token_hash (hash, tenant_id, kind, object_id, account) VALUES ($1,$2,$3,$4,$5)",
            &[&hash, &self.tenant, &kind, &id, &account],
        )
        .await
        .map_err(db)?;
        Ok(())
    }

    /// Create an object of the kernel's type `t` with the id `id` and `values` in the park room of
    /// `base` (no hash, no index: generators, their templates, the settings of the tenant).
    pub(crate) async fn create_object<C: GenericClient>(
        &mut self,
        c: &C,
        m: &Model,
        t: &str,
        id: Uuid,
        values: Map<String, Value>,
    ) -> Result<()> {
        let park = self.park(c).await?;
        let txn = self.number(c).await?;
        let tenant = self.tenant;
        c.execute("INSERT INTO object (tenant_id, id, created_by, created_txn) VALUES ($1,$2,$3,$4)", &[&tenant, &id, &self.by, &txn])
            .await
            .map_err(db)?;
        c.execute("INSERT INTO object_state (tenant_id, object_id, valid_from) VALUES ($1,$2,$3)", &[&tenant, &id, &txn])
            .await
            .map_err(db)?;
        c.execute(
            "INSERT INTO object_room (tenant_id, object_id, room_id, origin, valid_from) VALUES ($1,$2,$3,'',$4)",
            &[&tenant, &id, &park, &txn],
        )
        .await
        .map_err(db)?;
        let explicit: BTreeSet<String> = [t.to_string()].into();
        for ty in m.implied_closure_in(&explicit, &Default::default()) {
            c.execute(
                "INSERT INTO object_type (tenant_id, object_id, type_name, implied, valid_from) VALUES ($1,$2,$3,$4,$5)",
                &[&tenant, &id, &ty, &(ty != t), &txn],
            )
            .await
            .map_err(db)?;
        }
        insert_row(c, m, t, tenant, id, txn, &Value::Object(values)).await?;
        c.execute(
            "INSERT INTO object_change (tenant_id, object_id, txn, kind) VALUES ($1,$2,$3,0) ON CONFLICT DO NOTHING",
            &[&tenant, &id, &txn],
        )
        .await
        .map_err(db)?;
        Ok(())
    }

    /// Delete the object `id` of the kernel's type `t`: a last version marked deleted (state, type
    /// row, type entries), as an order deletes. An object that is gone already is passed over.
    pub(crate) async fn delete<C: GenericClient>(&mut self, c: &C, m: &Model, t: &str, id: Uuid) -> Result<()> {
        self.lock(c, &[id]).await?;
        let tb = type_table(m.require_type(t)?);
        let tenant = self.tenant;
        let live = c
            .query_opt(
                "SELECT 1 FROM object_state WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL AND deleted_at IS NULL",
                &[&tenant, &id],
            )
            .await
            .map_err(db)?
            .is_some();
        if !live {
            return Ok(());
        }
        let txn = self.number(c).await?;
        for table in ["object_state", tb.as_str()] {
            // the current row is closed and continued under this transaction (or, written by it
            // already, changed in place), marked deleted
            c.execute(
                &format!(
                    "WITH old AS (UPDATE {table} SET valid_to=$3 WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL AND valid_from < $3 RETURNING *) \
                     INSERT INTO {table} SELECT (jsonb_populate_record(NULL::{table}, to_jsonb(old) || jsonb_build_object('valid_from', $3::bigint, 'valid_to', NULL))).* FROM old"
                ),
                &[&tenant, &id, &txn],
            )
            .await
            .map_err(db)?;
            c.execute(
                &format!("UPDATE {table} SET deleted_at=now() WHERE tenant_id=$1 AND object_id=$2 AND valid_from=$3"),
                &[&tenant, &id, &txn],
            )
            .await
            .map_err(db)?;
        }
        let types: Vec<(String, bool)> = c
            .query("SELECT type_name, implied FROM object_type WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL AND deleted_at IS NULL", &[&tenant, &id])
            .await
            .map_err(db)?
            .iter()
            .map(|r| (r.get(0), r.get(1)))
            .collect();
        for (ty, implied) in types {
            c.execute("UPDATE object_type SET valid_to=$4 WHERE tenant_id=$1 AND object_id=$2 AND type_name=$3 AND valid_to IS NULL AND valid_from<$4", &[&tenant, &id, &ty, &txn]).await.map_err(db)?;
            c.execute(
                "INSERT INTO object_type (tenant_id, object_id, type_name, implied, deleted_at, valid_from) VALUES ($1,$2,$3,$4,now(),$5) \
                 ON CONFLICT (tenant_id, object_id, type_name, valid_from) DO UPDATE SET deleted_at=now()",
                &[&tenant, &id, &ty, &implied, &txn],
            )
            .await
            .map_err(db)?;
        }
        c.execute("UPDATE object SET last_txn=$3 WHERE tenant_id=$1 AND id=$2", &[&tenant, &id, &txn]).await.map_err(db)?;
        c.execute(
            "INSERT INTO object_change (tenant_id, object_id, txn, kind) VALUES ($1,$2,$3,0) ON CONFLICT DO NOTHING",
            &[&tenant, &id, &txn],
        )
        .await
        .map_err(db)?;
        Ok(())
    }

    /// A new version of the token or invitation `id` (type `t`) with `changes`.
    pub(crate) async fn set<C: GenericClient>(&mut self, c: &C, m: &Model, t: &str, id: Uuid, changes: Map<String, Value>) -> Result<()> {
        self.lock(c, &[id]).await?;
        let tb = type_table(m.require_type(t)?);
        let tenant = self.tenant;
        let Some(cur) = c
            .query_opt(
                &format!("SELECT valid_from, to_jsonb(x) FROM {tb} x WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL"),
                &[&tenant, &id],
            )
            .await
            .map_err(db)?
        else {
            return Err(BaseError::not_found("object.not_found", "object not found").with("id", id.to_string()));
        };
        let (from, mut row): (i64, Value) = (cur.get(0), cur.get(1));
        // a later expiry is held to the same 90 days as a new token of a backup reader
        if t == TOKEN && changes.contains_key("expiresAt") {
            let expires = changes
                .get("expiresAt")
                .and_then(Value::as_str)
                .and_then(|x| DateTime::parse_from_rfc3339(x).ok())
                .map(|d| d.with_timezone(&Utc));
            let account = row.get("account").and_then(Value::as_str).and_then(|s| Uuid::parse_str(s).ok());
            if let Some(account) = account {
                crate::backup::check_backup_ttl(c, tenant, account, expires).await?;
            }
        }
        let txn = self.number(c).await?;
        if let Some(o) = row.as_object_mut() {
            o.extend(changes);
        }
        if from == txn {
            c.execute(&format!("DELETE FROM {tb} WHERE tenant_id=$1 AND object_id=$2 AND valid_from=$3"), &[&tenant, &id, &txn])
                .await
                .map_err(db)?;
        } else {
            c.execute(
                &format!("UPDATE {tb} SET valid_to=$3 WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL"),
                &[&tenant, &id, &txn],
            )
            .await
            .map_err(db)?;
        }
        insert_row(c, m, t, tenant, id, txn, &row).await?;
        c.execute("UPDATE object SET last_txn=$3 WHERE tenant_id=$1 AND id=$2", &[&tenant, &id, &txn]).await.map_err(db)?;
        c.execute(
            "INSERT INTO object_change (tenant_id, object_id, txn, kind) VALUES ($1,$2,$3,0) ON CONFLICT DO NOTHING",
            &[&tenant, &id, &txn],
        )
        .await
        .map_err(db)?;
        Ok(())
    }

    /// Revoke the tokens `ids` that are not revoked yet (checked again under their lock); returns
    /// how many it revoked.
    pub(crate) async fn revoke_tokens<C: GenericClient>(&mut self, c: &C, m: &Model, ids: &[Uuid]) -> Result<u64> {
        self.revoke(c, m, TOKEN, ids).await
    }

    /// Revoke the invitations `ids` that are not revoked yet; returns how many it revoked.
    pub(crate) async fn revoke_invitations<C: GenericClient>(&mut self, c: &C, m: &Model, ids: &[Uuid]) -> Result<u64> {
        self.revoke(c, m, INVITATION, ids).await
    }

    async fn revoke<C: GenericClient>(&mut self, c: &C, m: &Model, t: &str, ids: &[Uuid]) -> Result<u64> {
        if ids.is_empty() {
            return Ok(0);
        }
        self.lock(c, ids).await?;
        let tb = type_table(m.require_type(t)?);
        let open: Vec<Uuid> = c
            .query(&format!("SELECT object_id FROM {tb} WHERE tenant_id=$1 AND object_id = ANY($2) AND valid_to IS NULL AND \"revokedAt\" IS NULL ORDER BY object_id"), &[&self.tenant, &ids])
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect();
        let now = self.now(c).await?;
        for id in &open {
            self.set(c, m, t, *id, values([("revokedAt", ts(now))])).await?;
        }
        Ok(open.len() as u64)
    }

    /// Revoke the tokens of `tenant` that meet `cond` (on [`TOKENS`] as `t`, parameters from `$2`)
    /// and are not revoked yet; returns how many.
    pub(crate) async fn revoke_tokens_where<C: GenericClient>(
        &mut self,
        c: &C,
        m: &Model,
        cond: &str,
        params: &[&(dyn tokio_postgres::types::ToSql + Sync)],
    ) -> Result<u64> {
        let sql = format!("SELECT t.id FROM {TOKENS} t WHERE t.tenant_id=$1 AND t.revoked_at IS NULL AND ({cond})");
        let mut p: Vec<&(dyn tokio_postgres::types::ToSql + Sync)> = vec![&self.tenant];
        p.extend_from_slice(params);
        let ids: Vec<Uuid> = c.query(&sql, &p).await.map_err(db)?.iter().map(|r| r.get(0)).collect();
        self.revoke_tokens(c, m, &ids).await
    }
}

/// One row of the type table of `t` for object `id`, valid from `txn`, with the attribute values
/// of `row` (absent ones empty).
async fn insert_row<C: GenericClient>(c: &C, m: &Model, t: &str, tenant: Uuid, id: Uuid, txn: i64, row: &Value) -> Result<()> {
    let def = m.require_type(t)?;
    let tb = type_table(def);
    let cols: Vec<String> = def.attributes.iter().map(|a| format!("\"{}\"", a.name.replace('"', "\"\""))).collect();
    let picked: Vec<String> = cols.iter().map(|c| format!("r.{c}")).collect();
    let sql = format!(
        "INSERT INTO {tb} (tenant_id, object_id, valid_from, {}) SELECT $1, $2, $3, {} FROM jsonb_populate_record(NULL::{tb}, $4::jsonb) r",
        cols.join(", "),
        picked.join(", ")
    );
    c.execute(&sql, &[&tenant, &id, &txn, row]).await.map_err(db)?;
    Ok(())
}

/// Note a use of the token `id` (at most once a minute is enough for the 90-day rule).
pub(crate) async fn note_use<C: GenericClient>(c: &C, tenant: Uuid, id: Uuid) -> Result<()> {
    c.execute(
        "INSERT INTO token_use (tenant_id, object_id, last_used) VALUES ($1,$2,now()) ON CONFLICT (tenant_id, object_id) DO UPDATE SET last_used=now()",
        &[&tenant, &id],
    )
    .await
    .map_err(db)?;
    Ok(())
}

/// Where the hash `hash` belongs: tenant, kind (`token` or `invitation`) and object.
pub(crate) async fn by_hash<C: GenericClient>(c: &C, hash: &str) -> Result<Option<(Uuid, String, Uuid)>> {
    Ok(c.query_opt("SELECT tenant_id, kind, object_id FROM token_hash WHERE hash=$1", &[&hash])
        .await
        .map_err(db)?
        .map(|r| (r.get(0), r.get(1), r.get(2))))
}

// ---------------------------------------------------------------------- migration

/// A row of the former tables that cannot become an object: kept in `credentials_unmoved` (as it
/// was, with its hash, never a secret) and logged; it lets nobody in.
async fn keep_unmoved<C: GenericClient>(c: &C, tenant: Uuid, kind: &str, row: &Value, why: &str) -> Result<()> {
    c.execute("INSERT INTO credentials_unmoved (tenant_id, kind, reason, row) VALUES ($1,$2,$3,$4)", &[&tenant, &kind, &why, row])
        .await
        .map_err(db)?;
    tracing::warn!(tenant = %tenant, kind, id = ?row.get("id"), reason = why, "a row of the former tables could not become an object; kept in credentials_unmoved");
    Ok(())
}

fn text(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(Value::as_str).map(String::from)
}

fn uuid_of(v: &Value, k: &str) -> Option<Uuid> {
    v.get(k).and_then(Value::as_str).and_then(|s| Uuid::parse_str(s).ok())
}

fn flag(v: &Value, k: &str) -> bool {
    v.get(k).and_then(Value::as_bool).unwrap_or(false)
}

/// A value of the former tables as it came out of `to_jsonb` (date-times as text, or nothing).
fn keep(v: &Value, k: &str) -> Value {
    v.get(k).filter(|x| !x.is_null()).cloned().unwrap_or(Value::Null)
}

impl crate::Store {
    /// Move the rows of the former tables `token` and `invitation` into objects (same ids, hash
    /// into `token_hash`), each tenant in a transaction of its own, the moved rows deleted with
    /// it. A tenant without the park room of `base` yet (a database of a version before park
    /// rooms) waits for its module sync, which makes the park room and calls this again. When no
    /// row of an existing tenant is left, the former tables go. At every start, cheap once they
    /// are gone.
    pub(crate) async fn migrate_credentials<C: GenericClient>(&self, c: &C) -> Result<()> {
        match self.migrate_credentials_all(c).await {
            // another container dropped the former tables meanwhile: nothing left to do
            Err(e) if e.params.get("sqlstate").and_then(Value::as_str) == Some("42P01") => Ok(()),
            other => other,
        }
    }

    async fn migrate_credentials_all<C: GenericClient>(&self, c: &C) -> Result<()> {
        let have: bool = c
            .query_one("SELECT to_regclass('token') IS NOT NULL AND to_regclass('invitation') IS NOT NULL AND to_regclass('t_base_token') IS NOT NULL AND to_regclass('t_base_invitation') IS NOT NULL", &[])
            .await
            .map_err(db)?
            .get(0);
        if !have {
            return Ok(());
        }
        let tenants: Vec<Uuid> = c
            .query(
                "SELECT t.id FROM tenant t WHERE (EXISTS (SELECT 1 FROM token x WHERE x.tenant_id=t.id) OR EXISTS (SELECT 1 FROM invitation x WHERE x.tenant_id=t.id)) \
                 AND EXISTS (SELECT 1 FROM module_room r WHERE r.tenant_id=t.id AND r.name='base:park') ORDER BY t.id",
                &[],
            )
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect();
        for tenant in tenants {
            c.batch_execute(&crate::context::begin_sql()).await.map_err(db)?;
            let res = self.migrate_credentials_of(c, tenant).await;
            match res {
                Ok(n) => {
                    c.batch_execute("COMMIT").await.map_err(db)?;
                    tracing::info!(tenant = %tenant, moved = n, "tokens and invitations became objects");
                }
                // one tenant's failure does not stop the others or the start; its rows stay and
                // are tried again at the next start or module sync
                Err(e) if e.params.get("sqlstate").and_then(Value::as_str) == Some("42P01") => {
                    let _ = c.batch_execute("ROLLBACK").await;
                    return Err(e);
                }
                Err(e) => {
                    let _ = c.batch_execute("ROLLBACK").await;
                    tracing::warn!(tenant = %tenant, error = %e, "tokens and invitations of the tenant could not be moved");
                }
            }
        }
        c.batch_execute(&crate::context::begin_sql()).await.map_err(db)?;
        let res = async {
            c.execute("SELECT pg_advisory_xact_lock(hashtextextended('i3cm-credentials-migration', 0))", &[]).await.map_err(db)?;
            let still: bool = c.query_one("SELECT to_regclass('token') IS NOT NULL AND to_regclass('invitation') IS NOT NULL", &[]).await.map_err(db)?.get(0);
            if !still {
                return Ok(());
            }
            let left: bool = c
                .query_one(
                    "SELECT EXISTS (SELECT 1 FROM token x JOIN tenant t ON t.id=x.tenant_id) OR EXISTS (SELECT 1 FROM invitation x JOIN tenant t ON t.id=x.tenant_id)",
                    &[],
                )
                .await
                .map_err(db)?
                .get(0);
            // kept under another name for one release (a way back with the dump of the old
            // version needs them not; an operator may drop them)
            if !left {
                let free: bool = c.query_one("SELECT to_regclass('token_moved') IS NULL AND to_regclass('invitation_moved') IS NULL", &[]).await.map_err(db)?.get(0);
                if free {
                    c.batch_execute("ALTER TABLE token RENAME TO token_moved; ALTER TABLE invitation RENAME TO invitation_moved").await.map_err(db)?;
                    tracing::info!("the former tables token and invitation are now token_moved and invitation_moved");
                } else {
                    c.batch_execute("DROP TABLE token; DROP TABLE invitation").await.map_err(db)?;
                }
            }
            Ok::<_, BaseError>(())
        }
        .await;
        match res {
            Ok(()) => c.batch_execute("COMMIT").await.map_err(db),
            Err(e) => {
                let _ = c.batch_execute("ROLLBACK").await;
                Err(e)
            }
        }
    }

    /// Rebuild `token_hash` from the objects, of one tenant or of all: a row for every current
    /// token and invitation with a hash, none for anything else. At every start (after a restore
    /// too) and on demand (`i3cm-server repair token-hash`). A hash another tenant's object holds
    /// already stays with that tenant (a tenant restored under another id does not take over the
    /// tokens of the original) and is counted under `conflicts`. Returns
    /// `(added, removed, conflicts)`.
    pub async fn rebuild_token_hash(&self, tenant: Option<Uuid>) -> Result<(u64, u64, u64)> {
        let c = self.client().await?;
        self.rebuild_token_hash_on(&**c, tenant).await
    }

    pub(crate) async fn rebuild_token_hash_on<C: GenericClient>(&self, c: &C, tenant: Option<Uuid>) -> Result<(u64, u64, u64)> {
        let have: bool = c
            .query_one("SELECT to_regclass('t_base_token') IS NOT NULL AND to_regclass('t_base_invitation') IS NOT NULL", &[])
            .await
            .map_err(db)?
            .get(0);
        if !have {
            return Ok((0, 0, 0));
        }
        // what the objects say (rows of a write in flight are seen by neither side, so it keeps
        // its own)
        let derived = format!(
            "SELECT x.\"hash\" AS hash, x.tenant_id, '{HASH_TOKEN}' AS kind, x.object_id, x.\"account\"::uuid AS account FROM t_base_token x \
             WHERE x.valid_to IS NULL AND x.deleted_at IS NULL AND x.\"hash\" IS NOT NULL AND ($1::uuid IS NULL OR x.tenant_id=$1) \
             UNION ALL SELECT x.\"hash\", x.tenant_id, '{HASH_INVITATION}', x.object_id, x.\"account\"::uuid FROM t_base_invitation x \
             WHERE x.valid_to IS NULL AND x.deleted_at IS NULL AND x.\"hash\" IS NOT NULL AND ($1::uuid IS NULL OR x.tenant_id=$1)"
        );
        let removed = c
            .execute(
                &format!("DELETE FROM token_hash h WHERE ($1::uuid IS NULL OR h.tenant_id=$1) AND NOT EXISTS (SELECT 1 FROM ({derived}) d WHERE d.hash=h.hash AND d.tenant_id=h.tenant_id AND d.object_id=h.object_id AND d.kind=h.kind AND d.account=h.account)"),
                &[&tenant],
            )
            .await
            .map_err(db)?;
        let added = c
            .execute(
                &format!("INSERT INTO token_hash (hash, tenant_id, kind, object_id, account) SELECT d.hash, d.tenant_id, d.kind, d.object_id, d.account FROM ({derived}) d \
                          WHERE NOT EXISTS (SELECT 1 FROM token_hash h WHERE h.tenant_id=d.tenant_id AND h.object_id=d.object_id) ON CONFLICT DO NOTHING"),
                &[&tenant],
            )
            .await
            .map_err(db)?;
        let conflicts: i64 = c
            .query_one(&format!("SELECT count(*) FROM ({derived}) d WHERE NOT EXISTS (SELECT 1 FROM token_hash h WHERE h.hash=d.hash AND h.tenant_id=d.tenant_id AND h.object_id=d.object_id)"), &[&tenant])
            .await
            .map_err(db)?
            .get(0);
        if removed > 0 || added > 0 || conflicts > 0 {
            tracing::warn!(added, removed, conflicts, "token_hash did not match the tokens and invitations and was rebuilt");
        }
        Ok((added, removed, conflicts as u64))
    }

    /// Revoke the tokens of modules' carriers that are not revoked yet, of one tenant or of all:
    /// a carrier acts only through its module's code and never signs in. At every start, after
    /// the tokens of an earlier version became objects (a token made for a carrier before this
    /// rule ends here). One transaction per tenant; a tenant that fails is logged and tried again
    /// at the next start. Returns how many tokens it revoked.
    pub async fn revoke_carrier_tokens(&self, tenant: Option<Uuid>) -> Result<u64> {
        let c = self.client().await?;
        self.revoke_carrier_tokens_on(&**c, tenant).await
    }

    pub(crate) async fn revoke_carrier_tokens_on<C: GenericClient>(&self, c: &C, tenant: Option<Uuid>) -> Result<u64> {
        let have: bool = c.query_one("SELECT to_regclass('t_base_token') IS NOT NULL", &[]).await.map_err(db)?.get(0);
        if !have {
            return Ok(0);
        }
        // (tests that act as a carrier keep the tokens of the test hook: their server starts
        // while other tests run)
        #[cfg(not(feature = "test-hooks"))]
        const OF_CARRIER: &str = "EXISTS (SELECT 1 FROM module_carrier m WHERE m.tenant_id=t.tenant_id AND m.account=t.account)";
        #[cfg(feature = "test-hooks")]
        const OF_CARRIER: &str = "EXISTS (SELECT 1 FROM module_carrier m WHERE m.tenant_id=t.tenant_id AND m.account=t.account) \
                                  AND t.purpose IS DISTINCT FROM 'test-unguarded'";
        let tenants: Vec<Uuid> = c
            .query(
                &format!("SELECT DISTINCT t.tenant_id FROM {TOKENS} t WHERE t.revoked_at IS NULL AND ($1::uuid IS NULL OR t.tenant_id=$1) AND {OF_CARRIER} ORDER BY 1"),
                &[&tenant],
            )
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect();
        let mut total = 0;
        for t in tenants {
            c.batch_execute(&crate::context::begin_sql()).await.map_err(db)?;
            let mut w = CredWrite::new(t, Uuid::nil()).function("carrierTokens");
            match w.revoke_tokens_where(c, &self.model, OF_CARRIER, &[]).await {
                Ok(n) => {
                    c.batch_execute("COMMIT").await.map_err(db)?;
                    tracing::warn!(tenant = %t, revoked = n, "tokens of modules' carriers revoked");
                    total += n;
                }
                Err(e) => {
                    let _ = c.batch_execute("ROLLBACK").await;
                    tracing::warn!(tenant = %t, error = %e, "tokens of modules' carriers could not be revoked");
                }
            }
        }
        Ok(total)
    }

    /// [`Self::migrate_credentials`] after a module sync (on a connection of its own).
    pub(crate) async fn migrate_credentials_now(&self) -> Result<()> {
        let c = self.client().await?;
        self.migrate_credentials(&**c).await
    }

    /// The tenant's rows of the former tables, inside an open transaction.
    async fn migrate_credentials_of<C: GenericClient>(&self, c: &C, tenant: Uuid) -> Result<usize> {
        // one mover at a time (a start and module syncs in several containers)
        c.execute("SELECT pg_advisory_xact_lock(hashtextextended('i3cm-credentials-migration', 0))", &[]).await.map_err(db)?;
        let still: bool =
            c.query_one("SELECT to_regclass('token') IS NOT NULL AND to_regclass('invitation') IS NOT NULL", &[]).await.map_err(db)?.get(0);
        if !still {
            return Ok(0);
        }
        let m = &self.model;
        let mut w = CredWrite::upgrade(tenant);
        let mut n = 0;
        let tokens: Vec<(String, Value)> = c
            .query("SELECT x.hash, to_jsonb(x) FROM token x WHERE x.tenant_id=$1 ORDER BY x.created_at", &[&tenant])
            .await
            .map_err(db)?
            .iter()
            .map(|r| (r.get(0), r.get(1)))
            .collect();
        let invitations: Vec<(String, Value)> = c
            .query("SELECT x.hash, to_jsonb(x) FROM invitation x WHERE x.tenant_id=$1 ORDER BY x.created_at", &[&tenant])
            .await
            .map_err(db)?
            .iter()
            .map(|r| (r.get(0), r.get(1)))
            .collect();
        for (hash, v) in &tokens {
            // tables of early versions had no id column
            let id = uuid_of(v, "id").unwrap_or_else(Uuid::new_v4);
            let Some(account) = uuid_of(v, "account") else {
                keep_unmoved(c, tenant, "token", v, "no account").await?;
                continue;
            };
            if c.query_opt("SELECT 1 FROM object WHERE tenant_id=$1 AND id=$2", &[&tenant, &id]).await.map_err(db)?.is_some() {
                keep_unmoved(c, tenant, "token", v, "an object has its id").await?;
                continue;
            }
            let vals = values([
                ("account", self::id(account)),
                ("kind", Value::String(text(v, "kind").unwrap_or_else(|| "bearer".into()))),
                ("label", keep(v, "label")),
                ("expiresAt", keep(v, "expires_at")),
                ("revokedAt", keep(v, "revoked_at")),
                ("fromSession", Value::Bool(flag(v, "from_session"))),
                ("parent", keep(v, "parent")),
                ("provisional", Value::Bool(flag(v, "provisional"))),
            ]);
            w.create_with(c, m, TOKEN, id, hash, vals).await?;
            c.execute(
                "UPDATE object SET created_at=coalesce(($3::jsonb)->>'created_at', now()::text)::timestamptz WHERE tenant_id=$1 AND id=$2",
                &[&tenant, &id, v],
            )
            .await
            .map_err(db)?;
            if v.get("last_used").is_some_and(|x| !x.is_null()) {
                c.execute("INSERT INTO token_use (tenant_id, object_id, last_used) VALUES ($1,$2,(($3::jsonb)->>'last_used')::timestamptz) ON CONFLICT DO NOTHING", &[&tenant, &id, v])
                    .await
                    .map_err(db)?;
            }
            n += 1;
        }
        for (hash, v) in &invitations {
            let id = uuid_of(v, "id").unwrap_or_else(Uuid::new_v4);
            let Some(account) = uuid_of(v, "account") else {
                keep_unmoved(c, tenant, "invitation", v, "no account").await?;
                continue;
            };
            if c.query_opt("SELECT 1 FROM object WHERE tenant_id=$1 AND id=$2", &[&tenant, &id]).await.map_err(db)?.is_some() {
                keep_unmoved(c, tenant, "invitation", v, "an object has its id").await?;
                continue;
            }
            let vals = values([
                ("account", self::id(account)),
                ("createdBy", keep(v, "created_by")),
                ("expiresAt", keep(v, "expires_at")),
                ("usedAt", keep(v, "used_at")),
                ("revokedAt", keep(v, "revoked_at")),
                ("device", keep(v, "device")),
                ("deviceExpiresAt", keep(v, "device_expires_at")),
                ("claim", Value::Bool(flag(v, "claim"))),
                ("kind", Value::String(text(v, "kind").unwrap_or_else(|| "device".into()))),
                ("label", keep(v, "label")),
                ("mode", keep(v, "mode")),
                ("tokenDays", keep(v, "token_days")),
            ]);
            w.create_with(c, m, INVITATION, id, hash, vals).await?;
            if v.get("attempts_after_use").and_then(Value::as_i64).is_some_and(|n| n > 0) {
                c.execute("INSERT INTO invitation_attempt (tenant_id, object_id, attempts) VALUES ($1,$2,(($3::jsonb)->>'attempts_after_use')::int) ON CONFLICT DO NOTHING", &[&tenant, &id, v])
                    .await
                    .map_err(db)?;
            }
            c.execute(
                "UPDATE object SET created_at=coalesce(($3::jsonb)->>'created_at', now()::text)::timestamptz WHERE tenant_id=$1 AND id=$2",
                &[&tenant, &id, v],
            )
            .await
            .map_err(db)?;
            n += 1;
        }
        c.execute("DELETE FROM token WHERE tenant_id=$1", &[&tenant]).await.map_err(db)?;
        c.execute("DELETE FROM invitation WHERE tenant_id=$1", &[&tenant]).await.map_err(db)?;
        Ok(n)
    }
}
