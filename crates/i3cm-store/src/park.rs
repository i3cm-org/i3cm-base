//! The administrator's look into a module's park room: `GET /v1/park/{module}/objects` (a page of
//! the objects there) and `GET /v1/park/{module}/objects/{id}` (one of them). Park rooms lie
//! outside the room tree; neither the guardian role nor a right at the root reaches them through
//! the object API. Only a tenant administrator looks here, read-only, and every look is recorded:
//! a transaction with one audit line (`park.read`), where the further pages of one list within
//! ten minutes (same account, same module) count as one look. More than
//! [`RATE_PER_MINUTE`] looks of one account in a minute are refused with `park.rate` (429).

use crate::Store;
use crate::context::{Ctx, db};
use crate::read::ObjectView;
use i3cm_core::{BaseError, ErrorKind, Result};
use serde::Serialize;
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Looks of one account per minute.
pub const RATE_PER_MINUTE: usize = 60;

/// Further pages of one list within this time count as the same look.
const SAME_LOOK_MINUTES: i32 = 10;

/// Looks per (tenant, account) in the last minute, in this process.
static LOOKS: Mutex<Option<HashMap<(Uuid, Uuid), VecDeque<Instant>>>> = Mutex::new(None);

fn count_look(tenant: Uuid, account: Uuid) -> Result<()> {
    let now = Instant::now();
    let mut g = LOOKS.lock().unwrap_or_else(|e| e.into_inner());
    let map = g.get_or_insert_with(HashMap::new);
    let q = map.entry((tenant, account)).or_default();
    while q
        .front()
        .is_some_and(|t| now.duration_since(*t) >= Duration::from_secs(60))
    {
        q.pop_front();
    }
    if q.len() >= RATE_PER_MINUTE {
        return Err(BaseError::new(
            ErrorKind::TooMany,
            "park.rate",
            "too many looks into park rooms",
        )
        .with("limit", RATE_PER_MINUTE as u64)
        .hint("wait a minute"));
    }
    q.push_back(now);
    Ok(())
}

/// A page of the objects in a module's park room.
#[derive(Debug, Serialize)]
pub struct ParkPage {
    pub module: String,
    pub room: Uuid,
    pub objects: Vec<ObjectView>,
    /// Give it as `after` for the next page; none: this was the last.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<Uuid>,
}

impl Store {
    /// The park room of `module` in the tenant, for a tenant administrator (else
    /// `rights.denied`); `module.unknown` when the module has none there.
    async fn park_room(&self, c: &tokio_postgres::Client, ctx: &Ctx, module: &str) -> Result<Uuid> {
        if !ctx.subject.guardian || ctx.subject.drone {
            return Err(
                BaseError::not_found("rights.denied", "not allowed or not found")
                    .with("art", "park")
                    .hint("only a tenant administrator looks into park rooms"),
            );
        }
        c.query_opt(
            "SELECT room_id FROM module_room WHERE tenant_id=$1 AND name=$2",
            &[&ctx.tenant, &format!("{module}:park")],
        )
        .await
        .map_err(db)?
        .map(|r| r.get(0))
        .ok_or_else(|| {
            BaseError::not_found(
                "module.unknown",
                "the module has no park room in this tenant",
            )
            .with("module", module.to_string())
        })
    }

    /// Record one look (see the module documentation); `page` marks a further page of a list.
    async fn record_look(&self, ctx: &Ctx, module: &str, target: &str, page: bool) -> Result<()> {
        count_look(ctx.tenant, ctx.me())?;
        if page {
            let c = self.client().await?;
            let recent = c
                .query_opt(
                    "SELECT 1 FROM txn_audit a JOIN txn t ON t.tenant_id=a.tenant_id AND t.id=a.txn \
                     WHERE a.tenant_id=$1 AND a.identity=$2 AND a.action='park.read' AND a.module=$3 AND t.at > now() - make_interval(mins => $4) LIMIT 1",
                    &[&ctx.tenant, &ctx.me(), &module, &SAME_LOOK_MINUTES],
                )
                .await
                .map_err(db)?
                .is_some();
            if recent {
                return Ok(());
            }
        }
        let mut sess = self
            .begin(
                ctx,
                &crate::session::Audit {
                    module: Some(module.to_string()),
                    function: Some("park".into()),
                    tool: None,
                },
            )
            .await?;
        sess.mark_wrote();
        sess.audit(
            ctx,
            0,
            Some(module),
            Some("park"),
            "park.read",
            Some(target),
        )
        .await?;
        let mut c = ctx.clone();
        sess.finish(self, &mut c, true).await?;
        Ok(())
    }

    /// The reading context of the look: the administrator's, reaching the park room.
    fn park_ctx(ctx: &Ctx) -> Ctx {
        let mut k = ctx.clone();
        k.subject.root = Uuid::nil();
        k
    }

    /// `GET /v1/park/{module}/objects`: a page of the objects lying in the module's park room or
    /// below it, by id, after `after`.
    pub async fn park_objects(
        &self,
        ctx: &Ctx,
        module: &str,
        after: Option<Uuid>,
        limit: i64,
        lang: &str,
    ) -> Result<ParkPage> {
        let c = self.client().await?;
        let room = self.park_room(&c, ctx, module).await?;
        self.record_look(ctx, module, &format!("{module}:park"), after.is_some())
            .await?;
        let rows = c
            .query(
                "SELECT DISTINCT p.object_id FROM object_room p JOIN room_anc a ON a.tenant_id=p.tenant_id AND a.room_id=p.room_id AND a.anc_id=$2 \
                 JOIN object_state s ON s.tenant_id=p.tenant_id AND s.object_id=p.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                 WHERE p.tenant_id=$1 AND p.valid_to IS NULL AND p.object_id > $3 ORDER BY p.object_id LIMIT $4",
                &[&ctx.tenant, &room, &after.unwrap_or_default(), &(limit + 1)],
            )
            .await
            .map_err(db)?;
        let mut ids: Vec<Uuid> = rows.iter().map(|r| r.get(0)).collect();
        let next = if ids.len() as i64 > limit {
            ids.truncate(limit as usize);
            ids.last().copied()
        } else {
            None
        };
        let k = Self::park_ctx(ctx);
        let mut objects = vec![];
        for id in ids {
            // a list: a hidden object only with `hidden=true` and only for who may see it
            match self.view(&**c, &k, id, None, lang).await {
                Ok(v)
                    if v.hidden.is_none()
                        || self.lists_hidden(&k, v.types.iter().map(|t| t.type_name.as_str())) =>
                {
                    objects.push(v)
                }
                Ok(_) => {}
                Err(e) if e.error_id == "object.not_found" && k.hides => {}
                Err(e) => return Err(e),
            }
        }
        Ok(ParkPage {
            module: module.to_string(),
            room,
            objects,
            next,
        })
    }

    /// `GET /v1/park/{module}/objects/{id}`: one object of the module's park room.
    pub async fn park_object(
        &self,
        ctx: &Ctx,
        module: &str,
        id: Uuid,
        lang: &str,
    ) -> Result<ObjectView> {
        let c = self.client().await?;
        let room = self.park_room(&c, ctx, module).await?;
        let there = c
            .query_opt(
                "SELECT 1 FROM object_room p JOIN room_anc a ON a.tenant_id=p.tenant_id AND a.room_id=p.room_id AND a.anc_id=$2 \
                 WHERE p.tenant_id=$1 AND p.object_id=$3 AND p.valid_to IS NULL \
                 UNION ALL SELECT 1 FROM room_anc a WHERE a.tenant_id=$1 AND a.room_id=$3 AND a.anc_id=$2 LIMIT 1",
                &[&ctx.tenant, &room, &id],
            )
            .await
            .map_err(db)?
            .is_some();
        if !there {
            return Err(BaseError::not_found("object.not_found", "object not found")
                .with("id", id.to_string()));
        }
        self.record_look(ctx, module, &id.to_string(), false)
            .await?;
        self.view(&**c, &Self::park_ctx(ctx), id, None, lang).await
    }
}
