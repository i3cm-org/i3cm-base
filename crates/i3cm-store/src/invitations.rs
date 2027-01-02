//! Invitations and devices: people sign in through a one-time link, each device gets a token of
//! its own (kept by the browser as an HTTP-only cookie). No passwords.
//!
//! - An invitation carries a 256-bit secret; only its hash is stored. It is redeemed once,
//!   atomically, and expires (72 hours by default, at most 30 days).
//! - Anyone invites themselves (another device); only an administrator invites another account,
//!   and only a human one (a person account, not an agent, drone or module carrier).
//! - A device token lapses after 90 days without use and after one year at the latest.
//! - Revoking a device or token keeps a valid way in for at least one active administrator.

use crate::Store;
use crate::context::{Ctx, db};
use crate::credentials::{self as cr, CredWrite, HASH_INVITATION, INVITATION, INVITATIONS, TOKEN, TOKENS};
use crate::tenant::hash_token;
use base64::Engine;
use chrono::{DateTime, Duration, Utc};
use i3cm_core::{BaseError, ErrorKind, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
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

/// Whom an open invitation signs in ([`Store::peek_invitation`]).
#[derive(Debug, Clone)]
pub struct Peeked {
    pub account: Uuid,
    pub display_name: String,
    pub tenant: Uuid,
    pub tenant_name: String,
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
    BaseError::invalid(
        "invitation.not_human",
        "invitations are for active person accounts only; agents, drones and module carriers use tokens",
    )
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
        // a module's carrier acts only through the module's code
        if crate::credentials::is_carrier(c, tenant, account).await? {
            return Err(crate::credentials::carrier_refused(account));
        }
        if !self.model.set_is_a(set.keys(), "base:PersonAccount") || self.model.set_is_a(set.keys(), "base:AgentAccount") {
            return Err(not_human());
        }
        if !self.account_active(c, tenant, account).await? {
            return Err(BaseError::invalid(
                "invitation.inactive",
                "the account is deactivated or deleted; an invitation would not let it in",
            )
            .with("account", account.to_string()));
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
    pub async fn create_invitation(
        &self,
        ctx: &Ctx,
        account: Option<Uuid>,
        ttl_hours: Option<i64>,
        caller_expires: Option<DateTime<Utc>>,
    ) -> Result<InvitationIssued> {
        // a second line behind the route guard: a personal tool's token issues and ends nothing
        crate::credentials::refuse_personal_tool(ctx)?;
        if ctx.delegated.is_some() {
            // a second line behind the route guard: an agent a person invited makes no tokens or invitations
            return Err(BaseError::not_found("rights.denied", "not allowed or not found").with("reason", "delegated"));
        }
        let hours = check_invite_ttl(ttl_hours)?;
        let target = account.unwrap_or_else(|| ctx.me());
        if target != ctx.me() && !Self::may_grant_root(ctx) {
            return Err(BaseError::not_found("rights.denied", "not allowed or not found").with("art", "grant"));
        }
        let mut c = self.client().await?;
        self.invitable(&**c, ctx.tenant, target).await?;
        let cap = if target == ctx.me() { caller_expires } else { None };
        let tx = c.transaction().await.map_err(db)?;
        let issued = self.insert_invitation(&*tx, ctx.tenant, target, ctx.me(), hours, cap).await?;
        tx.commit().await.map_err(db)?;
        Ok(issued)
    }

    /// Invite an account without rights check (command line: the first link for the first
    /// administrator).
    pub async fn create_invitation_unchecked(&self, tenant: Uuid, account: Uuid, ttl_hours: Option<i64>) -> Result<InvitationIssued> {
        let hours = check_invite_ttl(ttl_hours)?;
        let mut c = self.client().await?;
        self.invitable(&**c, tenant, account).await?;
        let tx = c.transaction().await.map_err(db)?;
        let issued = self.insert_invitation(&*tx, tenant, account, account, hours, None).await?;
        tx.commit().await.map_err(db)?;
        Ok(issued)
    }

    /// Record an invitation inside the open transaction `c`.
    async fn insert_invitation<C: GenericClient>(
        &self,
        c: &C,
        tenant: Uuid,
        account: Uuid,
        by: Uuid,
        hours: i64,
        cap: Option<DateTime<Utc>>,
    ) -> Result<InvitationIssued> {
        let secret = new_secret()?;
        let mut expires_at = Utc::now() + Duration::hours(hours);
        if let Some(cap) = cap {
            expires_at = expires_at.min(cap);
        }
        let vals = cr::values([
            ("account", cr::id(account)),
            ("createdBy", cr::id(by)),
            ("expiresAt", cr::ts(expires_at)),
            ("deviceExpiresAt", cap.map(cr::ts).unwrap_or(Value::Null)),
        ]);
        let id = CredWrite::new(tenant, by).create(c, &self.model, INVITATION, &hash_token(&secret), vals).await?;
        Ok(InvitationIssued { id, account, secret, expires_at })
    }

    /// Invitations for the caller's account, or with the right to grant rights all of the tenant.
    /// Secrets are never returned.
    pub async fn invitations(&self, ctx: &Ctx) -> Result<Vec<InvitationInfo>> {
        let filter = if Self::may_grant_root(ctx) { None } else { Some(ctx.me()) };
        let c = self.client().await?;
        let rows = c
            .query(
                &format!(
                    "SELECT id, account, created_by, created_at, expires_at, used_at, revoked_at, expires_at <= now() FROM {INVITATIONS} i \
                     WHERE tenant_id=$1 AND ($2::uuid IS NULL OR account=$2) ORDER BY created_at DESC, id LIMIT 500"
                ),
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
        // a second line behind the route guard: a personal tool's token issues and ends nothing
        crate::credentials::refuse_personal_tool(ctx)?;
        let mut c = self.client().await?;
        let owner: Option<Uuid> = c
            .query_opt(&format!("SELECT account FROM {INVITATIONS} i WHERE tenant_id=$1 AND id=$2"), &[&ctx.tenant, &id])
            .await
            .map_err(db)?
            .map(|r| r.get(0));
        match owner {
            Some(a) if a == ctx.me() || Self::may_grant_root(ctx) => {
                let tx = c.transaction().await.map_err(db)?;
                let mut w = CredWrite::new(ctx.tenant, ctx.me());
                w.lock(&*tx, &[id]).await?;
                // only an open one: a used invitation stays used
                let open = tx
                    .query_opt(
                        &format!("SELECT 1 FROM {INVITATIONS} i WHERE tenant_id=$1 AND id=$2 AND used_at IS NULL AND revoked_at IS NULL"),
                        &[&ctx.tenant, &id],
                    )
                    .await
                    .map_err(db)?
                    .is_some();
                if open {
                    w.revoke_invitations(&*tx, &self.model, &[id]).await?;
                }
                tx.commit().await.map_err(db)?;
                Ok(())
            }
            _ => Err(BaseError::not_found("invitation.not_found", "not allowed or not found").with("id", id.to_string())),
        }
    }

    /// Whom an open device invitation signs in, without redeeming it: the account, a name to show
    /// (first and last name of its person, else its login) and the tenant. Any other secret
    /// (unknown, used, revoked, expired, of an agent, for an account that is deactivated, deleted
    /// or no person account, and a claim, which is not looked up) answers alike,
    /// `invitation.unknown`, with one statement either way. A tenant still syncing answers
    /// `tenant.syncing` as redeeming does; the device limit is left to redeeming.
    pub async fn peek_invitation(&self, secret: &str) -> Result<Peeked> {
        let hash = hash_token(secret.trim());
        let account = crate::schema::type_table(self.model.require_type("base:Account")?);
        let person_account = crate::schema::type_table(self.model.require_type("base:PersonAccount")?);
        let agent = crate::schema::type_table(self.model.require_type("base:AgentAccount")?);
        let person = crate::schema::type_table(self.model.require_type("base:Person")?);
        let c = self.client().await?;
        let row = c
            .query_opt(
                &format!(
                    "SELECT i.account, i.tenant_id, t.name, p.\"firstName\", p.\"lastName\", a.\"login\" \
                     FROM token_hash h JOIN {INVITATIONS} i ON i.tenant_id=h.tenant_id AND i.id=h.object_id AND i.hash=h.hash \
                     JOIN tenant t ON t.id=i.tenant_id \
                     JOIN {account} a ON a.tenant_id=i.tenant_id AND a.object_id=i.account AND a.valid_to IS NULL AND a.deleted_at IS NULL \
                       AND coalesce(a.\"deactivated\", false) = false \
                     JOIN {person_account} pa ON pa.tenant_id=i.tenant_id AND pa.object_id=i.account AND pa.valid_to IS NULL AND pa.deleted_at IS NULL \
                     JOIN object_state s ON s.tenant_id=i.tenant_id AND s.object_id=i.account AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                     LEFT JOIN {person} p ON p.tenant_id=i.tenant_id AND p.object_id=i.account AND p.valid_to IS NULL AND p.deleted_at IS NULL \
                     WHERE h.hash=$1 AND h.kind='invitation' AND i.used_at IS NULL AND i.revoked_at IS NULL \
                     AND i.expires_at > now() AND NOT i.claim AND i.kind='device' \
                     AND NOT EXISTS (SELECT 1 FROM {agent} x WHERE x.tenant_id=i.tenant_id AND x.object_id=i.account AND x.valid_to IS NULL AND x.deleted_at IS NULL)"
                ),
                &[&hash],
            )
            .await
            .map_err(db)?;
        let Some(r) = row.filter(|_| secret.trim().starts_with(INVITATION_PREFIX)) else {
            return Err(BaseError::not_found("invitation.unknown", "no open invitation with this secret"));
        };
        if !self.tenant_open_on(&**c, r.get(1)).await? {
            return Err(crate::sync_gate::syncing(r.get(1)));
        }
        let (first, last, login): (Option<String>, Option<String>, Option<String>) = (r.get(3), r.get(4), r.get(5));
        let name =
            [first, last].into_iter().flatten().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ");
        Ok(Peeked {
            account: r.get(0),
            display_name: if name.is_empty() { login.unwrap_or_default() } else { name },
            tenant: r.get(1),
            tenant_name: r.get(2),
        })
    }

    /// Redeem an invitation for a new device: exactly once, also under concurrent attempts.
    pub async fn redeem_invitation(&self, secret: &str, device_name: Option<&str>) -> Result<Redeemed> {
        let name = device_name.map(str::trim).filter(|n| !n.is_empty()).unwrap_or("device");
        if name.chars().count() > DEVICE_NAME_MAX {
            return Err(
                BaseError::invalid("device.bad_name", "a device name has at most 100 characters").with("max", DEVICE_NAME_MAX as i64)
            );
        }
        // the audit trail names a device by its name: no name that reads like a personal tool
        if crate::tenant::label_reserved(name) {
            return Err(BaseError::invalid("device.bad_name", "a device name does not start with `personal tool`").with("name", name));
        }
        let hash = hash_token(secret.trim());
        let mut c = self.client().await?;
        let tx = c.transaction().await.map_err(db)?;
        // the invitation the hash belongs to, locked: of two redemptions at once the second waits
        // and finds it used
        let found = cr::by_hash(&*tx, &hash).await?.filter(|(_, kind, _)| kind == HASH_INVITATION);
        let mut w = CredWrite::new(found.as_ref().map(|f| f.0).unwrap_or_default(), Uuid::nil());
        let row = match found {
            Some((tenant, _, id)) => {
                w.lock(&*tx, &[id]).await?;
                tx.query_opt(
                    &format!("SELECT id, tenant_id, account, device_expires_at, kind, created_by, token_days FROM {INVITATIONS} i WHERE tenant_id=$1 AND id=$2 AND used_at IS NULL AND revoked_at IS NULL AND expires_at > now()"),
                    &[&tenant, &id],
                )
                .await
                .map_err(db)?
            }
            None => None,
        };
        let Some(row) = row else {
            // an agent invitation counts the attempts after it was used (shown to its sponsor; its
            // object is locked above)
            let used_agent = match found {
                Some((tenant, _, id)) => tx
                    .query_opt(
                        &format!("SELECT 1 FROM {INVITATIONS} i WHERE tenant_id=$1 AND id=$2 AND kind='agent' AND used_at IS NOT NULL"),
                        &[&tenant, &id],
                    )
                    .await
                    .map_err(db)?
                    .map(|_| (tenant, id)),
                None => None,
            };
            if let Some((tenant, id)) = used_agent {
                tx.execute(
                    "INSERT INTO invitation_attempt (tenant_id, object_id, attempts) VALUES ($1,$2,1) ON CONFLICT (tenant_id, object_id) DO UPDATE SET attempts = invitation_attempt.attempts + 1",
                    &[&tenant, &id],
                )
                .await
                .map_err(db)?;
                tx.commit().await.map_err(db)?;
                return Err(BaseError::new(ErrorKind::Unauthenticated, "invitation.used", "this invitation was already redeemed"));
            }
            let why = tx
                .query_opt(&format!("SELECT used_at IS NOT NULL, revoked_at IS NOT NULL, expires_at <= now(), claim FROM token_hash h JOIN {INVITATIONS} i ON i.tenant_id=h.tenant_id AND i.id=h.object_id AND i.hash=h.hash WHERE h.hash=$1 AND h.kind='invitation'"), &[&hash])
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
            return self.redeem_agent(tx, w, invitation, tenant, account, sponsor, days).await;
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
                &format!("SELECT count(*) FROM {TOKENS} t WHERE tenant_id=$1 AND account=$2 AND kind='device' AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at > now())"),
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
        // the invitation is used, the device made, in one transaction (a failure above leaves the
        // invitation unused)
        let now = w.now(&*tx).await?;
        w.set(&*tx, &self.model, INVITATION, invitation, cr::values([("usedAt", cr::ts(now))])).await?;
        let vals = cr::values([
            ("account", cr::id(account)),
            ("kind", json!("device")),
            ("label", json!(name)),
            ("expiresAt", cr::ts(expires_at)),
        ]);
        let device = w.create(&*tx, &self.model, TOKEN, &hash_token(&token), vals).await?;
        w.set(&*tx, &self.model, INVITATION, invitation, cr::values([("device", cr::id(device))])).await?;
        let development: bool = tx.query_one("SELECT development FROM tenant WHERE id=$1", &[&tenant]).await.map_err(db)?.get(0);
        tx.commit().await.map_err(db)?;
        Ok(Redeemed { tenant, account, device, token, expires_at, development, agent: false })
    }

    /// The rest of redeeming an agent invitation (its object is locked in `tx` and open): the
    /// sponsor and the agent are still active and the agent's record names the sponsor, then the
    /// invitation is used and the agent gets a bearer token (`tokenDays`, default 90). A failure
    /// leaves the invitation unused.
    #[allow(clippy::too_many_arguments)]
    async fn redeem_agent(
        &self,
        tx: deadpool_postgres::Transaction<'_>,
        mut w: CredWrite,
        invitation: Uuid,
        tenant: Uuid,
        account: Uuid,
        sponsor: Uuid,
        days: Option<i32>,
    ) -> Result<Redeemed> {
        if !self.tenant_open_on(&*tx, tenant).await? {
            drop(tx);
            return Err(crate::sync_gate::syncing(tenant));
        }
        // the invitation (locked above), then the person, then the agent: the order revoking,
        // reactivating and deactivating the person take them in
        tx.execute("SELECT 1 FROM object WHERE tenant_id=$1 AND id=$2 FOR UPDATE", &[&tenant, &sponsor]).await.map_err(db)?;
        tx.execute("SELECT 1 FROM object WHERE tenant_id=$1 AND id=$2 FOR UPDATE", &[&tenant, &account]).await.map_err(db)?;
        let delegated = self.delegation_of(&*tx, tenant, account).await?;
        // an agent a person invited: its record names the person; an agent account of a module:
        // the person is still its sponsor
        let sponsored = match delegated {
            Some(d) => d.person == sponsor,
            None => {
                self.agent_origin(&*tx, tenant, account).await?.is_some() && self.sponsor_on(&*tx, tenant, account).await? == Some(sponsor)
            }
        };
        if !self.is_human(&*tx, tenant, sponsor).await? || !self.account_active(&*tx, tenant, account).await? || !sponsored {
            return Err(BaseError::new(
                ErrorKind::Unauthenticated,
                "invitation.inactive",
                "the person who invited this agent, or the agent account, is deactivated; the invitation does not let it in",
            ));
        }
        let days = days.map(i64::from).unwrap_or(crate::agents::TOKEN_DAYS_DEFAULT);
        let token = crate::tenant::new_token();
        let expires_at = Utc::now() + Duration::days(days);
        let label: Option<String> = tx
            .query_one(&format!("SELECT label FROM {INVITATIONS} i WHERE tenant_id=$1 AND id=$2"), &[&tenant, &invitation])
            .await
            .map_err(db)?
            .get(0);
        let now = w.now(&*tx).await?;
        w.set(&*tx, &self.model, INVITATION, invitation, cr::values([("usedAt", cr::ts(now))])).await?;
        let vals = cr::values([
            ("account", cr::id(account)),
            ("kind", json!("bearer")),
            ("label", json!(label.map(|l| format!("agent: {l}")))),
            ("expiresAt", cr::ts(expires_at)),
        ]);
        let id = w.create(&*tx, &self.model, TOKEN, &hash_token(&token), vals).await?;
        w.set(&*tx, &self.model, INVITATION, invitation, cr::values([("device", cr::id(id))])).await?;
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
                &format!("SELECT id, account, label, created_at, last_used, expires_at, revoked_at FROM {TOKENS} t WHERE tenant_id=$1 AND account=$2 AND kind='device' ORDER BY created_at, id"),
                &[&ctx.tenant, &who],
            )
            .await
            .map_err(db)?;
        Ok(rows
            .iter()
            .map(|r| DeviceInfo {
                id: r.get(0),
                account: r.get(1),
                name: r.get(2),
                created_at: r.get(3),
                last_used: r.get(4),
                expires_at: r.get(5),
                revoked_at: r.get(6),
            })
            .collect())
    }

    /// Revoke a token or device (`kind`: `Some("device")` for devices only): one's own, or any of
    /// the tenant with the right to grant rights. Refused with `tenant.last_admin` when it would
    /// leave no valid way in for an active administrator.
    pub async fn revoke_credential(&self, ctx: &Ctx, id: Uuid, kind: Option<&str>) -> Result<()> {
        // a personal tool's token revokes itself only
        if ctx.token != Some(id) {
            crate::credentials::refuse_personal_tool(ctx)?;
        }
        let (missing, what) = match kind {
            Some("device") => ("device.not_found", "device"),
            _ => ("token.not_found", "token"),
        };
        let mut c = self.client().await?;
        let tx = c.transaction().await.map_err(db)?;
        let owner: Option<Uuid> = tx
            .query_opt(
                &format!("SELECT account FROM {TOKENS} t WHERE tenant_id=$1 AND id=$2 AND ($3::text IS NULL OR kind=$3)"),
                &[&ctx.tenant, &id, &kind],
            )
            .await
            .map_err(db)?
            .map(|r| r.get(0));
        match owner {
            Some(a) if a == ctx.me() || Self::may_grant_root(ctx) => {}
            _ => return Err(BaseError::not_found(missing, "not allowed or not found").with("id", id.to_string()).with("kind", what)),
        }
        // the token first, as orders lock what they change, then the administrators
        let mut w = CredWrite::new(ctx.tenant, ctx.me());
        w.lock(&*tx, &[id]).await?;
        crate::admin::lock_admins(&*tx, ctx.tenant).await?;
        if !self.keeps_admin_access(&*tx, ctx.tenant, id).await? {
            return Err(crate::admin::last_admin_error());
        }
        w.revoke_tokens(&*tx, &self.model, &[id]).await?;
        tx.commit().await.map_err(db)?;
        Ok(())
    }

    /// Whether, without the token `id`, an active administrator (a person) keeps a valid token or
    /// device: not revoked, not expired, used within 90 days. A token that is no longer valid
    /// itself never blocks.
    pub(crate) async fn keeps_admin_access<C: GenericClient>(&self, c: &C, tenant: Uuid, id: Uuid) -> Result<bool> {
        const VALID: &str = crate::admin::VALID_TOKEN;
        let Some(row) = c
            .query_opt(&format!("SELECT account FROM {TOKENS} t WHERE tenant_id=$1 AND id=$2 AND {VALID}"), &[&tenant, &id])
            .await
            .map_err(db)?
        else {
            return Ok(true);
        };
        let account: Uuid = row.get(0);
        // a way in counts for a person who can administer everything: grant on all types at the
        // root room (not only memberships), a person account (no agent, drone or carrier)
        let admins = self.human_root_admins(c, tenant).await?;
        if !admins.contains(&account) {
            return Ok(true);
        }
        Ok(c.query_opt(
            &format!("SELECT 1 FROM {TOKENS} t WHERE tenant_id=$1 AND id<>$2 AND account = ANY($3) AND {VALID} LIMIT 1"),
            &[&tenant, &id, &admins],
        )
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
