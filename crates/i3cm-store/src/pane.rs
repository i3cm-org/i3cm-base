//! Panes of agents: a module declares itself provider (`pane` in `module.ts`) with a type whose
//! objects point to an agent account. `GET /v1/agents/{a}/pane` and `POST /v1/agents/{a}/pane/keys`
//! find the object of the account the caller reads and run the provider's operations `show` and
//! `keys` in the caller's identity. The kernel adds no right of its own: `read` on the object to
//! look, `write` to type.

use crate::Store;
use crate::context::{Ctx, db};
use crate::schema::ref_table;
use i3cm_core::catalog::Art;
use i3cm_core::{BaseError, Result};
use tokio_postgres::GenericClient;
use uuid::Uuid;

/// Characters one `keys` request takes at most (the input goes word for word into the audit trail).
pub const MAX_KEYS: usize = 1024;

/// The pane of an agent the caller reads: the providing module, its object, its operations.
#[derive(Debug, Clone)]
pub struct PaneTarget {
    pub module: String,
    pub object: Uuid,
    pub show: String,
    pub keys: String,
}

pub fn no_write(object: Uuid) -> BaseError {
    BaseError::not_found("rights.denied", "not allowed or not found")
        .with("art", "write")
        .with("object", object.to_string())
}

pub fn no_provider(agent: Uuid) -> BaseError {
    BaseError::not_found(
        "pane.no_provider",
        "no active module offers a pane for this account, or you cannot read it",
    )
    .with("agent", agent.to_string())
}

impl Store {
    /// The pane of agent account `agent` for the caller: the one object of the pane type of an
    /// active module (or a subtype) that the agent linked to itself and that the caller reads.
    /// A link counts only when the agent account wrote it (its order's account): the agent
    /// registers its own pane, and a link anyone else made to the agent is ignored, so it can
    /// neither take the pane over nor make it ambiguous. `pane.no_provider` when there is none
    /// (also when the caller reads none: what the caller cannot read does not exist for them),
    /// `pane.ambiguous` when there are several.
    pub async fn pane_target(&self, ctx: &Ctx, agent: Uuid) -> Result<PaneTarget> {
        let c = self.client().await?;
        self.pane_target_on(&**c, ctx, agent).await
    }

    /// As [`Self::pane_target`], on a given connection (inside the operation's order).
    pub async fn pane_target_on<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        agent: Uuid,
    ) -> Result<PaneTarget> {
        let mut found: Vec<PaneTarget> = vec![];
        'modules: for m in &self.model.catalog.modules {
            let Some(p) = &m.pane else { continue };
            if ctx.inactive.contains(&m.name) {
                continue;
            }
            let types: Vec<String> = self
                .model
                .catalog
                .types
                .iter()
                .filter(|t| self.model.is_a(&t.name, &p.type_name))
                .map(|t| t.name.clone())
                .collect();
            for r in i3cm_core::checker::pane_refs(&self.model, &p.type_name) {
                let sql = format!(
                    "SELECT DISTINCT r.a_id FROM {} r JOIN txn t ON t.tenant_id=r.tenant_id AND t.id=r.valid_from AND t.account=r.b_id \
                     JOIN object_type y ON y.tenant_id=r.tenant_id AND y.object_id=r.a_id AND y.type_name = ANY($3) AND y.valid_to IS NULL AND y.deleted_at IS NULL \
                     WHERE r.tenant_id=$1 AND r.b_id=$2 AND r.valid_to IS NULL ORDER BY r.a_id",
                    ref_table(r)
                );
                for row in c
                    .query(&sql, &[&ctx.tenant, &agent, &types])
                    .await
                    .map_err(db)?
                {
                    let id: Uuid = row.get(0);
                    if found.iter().any(|f| f.object == id) || !self.readable_on(c, ctx, id).await?
                    {
                        continue;
                    }
                    found.push(PaneTarget {
                        module: m.name.clone(),
                        object: id,
                        show: p.show.clone(),
                        keys: p.keys.clone(),
                    });
                    // two readable objects decide the answer (ambiguous); no need to look further
                    if found.len() > 1 {
                        break 'modules;
                    }
                }
            }
        }
        match found.len() {
            0 => Err(no_provider(agent)),
            1 => Ok(found.remove(0)),
            _ => Err(BaseError::conflict(
                "pane.ambiguous",
                "the agent registered more than one pane object you can read",
            )
            .with("agent", agent.to_string())
            .with(
                "objects",
                found
                    .iter()
                    .map(|f| f.object.to_string())
                    .collect::<Vec<_>>()
                    .join(", "),
            )),
        }
    }

    /// Write one line of the audit trail in a transaction of its own, committed at once (a
    /// snapshot of a pane is recorded before it is taken).
    pub async fn audit_now(
        &self,
        ctx: &Ctx,
        module: &str,
        function: &str,
        action: &str,
        target: &str,
    ) -> Result<()> {
        let mut sess = self
            .begin(
                ctx,
                &crate::session::Audit {
                    module: Some(module.to_string()),
                    function: Some(function.to_string()),
                    tool: Some("pane".into()),
                },
            )
            .await?;
        sess.mark_wrote();
        if let Err(e) = sess
            .audit(ctx, 0, Some(module), Some(function), action, Some(target))
            .await
        {
            sess.abort().await;
            return Err(e);
        }
        let mut c = ctx.clone();
        sess.finish(self, &mut c, true).await?;
        Ok(())
    }

    /// Whether the caller may write the pane object (to type into the pane).
    /// An agent a person invited never types into a pane: what it types runs on someone's host.
    pub async fn pane_writable(&self, ctx: &Ctx, object: Uuid) -> Result<bool> {
        if ctx.delegated.is_some() {
            return Ok(false);
        }
        let c = self.client().await?;
        self.may_on(&**c, ctx, object, Art::Write, None).await
    }
}
