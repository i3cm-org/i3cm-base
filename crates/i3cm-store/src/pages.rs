//! What the list of user interface pages needs to know beyond the caller's rights and profiles
//! (both in its context): where the module rooms lie.

use crate::Store;
use crate::context::{Ctx, db};
use i3cm_core::Result;
use std::collections::BTreeMap;
use uuid::Uuid;

/// The tenant's module rooms, for deciding which pages the caller sees.
#[derive(Debug, Clone, Default)]
pub struct PageFacts {
    /// The module rooms by name, and `root`: the room first, then its ancestors.
    pub rooms: BTreeMap<String, Vec<Uuid>>,
}

impl Store {
    /// The facts about `ctx` the page list decides with.
    pub async fn page_facts(&self, ctx: &Ctx) -> Result<PageFacts> {
        let c = self.client().await?;
        let mut named: BTreeMap<String, Uuid> = c
            .query(
                "SELECT name, room_id FROM module_room WHERE tenant_id=$1",
                &[&ctx.tenant],
            )
            .await
            .map_err(db)?
            .iter()
            .map(|r| (r.get(0), r.get(1)))
            .collect();
        named.insert("root".into(), ctx.root);
        let ids: Vec<Uuid> = named.values().copied().collect();
        let mut above: BTreeMap<Uuid, Vec<Uuid>> = BTreeMap::new();
        for r in c.query("SELECT room_id, anc_id FROM room_anc WHERE tenant_id=$1 AND room_id = ANY($2) ORDER BY room_id, depth", &[&ctx.tenant, &ids]).await.map_err(db)? {
            above.entry(r.get(0)).or_default().push(r.get(1));
        }
        let rooms = named
            .into_iter()
            .map(|(name, id)| {
                let mut path = vec![id];
                path.extend(
                    above
                        .remove(&id)
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|a| *a != id),
                );
                (name, path)
            })
            .collect();
        Ok(PageFacts { rooms })
    }
}
