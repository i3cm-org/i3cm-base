//! Panes of agents: a module declares itself provider (`pane` in `module.ts`) with a type whose
//! objects point to an agent account. `GET /v1/agents/{a}/pane` and `POST /v1/agents/{a}/pane/keys`
//! find the object of the account the caller reads and run the provider's operations `show` and
//! `keys` in the caller's identity. The kernel adds no right of its own: `read` on the object to
//! look, `write` to type.

use crate::context::{db, Ctx};
use crate::schema::ref_table;
use crate::Store;
use i3cm_core::catalog::Art;
use i3cm_core::{BaseError, Result};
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

pub fn no_provider(agent: Uuid) -> BaseError {
    BaseError::not_found("pane.no_provider", "no active module offers a pane for this account, or you cannot read it").with("agent", agent.to_string())
}

impl Store {
    /// The pane of agent account `agent` for the caller: the one object of the pane type of an
    /// active module (or a subtype) that points to the account and that the caller reads.
    /// `pane.no_provider` when there is none (also when the caller reads none: what the caller
    /// cannot read does not exist for them), `pane.ambiguous` when there are several.
    pub async fn pane_target(&self, ctx: &Ctx, agent: Uuid) -> Result<PaneTarget> {
        let c = self.client().await?;
        let mut found: Vec<PaneTarget> = vec![];
        for m in &self.model.catalog.modules {
            let Some(p) = &m.pane else { continue };
            if ctx.inactive.contains(&m.name) {
                continue;
            }
            let types: Vec<String> = self.model.catalog.types.iter().filter(|t| self.model.is_a(&t.name, &p.type_name)).map(|t| t.name.clone()).collect();
            for r in i3cm_core::checker::pane_refs(&self.model, &p.type_name) {
                let sql = format!(
                    "SELECT DISTINCT r.a_id FROM {} r JOIN object_type y ON y.tenant_id=r.tenant_id AND y.object_id=r.a_id AND y.type_name = ANY($3) AND y.valid_to IS NULL AND y.deleted_at IS NULL \
                     WHERE r.tenant_id=$1 AND r.b_id=$2 AND r.valid_to IS NULL ORDER BY r.a_id",
                    ref_table(r)
                );
                for row in c.query(&sql, &[&ctx.tenant, &agent, &types]).await.map_err(db)? {
                    let id: Uuid = row.get(0);
                    if found.iter().any(|f| f.object == id) || !self.readable_on(&**c, ctx, id).await? {
                        continue;
                    }
                    found.push(PaneTarget { module: m.name.clone(), object: id, show: p.show.clone(), keys: p.keys.clone() });
                    // two readable objects decide the answer (ambiguous); no need to look further
                    if found.len() > 1 {
                        break;
                    }
                }
            }
        }
        match found.len() {
            0 => Err(no_provider(agent)),
            1 => Ok(found.remove(0)),
            _ => Err(BaseError::conflict("pane.ambiguous", "more than one pane object you can read points to this account")
                .with("agent", agent.to_string())
                .with("objects", found.iter().map(|f| f.object.to_string()).collect::<Vec<_>>().join(", "))),
        }
    }

    /// Whether the caller may write the pane object (to type into the pane).
    pub async fn pane_writable(&self, ctx: &Ctx, object: Uuid) -> Result<bool> {
        let c = self.client().await?;
        self.may_on(&**c, ctx, object, Art::Write, None).await
    }
}
