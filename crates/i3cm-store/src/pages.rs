//! What the list of user interface pages needs to know about the caller beyond its rights: the
//! profiles it holds and where the module rooms lie.

use crate::context::{db, Ctx};
use crate::Store;
use i3cm_core::Result;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// The caller's profiles and the tenant's module rooms, for deciding which pages it sees.
#[derive(Debug, Clone, Default)]
pub struct PageFacts {
    /// Profiles assigned to a carrier of the caller (at any room), with every profile they
    /// include, directly or through others.
    pub profiles: BTreeSet<String>,
    /// The module rooms by name, and `root`: the room first, then its ancestors.
    pub rooms: BTreeMap<String, Vec<Uuid>>,
}

impl Store {
    /// The facts about `ctx` the page list decides with.
    pub async fn page_facts(&self, ctx: &Ctx) -> Result<PageFacts> {
        let c = self.client().await?;
        let assigned: Vec<String> = c
            .query("SELECT DISTINCT profile FROM assignment WHERE tenant_id=$1 AND valid_to IS NULL AND carrier = ANY($2)", &[&ctx.tenant, &ctx.subject.carriers])
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect();
        let includes: Vec<(String, String)> =
            c.query("SELECT profile, includes FROM profile_include WHERE tenant_id=$1", &[&ctx.tenant]).await.map_err(db)?.iter().map(|r| (r.get(0), r.get(1))).collect();
        let mut profiles: BTreeSet<String> = assigned.into_iter().collect();
        loop {
            let more: Vec<String> = includes.iter().filter(|(p, i)| profiles.contains(p) && !profiles.contains(i)).map(|(_, i)| i.clone()).collect();
            if more.is_empty() {
                break;
            }
            profiles.extend(more);
        }
        let mut named: BTreeMap<String, Uuid> =
            c.query("SELECT name, room_id FROM module_room WHERE tenant_id=$1", &[&ctx.tenant]).await.map_err(db)?.iter().map(|r| (r.get(0), r.get(1))).collect();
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
                path.extend(above.remove(&id).unwrap_or_default().into_iter().filter(|a| *a != id));
                (name, path)
            })
            .collect();
        Ok(PageFacts { profiles, rooms })
    }
}
