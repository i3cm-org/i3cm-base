//! Reading seats: the seats of a room with their holders (`GET /v1/rooms/{id}/seats`), the seats
//! a carrier holds (`GET /v1/me/seats`, `GET /v1/carriers/{id}/seats`) and the answers of the
//! host functions `seat-holders` and `seats-of`. A seat is read with its room: a caller who cannot
//! read the room learns nothing of its seats; of the holders the caller learns only how many it
//! cannot read (`hiddenHolders`).

use crate::Store;
use crate::context::{Ctx, db};
use crate::order::{GROUP, MEMBERSHIP_GROUP, MEMBERSHIP_MEMBER};
use crate::read::{anc_path, types_of};
use crate::schema::{col, ref_table, type_table};
use i3cm_core::catalog::{Art, GROUP_SEAT_ATTR, ROOM, ROOM_KIND_ATTR, RoomKindDef, SEAT_PREFIX, SeatDef, title_in};
use i3cm_core::{BaseError, Result};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use tokio_postgres::GenericClient;
use uuid::Uuid;

const GROUP_MEMBERSHIP: &str = "base:GroupMembership";

/// A seat a carrier holds: room, seat name, kind, and the group it holds the seat through (none
/// when the carrier holds it itself).
#[derive(Debug, Clone)]
pub(crate) struct Held {
    pub room: Uuid,
    pub seat: String,
    pub kind: String,
    pub via: Option<Uuid>,
}

fn room_unknown(room: Uuid) -> BaseError {
    BaseError::not_found("object.not_found", "object not found").with("id", room.to_string())
}

/// The title of seat `sd` (its name when it has none).
fn seat_title(sd: &SeatDef, lang: &str) -> String {
    title_in(&sd.title, lang).unwrap_or_else(|| sd.name.clone())
}

/// The title of kind `k` (its name when it has none).
fn kind_title(k: &RoomKindDef, lang: &str) -> String {
    title_in(&k.title, lang).unwrap_or_else(|| k.name.clone())
}

impl Store {
    /// The kind of room `room` (`base:Room.kind`), if it has one.
    pub async fn room_kind_on<C: GenericClient>(&self, c: &C, tenant: Uuid, room: Uuid) -> Result<Option<String>> {
        let rt = type_table(self.model.require_type(ROOM)?);
        let row = c
            .query_opt(
                &format!("SELECT {} FROM {rt} WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL LIMIT 1", col(ROOM_KIND_ATTR)),
                &[&tenant, &room],
            )
            .await
            .map_err(db)?;
        Ok(row.and_then(|r| r.get::<_, Option<String>>(0)).filter(|k| !k.is_empty()))
    }

    /// The kinds of rooms `rooms` (none for a room without one), for `GET /v1/rooms/{id}/path`.
    pub async fn room_kinds_of(&self, ctx: &Ctx, rooms: &[Uuid]) -> Result<Vec<Option<String>>> {
        let c = self.client().await?;
        let mut out = vec![];
        for r in rooms {
            out.push(self.room_kind_on(&**c, ctx.tenant, *r).await?);
        }
        Ok(out)
    }

    /// The objects room `room` of kind `k` serves (through `serves.via`), live ones only.
    async fn served<C: GenericClient>(&self, c: &C, tenant: Uuid, room: Uuid, k: &RoomKindDef) -> Result<Vec<Uuid>> {
        let Some(serves) = &k.serves else { return Ok(vec![]) };
        let Some(via) = self.model.ref_at(&serves.type_name, &serves.via) else { return Ok(vec![]) };
        Ok(c.query(
            &format!(
                "SELECT v.a_id FROM {} v JOIN object_state s ON s.tenant_id=v.tenant_id AND s.object_id=v.a_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                 WHERE v.tenant_id=$1 AND v.b_id=$2 AND v.valid_to IS NULL ORDER BY 1",
                ref_table(via)
            ),
            &[&tenant, &room],
        )
        .await
        .map_err(db)?
        .iter()
        .map(|r| r.get(0))
        .collect())
    }

    /// The groups carrier `x` is a direct member of (live memberships, live groups).
    async fn groups_of<C: GenericClient>(&self, c: &C, tenant: Uuid, x: Uuid) -> Result<Vec<Uuid>> {
        let (Some(gr), Some(mr)) = (self.model.ref_def(MEMBERSHIP_GROUP), self.model.ref_def(MEMBERSHIP_MEMBER)) else { return Ok(vec![]) };
        Ok(c.query(
            &format!(
                "SELECT DISTINCT k.b_id FROM {mr} x JOIN {gr} k ON k.tenant_id=x.tenant_id AND k.a_id=x.a_id AND k.valid_to IS NULL \
                 JOIN object_state ks ON ks.tenant_id=x.tenant_id AND ks.object_id=x.a_id AND ks.valid_to IS NULL AND ks.deleted_at IS NULL \
                 JOIN object_state gs ON gs.tenant_id=k.tenant_id AND gs.object_id=k.b_id AND gs.valid_to IS NULL AND gs.deleted_at IS NULL \
                 WHERE x.tenant_id=$1 AND x.b_id=$2 AND x.valid_to IS NULL ORDER BY 1",
                mr = ref_table(mr),
                gr = ref_table(gr)
            ),
            &[&tenant, &x],
        )
        .await
        .map_err(db)?
        .iter()
        .map(|r| r.get(0))
        .collect())
    }

    /// The seat group `g` is: (room, seat name, kind), if it is one.
    async fn seat_of<C: GenericClient>(&self, c: &C, tenant: Uuid, g: Uuid) -> Result<Option<(Uuid, String, String)>> {
        let gt = type_table(self.model.require_type(GROUP)?);
        let row = c
            .query_opt(
                &format!(
                    "SELECT {name}, {seat} FROM {gt} WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL AND {seat} IS NOT NULL LIMIT 1",
                    name = col("name"),
                    seat = col(GROUP_SEAT_ATTR)
                ),
                &[&tenant, &g],
            )
            .await
            .map_err(db)?;
        let Some(row) = row else { return Ok(None) };
        let (name, seat): (Option<String>, String) = (row.get(0), row.get(1));
        // `seat:<room>:<seat>` and `<module>:<kind>/<seat>`
        let Some(rest) = name.as_deref().and_then(|n| n.strip_prefix(SEAT_PREFIX)) else { return Ok(None) };
        let Some((room, name)) = rest.split_once(':') else { return Ok(None) };
        let (Ok(room), Some((kind, _))) = (Uuid::parse_str(room), seat.rsplit_once('/')) else { return Ok(None) };
        // a seat group the kernel made lies in its room and bears the room's kind
        let prefix_len = (SEAT_PREFIX.chars().count() + room.to_string().len() + 2) as i32;
        let made = c
            .query_opt(
                &format!(
                    "SELECT 1 FROM {gt} g WHERE g.tenant_id=$1 AND g.object_id=$2 AND g.valid_to IS NULL AND {}",
                    crate::order::seat_group_cond(&self.model, "$3", "$4")?
                ),
                &[&tenant, &g, &room, &prefix_len],
            )
            .await
            .map_err(db)?;
        if made.is_none() {
            return Ok(None);
        }
        Ok(Some((room, name.to_string(), kind.to_string())))
    }

    /// The seats carrier `x` holds, itself or through groups it belongs to (at any depth; `via`
    /// the group of its own it holds the seat through), in the order of rooms and seats.
    pub(crate) async fn seats_held<C: GenericClient>(&self, c: &C, tenant: Uuid, x: Uuid) -> Result<Vec<Held>> {
        let mut out: Vec<Held> = vec![];
        let mut seen = BTreeSet::from([x]);
        // (group, the first group of the way there)
        let mut todo: Vec<(Uuid, Option<Uuid>)> = self.groups_of(c, tenant, x).await?.into_iter().map(|g| (g, None)).collect();
        while let Some((g, via)) = todo.pop() {
            if !seen.insert(g) {
                continue;
            }
            if let Some((room, seat, kind)) = self.seat_of(c, tenant, g).await? {
                if !out.iter().any(|h| h.room == room && h.seat == seat && h.via == via) {
                    out.push(Held { room, seat, kind, via });
                }
                // a seat group holds nothing further
                continue;
            }
            let via = via.or(Some(g));
            for up in self.groups_of(c, tenant, g).await? {
                todo.push((up, via));
            }
        }
        out.sort_by(|a, b| (a.room, &a.seat, a.via).cmp(&(b.room, &b.seat, b.via)));
        Ok(out)
    }

    /// A holder as the seat lists show it: id, `type` (account or group), `displayName` for a
    /// person, `title` for a group or agent.
    async fn holder_entry<C: GenericClient>(&self, c: &C, ctx: &Ctx, h: Uuid, lang: &str) -> Result<Option<Value>> {
        let Some(s) = self.summary(c, ctx, h, lang).await? else { return Ok(None) };
        let types = types_of(c, ctx.tenant, h, None).await?;
        let group = self.model.set_is_a(types.keys(), GROUP);
        let person = self.model.set_is_a(types.keys(), "base:PersonAccount");
        let mut v = json!({"id": h, "type": if group { "group" } else { "account" }});
        if person {
            v["displayName"] = json!(s.display_name);
        } else {
            v["title"] = json!(s.display_name);
        }
        if h == ctx.me() {
            v["me"] = json!(true);
        }
        Ok(Some(v))
    }

    /// Whether the caller may seat on (`add`) or unseat from a seat of room `room`, as far as it
    /// can be told without running the order: no invited agent and `grant` on
    /// `base:GroupMembership` at the room; to seat, a kind not retired and a seat filled by grant
    /// or the caller a carrier of the kind's module running its code (`fill` governs seating
    /// only). The order also checks the limits of granting over the seat's profiles and can
    /// still refuse.
    fn may_fill(&self, ctx: &Ctx, path: &[Uuid], sd: &SeatDef, k: &RoomKindDef, add: bool, carrier: bool) -> bool {
        ctx.delegated.is_none()
            && (!add || ((sd.by_grant() || carrier) && !k.retired))
            && ctx.subject.may(Art::Grant, GROUP_MEMBERSHIP, &[path.to_vec()])
    }

    /// Whether the caller is a carrier of module `module` running that module's code.
    async fn runs_as_carrier_of<C: GenericClient>(&self, c: &C, ctx: &Ctx, module: &str) -> Result<bool> {
        if ctx.module_code.as_deref() != Some(module) && ctx.order.module.as_deref() != Some(module) {
            return Ok(false);
        }
        Ok(c.query_opt("SELECT 1 FROM module_carrier WHERE tenant_id=$1 AND module=$2 AND account=$3", &[&ctx.tenant, &module, &ctx.me()])
            .await
            .map_err(db)?
            .is_some())
    }

    /// The seats of room `room` (`GET /v1/rooms/{id}/seats`): its kind and every seat the kind
    /// declares, empty ones included, with the holders the caller reads.
    pub async fn room_seats(&self, ctx: &Ctx, room: Uuid, lang: &str) -> Result<Value> {
        let c = self.client().await?;
        let c = &**c;
        if !types_of(c, ctx.tenant, room, None).await?.contains_key(ROOM) || self.summary(c, ctx, room, lang).await?.is_none() {
            return Err(room_unknown(room));
        }
        let Some(kind) = self.room_kind_on(c, ctx.tenant, room).await? else {
            return Ok(json!({"room": room, "kind": Value::Null, "seats": []}));
        };
        let Some((module, k)) = self.model.room_kind(&kind).filter(|(m, _)| !ctx.inactive.contains(&m.name)) else {
            return Ok(
                json!({"room": room, "kind": kind, "kindTitle": Value::Null, "module": kind.split(':').next(), "seats": [], "unknownKind": true}),
            );
        };
        let path = anc_path(c, ctx.tenant, room).await?;
        let groups = crate::order::seats_of_room(c, &self.model, ctx.tenant, room).await?;
        let mut serves = vec![];
        for o in self.served(c, ctx.tenant, room, k).await? {
            if let Some(s) = self.summary(c, ctx, o, lang).await? {
                serves.push(json!({"id": o, "title": s.display_name}));
            }
        }
        let mut seats = vec![];
        let carrier = self.runs_as_carrier_of(c, ctx, &module.name).await?;
        for sd in &k.seats {
            let may_seat = self.may_fill(ctx, &path, sd, k, true, carrier);
            let may_unseat = self.may_fill(ctx, &path, sd, k, false, carrier);
            let mut holders = vec![];
            let mut hidden = 0;
            for (_, _, ms) in groups.iter().filter(|(s, _, _)| s == &sd.name) {
                for h in ms {
                    match self.holder_entry(c, ctx, *h, lang).await? {
                        Some(mut v) => {
                            // every holder takes itself off, whatever fills the seat
                            let own = *h == ctx.me() && ctx.delegated.is_none();
                            v["_may"] = json!({"unseat": may_unseat || own});
                            holders.push(v);
                        }
                        None => hidden += 1,
                    }
                }
            }
            let profiles: Vec<Value> = sd
                .profiles
                .iter()
                .map(|p| {
                    let def = self.model.profiles().find(|d| &d.name == p);
                    json!({
                        "name": p,
                        // profiles carry no title of their own: their name
                        "title": p,
                        "rights": def.map(|d| json!(d.rights)).unwrap_or(json!([])),
                        "assign": def.map(|d| d.assign()).unwrap_or("person"),
                    })
                })
                .collect();
            let operation = sd.operation.as_ref().map(|op| {
                json!({"name": format!("{}:{op}", module.name), "title": title_in(&sd.operation_title, lang).unwrap_or_else(|| op.clone())})
            });
            seats.push(json!({
                "name": sd.name,
                "title": seat_title(sd, lang),
                "description": title_in(&sd.description, lang),
                "profiles": profiles,
                "single": sd.single,
                "fill": sd.fill,
                "operation": operation,
                "retired": k.retired,
                "holders": holders,
                "hiddenHolders": hidden,
                "_may": {
                    "seat": may_seat,
                    "unseat": may_unseat,
                    // the module's operation that seats it; whether it runs is the operation's
                    // own decision
                    "operation": operation.is_some() && ctx.delegated.is_none(),
                },
            }));
        }
        Ok(json!({
            "room": room,
            "kind": kind,
            "kindTitle": kind_title(k, lang),
            "module": module.name,
            "retired": k.retired,
            "serves": serves,
            "seats": seats,
        }))
    }

    /// The seats carrier `x` holds as the seat lists show them (rooms the caller reads; for
    /// `me` also others, without their title).
    async fn held_entries<C: GenericClient>(&self, c: &C, ctx: &Ctx, x: Uuid, me: bool, lang: &str) -> Result<Vec<Value>> {
        let mut out = vec![];
        for h in self.seats_held(c, ctx.tenant, x).await? {
            let Some((module, k)) = self.model.room_kind(&h.kind).filter(|(m, _)| !ctx.inactive.contains(&m.name)) else { continue };
            let Some(sd) = k.seat(&h.seat) else { continue };
            let room = self.summary(c, ctx, h.room, lang).await?;
            if room.is_none() && !me {
                continue;
            }
            let mut v = json!({
                "room": h.room,
                "seat": h.seat,
                "seatTitle": seat_title(sd, lang),
                "kind": h.kind,
                "kindTitle": kind_title(k, lang),
                "module": module.name,
                "holder": x,
                // the holder itself leaves any seat, also at a room it does not read; one held
                // through a group is left by leaving the group
                "_may": {"unseat": me && h.via.is_none() && ctx.delegated.is_none()},
            });
            if let Some(r) = room {
                v["roomTitle"] = json!(r.display_name);
                let mut serves = vec![];
                for o in self.served(c, ctx.tenant, h.room, k).await? {
                    if let Some(s) = self.summary(c, ctx, o, lang).await? {
                        serves.push(json!({"id": o, "title": s.display_name}));
                    }
                }
                if !serves.is_empty() {
                    v["serves"] = json!(serves);
                }
            }
            // the group the seat is held through: for a group the caller reads; in the caller's
            // own list also its own group it does not read (without its title)
            if let Some(g) = h.via {
                match self.summary(c, ctx, g, lang).await? {
                    Some(s) => v["via"] = json!({"id": g, "title": s.display_name}),
                    None if me => v["via"] = json!({"id": g}),
                    None => {}
                }
            }
            out.push(v);
        }
        Ok(out)
    }

    /// The seats the caller holds (`GET /v1/me/seats`), itself or through its groups.
    pub async fn my_seats(&self, ctx: &Ctx, lang: &str) -> Result<Value> {
        let c = self.client().await?;
        Ok(json!({"seats": self.held_entries(&**c, ctx, ctx.me(), true, lang).await?}))
    }

    /// The seats carrier `x` holds (`GET /v1/carriers/{id}/seats`): for a caller who reads the
    /// carrier, in the rooms the caller reads.
    pub async fn carrier_seats(&self, ctx: &Ctx, x: Uuid, lang: &str) -> Result<Value> {
        let c = self.client().await?;
        let types = types_of(&**c, ctx.tenant, x, None).await?;
        if !self.model.set_is_a(types.keys(), "base:Carrier") || self.summary(&**c, ctx, x, lang).await?.is_none() {
            return Err(room_unknown(x));
        }
        Ok(json!({"seats": self.held_entries(&**c, ctx, x, x == ctx.me(), lang).await?}))
    }

    /// `seat-holders` of the module runtime: the seats of room `room` (or only `seat`) with
    /// their direct holders, for a carrier who reads the room (`object.not_found` otherwise).
    pub async fn seat_holders_on<C: GenericClient>(&self, c: &C, ctx: &Ctx, room: Uuid, seat: Option<&str>) -> Result<Value> {
        if !self.readable_on(c, ctx, room).await? || !types_of(c, ctx.tenant, room, None).await?.contains_key(ROOM) {
            return Err(room_unknown(room));
        }
        let kind = self.room_kind_on(c, ctx.tenant, room).await?;
        let Some((_, k)) = kind.as_deref().and_then(|k| self.model.room_kind(k)) else { return Ok(json!({"seats": []})) };
        if let Some(s) = seat
            && k.seat(s).is_none()
        {
            return Err(BaseError::not_found("seat.unknown", "the room has no kind with this seat")
                .with("room", room.to_string())
                .with("seat", s));
        }
        let groups = crate::order::seats_of_room(c, &self.model, ctx.tenant, room).await?;
        let mut seats = vec![];
        for sd in k.seats.iter().filter(|sd| seat.is_none_or(|s| s == sd.name)) {
            let mut holders = vec![];
            for (_, _, ms) in groups.iter().filter(|(s, _, _)| s == &sd.name) {
                for h in ms {
                    let types = types_of(c, ctx.tenant, *h, None).await?;
                    let t = if self.model.set_is_a(types.keys(), GROUP) { "group" } else { "account" };
                    holders.push(json!({"id": h, "type": t}));
                }
            }
            seats.push(json!({"name": sd.name, "holders": holders}));
        }
        Ok(json!({"seats": seats}))
    }

    /// `seats-of` of the module runtime: the seats carrier `x` holds in rooms the module's
    /// carrier reads.
    pub async fn seats_of_on<C: GenericClient>(&self, c: &C, ctx: &Ctx, x: Uuid) -> Result<Value> {
        let mut out = vec![];
        for h in self.seats_held(c, ctx.tenant, x).await? {
            if !self.readable_on(c, ctx, h.room).await? {
                continue;
            }
            let mut v = json!({"room": h.room, "seat": h.seat, "kind": h.kind});
            // the group the seat is held through, where the carrier reads it
            if let Some(g) = h.via
                && self.readable_on(c, ctx, g).await?
            {
                v["via"] = json!(g);
            }
            out.push(v);
        }
        Ok(json!({"seats": out}))
    }

    /// An order run as code of module `module` with the identity of its carrier `carrier`
    /// (qualified), as module code that impersonates the carrier runs it; without hooks. For
    /// the kernel's tests of what only a module's carrier may do (room kinds, seats filled by
    /// operation); module code runs through the module runtime. Test builds only (feature
    /// `test-hooks`).
    #[cfg(any(test, feature = "test-hooks"))]
    #[doc(hidden)]
    pub async fn execute_as_carrier(
        &self,
        tenant: Uuid,
        module: &str,
        carrier: &str,
        order: &crate::order::Order,
    ) -> Result<crate::order::OrderResult> {
        let a = self.module_carrier(tenant, module, carrier).await?;
        let mut ctx = self.ctx(tenant, a).await?;
        ctx.order.module = Some(module.to_string());
        ctx.module_code = Some(module.to_string());
        self.execute(&mut ctx, order).await
    }
}
