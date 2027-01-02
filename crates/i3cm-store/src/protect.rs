//! Rooms protected against writing (`room_protect`): a path through a protected room (the room
//! itself or one above it) grants only reading, earlier versions, derived texts and the
//! protection itself, to everyone but the kernel. The order operations `protect` and `unprotect`
//! set and lift it (see [`crate::order::Op::Protect`]); the rights check applies it
//! ([`i3cm_core::rights::Subject::decide`]).
//!
//! An object is write-protected when none of its own placements (created, placed or moved there)
//! lies outside every protected area and at least one of its placements lies in one
//! (`protected_by`): placements of a module's placement rule and placements through its whole
//! do not lift a protection. The rights checks and the answer `protectedBy` of an object both
//! come from `protected_by`.

use crate::Store;
use crate::context::{Ctx, db};
use crate::read::{State, placement_origin};
use i3cm_core::catalog::{Art, ROOM};
use i3cm_core::rights::one;
use i3cm_core::{BaseError, Result};
use serde_json::{Value, json};
use tokio_postgres::GenericClient;
use uuid::Uuid;

/// The protected room that keeps object `id`, lying as `st` says, from being written, with
/// `protected` the protected rooms of the tenant; `None` when it is not write-protected.
///
/// A protected room itself is protected by itself. Any other object is protected when none of
/// its own placements (origin `own`) lies outside every protected area and at least one of its
/// placements (of any origin) lies in one: a placement by a placement rule or through a whole
/// never lifts the protection. The room named is the nearest protected room on the path of the
/// first of its own placements, or, with none of its own, of the first placement lying in a
/// protected area (in the order of `st`).
pub(crate) fn protected_by(protected: &[Uuid], id: Uuid, st: &State) -> Option<Uuid> {
    if protected.is_empty() {
        return None;
    }
    if protected.contains(&id) {
        return Some(id);
    }
    // the nearest protected room on a path (root first)
    let nearest = |path: &Vec<Uuid>| path.iter().rev().find(|r| protected.contains(r)).copied();
    let (mut own, mut other) = (None, None);
    for (i, path) in st.places.iter().enumerate() {
        let hit = nearest(path);
        let own_here = st.origins.get(i).is_some_and(|os| os.iter().any(|o| placement_origin(o) == "own"));
        if own_here {
            // an own placement outside every protection lifts it
            own = own.or(Some(hit?));
        } else {
            other = other.or(hit);
        }
    }
    own.or(other)
}

impl Store {
    /// The protected room that keeps object `id` from `art` (`protected_by` on its current
    /// state), for the rights checks: `None` where no protection binds (the kernel, an art free
    /// under protection, a tenant without protected rooms) or the object has no state.
    pub(crate) async fn object_protection<C: GenericClient>(&self, c: &C, ctx: &Ctx, art: Art, id: Uuid) -> Result<Option<Uuid>> {
        let s = &ctx.subject;
        if s.protected.is_empty() || art.free_under_protection() || s.account.is_nil() {
            return Ok(None);
        }
        let Some(st) = crate::read::state_of(c, ctx.tenant, id, None).await? else { return Ok(None) };
        Ok(protected_by(&s.protected, id, &st))
    }

    /// `may`, the answer of a check that did not look at the protection of object `id`, unless
    /// the object is write-protected for `art` ([`Store::object_protection`]): then `false`, with
    /// the protecting room noted, so that the refusal is `room.protected`.
    pub(crate) async fn unless_protected<C: GenericClient>(&self, c: &C, ctx: &Ctx, art: Art, id: Uuid, may: bool) -> Result<bool> {
        if !may {
            return Ok(false);
        }
        match self.object_protection(c, ctx, art, id).await? {
            Some(room) => {
                ctx.subject.note_protect_hit(room, art);
                Ok(false)
            }
            None => Ok(true),
        }
    }

    /// The protected rooms of the tenant, whoever asks (the kernel's own context carries none).
    pub(crate) async fn protected_rooms<C: GenericClient>(&self, c: &C, ctx: &Ctx) -> Result<Vec<Uuid>> {
        if !ctx.subject.account.is_nil() {
            return Ok(ctx.subject.protected.clone());
        }
        let row = c
            .query_one("SELECT ARRAY(SELECT room_id FROM room_protect WHERE tenant_id=$1 ORDER BY room_id)", &[&ctx.tenant])
            .await
            .map_err(db)?;
        Ok(row.get(0))
    }

    /// `GET /v1/rooms/{id}`: whether room `id` is protected (itself or through a room above it),
    /// since when (`protectedAt`) and by which room (`protectedBy`, the nearest protected room on
    /// its path, the room itself first), and whether the caller may protect it or lift the
    /// protection (`_may.protect`, the right `protect` on rooms at the room; never at the root).
    /// A room the caller neither reads nor may protect is `room.unknown`.
    pub async fn room_protection(&self, ctx: &Ctx, id: Uuid) -> Result<Value> {
        let c = self.client().await?;
        self.room_protection_on(&**c, ctx, id).await
    }

    /// [`Store::room_protection`] on client `c`: module code asks in its order's transaction and
    /// sees what the order protected or lifted so far.
    pub async fn room_protection_on<C: GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid) -> Result<Value> {
        let unknown = || BaseError::invalid("room.unknown", "unknown room").with("room", id.to_string());
        let types = crate::read::types_of(c, ctx.tenant, id, None).await?;
        // a deleted room is unknown to everyone
        if !types.contains_key(ROOM) || crate::read::state_of(c, ctx.tenant, id, None).await?.is_none_or(|s| s.deleted.is_some()) {
            return Err(unknown());
        }
        let path = crate::read::anc_path(c, ctx.tenant, id).await?;
        // the right `protect` at the room makes it known, as for the order operation `protect` (a
        // module's carrier protects its own rooms without reading the room objects)
        let holds = ctx.subject.may(Art::Protect, ROOM, &one(&path));
        if !holds && !ctx.subject.kernel() && !self.readable_on(c, ctx, id).await? {
            return Err(unknown());
        }
        let row = c
            .query_opt(
                "SELECT p.room_id, p.at FROM room_protect p JOIN room_anc a ON a.tenant_id=p.tenant_id AND a.anc_id=p.room_id \
                 WHERE p.tenant_id=$1 AND a.room_id=$2 ORDER BY a.depth LIMIT 1",
                &[&ctx.tenant, &id],
            )
            .await
            .map_err(db)?;
        let (by, at): (Option<Uuid>, Option<chrono::DateTime<chrono::Utc>>) = match &row {
            Some(r) => (Some(r.get(0)), Some(r.get(1))),
            None => (None, None),
        };
        let may_protect = id != ctx.root && holds;
        Ok(json!({
            "id": id,
            "protected": by.is_some(),
            "protectedAt": at,
            "protectedBy": by,
            "_may": {"protect": may_protect},
        }))
    }
}
