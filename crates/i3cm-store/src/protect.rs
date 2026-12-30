//! Rooms protected against writing (`room_protect`): a path through a protected room (the room
//! itself or one above it) grants only reading, earlier versions, derived texts and the
//! protection itself, to everyone but the kernel. The order operations `protect` and `unprotect`
//! set and lift it (see [`crate::order::Op::Protect`]); the rights check applies it
//! ([`i3cm_core::rights::Subject::decide`]).

use crate::Store;
use crate::context::{Ctx, db};
use i3cm_core::catalog::{Art, ROOM};
use i3cm_core::rights::one;
use i3cm_core::{BaseError, Result};
use serde_json::{Value, json};
use tokio_postgres::GenericClient;
use uuid::Uuid;

impl Store {
    /// `GET /v1/rooms/{id}`: whether room `id` is protected (itself or through a room above it),
    /// since when (`protectedAt`) and by which room (`protectedBy`, the nearest protected room on
    /// its path, the room itself first), and whether the caller may protect it or lift the
    /// protection (`_may.protect`, the right `protect` on rooms at the room; never at the root).
    /// A room the caller cannot read is `room.unknown`.
    pub async fn room_protection(&self, ctx: &Ctx, id: Uuid) -> Result<Value> {
        let c = self.client().await?;
        self.room_protection_on(&**c, ctx, id).await
    }

    /// [`Store::room_protection`] on client `c`: module code asks in its order's transaction and
    /// sees what the order protected or lifted so far.
    pub async fn room_protection_on<C: GenericClient>(&self, c: &C, ctx: &Ctx, id: Uuid) -> Result<Value> {
        let unknown = || BaseError::invalid("room.unknown", "unknown room").with("room", id.to_string());
        let types = crate::read::types_of(c, ctx.tenant, id, None).await?;
        if !types.contains_key(ROOM) || !self.readable_on(c, ctx, id).await? {
            return Err(unknown());
        }
        let path = crate::read::anc_path(c, ctx.tenant, id).await?;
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
        let may_protect = id != ctx.root && ctx.subject.may(Art::Protect, ROOM, &one(&path));
        Ok(json!({
            "id": id,
            "protected": by.is_some(),
            "protectedAt": at,
            "protectedBy": by,
            "_may": {"protect": may_protect},
        }))
    }
}
