//! Room kinds and seats.
//!
//! A room may carry a kind (`base:Room.kind`, `<module>:<kind>`) a module declares in
//! `roomKinds`. The kind names seats; a seat at a room is a group of the kernel's (a seat group,
//! `base:Group.seat` = `<module>:<kind>/<seat>`, named `seat:<room>:<seat>`) that lies in the
//! room and holds an assignment of each profile of the seat at the room (origin
//! `seat:<module>:<kind>/<seat>`). Seating is a membership in that group (`seat`, `unseat`); only
//! the kernel writes seat groups, their assignments and their memberships (`seat.kernel_only`),
//! and a seat group acts nowhere else (`seat.holder_invalid`, reason `seat`).
//!
//! Who seats: for every seat, `grant` on `base:GroupMembership` at the room and the limits of
//! granting over the seat's profiles (as for creating each assignment). A seat with `fill:
//! "operation"` is seated only by module code of the kind's module running as its carrier; one
//! with `fill: "grant"` by anyone with those rights. `fill` governs seating only: whoever has
//! those rights unseats from any seat, and every holder takes itself off (also at a room it does
//! not read). A carrier of the kind's module unseats without the limit of its own rights (a
//! module ends its own assignments). An order of an agent a person invited seats and unseats
//! nobody.
//!
//! Each change is noted for the `seat` hooks (run by the module runtime after the operation) and
//! rewrites the references the kind's module derives from the seats (`@seat`) at the objects the
//! room serves, in the same order, without hooks; frozen objects keep their value. The same
//! references follow a served object linked to a room or let go of it, given the served type, or
//! cloned.
//!
//! TODO(module update): what an update of a module does to its kinds and their rooms (a kind or a
//! seat dropped, profiles of a seat changed, rooms named in `rooms` with a kind) and the report of
//! it come with the module sync of room kinds.
//! TODO(rights): conditions of seat profiles on the served object, and `fill` beyond seating.
//! TODO(versions): the version list could name seating as the reason of a derived reference's
//! change; it shows as a change of the reference for now.

use super::{Exec, GROUP, GROUP_MEMBERSHIP, MEMBERSHIP_GROUP, MEMBERSHIP_MEMBER, ROOM, delegated_refusal, denied};
use crate::context::db;
use crate::read::{anc_path, state_of, types_of};
use crate::schema::{col, ref_table, type_table};
use i3cm_core::catalog::{Art, GROUP_SEAT_ATTR, Model, ROOM_KIND_ATTR, RoomKindDef, SEAT_PREFIX, SeatDef};
use i3cm_core::{BaseError, Result};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use tokio_postgres::GenericClient;
use uuid::Uuid;

/// A change of seating: holder `holder` seated on (`add`) or taken off seat `seat` of room `room`
/// of kind `kind`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeatChange {
    pub room: Uuid,
    pub kind: String,
    pub seat: String,
    pub holder: Uuid,
    pub add: bool,
}

/// A live assignment a group holds: its id, profile, `profileRooms`, mask and room.
struct HeldAssignment {
    id: Uuid,
    profile: String,
    profile_rooms: bool,
    mask: Option<String>,
    room: Option<Uuid>,
}

/// For each derived reference of an object: the holders it should point to and its live links
/// (link id, target).
type DerivedPlan = Vec<(BTreeSet<Uuid>, Vec<(Uuid, Uuid)>)>;

/// The name of the seat group of seat `seat` at room `room`.
pub(crate) fn seat_group_name(room: Uuid, seat: &str) -> String {
    format!("{SEAT_PREFIX}{room}:{seat}")
}

/// The SQL condition that group `g` (an alias of the group table) is a seat group of room
/// `$room` the kernel made: a live `base:Group`, named `seat:<room>:<seat>`, marked
/// `<kind>/<seat>` with the room's kind, and lying in the room. Only the kernel names and marks
/// such a group, but a match by name alone would also take a group that lies elsewhere.
pub(crate) fn seat_group_cond(m: &Model, room: &str, prefix_len: &str) -> Result<String> {
    let rt = type_table(m.require_type(ROOM)?);
    Ok(format!(
        "g.{seat} = (SELECT r.{kind} FROM {rt} r WHERE r.tenant_id=g.tenant_id AND r.object_id={room} AND r.valid_to IS NULL LIMIT 1) || '/' || substr(g.{name}, {prefix_len}) \
         AND EXISTS (SELECT 1 FROM object_room p WHERE p.tenant_id=g.tenant_id AND p.object_id=g.object_id AND p.room_id={room} AND p.valid_to IS NULL) \
         AND EXISTS (SELECT 1 FROM object_type y WHERE y.tenant_id=g.tenant_id AND y.object_id=g.object_id AND y.type_name='{GROUP}' AND y.valid_to IS NULL AND y.deleted_at IS NULL)",
        seat = col(GROUP_SEAT_ATTR),
        kind = col(ROOM_KIND_ATTR),
        name = col("name"),
    ))
}

/// The seat groups at room `room` with their seat (`<module>:<kind>/<seat>`), and their direct
/// members (accounts and groups), each as (seat name, group, members).
pub(crate) async fn seats_of_room<C: GenericClient>(c: &C, m: &Model, tenant: Uuid, room: Uuid) -> Result<Vec<(String, Uuid, Vec<Uuid>)>> {
    let gt = type_table(m.require_type(GROUP)?);
    let cond = seat_group_cond(m, "$4", "$3")?;
    let (Some(gr), Some(mr)) = (m.ref_def(MEMBERSHIP_GROUP), m.ref_def(MEMBERSHIP_MEMBER)) else { return Ok(vec![]) };
    let (gr, mr) = (ref_table(gr), ref_table(mr));
    let prefix = format!("{SEAT_PREFIX}{room}:");
    let rows = c
        .query(
            &format!(
                "SELECT g.object_id, g.{seat}, substr(g.{name}, $3), x.b_id FROM {gt} g \
                 JOIN object_state s ON s.tenant_id=g.tenant_id AND s.object_id=g.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                 LEFT JOIN ({gr} k JOIN object_state ks ON ks.tenant_id=k.tenant_id AND ks.object_id=k.a_id AND ks.valid_to IS NULL AND ks.deleted_at IS NULL \
                   JOIN {mr} x ON x.tenant_id=k.tenant_id AND x.a_id=k.a_id AND x.valid_to IS NULL \
                   JOIN object_state xs ON xs.tenant_id=x.tenant_id AND xs.object_id=x.b_id AND xs.valid_to IS NULL AND xs.deleted_at IS NULL) \
                   ON k.tenant_id=g.tenant_id AND k.b_id=g.object_id AND k.valid_to IS NULL \
                 WHERE g.tenant_id=$1 AND g.valid_to IS NULL AND g.{seat} IS NOT NULL AND starts_with(g.{name}, $2) AND {cond} ORDER BY 3, 4",
                seat = col(GROUP_SEAT_ATTR),
                name = col("name"),
            ),
            &[&tenant, &prefix, &((prefix.chars().count() + 1) as i32), &room],
        )
        .await
        .map_err(db)?;
    let mut out: Vec<(String, Uuid, Vec<Uuid>)> = vec![];
    for r in rows {
        let (g, seat, member): (Uuid, String, Option<Uuid>) = (r.get(0), r.get(2), r.get(3));
        match out.last_mut() {
            Some((s, x, ms)) if *x == g && *s == seat => ms.extend(member),
            _ => out.push((seat, g, member.into_iter().collect())),
        }
    }
    Ok(out)
}

/// `seat.unknown`: room `room` has no kind, or its kind no seat `seat`.
fn seat_unknown(room: Uuid, seat: &str) -> BaseError {
    BaseError::not_found("seat.unknown", "the room has no kind with this seat").with("room", room.to_string()).with("seat", seat)
}

/// `seat.holder_invalid` for `holder`, with the reason.
fn holder_invalid(holder: Uuid, reason: &str) -> BaseError {
    BaseError::invalid("seat.holder_invalid", "this carrier cannot hold the seat").with("holder", holder.to_string()).with("reason", reason)
}

/// `seat.kernel_only`: a seat group, its assignments and memberships are the kernel's.
pub(crate) fn kernel_only(id: Uuid) -> BaseError {
    BaseError::conflict("seat.kernel_only", "only the kernel writes seat groups, their assignments and their memberships")
        .with("id", id.to_string())
}

impl Exec<'_> {
    /// The kind of room `room` (`base:Room.kind`), if it has one.
    pub(super) async fn room_kind_of(&self, room: Uuid) -> Result<Option<String>> {
        let rt = type_table(self.m.require_type(ROOM)?);
        let row = self
            .tx
            .query_opt(
                &format!("SELECT {} FROM {rt} WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL LIMIT 1", col(ROOM_KIND_ATTR)),
                &[&self.tenant(), &room],
            )
            .await
            .map_err(db)?;
        Ok(row.and_then(|r| r.get::<_, Option<String>>(0)).filter(|k| !k.is_empty()))
    }

    /// The seat group `group` is (`<module>:<kind>/<seat>`), if it is one.
    pub(super) async fn seat_of_group(&self, group: Uuid) -> Result<Option<String>> {
        let gt = type_table(self.m.require_type(GROUP)?);
        let row = self
            .tx
            .query_opt(
                &format!("SELECT {} FROM {gt} WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL LIMIT 1", col(GROUP_SEAT_ATTR)),
                &[&self.tenant(), &group],
            )
            .await
            .map_err(db)?;
        Ok(row.and_then(|r| r.get::<_, Option<String>>(0)).filter(|s| !s.is_empty()))
    }

    /// The live seat group of seat `seat` at room `room` (one the kernel made, lying in the room).
    async fn seat_group(&self, room: Uuid, seat: &str) -> Result<Option<Uuid>> {
        let gt = type_table(self.m.require_type(GROUP)?);
        let name = seat_group_name(room, seat);
        let row = self
            .tx
            .query_opt(
                &format!(
                    "SELECT g.object_id FROM {gt} g JOIN object_state s ON s.tenant_id=g.tenant_id AND s.object_id=g.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                     WHERE g.tenant_id=$1 AND g.{} = $2 AND g.valid_to IS NULL AND {} LIMIT 1",
                    col("name"),
                    seat_group_cond(self.m, "$3", "$4")?
                ),
                &[&self.tenant(), &name, &room, &((name.chars().count() - seat.chars().count() + 1) as i32)],
            )
            .await
            .map_err(db)?;
        Ok(row.map(|r| r.get(0)))
    }

    /// The live memberships of group `group` with their member.
    async fn memberships_of(&self, group: Uuid) -> Result<Vec<(Uuid, Uuid)>> {
        let (Some(gr), Some(mr)) = (self.m.ref_def(MEMBERSHIP_GROUP), self.m.ref_def(MEMBERSHIP_MEMBER)) else { return Ok(vec![]) };
        let (gr, mr) = (ref_table(gr), ref_table(mr));
        let rows = self
            .tx
            .query(
                &format!(
                    "SELECT k.a_id, x.b_id FROM {gr} k JOIN object_state ks ON ks.tenant_id=k.tenant_id AND ks.object_id=k.a_id AND ks.valid_to IS NULL AND ks.deleted_at IS NULL \
                     JOIN {mr} x ON x.tenant_id=k.tenant_id AND x.a_id=k.a_id AND x.valid_to IS NULL \
                     WHERE k.tenant_id=$1 AND k.b_id=$2 AND k.valid_to IS NULL ORDER BY 1"
                ),
                &[&self.tenant(), &group],
            )
            .await
            .map_err(db)?;
        Ok(rows.iter().map(|r| (r.get(0), r.get(1))).collect())
    }

    /// Whether the caller is a carrier of `module` running that module's code.
    pub(super) async fn carrier_of(&self, module: &str) -> Result<bool> {
        if self.ctx.module_code.as_deref() != Some(module) && self.ctx.order.module.as_deref() != Some(module) {
            return Ok(false);
        }
        Ok(self
            .tx
            .query_opt(
                "SELECT 1 FROM module_carrier WHERE tenant_id=$1 AND module=$2 AND account=$3",
                &[&self.tenant(), &module, &self.ctx.me()],
            )
            .await
            .map_err(db)?
            .is_some())
    }

    /// Run the kernel's own writes of a seat: as the kernel (no rights of the caller asked, no
    /// guard for invited agents), the caller's identity back afterwards.
    fn enter_kernel(&mut self) -> (i3cm_core::rights::Subject, Option<crate::context::Delegated>) {
        let k = crate::operator::kernel_ctx(self.ctx.tenant, self.ctx.root, self.ctx.operator).subject;
        (std::mem::replace(&mut self.ctx.subject, k), self.ctx.delegated.take())
    }

    fn leave_kernel(&mut self, saved: (i3cm_core::rights::Subject, Option<crate::context::Delegated>)) {
        self.ctx.subject = saved.0;
        self.ctx.delegated = saved.1;
    }

    /// `seat` (`add`) or `unseat` of `holder` on seat `seat` of room `room`. A holder takes itself
    /// off a seat also at a room it cannot read (it sees the seat in its own list of seats); to
    /// such a caller every refusal is the one for an unknown room.
    pub(super) async fn seat_op(&mut self, room: &str, seat: &str, holder: &str, add: bool) -> Result<()> {
        let rid = self.resolve(room)?;
        self.resolve(holder)?;
        // an order of an agent a person invited seats and unseats nobody
        if self.ctx.delegated.is_some() && !self.ctx.subject.kernel() {
            return Err(delegated_refusal(self.ctx, GROUP_MEMBERSHIP));
        }
        let blind = !add
            && !self.ctx.subject.kernel()
            && self.resolve(holder)? == self.ctx.me()
            && !self.store.readable_on(self.tx, self.ctx, rid).await?;
        let r = self.seat_op_inner(room, seat, holder, add).await;
        match r {
            Err(e)
                if blind
                    && (e.kind == i3cm_core::ErrorKind::NotFound || e.error_id.starts_with("seat.") || e.error_id == "room.protected") =>
            {
                Err(super::not_found(rid))
            }
            r => r,
        }
    }

    async fn seat_op_inner(&mut self, room: &str, seat: &str, holder: &str, add: bool) -> Result<()> {
        let tenant = self.tenant();
        let room = self.resolve(room)?;
        let holder = self.resolve(holder)?;
        let kernel = self.ctx.subject.kernel();
        // the room stays while the order runs; the seat group is locked before its holders are read
        self.hold(&[room], false).await?;
        self.lock_seats(&[room]).await?;
        self.live(room).await?;
        // rights on memberships of the seat group: at the room itself, as for its assignments
        let path = anc_path(self.tx, tenant, room).await?;
        let places = vec![path.clone()];
        if !types_of(self.tx, tenant, room, None).await?.contains_key(ROOM) {
            return Err(seat_unknown(room, seat));
        }
        let kind = self.room_kind_of(room).await?.ok_or_else(|| seat_unknown(room, seat))?;
        let (module, def) = match self.m.room_kind(&kind) {
            Some((m, k)) if !self.ctx.inactive.contains(&m.name) => (m.name.clone(), k.clone()),
            _ => return Err(seat_unknown(room, seat)),
        };
        let sd = def.seat(seat).cloned().ok_or_else(|| seat_unknown(room, seat))?;
        if add && def.retired {
            return Err(BaseError::conflict("seat.retired", "the room kind is retired: its seats take no new holders")
                .with("room", room.to_string())
                .with("kind", kind.clone()));
        }
        // the holder: a live account or group
        let ht = match state_of(self.tx, tenant, holder, None).await? {
            Some(s) if s.deleted.is_none() => types_of(self.tx, tenant, holder, None).await?,
            _ => return Err(super::not_found(holder)),
        };
        let carrier = self.carrier_of(&module).await?;
        // `fill` governs seating only: every holder takes itself off any seat
        let self_unseat = !add && holder == self.ctx.me();
        // the seats of a protected room stay as they are: no holder takes itself off either
        if self_unseat && let Some(p) = self.ctx.subject.protecting(Art::Grant, &places) {
            return Err(super::protected_error(p, Art::Grant.as_str()).with("seat", seat));
        }
        if !kernel && !self_unseat {
            if add && !sd.by_grant() && !carrier {
                let mut e = BaseError::conflict("seat.operation_only", "only the room kind's module seats this seat")
                    .with("room", room.to_string())
                    .with("seat", seat);
                if let Some(op) = &sd.operation {
                    e = e.with("operation", format!("{module}:{op}"));
                }
                return Err(e);
            }
            if !self.ctx.subject.may(Art::Grant, GROUP_MEMBERSHIP, &places) {
                return Err(denied(Art::Grant, GROUP_MEMBERSHIP).with("room", room.to_string()));
            }
            // the limits of granting over the seat's profiles, as for making each assignment;
            // the module's carrier takes its own profiles back without them
            if add || !carrier {
                for p in &sd.profiles {
                    let Some(info) = super::profile_info(self.tx, tenant, p).await? else { continue };
                    let g = super::grants::Grant { profile: p.clone(), room, profile_rooms: false };
                    self.check_limits(&g, &info, &path).await?;
                }
            }
        }
        let group = self.seat_group(room, seat).await?;
        if add {
            self.check_holder(holder, &ht, &sd).await?;
            let saved = self.enter_kernel();
            let r = match group {
                Some(g) => self.lock(&[g]).await.map(|_| g),
                None => self.create_seat_group(room, &kind, &module, &sd).await,
            };
            self.leave_kernel(saved);
            let group = r?;
            let members = self.memberships_of(group).await?;
            if members.iter().any(|(_, x)| *x == holder) {
                return Ok(());
            }
            // a deactivated account takes no new seat; one it holds stays, and `adopt` keeps the
            // members it finds
            if self.m.set_is_a(ht.keys(), "base:Account") && !self.store.account_active(self.tx, self.tenant(), holder).await? {
                return Err(holder_invalid(holder, "deactivated"));
            }
            if sd.single
                && let Some((_, other)) = members.first()
            {
                let mut e = BaseError::conflict("seat.single_taken", "the seat has a holder already")
                    .with("room", room.to_string())
                    .with("seat", seat);
                if kernel || self.store.readable_on(self.tx, self.ctx, *other).await? {
                    e = e.with("holder", other.to_string());
                }
                return Err(e.hint("take the holder off the seat in the same order first (unseat, then seat)"));
            }
            let saved = self.enter_kernel();
            let r = async {
                let id = Uuid::new_v4();
                let types: BTreeMap<String, Map<String, Value>> = [(GROUP_MEMBERSHIP.to_string(), Map::new())].into();
                self.create_in(id, &[room], &types).await?;
                self.link(MEMBERSHIP_GROUP, &id.to_string(), &group.to_string(), &None).await?;
                self.link(MEMBERSHIP_MEMBER, &id.to_string(), &holder.to_string(), &None).await
            }
            .await;
            self.leave_kernel(saved);
            r?;
        } else {
            let not_holder = || {
                BaseError::not_found("seat.not_holder", "the carrier does not hold this seat")
                    .with("room", room.to_string())
                    .with("seat", seat)
                    .with("holder", holder.to_string())
            };
            let group = group.ok_or_else(not_holder)?;
            let saved = self.enter_kernel();
            let r = self.lock(&[group]).await;
            self.leave_kernel(saved);
            r?;
            let ids: Vec<Uuid> = self.memberships_of(group).await?.into_iter().filter(|(_, x)| *x == holder).map(|(i, _)| i).collect();
            if ids.is_empty() {
                return Err(not_holder());
            }
            let saved = self.enter_kernel();
            let r = async {
                for id in ids {
                    Box::pin(self.apply(&super::Op::Delete { id: id.to_string() })).await?;
                }
                Ok::<(), BaseError>(())
            }
            .await;
            self.leave_kernel(saved);
            r?;
        }
        // the delete of a membership notes its change itself (as when its holder goes)
        let change = SeatChange { room, kind: kind.clone(), seat: seat.to_string(), holder, add };
        if !self.seat_changes.contains(&change) {
            self.seat_changes.push(change);
        }
        self.seat_holders.remove(&room);
        self.sync_derived(room, &kind).await
    }

    /// `adopt`: group `group`, lying in room `room`, becomes the seat group of seat `seat` of the
    /// room's kind, with its members as holders. Only a carrier of the kind's module adopts, with
    /// the rights to seat (`grant` on `base:GroupMembership` at the room and the limits of
    /// granting over the seat's profiles). The group's live assignments must be exactly the
    /// seat's profiles at the room (no `profileRooms`, no mask; `seat.adopt_mismatch` names what is
    /// missing and what is extra; an extra one at a room the caller cannot read only as `hidden`);
    /// it is no member of another group and none a module's sync registered; every member is
    /// visible to the caller as the holder of `seat` must be (otherwise `reason: "members"`,
    /// naming none) and passes the checks of `seat`, and a `single` seat takes one account. The
    /// group is locked (as the kernel) before its assignments and members are read: a link to it
    /// waits for this order and is then refused as one to a seat group. A seat group the seat has
    /// at the room already: `seat.adopt_exists`. The kernel renames the group
    /// `seat:<room>:<seat>`, marks it, and writes the origin of its assignments as the seat's, so
    /// the group gains or loses no right in the step; each member is noted as seated (`add`) and
    /// the derived references are written.
    pub(super) async fn adopt_op(&mut self, room: &str, seat: &str, group: &str) -> Result<()> {
        let tenant = self.tenant();
        let room = self.resolve(room)?;
        let group = self.resolve(group)?;
        if self.ctx.delegated.is_some() && !self.ctx.subject.kernel() {
            return Err(delegated_refusal(self.ctx, GROUP_MEMBERSHIP));
        }
        let kernel = self.ctx.subject.kernel();
        self.hold(&[room], false).await?;
        self.lock_seats(&[room]).await?;
        self.live(room).await?;
        let path = anc_path(self.tx, tenant, room).await?;
        if !types_of(self.tx, tenant, room, None).await?.contains_key(ROOM) {
            return Err(seat_unknown(room, seat));
        }
        let kind = self.room_kind_of(room).await?.ok_or_else(|| seat_unknown(room, seat))?;
        let (module, def) = match self.m.room_kind(&kind) {
            Some((m, k)) if !self.ctx.inactive.contains(&m.name) => (m.name.clone(), k.clone()),
            _ => return Err(seat_unknown(room, seat)),
        };
        let sd = def.seat(seat).cloned().ok_or_else(|| seat_unknown(room, seat))?;
        if def.retired {
            return Err(BaseError::conflict("seat.retired", "the room kind is retired: its seats take no new holders")
                .with("room", room.to_string())
                .with("kind", kind.clone()));
        }
        if !kernel {
            if !self.carrier_of(&module).await? {
                return Err(BaseError::conflict("seat.operation_only", "only the room kind's module adopts a group as a seat")
                    .with("room", room.to_string())
                    .with("seat", seat));
            }
            let places = vec![path.clone()];
            if !self.ctx.subject.may(Art::Grant, GROUP_MEMBERSHIP, &places) {
                return Err(denied(Art::Grant, GROUP_MEMBERSHIP).with("room", room.to_string()));
            }
            for p in &sd.profiles {
                let Some(info) = super::profile_info(self.tx, tenant, p).await? else { continue };
                let g = super::grants::Grant { profile: p.clone(), room, profile_rooms: false };
                self.check_limits(&g, &info, &path).await?;
            }
        }
        if self.seat_group(room, seat).await?.is_some() {
            return Err(BaseError::conflict("seat.adopt_exists", "the seat has a seat group at the room already")
                .with("room", room.to_string())
                .with("seat", seat));
        }
        let mismatch = |reason: &str| {
            BaseError::conflict("seat.adopt_mismatch", "the group does not match the seat")
                .with("room", room.to_string())
                .with("seat", seat)
                .with("group", group.to_string())
                .with("reason", reason)
        };
        // the group under the kernel's row lock before anything of it is read: a link to it made
        // meanwhile (an assignment, a membership in it or of it) has committed, and one made from
        // now on waits for this order and is then refused as one to a seat group
        let saved = self.enter_kernel();
        let r = self.lock(&[group]).await;
        self.leave_kernel(saved);
        r?;
        // the group: a live base:Group lying in the room, no seat group yet, none a module's sync
        // keeps
        let (rooms, _) = self.live(group).await?;
        let gtypes = types_of(self.tx, tenant, group, None).await?;
        if !self.m.set_is_a(gtypes.keys(), GROUP) {
            return Err(mismatch("group"));
        }
        self.check_managed_object(group).await?;
        if self.seat_of_group(group).await?.is_some() {
            return Err(holder_invalid(group, "seat"));
        }
        if !rooms.contains(&room) {
            return Err(mismatch("room").hint("put the group into the room first"));
        }
        // no member of another group
        if let Some(mr) = self.m.ref_def(MEMBERSHIP_MEMBER).map(ref_table) {
            let member_of = self
                .tx
                .query_opt(
                    &format!(
                        "SELECT 1 FROM {mr} x JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.a_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                         WHERE x.tenant_id=$1 AND x.b_id=$2 AND x.valid_to IS NULL LIMIT 1"
                    ),
                    &[&tenant, &group],
                )
                .await
                .map_err(db)?;
            if member_of.is_some() {
                return Err(mismatch("member").hint("end the group's memberships in other groups first, in the same order"));
            }
        }
        // its members: each one visible to the caller, as `seat` asks of its holder (the
        // caller's own account and groups need no read right); otherwise one refusal that names
        // no member and no count
        let members = self.memberships_of(group).await?;
        let mut holders: Vec<Uuid> = vec![];
        for (_, x) in &members {
            if !holders.contains(x) {
                holders.push(*x);
            }
        }
        if !kernel {
            for h in &holders {
                if self.new_objects.contains(h) || self.ctx.subject.carriers.contains(h) {
                    continue;
                }
                // a member deleted since holds nothing (it is passed over below as well)
                if !state_of(self.tx, tenant, *h, None).await?.is_some_and(|s| s.deleted.is_none()) {
                    continue;
                }
                if !super::seen_by(self.store, self.tx, self.ctx, *h).await? {
                    return Err(mismatch("members").hint("the caller sees each member of the group"));
                }
            }
        }
        // its live assignments: exactly the seat's profiles at the room; an extra one at a room
        // the caller cannot read is not listed, `hidden: true` says there is at least one
        let assignments = self.held_assignments(group).await?;
        let want: BTreeSet<&str> = sd.profiles.iter().map(String::as_str).collect();
        let mut have: BTreeSet<&str> = BTreeSet::new();
        let mut extra: Vec<Value> = vec![];
        let mut hidden = false;
        for a in &assignments {
            if a.room == Some(room) && want.contains(a.profile.as_str()) && !a.profile_rooms && a.mask.is_none() {
                have.insert(a.profile.as_str());
                continue;
            }
            if let Some(r) = a.room
                && r != room
                && !kernel
                && !self.store.readable_on(self.tx, self.ctx, r).await?
            {
                hidden = true;
                continue;
            }
            let mut x = serde_json::json!({"profile": a.profile, "room": a.room.map(|r| r.to_string())});
            if a.profile_rooms {
                x["profileRooms"] = Value::Bool(true);
            }
            if let Some(m) = &a.mask {
                x["mask"] = Value::String(m.clone());
            }
            extra.push(x);
        }
        let missing: Vec<&str> = want.difference(&have).copied().collect();
        if !missing.is_empty() || !extra.is_empty() || hidden {
            let mut e = mismatch("assignments").with("missing", serde_json::json!(missing)).with("extra", Value::Array(extra));
            if hidden {
                e = e.with("hidden", true);
            }
            return Err(
                e.hint("end the group's other assignments first, in the same order, and give it each profile of the seat at the room")
            );
        }
        // its members: each one a holder `seat` would take
        let mut htypes = vec![];
        for h in &holders {
            let ht = match state_of(self.tx, tenant, *h, None).await? {
                Some(s) if s.deleted.is_none() => types_of(self.tx, tenant, *h, None).await?,
                _ => continue,
            };
            htypes.push((*h, ht));
        }
        if sd.single && (htypes.len() > 1 || htypes.iter().any(|(_, t)| self.m.set_is_a(t.keys(), GROUP))) {
            return Err(mismatch("single").with("members", htypes.len() as u64));
        }
        for (h, ht) in &htypes {
            self.check_holder(*h, ht, &sd).await?;
        }
        // as the kernel: the group renamed and marked, the origin of its assignments the seat's
        let mut ids: Vec<Uuid> = vec![group];
        ids.extend(assignments.iter().map(|a| a.id));
        ids.sort();
        let saved = self.enter_kernel();
        let r = async {
            self.lock(&ids).await?;
            self.not_frozen(group, None).await?;
            let mut values = Map::new();
            values.insert("name".into(), Value::String(seat_group_name(room, seat)));
            values.insert(GROUP_SEAT_ATTR.into(), Value::String(format!("{kind}/{seat}")));
            if values.keys().any(|k| self.store.search_relevant(GROUP, k)) {
                self.searched.insert(group);
            }
            self.version_type_row(group, GROUP, &values, None).await?;
            self.touched.insert(group);
            let mut origin = Map::new();
            origin.insert("origin".into(), Value::String(format!("{SEAT_PREFIX}{kind}/{seat}")));
            for a in &assignments {
                self.version_type_row(a.id, super::ASSIGNMENT, &origin, None).await?;
                self.touched.insert(a.id);
            }
            Ok::<(), BaseError>(())
        }
        .await;
        self.leave_kernel(saved);
        r?;
        for (h, _) in htypes {
            let change = SeatChange { room, kind: kind.clone(), seat: seat.to_string(), holder: h, add: true };
            if !self.seat_changes.contains(&change) {
                self.seat_changes.push(change);
            }
        }
        self.seat_holders.remove(&room);
        self.sync_derived(room, &kind).await
    }

    /// The live assignments group `group` holds.
    async fn held_assignments(&self, group: Uuid) -> Result<Vec<HeldAssignment>> {
        let Some(hr) = self.m.ref_def(super::ASSIGNMENT_HOLDER).map(ref_table) else { return Ok(vec![]) };
        let at = type_table(self.m.require_type(super::ASSIGNMENT)?);
        let rows = self
            .tx
            .query(
                &format!(
                    "SELECT a.object_id, a.{profile}, coalesce(a.{pr}, false), nullif(a.{mask}, ''), \
                       (SELECT p.room_id FROM object_room p WHERE p.tenant_id=a.tenant_id AND p.object_id=a.object_id AND p.valid_to IS NULL LIMIT 1) \
                     FROM {hr} h JOIN {at} a ON a.tenant_id=h.tenant_id AND a.object_id=h.a_id AND a.valid_to IS NULL \
                     JOIN object_state s ON s.tenant_id=a.tenant_id AND s.object_id=a.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                     WHERE h.tenant_id=$1 AND h.b_id=$2 AND h.valid_to IS NULL ORDER BY 1",
                    profile = col("profile"),
                    pr = col("profileRooms"),
                    mask = col("mask"),
                ),
                &[&self.tenant(), &group],
            )
            .await
            .map_err(db)?;
        Ok(rows
            .iter()
            .map(|r| HeldAssignment { id: r.get(0), profile: r.get(1), profile_rooms: r.get(2), mask: r.get(3), room: r.get(4) })
            .collect())
    }

    /// Who may hold seat `sd`: a live account or group (`reason: "carrier"`); with `single` an
    /// account (`group`); no seat group (`seat`); no agent a person invited (`delegated`); for
    /// profiles meant for accounts an account (`assign`).
    async fn check_holder(&self, holder: Uuid, types: &BTreeMap<String, bool>, sd: &SeatDef) -> Result<()> {
        let group = self.m.set_is_a(types.keys(), GROUP);
        let account = self.m.set_is_a(types.keys(), "base:Account");
        if !group && !account {
            return Err(holder_invalid(holder, "carrier"));
        }
        if group {
            if sd.single {
                return Err(holder_invalid(holder, "group"));
            }
            if self.seat_of_group(holder).await?.is_some() {
                return Err(holder_invalid(holder, "seat"));
            }
            let for_accounts = sd
                .profiles
                .iter()
                .any(|p| self.m.catalog.modules.iter().flat_map(|m| &m.profiles).any(|d| &d.name == p && d.assign() == "account"));
            if for_accounts {
                return Err(holder_invalid(holder, "assign"));
            }
        }
        if account && self.store.delegation_of(self.tx, self.tenant(), holder).await?.is_some() {
            return Err(holder_invalid(holder, "delegated"));
        }
        // the host's controller account holds no profile and belongs to no group
        if self.ctx.operator && crate::hosts::is_host_account(self.tx, self.m, self.tenant(), holder).await? {
            return Err(crate::hosts::host_reserved(holder));
        }
        Ok(())
    }

    /// The seat group of seat `sd` at room `room` with an assignment of each of its profiles at
    /// the room (as the kernel).
    async fn create_seat_group(&mut self, room: Uuid, kind: &str, module: &str, sd: &SeatDef) -> Result<Uuid> {
        let group = Uuid::new_v4();
        let mut values = Map::new();
        values.insert("name".into(), Value::String(seat_group_name(room, &sd.name)));
        values.insert(GROUP_SEAT_ATTR.into(), Value::String(format!("{kind}/{}", sd.name)));
        let types: BTreeMap<String, Map<String, Value>> = [(GROUP.to_string(), values)].into();
        self.create_in(group, &[room], &types).await?;
        let _ = module;
        for p in &sd.profiles {
            self.seat_assignment(room, group, kind, &sd.name, p).await?;
        }
        Ok(group)
    }

    /// An assignment of profile `profile` to seat group `group` at room `room` (as the kernel).
    async fn seat_assignment(&mut self, room: Uuid, group: Uuid, kind: &str, seat: &str, profile: &str) -> Result<()> {
        let id = Uuid::new_v4();
        let mut values = Map::new();
        values.insert("profile".into(), Value::String(profile.to_string()));
        values.insert("profileRooms".into(), Value::Bool(false));
        values.insert("origin".into(), Value::String(format!("{SEAT_PREFIX}{kind}/{seat}")));
        let types: BTreeMap<String, Map<String, Value>> = [(super::ASSIGNMENT.to_string(), values)].into();
        self.create_in(id, &[room], &types).await?;
        self.link(super::ASSIGNMENT_HOLDER, &id.to_string(), &group.to_string(), &None).await
    }

    /// Room `room` got kind `kind` after it was created: a kind with `folder` makes it a
    /// coincident structure (`base:Folder` attached, its parent folder following its room, its
    /// coincident child rooms hanging in it), and the references derived from the kind's seats
    /// are written for the first time.
    pub(super) async fn kind_given(&mut self, room: Uuid, kind: &str) -> Result<()> {
        let folder = self.m.room_kind(kind).is_some_and(|(_, k)| k.is_folder());
        if folder && !types_of(self.tx, self.tenant(), room, None).await?.contains_key(i3cm_core::catalog::FOLDER) {
            let saved = self.enter_kernel();
            let r = async {
                let op = super::Op::Attach { id: room.to_string(), type_name: i3cm_core::catalog::FOLDER.to_string(), values: Map::new() };
                Box::pin(self.apply(&op)).await?;
                self.sync_coincident_parent(room).await?;
                let kids: Vec<Uuid> = self
                    .tx
                    .query("SELECT room_id FROM room_anc WHERE tenant_id=$1 AND anc_id=$2 AND depth=1", &[&self.tenant(), &room])
                    .await
                    .map_err(db)?
                    .iter()
                    .map(|r| r.get(0))
                    .collect();
                for k in kids {
                    self.sync_coincident_parent(k).await?;
                }
                Ok::<(), BaseError>(())
            }
            .await;
            self.leave_kernel(saved);
            r?;
        }
        self.sync_derived(room, kind).await
    }

    /// Bring the references derived from the seats of kind `kind` (`@seat`) at the live, not
    /// frozen objects room `room` serves to the holders of those seats now.
    pub(super) async fn sync_derived(&mut self, room: Uuid, kind: &str) -> Result<()> {
        if self.m.seat_refs(kind).next().is_none() {
            return Ok(());
        }
        let Some((_, def)) = self.m.room_kind(kind) else { return Ok(()) };
        let Some(serves) = def.serves.clone() else { return Ok(()) };
        let Some(via) = self.m.ref_at(&serves.type_name, &serves.via).cloned() else { return Ok(()) };
        if self.room_kind_of(room).await?.as_deref() != Some(kind) {
            return Ok(());
        }
        // the seat lock before the served objects are read (see `lock_seats`)
        self.lock_seats(&[room]).await?;
        let served: Vec<Uuid> = self
            .tx
            .query(
                &format!(
                    "SELECT v.a_id FROM {} v JOIN object_state s ON s.tenant_id=v.tenant_id AND s.object_id=v.a_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                     WHERE v.tenant_id=$1 AND v.b_id=$2 AND v.valid_to IS NULL ORDER BY 1",
                    ref_table(&via)
                ),
                &[&self.tenant(), &room],
            )
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect();
        for obj in served {
            self.sync_object(obj, kind).await?;
        }
        Ok(())
    }

    /// Object `obj` was linked to a room or let go of one over reference `reference`, or got a
    /// type: where a room kind serves objects over that reference (or of such a type), the
    /// references derived from its seats at `obj` follow the rooms `obj` is linked to now (none
    /// left: no holders).
    pub(super) async fn served_changed(&mut self, obj: Uuid, reference: Option<&str>, types: Option<&BTreeSet<String>>) -> Result<()> {
        let kinds: Vec<String> = self
            .m
            .room_kinds()
            .filter(|(full, _, k)| {
                let Some(serves) = &k.serves else { return false };
                if self.m.seat_refs(full).next().is_none() {
                    return false;
                }
                let by_ref = reference.is_some_and(|r| self.m.ref_at(&serves.type_name, &serves.via).is_some_and(|d| d.name == r));
                let by_type = types.is_some_and(|ts| self.m.set_is_a(ts.iter(), &serves.type_name));
                by_ref || by_type
            })
            .map(|(full, _, _)| full)
            .collect();
        for kind in kinds {
            self.sync_object(obj, &kind).await?;
        }
        Ok(())
    }

    /// Take the seat lock of each of `rooms` (a transaction-scoped advisory lock per room, in
    /// the order of the room ids) that this order does not hold yet. A change of seating takes
    /// it before it reads the objects the room serves, a write of derived references before it
    /// reads the holders: of two orders, one seating at a room and one linking an object to it
    /// (or giving it the served type), the later one sees what the earlier one wrote.
    pub(super) async fn lock_seats(&mut self, rooms: &[Uuid]) -> Result<()> {
        let todo: BTreeSet<Uuid> = rooms.iter().copied().filter(|r| !self.seat_holders.contains_key(r)).collect();
        let tenant = self.tenant();
        for r in todo {
            self.tx
                .execute(
                    "SELECT pg_advisory_xact_lock(hashtextextended('i3cm-seats:' || ($1::uuid)::text || ':' || ($2::uuid)::text, 0))",
                    &[&tenant, &r],
                )
                .await
                .map_err(db)?;
        }
        Ok(())
    }

    /// The seats of room `room` with their holders, read once per order under the room's seat
    /// lock (again after this order changed the room's seating).
    async fn holders_at(&mut self, room: Uuid) -> Result<Vec<(String, Uuid, Vec<Uuid>)>> {
        if let Some(h) = self.seat_holders.get(&room) {
            return Ok(h.clone());
        }
        self.lock_seats(&[room]).await?;
        let h = seats_of_room(self.tx, self.m, self.tenant(), room).await?;
        self.seat_holders.insert(room, h.clone());
        Ok(h)
    }

    /// For each reference in `refs` at object `obj`: the holders it should point to (those of
    /// the seats it derives from at the live rooms of kind `kind` `obj` is linked to over `via`)
    /// and its live links (link id, target).
    async fn derived_plan(
        &mut self,
        obj: Uuid,
        kind: &str,
        via: &i3cm_core::catalog::RefDef,
        refs: &[i3cm_core::catalog::RefDef],
    ) -> Result<DerivedPlan> {
        let tenant = self.tenant();
        let linked: Vec<Uuid> = self
            .tx
            .query(
                &format!("SELECT DISTINCT b_id FROM {} WHERE tenant_id=$1 AND a_id=$2 AND valid_to IS NULL ORDER BY 1", ref_table(via)),
                &[&tenant, &obj],
            )
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect();
        let mut rooms = vec![];
        for room in linked {
            if state_of(self.tx, tenant, room, None).await?.is_some_and(|s| s.deleted.is_none())
                && self.room_kind_of(room).await?.as_deref() == Some(kind)
            {
                rooms.push(room);
            }
        }
        // all seat locks first, in a stable order, then the holders
        self.lock_seats(&rooms).await?;
        let mut seats: Vec<(String, Uuid, Vec<Uuid>)> = vec![];
        for room in rooms {
            seats.extend(self.holders_at(room).await?);
        }
        let mut out = vec![];
        for r in refs {
            let want: BTreeSet<Uuid> = match &r.seat {
                Some(src) => seats.iter().filter(|(s, _, _)| src.seats.contains(s)).flat_map(|(_, _, ms)| ms.iter().copied()).collect(),
                None => BTreeSet::new(),
            };
            let have: Vec<(Uuid, Uuid)> = self
                .tx
                .query(
                    &format!("SELECT id, b_id FROM {} WHERE tenant_id=$1 AND a_id=$2 AND valid_to IS NULL", ref_table(r)),
                    &[&tenant, &obj],
                )
                .await
                .map_err(db)?
                .iter()
                .map(|x| (x.get(0), x.get(1)))
                .collect();
            out.push((want, have));
        }
        Ok(out)
    }

    /// Bring the references derived from the seats of kind `kind` at object `obj` (live, not
    /// frozen) to the holders of those seats at the rooms of that kind `obj` is linked to. The
    /// holders are read under the seat locks of those rooms; only where a reference differs is
    /// the object locked (and everything read again under that lock): a lock of someone else on
    /// an object whose references stay as they are stops nothing. A lock that does stop the
    /// write refuses the order as for any object it changes along, naming the object and the
    /// lock only to a caller who reads the object.
    async fn sync_object(&mut self, obj: Uuid, kind: &str) -> Result<()> {
        let refs: Vec<i3cm_core::catalog::RefDef> = self.m.seat_refs(kind).cloned().collect();
        let Some((_, def)) = self.m.room_kind(kind) else { return Ok(()) };
        let Some(serves) = def.serves.clone() else { return Ok(()) };
        let Some(via) = self.m.ref_at(&serves.type_name, &serves.via).cloned() else { return Ok(()) };
        let tenant = self.tenant();
        if !state_of(self.tx, tenant, obj, None).await?.is_some_and(|s| s.deleted.is_none()) {
            return Ok(());
        }
        let ot = types_of(self.tx, tenant, obj, None).await?;
        let refs: Vec<_> = refs.into_iter().filter(|r| r.seat.is_some() && self.m.set_is_a(ot.keys(), &r.holder.type_name)).collect();
        if refs.is_empty() || self.is_frozen(obj).await? {
            return Ok(());
        }
        let same = |plan: &DerivedPlan| plan.iter().all(|(want, have)| have.iter().map(|(_, b)| *b).collect::<BTreeSet<_>>() == *want);
        if same(&self.derived_plan(obj, kind, &via, &refs).await?) {
            return Ok(());
        }
        // locked as the kernel ends links: no write of the caller's (no park-room check now, a
        // later write of the caller's on it is checked then), a refusal names nothing of an
        // object the caller does not read
        let fresh = !self.locked.contains(&obj) && !self.new_objects.contains(&obj);
        self.kernel_ends = true;
        let r = self.lock(&[obj]).await;
        self.kernel_ends = false;
        r?;
        if fresh && !self.ctx.subject.kernel() {
            self.weak.locked.insert(obj);
        }
        if self.is_frozen(obj).await? {
            return Ok(());
        }
        let plan = self.derived_plan(obj, kind, &via, &refs).await?;
        for (r, (want, have)) in refs.iter().zip(plan) {
            let had: BTreeSet<Uuid> = have.iter().map(|(_, b)| *b).collect();
            if had == want {
                continue;
            }
            let tb = ref_table(r);
            for (lid, b) in &have {
                if !want.contains(b) {
                    self.tx
                        .execute(
                            &format!("UPDATE {tb} SET valid_to=$3 WHERE tenant_id=$1 AND id=$2 AND valid_to IS NULL"),
                            &[&tenant, lid, &self.txn],
                        )
                        .await
                        .map_err(db)?;
                    self.unlinked.push(*lid);
                    self.ends.insert(*b);
                }
            }
            for b in want.iter().filter(|b| !had.contains(b)) {
                let lid = Uuid::new_v4();
                self.tx
                    .execute(
                        &format!("INSERT INTO {tb} (tenant_id, id, a_id, b_id, rank, valid_from) VALUES ($1,$2,$3,$4,NULL,$5)"),
                        &[&tenant, &lid, &obj, b, &self.txn],
                    )
                    .await
                    .map_err(db)?;
                self.links.push(lid);
                self.ends.insert(*b);
            }
            self.touched.insert(obj);
        }
        Ok(())
    }

    /// Before a delete ends the memberships among `cascade` (its holder is deleted): the changes
    /// of seating it makes, for seat groups that stay (a room deleted takes its seats along
    /// without a change of seating).
    pub(super) async fn cascaded_seats(&self, cascade: &[Uuid], gone: &[Uuid]) -> Result<Vec<SeatChange>> {
        let mut out = vec![];
        for x in cascade {
            if !self.m.set_is_a(types_of(self.tx, self.tenant(), *x, None).await?.keys(), GROUP_MEMBERSHIP) {
                continue;
            }
            let Some(g) = self.group_of_membership(*x).await? else { continue };
            if cascade.contains(&g) || gone.contains(&g) {
                continue;
            }
            let Some(seat) = self.seat_of_group(g).await? else { continue };
            let Some((kind, name)) = seat.rsplit_once('/') else { continue };
            let Some(member) = self.member_of(*x).await? else { continue };
            let gt = type_table(self.m.require_type(GROUP)?);
            let room: Option<String> = self
                .tx
                .query_opt(
                    &format!("SELECT {} FROM {gt} WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL LIMIT 1", col("name")),
                    &[&self.tenant(), &g],
                )
                .await
                .map_err(db)?
                .map(|r| r.get(0));
            let Some(room) =
                room.and_then(|n| n.strip_prefix(SEAT_PREFIX).and_then(|r| r.split(':').next()).and_then(|r| r.parse::<Uuid>().ok()))
            else {
                continue;
            };
            out.push(SeatChange { room, kind: kind.to_string(), seat: name.to_string(), holder: member, add: false });
        }
        Ok(out)
    }

    /// The member of membership `id`.
    pub(super) async fn member_of(&self, id: Uuid) -> Result<Option<Uuid>> {
        let Some(mr) = self.m.ref_def(MEMBERSHIP_MEMBER).map(ref_table) else { return Ok(None) };
        Ok(self
            .tx
            .query_opt(
                &format!("SELECT b_id FROM {mr} WHERE tenant_id=$1 AND a_id=$2 AND valid_to IS NULL LIMIT 1"),
                &[&self.tenant(), &id],
            )
            .await
            .map_err(db)?
            .map(|r| r.get(0)))
    }

    /// Changes of seating a delete made indirectly: noted for the hooks, and the derived
    /// references of their rooms rewritten.
    pub(super) async fn seats_ended(&mut self, changes: Vec<SeatChange>) -> Result<()> {
        let mut rooms: BTreeSet<(Uuid, String)> = BTreeSet::new();
        for c in changes {
            self.seat_holders.remove(&c.room);
            rooms.insert((c.room, c.kind.clone()));
            self.seat_changes.push(c);
        }
        for (room, kind) in rooms {
            if state_of(self.tx, self.tenant(), room, None).await?.is_some_and(|s| s.deleted.is_none()) {
                self.sync_derived(room, &kind).await?;
            }
        }
        Ok(())
    }

    /// The room of seat object `id` (of `types`): of a seat group, of the assignment of a seat
    /// group, of a membership in a seat group; none for any other object.
    pub(super) async fn seat_room_of(&self, id: Uuid, types: &BTreeMap<String, bool>) -> Result<Option<Uuid>> {
        let group = if self.m.set_is_a(types.keys(), GROUP) {
            Some(id)
        } else if self.m.set_is_a(types.keys(), GROUP_MEMBERSHIP) {
            self.group_of_membership(id).await?
        } else if self.m.set_is_a(types.keys(), super::ASSIGNMENT) {
            let Some(hr) = self.m.ref_def(super::ASSIGNMENT_HOLDER).map(ref_table) else { return Ok(None) };
            self.tx
                .query_opt(
                    &format!("SELECT b_id FROM {hr} WHERE tenant_id=$1 AND a_id=$2 AND valid_to IS NULL LIMIT 1"),
                    &[&self.tenant(), &id],
                )
                .await
                .map_err(db)?
                .map(|r| r.get(0))
        } else {
            None
        };
        let Some(g) = group else { return Ok(None) };
        if self.seat_of_group(g).await?.is_none() {
            return Ok(None);
        }
        let gt = type_table(self.m.require_type(GROUP)?);
        let name: Option<String> = self
            .tx
            .query_opt(
                &format!("SELECT {} FROM {gt} WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL LIMIT 1", col("name")),
                &[&self.tenant(), &g],
            )
            .await
            .map_err(db)?
            .and_then(|r| r.get(0));
        Ok(name.and_then(|n| n.strip_prefix(SEAT_PREFIX).and_then(|r| r.split(':').next()).and_then(|r| r.parse().ok())))
    }

    /// A write on object `id` of `types` by the caller (update, attach, detach, delete): seat
    /// groups, their assignments and memberships are the kernel's (`seat.kernel_only`).
    pub(super) async fn check_seat_object(&self, id: Uuid, types: &BTreeMap<String, bool>) -> Result<()> {
        if self.ctx.subject.kernel() {
            return Ok(());
        }
        let mine = if self.m.set_is_a(types.keys(), GROUP) {
            self.seat_of_group(id).await?.is_some()
        } else if self.m.set_is_a(types.keys(), super::ASSIGNMENT) {
            let at = type_table(self.m.require_type(super::ASSIGNMENT)?);
            self.tx
                .query_opt(
                    &format!("SELECT 1 FROM {at} WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL AND starts_with(coalesce(\"origin\", ''), $3)"),
                    &[&self.tenant(), &id, &SEAT_PREFIX],
                )
                .await
                .map_err(db)?
                .is_some()
        } else if self.m.set_is_a(types.keys(), GROUP_MEMBERSHIP) {
            match self.group_of_membership(id).await? {
                Some(g) => self.seat_of_group(g).await?.is_some(),
                None => false,
            }
        } else {
            false
        };
        if mine {
            if !self.store.readable_on(self.tx, self.ctx, id).await? && !super::seen_by(self.store, self.tx, self.ctx, id).await? {
                return Err(super::not_found(id));
            }
            return Err(kernel_only(id).hint("seat and unseat holders with the order operations seat and unseat"));
        }
        Ok(())
    }

    /// Values the caller writes to `base:Group` (create, update, attach, clone): the mark of a
    /// seat group (`seat.kernel_only`) and names starting with `seat:` (`group.name_reserved`)
    /// are the kernel's.
    pub(super) fn check_seat_values(&self, values: &BTreeMap<String, Map<String, Value>>) -> Result<()> {
        if self.ctx.subject.kernel() {
            return Ok(());
        }
        let Some(v) = values.get(GROUP) else { return Ok(()) };
        if v.get(GROUP_SEAT_ATTR).is_some_and(|x| !x.is_null()) {
            return Err(BaseError::conflict("seat.kernel_only", "only the kernel marks a group as a seat")
                .with("type", GROUP)
                .with("attribute", GROUP_SEAT_ATTR));
        }
        if let Some(n) = v.get("name").and_then(Value::as_str).filter(|n| n.starts_with(SEAT_PREFIX)) {
            return Err(BaseError::invalid("group.name_reserved", "group names starting with seat: are reserved for seats").with("name", n));
        }
        Ok(())
    }

    /// A link the caller makes: no membership in a seat group (`seat.kernel_only`), and a seat
    /// group is no member of another group and holds no other assignment (`seat.holder_invalid`,
    /// reason `seat`).
    pub(super) async fn check_seat_link(&self, reference: &str, b: Uuid) -> Result<()> {
        if self.ctx.subject.kernel() {
            return Ok(());
        }
        if reference == MEMBERSHIP_GROUP && self.seat_of_group(b).await?.is_some() {
            return Err(kernel_only(b).hint("seat and unseat holders with the order operations seat and unseat"));
        }
        if (reference == MEMBERSHIP_MEMBER || reference == super::ASSIGNMENT_HOLDER) && self.seat_of_group(b).await?.is_some() {
            return Err(holder_invalid(b, "seat"));
        }
        Ok(())
    }

    /// The kind given to a room: by the carrier of the kind's module (`room.kind_foreign`), a kind
    /// that exists and is active (`room.kind_unknown`), not retired (`room.kind_retired`), for a
    /// coincident structure where the kind has `folder` (`room.kind_needs_folder`). `created`: the
    /// room is created now; else the kind is set later, once, in a lifecycle hook of the kind's
    /// module or, outside one, by a carrier of that module on a room that carrier created itself
    /// (`room.kind_fixed` for anyone else, `room.kind_foreign` for module code of another
    /// module), and for a kind with `folder` the room becomes a coincident structure.
    pub(super) async fn check_room_kind(&self, room: Uuid, kind: &str, folder: bool, created: bool) -> Result<()> {
        let unknown = || BaseError::invalid("room.kind_unknown", "no active module declares this room kind").with("kind", kind);
        let (module, def): (String, RoomKindDef) = match self.m.room_kind(kind) {
            Some((m, k)) if !self.ctx.inactive.contains(&m.name) => (m.name.clone(), k.clone()),
            _ => return Err(unknown()),
        };
        let foreign = || {
            BaseError::conflict("room.kind_foreign", "only a carrier of the kind's module gives a room its kind")
                .with("kind", kind)
                .with("room", room.to_string())
        };
        let carrier = self.ctx.subject.kernel() || self.carrier_of(&module).await?;
        if !created && !self.lifecycle && !self.ctx.subject.kernel() {
            // code of another module: the kind is foreign to it, as in a hook
            let acting = self.ctx.order.module.as_deref().or(self.ctx.module_code.as_deref());
            if acting.is_some_and(|m| m != module) {
                return Err(foreign());
            }
            if !carrier || !self.created_by_caller(room).await? {
                return Err(room_kind_fixed(room).hint(
                    "an existing room without a kind takes one in a lifecycle hook of the kind's module, \
                     or from the module's carrier that created the room",
                ));
            }
        }
        if !carrier {
            return Err(foreign());
        }
        if def.retired {
            return Err(BaseError::conflict("room.kind_retired", "the room kind is retired: no room takes it any more").with("kind", kind));
        }
        if created && def.is_folder() && !folder {
            return Err(BaseError::invalid("room.kind_needs_folder", "a room of this kind is created with base:Folder as well")
                .with("kind", kind)
                .hint("create the room with the types base:Room and base:Folder"));
        }
        Ok(())
    }

    /// Whether the caller created room `room` itself (the room's creator is the caller's account).
    async fn created_by_caller(&self, room: Uuid) -> Result<bool> {
        let by: Option<Uuid> = self
            .tx
            .query_opt("SELECT created_by FROM object WHERE tenant_id=$1 AND id=$2", &[&self.tenant(), &room])
            .await
            .map_err(db)?
            .and_then(|r| r.get(0));
        Ok(by == Some(self.ctx.me()))
    }
}

/// `room.kind_fixed`: the kind of a room never changes once set.
pub(super) fn room_kind_fixed(room: Uuid) -> BaseError {
    BaseError::conflict("room.kind_fixed", "the kind of a room is set once and never changes").with("room", room.to_string())
}
