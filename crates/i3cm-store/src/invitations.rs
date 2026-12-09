//! Invitations and devices: people sign in through a one-time link, each device gets a token of
//! its own (kept by the browser as an HTTP-only cookie). No passwords.
//!
//! - An invitation carries a 256-bit secret; only its hash is stored. It is redeemed once,
//!   atomically, and expires (72 hours by default, at most 30 days).
//! - Anyone invites themselves (another device); only an administrator invites another account,
//!   and only a human one (a person account, not an agent, drone or module carrier).
//! - A device token lapses after 90 days without use and after one year at the latest.
//! - Revoking a device or token keeps a valid way in for at least one active administrator.

use crate::context::{db, Ctx};
use crate::tenant::hash_token;
use crate::Store;
use base64::Engine;
use chrono::{DateTime, Duration, Utc};
use i3cm_core::{BaseError, ErrorKind, Result};
use serde::{Deserialize, Serialize};
use tokio_postgres::GenericClient;
use uuid::Uuid;

/// Default lifetime of an invitation in hours.
pub const INVITE_TTL_HOURS: i64 = 72;
/// Longest lifetime of an invitation in hours (30 days).
pub const INVITE_TTL_MAX_HOURS: i64 = 720;
/// Devices per account (not revoked, not expired).
pub const DEVICES_MAX: i64 = 20;
/// Longest lifetime of a device token in days.
pub const DEVICE_TTL_DAYS: i64 = 365;
/// The beginning of every invitation secret (a claim begins with `clm_`).
pub const INVITATION_PREFIX: &str = "inv_";
/// Longest device name.
pub const DEVICE_NAME_MAX: usize = 100;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InvitationIssued {
    pub id: Uuid,
    pub account: Uuid,
    /// The secret, shown once; the link carries it in the fragment (`#invite=<secret>`).
    pub secret: String,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InvitationInfo {
    pub id: Uuid,
    pub account: Uuid,
    pub created_by: Uuid,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub used_at: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
    /// `open`, `used`, `revoked` or `expired`.
    pub state: String,
}

/// A redeemed invitation: the new device and its token (the token goes into the cookie only).
#[derive(Debug, Clone)]
pub struct Redeemed {
    pub tenant: Uuid,
    pub account: Uuid,
    pub device: Uuid,
    pub token: String,
    pub expires_at: DateTime<Utc>,
    /// The tenant is a development tenant (the cookie may go without `Secure` on a plain-HTTP
    /// development instance).
    pub development: bool,
    /// An invitation of an agent: the token is a bearer token for the agent account, answered in
    /// the body and never put in a cookie.
    pub agent: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceInfo {
    pub id: Uuid,
    pub account: Uuid,
    pub name: Option<String>,
    pub created_at: DateTime<Utc>,
    pub last_used: Option<DateTime<Utc>>,
    pub expires_at: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
}

/// A 256-bit secret from the operating system's random source, base64url without padding.
fn new_secret() -> Result<String> {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).map_err(|e| BaseError::internal(format!("random source unavailable: {e}")))?;
    Ok(format!("{INVITATION_PREFIX}{}", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)))
}

fn check_invite_ttl(hours: Option<i64>) -> Result<i64> {
    let h = hours.unwrap_or(INVITE_TTL_HOURS);
    if !(1..=INVITE_TTL_MAX_HOURS).contains(&h) {
        return Err(BaseError::invalid("invitation.bad_ttl", "the lifetime of an invitation is 1 to 720 hours").with("ttl", h));
    }
    Ok(h)
}

fn not_human() -> BaseError {
    BaseError::invalid("invitation.not_human", "invitations are for active person accounts only; agents, drones and module carriers use tokens")
}

fn state_of(used: bool, revoked: bool, expired: bool) -> &'static str {
    if used {
        "used"
    } else if revoked {
        "revoked"
    } else if expired {
        "expired"
    } else {
        "open"
    }
}

impl Store {
    /// Whether an account may be invited: it exists (`object.not_found`), is a person account
    /// (`invitation.not_human`) and is active (`invitation.inactive`).
    async fn invitable<C: GenericClient>(&self, c: &C, tenant: Uuid, account: Uuid) -> Result<()> {
        let set = crate::read::types_of(c, tenant, account, None).await?;
        if set.is_empty() {
            return Err(BaseError::not_found("object.not_found", "no such object").with("id", account.to_string()));
        }
        if !self.model.set_is_a(set.keys(), "base:PersonAccount") || self.model.set_is_a(set.keys(), "base:AgentAccount") {
            return Err(not_human());
        }
        if !self.account_active(c, tenant, account).await? {
            return Err(BaseError::invalid("invitation.inactive", "the account is deactivated or deleted; an invitation would not let it in").with("account", account.to_string()));
        }
        Ok(())
    }

    /// Whether an account is an active person account (not an agent or drone account).
    pub(crate) async fn is_human<C: GenericClient>(&self, c: &C, tenant: Uuid, account: Uuid) -> Result<bool> {
        if !self.account_active(c, tenant, account).await? {
            return Ok(false);
        }
        let set = crate::read::types_of(c, tenant, account, None).await?;
        Ok(self.model.set_is_a(set.keys(), "base:PersonAccount") && !self.model.set_is_a(set.keys(), "base:AgentAccount"))
    }

    /// Invite an account (default: the caller, for another device). Another account needs the
    /// right to grant rights at the root room. A self-invitation never outlives the credential it
    /// was made with (`caller_expires`): neither the invitation nor the device it yields, as a
    /// token issued for oneself never outlives the token of the request.
    pub async fn create_invitation(&self, ctx: &Ctx, account: Option<Uuid>, ttl_hours: Option<i64>, caller_expires: Option<DateTime<Utc>>) -> Result<InvitationIssued> {
        if ctx.delegated.is_some() {
            // a second line behind the route guard: an agent a person invited makes no tokens or invitations
            return Err(BaseError::not_found("rights.denied", "not allowed or not found").with("reason", "delegated"));
        }
        let hours = check_invite_ttl(ttl_hours)?;
        let target = account.unwrap_or_else(|| ctx.me());
        if target != ctx.me() && !Self::may_grant_root(ctx) {
            return Err(BaseError::not_found("rights.denied", "not allowed or not found").with("art", "grant"));
        }
        let c = self.client().await?;
        self.invitable(&**c, ctx.tenant, target).await?;
        let cap = if target == ctx.me() { caller_expires } else { None };
        self.insert_invitation(&**c, ctx.tenant, target, ctx.me(), hours, cap).await
    }

    /// Invite an account without rights check (command line: the first link for the first
    /// administrator).
    pub async fn create_invitation_unchecked(&self, tenant: Uuid, account: Uuid, ttl_hours: Option<i64>) -> Result<InvitationIssued> {
        let hours = check_invite_ttl(ttl_hours)?;
        let c = self.client().await?;
        self.invitable(&**c, tenant, account).await?;
        self.insert_invitation(&**c, tenant, account, account, hours, None).await
    }

    async fn insert_invitation<C: GenericClient>(&self, c: &C, tenant: Uuid, account: Uuid, by: Uuid, hours: i64, cap: Option<DateTime<Utc>>) -> Result<InvitationIssued> {
        let secret = new_secret()?;
        let mut expires_at = Utc::now() + Duration::hours(hours);
        if let Some(cap) = cap {
            expires_at = expires_at.min(cap);
        }
        let id: Uuid = c
            .query_one(
                "INSERT INTO invitation (tenant_id, account, hash, created_by, expires_at, device_expires_at) VALUES ($1,$2,$3,$4,$5,$6) RETURNING id",
                &[&tenant, &account, &hash_token(&secret), &by, &expires_at, &cap],
            )
            .await
            .map_err(db)?
            .get(0);
        Ok(InvitationIssued { id, account, secret, expires_at })
    }

    /// Invitations for the caller's account, or with the right to grant rights all of the tenant.
    /// Secrets are never returned.
    pub async fn invitations(&self, ctx: &Ctx) -> Result<Vec<InvitationInfo>> {
        let filter = if Self::may_grant_root(ctx) { None } else { Some(ctx.me()) };
        let c = self.client().await?;
        let rows = c
            .query(
                "SELECT id, account, created_by, created_at, expires_at, used_at, revoked_at, expires_at <= now() FROM invitation \
                 WHERE tenant_id=$1 AND ($2::uuid IS NULL OR account=$2) ORDER BY created_at DESC, id LIMIT 500",
                &[&ctx.tenant, &filter],
            )
            .await
            .map_err(db)?;
        Ok(rows
            .iter()
            .map(|r| {
                let (used, revoked): (Option<DateTime<Utc>>, Option<DateTime<Utc>>) = (r.get(5), r.get(6));
                InvitationInfo {
                    id: r.get(0),
                    account: r.get(1),
                    created_by: r.get(2),
                    created_at: r.get(3),
                    expires_at: r.get(4),
                    state: state_of(used.is_some(), revoked.is_some(), r.get(7)).to_string(),
                    used_at: used,
                    revoked_at: revoked,
                }
            })
            .collect())
    }

    /// Revoke an open invitation: one for the caller's account, or any with the right to grant rights.
    pub async fn revoke_invitation(&self, ctx: &Ctx, id: Uuid) -> Result<()> {
        let c = self.client().await?;
        let owner: Option<Uuid> = c.query_opt("SELECT account FROM invitation WHERE tenant_id=$1 AND id=$2", &[&ctx.tenant, &id]).await.map_err(db)?.map(|r| r.get(0));
        match owner {
            Some(a) if a == ctx.me() || Self::may_grant_root(ctx) => {
                c.execute("UPDATE invitation SET revoked_at=now() WHERE id=$1 AND used_at IS NULL AND revoked_at IS NULL", &[&id]).await.map_err(db)?;
                Ok(())
            }
            _ => Err(BaseError::not_found("invitation.not_found", "not allowed or not found").with("id", id.to_string())),
        }
    }

    /// Redeem an invitation for a new device: exactly once, also under concurrent attempts.
    pub async fn redeem_invitation(&self, secret: &str, device_name: Option<&str>) -> Result<Redeemed> {
        let name = device_name.map(str::trim).filter(|n| !n.is_empty()).unwrap_or("device");
        if name.chars().count() > DEVICE_NAME_MAX {
            return Err(BaseError::invalid("device.bad_name", "a device name has at most 100 characters").with("max", DEVICE_NAME_MAX as i64));
        }
        let hash = hash_token(secret.trim());
        let mut c = self.client().await?;
        let tx = c.transaction().await.map_err(db)?;
        let row = tx
            .query_opt(
                "UPDATE invitation SET used_at=now() WHERE hash=$1 AND used_at IS NULL AND revoked_at IS NULL AND expires_at > now() RETURNING id, tenant_id, account, device_expires_at, kind, created_by, token_days",
                &[&hash],
            )
            .await
            .map_err(db)?;
        let Some(row) = row else {
            // an agent invitation counts the attempts after it was used (shown to its sponsor)
            let counted = tx
                .execute("UPDATE invitation SET attempts_after_use = attempts_after_use + 1 WHERE hash=$1 AND kind='agent' AND used_at IS NOT NULL", &[&hash])
                .await
                .map_err(db)?;
            if counted > 0 {
                tx.commit().await.map_err(db)?;
                return Err(BaseError::new(ErrorKind::Unauthenticated, "invitation.used", "this invitation was already redeemed"));
            }
            let why = tx
                .query_opt("SELECT used_at IS NOT NULL, revoked_at IS NOT NULL, expires_at <= now(), claim FROM invitation WHERE hash=$1", &[&hash])
                .await
                .map_err(db)?;
            // a claim (a secret of `i3cm claim new`, or anything that is no invitation secret)
            // fails alike, whatever the reason
            if !secret.trim().starts_with(INVITATION_PREFIX) || why.as_ref().is_some_and(|r| r.get::<_, bool>(3)) {
                return Err(crate::operator::claim_invalid());
            }
            let unauth = |id: &str, d: &str| BaseError::new(ErrorKind::Unauthenticated, id, d);
            return Err(match why.map(|r| state_of(r.get(0), r.get(1), r.get(2))) {
                Some("used") => unauth("invitation.used", "this invitation was already redeemed"),
                Some("revoked") => unauth("invitation.revoked", "this invitation was revoked"),
                Some("expired") => unauth("invitation.expired", "this invitation has expired"),
                _ => unauth("invitation.unknown", "unknown invitation"),
            });
        };
        let (invitation, tenant, account): (Uuid, Uuid, Uuid) = (row.get(0), row.get(1), row.get(2));
        if row.get::<_, String>(4) == "agent" {
            let (sponsor, days): (Uuid, Option<i32>) = (row.get(5), row.get(6));
            return self.redeem_agent(tx, invitation, tenant, account, sponsor, days).await;
        }
        // a tenant still syncing creates no device yet (the invitation stays unused)
        if !self.tenant_open_on(&*tx, tenant).await? {
            drop(tx);
            return Err(crate::sync_gate::syncing(tenant));
        }
        let cap: Option<DateTime<Utc>> = row.get(3);
        // one redemption per account at a time: the device limit holds under concurrent attempts
        tx.execute("SELECT 1 FROM object WHERE tenant_id=$1 AND id=$2 FOR UPDATE", &[&tenant, &account]).await.map_err(db)?;
        if !self.is_human(&*tx, tenant, account).await? {
            return Err(not_human());
        }
        let devices: i64 = tx
            .query_one(
                "SELECT count(*) FROM token WHERE tenant_id=$1 AND account=$2 AND kind='device' AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at > now())",
                &[&tenant, &account],
            )
            .await
            .map_err(db)?
            .get(0);
        if devices >= DEVICES_MAX {
            return Err(BaseError::conflict("device.too_many", "this account has the most devices allowed").with("max", DEVICES_MAX));
        }
        let token = crate::tenant::new_token();
        let mut expires_at = Utc::now() + Duration::days(DEVICE_TTL_DAYS);
        if let Some(cap) = cap {
            expires_at = expires_at.min(cap);
        }
        let device: Uuid = tx
            .query_one(
                "INSERT INTO token (hash, tenant_id, account, label, expires_at, kind) VALUES ($1,$2,$3,$4,$5,'device') RETURNING id",
                &[&hash_token(&token), &tenant, &account, &name, &expires_at],
            )
            .await
            .map_err(db)?
            .get(0);
        tx.execute("UPDATE invitation SET device=$2 WHERE id=$1", &[&invitation, &device]).await.map_err(db)?;
        let development: bool = tx.query_one("SELECT development FROM tenant WHERE id=$1", &[&tenant]).await.map_err(db)?.get(0);
        tx.commit().await.map_err(db)?;
        Ok(Redeemed { tenant, account, device, token, expires_at, development, agent: false })
    }

    /// The rest of redeeming an agent invitation (its row is marked used in `tx`): the sponsor and
    /// the agent are still active and the agent's record names the sponsor, then a bearer token for
    /// the agent (`tokenDays`, default 90). A failure leaves the invitation unused.
    async fn redeem_agent(&self, tx: deadpool_postgres::Transaction<'_>, invitation: Uuid, tenant: Uuid, account: Uuid, sponsor: Uuid, days: Option<i32>) -> Result<Redeemed> {
        if !self.tenant_open_on(&*tx, tenant).await? {
            drop(tx);
            return Err(crate::sync_gate::syncing(tenant));
        }
        // the invitation row (taken above), then the person, then the agent: the order revoking,
        // reactivating and deactivating the person take them in
        tx.execute("SELECT 1 FROM object WHERE tenant_id=$1 AND id=$2 FOR UPDATE", &[&tenant, &sponsor]).await.map_err(db)?;
        tx.execute("SELECT 1 FROM object WHERE tenant_id=$1 AND id=$2 FOR UPDATE", &[&tenant, &account]).await.map_err(db)?;
        let delegated = self.delegation_of(&*tx, tenant, account).await?;
        // an agent a person invited: its record names the person; an agent account of a module:
        // the person is still its sponsor
        let sponsored = match delegated {
            Some(d) => d.person == sponsor,
            None => {
                self.agent_origin(&*tx, tenant, account).await?.is_some()
                    && self.sponsor_on(&*tx, tenant, account).await? == Some(sponsor)
            }
        };
        if !self.is_human(&*tx, tenant, sponsor).await? || !self.account_active(&*tx, tenant, account).await? || !sponsored {
            return Err(BaseError::new(ErrorKind::Unauthenticated, "invitation.inactive", "the person who invited this agent, or the agent account, is deactivated; the invitation does not let it in"));
        }
        let days = days.map(i64::from).unwrap_or(crate::agents::TOKEN_DAYS_DEFAULT);
        let token = crate::tenant::new_token();
        let expires_at = Utc::now() + Duration::days(days);
        let label: Option<String> = tx.query_one("SELECT label FROM invitation WHERE id=$1", &[&invitation]).await.map_err(db)?.get(0);
        let id: Uuid = tx
            .query_one(
                "INSERT INTO token (hash, tenant_id, account, label, expires_at, kind) VALUES ($1,$2,$3,$4,$5,'bearer') RETURNING id",
                &[&hash_token(&token), &tenant, &account, &label.map(|l| format!("agent: {l}")), &expires_at],
            )
            .await
            .map_err(db)?
            .get(0);
        tx.execute("UPDATE invitation SET device=$2 WHERE id=$1", &[&invitation, &id]).await.map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(Redeemed { tenant, account, device: id, token, expires_at, development: false, agent: true })
    }

    /// Devices of the caller; with the right to grant rights those of another account.
    pub async fn devices(&self, ctx: &Ctx, account: Option<Uuid>) -> Result<Vec<DeviceInfo>> {
        let who = match account {
            Some(a) if a != ctx.me() => {
                if !Self::may_grant_root(ctx) {
                    return Err(BaseError::not_found("rights.denied", "not allowed or not found").with("art", "grant"));
                }
                a
            }
            _ => ctx.me(),
        };
        let c = self.client().await?;
        let rows = c
            .query(
                "SELECT id, account, label, created_at, last_used, expires_at, revoked_at FROM token WHERE tenant_id=$1 AND account=$2 AND kind='device' ORDER BY created_at, id",
                &[&ctx.tenant, &who],
            )
            .await
            .map_err(db)?;
        Ok(rows
            .iter()
            .map(|r| DeviceInfo { id: r.get(0), account: r.get(1), name: r.get(2), created_at: r.get(3), last_used: r.get(4), expires_at: r.get(5), revoked_at: r.get(6) })
            .collect())
    }

    /// Revoke a token or device (`kind`: `Some("device")` for devices only): one's own, or any of
    /// the tenant with the right to grant rights. Refused with `tenant.last_admin` when it would
    /// leave no valid way in for an active administrator.
    pub async fn revoke_credential(&self, ctx: &Ctx, id: Uuid, kind: Option<&str>) -> Result<()> {
        let (missing, what) = match kind {
            Some("device") => ("device.not_found", "device"),
            _ => ("token.not_found", "token"),
        };
        let mut c = self.client().await?;
        let tx = c.transaction().await.map_err(db)?;
        let owner: Option<Uuid> = tx
            .query_opt("SELECT account FROM token WHERE tenant_id=$1 AND id=$2 AND ($3::text IS NULL OR kind=$3)", &[&ctx.tenant, &id, &kind])
            .await
            .map_err(db)?
            .map(|r| r.get(0));
        match owner {
            Some(a) if a == ctx.me() || Self::may_grant_root(ctx) => {}
            _ => return Err(BaseError::not_found(missing, "not allowed or not found").with("id", id.to_string()).with("kind", what)),
        }
        crate::admin::lock_admins(&*tx, ctx.tenant).await?;
        if !self.keeps_admin_access(&*tx, ctx.tenant, id).await? {
            return Err(crate::admin::last_admin_error());
        }
        tx.execute("UPDATE token SET revoked_at=now() WHERE id=$1 AND revoked_at IS NULL", &[&id]).await.map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(())
    }

    /// Whether, without the token `id`, an active administrator (a person) keeps a valid token or
    /// device: not revoked, not expired, used within 90 days. A token that is no longer valid
    /// itself never blocks.
    pub(crate) async fn keeps_admin_access<C: GenericClient>(&self, c: &C, tenant: Uuid, id: Uuid) -> Result<bool> {
        const VALID: &str = crate::admin::VALID_TOKEN;
        let Some(row) = c.query_opt(&format!("SELECT account FROM token WHERE tenant_id=$1 AND id=$2 AND {VALID}"), &[&tenant, &id]).await.map_err(db)? else {
            return Ok(true);
        };
        let account: Uuid = row.get(0);
        // a way in counts for a person who can administer everything: grant on all types at the
        // root room (not only memberships), a person account (no agent, drone or carrier)
        let admins = self.human_root_admins(c, tenant).await?;
        if !admins.contains(&account) {
            return Ok(true);
        }
        Ok(c
            .query_opt(&format!("SELECT 1 FROM token WHERE tenant_id=$1 AND id<>$2 AND account = ANY($3) AND {VALID} LIMIT 1"), &[&tenant, &id, &admins])
            .await
            .map_err(db)?
            .is_some())
    }
}

impl Store {
    /// Whether a tenant is a development tenant.
    pub async fn tenant_is_development(&self, tenant: Uuid) -> Result<bool> {
        let c = self.client().await?;
        Ok(c.query_opt("SELECT development FROM tenant WHERE id=$1", &[&tenant]).await.map_err(db)?.is_some_and(|r| r.get(0)))
    }
}
