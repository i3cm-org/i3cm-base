//! The settings of a tenant as an object.
//!
//! - One object `base:TenantSettings` per tenant, in the park room of `base`, `@noFreeze`, written
//!   only by the kernel (`base.managed` for every order): `timeZone` (`PUT /v1/tenant/time-zone`),
//!   `development` and `developmentSince` (a development tenant from its creation, or the one-way
//!   switch), `searchConfigs` (`PUT /v1/tenant/search-configs`). Each change is a version with its
//!   transaction and `seq`, so the history and a backup of the tenant carry them.
//! - The columns `time_zone`, `development`, `development_since` and `search_configs` of the
//!   instance table `tenant` stay what requests read (the context of every request, the scheduler,
//!   the operator lists): they are derived from the object, written with it in the same
//!   transaction and rebuilt from the objects at every start (after a restore too).
//! - A tenant of an earlier version gets its object from the columns at start, or at its next
//!   module sync if it has no park room of `base` yet; until then the columns alone hold its
//!   settings, as before.

use crate::context::db;
use crate::credentials::{CredWrite, values};
use crate::session::Session;
use i3cm_core::Result;
use i3cm_core::catalog::Model;
use serde_json::{Map, Value};
use tokio_postgres::GenericClient;
use uuid::Uuid;

pub const SETTINGS: &str = "base:TenantSettings";

/// The current settings objects: `tenant_id`, `id`, `time_zone`, `development`,
/// `development_since`, `search_configs`. Used as `FROM {CURRENT} s`.
const CURRENT: &str = "(SELECT x.tenant_id, x.object_id AS id, x.\"timeZone\" AS time_zone, coalesce(x.\"development\", false) AS development, \
     x.\"developmentSince\" AS development_since, x.\"searchConfigs\" AS search_configs \
     FROM t_base_tenantsettings x WHERE x.valid_to IS NULL AND x.deleted_at IS NULL)";

async fn have_table<C: GenericClient>(c: &C) -> Result<bool> {
    Ok(c.query_one(
        "SELECT to_regclass('t_base_tenantsettings') IS NOT NULL",
        &[],
    )
    .await
    .map_err(db)?
    .get(0))
}

async fn has_park<C: GenericClient>(c: &C, tenant: Uuid) -> Result<bool> {
    Ok(c.query_opt(
        "SELECT 1 FROM module_room WHERE tenant_id=$1 AND name='base:park'",
        &[&tenant],
    )
    .await
    .map_err(db)?
    .is_some())
}

/// The settings object of `tenant`, if it has one.
pub(crate) async fn settings_id<C: GenericClient>(c: &C, tenant: Uuid) -> Result<Option<Uuid>> {
    if !have_table(c).await? {
        return Ok(None);
    }
    Ok(c.query_opt(
        &format!("SELECT s.id FROM {CURRENT} s WHERE s.tenant_id=$1 ORDER BY s.id LIMIT 1"),
        &[&tenant],
    )
    .await
    .map_err(db)?
    .map(|r| r.get(0)))
}

/// The settings object of a new tenant, from its columns, inside the open order `sess` that sets
/// the tenant up (after its park room): under the order's transaction, so the tenant has it from
/// its first commit on and no later writer numbers it out of order. Under the lock the move at
/// start takes, so that a move running meanwhile in another container does not make a second one.
pub(crate) async fn create_in(sess: &mut Session, m: &Model, tenant: Uuid) -> Result<()> {
    if !have_table(sess.client()).await? || !has_park(sess.client(), tenant).await? {
        return Ok(());
    }
    sess.client().execute("SELECT pg_advisory_xact_lock(hashtextextended('i3cm-tenant-settings:' || $1::uuid::text, 0))", &[&tenant]).await.map_err(db)?;
    if settings_id(sess.client(), tenant).await?.is_some() {
        return Ok(());
    }
    let v = from_columns(sess.client(), tenant).await?;
    let id = Uuid::new_v4();
    let mut w = CredWrite::at(tenant, Uuid::nil(), sess.txn);
    w.create_object(sess.client(), m, SETTINGS, id, v).await?;
    sess.kernel_wrote(&[id]);
    Ok(())
}

/// The values of a new settings object: the tenant's columns as they are.
async fn from_columns<C: GenericClient>(c: &C, tenant: Uuid) -> Result<Map<String, Value>> {
    let r = c
        .query_one(
            "SELECT time_zone, development, to_jsonb(development_since)#>>'{}', to_jsonb(search_configs) FROM tenant WHERE id=$1",
            &[&tenant],
        )
        .await
        .map_err(db)?;
    let tz: Option<String> = r.get(0);
    let since: Option<String> = r.get(2);
    let cfgs: Option<Value> = r.get(3);
    Ok(values([
        ("timeZone", tz.map(Value::String).unwrap_or(Value::Null)),
        ("development", Value::Bool(r.get(1))),
        (
            "developmentSince",
            since.map(Value::String).unwrap_or(Value::Null),
        ),
        ("searchConfigs", cfgs.unwrap_or(Value::Null)),
    ]))
}

/// The condition under which the derived columns of a tenant `t` differ from its settings `s`.
/// Development mode is one way: a settings object that says `false` never switches a development
/// tenant back (a restore of an earlier state, say).
const DIFFERS: &str = "(t.time_zone IS DISTINCT FROM s.time_zone OR (s.development AND NOT t.development) \
     OR (s.development AND t.development_since IS DISTINCT FROM s.development_since) OR t.search_configs IS DISTINCT FROM s.search_configs)";

/// The derived columns of `tenant` from its settings object, inside the caller's transaction,
/// which holds the tenant's row (the writers of the settings take it first too, so a value read
/// here is never older than the row it is written into).
async fn derive_columns<C: GenericClient>(c: &C, tenant: Uuid) -> Result<u64> {
    c.execute(
        &format!(
            "UPDATE tenant t SET time_zone=s.time_zone, development=(t.development OR s.development), \
             development_since=CASE WHEN s.development THEN s.development_since ELSE t.development_since END, search_configs=s.search_configs \
             FROM {CURRENT} s WHERE s.tenant_id=t.id AND t.id=$1 AND {DIFFERS}"
        ),
        &[&tenant],
    )
    .await
    .map_err(db)
}

/// The derived columns of every tenant whose columns differ from its settings object, each in a
/// transaction of its own that takes the tenant's row first; how many changed. A settings object
/// that says a development tenant is none is logged and left (one way).
async fn derive_all<C: GenericClient>(c: &C) -> Result<u64> {
    let tenants: Vec<Uuid> = c
        .query(&format!("SELECT t.id FROM tenant t JOIN {CURRENT} s ON s.tenant_id=t.id WHERE {DIFFERS} ORDER BY t.id"), &[])
        .await
        .map_err(db)?
        .iter()
        .map(|r| r.get(0))
        .collect();
    let mut n = 0;
    for tenant in tenants {
        c.batch_execute("BEGIN").await.map_err(db)?;
        let res = async {
            c.execute("SELECT 1 FROM tenant WHERE id=$1 FOR UPDATE", &[&tenant]).await.map_err(db)?;
            derive_columns(c, tenant).await
        }
        .await;
        match res {
            Ok(k) => {
                c.batch_execute("COMMIT").await.map_err(db)?;
                n += k;
            }
            Err(e) => {
                let _ = c.batch_execute("ROLLBACK").await;
                return Err(e);
            }
        }
    }
    let off: Vec<Uuid> = c
        .query(&format!("SELECT t.id FROM tenant t JOIN {CURRENT} s ON s.tenant_id=t.id WHERE t.development AND NOT s.development"), &[])
        .await
        .map_err(db)?
        .iter()
        .map(|r| r.get(0))
        .collect();
    for t in off {
        tracing::warn!(tenant = %t, "the settings object of a development tenant says it is none; development mode stays on (it is never switched off)");
    }
    Ok(n)
}

/// Change the settings of `tenant` with `w` (`changes`: attribute names and values), creating the
/// object from the tenant's columns where it has none; then the derived columns follow. A tenant
/// without the park room of `base` yet keeps its settings in the columns only (the caller writes
/// them): `false`.
pub(crate) async fn write<C: GenericClient>(
    c: &C,
    m: &Model,
    w: &mut CredWrite,
    tenant: Uuid,
    changes: Map<String, Value>,
) -> Result<bool> {
    if !have_table(c).await? || !has_park(c, tenant).await? {
        return Ok(false);
    }
    match settings_id(c, tenant).await? {
        Some(id) => w.set(c, m, SETTINGS, id, changes).await?,
        None => {
            let mut v = from_columns(c, tenant).await?;
            v.extend(changes);
            w.create_object(c, m, SETTINGS, Uuid::new_v4(), v).await?;
        }
    }
    c.execute("SELECT 1 FROM tenant WHERE id=$1 FOR UPDATE", &[&tenant]).await.map_err(db)?;
    derive_columns(c, tenant).await?;
    Ok(true)
}

/// [`write`] inside an open order of the tenant, under the order's transaction.
pub(crate) async fn write_in(
    sess: &mut Session,
    m: &Model,
    tenant: Uuid,
    by: Uuid,
    changes: Map<String, Value>,
) -> Result<bool> {
    if !have_table(sess.client()).await? || !has_park(sess.client(), tenant).await? {
        return Ok(false);
    }
    // the tenant's row first, as every writer of the settings and the derivation take it
    sess.client().execute("SELECT 1 FROM tenant WHERE id=$1 FOR UPDATE", &[&tenant]).await.map_err(db)?;
    let id = settings_id(sess.client(), tenant).await?;
    let ids: Vec<Uuid> = id.into_iter().collect();
    let txn = sess
        .kernel_lock(tenant, &ids, false)
        .await?
        .unwrap_or(sess.txn);
    let mut w = CredWrite::at(tenant, by, txn);
    let made = match id {
        Some(id) => {
            w.set(sess.client(), m, SETTINGS, id, changes).await?;
            id
        }
        None => {
            let mut v = from_columns(sess.client(), tenant).await?;
            v.extend(changes);
            let id = Uuid::new_v4();
            w.create_object(sess.client(), m, SETTINGS, id, v).await?;
            id
        }
    };
    sess.kernel_wrote(&[made]);
    derive_columns(sess.client(), tenant).await?;
    Ok(true)
}

impl crate::Store {
    /// Give every tenant with the park room of `base` its settings object (from its columns), each
    /// in a transaction of its own, then derive the columns of every tenant from its object (after
    /// a restore the objects decide). At every start and after a module sync; cheap when nothing
    /// is missing.
    pub(crate) async fn migrate_tenant_settings<C: GenericClient>(&self, c: &C) -> Result<()> {
        if !have_table(c).await? {
            return Ok(());
        }
        let tenants: Vec<Uuid> = c
            .query(
                &format!(
                    "SELECT t.id FROM tenant t WHERE EXISTS (SELECT 1 FROM module_room r WHERE r.tenant_id=t.id AND r.name='base:park') \
                     AND NOT EXISTS (SELECT 1 FROM {CURRENT} s WHERE s.tenant_id=t.id) ORDER BY t.id"
                ),
                &[],
            )
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect();
        for tenant in tenants {
            c.batch_execute("BEGIN").await.map_err(db)?;
            let res = async {
                // one mover per tenant (a start and module syncs in several containers)
                c.execute("SELECT pg_advisory_xact_lock(hashtextextended('i3cm-tenant-settings:' || $1::uuid::text, 0))", &[&tenant]).await.map_err(db)?;
                if settings_id(c, tenant).await?.is_some() {
                    return Ok(false);
                }
                let mut w = CredWrite::upgrade(tenant);
                let v = from_columns(c, tenant).await?;
                w.create_object(c, &self.model, SETTINGS, Uuid::new_v4(), v).await?;
                Ok::<_, i3cm_core::BaseError>(true)
            }
            .await;
            match res {
                Ok(made) => {
                    c.batch_execute("COMMIT").await.map_err(db)?;
                    if made {
                        tracing::info!(tenant = %tenant, "the settings of the tenant became an object");
                    }
                }
                Err(e) => {
                    let _ = c.batch_execute("ROLLBACK").await;
                    tracing::warn!(tenant = %tenant, error = %e, "the settings of the tenant could not become an object; its columns keep them");
                }
            }
        }
        let n = derive_all(c).await?;
        if n > 0 {
            tracing::warn!(
                tenants = n,
                "the settings columns of tenants did not match their settings objects and were derived again"
            );
        }
        Ok(())
    }

    /// [`Self::migrate_tenant_settings`] on a connection of its own (after a module sync).
    pub(crate) async fn migrate_tenant_settings_now(&self) -> Result<()> {
        let c = self.client().await?;
        self.migrate_tenant_settings(&**c).await
    }
}
