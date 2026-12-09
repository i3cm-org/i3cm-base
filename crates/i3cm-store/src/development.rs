//! Switching an existing tenant to development mode: per tenant, one way.
//!
//! - Only on an instance that allows development tenants (`I3CM_ALLOW_DEVELOPMENT`,
//!   `tenant.development_not_allowed` otherwise), never for the operator tenant
//!   (`tenant.development_operator`), and only with the tenant's name as confirmation
//!   (`tenant.development_not_confirmed`).
//! - It never goes back: a request to switch development mode off is `tenant.development_one_way`.
//!   What was written under development mode (unsigned module code, sources checked in the
//!   studio, schedules run on demand, office calls let through without a valid proof) cannot be
//!   told apart afterwards from what was written before, so the tenant's data as a whole can no
//!   longer be taken as production data.
//! - The switch and its audit line are one transaction in the tenant (`tenant.development_on`,
//!   function `cli` or `operator`); an operator person or the operator secret also leaves a line
//!   in the operator tenant. A tenant that is a development tenant already stays as it is
//!   (`unchanged`), audited as well; the module sync below runs again, so that repeating the
//!   switch completes one cut short before its sync.
//! - Afterwards the modules mandatory in development tenants are synced into the tenant at once
//!   (rooms, profiles, carriers), as for a new development tenant; a sync that fails is repeated
//!   at the next start and named in the warnings.

use crate::Store;
use crate::context::db;
use crate::operator::OperatorCaller;
use chrono::{DateTime, Utc};
use i3cm_core::{BaseError, Result};
use serde_json::Value;
use uuid::Uuid;

/// The audit action of the switch.
pub const ACTION: &str = "tenant.development_on";

/// Who switches: the command line on the host (the user running it) or an operator route.
#[derive(Debug, Clone, Copy)]
pub enum SwitchBy<'a> {
    Cli { user: &'a str },
    Operator(&'a OperatorCaller),
}

impl SwitchBy<'_> {
    fn function(&self) -> &'static str {
        match self {
            SwitchBy::Cli { .. } => "cli",
            SwitchBy::Operator(_) => "operator",
        }
    }

    fn tool(&self) -> String {
        match self {
            SwitchBy::Cli { user } => format!("cli:{user}"),
            SwitchBy::Operator(c) => c.actor(),
        }
    }
}

/// What the switch answers.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DevelopmentSwitch {
    pub id: Uuid,
    pub name: String,
    /// Always `true`: development mode is never switched off.
    pub development: bool,
    /// When the tenant became a development tenant (its creation, for one created as such).
    pub development_since: Option<DateTime<Utc>>,
    /// The tenant was a development tenant already; nothing changed.
    pub unchanged: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

pub fn one_way() -> BaseError {
    BaseError::conflict(
        "tenant.development_one_way",
        "development mode is never switched off: data written under it cannot be trusted as production data",
    )
}

pub fn not_allowed() -> BaseError {
    BaseError::conflict(
        "tenant.development_not_allowed",
        "development tenants are not allowed on this instance (operator: I3CM_ALLOW_DEVELOPMENT=true)",
    )
}

/// Whether a yes/no setting is on (`true`, `1`, `yes`); the server refuses other values at start.
pub(crate) fn env_on(name: &str) -> bool {
    std::env::var(name)
        .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "true" | "1" | "yes"))
        .unwrap_or(false)
}

impl Store {
    /// Whether the instance allows development tenants (`I3CM_ALLOW_DEVELOPMENT`, read when
    /// connecting).
    pub fn development_allowed(&self) -> bool {
        self.allow_development
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Set whether the instance allows development tenants (the server sets the checked value of
    /// `I3CM_ALLOW_DEVELOPMENT`; tests set it directly).
    pub fn set_development_allowed(&self, on: bool) {
        self.allow_development
            .store(on, std::sync::atomic::Ordering::Relaxed);
    }

    /// When the tenant became a development tenant; `None` for an ordinary tenant.
    pub async fn development_since(&self, tenant: Uuid) -> Result<Option<DateTime<Utc>>> {
        let c = self.client().await?;
        Ok(c.query_opt(
            "SELECT development_since FROM tenant WHERE id=$1 AND development",
            &[&tenant],
        )
        .await
        .map_err(db)?
        .and_then(|r| r.get(0)))
    }

    /// Switch `tenant` to development mode (`on`; `false` is always `tenant.development_one_way`).
    /// `confirm` must be the tenant's name unless the tenant is a development tenant already.
    /// See the module docs for the checks, the audit and the module sync that follows.
    pub async fn switch_to_development(
        &self,
        by: SwitchBy<'_>,
        tenant: Uuid,
        on: bool,
        confirm: Option<&str>,
    ) -> Result<DevelopmentSwitch> {
        if !on {
            return Err(one_way().with("tenant", tenant.to_string()));
        }
        let (name, development, operator, since, root): (
            String,
            bool,
            bool,
            Option<DateTime<Utc>>,
            Uuid,
        ) = {
            let c = self.client().await?;
            let r = c
                .query_opt("SELECT name, development, operator, development_since, root_room FROM tenant WHERE id=$1", &[&tenant])
                .await
                .map_err(db)?
                .ok_or_else(|| BaseError::not_found("tenant.not_found", "unknown tenant").with("tenant", tenant.to_string()))?;
            (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4))
        };
        if !self.development_allowed() {
            return Err(not_allowed().with("name", name.as_str()));
        }
        if operator {
            return Err(BaseError::conflict(
                "tenant.development_operator",
                "the operator tenant is never a development tenant",
            )
            .with("name", name.as_str()));
        }
        let target = format!("{tenant} {name}");
        if development {
            self.audit_switch(by, tenant, root, &format!("{target} unchanged"))
                .await?;
            // the sync again: a switch cut short before its sync is completed by repeating it
            let warnings = self.sync_after_switch(tenant).await;
            return Ok(DevelopmentSwitch {
                id: tenant,
                name,
                development: true,
                development_since: since,
                unchanged: true,
                warnings,
            });
        }
        if confirm.map(str::trim) != Some(name.as_str()) {
            return Err(BaseError::invalid("tenant.development_not_confirmed", "switching a tenant to development mode cannot be undone: confirm it with the tenant's name").with("name", name.as_str()));
        }
        // the switch and its line in the tenant: one transaction
        let since: Option<DateTime<Utc>> = {
            let _turn = self.write_turn(tenant).await;
            let mut c = self.client().await?;
            let tx = c.transaction().await.map_err(db)?;
            // a concurrent switch of the same tenant waits here and then finds it switched
            let now_dev: bool = tx
                .query_one(
                    "SELECT development FROM tenant WHERE id=$1 FOR UPDATE",
                    &[&tenant],
                )
                .await
                .map_err(db)?
                .get(0);
            let since: Option<DateTime<Utc>> = tx
                .query_one("UPDATE tenant SET development=true, development_since=coalesce(development_since, now()) WHERE id=$1 RETURNING development_since", &[&tenant])
                .await
                .map_err(db)?
                .get(0);
            let line = if now_dev {
                format!("{target} unchanged")
            } else {
                target.clone()
            };
            let txn: i64 = tx
                .query_one("SELECT nextval('txn_seq')", &[])
                .await
                .map_err(db)?
                .get(0);
            tx.execute("INSERT INTO txn (tenant_id, id, account, module, function, tool) VALUES ($1,$2,NULL,NULL,$3,$4)", &[&tenant, &txn, &by.function(), &by.tool()])
                .await
                .map_err(db)?;
            crate::session::audit_line(
                &*tx,
                tenant,
                txn,
                0,
                None,
                Some(by.function()),
                Uuid::nil(),
                ACTION,
                Some(&line),
            )
            .await?;
            crate::session::commit_seq(&*tx, tenant, txn).await?;
            tx.commit().await.map_err(db)?;
            since
        };
        // the line in the operator tenant (an operator person or the secret)
        if let SwitchBy::Operator(caller) = by {
            self.operator_audit(caller, ACTION, &target, None).await?;
        }
        // the modules mandatory in development tenants, at once
        let warnings = self.sync_after_switch(tenant).await;
        Ok(DevelopmentSwitch {
            id: tenant,
            name,
            development: true,
            development_since: since,
            unchanged: false,
            warnings,
        })
    }

    /// The module sync after a switch (the modules mandatory in development tenants) and the
    /// deployments of their drone forms; what failed comes back as warnings.
    async fn sync_after_switch(&self, tenant: Uuid) -> Vec<String> {
        let mut warnings = vec![];
        match self.sync_new_tenant(tenant).await {
            Ok(s) => {
                warnings.extend(s.warnings);
                warnings.extend(s.failed.iter().map(|e| {
                    format!(
                        "module sync failed, repeated at the next server start: {} {}",
                        e.error_id,
                        Value::Object(e.params.clone())
                    )
                }));
            }
            Err(e) => warnings.push(format!(
                "module sync failed, repeated at the next server start: {} {}",
                e.error_id,
                Value::Object(e.params.clone())
            )),
        }
        match self.ensure_deployments(tenant).await {
            Ok(w) => warnings.extend(w),
            Err(e) => warnings.push(format!("{}: no deployment was requested for the drone forms of the modules mandatory in development tenants: {}", e.error_id, e.description)),
        }
        warnings
    }

    /// The audit of a switch that changed nothing: a line in the tenant, and for an operator
    /// route one in the operator tenant.
    async fn audit_switch(
        &self,
        by: SwitchBy<'_>,
        tenant: Uuid,
        root: Uuid,
        target: &str,
    ) -> Result<()> {
        match by {
            SwitchBy::Cli { user } => {
                self.cli_audit(Some(tenant), user, ACTION, target).await?;
            }
            SwitchBy::Operator(caller) => {
                self.operator_audit(caller, ACTION, target, Some((tenant, root)))
                    .await?;
            }
        }
        Ok(())
    }
}
