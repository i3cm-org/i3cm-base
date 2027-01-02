//! Tenant bootstrap and tokens.

use crate::context::{Ctx, db};
use crate::order::{Op, Order};
use crate::schema::type_table;
use crate::{Auth, Store};
use chrono::{DateTime, Duration, Utc};
use i3cm_core::catalog::{Model, Sign};
use i3cm_core::rights::Subject;
use i3cm_core::{BaseError, ErrorKind, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

pub fn hash_token(token: &str) -> String {
    hex::encode(<sha2::Sha256 as sha2::Digest>::digest(token.as_bytes()))
}

pub(crate) fn new_token() -> String {
    format!("bt_{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TenantInit {
    pub tenant: Uuid,
    pub root_room: Uuid,
    pub admin_account: Uuid,
    pub admin_group: Uuid,
    pub token: String,
    /// The id of `token` (to revoke it with `DELETE /v1/tokens/{id}`); nil while there is none.
    #[serde(skip_serializing_if = "Uuid::is_nil", default)]
    pub token_id: Uuid,
    /// Problems that did not stop the creation (e.g. a module sync to be repeated at server start).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

fn attrs(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

impl Store {
    /// Create a tenant: root room, module rooms, profiles from the catalog, group "admins" with the
    /// guardian profile and an admin person with login and token.
    pub async fn init_tenant(&self, name: &str, admin_login: &str) -> Result<TenantInit> {
        self.init_tenant_with(name, admin_login, false).await
    }

    /// Like `init_tenant`; `development` marks a development tenant (studio). Whether
    /// the instance allows development tenants is the operator's decision, checked by the caller.
    pub async fn init_tenant_with(&self, name: &str, admin_login: &str, development: bool) -> Result<TenantInit> {
        self.init_tenant_zoned(name, admin_login, development, None).await
    }

    /// Like `init_tenant_with`, with the tenant's time zone set at creation (an IANA name; `None`:
    /// the server's `I3CM_TIMEZONE`). An unknown name is `tenant.bad_time_zone` and nothing is created.
    pub async fn init_tenant_zoned(&self, name: &str, admin_login: &str, development: bool, time_zone: Option<&str>) -> Result<TenantInit> {
        let made = self.setup_tenant(name, admin_login, development, time_zone, false).await?;
        self.with_start_token_or_undo(name, made, None).await
    }

    /// Create a tenant from the command line (`init-tenant`): an ordinary or development tenant,
    /// or with `operator` the operator tenant; the start token carries `label` (default
    /// `command line`). A tenant of that name existing already answers `tenant.exists` and nothing
    /// changes.
    pub async fn init_tenant_cli(
        &self,
        name: &str,
        admin_login: &str,
        development: bool,
        operator: bool,
        time_zone: Option<&str>,
        label: Option<&str>,
    ) -> Result<TenantInit> {
        let label = check_plain_label(label)?;
        let made = self.setup_tenant(name, admin_login, development && !operator, time_zone, operator).await?;
        self.with_start_token_or_undo(name, made, label.as_deref()).await
    }

    /// Create the operator tenant of the instance (`init-tenant --operator`): a tenant like any
    /// other whose first person holds `base:admin` (through the group "admins") and
    /// `base:operator`. A second one is `operator.exists`.
    pub async fn init_operator_tenant(&self, name: &str, admin_login: &str, time_zone: Option<&str>) -> Result<TenantInit> {
        let made = self.setup_tenant(name, admin_login, false, time_zone, true).await?;
        self.with_start_token_or_undo(name, made, None).await
    }

    /// The first token of a new tenant: a start key, valid for one day. Without it nobody gets in:
    /// when it cannot be issued, the tenant is removed again.
    async fn with_start_token_or_undo(&self, name: &str, mut made: TenantInit, label: Option<&str>) -> Result<TenantInit> {
        match self.create_token_labeled(made.tenant, made.admin_account, Some(INIT_TOKEN_TTL_DAYS), label).await {
            Ok(t) => {
                made.token = t.token;
                made.token_id = t.id;
                Ok(made)
            }
            Err(e) => {
                self.undo_tenant(name).await;
                Err(e)
            }
        }
    }

    /// Create a tenant without any token (`token` stays empty): root room, module rooms and
    /// profiles, the group "admins" with the guardian profile and the first person in it; in the
    /// operator tenant that person also holds `base:operator`.
    pub(crate) async fn setup_tenant(
        &self,
        name: &str,
        admin_login: &str,
        development: bool,
        time_zone: Option<&str>,
        operator: bool,
    ) -> Result<TenantInit> {
        let time_zone = time_zone.map(str::trim).filter(|z| !z.is_empty());
        if let Some(z) = time_zone {
            self.check_zone_known(z).await?;
        }
        let tenant = Uuid::new_v4();
        let root = Uuid::new_v4();
        {
            let mut c = self.client().await?;
            let tx = c.transaction().await.map_err(db)?;
            tx.execute(
                "INSERT INTO tenant (id, name, root_room, development, time_zone, operator, development_since) VALUES ($1,$2,$3,$4,$5,$6, CASE WHEN $4 THEN now() END)",
                &[&tenant, &name, &root, &development, &time_zone, &operator],
            )
            .await
            .map_err(|e| match e.as_db_error().map(|d| (d.code().code().to_string(), d.constraint().map(str::to_string))) {
                Some((code, Some(c))) if code == "23505" && c == "tenant_one_operator" => crate::operator::exists_error(),
                Some((code, _)) if code == "23505" => BaseError::conflict("tenant.exists", "tenant name already used").with("name", name),
                _ => db(e),
            })?;
            let (txn, seq) = crate::session::clock(&*tx, tenant).await?;
            tx.execute("INSERT INTO txn (tenant_id, id, seq) VALUES ($1,$2,$3)", &[&tenant, &txn, &seq]).await.map_err(db)?;
            tx.execute("INSERT INTO object (tenant_id, id, created_txn) VALUES ($1,$2,$3)", &[&tenant, &root, &txn]).await.map_err(db)?;
            tx.execute("INSERT INTO object_state (tenant_id, object_id, valid_from) VALUES ($1,$2,$3)", &[&tenant, &root, &txn])
                .await
                .map_err(db)?;
            // the root lies nowhere; it is its own only ancestor
            tx.execute("INSERT INTO room_anc (tenant_id, room_id, anc_id, depth) VALUES ($1,$2,$2,0)", &[&tenant, &root])
                .await
                .map_err(db)?;
            tx.execute(
                "INSERT INTO object_type (tenant_id, object_id, type_name, implied, valid_from) VALUES ($1,$2,'base:Room',false,$3)",
                &[&tenant, &root, &txn],
            )
            .await
            .map_err(db)?;
            // a room has a row of its own type and one of `base:Structure`, which holds its name
            let rt = type_table(self.model.require_type("base:Room")?);
            tx.execute(&format!("INSERT INTO {rt} (tenant_id, object_id, valid_from) VALUES ($1,$2,$3)"), &[&tenant, &root, &txn])
                .await
                .map_err(db)?;
            let st = type_table(self.model.require_type(i3cm_core::catalog::STRUCTURE)?);
            tx.execute(
                &format!("INSERT INTO {st} (tenant_id, object_id, valid_from, \"name\") VALUES ($1,$2,$3,'root')"),
                &[&tenant, &root, &txn],
            )
            .await
            .map_err(db)?;
            // a new tenant's index is complete from the start: its objects are indexed as they
            // are written
            self.mark_index_built(&*tx, tenant, root, txn).await?;
            tx.commit().await.map_err(db)?;
        }
        // from here on the tenant exists: a step that fails removes it again, so that a retry
        // under the same name (or a second `--operator`) is not blocked by a half-made tenant
        let res: Result<TenantInit> = async {
            let mut ctx = Ctx {
                tenant,
                subject: Subject {
                    account: Uuid::nil(),
                    carriers: vec![],
                    rights: HashMap::new(),
                    assigned_rooms: vec![],
                    profiles: Default::default(),
                    guardian: true,
                    drone: false,
                    root: Uuid::nil(),
                    personal: Uuid::nil(),
                    unnarrowed: None,
                    protected: vec![],
                    protect_hit: Default::default(),
                },
                root,
                inactive: Default::default(),
                development,
                operator,
                time_zone: time_zone.map(String::from),
                search_configs: None,
                hides: false,
                show_hidden: false,
                hide_limit: None,
                order: Default::default(),
                requested: false,
                delegated: None,
                pane_op: None,
                module_code: None,
                session: false,
                personal_tool: false,
                token: None,
            };
            let mut ops = vec![];
            ops.push(Op::Create {
                local: Some("admins".into()),
                room: None,
                types: [("base:Group".into(), attrs(json!({"name": "admins"})))].into(),
                same_rooms_as: None,
                same_whole_as: None,
            });
            ops.push(Op::Create {
                local: Some("admin".into()),
                room: None,
                types: [
                    ("base:Person".into(), attrs(json!({"lastName": admin_login}))),
                    ("base:PersonAccount".into(), attrs(json!({"login": admin_login}))),
                ]
                .into(),
                same_rooms_as: None,
                same_whole_as: None,
            });
            ops.push(Op::Create {
                local: Some("m".into()),
                room: None,
                types: [("base:GroupMembership".into(), Map::new())].into(),
                same_rooms_as: None,
                same_whole_as: None,
            });
            ops.push(Op::Link {
                reference: "base:GroupMembership.group".into(),
                from: "m".into(),
                to: "admins".into(),
                rank: None,
                replace: false,
            });
            ops.push(Op::Link {
                reference: "base:GroupMembership.member".into(),
                from: "m".into(),
                to: "admin".into(),
                rank: None,
                replace: false,
            });
            let res = self.execute(&mut ctx, &Order { dry_run: false, ops, ..Default::default() }).await?;
            let created: BTreeMap<String, Uuid> = res.created;

            // the rooms (park rooms included) and profiles of the default modules, as the kernel
            {
                let _turn = self.write_turn(tenant).await;
                let mut sess =
                    self.begin(&ctx, &crate::session::Audit { module: None, function: Some("setup".into()), tool: None }).await?;
                let res = async {
                    // a module sync of another instance may have reached the new tenant first: the
                    // rooms and profiles it wrote stay as it wrote them; the tenant clock row (written by
                    // the order above) is locked first so that such a sync has committed or waits
                    sess.client().execute("SELECT seq FROM tenant_clock WHERE tenant_id=$1 FOR UPDATE", &[&tenant]).await.map_err(db)?;
                    let mut have: HashMap<String, Uuid> = sess
                        .client()
                        .query("SELECT name, room_id FROM module_room WHERE tenant_id=$1", &[&tenant])
                        .await
                        .map_err(db)?
                        .iter()
                        .map(|r| (r.get(0), r.get(1)))
                        .collect();
                    // base, the mandatory modules and the modules they require
                    let defaults = self.model.default_modules_in(development);
                    for m in self.model.catalog.modules.iter().filter(|m| defaults.contains(&m.name)) {
                        self.ensure_module_rooms(&mut sess, &mut ctx, m, root, &mut have).await?;
                    }
                    for m in self.model.catalog.modules.iter().filter(|m| defaults.contains(&m.name)) {
                        for profile in &m.profiles {
                            let exists = sess
                                .client()
                                .query_opt("SELECT 1 FROM profile WHERE tenant_id=$1 AND name=$2", &[&tenant, &profile.name])
                                .await
                                .map_err(db)?
                                .is_some();
                            if exists {
                                continue;
                            }
                            let rights = profile_rows(m, profile, root, &have)?;
                            write_profile(sess.client(), tenant, profile, &rights).await?;
                        }
                    }
                    // their records as objects (the module sync that follows adds versions and carriers)
                    let everywhere = self.model.default_modules_in(false);
                    for m in self.model.catalog.modules.iter().filter(|m| everywhere.contains(&m.name)) {
                        self.mirror_module(&mut sess, &mut ctx, m).await?;
                    }
                    // the settings of the tenant, in its park room
                    crate::tenant_settings::create_in(&mut sess, &self.model, tenant).await?;
                    sess.mark_wrote();
                    Ok::<_, BaseError>(())
                }
                .await;
                match res {
                    Ok(()) => {
                        sess.finish(self, &mut ctx, true).await?;
                    }
                    Err(e) => {
                        sess.abort().await;
                        return Err(e);
                    }
                }
            }
            let admins = created["admins"];
            // the group "admins" gets the guardian profile: an assignment in the root
            self.execute(
                &mut ctx,
                &Order { dry_run: false, ops: crate::order::assignment_ops("a", "base:admin", admins, None), ..Default::default() },
            )
            .await?;
            let admin = created["admin"];
            // the operator tenant: its first person holds `base:operator`, assigned to the person at
            // the root (never to a group)
            if operator {
                let ops = crate::order::assignment_ops("o", crate::operator::OPERATOR_PROFILE, admin, Some(root));
                self.execute(&mut ctx, &Order { dry_run: false, ops, ..Default::default() }).await?;
            }
            // the first token is a start key: valid for one day
            // carriers (agent accounts) of the mandatory modules, and anything else their definition needs;
            // a failure here does not undo the tenant: the sync is repeated at every server start
            let mut warnings = vec![];
            match self.sync_new_tenant(tenant).await {
                Ok(s) => {
                    warnings.extend(s.warnings);
                    warnings.extend(s.failed.iter().map(|e| {
                        format!("module sync failed, repeated at the next server start: {} {}", e.error_id, Value::Object(e.params.clone()))
                    }));
                }
                Err(e) => warnings.push(format!(
                    "module sync failed, repeated at the next server start: {} {}",
                    e.error_id,
                    Value::Object(e.params.clone())
                )),
            }
            // mandatory modules with drone forms: their deployments wait for an operator
            match self.ensure_deployments(tenant).await {
                Ok(w) => warnings.extend(w.into_iter().filter(|w| !operator || !w.starts_with("operator.no_tenant"))),
                Err(e) => warnings.push(format!(
                    "{}: no deployment was requested for the drone forms of the mandatory modules: {}",
                    e.error_id, e.description
                )),
            }
            // drones that read the backup of every tenant read this one too: its audit says so
            if let Err(e) = self.note_backup_scopes(tenant).await {
                warnings.push(format!("backup scopes not recorded in the new tenant: {} {}", e.error_id, e.description));
            }
            Ok(TenantInit {
                tenant,
                root_room: root,
                admin_account: admin,
                admin_group: admins,
                token: String::new(),
                token_id: Uuid::nil(),
                warnings,
            })
        }
        .await;
        if res.is_err() {
            self.undo_tenant(name).await;
        }
        res
    }

    /// Remove a tenant whose creation failed half-way (the whole of it, as `purge-tenant` does;
    /// recorded in the purge log). A failure here is logged: the operator purges by hand.
    pub(crate) async fn undo_tenant(&self, name: &str) {
        if let Err(e) = self.purge_tenant(name, Some(name), "kernel: undo of a failed tenant creation").await {
            tracing::error!(tenant = name, error = %e, "removing a half-made tenant failed; remove it with purge-tenant");
        }
    }

    /// Name of a tenant (`GET /v1/me` reports it so that tools can check where they write).
    /// Set the tenant's time zone (`timeZone`: an IANA name such as `Europe/Berlin`, or `None` to
    /// fall back to `I3CM_TIMEZONE`). Only a guardian of the tenant may (`rights.denied`); an
    /// unknown name is `tenant.bad_time_zone`. In force from the next query; audited.
    pub async fn set_time_zone(&self, ctx: &Ctx, zone: Option<&str>) -> Result<Option<String>> {
        if !ctx.subject.guardian {
            return Err(BaseError::not_found("rights.denied", "not allowed or not found")
                .with("art", "timeZone")
                .hint("only a tenant administrator sets the time zone"));
        }
        let zone = zone.map(str::trim).filter(|z| !z.is_empty());
        if let Some(z) = zone {
            self.check_zone_known(z).await?;
        }
        let mut sess = self.begin(ctx, &crate::session::Audit { module: None, function: Some("timeZone".into()), tool: None }).await?;
        // the settings object, and the column derived from it (a tenant without its object yet:
        // the column alone)
        let tz = zone.map(|z| Value::String(z.to_string())).unwrap_or(Value::Null);
        if !crate::tenant_settings::write_in(&mut sess, &self.model, ctx.tenant, ctx.me(), crate::credentials::values([("timeZone", tz)]))
            .await?
        {
            sess.client().execute("UPDATE tenant SET time_zone=$2 WHERE id=$1", &[&ctx.tenant, &zone]).await.map_err(db)?;
        }
        sess.mark_wrote();
        sess.audit(ctx, 0, None, Some("timeZone"), "tenant.time_zone", Some(zone.unwrap_or(""))).await?;
        let mut c = ctx.clone();
        sess.finish(self, &mut c, true).await?;
        Ok(zone.map(String::from))
    }

    pub async fn tenant_name(&self, tenant: Uuid) -> Result<String> {
        let c = self.client().await?;
        c.query_opt("SELECT name FROM tenant WHERE id=$1", &[&tenant])
            .await
            .map_err(db)?
            .map(|r| r.get(0))
            .ok_or_else(|| BaseError::not_found("tenant.not_found", "unknown tenant"))
    }

    pub async fn tenant_by_name(&self, name: &str) -> Result<Uuid> {
        let c = self.client().await?;
        c.query_opt("SELECT id FROM tenant WHERE name=$1", &[&name])
            .await
            .map_err(db)?
            .map(|r| r.get(0))
            .ok_or_else(|| BaseError::not_found("tenant.not_found", "unknown tenant").with("name", name))
    }

    pub async fn account_by_login(&self, tenant: Uuid, login: &str) -> Result<Uuid> {
        let c = self.client().await?;
        let t = type_table(self.model.require_type("base:Account")?);
        c.query_opt(
            &format!("SELECT object_id FROM {t} WHERE tenant_id=$1 AND \"login\"=$2 AND valid_to IS NULL AND deleted_at IS NULL"),
            &[&tenant, &login],
        )
        .await
        .map_err(db)?
        .map(|r| r.get(0))
        .ok_or_else(|| BaseError::not_found("account.not_found", "unknown login").with("login", login))
    }

    /// Issue a token without rights check (command line, bootstrap). `ttl_days`: default 90,
    /// at most 365; every token expires.
    pub async fn create_token_unchecked(&self, tenant: Uuid, account: Uuid, ttl_days: Option<i64>) -> Result<Issued> {
        self.create_token_labeled(tenant, account, ttl_days, None).await
    }

    /// Like [`Self::create_token_unchecked`], the token labelled `label` (default `command line`;
    /// at most [`MAX_LABEL_CHARS`] characters, no control characters: `token.bad_label`).
    pub async fn create_token_labeled(&self, tenant: Uuid, account: Uuid, ttl_days: Option<i64>, label: Option<&str>) -> Result<Issued> {
        let days = check_ttl(ttl_days)?;
        let label = check_plain_label(label)?;
        self.issue_token(tenant, account, Some(label.as_deref().unwrap_or("command line")), Some(Utc::now() + Duration::days(days))).await
    }

    /// Issue a token without rights check.
    pub async fn issue_token(&self, tenant: Uuid, account: Uuid, label: Option<&str>, expires_at: Option<DateTime<Utc>>) -> Result<Issued> {
        self.issue_token_from(tenant, account, label, expires_at, false).await
    }

    /// Issue a token without rights check; `from_session`: the request that asks for it was
    /// signed in through a browser session (or with a token made in one).
    pub async fn issue_token_from(
        &self,
        tenant: Uuid,
        account: Uuid,
        label: Option<&str>,
        expires_at: Option<DateTime<Utc>>,
        from_session: bool,
    ) -> Result<Issued> {
        let w = crate::credentials::CredWrite::new(tenant, Uuid::nil());
        self.issue_token_by(w, account, label, expires_at, from_session, None).await
    }

    /// Issue a token with `w` (a write in its tenant), without rights check.
    async fn issue_token_by(
        &self,
        mut w: crate::credentials::CredWrite,
        account: Uuid,
        label: Option<&str>,
        expires_at: Option<DateTime<Utc>>,
        from_session: bool,
        purpose: Option<&str>,
    ) -> Result<Issued> {
        use crate::credentials as cr;
        let token = new_token();
        let mut c = self.client().await?;
        let tx = c.transaction().await.map_err(db)?;
        let vals = cr::values([
            ("account", cr::id(account)),
            ("kind", json!("bearer")),
            ("label", json!(label)),
            ("expiresAt", expires_at.map(cr::ts).unwrap_or(Value::Null)),
            ("fromSession", json!(from_session)),
            ("purpose", json!(purpose)),
        ]);
        let id = w.create(&*tx, &self.model, cr::TOKEN, &hash_token(&token), vals).await?;
        tx.commit().await.map_err(db)?;
        Ok(Issued { id, token, expires_at })
    }

    /// A token for any account, also for a module's carrier, which the kernel never issues one
    /// (tests that act as a carrier the way only module code can). Its purpose `test-unguarded`
    /// keeps it from the revocation at start in builds with the test hooks.
    #[cfg(feature = "test-hooks")]
    pub async fn test_token_unguarded(&self, tenant: Uuid, account: Uuid, ttl_days: Option<i64>) -> Result<Issued> {
        let w = crate::credentials::CredWrite::new(tenant, Uuid::nil()).carriers();
        let days = check_ttl(ttl_days)?;
        self.issue_token_by(w, account, Some("test"), Some(Utc::now() + Duration::days(days)), false, Some("test-unguarded")).await
    }

    fn may_grant(ctx: &Ctx) -> bool {
        ctx.subject.may(i3cm_core::Art::Grant, i3cm_core::ANY, &[vec![ctx.root]])
    }

    /// Issue a token for an account (needs the right to grant rights).
    pub async fn create_token(&self, ctx: &Ctx, account: Uuid) -> Result<String> {
        let auth = Auth {
            tenant: ctx.tenant,
            account: ctx.me(),
            token: Uuid::nil(),
            expires_at: None,
            kind: "bearer".into(),
            from_session: false,
            purpose: None,
        };
        Ok(self.create_token_with(ctx, &auth, Some(account), None, None, None).await?.token)
    }

    /// Issue a token. Without `account` a caller issues one for itself (no right needed; it
    /// expires no later than the token of the request); for another account the right to grant
    /// rights is needed. `ttl_days`: default 90, at most 365. `purpose` `personal-tool`: a
    /// person's token for a tool of their own, for themselves only, at most 90 days, labelled
    /// `personal tool` unless a label is given; such a token issues no token itself
    /// (`token.tool_cannot_issue`).
    pub async fn create_token_with(
        &self,
        ctx: &Ctx,
        auth: &Auth,
        account: Option<Uuid>,
        label: Option<&str>,
        ttl_days: Option<i64>,
        purpose: Option<&str>,
    ) -> Result<Issued> {
        if ctx.delegated.is_some() {
            // a second line behind the route guard: an agent a person invited makes no tokens or invitations
            return Err(BaseError::not_found("rights.denied", "not allowed or not found").with("reason", "delegated"));
        }
        // a second line behind the route guard: a personal tool's token issues none
        if auth.is_personal_tool() {
            return Err(crate::credentials::tool_cannot_issue());
        }
        let purpose = purpose.map(str::trim).filter(|p| !p.is_empty());
        if let Some(p) = purpose {
            self.check_purpose(ctx, p, account, ttl_days).await?;
        }
        let days = check_ttl(ttl_days)?;
        let label = if purpose.is_some() { check_label(label)? } else { check_plain_label(label)? };
        let label = match (label, purpose) {
            (None, Some(p)) => Some(crate::credentials::purpose_shown(p).to_string()),
            (l, _) => l,
        };
        let label = label.as_deref();
        let mut expires = Utc::now() + Duration::days(days);
        let account = match account {
            Some(a) if a != ctx.me() => {
                if !Self::may_grant(ctx) {
                    return Err(BaseError::not_found("rights.denied", "not allowed or not found").with("art", "grant"));
                }
                let c = self.client().await?;
                let set = crate::read::types_of(&**c, ctx.tenant, a, None).await?;
                if !self.model.set_is_a(set.keys(), "base:Account") {
                    return Err(BaseError::invalid("token.not_an_account", "tokens can only be issued for accounts"));
                }
                // a module's carrier acts only through the module's code
                if crate::credentials::is_carrier(&**c, ctx.tenant, a).await? {
                    return Err(crate::credentials::carrier_refused(a));
                }
                // a host controller's tokens come only from the operator routes for hosts
                if crate::hosts::is_host_account(&**c, &self.model, ctx.tenant, a).await? {
                    return Err(BaseError::not_found(
                        "grant.reserved",
                        "a host controller's account gets its tokens only from the operator routes for hosts",
                    )
                    .with("reason", "host"));
                }
                a
            }
            _ => {
                if let Some(limit) = auth.expires_at {
                    expires = expires.min(limit);
                }
                ctx.me()
            }
        };
        let w = crate::credentials::CredWrite::new(ctx.tenant, Uuid::nil());
        self.issue_token_by(w, account, label, Some(expires), auth.taints(), purpose).await
    }

    /// A purpose of `POST /v1/tokens`: `personal-tool` only, for the caller itself, a person,
    /// at most [`TOKEN_TTL_DAYS`] days.
    async fn check_purpose(&self, ctx: &Ctx, purpose: &str, account: Option<Uuid>, ttl_days: Option<i64>) -> Result<()> {
        use crate::credentials::PURPOSE_PERSONAL_TOOL;
        let bad = |reason: &str, d: &str| {
            BaseError::invalid("token.bad_purpose", d.to_string())
                .with("purpose", purpose)
                .with("reason", reason)
                .with("allowed", PURPOSE_PERSONAL_TOOL)
        };
        if purpose != PURPOSE_PERSONAL_TOOL {
            return Err(bad("unknown", "the purpose is unknown; the only one is `personal-tool`"));
        }
        if account.is_some_and(|a| a != ctx.me()) {
            return Err(bad("another account", "a personal tool's token is issued only for oneself"));
        }
        let c = self.client().await?;
        if !self.is_person_on(&**c, ctx.tenant, ctx.me()).await? {
            return Err(bad("not a person", "only a person issues a personal tool's token"));
        }
        let days = ttl_days.unwrap_or(TOKEN_TTL_DAYS);
        if days > TOKEN_TTL_DAYS {
            return Err(BaseError::invalid("token.bad_ttl", format!("a personal tool's token lives at most {TOKEN_TTL_DAYS} days"))
                .with("ttl", days)
                .with("maxDays", TOKEN_TTL_DAYS));
        }
        Ok(())
    }

    /// Tokens of the caller; with the right to grant rights all tokens of the tenant (optionally
    /// of one account). Secrets are never returned.
    pub async fn tokens(&self, ctx: &Ctx, account: Option<Uuid>) -> Result<Vec<TokenInfo>> {
        let all = Self::may_grant(ctx);
        let filter = match (all, account) {
            (true, a) => a,
            (false, _) => Some(ctx.me()),
        };
        let c = self.client().await?;
        let rows = c
            .query(
                &format!(
                    "SELECT id, account, label, created_at, expires_at, revoked_at, last_used, kind, purpose FROM {} t WHERE tenant_id=$1 AND ($2::uuid IS NULL OR account=$2) ORDER BY created_at, id",
                    crate::credentials::TOKENS
                ),
                &[&ctx.tenant, &filter],
            )
            .await
            .map_err(db)?;
        Ok(rows
            .iter()
            .map(|r| TokenInfo {
                id: r.get(0),
                account: r.get(1),
                label: r.get(2),
                created_at: r.get(3),
                expires_at: r.get(4),
                revoked_at: r.get(5),
                last_used: r.get(6),
                kind: r.get(7),
                purpose: r.get(8),
                current: ctx.token == Some(r.get(0)),
            })
            .collect())
    }

    /// Revoke a token: one's own, or any of the tenant with the right to grant rights; never the
    /// last way in of the last administrator.
    pub async fn revoke_token(&self, ctx: &Ctx, id: Uuid) -> Result<()> {
        self.revoke_credential(ctx, id, None).await
    }
}

pub const TOKEN_TTL_DAYS: i64 = 90;
/// Lifetime of the first token of a new tenant (start key).
pub const INIT_TOKEN_TTL_DAYS: i64 = 1;

/// Characters a token's label may have (command line and `POST /v1/tokens`).
pub const MAX_LABEL_CHARS: usize = 200;

/// A token's label as given (command line, `POST /v1/tokens`): trimmed, empty is none; too long or
/// with control characters `token.bad_label`.
pub fn check_label(label: Option<&str>) -> Result<Option<String>> {
    let Some(l) = label.map(str::trim).filter(|l| !l.is_empty()) else { return Ok(None) };
    if l.chars().count() > MAX_LABEL_CHARS || l.chars().any(char::is_control) {
        return Err(BaseError::invalid(
            "token.bad_label",
            format!("a label has at most {MAX_LABEL_CHARS} characters and no control characters"),
        )
        .with("maxChars", MAX_LABEL_CHARS as i64));
    }
    Ok(Some(l.to_string()))
}
/// Whether a label reads like the name the audit trail gives a personal tool's token (`personal
/// tool…`, any case): no other token or device takes it.
pub fn label_reserved(label: &str) -> bool {
    let shown = crate::credentials::purpose_shown(crate::credentials::PURPOSE_PERSONAL_TOOL);
    label.trim_start().chars().take(shown.chars().count()).collect::<String>().to_lowercase() == shown
}

/// A label for a token without a purpose (command line, `POST /v1/tokens`): as [`check_label`],
/// and not one that reads like a personal tool's (`token.bad_label`).
pub fn check_plain_label(label: Option<&str>) -> Result<Option<String>> {
    let l = check_label(label)?;
    if l.as_deref().is_some_and(label_reserved) {
        return Err(BaseError::invalid("token.bad_label", "only a personal tool's token has a label starting with `personal tool`")
            .with("reason", "reserved"));
    }
    Ok(l)
}

/// Longest lifetime of a token.
pub const TOKEN_TTL_MAX_DAYS: i64 = 365;

pub(crate) fn check_ttl(ttl_days: Option<i64>) -> Result<i64> {
    let days = ttl_days.unwrap_or(TOKEN_TTL_DAYS);
    if !(1..=TOKEN_TTL_MAX_DAYS).contains(&days) {
        return Err(BaseError::invalid("token.bad_ttl", "ttl must be between 1 and 365 days").with("ttl", days));
    }
    Ok(days)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Issued {
    pub id: Uuid,
    pub token: String,
    #[serde(rename = "expiresAt")]
    pub expires_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenInfo {
    pub id: Uuid,
    pub account: Uuid,
    pub label: Option<String>,
    pub created_at: DateTime<Utc>,
    pub expires_at: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
    pub last_used: Option<DateTime<Utc>>,
    /// `bearer` (a token) or `device` (the cookie of a signed-in browser).
    #[serde(default)]
    pub kind: String,
    /// `personal-tool` for a person's token for a tool of their own; absent for any other.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
    /// The token (or device) the request that lists it came with.
    #[serde(default)]
    pub current: bool,
}

impl Store {
    /// Whether a module is active in a tenant: a mandatory module (or `base`) always, any other
    /// module once activated. The same rule as the request context uses.
    pub async fn module_active(&self, tenant: Uuid, module: &str) -> Result<bool> {
        let c = self.client().await?;
        Ok(!self.inactive_modules(&**c, tenant).await?.contains(module))
    }
}

/// What an activation did; the rights it adds are listed so the tenant administrator sees them
/// (new rights are shown, red where they reach existing data).
#[derive(Debug, Clone, serde::Serialize)]
pub struct Activation {
    pub module: String,
    pub txn: i64,
    pub rooms: Vec<String>,
    pub profiles: Vec<String>,
    pub carriers: Vec<String>,
    /// Per right of the module's profiles: `red` if it reaches types of other modules or the
    /// root room, else `green`.
    pub rights: Vec<serde_json::Value>,
    /// Objects that received imprinted types (catch-up).
    pub imprinted: i64,
    /// Per type, writes left out because the object is frozen: imprinting (a frozen host keeps
    /// its types) and operations of the module's `activate` hooks.
    #[serde(rename = "frozenSkipped", default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub frozen_skipped: std::collections::BTreeMap<String, u64>,
    /// Per type of the module with `@requires`: live objects that carry it without what it
    /// requires after the activation (see [`ModuleSync::requires_unmet`]).
    #[serde(rename = "requiresUnmet", default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub requires_unmet: std::collections::BTreeMap<String, u64>,
    /// A dry run: everything was checked and computed, nothing was kept.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dry_run: bool,
    /// What did not happen beside the activation (no deployment requested for a drone form).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// The module's `activate` hook answered a `report`: `{"hook", "from", "to", "report"}` as
    /// in [`ModuleSync::modules`].
    #[serde(rename = "hookReport", default, skip_serializing_if = "Option::is_none")]
    pub hook_report: Option<Value>,
}

impl Store {
    /// Activate an installed module in a tenant: dependencies must be active; rooms, profiles and
    /// carriers of the module are created; imprinting rules are applied to existing objects. All
    /// or nothing.
    pub async fn activate_module(&self, ctx: &Ctx, name: &str) -> Result<Activation> {
        self.activate_module_with(ctx, name, false).await
    }

    /// Installed packages as the installer recorded them (`module_install`): name → (version,
    /// SHA-256 of the package file). Empty when nothing was installed through the installer.
    pub async fn installed_packages(&self) -> Result<std::collections::BTreeMap<String, (String, String)>> {
        let c = self.client().await?;
        let exists: bool = c.query_one("SELECT to_regclass('module_install') IS NOT NULL", &[]).await.map_err(db)?.get(0);
        if !exists {
            return Ok(Default::default());
        }
        Ok(c.query("SELECT name, version, sha256 FROM module_install", &[])
            .await
            .map_err(db)?
            .iter()
            .map(|r| (r.get(0), (r.get(1), r.get(2))))
            .collect())
    }

    /// The installed packages for the operator: per module the current package (version,
    /// SHA-256, when installed), every package installed (`history`, the current one included,
    /// newest first) and whether
    /// this server's catalog holds the module. Empty before the tables exist.
    pub async fn package_report(&self) -> Result<Vec<serde_json::Value>> {
        let c = self.client().await?;
        let (cur, hist): (bool, bool) = {
            let r = c
                .query_one("SELECT to_regclass('module_install') IS NOT NULL, to_regclass('module_install_history') IS NOT NULL", &[])
                .await
                .map_err(db)?;
            (r.get(0), r.get(1))
        };
        if !cur {
            return Ok(vec![]);
        }
        let mut out = vec![];
        for r in
            c.query(&format!("SELECT name, version, sha256, {} FROM module_install ORDER BY name", INSTALLED_UTC), &[]).await.map_err(db)?
        {
            let name: String = r.get(0);
            let earlier: Vec<serde_json::Value> = if hist {
                c.query(&format!("SELECT version, sha256, {} FROM module_install_history WHERE name=$1 ORDER BY installed_at DESC", INSTALLED_UTC), &[&name])
                    .await
                    .map_err(db)?
                    .iter()
                    .map(|h| serde_json::json!({"version": h.get::<_, String>(0), "sha256": h.get::<_, String>(1), "installedAt": h.get::<_, String>(2)}))
                    .collect()
            } else {
                vec![]
            };
            let in_catalog = self.model.catalog.modules.iter().any(|m| m.name == name);
            out.push(serde_json::json!({
                "name": name, "version": r.get::<_, String>(1), "sha256": r.get::<_, String>(2), "installedAt": r.get::<_, String>(3),
                "inCatalog": in_catalog, "history": earlier,
            }));
        }
        Ok(out)
    }

    /// Every package installed per module (`module_install_history`): (name, SHA-256) → version.
    /// Empty before the table exists.
    pub async fn package_history(&self) -> Result<std::collections::BTreeMap<(String, String), String>> {
        let c = self.client().await?;
        let exists: bool = c.query_one("SELECT to_regclass('module_install_history') IS NOT NULL", &[]).await.map_err(db)?.get(0);
        if !exists {
            return Ok(Default::default());
        }
        Ok(c.query("SELECT name, sha256, version FROM module_install_history", &[])
            .await
            .map_err(db)?
            .iter()
            .map(|r| ((r.get(0), r.get(1)), r.get(2)))
            .collect())
    }

    /// Activate a module, or with `dry_run` check and compute the same activation and roll it
    /// back: the answer is the one a real activation gives, nothing of it stays. A dry run does
    /// not run the module's `activate` hooks (module code may reach beyond the transaction).
    pub async fn activate_module_with(&self, ctx: &Ctx, name: &str, dry_run: bool) -> Result<Activation> {
        // the kernel itself (an install it carries out) needs no right
        let kernel = ctx.subject.account.is_nil() && ctx.subject.guardian && ctx.subject.carriers.is_empty();
        if !kernel && !ctx.subject.may(i3cm_core::Art::Grant, i3cm_core::ANY, &[vec![ctx.root]]) {
            return Err(BaseError::not_found("rights.denied", "not allowed or not found").with("art", "grant"));
        }
        let m = self
            .model
            .catalog
            .modules
            .iter()
            .find(|m| m.name == name)
            .ok_or_else(|| BaseError::not_found("module.not_installed", "module is not installed").with("module", name))?
            .clone();
        if !ctx.inactive.contains(name) {
            return Err(BaseError::conflict("module.active", "module is already active").with("module", name));
        }
        if (m.development_only || m.mandatory == i3cm_core::catalog::Mandatory::Development) && !ctx.development {
            return Err(BaseError::invalid("module.development_only", "this module can only be activated in a development tenant")
                .with("module", name));
        }
        for r in &m.requires {
            if ctx.inactive.contains(r) {
                return Err(BaseError::invalid("module.requires_inactive", "a required module is not active")
                    .with("module", name)
                    .with("requires", r.clone()));
            }
        }
        let tenant = ctx.tenant;
        let root = ctx.root;
        // lifecycle hooks are part of the activation: without module code it is refused whole
        if self.has_lifecycle(name, "activate") && self.order_runner().is_none() {
            return Err(BaseError::not_found("module.no_runtime", "this server runs without module code").with("module", name));
        }
        // objects of a type that became a folder type while the module was not active get the
        // folder part first (see `folder_move`): under the tenant's sync lock (no sync moves or
        // changes the same objects meanwhile), not by an instance a later one superseded, and
        // only for a module still inactive once the lock is held
        if !dry_run && self.folder_move_due(&**self.client().await?, tenant, &m).await? {
            let mut lc = self.client().await?;
            let lock = lc.transaction().await.map_err(db)?;
            self.take_sync_lock(&lock, tenant).await?;
            let rows = self.sync_rows(&*lock, tenant).await?;
            if self.is_superseded(&rows) {
                return Err(BaseError::conflict(
                    "module.stale",
                    "this container runs an older module state than a live container; it serves the tenant as that one left it and changes no profiles",
                )
                .with("module", name));
            }
            if lock.query_opt("SELECT 1 FROM module_active WHERE tenant_id=$1 AND name=$2", &[&tenant, &name]).await.map_err(db)?.is_some()
            {
                return Err(BaseError::conflict("module.active", "module is already active").with("module", name));
            }
            self.move_late_folders(tenant, &m).await?;
            lock.commit().await.map_err(db)?;
        }
        // guardian context with the module visible, for creating its rooms and carriers
        let mut gctx = ctx.clone();
        gctx.subject.guardian = true;
        gctx.inactive.remove(name);
        let mut sess =
            self.begin(&gctx, &crate::session::Audit { module: Some(name.into()), function: Some("activate".into()), tool: None }).await?;
        // checked again with the write turn held: a concurrent activation may have won
        // (an own lock, not the tenant clock: orders take the clock last)
        sess.client()
            .execute("SELECT pg_advisory_xact_lock(hashtextextended('i3cm-activate:' || ($1::uuid)::text, 0))", &[&tenant])
            .await
            .map_err(db)?;
        let already = sess
            .client()
            .query_opt("SELECT 1 FROM module_active WHERE tenant_id=$1 AND name=$2", &[&tenant, &name])
            .await
            .map_err(db)?
            .is_some();
        if already {
            sess.abort().await;
            return Err(BaseError::conflict("module.active", "module is already active").with("module", name));
        }
        // the kernel writes what the module declares: its rooms (the park room included) and the
        // assignments of its carriers there
        let mut kctx = gctx.clone();
        kctx.subject.account = Uuid::nil();
        let res = async {
            // rooms of required modules (active before this one) by key; a room that is found
            // nowhere refuses the activation instead of landing on root
            let mut have: HashMap<String, Uuid> =
                sess.client().query("SELECT name, room_id FROM module_room WHERE tenant_id=$1", &[&tenant]).await.map_err(db)?.iter().map(|r| (r.get(0), r.get(1))).collect();
            self.ensure_module_rooms(&mut sess, &mut kctx, &m, root, &mut have).await?;
            let c = sess.client();
            let mut rights = vec![];
            for profile in &m.profiles {
                let rows = profile_rows(&m, profile, root, &have)?;
                write_profile(c, tenant, profile, &rows).await?;
                for r in &profile.rights {
                    let sign = sign_str(r.sign);
                    let arts: Vec<String> = r.art.iter().map(|a| a.as_str().to_string()).collect();
                    // outside the module's own rooms (root or a room of another module) is foreign;
                    // a right without a fixed room acts only where it is assigned
                    let foreign = r.room == "root" || (!r.room.is_empty() && !m.rooms.contains(&r.room)) || r.types.iter().any(|t| t == "*" || Model::module_of(t) != name);
                    rights.push(json!({ "profile": profile.name, "art": arts, "types": r.types, "room": r.room, "color": if foreign && sign == "+" { "red" } else { "green" } }));
                }
            }
            // carriers: agent accounts of the module with their profiles
            let mut carriers = vec![];
            for cr in &m.carriers {
                let id = sess
                    .apply(self, &mut gctx, &Op::Create { local: Some(format!("carrier:{}", cr.name)), room: None, types: [("base:AgentAccount".into(), attrs(json!({"login": cr.name, "purpose": format!("module {name}")})))].into(), same_rooms_as: None, same_whole_as: None })
                    .await?
                    .ok_or_else(|| BaseError::internal("carrier not created"))?;
                sess.client()
                    .execute("INSERT INTO module_carrier (tenant_id, module, name, account, txn) VALUES ($1,$2,$3,$4,$5)", &[&tenant, &name, &cr.name, &id, &sess.txn])
                    .await
                    .map_err(db)?;
                // the carrier's profiles come from the package: assigned by the kernel, as the
                // module sync does (a profile may hold rights in the module's park room, which the
                // administrator does not reach)
                for p in &cr.profiles {
                    for op in crate::order::assignment_ops(&format!("assign:{}:{p}", cr.name), p, id, None) {
                        sess.apply(self, &mut kctx, &op).await?;
                    }
                }
                self.ensure_park_assignments(&mut sess, &mut kctx, &m.name, cr, id, &have).await?;
                carriers.push(cr.name.clone());
            }
            // catch-up of imprinting rules on existing objects (frozen ones keep their types)
            let mut imprinted = 0i64;
            let mut frozen_skipped: std::collections::BTreeMap<String, u64> = Default::default();
            for t in self.model.catalog.types.iter().filter(|t| Model::module_of(&t.name) == name && !t.imprints_on.is_empty()) {
                if t.attributes.iter().any(|a| a.required) {
                    return Err(BaseError::invalid("module.catch_up_value", "an imprinted type with required attributes needs catch-up values").with("type", t.name.clone()));
                }
                let tb = type_table(t);
                let hosts: Vec<String> = t.imprints_on.iter().flat_map(|x| self.model.subtypes_closure(x)).collect();
                // live objects only, locked in id order like every order locks; one that a later
                // order changed meanwhile makes the activation repeat with a newer number
                let rows = sess
                    .client()
                    .query(
                        "SELECT o.id, coalesce(o.last_txn, o.created_txn) FROM object o WHERE o.tenant_id=$1 AND o.id IN ( \
                           SELECT DISTINCT ot.object_id FROM object_type ot \
                           JOIN object_state st ON st.tenant_id=ot.tenant_id AND st.object_id=ot.object_id AND st.valid_to IS NULL AND st.deleted_at IS NULL AND NOT st.frozen \
                           WHERE ot.tenant_id=$1 AND ot.valid_to IS NULL AND ot.deleted_at IS NULL AND ot.type_name = ANY($2) \
                           AND NOT EXISTS (SELECT 1 FROM object_type x WHERE x.tenant_id=$1 AND x.object_id=ot.object_id AND x.type_name=$3 AND x.valid_to IS NULL AND x.deleted_at IS NULL)) \
                         ORDER BY o.id FOR UPDATE",
                        &[&tenant, &hosts, &t.name],
                    )
                    .await
                    .map_err(db)?;
                let frozen: i64 = sess
                    .client()
                    .query_one(
                        "SELECT count(DISTINCT ot.object_id) FROM object_type ot \
                         JOIN object_state st ON st.tenant_id=ot.tenant_id AND st.object_id=ot.object_id AND st.valid_to IS NULL AND st.deleted_at IS NULL AND st.frozen \
                         WHERE ot.tenant_id=$1 AND ot.valid_to IS NULL AND ot.deleted_at IS NULL AND ot.type_name = ANY($2) \
                         AND NOT EXISTS (SELECT 1 FROM object_type x WHERE x.tenant_id=$1 AND x.object_id=ot.object_id AND x.type_name=$3 AND x.valid_to IS NULL AND x.deleted_at IS NULL)",
                        &[&tenant, &hosts, &t.name],
                    )
                    .await
                    .map_err(db)?
                    .get(0);
                if frozen > 0 {
                    frozen_skipped.insert(t.name.clone(), frozen as u64);
                }
                if let Some(r) = rows.iter().find(|r| r.get::<_, i64>(1) > sess.txn) {
                    return Err(BaseError::conflict("order.retry", "a later order changed an object first").with("id", r.get::<_, Uuid>(0).to_string()).hint("activate the module again"));
                }
                let hit: Vec<Uuid> = rows.iter().map(|r| r.get(0)).collect();
                sess.client().execute("UPDATE object SET last_txn=$3 WHERE tenant_id=$1 AND id = ANY($2)", &[&tenant, &hit, &sess.txn]).await.map_err(db)?;
                sess.client()
                    .execute("INSERT INTO object_change (tenant_id, object_id, txn) SELECT $1, x, $3 FROM unnest($2::uuid[]) x ON CONFLICT DO NOTHING", &[&tenant, &hit, &sess.txn])
                    .await
                    .map_err(db)?;
                sess.client()
                    .execute("INSERT INTO object_type (tenant_id, object_id, type_name, implied, valid_from) SELECT $1, x, $3, true, $4 FROM unnest($2::uuid[]) x", &[&tenant, &hit, &t.name, &sess.txn])
                    .await
                    .map_err(db)?;
                let n = sess
                    .client()
                    .execute(&format!("INSERT INTO {tb} (tenant_id, object_id, valid_from) SELECT $1, x, $3 FROM unnest($2::uuid[]) x"), &[&tenant, &hit, &sess.txn])
                    .await
                    .map_err(db)?;
                imprinted += n as i64;
            }
            sess.mark_wrote();
            sess.client().execute("INSERT INTO module_active (tenant_id, name, txn) VALUES ($1,$2,$3)", &[&tenant, &name, &sess.txn]).await.map_err(db)?;
            sess.client()
                .execute("INSERT INTO module_version (tenant_id, name, version, txn) VALUES ($1,$2,$3,$4) ON CONFLICT (tenant_id, name) DO UPDATE SET version=EXCLUDED.version, txn=EXCLUDED.txn", &[&tenant, &name, &m.version, &sess.txn])
                .await
                .map_err(db)?;
            // the module, its profiles and what it registered, as objects
            self.mirror_module(&mut sess, &mut kctx, &m).await?;
            Ok::<_, BaseError>((m.rooms.clone(), m.profiles.iter().map(|p| p.name.clone()).collect::<Vec<_>>(), carriers, rights, imprinted, frozen_skipped))
        }
        .await;
        match res {
            Ok((rooms, profiles, carriers, rights, imprinted, mut frozen_skipped)) => {
                let txn = sess.txn;
                // the module's `on: "activate"` hooks, as its carrier, in this same order; not in
                // a dry run: module code may reach beyond the transaction (workers, uploads)
                let (sess, hooks) = if dry_run {
                    (sess, None)
                } else {
                    self.run_lifecycle(sess, tenant, name, "activate", json!({ "on": "activate", "module": name, "version": m.version }))
                        .await?
                };
                for (t, n) in sess.frozen_skipped() {
                    *frozen_skipped.entry(t.clone()).or_default() += n;
                }
                let requires_unmet = match requires_unmet(sess.client(), &self.model, tenant, name).await {
                    Ok(u) => u,
                    Err(e) => {
                        sess.abort().await;
                        return Err(e);
                    }
                };
                sess.finish(self, &mut gctx, !dry_run).await?;
                // the hooks' reports once their work is committed
                if let Some(h) = &hooks {
                    h.log(tenant, name);
                }
                let hook_report = hooks.as_ref().and_then(HookOutcome::entry);
                if !dry_run {
                    self.reindex_module(tenant, name).await;
                    // the module's placement rules, once, over the stock it finds
                    if self.rules_pending_on(&**self.client().await?, tenant, name).await?
                        && let Err(e) = self.run_rules(tenant, name).await
                    {
                        // the tenant's sync record is no longer complete: the next start or
                        // retry runs the rules again
                        let c = self.client().await?;
                        c.execute(
                            "UPDATE tenant_sync SET state='held_modules', complete=false WHERE tenant_id=$1 AND catalog=$2",
                            &[&tenant, &self.gate.catalog],
                        )
                        .await
                        .map_err(db)?;
                        return Err(e.hint("the module is active; it waits until its placement rules are applied at the next module sync"));
                    }
                }
                // a module with drone forms: a deployment per form waits for an operator
                let mut warnings = vec![];
                if !dry_run && m.drones.is_some() {
                    match self.ensure_deployments(tenant).await {
                        Ok(w) => warnings = w,
                        Err(e) => warnings
                            .push(format!("{}: no deployment was requested for the drone forms of {name}: {}", e.error_id, e.description)),
                    }
                }
                Ok(Activation {
                    module: name.into(),
                    txn,
                    rooms,
                    profiles,
                    carriers,
                    rights,
                    imprinted,
                    frozen_skipped,
                    requires_unmet,
                    dry_run,
                    warnings,
                    hook_report,
                })
            }
            Err(e) => {
                sess.abort().await;
                Err(e)
            }
        }
    }
}

impl Store {
    /// Whether a module declares lifecycle hooks `on` (`activate`, `upgrade`).
    pub(crate) fn has_lifecycle(&self, module: &str, on: &str) -> bool {
        self.model.catalog.modules.iter().any(|m| m.name == module && m.hooks.iter().any(|h| h.on == on))
    }

    /// Run a module's lifecycle hooks inside the open order (through the module runtime). Comes
    /// back with the hooks' reports when one answered a `report` ([`HookOutcome`]): the caller
    /// logs them once the order is committed and puts the entry into its report.
    async fn run_lifecycle(
        &self,
        sess: crate::session::Session,
        tenant: Uuid,
        module: &str,
        on: &str,
        params: Value,
    ) -> Result<(crate::session::Session, Option<HookOutcome>)> {
        if !self.has_lifecycle(module, on) {
            return Ok((sess, None));
        }
        match self.order_runner() {
            Some(r) => {
                let from = params.get("from").cloned().unwrap_or(Value::Null);
                let to = params.get("to").or_else(|| params.get("version")).cloned().unwrap_or(Value::Null);
                let (sess, reports) = r.lifecycle(self, sess, tenant, module, on, params).await?;
                let outcome = (!reports.is_empty()).then(|| HookOutcome { on: on.to_string(), from, to, reports });
                Ok((sess, outcome))
            }
            None => {
                sess.abort().await;
                Err(BaseError::not_found("module.no_runtime", "this server runs without module code").with("module", module))
            }
        }
    }

    /// Whether a module with lifecycle hooks still waits for them in a tenant: active there with no
    /// version recorded yet, or a recorded one below the installed one (a failed or not yet run upgrade).
    /// A recorded version above the installed one (an older container of a rolling deploy) does
    /// not hold the module.
    pub async fn lifecycle_pending_on<C: tokio_postgres::GenericClient>(&self, c: &C, tenant: Uuid, module: &str) -> Result<bool> {
        let Some(m) = self.model.catalog.modules.iter().find(|m| m.name == module) else { return Ok(false) };
        if !m.hooks.iter().any(|h| h.on == "activate" || h.on == "upgrade") {
            return Ok(false);
        }
        let row = c
            .query_opt("SELECT version, sections IS NOT NULL FROM module_version WHERE tenant_id=$1 AND name=$2", &[&tenant, &module])
            .await
            .map_err(db)?;
        // a lifecycle hook in sections that has not ended
        if row.as_ref().is_some_and(|r| r.get::<_, bool>(1)) {
            return Ok(true);
        }
        let had: Option<Option<String>> = row.map(|r| r.get(0));
        Ok(match had {
            // nothing recorded: pending only for a module active in the tenant (a module not
            // active waits for nothing; its activation runs the hooks)
            None => {
                self.default_module_on(c, tenant, module).await?
                    || c.query_opt("SELECT 1 FROM module_active WHERE tenant_id=$1 AND name=$2", &[&tenant, &module])
                        .await
                        .map_err(db)?
                        .is_some()
            }
            Some(v) if v == m.version => false,
            Some(v) => {
                !matches!(version_order(v.as_deref(), m.version.as_deref()), Some(std::cmp::Ordering::Greater | std::cmp::Ordering::Equal))
            }
        })
    }

    /// Note (or clear, `None`) that a lifecycle hook of `module` continues in sections: the hook,
    /// the state it handed on and its parameters. A module with a note waits for its hooks
    /// (`module.upgrade_pending`); the next sync continues the hook from the note.
    pub async fn mark_sections<C: tokio_postgres::GenericClient>(
        &self,
        c: &C,
        tenant: Uuid,
        module: &str,
        marker: Option<&Value>,
    ) -> Result<()> {
        c.execute("UPDATE module_version SET sections=$3 WHERE tenant_id=$1 AND name=$2", &[&tenant, &module, &marker])
            .await
            .map_err(db)?;
        Ok(())
    }

    /// The account of a carrier owned by a module in a tenant (created on activation); only these
    /// accounts can be impersonated.
    pub async fn module_carrier(&self, tenant: Uuid, module: &str, carrier: &str) -> Result<Uuid> {
        let c = self.client().await?;
        self.module_carrier_on(&**c, tenant, module, carrier).await
    }

    /// Like `module_carrier`, on a given connection (inside an open order: no second connection).
    pub async fn module_carrier_on<C: tokio_postgres::GenericClient>(
        &self,
        c: &C,
        tenant: Uuid,
        module: &str,
        carrier: &str,
    ) -> Result<Uuid> {
        c.query_opt("SELECT account FROM module_carrier WHERE tenant_id=$1 AND module=$2 AND name=$3", &[&tenant, &module, &carrier])
            .await
            .map_err(db)?
            .map(|r| r.get(0))
            .ok_or_else(|| {
                BaseError::not_found("module.unknown_carrier", "the module has no such carrier in this tenant")
                    .with("module", module)
                    .with("carrier", carrier)
            })
    }
}

/// End of the warning for lifecycle hooks that wait for a server with module code.
const WAIT_FOR_CODE: &str = " hooks wait for a server with module code";

/// One row of `profile_right`: index, sign, arts, types, fixed room (none: the room of the
/// assignment), condition.
type RightRow = (i32, String, Vec<String>, Vec<String>, Option<Uuid>, Option<String>);

pub(crate) fn sign_str(s: Sign) -> &'static str {
    match s {
        Sign::Plus => "+",
        Sign::Minus => "-",
        Sign::Block => "block",
    }
}

/// The key a declared room is recorded under in `module_room`: its path for a room under the
/// root, `<module>:<path>` for the module's park room (`park`) and the rooms below it.
pub(crate) fn room_key(module: &str, path: &str) -> String {
    if i3cm_core::catalog::is_park_path(path) { format!("{module}:{path}") } else { path.to_string() }
}

/// The rows of `profile_right` for a profile of module `m`: each right's fixed room resolved
/// (`root`, a declared path of the module or a required one, `park…` of the module itself); a
/// room found nowhere refuses instead of landing on root.
fn profile_rows(
    m: &i3cm_core::catalog::Module,
    p: &i3cm_core::catalog::ProfileDef,
    root: Uuid,
    rooms: &HashMap<String, Uuid>,
) -> Result<Vec<RightRow>> {
    p.rights
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let room = match r.room.as_str() {
                "" => None,
                "root" => Some(root),
                path => Some(*rooms.get(&room_key(&m.name, path)).ok_or_else(|| {
                    BaseError::invalid("profile.foreign_room", "a profile names a room that does not exist in the tenant")
                        .hint("activate the module the room belongs to first (it must be in `requires`)")
                        .with("profile", p.name.clone())
                        .with("room", r.room.clone())
                })?),
            };
            Ok((
                i as i32,
                sign_str(r.sign).to_string(),
                r.art.iter().map(|a| a.as_str().to_string()).collect(),
                r.types.clone(),
                room,
                r.when.clone(),
            ))
        })
        .collect()
}

/// Write a profile that does not exist yet: the profile, its rights and includes.
/// Per type of `module` with `@requires`: the live objects that carry it without what it
/// requires (`requiresUnmet`). An order checks `@requires` only where it changes an object's
/// types, so objects older than a requirement keep their types until the module's upgrade (or a
/// later order) attaches the host; frozen objects keep them for good.
pub(crate) async fn requires_unmet<C: tokio_postgres::GenericClient>(
    c: &C,
    model: &Model,
    tenant: Uuid,
    module: &str,
) -> Result<BTreeMap<String, u64>> {
    let mut out = BTreeMap::new();
    for t in model.catalog.types.iter().filter(|t| Model::module_of(&t.name) == module && !t.requires.types.is_empty()) {
        // one set of acceptable type names per required type (the type or one of its subtypes)
        let need: Vec<Vec<String>> = t.requires.types.iter().map(|x| model.subtypes_closure(x)).collect();
        let lacks = |i: usize| {
            format!(
                "NOT EXISTS (SELECT 1 FROM object_type x WHERE x.tenant_id=$1 AND x.object_id=ot.object_id AND x.valid_to IS NULL AND x.deleted_at IS NULL AND x.type_name = ANY(${}))",
                i + 3
            )
        };
        let cond = match t.requires.mode {
            // every acceptable name of every required type in one list: missing all of them
            i3cm_core::catalog::RequireMode::Any => lacks(0),
            i3cm_core::catalog::RequireMode::All => (0..need.len()).map(lacks).collect::<Vec<_>>().join(" OR "),
        };
        let lists: Vec<Vec<String>> = match t.requires.mode {
            i3cm_core::catalog::RequireMode::Any => vec![need.concat()],
            i3cm_core::catalog::RequireMode::All => need,
        };
        let sql = format!(
            "SELECT count(DISTINCT ot.object_id) FROM object_type ot \
             JOIN object_state st ON st.tenant_id=ot.tenant_id AND st.object_id=ot.object_id AND st.valid_to IS NULL AND st.deleted_at IS NULL \
             WHERE ot.tenant_id=$1 AND ot.type_name=$2 AND ot.valid_to IS NULL AND ot.deleted_at IS NULL AND ({cond})"
        );
        let mut params: Vec<&(dyn tokio_postgres::types::ToSql + Sync)> = vec![&tenant, &t.name];
        for l in &lists {
            params.push(l);
        }
        let n: i64 = c.query_one(&sql, &params).await.map_err(db)?.get(0);
        if n > 0 {
            out.insert(t.name.clone(), n as u64);
        }
    }
    Ok(out)
}

async fn write_profile<C: tokio_postgres::GenericClient>(
    c: &C,
    tenant: Uuid,
    p: &i3cm_core::catalog::ProfileDef,
    rows: &[RightRow],
) -> Result<()> {
    c.execute("INSERT INTO profile (tenant_id, name, guardian) VALUES ($1,$2,$3)", &[&tenant, &p.name, &guardian_of(p)])
        .await
        .map_err(db)?;
    write_rights(c, tenant, p, rows).await
}

/// How the rows of a profile an earlier package wrote (`have`) differ from the new ones
/// (`want`) in what the upgrade check reports: a condition, a minus right, a block the new rows
/// lack, and whether the old rows blocked anything.
fn replaced_rows(have: &[RightRow], want: &[RightRow]) -> (bool, bool, bool, bool) {
    let blocks = |rows: &[RightRow]| -> Vec<(Vec<String>, Vec<String>, Option<Uuid>)> {
        rows.iter().filter(|r| r.1 == "block").map(|r| (r.2.clone(), r.3.clone(), r.4)).collect()
    };
    let (old, new) = (blocks(have), blocks(want));
    (have.iter().any(|r| r.5.is_some()), have.iter().any(|r| r.1 == "-"), old.iter().any(|b| !new.contains(b)), !old.is_empty())
}

/// Write the rights and includes of a profile (after the old ones were removed).
async fn write_rights<C: tokio_postgres::GenericClient>(
    c: &C,
    tenant: Uuid,
    p: &i3cm_core::catalog::ProfileDef,
    rows: &[RightRow],
) -> Result<()> {
    for (i, sign, arts, types, room, cond) in rows {
        c.execute(
            "INSERT INTO profile_right (tenant_id, profile, idx, sign, arts, types, room_id, cond) VALUES ($1,$2,$3,$4,$5,$6,$7,$8)",
            &[&tenant, &p.name, i, sign, arts, types, room, cond],
        )
        .await
        .map_err(db)?;
    }
    let mut inc = p.includes.clone();
    inc.sort();
    for i in &inc {
        c.execute("INSERT INTO profile_include (tenant_id, profile, includes) VALUES ($1,$2,$3)", &[&tenant, &p.name, i])
            .await
            .map_err(db)?;
    }
    Ok(())
}

impl Store {
    /// Create the rooms a module declares where they are missing: its park room (a room without
    /// a parent) first, then the declared paths, parents before children. `have` holds the
    /// tenant's recorded rooms by key and is extended. Returns the paths created.
    pub(crate) async fn ensure_module_rooms(
        &self,
        sess: &mut crate::session::Session,
        kctx: &mut Ctx,
        m: &i3cm_core::catalog::Module,
        root: Uuid,
        have: &mut HashMap<String, Uuid>,
    ) -> Result<Vec<String>> {
        let tenant = kctx.tenant;
        let mut made = vec![];
        let park_key = room_key(&m.name, "park");
        if let std::collections::hash_map::Entry::Vacant(e) = have.entry(park_key) {
            let id = self.create_park_room(sess, tenant).await?;
            sess.client()
                .execute(
                    "INSERT INTO module_room (tenant_id, name, room_id, txn) VALUES ($1,$2,$3,$4)",
                    &[&tenant, e.key(), &id, &sess.txn],
                )
                .await
                .map_err(db)?;
            e.insert(id);
            made.push("park".to_string());
        }
        let mut paths: Vec<&String> = m.rooms.iter().filter(|p| p.as_str() != "park").collect();
        paths.sort_by_key(|p| p.matches('/').count());
        for p in paths {
            let key = room_key(&m.name, p);
            if have.contains_key(&key) {
                continue;
            }
            let (parent, name) = match p.rsplit_once('/') {
                Some((up, n)) => (
                    *have.get(&room_key(&m.name, up)).ok_or_else(|| {
                        BaseError::invalid("rooms.bad_path", "a room path whose parent the module does not declare")
                            .with("module", m.name.clone())
                            .with("room", p.clone())
                    })?,
                    n,
                ),
                None => (root, p.as_str()),
            };
            let id = sess
                .apply(
                    self,
                    kctx,
                    &Op::Create {
                        local: Some(format!("room:{key}")),
                        room: Some(parent.to_string()),
                        types: [("base:Room".into(), attrs(json!({"name": name})))].into(),
                        same_rooms_as: None,
                        same_whole_as: None,
                    },
                )
                .await?
                .ok_or_else(|| BaseError::internal("room not created"))?;
            sess.client()
                .execute("INSERT INTO module_room (tenant_id, name, room_id, txn) VALUES ($1,$2,$3,$4)", &[&tenant, &key, &id, &sess.txn])
                .await
                .map_err(db)?;
            have.insert(key, id);
            made.push(p.clone());
        }
        Ok(made)
    }

    /// A park room: a room that lies nowhere (its own only ancestor), like the root.
    async fn create_park_room(&self, sess: &mut crate::session::Session, tenant: Uuid) -> Result<Uuid> {
        let id = Uuid::new_v4();
        let txn = sess.txn;
        let c = sess.client();
        c.execute("INSERT INTO object (tenant_id, id, created_txn) VALUES ($1,$2,$3)", &[&tenant, &id, &txn]).await.map_err(db)?;
        c.execute("INSERT INTO object_state (tenant_id, object_id, valid_from) VALUES ($1,$2,$3)", &[&tenant, &id, &txn])
            .await
            .map_err(db)?;
        c.execute("INSERT INTO room_anc (tenant_id, room_id, anc_id, depth) VALUES ($1,$2,$2,0)", &[&tenant, &id]).await.map_err(db)?;
        c.execute(
            "INSERT INTO object_type (tenant_id, object_id, type_name, implied, valid_from) VALUES ($1,$2,'base:Room',false,$3)",
            &[&tenant, &id, &txn],
        )
        .await
        .map_err(db)?;
        let rt = type_table(self.model.require_type("base:Room")?);
        c.execute(&format!("INSERT INTO {rt} (tenant_id, object_id, valid_from) VALUES ($1,$2,$3)"), &[&tenant, &id, &txn])
            .await
            .map_err(db)?;
        let st = type_table(self.model.require_type(i3cm_core::catalog::STRUCTURE)?);
        c.execute(
            &format!("INSERT INTO {st} (tenant_id, object_id, valid_from, \"name\") VALUES ($1,$2,$3,'park')"),
            &[&tenant, &id, &txn],
        )
        .await
        .map_err(db)?;
        c.execute(
            "INSERT INTO object_change (tenant_id, object_id, txn, kind) VALUES ($1,$2,$3,0) ON CONFLICT DO NOTHING",
            &[&tenant, &id, &txn],
        )
        .await
        .map_err(db)?;
        sess.mark_wrote();
        Ok(id)
    }

    /// The assignments of a carrier's profiles at its module's park room (each right acting
    /// there): created where missing. Returns whether one was created.
    pub(crate) async fn ensure_park_assignments(
        &self,
        sess: &mut crate::session::Session,
        kctx: &mut Ctx,
        module: &str,
        cr: &i3cm_core::catalog::CarrierDef,
        id: Uuid,
        have: &HashMap<String, Uuid>,
    ) -> Result<bool> {
        let Some(park) = have.get(&room_key(module, "park")).copied() else { return Ok(false) };
        let mut made = false;
        for p in &cr.profiles {
            let has: bool = sess
                .client()
                .query_one("SELECT EXISTS (SELECT 1 FROM room_grant WHERE tenant_id=$1 AND holder=$2 AND profile=$3 AND room_id=$4 AND NOT profile_rooms)", &[&kctx.tenant, &id, p, &park])
                .await
                .map_err(db)?
                .get(0);
            if !has {
                for op in crate::order::assignment_ops(&format!("park:{}:{p}", cr.name), p, id, Some(park)) {
                    sess.apply(self, kctx, &op).await?;
                }
                made = true;
            }
        }
        Ok(made)
    }
}

/// The largest `report` of a lifecycle hook kept (serialized); a larger one is replaced by
/// `{"truncated": true, "bytes": n}`.
pub const MAX_HOOK_REPORT: usize = 16 * 1024;

/// Counts what is written to it (the serialized size of a value without building the text).
struct ByteCount(usize);

impl std::io::Write for ByteCount {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 += buf.len();
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The size of a value serialized as compact JSON, in bytes.
pub fn json_size(v: &Value) -> usize {
    let mut n = ByteCount(0);
    // writing into the counter cannot fail
    let _ = serde_json::to_writer(&mut n, v);
    n.0
}

/// A hook's `report` as the kernel keeps it: as given when at most [`MAX_HOOK_REPORT`]
/// serialized, else its size.
pub fn hook_report_kept(report: Value) -> std::result::Result<Value, usize> {
    let bytes = json_size(&report);
    if bytes > MAX_HOOK_REPORT { Err(bytes) } else { Ok(report) }
}

/// The report of one lifecycle hook (`op`) as kept: as given, or `{"truncated": true, "bytes":
/// n}` when larger than [`MAX_HOOK_REPORT`] (then `truncated` is its size). Carried in the
/// marker of a hook in sections, so a resumed run still names the hooks that reported before.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HookReport {
    pub op: String,
    pub report: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncated: Option<usize>,
}

impl HookReport {
    /// The report `report` of the hook `op`, cut to [`MAX_HOOK_REPORT`].
    pub fn new(op: &str, report: Value) -> Self {
        match hook_report_kept(report) {
            Ok(report) => HookReport { op: op.to_string(), report, truncated: None },
            Err(bytes) => HookReport { op: op.to_string(), report: json!({"truncated": true, "bytes": bytes}), truncated: Some(bytes) },
        }
    }
}

/// The reports of a module's lifecycle hooks in one activation or sync, with the hook (`on`) and
/// the versions.
#[derive(Debug, Clone)]
pub(crate) struct HookOutcome {
    on: String,
    from: Value,
    to: Value,
    reports: crate::HookReports,
}

impl HookOutcome {
    /// The module's entry in the sync report: `{"hook", "from", "to", "report"}` with the report
    /// of the last hook that gave one.
    fn entry(&self) -> Option<Value> {
        self.reports.last().map(|r| json!({"hook": self.on, "from": self.from, "to": self.to, "report": r.report}))
    }

    /// Log each report at info (a too large one with a warning); only once the order that ran
    /// the hooks is committed.
    fn log(&self, tenant: Uuid, module: &str) {
        let (on, from, to) = (&self.on, &self.from, &self.to);
        for r in &self.reports {
            let op = &r.op;
            if let Some(bytes) = r.truncated {
                tracing::warn!(%module, %tenant, hook = %on, %op, bytes, max = MAX_HOOK_REPORT, "the report of a lifecycle hook is too large; kept as truncated");
            }
            tracing::info!(%module, %tenant, hook = %on, %op, from = %from, to = %to, report = %r.report, "lifecycle hook report");
        }
    }
}

/// What `sync_modules` changed or noticed in one tenant.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct ModuleSync {
    pub tenant: Uuid,
    /// Entries like `tasks: profile tasks:assignee created`.
    pub changes: Vec<String>,
    /// Entries like `tasks: profile tasks:old is no longer defined by the module (kept)`.
    pub warnings: Vec<String>,
    /// Modules whose sync failed (each error names its `module`); nothing of them changed, the
    /// other modules were synced. A module with lifecycle hooks then answers
    /// `module.upgrade_pending` until a later sync succeeds.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed: Vec<BaseError>,
    /// Per type, operations of `activate` and `upgrade` hooks left out because the object is
    /// frozen (frozen objects keep their data; new required attributes do not reach them).
    #[serde(rename = "frozenSkipped", default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub frozen_skipped: std::collections::BTreeMap<String, u64>,
    /// Per type with `@requires` of a synced module: live objects that still carry it without
    /// what it requires once the module's hooks ran (objects from before the requirement that
    /// the upgrade did not reach, frozen ones among them). Orders on them go on; an order that
    /// changes their types must meet the requirement.
    #[serde(rename = "requiresUnmet", default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub requires_unmet: std::collections::BTreeMap<String, u64>,
    /// Parts whose whole's rights now reach them (`@partOf` without `@inheritsRights`), per
    /// module that reached a new version in the tenant (not at its first activation):
    /// `{"part", "end", "whole", "reference"}` each.
    #[serde(rename = "partsWidened", default, skip_serializing_if = "Vec::is_empty")]
    pub parts_widened: Vec<Value>,
    /// What the sync takes away from people or opens to them, as entries `{"id", "params",
    /// "description"}`: `profiles.retired` (a profile the module no longer defines; kept, its
    /// assignments act on), `block_removed` (a block the profile's new version lacks). Each is
    /// also named in `warnings`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub withdraws: Vec<Value>,
    /// Changes with an id of their own, as entries `{"id", "params", "description"}`:
    /// `types.supertype_added` (a type that became a folder type: its objects got the folder
    /// part, their items and name moved). Each is also named in `changes`.
    #[serde(rename = "changeEntries", default, skip_serializing_if = "Vec::is_empty")]
    pub change_entries: Vec<Value>,
    /// Per module whose `activate` or `upgrade` hook answered a `report` in this sync:
    /// `{"hook", "from", "to", "report"}` (the report of the hook's last answer, at most
    /// [`MAX_HOOK_REPORT`] serialized, else `{"truncated": true, "bytes": n}`). A module whose
    /// hooks gave none has no entry.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub modules: BTreeMap<String, Value>,
}

/// The tables of a catalog the running server has not loaded, brought about inside a transaction
/// that is rolled back (a dry run of an installation): the statements as an installation runs
/// them, a database of an earlier version taken over as the installation takes it over.
pub(crate) struct DrySchema {
    system: Vec<String>,
    ddl: Vec<String>,
    old: Vec<String>,
    old_whole: String,
}

impl DrySchema {
    /// From the running catalog to `new`.
    pub(crate) fn new(running: &Model, new: &Model) -> DrySchema {
        let system = crate::schema::statements(crate::schema::SYSTEM);
        let old_ddl = crate::schema::catalog_ddl(running);
        let old_whole = crate::schema_ensure::whole_hash(crate::schema::SYSTEM, &old_ddl);
        let old = system.iter().chain(&old_ddl).cloned().collect();
        DrySchema { ddl: crate::schema::catalog_ddl(new), system, old, old_whole }
    }

    /// Run the statements not applied yet in the open transaction of `c`.
    pub(crate) async fn apply<C: tokio_postgres::GenericClient>(&self, c: &C) -> Result<()> {
        use crate::schema_ensure::{self as ensure, Mode};
        let all: Vec<String> = self.system.iter().chain(&self.ddl).cloned().collect();
        if ensure::due(c, &all).await? {
            ensure::lock_xact(c).await?;
            if ensure::due(c, &self.old).await? {
                ensure::adopt(c, &self.old_whole, &self.old).await?;
            }
            Box::pin(ensure::ensure(c, &self.system, Mode::Transaction)).await?;
            Box::pin(ensure::ensure(c, &self.ddl, Mode::Transaction)).await?;
        }
        // the order's own wait for locks again (taking the lock of migrations resets it)
        c.batch_execute(&format!("SET LOCAL lock_timeout = '{}s'", crate::session::LOCK_WAIT_SECS)).await.map_err(db)?;
        Ok(())
    }
}

/// What an activation did (or a dry run of it would do), as a module sync reports it.
pub fn activation_sync(tenant: Uuid, a: &Activation, version: Option<&str>) -> ModuleSync {
    let m = &a.module;
    let mut changes: Vec<String> = a.rooms.iter().map(|r| format!("{m}: room {r} created")).collect();
    changes.extend(a.profiles.iter().map(|p| format!("{m}: profile {p} created")));
    changes.extend(a.carriers.iter().map(|c| format!("{m}: carrier {c} created")));
    if a.imprinted > 0 {
        changes.push(format!("{m}: {} objects imprinted", a.imprinted));
    }
    changes.push(format!("{m}: version {} recorded", version.unwrap_or("-")));
    ModuleSync {
        tenant,
        changes,
        warnings: a.warnings.clone(),
        frozen_skipped: a.frozen_skipped.clone(),
        requires_unmet: a.requires_unmet.clone(),
        modules: a.hook_report.iter().map(|r| (m.clone(), r.clone())).collect(),
        ..Default::default()
    }
}

impl ModuleSync {
    /// The sync as a report of the fixed form `{"changes", "withdraws", "warnings"}`: changes and
    /// warnings as texts (a warning that a withdrawal names already is left out), the modules
    /// that failed as entries `{"id", "params", "description", "hint"}` among the warnings; with
    /// `modules` (see [`ModuleSync::modules`]) when a lifecycle hook answered a `report`.
    pub fn report(&self) -> Value {
        let named: std::collections::BTreeSet<&str> =
            self.withdraws.iter().filter_map(|w| w.get("description").and_then(Value::as_str)).collect();
        let mut warnings: Vec<Value> = self.warnings.iter().filter(|w| !named.contains(w.as_str())).map(|w| json!(w)).collect();
        for e in &self.failed {
            let mut x = json!({"id": e.error_id, "params": e.params, "description": e.description});
            if let Some(h) = &e.hint {
                x["hint"] = json!(h);
            }
            warnings.push(x);
        }
        // changes with an id first, as entries; the texts they name are not repeated
        let entered: std::collections::BTreeSet<&str> =
            self.change_entries.iter().filter_map(|w| w.get("description").and_then(Value::as_str)).collect();
        let mut changes: Vec<Value> = self.change_entries.clone();
        changes.extend(self.changes.iter().filter(|c| !entered.contains(c.as_str())).map(|c| json!(c)));
        let mut r = json!({"changes": changes, "withdraws": self.withdraws, "warnings": warnings});
        // the modules whose lifecycle hooks reported something: only when there are any
        if !self.modules.is_empty() {
            r["modules"] = json!(self.modules);
        }
        r
    }
}

/// Order of two module versions by semantic versioning (`MAJOR.MINOR.PATCH`, a pre-release
/// below its release, build metadata ignored); `None` when one is missing or not a version.
pub fn version_order(a: Option<&str>, b: Option<&str>) -> Option<std::cmp::Ordering> {
    fn parse(v: &str) -> Option<([u64; 3], Vec<String>)> {
        let v = v.split('+').next()?;
        let (core, pre) = match v.split_once('-') {
            Some((c, p)) => (c, p.split('.').map(str::to_string).collect()),
            None => (v, vec![]),
        };
        let n: Vec<u64> = core.split('.').map(|x| x.parse().ok()).collect::<Option<_>>()?;
        if n.len() != 3 {
            return None;
        }
        Some(([n[0], n[1], n[2]], pre))
    }
    use std::cmp::Ordering::*;
    let (a, b) = (parse(a?)?, parse(b?)?);
    Some(a.0.cmp(&b.0).then_with(|| match (a.1.is_empty(), b.1.is_empty()) {
        (true, true) => Equal,
        (true, false) => Greater,
        (false, true) => Less,
        (false, false) => {
            for (x, y) in a.1.iter().zip(&b.1) {
                let o = match (x.parse::<u64>(), y.parse::<u64>()) {
                    (Ok(x), Ok(y)) => x.cmp(&y),
                    (Ok(_), Err(_)) => Less,
                    (Err(_), Ok(_)) => Greater,
                    _ => x.cmp(y),
                };
                if o != Equal {
                    return o;
                }
            }
            a.1.len().cmp(&b.1.len())
        }
    }))
}

impl Store {
    /// Bring every module that is active in the tenant (mandatory modules and activated ones) to
    /// the definition of the installed version: missing module rooms, profiles and carriers are
    /// created, the rights and includes of the module's profiles are set to the module's, missing
    /// profile assignments of carriers are added. Profiles of the module that the installed
    /// version no longer defines are kept and reported. Idempotent; each module in one transaction.
    ///
    /// Runs under the tenant's sync lock, taken first and held to the end, the record included
    /// (a transaction of its own that only holds the lock and writes the record): two containers
    /// never interleave their syncs of a tenant. The lock is waited for at most the lock timeout
    /// (`module_sync.lock_timeout`). A tenant whose latest record is another catalog's, by a live
    /// instance started after this one, is left as it is unless `force` (an operator's sync).
    /// Only `sync_modules_with` calls it.
    pub(crate) async fn sync_tenant_locked(&self, tenant: Uuid, force: bool) -> Result<ModuleSync> {
        let mut out = ModuleSync { tenant, ..Default::default() };
        let mut lc = self.client().await?;
        let lock = lc.transaction().await.map_err(db)?;
        self.take_sync_lock(&lock, tenant).await?;
        let rows = self.sync_rows(&*lock, tenant).await?;
        if !force && self.is_superseded(&rows) {
            drop(lock);
            self.note_open(tenant, false);
            self.note_superseded(tenant);
            out.warnings.push("superseded: a live instance started later recorded the tenant for another catalog; this one serves it as it is and does not sync it while that instance is live".into());
            return Ok(out);
        }
        // what the sync works from, read with the tenant held
        let root: Uuid = lock.query_one("SELECT root_room FROM tenant WHERE id=$1", &[&tenant]).await.map_err(db)?.get(0);
        let development: bool =
            lock.query_opt("SELECT development FROM tenant WHERE id=$1", &[&tenant]).await.map_err(db)?.map(|r| r.get(0)).unwrap_or(false);
        let inactive = self.inactive_modules_in(&*lock, tenant, development).await?;
        let todo: Vec<_> = self.model.catalog.modules.iter().filter(|m| !inactive.contains(&m.name)).cloned().collect();
        // a module after the modules it requires, otherwise in the catalog's order
        let mut todo = requires_first(todo);
        // a mandatory module (or one a mandatory module brings) whose requirement is held in this
        // sync is held too, instead of running on without it
        let defaults = self.model.default_modules_in(development);
        // a module whose lifecycle hooks reach a module still waiting for its own (its hooks on
        // the types written, a call) fails with `module.upgrade_pending`; it is tried again once
        // another module of the same sync committed, as long as that makes progress
        let mut failed: Vec<BaseError> = vec![];
        loop {
            let mut again = vec![];
            let mut waiting = vec![];
            let mut committed = false;
            for m in todo {
                if defaults.contains(&m.name) {
                    let held_req = m
                        .requires
                        .iter()
                        .find(|r| failed.iter().any(|e| e.params.get("module").and_then(Value::as_str) == Some(r.as_str())));
                    if let Some(r) = held_req {
                        failed.push(
                            BaseError::new(
                                ErrorKind::Unavailable,
                                "module.requirement_held",
                                format!("{}: held because the module it requires, {r}, is held in this tenant", m.name),
                            )
                            .with("module", m.name.clone())
                            .with("requires", r.clone()),
                        );
                        continue;
                    }
                }
                // a type that became a folder type: its objects get the folder part first, in
                // pages of their own (the module's hooks may read them as folders)
                let synced = match self.move_late_folders(tenant, &m).await {
                    Ok(entries) => {
                        for e in entries {
                            if let Some(d) = e.get("description").and_then(Value::as_str) {
                                out.changes.push(d.to_string());
                            }
                            out.change_entries.push(e);
                        }
                        self.sync_module(tenant, &m, root, &inactive, development, &mut out, None).await
                    }
                    Err(e) => Err(e),
                };
                match synced {
                    Ok(c) => committed |= c,
                    // no connection in time, a fault of the database: the sync failed as a whole;
                    // the tenant stays closed and is tried again (modules committed so far stay),
                    // unless the same module failed it so `STRIKES` times in a row: then it is held
                    // a fault the module's statements can cause counts against the module: after
                    // `STRIKES` in a row it is held; a full pool, a lost connection or missing
                    // resources never strike it (`during` names where it happened)
                    Err(e) if crate::sync_gate::strikes_module(&e) && self.struck_out(tenant, &m.name) => {
                        failed.push(e.with("module", m.name.clone()).with("strikes", crate::sync_gate::STRIKES));
                    }
                    Err(e) if crate::sync_gate::strikes_module(&e) => return Err(e.with("module", m.name.clone())),
                    Err(e) if crate::sync_gate::whole_sync_failure(&e) => return Err(e.with("during", m.name.clone())),
                    Err(e) if e.error_id == "module.upgrade_pending" => {
                        let waits = e.params.get("module").cloned().unwrap_or(Value::Null);
                        waiting.push(e.with("waitsFor", waits).with("module", m.name.clone()));
                        again.push(m);
                    }
                    Err(e) => failed.push(e.with("module", m.name.clone())),
                }
            }
            if again.is_empty() || !committed {
                failed.append(&mut waiting);
                break;
            }
            todo = again;
        }
        out.failed = failed;
        // agents a person invited that hold a profile they never act with (it gained `grant`,
        // became a guardian profile): named, so that their sponsors can shorten the copy
        out.warnings.extend(self.agents_with_excluded_profiles(&*lock, tenant).await?);
        // a warning may be noted again when a module is tried again
        let mut seen = std::collections::HashSet::new();
        out.warnings.retain(|w| seen.insert(w.clone()));
        // the tenant opens for the running catalog; a failed module or one waiting for module
        // code stays blocked and makes the record incomplete (repeated at the next start)
        let complete = out.failed.is_empty() && !out.warnings.iter().any(|w| w.ends_with(WAIT_FOR_CODE));
        let held: Vec<(String, String)> = out
            .failed
            .iter()
            .filter_map(|e| e.params.get("module").and_then(Value::as_str).map(|m| (m.to_string(), e.error_id.clone())))
            .collect();
        // placement rules that changed are applied to the stock once the modules are synced (a
        // module that failed its sync keeps its old rules and waits); until their run is done the
        // record stays incomplete, so that a run cut short (a stop, a crash) is taken up again by
        // the next start or retry
        let skip: Vec<String> =
            out.failed.iter().filter_map(|e| e.params.get("module").and_then(Value::as_str).map(str::to_string)).collect();
        let rules_wait = !self.pending_rules_on(&*lock, tenant).await?.iter().all(|m| skip.contains(m));
        self.record_sync_on(&*lock, tenant, &held, complete && !rules_wait).await?;
        lock.commit().await.map_err(db)?;
        drop(lc);
        // tokens and invitations of an earlier version waited for the park room of base
        if let Err(e) = self.migrate_credentials_now().await {
            tracing::warn!(tenant = %tenant, error_id = %e.error_id, error = %e.description, "tokens and invitations of an earlier version were not moved into objects");
        }
        // so did generators and the settings of the tenant (a new tenant gets its settings object here)
        if let Err(e) = self.migrate_generators_now().await {
            tracing::warn!(tenant = %tenant, error_id = %e.error_id, error = %e.description, "generators of an earlier version were not moved into objects");
        }
        if let Err(e) = self.migrate_tenant_settings_now().await {
            tracing::warn!(tenant = %tenant, error_id = %e.error_id, error = %e.description, "the settings of the tenant did not become an object");
        }
        self.note_open(tenant, !complete || rules_wait);
        if !rules_wait {
            return Ok(out);
        }
        // in batches that each take the sync lock; a run that fails holds its module
        let (changes, mut broke) = self.run_pending_rules(tenant, &skip).await;
        out.changes.extend(changes);
        let ran = broke.is_empty();
        out.failed.append(&mut broke);
        let held: Vec<(String, String)> = out
            .failed
            .iter()
            .filter_map(|e| e.params.get("module").and_then(Value::as_str).map(|m| (m.to_string(), e.error_id.clone())))
            .collect();
        let complete = complete && ran;
        let mut lc = self.client().await?;
        let lock = lc.transaction().await.map_err(db)?;
        self.take_sync_lock(&lock, tenant).await?;
        self.record_sync_on(&*lock, tenant, &held, complete).await?;
        lock.commit().await.map_err(db)?;
        self.note_open(tenant, !complete);
        Ok(out)
    }

    /// Sync one module in a tenant, in a transaction of its own; `Ok(true)` when it changed
    /// something (committed), `Err` when it failed (nothing of it changed). With `dry` (a dry run
    /// of an installation) the transaction first brings the tables to the catalog of this store
    /// and is rolled back at the end: the same checks and the same report, nothing kept, no
    /// lifecycle hook run.
    #[allow(clippy::too_many_arguments)]
    async fn sync_module(
        &self,
        tenant: Uuid,
        m: &i3cm_core::catalog::Module,
        root: Uuid,
        inactive: &std::collections::BTreeSet<String>,
        development: bool,
        out: &mut ModuleSync,
        dry: Option<&DrySchema>,
    ) -> Result<bool> {
        let name = m.name.clone();
        let mut gctx = Ctx {
            tenant,
            subject: Subject {
                account: Uuid::nil(),
                carriers: vec![],
                rights: HashMap::new(),
                assigned_rooms: vec![],
                profiles: Default::default(),
                guardian: true,
                drone: false,
                root: Uuid::nil(),
                personal: Uuid::nil(),
                unnarrowed: None,
                protected: vec![],
                protect_hit: Default::default(),
            },
            root,
            inactive: inactive.clone(),
            development,
            operator: false,
            time_zone: None,
            search_configs: None,
            hides: false,
            show_hidden: false,
            hide_limit: None,
            order: Default::default(),
            requested: false,
            delegated: None,
            pane_op: None,
            module_code: None,
            session: false,
            personal_tool: false,
            token: None,
        };
        let mut sess =
            self.begin(&gctx, &crate::session::Audit { module: Some(name.clone()), function: Some("sync".into()), tool: None }).await?;
        if let Some(d) = dry
            && let Err(e) = d.apply(sess.client()).await
        {
            sess.abort().await;
            return Err(e);
        }
        // a dry run names the objects that would become folders (the move itself runs before
        // the module's sync, in pages of its own)
        if dry.is_some() {
            match self.late_folder_counts(sess.client(), tenant, m).await {
                Ok(counts) => {
                    for e in Self::late_folder_dry_entries(&name, &counts) {
                        if let Some(d) = e.get("description").and_then(Value::as_str) {
                            out.changes.push(d.to_string());
                        }
                        out.change_entries.push(e);
                    }
                }
                Err(e) => {
                    sess.abort().await;
                    return Err(e);
                }
            }
        }
        // the tenant's sync lock is held by the caller for the whole sync; a module held after an
        // earlier failure is released in its own transaction (back with a rollback), so its own
        // lifecycle hooks are not refused as held, and the release alone is a change to commit
        let released = self.release_held_on(sess.client(), tenant, &name).await?;
        // what exists, read with the tenant held
        let (have_rooms, have_profiles, have_carriers) = {
            let c = sess.client();
            let have_rooms: HashMap<String, Uuid> = c
                .query("SELECT name, room_id FROM module_room WHERE tenant_id=$1", &[&tenant])
                .await
                .map_err(db)?
                .iter()
                .map(|r| (r.get(0), r.get(1)))
                .collect();
            let have_profiles: Vec<String> = c
                .query("SELECT name FROM profile WHERE tenant_id=$1 AND name LIKE $2", &[&tenant, &format!("{name}:%")])
                .await
                .map_err(db)?
                .iter()
                .map(|r| r.get(0))
                .collect();
            let have_carriers: HashMap<String, Uuid> = c
                .query("SELECT name, account FROM module_carrier WHERE tenant_id=$1 AND module=$2", &[&tenant, &name])
                .await
                .map_err(db)?
                .iter()
                .map(|r| (r.get(0), r.get(1)))
                .collect();
            (have_rooms, have_profiles, have_carriers)
        };
        for p in &have_profiles {
            if !m.profiles.iter().any(|d| &d.name == p) {
                let text = format!("{name}: profile {p} is no longer defined by the module (kept)");
                out.withdraws.push(json!({"id": "profiles.retired", "params": {"module": name, "profile": p}, "description": text}));
                out.warnings.push(text);
            }
        }
        let mut withdraws: Vec<Value> = vec![];
        let mut warnings: Vec<String> = vec![];
        let res = async {
            let mut changes = vec![];
            if released {
                changes.push(format!("{name}: released after an earlier failed sync"));
            }
            let mut room_ids = have_rooms.clone();
            for r in self.ensure_module_rooms(&mut sess, &mut gctx, m, root, &mut room_ids).await? {
                changes.push(format!("{name}: room {r} created"));
            }
            for p in &m.profiles {
                // a room found nowhere refuses the sync instead of landing on root
                let want: Vec<RightRow> = profile_rows(m, p, root, &room_ids)?;
                let c = sess.client();
                let mut want_inc = p.includes.clone();
                want_inc.sort();
                if !have_profiles.contains(&p.name) {
                    write_profile(c, tenant, p, &want).await?;
                    changes.push(format!("{name}: profile {} created", p.name));
                    continue;
                } else {
                    let have: Vec<RightRow> = c
                        .query("SELECT idx, sign, arts, types, room_id, cond FROM profile_right WHERE tenant_id=$1 AND profile=$2 ORDER BY idx", &[&tenant, &p.name])
                        .await
                        .map_err(db)?
                        .iter()
                        .map(|r| (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4), r.get(5)))
                        .collect();
                    let mut have_inc: Vec<String> =
                        c.query("SELECT includes FROM profile_include WHERE tenant_id=$1 AND profile=$2", &[&tenant, &p.name]).await.map_err(db)?.iter().map(|r| r.get(0)).collect();
                    have_inc.sort();
                    let guardian: bool = c.query_one("SELECT guardian FROM profile WHERE tenant_id=$1 AND name=$2", &[&tenant, &p.name]).await.map_err(db)?.get(0);
                    if have == want && have_inc == want_inc && guardian == guardian_of(p) {
                        continue;
                    }
                    // rows of an earlier package with a condition or a minus right gave nothing
                    // since 0.12; replaced, the profile's assignments act without them. A block
                    // the new package no longer has opens to others what it kept from them.
                    // Recorded for the operator (`upgrade-012` lists it until accepted).
                    // plain values only across the awaits below (the sync's future stays small)
                    let (condition, minus, block_removed, had_blocks) = replaced_rows(&have, &want);
                    if condition || minus || block_removed {
                        let blocks = minus || had_blocks;
                        let reason = if condition {
                            "condition"
                        } else if minus {
                            "minus"
                        } else {
                            "block_removed"
                        };
                        c.execute(
                            "INSERT INTO profile_replaced (tenant_id, profile, reason, blocks) VALUES ($1,$2,$3,$4) ON CONFLICT (tenant_id, profile) DO NOTHING",
                            &[&tenant, &p.name, &reason, &blocks],
                        )
                        .await
                        .map_err(db)?;
                        warnings.push(format!(
                            "{name}: profile {} had a condition, a minus right or a block its new version lacks; its assignments now act without it (upgrade-012 lists them)",
                            p.name
                        ));
                        if block_removed {
                            withdraws.push(json!({"id": "block_removed", "params": {"module": name, "profile": p.name},
                                "description": format!("{name}: profile {}: a block its new version lacks no longer keeps others out", p.name)}));
                        }
                    }
                    c.execute("UPDATE profile SET guardian=$3 WHERE tenant_id=$1 AND name=$2", &[&tenant, &p.name, &guardian_of(p)]).await.map_err(db)?;
                    c.execute("DELETE FROM profile_right WHERE tenant_id=$1 AND profile=$2", &[&tenant, &p.name]).await.map_err(db)?;
                    c.execute("DELETE FROM profile_include WHERE tenant_id=$1 AND profile=$2", &[&tenant, &p.name]).await.map_err(db)?;
                    changes.push(format!("{name}: profile {} updated", p.name));
                }
                write_rights(c, tenant, p, &want).await?;
            }
            for cr in &m.carriers {
                let owner: Option<String> = sess
                    .client()
                    .query_opt("SELECT module FROM module_carrier WHERE tenant_id=$1 AND name=$2", &[&tenant, &cr.name])
                    .await
                    .map_err(db)?
                    .map(|r| r.get(0));
                if let Some(o) = owner.filter(|o| o != &name) {
                    warnings.push(format!("{name}: carrier {} belongs to module {o} (skipped)", cr.name));
                    continue;
                }
                let id = match have_carriers.get(&cr.name) {
                    Some(id) => *id,
                    None => {
                        let id = sess
                            .apply(self, &mut gctx, &Op::Create { local: Some(format!("carrier:{}", cr.name)), room: None, types: [("base:AgentAccount".into(), attrs(json!({"login": cr.name, "purpose": format!("module {name}")})))].into(), same_rooms_as: None, same_whole_as: None })
                            .await?
                            .ok_or_else(|| BaseError::internal("carrier not created"))?;
                        sess.client()
                            .execute("INSERT INTO module_carrier (tenant_id, module, name, account, txn) VALUES ($1,$2,$3,$4,$5)", &[&tenant, &name, &cr.name, &id, &sess.txn])
                            .await
                            .map_err(db)?;
                        changes.push(format!("{name}: carrier {} created", cr.name));
                        id
                    }
                };
                for p in &cr.profiles {
                    let has: bool = sess
                        .client()
                        .query_one("SELECT EXISTS (SELECT 1 FROM room_grant WHERE tenant_id=$1 AND holder=$2 AND profile=$3 AND profile_rooms)", &[&tenant, &id, p])
                        .await
                        .map_err(db)?
                        .get(0);
                    if !has {
                        for op in crate::order::assignment_ops(&format!("assign:{}:{p}", cr.name), p, id, None) {
                            sess.apply(self, &mut gctx, &op).await?;
                        }
                        changes.push(format!("{name}: carrier {} assigned {p}", cr.name));
                    }
                }
                if self.ensure_park_assignments(&mut sess, &mut gctx, &name, cr, id, &room_ids).await? {
                    changes.push(format!("{name}: carrier {} assigned at the park room", cr.name));
                }
            }
            // lifecycle: a module first seen here runs its `activate` hooks (a mandatory module
            // in a new tenant, a module active before versions were recorded), a changed
            // version its `upgrade` hooks; without module code the version waits unrecorded
            let had: Option<Option<String>> =
                sess.client().query_opt("SELECT version FROM module_version WHERE tenant_id=$1 AND name=$2", &[&tenant, &name]).await.map_err(db)?.map(|r| r.get(0));
            let life = match &had {
                None => Some(("activate", json!({ "on": "activate", "module": name, "version": m.version }))),
                Some(v) if *v != m.version => match version_order(v.as_deref(), m.version.as_deref()) {
                    // a recorded version above the installed one: an older container of a
                    // rolling deploy; no hook runs and the record stays
                    Some(std::cmp::Ordering::Greater) => {
                        warnings.push(format!(
                            "{name}: recorded version {} is newer than the installed {}: no hook runs, the record stays",
                            v.as_deref().unwrap_or("-"),
                            m.version.as_deref().unwrap_or("-")
                        ));
                        None
                    }
                    Some(std::cmp::Ordering::Equal) => None,
                    _ => Some(("upgrade", json!({ "on": "upgrade", "module": name, "from": v, "to": m.version }))),
                },
                Some(_) => None,
            };
            // a hook in sections that did not end (the process stopped): it continues from its note
            let marker: Option<Value> =
                sess.client().query_opt("SELECT sections FROM module_version WHERE tenant_id=$1 AND name=$2", &[&tenant, &name]).await.map_err(db)?.and_then(|r| r.get(0));
            // the version changed again meanwhile: the new code's hooks start from the beginning
            let marker = match marker {
                Some(_) if life.is_some() => {
                    self.mark_sections(sess.client(), tenant, &name, None).await?;
                    changes.push(format!("{name}: a lifecycle hook in sections of an earlier version was dropped; this version's hooks run from the start"));
                    None
                }
                m => m,
            };
            let (life, resumed) = match (life, marker) {
                (None, Some(mk)) => {
                    let on = if mk.get("on").and_then(Value::as_str) == Some("activate") { "activate" } else { "upgrade" };
                    let mut params = mk.get("params").cloned().unwrap_or_else(|| json!({}));
                    if let Some(o) = params.as_object_mut() {
                        o.insert("state".into(), mk.get("state").cloned().unwrap_or(Value::Null));
                        o.insert("section".into(), mk.get("section").cloned().unwrap_or(Value::Null));
                        o.insert("resume".into(), mk.get("op").cloned().unwrap_or(Value::Null));
                        // the reports of the hooks that ended before the one in sections
                        o.insert("reports".into(), mk.get("reports").cloned().unwrap_or_else(|| json!([])));
                    }
                    (Some((on, params)), true)
                }
                (l, _) => (l, false),
            };
            if resumed && self.order_runner().is_some() {
                self.mark_sections(sess.client(), tenant, &name, None).await?;
                changes.push(format!("{name}: lifecycle hook continued in sections"));
                return Ok::<_, BaseError>((changes, life, false));
            }
            let life = match life {
                Some((on, _)) if dry.is_none() && self.has_lifecycle(&name, on) && self.order_runner().is_none() => {
                    warnings.push(format!("{name}: {on}{WAIT_FOR_CODE}"));
                    None
                }
                Some(l) => {
                    sess.client()
                        .execute("INSERT INTO module_version (tenant_id, name, version, txn) VALUES ($1,$2,$3,$4) ON CONFLICT (tenant_id, name) DO UPDATE SET version=EXCLUDED.version, txn=EXCLUDED.txn", &[&tenant, &name, &m.version, &sess.txn])
                        .await
                        .map_err(db)?;
                    changes.push(match &had {
                        Some(v) => format!("{name}: version {} after {}", m.version.as_deref().unwrap_or("-"), v.as_deref().unwrap_or("-")),
                        None => format!("{name}: version {} recorded", m.version.as_deref().unwrap_or("-")),
                    });
                    Some(l)
                }
                None => None,
            };
            // the module, its profiles and what it registered, as objects: written where missing
            // (a tenant of an earlier version), brought to the package where they differ
            let (wrote, mut notes) = self.mirror_module(&mut sess, &mut gctx, m).await?;
            if wrote {
                changes.push(format!("{name}: module records written"));
            }
            warnings.append(&mut notes);
            // a new version of the module (not its first activation in the tenant): the parts its
            // whole's rights reach now that it did not declare so (`@inheritsRights`) are listed
            let widen = matches!(life, Some(("upgrade", _)));
            Ok::<_, BaseError>((changes, life, widen))
        }
        .await;
        out.warnings.append(&mut warnings);
        out.withdraws.append(&mut withdraws);
        // a module that fails is reported and left as it was; the other modules go on
        match res {
            Ok((changes, _, _)) if changes.is_empty() => {
                sess.abort().await;
                Ok(false)
            }
            Ok((changes, life, widen)) => {
                let widened = if widen { self.parts_widened(&name) } else { vec![] };
                let sess = match life {
                    // module code may reach beyond the transaction: not in a dry run
                    Some((on, _)) if dry.is_some() => {
                        if self.has_lifecycle(&name, on) {
                            out.warnings.push(format!("{name}: {on} hooks are not run in a dry run"));
                        }
                        Ok((sess, None))
                    }
                    Some((on, params)) => self.run_lifecycle(sess, tenant, &name, on, params).await,
                    None => Ok((sess, None)),
                };
                let (mut sess, hooks) = sess?;
                sess.mark_wrote();
                let skipped = sess.frozen_skipped().clone();
                let unmet = match requires_unmet(sess.client(), &self.model, tenant, &name).await {
                    Ok(u) => u,
                    Err(e) => {
                        sess.abort().await;
                        return Err(e);
                    }
                };
                sess.finish(self, &mut gctx, dry.is_none()).await?;
                for (t, n) in skipped {
                    *out.frozen_skipped.entry(t).or_default() += n;
                }
                out.requires_unmet.extend(unmet);
                out.parts_widened.extend(widened);
                out.changes.extend(changes);
                // the hooks' reports once their work is committed
                if let Some(h) = hooks {
                    h.log(tenant, &name);
                    if let Some(r) = h.entry() {
                        out.modules.insert(name.clone(), r);
                    }
                }
                // searchable attributes, display names or imprinted types may have changed
                if dry.is_none() {
                    self.reindex_module(tenant, &name).await;
                }
                Ok(true)
            }
            Err(e) => {
                sess.abort().await;
                Err(e)
            }
        }
    }

    /// The dry run of an installation that brings `model` (the catalog as the next start would
    /// load it): per tenant in which the module `module` is active under that catalog (activated,
    /// mandatory, or required by such a module), the module's sync as the next start would run
    /// it, as `{"tenant", "name", "report"}` (see [`ModuleSync::report`]). Each tenant's sync runs
    /// in a transaction of its own that first brings the tables to `model` and is rolled back:
    /// nothing is kept. Module code does not run (no lifecycle hooks, no hooks of orders).
    pub async fn install_dry_run(&self, model: Model, module: &str) -> Result<Vec<Value>> {
        let schema = DrySchema::new(&self.model, &model);
        let dry = self.for_dry_run(model)?;
        let m = dry
            .model
            .catalog
            .modules
            .iter()
            .find(|m| m.name == module)
            .cloned()
            .ok_or_else(|| BaseError::not_found("module.not_installed", "module is not installed").with("module", module))?;
        let tenants: Vec<(Uuid, String, Uuid, bool)> = {
            let c = self.client().await?;
            c.query("SELECT id, name, root_room, development FROM tenant ORDER BY name", &[])
                .await
                .map_err(db)?
                .iter()
                .map(|r| (r.get(0), r.get(1), r.get(2), r.get(3)))
                .collect()
        };
        let mut out = vec![];
        for (tenant, name, root, development) in tenants {
            let inactive = {
                let c = dry.client().await?;
                dry.inactive_modules_in(&**c, tenant, development).await?
            };
            if inactive.contains(module) {
                continue;
            }
            let mut s = ModuleSync { tenant, ..Default::default() };
            if let Err(e) = Box::pin(dry.sync_module(tenant, &m, root, &inactive, development, &mut s, Some(&schema))).await {
                // a fault of the database is the dry run's own, not the module's
                if crate::sync_gate::whole_sync_failure(&e) {
                    return Err(e);
                }
                s.failed.push(e.with("module", module.to_string()));
            }
            out.push(json!({"tenant": tenant, "name": name, "report": s.report()}));
        }
        Ok(out)
    }

    /// `sync_modules` for every tenant whose sync for the running catalog is not complete (server
    /// start), through the queue of this process: requested tenants go first.
    pub async fn sync_modules_all(&self) -> Result<Vec<ModuleSync>> {
        self.sync_modules_all_with(false).await
    }

    /// An operator's sync of one tenant by name (repeat a failed sync): through the queue, at the
    /// front, forced (also when a container started later recorded another catalog).
    pub async fn sync_modules_named(&self, tenant: &str) -> Result<ModuleSync> {
        let c = self.client().await?;
        let id: Uuid = c
            .query_opt("SELECT id FROM tenant WHERE name=$1", &[&tenant])
            .await
            .map_err(db)?
            .map(|r| r.get(0))
            .ok_or_else(|| BaseError::not_found("tenant.not_found", "no such tenant").with("tenant", tenant))?;
        drop(c);
        self.sync_modules_forced(id).await
    }
}

impl Store {
    /// The references of a module whose part now takes every right on its whole although the
    /// module did not declare `@inheritsRights` (`rightsWidened` in the catalog): `{"part",
    /// "end", "whole", "reference"}` each.
    pub fn parts_widened(&self, module: &str) -> Vec<Value> {
        parts_widened_of(&self.model, Some(module))
    }
}

/// [`Store::parts_widened`] of one module, or of every module of the catalog (`None`).
pub fn parts_widened_of(model: &Model, module: Option<&str>) -> Vec<Value> {
    model
        .catalog
        .references
        .iter()
        .filter(|r| r.rights_widened && module.is_none_or(|m| Model::module_of(&r.holder.type_name) == m))
        .map(|r| json!({"part": r.holder.type_name, "end": r.holder.end, "whole": r.target.type_name, "reference": r.name}))
        .collect()
}

/// Whether a profile is stored as guardian: only profiles of the module base are (the catalog
/// check and the loader refuse others before; this is the last safeguard).
pub(crate) fn guardian_of(p: &i3cm_core::catalog::ProfileDef) -> bool {
    p.guardian && i3cm_core::Model::module_of(&p.name) == "base"
}

/// `installed_at` as UTC text (RFC 3339).
const INSTALLED_UTC: &str = r#"to_char(installed_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS"Z"')"#;

#[cfg(test)]
mod guardian_tests {
    use super::guardian_of;
    use i3cm_core::catalog::ProfileDef;

    #[test]
    fn only_profiles_of_base_are_stored_as_guardian() {
        let p = |name: &str| ProfileDef {
            name: name.into(),
            guardian: true,
            includes: vec![],
            rights: vec![],
            self_service: None,
            assign: None,
        };
        assert!(guardian_of(&p("base:admin")));
        assert!(!guardian_of(&p("crm:boss")), "a module's guardian profile is stored without guardian");
        assert!(!guardian_of(&ProfileDef { guardian: false, ..p("base:admin") }));
    }
}

/// The modules in the order a sync takes them: each after the modules of the list it requires,
/// otherwise in the given order (a cycle in `requires` keeps the given order for its members).
fn requires_first(modules: Vec<i3cm_core::catalog::Module>) -> Vec<i3cm_core::catalog::Module> {
    fn visit(i: usize, modules: &[i3cm_core::catalog::Module], seen: &mut Vec<bool>, order: &mut Vec<usize>) {
        if seen[i] {
            return;
        }
        seen[i] = true;
        for r in &modules[i].requires {
            if let Some(j) = modules.iter().position(|m| &m.name == r) {
                visit(j, modules, seen, order);
            }
        }
        order.push(i);
    }
    let mut seen = vec![false; modules.len()];
    let mut order = Vec::with_capacity(modules.len());
    for i in 0..modules.len() {
        visit(i, &modules, &mut seen, &mut order);
    }
    let mut slots: Vec<Option<i3cm_core::catalog::Module>> = modules.into_iter().map(Some).collect();
    order.into_iter().filter_map(|i| slots[i].take()).collect()
}

#[cfg(test)]
mod requires_first_tests {
    use super::requires_first;
    use i3cm_core::catalog::Module;

    fn module(name: &str, requires: &[&str]) -> Module {
        let mut m: Module =
            serde_json::from_value(serde_json::json!({"name": name, "requires": [], "rooms": [], "profiles": [], "i18n": {}})).unwrap();
        m.requires = requires.iter().map(|r| r.to_string()).collect();
        m
    }

    fn names(ms: Vec<Module>) -> Vec<String> {
        ms.into_iter().map(|m| m.name).collect()
    }

    #[test]
    fn a_module_comes_after_what_it_requires_and_a_cycle_ends() {
        let ms = vec![module("base", &[]), module("example", &["base", "fibu"]), module("fibu", &["base"]), module("tasks", &["base"])];
        assert_eq!(names(requires_first(ms)), ["base", "fibu", "example", "tasks"]);
        let ms = vec![module("a", &["b"]), module("b", &["a"]), module("c", &["c"])];
        assert_eq!(names(requires_first(ms)), ["b", "a", "c"]);
    }
}

#[cfg(test)]
mod hook_report_tests {
    use super::{HookReport, MAX_HOOK_REPORT, hook_report_kept, json_size};
    use serde_json::{Value, json};

    /// A JSON string of `n` bytes serialized (the quotes count).
    fn of_size(n: usize) -> Value {
        Value::String("x".repeat(n - 2))
    }

    #[test]
    fn a_report_is_kept_up_to_16_kib_serialized() {
        assert_eq!(MAX_HOOK_REPORT, 16384);
        assert_eq!(json_size(&of_size(16384)), 16384);
        assert_eq!(json_size(&json!({"a": [1, "b"]})), json!({"a": [1, "b"]}).to_string().len());
        assert_eq!(hook_report_kept(of_size(16384)), Ok(of_size(16384)));
        assert_eq!(hook_report_kept(of_size(16385)), Err(16385));
        let r = HookReport::new("setup", of_size(16385));
        assert_eq!((r.report, r.truncated), (json!({"truncated": true, "bytes": 16385}), Some(16385)));
        let r = HookReport::new("setup", json!({"created": 1}));
        assert_eq!((r.report, r.truncated), (json!({"created": 1}), None));
    }

    /// A report carried in the marker of a hook in sections comes back as it was.
    #[test]
    fn a_report_survives_the_sections_marker() {
        let reports = vec![HookReport::new("a", json!({"n": 1})), HookReport::new("b", of_size(20000))];
        let back: Vec<HookReport> = serde_json::from_value(json!(reports)).unwrap();
        assert_eq!(back, reports);
    }
}
