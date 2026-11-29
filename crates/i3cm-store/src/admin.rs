//! Protection of the last administrator: no order may leave a tenant without an active account
//! that can grant rights at the root room.

use crate::context::db;
use crate::order::GROUP_MEMBERSHIP;
use crate::schema::{ref_table, type_table};
use crate::Store;
use i3cm_core::catalog::{Art, ANY};
use i3cm_core::{BaseError, Result};
use tokio_postgres::GenericClient;
use uuid::Uuid;

/// A token or device that still lets its account in.
pub(crate) const VALID_TOKEN: &str = "revoked_at IS NULL AND (expires_at IS NULL OR expires_at > now()) AND coalesce(last_used, created_at) >= now() - interval '90 days'";

/// The error for an order that would remove the last administrator.
pub fn last_admin_error() -> BaseError {
    BaseError::conflict(
        "tenant.last_admin",
        "this would leave the tenant without an administrator; first give another active account the right to grant \
         rights (for example by adding it to the group \"admins\"), then repeat the request",
    )
}

/// Serialize changes that could remove an administrator in one tenant, so that two concurrent
/// orders cannot each remove a different last-but-one administrator (held until commit).
pub(crate) async fn lock_admins<C: GenericClient>(c: &C, tenant: Uuid) -> Result<()> {
    c.execute("SELECT pg_advisory_xact_lock(hashtextextended('i3cm-admins:' || ($1::uuid)::text, 0))", &[&tenant]).await.map_err(db)?;
    Ok(())
}

impl Store {
    /// Whether the tenant has an administrator who can still get in, in the state visible to `c`
    /// (inside an open transaction: the state including its own writes): an active person account
    /// (not deleted, not deactivated, no agent or drone) that may grant rights on all types at
    /// the root room and holds a valid token or device (not revoked, not expired, used within 90
    /// days). The same measure as for revoking a token or device, so deactivating or demoting an
    /// administrator is refused when the remaining ones have no way in.
    pub(crate) async fn has_admin<C: GenericClient>(&self, c: &C, tenant: Uuid) -> Result<bool> {
        let admins = self.human_root_admins(c, tenant).await?;
        if admins.is_empty() {
            return Ok(false);
        }
        Ok(c.query_opt(&format!("SELECT 1 FROM token WHERE tenant_id=$1 AND account = ANY($2) AND {VALID_TOKEN} LIMIT 1"), &[&tenant, &admins]).await.map_err(db)?.is_some())
    }

    /// The active person accounts (no agent or drone) that may grant rights on all types at the
    /// root room: the administrators the last-administrator rule counts. One context per candidate.
    pub(crate) async fn human_root_admins<C: GenericClient>(&self, c: &C, tenant: Uuid) -> Result<Vec<Uuid>> {
        let mut out = Vec::new();
        for account in self.admin_candidates(c, tenant).await? {
            let ctx = self.load_ctx(c, tenant, account).await?;
            if !ctx.subject.may(Art::Grant, ANY, &[ctx.rooms.root]) {
                continue;
            }
            let set = crate::read::types_of(c, tenant, account, None).await?;
            if self.model.set_is_a(set.keys(), "base:PersonAccount") && !self.model.set_is_a(set.keys(), "base:AgentAccount") {
                out.push(account);
            }
        }
        Ok(out)
    }

    /// The active accounts that may grant rights at the root room (all of them, or only the
    /// first one found with `first`).
    pub(crate) async fn admins_of<C: GenericClient>(&self, c: &C, tenant: Uuid, first: bool) -> Result<Vec<Uuid>> {
        let mut out = Vec::new();
        for account in self.admin_candidates(c, tenant).await? {
            let ctx = self.load_ctx(c, tenant, account).await?;
            let root = [ctx.rooms.root];
            if ctx.subject.may(Art::Grant, ANY, &root) || ctx.subject.may(Art::Grant, GROUP_MEMBERSHIP, &root) {
                out.push(account);
                if first {
                    break;
                }
            }
        }
        Ok(out)
    }

    /// Active accounts holding, directly or through groups, a profile that is a guardian or grants
    /// (itself or through includes); their effective rights decide.
    async fn admin_candidates<C: GenericClient>(&self, c: &C, tenant: Uuid) -> Result<Vec<Uuid>> {
        let m = &self.model;
        let acc = type_table(m.require_type("base:Account")?);
        let member = ref_table(m.ref_def("base:GroupMembership.member").ok_or_else(|| BaseError::internal("catalog lacks base:GroupMembership"))?);
        let group = ref_table(m.ref_def("base:GroupMembership.group").ok_or_else(|| BaseError::internal("catalog lacks base:GroupMembership"))?);
        // candidates: active accounts holding, directly or through groups, a profile that is a
        // guardian or grants (itself or through includes); their effective rights decide below
        let sql = format!(
            "WITH RECURSIVE p(name) AS (SELECT name FROM profile WHERE tenant_id=$1 AND guardian UNION \
             SELECT profile FROM profile_right WHERE tenant_id=$1 AND sign='+' AND 'grant' = ANY(arts) UNION \
             SELECT i.profile FROM profile_include i JOIN p ON i.includes=p.name WHERE i.tenant_id=$1), \
             c(id) AS (SELECT carrier FROM assignment WHERE tenant_id=$1 AND valid_to IS NULL AND profile IN (SELECT name FROM p) UNION \
             SELECT mm.b_id FROM c JOIN {group} g ON g.tenant_id=$1 AND g.b_id=c.id AND g.valid_to IS NULL \
             JOIN {member} mm ON mm.tenant_id=$1 AND mm.a_id=g.a_id AND mm.valid_to IS NULL \
             JOIN object_state s ON s.tenant_id=$1 AND s.object_id=g.a_id AND s.valid_to IS NULL AND s.deleted_at IS NULL) \
             SELECT DISTINCT a.object_id FROM c JOIN {acc} a ON a.tenant_id=$1 AND a.object_id=c.id AND a.valid_to IS NULL AND a.deleted_at IS NULL \
             AND coalesce(a.\"deactivated\", false) = false \
             JOIN object_state s ON s.tenant_id=$1 AND s.object_id=a.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL"
        );
        Ok(c.query(&sql, &[&tenant]).await.map_err(db)?.iter().map(|r| r.get(0)).collect())
    }
}
