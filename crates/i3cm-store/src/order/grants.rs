//! Assignments as objects (`base:Assignment`) and the limit for granting rights.
//!
//! An assignment lies in the room it acts at. Creating or ending one needs `grant` on
//! `base:Assignment` there, and the actor must hold every right of the profile at that room
//! itself (`grant.beyond_own`, except a carrier's move, see `Exec::check_new_grant`). Profiles
//! that hand out moving or granting rights, or a block, are reserved to the guardian role and to
//! the carriers of the profile's module inside the module's rooms (`grant.reserved`). The kernel
//! keeps `room_grant`, derived from the live assignments, in the same transaction as the objects;
//! requests read their rights from it.

use super::{Exec, GROUP_MEMBERSHIP, denied};
use crate::Store;
use crate::context::db;
use crate::read::{anc_path, types_of};
use crate::schema::{ref_table, type_table};
use i3cm_core::catalog::{Art, Model, PERSON_SETTINGS, SELF_PROFILE, Sign};
use i3cm_core::{BaseError, Result};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use tokio_postgres::GenericClient;
use uuid::Uuid;

pub(crate) const ASSIGNMENT: &str = "base:Assignment";
pub(crate) const ASSIGNMENT_HOLDER: &str = "base:Assignment.holder";
pub(crate) const GROUP: &str = "base:Group";
pub(crate) const MEMBERSHIP_GROUP: &str = "base:GroupMembership.group";
pub(crate) const MEMBERSHIP_MEMBER: &str = "base:GroupMembership.member";
/// The attribute of a moved assignment that names the room of the assignment it replaces.
pub(crate) const MOVED_FROM: &str = "movedFrom";
/// Marks a person's own room among the zones outside the tree (module names never start so).
const PERSONAL_ZONE: &str = "~self:";

/// Types written only with `grant` (never with `create`, `write` or `delete`): they decide who
/// holds which rights.
pub(crate) const GRANT_TYPES: [&str; 3] = [ASSIGNMENT, GROUP, GROUP_MEMBERSHIP];

/// The rows `room_grant` should hold for tenant `$1`: one per live assignment with a live holder.
fn derived_sql(m: &Model) -> Result<String> {
    let at = type_table(m.require_type(ASSIGNMENT)?);
    let hr = ref_table(m.ref_def(ASSIGNMENT_HOLDER).ok_or_else(|| BaseError::internal("catalog lacks base:Assignment.holder"))?);
    Ok(format!(
        "SELECT a.tenant_id, a.object_id, h.b_id, p.room_id, a.\"profile\", coalesce(a.\"profileRooms\", false), coalesce(a.\"mask\", '') = 'read' FROM {at} a \
         JOIN object_state s ON s.tenant_id=a.tenant_id AND s.object_id=a.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
         JOIN {hr} h ON h.tenant_id=a.tenant_id AND h.a_id=a.object_id AND h.valid_to IS NULL \
         JOIN object_state hs ON hs.tenant_id=h.tenant_id AND hs.object_id=h.b_id AND hs.valid_to IS NULL AND hs.deleted_at IS NULL \
         JOIN object_room p ON p.tenant_id=a.tenant_id AND p.object_id=a.object_id AND p.valid_to IS NULL AND p.origin='' \
         WHERE a.tenant_id=$1 AND a.valid_to IS NULL AND a.deleted_at IS NULL"
    ))
}

/// Compute `room_grant` of `tenant` anew inside the open transaction `c`; returns the rows.
pub(crate) async fn rebuild_room_grant_on<C: GenericClient>(c: &C, m: &Model, tenant: Uuid) -> Result<u64> {
    c.execute("DELETE FROM room_grant WHERE tenant_id=$1", &[&tenant]).await.map_err(db)?;
    c.execute(
        &format!(
            "INSERT INTO room_grant (tenant_id, assignment_id, holder, room_id, profile, profile_rooms, read_only) {}",
            derived_sql(m)?
        ),
        &[&tenant],
    )
    .await
    .map_err(db)
}

/// Bring the rows of `room_grant` for the assignments `ids` to their state in this transaction.
pub(crate) async fn recompute<C: GenericClient>(c: &C, m: &Model, tenant: Uuid, ids: &[Uuid]) -> Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    c.execute("DELETE FROM room_grant WHERE tenant_id=$1 AND assignment_id = ANY($2)", &[&tenant, &ids]).await.map_err(db)?;
    let sql = format!(
        "INSERT INTO room_grant (tenant_id, assignment_id, holder, room_id, profile, profile_rooms, read_only) {} AND a.object_id = ANY($2)",
        derived_sql(m)?
    );
    c.execute(&sql, &[&tenant, &ids]).await.map_err(db)?;
    Ok(())
}

/// One expanded right of a profile: sign, arts (`*` expanded), types, fixed room.
#[derive(Debug, Clone)]
pub(crate) struct ProfileRight {
    pub sign: Sign,
    pub arts: Vec<Art>,
    pub types: Vec<String>,
    pub room: Option<Uuid>,
}

/// A profile with everything it includes.
#[derive(Debug, Clone, Default)]
pub(crate) struct ProfileInfo {
    /// The profile or one it includes is a guardian profile.
    pub guardian: bool,
    pub rights: Vec<ProfileRight>,
}

impl ProfileInfo {
    /// Hands out moving or granting rights, or a block: reserved to guardians and the module's
    /// carriers.
    pub fn reserved(&self) -> bool {
        self.rights.iter().any(|r| {
            r.sign == Sign::Block || (r.sign == Sign::Plus && r.arts.iter().any(|a| matches!(a, Art::Grant | Art::Place | Art::Remove)))
        })
    }
}

/// The profile `name` with its includes, as the tenant holds it; `None` when it does not exist.
pub(crate) async fn profile_info<C: GenericClient>(c: &C, tenant: Uuid, name: &str) -> Result<Option<ProfileInfo>> {
    let rows = c
        .query(
            "WITH RECURSIVE p(name) AS (SELECT name FROM profile WHERE tenant_id=$1 AND name=$2 UNION \
             SELECT i.includes FROM profile_include i JOIN p ON i.profile=p.name WHERE i.tenant_id=$1) \
             SELECT r.name, r.guardian FROM profile r JOIN p ON p.name=r.name WHERE r.tenant_id=$1",
            &[&tenant, &name],
        )
        .await
        .map_err(db)?;
    if !rows.iter().any(|r| r.get::<_, String>(0) == name) {
        return Ok(None);
    }
    let names: Vec<String> = rows.iter().map(|r| r.get(0)).collect();
    let mut info = ProfileInfo { guardian: rows.iter().any(|r| r.get::<_, bool>(1)), rights: vec![] };
    for r in c
        .query("SELECT sign, arts, types, room_id FROM profile_right WHERE tenant_id=$1 AND profile = ANY($2) AND cond IS NULL ORDER BY profile, idx", &[&tenant, &names])
        .await
        .map_err(db)?
    {
        let sign = match r.get::<_, String>(0).as_str() {
            "+" => Sign::Plus,
            "-" => Sign::Minus,
            _ => Sign::Block,
        };
        let arts = Art::expand(&r.get::<_, Vec<String>>(1).iter().filter_map(|a| Art::parse(a)).collect::<Vec<_>>());
        info.rights.push(ProfileRight { sign, arts, types: r.get(2), room: r.get(3) });
    }
    Ok(Some(info))
}

/// An assignment a carrier of the profile's module created beyond its own rights as a move (see
/// [`Exec::check_new_grant`]), kept with its refusal until the end of the order pairs it.
#[derive(Debug, Clone)]
pub(crate) struct PendingMove {
    pub id: Uuid,
    /// What the order answers unless the move is paired.
    pub refusal: BaseError,
    /// The profile's module, whose carrier created it.
    pub module: String,
    /// That carrier's account.
    pub carrier: Uuid,
}

/// An augmenting path from new assignment `u` (Kuhn's matching): `adj[u]` the old assignments it
/// may take, `owner[j]` the new one old assignment `j` is paired with.
fn augment(u: usize, adj: &[Vec<usize>], seen: &mut [bool], owner: &mut [Option<usize>]) -> bool {
    for &j in &adj[u] {
        if seen[j] {
            continue;
        }
        seen[j] = true;
        let free = match owner[j] {
            None => true,
            Some(w) => augment(w, adj, seen, owner),
        };
        if free {
            owner[j] = Some(u);
            return true;
        }
    }
    false
}

/// One assignment as written: profile, room, `profileRooms`.
#[derive(Debug, Clone)]
pub(crate) struct Grant {
    pub profile: String,
    pub room: Uuid,
    pub profile_rooms: bool,
}

impl Exec<'_> {
    /// The kernel itself (tenant setup, module sync): no limits.
    fn kernel(&self) -> bool {
        self.ctx.subject.guardian && self.ctx.me().is_nil()
    }

    /// Whether `room` lies in a room the carrier's module declares under `root` (or is one), and
    /// the caller is a carrier of the module: the part of the tree a module's carrier hands out
    /// reserved profiles in.
    pub(super) async fn in_module_tree(&self, module: &str, room: Uuid) -> Result<bool> {
        let carrier = self
            .tx
            .query_opt(
                "SELECT 1 FROM module_carrier WHERE tenant_id=$1 AND module=$2 AND account=$3",
                &[&self.tenant(), &module, &self.ctx.me()],
            )
            .await
            .map_err(db)?
            .is_some();
        Ok(carrier && self.in_declared_tree(module, room).await?)
    }

    /// Whether `room` lies in a room module `module` declares under `root` in the catalog (or is
    /// one), whoever asks.
    async fn in_declared_tree(&self, module: &str, room: Uuid) -> Result<bool> {
        let names: Vec<String> =
            self.m.catalog.modules.iter().find(|x| x.name == module).map(|x| x.tree_rooms().cloned().collect()).unwrap_or_default();
        if names.is_empty() {
            return Ok(false);
        }
        Ok(self
            .tx
            .query_opt(
                "SELECT 1 FROM room_anc a JOIN module_room r ON r.tenant_id=a.tenant_id AND r.room_id=a.anc_id WHERE a.tenant_id=$1 AND a.room_id=$2 AND r.name = ANY($3) LIMIT 1",
                &[&self.tenant(), &room, &names],
            )
            .await
            .map_err(db)?
            .is_some())
    }

    /// Whether `room` lies in the tree of module `module` as it is or was: in a room the catalog
    /// declares (see [`Self::in_declared_tree`]), or in a room an earlier version of the module
    /// declared under `root`. The kernel keeps such a room's `module_room` row and the module's
    /// `base:Registered` key on it when a version renames or drops the room. Park rooms never
    /// count.
    async fn in_former_tree(&self, module: &str, room: Uuid) -> Result<bool> {
        if self.in_declared_tree(module, room).await? {
            return Ok(true);
        }
        let rt = type_table(self.m.require_type(crate::registry::REGISTERED)?);
        Ok(self
            .tx
            .query_opt(
                &format!(
                    "SELECT 1 FROM room_anc a JOIN module_room r ON r.tenant_id=a.tenant_id AND r.room_id=a.anc_id \
                     JOIN {rt} g ON g.tenant_id=a.tenant_id AND g.object_id=r.room_id AND g.valid_to IS NULL AND g.deleted_at IS NULL \
                     WHERE a.tenant_id=$1 AND a.room_id=$2 AND NOT (r.name LIKE '%:park' OR r.name LIKE '%:park/%') \
                     AND starts_with(g.\"key\", $3) LIMIT 1"
                ),
                &[&self.tenant(), &room, &format!("{module}:")],
            )
            .await
            .map_err(db)?
            .is_some())
    }

    /// The checks for creating or ending assignment `g` (see the module documentation).
    pub(super) async fn check_grant(&self, g: &Grant) -> Result<()> {
        let tenant = self.tenant();
        let Some(info) = profile_info(self.tx, tenant, &g.profile).await? else {
            return Err(BaseError::invalid("profile.unknown", "unknown profile").with("profile", g.profile.clone()));
        };
        if self.kernel() {
            return Ok(());
        }
        // the person's own profile: the kernel assigns it at the person's own room, nobody else
        if g.profile == SELF_PROFILE {
            return Err(BaseError::not_found("grant.reserved", "the assignment is reserved")
                .with("profile", g.profile.clone())
                .with("reason", "personal"));
        }
        let path = anc_path(self.tx, tenant, g.room).await?;
        let places = [path.clone()];
        if !self.ctx.subject.may(Art::Grant, ASSIGNMENT, &places) {
            return Err(denied(Art::Grant, ASSIGNMENT).with("room", g.room.to_string()));
        }
        self.check_park_grant(g.room).await?;
        self.check_limits(g, &info, &path).await
    }

    /// The checks for creating assignment `id` (see [`Self::check_grant`]), with one exception for
    /// moves: a carrier of the profile's module, acting through the module's code, may create an
    /// assignment of the module's own profile in the module's rooms beyond its own rights when the
    /// same order ends a live assignment of the same profile for the same holder in the module's
    /// rooms, without `profileRooms`, and the new mask is no wider than the old one. Whether it
    /// does is known only at the end of the order (the holder is linked later, the old assignment
    /// may end after the new one is made): the assignment is kept with its refusal, its module and
    /// the carrier until [`Self::settle_moves`] pairs it (see there for the full conditions). Not
    /// in an explicit transaction, whose requests do not check the end state. A `grant.beyond_own`
    /// returned here carries no `reason`.
    pub(super) async fn check_new_grant(&mut self, id: Uuid, g: &Grant) -> Result<()> {
        let Err(e) = self.check_grant(g).await else { return Ok(()) };
        if e.error_id != "grant.beyond_own" || g.profile_rooms || self.ctx.order.transaction.is_some() {
            return Err(e);
        }
        let module = Model::module_of(&g.profile);
        if !self.carrier_of(module).await? || !self.in_module_tree(module, g.room).await? {
            return Err(e);
        }
        self.pending_moves.push(PendingMove { id, refusal: e, module: module.to_string(), carrier: self.ctx.me() });
        Ok(())
    }

    /// At the end of the order: each assignment kept as a move (see [`Self::check_new_grant`])
    /// takes one ended assignment as its partner and records that one's room in `movedFrom`, or
    /// the order fails with the refusal it was kept with (`grant.beyond_own`, with `reason`). The
    /// end of the order runs as the order's caller, who need not be the carrier (a person calling
    /// a module operation that impersonates it): the carrier was asked when the move was kept, and
    /// nothing here asks the caller's account.
    ///
    /// The new assignment must still live (`ended`: one ended again in the order gave its rights
    /// for part of the order, whatever it was paired with; only one a refused step undid, which
    /// left no object, is passed over), have one holder, the same throughout the order
    /// (`holder`), lie in the module's tree as the catalog declares it and as the order leaves the
    /// rooms (`room`), and, held by a group, the order added no member to that group or a group
    /// below it (`groupMembers`): those members would get rights the holder held before only for
    /// its old members. Its partner existed before the order and ended in it, has the same profile
    /// and holder, lay in a room of the module's tree (its last room, as the order leaves the
    /// tree; a room an earlier version of the module declared counts, see
    /// [`Self::in_former_tree`]), has no `profileRooms`, and a mask no narrower than the new one:
    /// a new one without a mask needs an old one without a mask, a new one with `read` takes
    /// either. When the holder is the carrier that made the move, or a group the carrier is a
    /// member of (directly or through groups), the new room is the old one or lies below it: the
    /// carrier widens no rights it holds itself (`widening`). Each ended assignment is a partner
    /// at most once (`partner`).
    ///
    /// The pairing is a maximum matching per profile and holder (augmenting paths), the new
    /// assignments without a mask first, by id within each: whenever all moves of the order can be
    /// paired, they are.
    pub(crate) async fn settle_moves(&mut self) -> Result<()> {
        let pending = std::mem::take(&mut self.pending_moves);
        if pending.is_empty() {
            return Ok(());
        }
        let tenant = self.tenant();
        let txn = self.txn;
        let at = type_table(self.m.require_type(ASSIGNMENT)?);
        let hr = ref_table(self.m.ref_def(ASSIGNMENT_HOLDER).ok_or_else(|| BaseError::internal("catalog lacks base:Assignment.holder"))?);
        let mut ids: Vec<Uuid> = pending.iter().map(|p| p.id).collect();
        ids.sort();
        ids.dedup();
        let refuse = |refusal: BaseError, id: Uuid, reason: &str| {
            refusal.with("id", id.to_string()).with("reason", reason).hint(
                "a module's carrier hands on rights it lacks only to move an assignment: end one of the same profile for the same holder, \
                 in the module's rooms, in the same order; the new mask is no wider than the old, and an assignment of the carrier itself \
                 (or of a group it belongs to) moves only within its old room",
            )
        };
        // the new ones as the order leaves them: live, with profile, holder, room and mask
        let new: HashMap<Uuid, (String, Uuid, Uuid, bool)> = self
            .tx
            .query(
                &format!(
                    "SELECT a.object_id, a.\"profile\", h.b_id, p.room_id, coalesce(a.\"mask\", '') = 'read' FROM {at} a \
                     JOIN object_state s ON s.tenant_id=a.tenant_id AND s.object_id=a.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                     JOIN {hr} h ON h.tenant_id=a.tenant_id AND h.a_id=a.object_id AND h.valid_to IS NULL \
                     JOIN object_room p ON p.tenant_id=a.tenant_id AND p.object_id=a.object_id AND p.valid_to IS NULL AND p.origin='' \
                     WHERE a.tenant_id=$1 AND a.object_id = ANY($2) AND a.valid_to IS NULL"
                ),
                &[&tenant, &ids],
            )
            .await
            .map_err(db)?
            .iter()
            .map(|r| (r.get(0), (r.get(1), r.get(2), r.get(3), r.get(4))))
            .collect();
        // the objects the order left, and those of them still live (one a refused step undid has
        // no object)
        let mut exists: HashMap<Uuid, bool> = HashMap::new();
        for r in self
            .tx
            .query(
                "SELECT o.id, s.deleted_at IS NULL FROM object o JOIN object_state s ON s.tenant_id=o.tenant_id AND s.object_id=o.id AND s.valid_to IS NULL \
                 WHERE o.tenant_id=$1 AND o.id = ANY($2)",
                &[&tenant, &ids],
            )
            .await
            .map_err(db)?
        {
            exists.insert(r.get(0), r.get(1));
        }
        // how many holders each new one had in the order
        let holders: HashMap<Uuid, i64> = self
            .tx
            .query(
                &format!("SELECT a_id, count(DISTINCT b_id) FROM {hr} WHERE tenant_id=$1 AND a_id = ANY($2) GROUP BY a_id"),
                &[&tenant, &ids],
            )
            .await
            .map_err(db)?
            .iter()
            .map(|r| (r.get(0), r.get(1)))
            .collect();
        // the assignments that lived before the order and ended in it (deleted now, in a state
        // row of this order), with their last holder and room, mask and `profileRooms`, by
        // profile and holder; those outside the module's tree or with `profileRooms` are no
        // partner
        let profiles: Vec<String> = new.values().map(|(p, ..)| p.clone()).collect::<BTreeSet<_>>().into_iter().collect();
        let mut former: HashMap<(String, Uuid), bool> = HashMap::new();
        let mut ended: HashMap<(String, Uuid), Vec<(Uuid, bool)>> = HashMap::new();
        for r in self
            .tx
            .query(
                &format!(
                    "SELECT a.\"profile\", h.b_id, p.room_id, coalesce(a.\"mask\", '') = 'read', coalesce(a.\"profileRooms\", false) FROM {at} a \
                     JOIN object_state s ON s.tenant_id=a.tenant_id AND s.object_id=a.object_id AND s.valid_to IS NULL AND s.deleted_at IS NOT NULL AND s.valid_from=$3 \
                     JOIN object o ON o.tenant_id=a.tenant_id AND o.id=a.object_id AND o.created_txn <> $3 \
                     JOIN LATERAL (SELECT x.b_id FROM {hr} x WHERE x.tenant_id=a.tenant_id AND x.a_id=a.object_id ORDER BY x.valid_from DESC LIMIT 1) h ON true \
                     JOIN LATERAL (SELECT y.room_id FROM object_room y WHERE y.tenant_id=a.tenant_id AND y.object_id=a.object_id AND y.origin='' ORDER BY y.valid_from DESC LIMIT 1) p ON true \
                     WHERE a.tenant_id=$1 AND a.valid_to IS NULL AND a.\"profile\" = ANY($2) ORDER BY a.object_id"
                ),
                &[&tenant, &profiles, &txn],
            )
            .await
            .map_err(db)?
        {
            let (profile, holder, room, read, profile_rooms): (String, Uuid, Uuid, bool, bool) = (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4));
            if profile_rooms {
                continue;
            }
            let key = (Model::module_of(&profile).to_string(), room);
            let inside = match former.get(&key) {
                Some(b) => *b,
                None => {
                    let b = self.in_former_tree(&key.0, room).await?;
                    former.insert(key, b);
                    b
                }
            };
            if inside {
                ended.entry((profile, holder)).or_default().push((room, read));
            }
        }
        // the checks of each new one on its own; then the moves by profile and holder, the
        // constrained ones first (without a mask, then with `read`), by id within each
        let mut pending = pending;
        pending.sort_by_key(|p| (new.get(&p.id).is_some_and(|n| n.3), p.id));
        let mut seen = BTreeSet::new();
        let mut declared: HashMap<(String, Uuid), bool> = HashMap::new();
        let mut gained: HashMap<Uuid, bool> = HashMap::new();
        let mut groups_of_carrier: HashMap<Uuid, BTreeSet<Uuid>> = HashMap::new();
        // per profile and holder: the move, its room and mask, and whether it is the carrier's own
        type Moves = Vec<(PendingMove, Uuid, bool, bool)>;
        let mut moves: BTreeMap<(String, Uuid), Moves> = BTreeMap::new();
        for p in pending {
            if !seen.insert(p.id) {
                continue;
            }
            let Some((profile, holder, room, read)) = new.get(&p.id).cloned() else {
                match exists.get(&p.id) {
                    // live without a holder
                    Some(true) => return Err(refuse(p.refusal, p.id, "holder")),
                    Some(false) => return Err(refuse(p.refusal, p.id, "ended")),
                    None => continue,
                }
            };
            if holders.get(&p.id).copied().unwrap_or(0) != 1 {
                return Err(refuse(p.refusal, p.id, "holder"));
            }
            let key = (p.module.clone(), room);
            let inside = match declared.get(&key) {
                Some(b) => *b,
                None => {
                    let b = self.in_declared_tree(&p.module, room).await?;
                    declared.insert(key, b);
                    b
                }
            };
            if !inside {
                return Err(refuse(p.refusal, p.id, "room"));
            }
            let joined = match gained.get(&holder) {
                Some(b) => *b,
                None => {
                    let b = self.group_gained_members(holder).await?;
                    gained.insert(holder, b);
                    b
                }
            };
            if joined {
                return Err(refuse(p.refusal, p.id, "groupMembers"));
            }
            if let std::collections::hash_map::Entry::Vacant(v) = groups_of_carrier.entry(p.carrier) {
                v.insert(self.groups_of(p.carrier).await?);
            }
            let own = holder == p.carrier || groups_of_carrier[&p.carrier].contains(&holder);
            moves.entry((profile, holder)).or_default().push((p, room, read, own));
        }
        for (key, list) in moves {
            let olds = ended.get(&key).map(Vec::as_slice).unwrap_or(&[]);
            // the old ones each new one may take: by mask, and for the carrier's own by room
            let mut adj: Vec<Vec<usize>> = Vec::with_capacity(list.len());
            let mut by_mask: Vec<bool> = Vec::with_capacity(list.len());
            for (_, room, read, own) in &list {
                let (mut edges, mut any) = (vec![], false);
                for (j, (from, old_read)) in olds.iter().enumerate() {
                    if *old_read && !*read {
                        continue;
                    }
                    any = true;
                    if *own && !self.room_within(*room, *from).await? {
                        continue;
                    }
                    edges.push(j);
                }
                adj.push(edges);
                by_mask.push(any);
            }
            let mut owner: Vec<Option<usize>> = vec![None; olds.len()];
            for u in 0..list.len() {
                augment(u, &adj, &mut vec![false; olds.len()], &mut owner);
            }
            let mut partner: Vec<Option<usize>> = vec![None; list.len()];
            for (j, o) in owner.iter().enumerate() {
                if let Some(u) = o {
                    partner[*u] = Some(j);
                }
            }
            for (u, (p, _, _, own)) in list.into_iter().enumerate() {
                let Some(j) = partner[u] else {
                    let reason = if own && by_mask[u] && adj[u].is_empty() { "widening" } else { "partner" };
                    return Err(refuse(p.refusal, p.id, reason));
                };
                self.tx
                    .execute(
                        &format!("UPDATE {at} SET \"{MOVED_FROM}\"=$3 WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL"),
                        &[&tenant, &p.id, &olds[j].0.to_string()],
                    )
                    .await
                    .map_err(db)?;
            }
        }
        Ok(())
    }

    /// Whether room `room` is room `within` or lies below it, as the order leaves the tree.
    async fn room_within(&self, room: Uuid, within: Uuid) -> Result<bool> {
        Ok(self
            .tx
            .query_opt("SELECT 1 FROM room_anc WHERE tenant_id=$1 AND room_id=$2 AND anc_id=$3", &[&self.tenant(), &room, &within])
            .await
            .map_err(db)?
            .is_some())
    }

    /// The groups `account` is a member of, directly or through groups, with the memberships as
    /// the order leaves them and those it ended.
    async fn groups_of(&self, account: Uuid) -> Result<BTreeSet<Uuid>> {
        let (Some(member), Some(gref)) = (self.m.ref_def(MEMBERSHIP_MEMBER), self.m.ref_def(MEMBERSHIP_GROUP)) else {
            return Ok(BTreeSet::new());
        };
        let (member, gref) = (ref_table(member), ref_table(gref));
        let sql = format!(
            "WITH RECURSIVE g(id) AS (SELECT $2::uuid UNION \
               SELECT gr.b_id FROM {member} mb JOIN g ON mb.b_id=g.id \
               JOIN object_state ms ON ms.tenant_id=mb.tenant_id AND ms.object_id=mb.a_id AND ms.valid_to IS NULL AND (ms.deleted_at IS NULL OR ms.valid_from=$3) \
               JOIN {gref} gr ON gr.tenant_id=mb.tenant_id AND gr.a_id=mb.a_id AND (gr.valid_to IS NULL OR gr.valid_to=$3) \
               WHERE mb.tenant_id=$1 AND (mb.valid_to IS NULL OR mb.valid_to=$3)) \
             SELECT id FROM g WHERE id <> $2"
        );
        Ok(self.tx.query(&sql, &[&self.tenant(), &account, &self.txn]).await.map_err(db)?.iter().map(|r| r.get(0)).collect())
    }
    /// Whether `holder` is a group that this order added a member to, directly or through a
    /// group below it (a member of it, as the order leaves memberships or ended them): a
    /// membership created in this order into one of those groups.
    async fn group_gained_members(&self, holder: Uuid) -> Result<bool> {
        let types = types_of(self.tx, self.tenant(), holder, None).await?;
        if !self.m.set_is_a(types.keys(), GROUP) {
            return Ok(false);
        }
        let (Some(member), Some(gref)) = (self.m.ref_def(MEMBERSHIP_MEMBER), self.m.ref_def(MEMBERSHIP_GROUP)) else {
            return Ok(false);
        };
        let (member, gref) = (ref_table(member), ref_table(gref));
        let sql = format!(
            "WITH RECURSIVE g(id) AS (SELECT $2::uuid UNION \
               SELECT mb.b_id FROM {gref} gr JOIN g ON gr.b_id=g.id \
               JOIN object_state ms ON ms.tenant_id=gr.tenant_id AND ms.object_id=gr.a_id AND ms.valid_to IS NULL AND (ms.deleted_at IS NULL OR ms.valid_from=$3) \
               JOIN {member} mb ON mb.tenant_id=gr.tenant_id AND mb.a_id=gr.a_id AND (mb.valid_to IS NULL OR mb.valid_to=$3) \
               WHERE gr.tenant_id=$1 AND (gr.valid_to IS NULL OR gr.valid_to=$3)) \
             SELECT 1 FROM {gref} gr JOIN g ON gr.b_id=g.id JOIN object o ON o.tenant_id=gr.tenant_id AND o.id=gr.a_id AND o.created_txn=$3 \
             WHERE gr.tenant_id=$1 LIMIT 1"
        );
        Ok(self.tx.query_opt(&sql, &[&self.tenant(), &holder, &self.txn]).await.map_err(db)?.is_some())
    }

    /// The two limits of granting for assignment `g` of a profile `info` at a room with the
    /// ancestors `path`: reserved profiles (`grant.reserved`) and rights beyond the actor's own
    /// (`grant.beyond_own`). They apply to creating and ending an assignment and to every
    /// assignment a membership change gives or takes.
    pub(super) async fn check_limits(&self, g: &Grant, info: &ProfileInfo, path: &[Uuid]) -> Result<()> {
        let tenant = self.tenant();
        let guardian = self.ctx.subject.guardian;
        let reserved = |why: &str| {
            BaseError::not_found(
                "grant.reserved",
                "only an administrator, or the module's carrier in the module's rooms, may assign this profile here",
            )
            .with("profile", g.profile.clone())
            .with("room", g.room.to_string())
            .with("reason", why)
        };
        // `base:backupReader`: only in the operator tenant, at its root, by a person who holds
        // `base:operator` (the holder, a drone account, is checked when it is linked). Its right
        // `backup` is no one's own to hand on: the limit of one's own rights does not apply.
        if g.profile == crate::backup::BACKUP_PROFILE {
            let reason = if !self.ctx.operator {
                Some("tenant")
            } else if g.room != self.ctx.root {
                Some("root")
            } else if !crate::operator::holds_operator(self.tx, self.m, tenant, self.ctx.me()).await? {
                Some("operator")
            } else {
                None
            };
            return match reason {
                Some(r) => Err(crate::backup::reserved_error(g.room, r)),
                None => Ok(()),
            };
        }
        // `base:operator`: only in the operator tenant, at its root, by a person who holds it
        if g.profile == crate::operator::OPERATOR_PROFILE
            && (!self.ctx.operator
                || g.room != self.ctx.root
                || !crate::operator::holds_operator(self.tx, self.m, tenant, self.ctx.me()).await?)
        {
            return Err(crate::operator::reserved_error(&g.profile, g.room));
        }
        // `base:agentInviter`: only at the root (the holder is checked when it is linked)
        if g.profile == crate::agents::AGENT_INVITER && g.room != self.ctx.root {
            return Err(reserved("root"));
        }
        // `base:installer`: installs for the whole tenant, so only an administrator assigns it, at the root
        if g.profile == crate::installs::INSTALLER_PROFILE && (g.room != self.ctx.root || !guardian) {
            return Err(reserved("installer"));
        }
        if g.profile_rooms && (g.room != self.ctx.root || !guardian) {
            return Err(reserved("profileRooms"));
        }
        if info.guardian && (g.room != self.ctx.root || !guardian) {
            return Err(reserved("guardian"));
        }
        if info.reserved() && !guardian && !self.in_module_tree(Model::module_of(&g.profile), g.room).await? {
            return Err(reserved("rights"));
        }
        // every right of the profile, where it would act, must be the actor's own
        for r in info.rights.iter().filter(|r| r.sign == Sign::Plus) {
            let at = if g.profile_rooms {
                match r.room {
                    Some(x) => anc_path(self.tx, tenant, x).await?,
                    None => continue,
                }
            } else {
                path.to_vec()
            };
            let at = [at];
            for a in &r.arts {
                for t in &r.types {
                    if !self.ctx.subject.may(*a, t, &at) {
                        return Err(BaseError::not_found("grant.beyond_own", "the profile holds a right the actor does not hold there")
                            .with("profile", g.profile.clone())
                            .with("art", a.as_str())
                            .with("type", t.clone())
                            .with("room", g.room.to_string())
                            .hint("only rights one holds oneself can be handed on"));
                    }
                }
            }
        }
        Ok(())
    }

    /// The holder of a new assignment of `base:operator` or `base:agentInviter` is a person account
    /// (no group, agent, drone or carrier of a module), that of `base:backupReader` a drone account
    /// without long-lived tokens: `grant.reserved` (`token.ttl_required`) otherwise, for the kernel
    /// too. The account of a host's controller holds no profile and belongs to no group: an
    /// assignment to it, or a membership of it, is `grant.reserved` too.
    pub(super) async fn check_operator_holder(
        &self,
        reference: &str,
        assignment: Uuid,
        holder: Uuid,
        holder_types: &std::collections::BTreeMap<String, bool>,
    ) -> Result<()> {
        if (reference == ASSIGNMENT_HOLDER || reference == crate::order::MEMBERSHIP_MEMBER)
            && self.ctx.operator
            && crate::hosts::is_host_account(self.tx, self.m, self.tenant(), holder).await?
        {
            return Err(crate::hosts::host_reserved(holder));
        }
        if reference != ASSIGNMENT_HOLDER {
            return Ok(());
        }
        let Some(g) = self.grant_of_any(assignment).await? else { return Ok(()) };
        // `base:backupReader`: a drone account, without tokens that live longer than 90 days
        if g.profile == crate::backup::BACKUP_PROFILE {
            if !self.m.set_is_a(holder_types.keys(), "base:DroneAccount") {
                return Err(crate::backup::reserved_error(g.room, "holder"));
            }
            return crate::backup::check_backup_tokens(self.tx, self.tenant(), holder).await;
        }
        if g.profile != crate::operator::OPERATOR_PROFILE && g.profile != crate::agents::AGENT_INVITER {
            return Ok(());
        }
        if !self.m.set_is_a(holder_types.keys(), "base:PersonAccount") || self.m.set_is_a(holder_types.keys(), "base:AgentAccount") {
            return Err(crate::operator::reserved_error(&g.profile, g.room).with("reason", "holder"));
        }
        Ok(())
    }

    /// Like [`Self::grant_of`], for an assignment of this order whose placement may not be
    /// written yet: profile and `profileRooms`, the room nil when it has none yet.
    pub(super) async fn grant_of_any(&self, id: Uuid) -> Result<Option<Grant>> {
        if let Some(g) = self.grant_of(id).await? {
            return Ok(Some(g));
        }
        let at = type_table(self.m.require_type(ASSIGNMENT)?);
        let row = self
            .tx
            .query_opt(&format!("SELECT a.\"profile\", coalesce(a.\"profileRooms\", false) FROM {at} a WHERE a.tenant_id=$1 AND a.object_id=$2 AND a.valid_to IS NULL LIMIT 1"), &[&self.tenant(), &id])
            .await
            .map_err(db)?;
        Ok(row.map(|r| Grant { profile: r.get(0), profile_rooms: r.get(1), room: Uuid::nil() }))
    }

    /// Assignments at a park room are made only by the module sync (the kernel), those at a
    /// person's own room only by the kernel when it creates the room.
    pub(super) async fn check_park_grant(&self, room: Uuid) -> Result<()> {
        if self.kernel() {
            return Ok(());
        }
        let reason = if !self.parks_of_rooms(&[room]).await?.is_empty() {
            "park"
        } else if !self.personal_of_rooms(&[room]).await?.is_empty() {
            // someone else learns nothing about the room
            if self.ctx.subject.personal != room {
                return Err(denied(Art::Grant, ASSIGNMENT));
            }
            "personal"
        } else {
            return Ok(());
        };
        Err(BaseError::not_found("grant.reserved", "the assignment is reserved").with("room", room.to_string()).with("reason", reason))
    }

    /// The live own rooms of the accounts among `ids` (sorted).
    pub(super) async fn personal_rooms_of(&self, ids: &[Uuid]) -> Result<Vec<Uuid>> {
        let rows = self
            .tx
            .query(
                "SELECT r.room_id FROM person_room r JOIN object_state s ON s.tenant_id=r.tenant_id AND s.object_id=r.room_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                 WHERE r.tenant_id=$1 AND r.account = ANY($2) ORDER BY 1",
                &[&self.tenant(), &ids],
            )
            .await
            .map_err(db)?;
        Ok(rows.iter().map(|r| r.get(0)).collect())
    }

    /// What ends with the own rooms `rooms`: every live object lying there (the settings, the
    /// assignment of `base:self`), then the rooms.
    pub(super) async fn personal_cascade(&self, rooms: &[Uuid]) -> Result<Vec<Uuid>> {
        if rooms.is_empty() {
            return Ok(vec![]);
        }
        let mut out: Vec<Uuid> = self
            .tx
            .query(
                "SELECT DISTINCT p.object_id FROM object_room p JOIN object_state s ON s.tenant_id=p.tenant_id AND s.object_id=p.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                 WHERE p.tenant_id=$1 AND p.room_id = ANY($2) AND p.valid_to IS NULL AND NOT (p.object_id = ANY($2)) ORDER BY 1",
                &[&self.tenant(), &rooms],
            )
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect();
        out.extend(rooms.iter().copied());
        Ok(out)
    }

    /// The persons' own rooms the rooms `rooms` lie in (at or below them).
    pub(super) async fn personal_of_rooms(&self, rooms: &[Uuid]) -> Result<Vec<Uuid>> {
        let rows = self
            .tx
            .query(
                "SELECT DISTINCT r.room_id FROM room_anc a JOIN person_room r ON r.tenant_id=a.tenant_id AND r.room_id=a.anc_id WHERE a.tenant_id=$1 AND a.room_id = ANY($2)",
                &[&self.tenant(), &rooms],
            )
            .await
            .map_err(db)?;
        Ok(rows.iter().map(|r| r.get(0)).collect())
    }

    /// The persons' own rooms the objects `ids` lie in.
    pub(super) async fn personal_of_objects(&self, ids: &[Uuid]) -> Result<Vec<Uuid>> {
        let rows = self
            .tx
            .query(
                "SELECT DISTINCT r.room_id FROM room_anc a JOIN person_room r ON r.tenant_id=a.tenant_id AND r.room_id=a.anc_id \
                 WHERE a.tenant_id=$1 AND a.room_id IN (SELECT p.room_id FROM object_room p WHERE p.tenant_id=$1 AND p.object_id = ANY($2) AND p.valid_to IS NULL \
                                                        UNION SELECT unnest($2::uuid[]))",
                &[&self.tenant(), &ids],
            )
            .await
            .map_err(db)?;
        Ok(rows.iter().map(|r| r.get(0)).collect())
    }

    /// Where rooms `rooms` lie outside the tree under the root: the modules of their park rooms
    /// and the persons' own rooms (`~self:<room>`), sorted; empty under the root.
    pub(super) async fn zones_of_rooms(&self, rooms: &[Uuid]) -> Result<Vec<String>> {
        let mut out = self.parks_of_rooms(rooms).await?;
        out.extend(self.personal_of_rooms(rooms).await?.iter().map(|r| format!("{PERSONAL_ZONE}{r}")));
        out.sort();
        Ok(out)
    }

    /// Like [`Self::zones_of_rooms`], for where objects `ids` lie.
    pub(super) async fn zones_of_objects(&self, ids: &[Uuid]) -> Result<Vec<String>> {
        let mut out = self.parks_of_objects(ids).await?;
        out.extend(self.personal_of_objects(ids).await?.iter().map(|r| format!("{PERSONAL_ZONE}{r}")));
        out.sort();
        Ok(out)
    }

    /// Types `types` of object `id` in the person's own room `room`: only settings (subtypes of
    /// `base:PersonSettings`, `personal.type_not_allowed`), and of each module one object
    /// (`settings.exists`). Checks of the same room and type wait for each other.
    pub(super) async fn check_personal<'a>(&self, room: Uuid, types: impl IntoIterator<Item = &'a String>, id: Uuid) -> Result<()> {
        for t in types {
            // someone else learns nothing about the room (as for any room without rights there)
            if !self.kernel() && self.ctx.subject.personal != room {
                return Err(denied(Art::Create, t));
            }
            // the kernel puts the assignment of `base:self` there
            if self.kernel() && !self.m.is_settings(t) {
                continue;
            }
            if !self.m.is_settings(t) {
                return Err(BaseError::conflict("personal.type_not_allowed", "a person's own room holds only the person's settings")
                    .with("type", t.clone()));
            }
            if t == PERSON_SETTINGS {
                continue;
            }
            self.tx
                .execute("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))", &[&format!("settings|{}|{room}|{t}", self.tenant())])
                .await
                .map_err(db)?;
            let other = self
                .tx
                .query_opt(
                    "SELECT p.object_id FROM object_room p JOIN object_type y ON y.tenant_id=p.tenant_id AND y.object_id=p.object_id AND y.type_name=$3 AND y.valid_to IS NULL AND y.deleted_at IS NULL \
                     JOIN object_state s ON s.tenant_id=p.tenant_id AND s.object_id=p.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                     WHERE p.tenant_id=$1 AND p.room_id=$2 AND p.valid_to IS NULL AND p.object_id <> $4 LIMIT 1",
                    &[&self.tenant(), &room, t, &id],
                )
                .await
                .map_err(db)?;
            if let Some(r) = other {
                return Err(BaseError::conflict("settings.exists", "the person has settings of this module already")
                    .with("type", t.clone())
                    .with("existing", r.get::<_, Uuid>(0).to_string()));
            }
        }
        Ok(())
    }

    /// The settings of a person (subtypes of `base:PersonSettings` among `types`) lie only in a
    /// person's own room: on an object in `rooms`, each of them must lie in one
    /// (`settings.not_personal`). Settings carried by an ordinary object would take it out of the
    /// hooks of other modules.
    pub(super) async fn check_settings_personal<'a>(&self, rooms: &[Uuid], types: impl IntoIterator<Item = &'a String>) -> Result<()> {
        let Some(t) = types.into_iter().find(|t| self.m.is_settings(t)) else { return Ok(()) };
        let mut outside = rooms.is_empty();
        for r in rooms {
            if self.personal_of_rooms(&[*r]).await?.is_empty() {
                outside = true;
                break;
            }
        }
        if outside {
            return Err(BaseError::conflict("settings.not_personal", "settings of a person lie only in the person's own room")
                .with("type", t.clone()));
        }
        Ok(())
    }

    /// The modules whose park rooms the rooms `rooms` lie in (at or below them).
    pub(super) async fn parks_of_rooms(&self, rooms: &[Uuid]) -> Result<Vec<String>> {
        let rows = self
            .tx
            .query(
                "SELECT DISTINCT r.name FROM room_anc a JOIN module_room r ON r.tenant_id=a.tenant_id AND r.room_id=a.anc_id AND r.name LIKE '%:park' \
                 WHERE a.tenant_id=$1 AND a.room_id = ANY($2)",
                &[&self.tenant(), &rooms],
            )
            .await
            .map_err(db)?;
        Ok(rows.iter().map(|r| r.get::<_, String>(0).trim_end_matches(":park").to_string()).collect())
    }

    /// The modules whose park rooms the objects `ids` lie in (rooms by their place in the tree).
    pub(super) async fn parks_of_objects(&self, ids: &[Uuid]) -> Result<Vec<String>> {
        let rows = self
            .tx
            .query(
                "SELECT DISTINCT r.name FROM room_anc a JOIN module_room r ON r.tenant_id=a.tenant_id AND r.room_id=a.anc_id AND r.name LIKE '%:park' \
                 WHERE a.tenant_id=$1 AND a.room_id IN (SELECT p.room_id FROM object_room p WHERE p.tenant_id=$1 AND p.object_id = ANY($2) AND p.valid_to IS NULL \
                                                        UNION SELECT unnest($2::uuid[]))",
                &[&self.tenant(), &ids],
            )
            .await
            .map_err(db)?;
        Ok(rows.iter().map(|r| r.get::<_, String>(0).trim_end_matches(":park").to_string()).collect())
    }

    /// Writing in the park rooms of `modules`: only the kernel (module sync) and the module's own
    /// carrier (with `impersonate`); anyone else, administrators included, `park.write_reserved`.
    pub(super) async fn check_park_write(&self, modules: &[String]) -> Result<()> {
        if self.kernel() {
            return Ok(());
        }
        for module in modules {
            let carrier = self
                .tx
                .query_opt(
                    "SELECT 1 FROM module_carrier WHERE tenant_id=$1 AND module=$2 AND account=$3",
                    &[&self.tenant(), module, &self.ctx.me()],
                )
                .await
                .map_err(db)?
                .is_some();
            if !carrier {
                return Err(BaseError::conflict("park.write_reserved", "only the module's carrier writes in its park room")
                    .with("module", module.clone()));
            }
        }
        Ok(())
    }

    /// The park room of an object stays its park room: `place`, `move` and links of rooms do
    /// not cross between the tree under the root and a park room, nor between park rooms.
    pub(super) async fn check_park_boundary(&self, from: Vec<String>, to: Vec<String>, id: Uuid) -> Result<()> {
        if from != to && !self.kernel() {
            return Err(BaseError::conflict("room.park_boundary", "an object does not cross between the tree and a park room")
                .with("id", id.to_string())
                .hint("create a new object from it in the other room"));
        }
        Ok(())
    }

    /// Types `types` in the park room of `module`: what the module declares in `park.types` and
    /// the structural types.
    pub(super) fn check_park_types<'a>(&self, module: &str, types: impl IntoIterator<Item = &'a String>) -> Result<()> {
        if self.kernel() {
            return Ok(());
        }
        for t in types {
            if !self.m.allowed_in_park(module, t) {
                return Err(BaseError::conflict("park.type_not_allowed", "the module does not keep this type in its park room")
                    .with("module", module.to_string())
                    .with("type", t.clone()));
            }
        }
        Ok(())
    }

    /// The assignment `id` as it is now (profile, room, `profileRooms`).
    pub(super) async fn grant_of(&self, id: Uuid) -> Result<Option<Grant>> {
        let at = type_table(self.m.require_type(ASSIGNMENT)?);
        let row = self
            .tx
            .query_opt(
                &format!(
                    "SELECT a.\"profile\", coalesce(a.\"profileRooms\", false), p.room_id FROM {at} a \
                     JOIN object_room p ON p.tenant_id=a.tenant_id AND p.object_id=a.object_id AND p.valid_to IS NULL \
                     WHERE a.tenant_id=$1 AND a.object_id=$2 AND a.valid_to IS NULL LIMIT 1"
                ),
                &[&self.tenant(), &id],
            )
            .await
            .map_err(db)?;
        Ok(row.map(|r| Grant { profile: r.get(0), profile_rooms: r.get(1), room: r.get(2) }))
    }

    /// The checks for an assignment `id` that ends (deleted itself or with its room or holder).
    pub(super) async fn check_ending(&self, id: Uuid) -> Result<()> {
        // an assignment of an agent a person invited is ended by the kernel (for that person) or
        // a tenant administrator only
        if !self.kernel() && !Store::may_grant_root(self.ctx) {
            let hr =
                ref_table(self.m.ref_def(ASSIGNMENT_HOLDER).ok_or_else(|| BaseError::internal("catalog lacks base:Assignment.holder"))?);
            let holder: Option<Uuid> = self
                .tx
                .query_opt(
                    &format!("SELECT b_id FROM {hr} WHERE tenant_id=$1 AND a_id=$2 AND valid_to IS NULL LIMIT 1"),
                    &[&self.tenant(), &id],
                )
                .await
                .map_err(db)?
                .map(|r| r.get(0));
            if let Some(h) = holder
                && self.store.delegation_of(self.tx, self.tenant(), h).await?.is_some()
            {
                return Err(denied(Art::Grant, ASSIGNMENT).with("reason", "delegated"));
            }
        }
        if let Some(g) = self.grant_of(id).await? {
            // a carrier of the profile's module ends the module's own assignments with `grant` on
            // assignments there, without the limit of its own rights: taking rights back hands
            // nothing on
            if !self.kernel() && g.profile != SELF_PROFILE && self.carrier_of(Model::module_of(&g.profile)).await? {
                let path = anc_path(self.tx, self.tenant(), g.room).await?;
                if !self.ctx.subject.may(Art::Grant, ASSIGNMENT, &[path]) {
                    return Err(denied(Art::Grant, ASSIGNMENT).with("room", g.room.to_string()));
                }
                return self.check_park_grant(g.room).await;
            }
            // an assignment of a profile that no longer exists ends without a profile check
            if profile_info(self.tx, self.tenant(), &g.profile).await?.is_some() {
                return self.check_grant(&g).await;
            }
            let path = anc_path(self.tx, self.tenant(), g.room).await?;
            if !self.kernel() && !self.ctx.subject.may(Art::Grant, ASSIGNMENT, &[path]) {
                return Err(denied(Art::Grant, ASSIGNMENT));
            }
        }
        Ok(())
    }

    /// The group a membership `id` adds its member to, if it is linked to one.
    pub(super) async fn group_of_membership(&self, id: Uuid) -> Result<Option<Uuid>> {
        let Some(gref) = self.m.ref_def(MEMBERSHIP_GROUP).map(ref_table) else { return Ok(None) };
        Ok(self
            .tx
            .query_opt(
                &format!("SELECT b_id FROM {gref} WHERE tenant_id=$1 AND a_id=$2 AND valid_to IS NULL ORDER BY b_id LIMIT 1"),
                &[&self.tenant(), &id],
            )
            .await
            .map_err(db)?
            .map(|r| r.get(0)))
    }

    /// The live assignments held by `group` and by every group it is a member of, directly or
    /// through other groups: what a member of `group` holds through it.
    async fn group_assignments(&self, group: Uuid) -> Result<Vec<Uuid>> {
        let (Some(member), Some(gref), Some(holder)) =
            (self.m.ref_def(MEMBERSHIP_MEMBER), self.m.ref_def(MEMBERSHIP_GROUP), self.m.ref_def(ASSIGNMENT_HOLDER))
        else {
            return Ok(vec![]);
        };
        let (member, gref, holder) = (ref_table(member), ref_table(gref), ref_table(holder));
        let live = |x: &str, id: &str| {
            format!("JOIN object_state {x} ON {x}.tenant_id=$1 AND {x}.object_id={id} AND {x}.valid_to IS NULL AND {x}.deleted_at IS NULL")
        };
        let sql = format!(
            "WITH RECURSIVE g(id) AS (SELECT $2::uuid UNION                SELECT gr.b_id FROM {member} mm JOIN g ON mm.b_id=g.id {}                JOIN {gref} gr ON gr.tenant_id=mm.tenant_id AND gr.a_id=mm.a_id AND gr.valid_to IS NULL {}                WHERE mm.tenant_id=$1 AND mm.valid_to IS NULL)              SELECT DISTINCT h.a_id FROM {holder} h JOIN g ON h.b_id=g.id {} WHERE h.tenant_id=$1 AND h.valid_to IS NULL ORDER BY 1",
            live("ms", "mm.a_id"),
            live("gs", "gr.b_id"),
            live("hs", "h.a_id"),
        );
        Ok(self.tx.query(&sql, &[&self.tenant(), &group]).await.map_err(db)?.iter().map(|r| r.get(0)).collect())
    }

    /// Adding a member to `group` or taking one out: the two limits of granting for every
    /// assignment of the group and of the groups above it, as if the actor made or ended each.
    pub(super) async fn check_membership_limits(&self, group: Uuid, ending: bool) -> Result<()> {
        if self.kernel() {
            return Ok(());
        }
        for a in self.group_assignments(group).await? {
            let Some(g) = self.grant_of(a).await? else { continue };
            // a carrier of the profile's module takes the module's own rights back without them
            if ending && self.carrier_of(Model::module_of(&g.profile)).await? {
                continue;
            }
            // an assignment of a profile that no longer exists gives nothing
            let Some(info) = profile_info(self.tx, self.tenant(), &g.profile).await? else { continue };
            let path = anc_path(self.tx, self.tenant(), g.room).await?;
            self.check_limits(&g, &info, &path).await?;
        }
        Ok(())
    }

    /// The live objects a delete of `id` ends with it: in a room, its assignments, groups and
    /// memberships; of a group, its memberships (either end) and assignments; of an account, its
    /// memberships and assignments. Checked like ending each of them by hand.
    pub(super) async fn cascade_of(&self, id: Uuid) -> Result<Vec<Uuid>> {
        let tenant = self.tenant();
        let types = types_of(self.tx, tenant, id, None).await?;
        let mut out: Vec<Uuid> = vec![];
        let mut carriers: Vec<Uuid> = vec![];
        if types.contains_key("base:Room") {
            let rows = self
                .tx
                .query(
                    "SELECT DISTINCT p.object_id FROM object_room p JOIN object_state s ON s.tenant_id=p.tenant_id AND s.object_id=p.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                     JOIN object_type t ON t.tenant_id=p.tenant_id AND t.object_id=p.object_id AND t.valid_to IS NULL AND t.deleted_at IS NULL AND t.type_name = ANY($3) \
                     WHERE p.tenant_id=$1 AND p.room_id=$2 AND p.valid_to IS NULL ORDER BY 1",
                    &[&tenant, &id, &GRANT_TYPES.to_vec()],
                )
                .await
                .map_err(db)?;
            for r in rows {
                let o: Uuid = r.get(0);
                out.push(o);
                if types_of(self.tx, tenant, o, None).await?.contains_key(GROUP) {
                    carriers.push(o);
                }
            }
        }
        if self.m.set_is_a(types.keys(), "base:Carrier") {
            carriers.push(id);
        }
        let member = self.m.ref_def("base:GroupMembership.member").map(ref_table);
        let group = self.m.ref_def("base:GroupMembership.group").map(ref_table);
        let holder = self.m.ref_def(ASSIGNMENT_HOLDER).map(ref_table);
        for c in carriers {
            for tb in [&member, &group, &holder].into_iter().flatten() {
                let rows = self
                    .tx
                    .query(
                        &format!(
                            "SELECT x.a_id FROM {tb} x JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.a_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                             WHERE x.tenant_id=$1 AND x.b_id=$2 AND x.valid_to IS NULL"
                        ),
                        &[&tenant, &c],
                    )
                    .await
                    .map_err(db)?;
                out.extend(rows.iter().map(|r| r.get::<_, Uuid>(0)));
            }
        }
        out.retain(|o| *o != id);
        let mut seen = BTreeSet::new();
        out.retain(|o| seen.insert(*o));
        Ok(out)
    }

    /// Before a cascade ends `ids`: an assignment ends with the checks of ending it by hand; a
    /// membership needs `grant` on memberships in its room and the limits of granting for the
    /// assignments of its group (and the groups above it); a group `grant` on groups there.
    /// Seat groups, their memberships and assignments whose room is among `gone` (deleted with
    /// it) end as the kernel's: the right to delete the room is enough. So does the membership in
    /// a seat group of a holder among `gone`: deleting a holder takes it off its seats.
    pub(super) async fn check_cascade(&self, ids: &[Uuid], gone: &[Uuid]) -> Result<()> {
        for id in ids {
            let types = types_of(self.tx, self.tenant(), *id, None).await?;
            if let Some(r) = self.seat_room_of(*id, &types).await? {
                if gone.contains(&r) {
                    continue;
                }
                if self.m.set_is_a(types.keys(), GROUP_MEMBERSHIP) && self.member_of(*id).await?.is_some_and(|x| gone.contains(&x)) {
                    continue;
                }
            }
            if self.m.set_is_a(types.keys(), ASSIGNMENT) {
                self.check_ending(*id).await?;
            } else if !self.kernel() {
                for t in [GROUP, GROUP_MEMBERSHIP].into_iter().filter(|t| self.m.set_is_a(types.keys(), t)) {
                    let (_, places) = self.live(*id).await?;
                    if !self.ctx.subject.may(Art::Grant, t, &places) {
                        return Err(denied(Art::Grant, t)
                            .hint("deleting this ends groups, memberships or assignments, which needs `grant` on them"));
                    }
                    if t == GROUP_MEMBERSHIP
                        && let Some(g) = self.group_of_membership(*id).await?
                    {
                        self.check_membership_limits(g, true).await?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Keep `room_grant` in step with the assignments this order wrote (created, ended, cascaded).
    pub(crate) async fn settle_room_grant(&self) -> Result<()> {
        let ids: Vec<Uuid> = self
            .touched
            .iter()
            .chain(self.new_objects.iter())
            .chain(self.ends.iter())
            .copied()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if ids.is_empty() {
            return Ok(());
        }
        // a membership changes rights like an assignment; it cannot be held back in an explicit
        // transaction (`i3cm.tx`) either
        let mt = type_table(self.m.require_type(GROUP_MEMBERSHIP)?);
        let refused = self
            .tx
            .query_opt(
                &format!(
                    "SELECT object_id FROM {mt} WHERE tenant_id=$1 AND object_id = ANY($2) \
                     AND coalesce(current_setting('i3cm.tx', true), '') <> '' LIMIT 1"
                ),
                &[&self.tenant(), &ids],
            )
            .await
            .map_err(db)?;
        if let Some(r) = refused {
            return Err(BaseError::invalid("tx.unsupported", "this change cannot be made inside a transaction")
                .with("detail", format!("{GROUP_MEMBERSHIP} cannot be written in a transaction"))
                .with("id", r.get::<_, Uuid>(0).to_string()));
        }
        let at = type_table(self.m.require_type(ASSIGNMENT)?);
        let asg: Vec<Uuid> = self
            .tx
            .query(&format!("SELECT DISTINCT object_id FROM {at} WHERE tenant_id=$1 AND object_id = ANY($2)"), &[&self.tenant(), &ids])
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect();
        recompute(self.tx, self.m, self.tenant(), &asg).await
    }
}

/// The operations that create an assignment of `profile` for `holder` in `room` (`None`: the root
/// with `profileRooms`); `local` names the new object in the order.
pub fn assignment_ops(local: &str, profile: &str, holder: Uuid, room: Option<Uuid>) -> Vec<super::Op> {
    let mut values = serde_json::Map::new();
    values.insert("profile".into(), json!(profile));
    values.insert("profileRooms".into(), json!(room.is_none()));
    vec![
        super::Op::Create {
            local: Some(local.to_string()),
            room: room.map(|r| r.to_string()),
            types: [(ASSIGNMENT.to_string(), values)].into(),
            same_rooms_as: None,
            same_whole_as: None,
        },
        super::Op::Link {
            reference: ASSIGNMENT_HOLDER.into(),
            from: local.to_string(),
            to: holder.to_string(),
            rank: None,
            replace: false,
        },
    ]
}

impl Store {
    /// Differences between `room_grant` and a recomputation from the assignments of a tenant
    /// (empty when they agree): rows missing (`missing`) or extra (`extra`).
    pub async fn room_grant_mismatches(&self, tenant: Uuid) -> Result<Vec<Value>> {
        let c = self.client().await?;
        let want = derived_sql(&self.model)?;
        let have = "SELECT tenant_id, assignment_id, holder, room_id, profile, profile_rooms, read_only FROM room_grant WHERE tenant_id=$1";
        let sql = format!(
            "SELECT 'missing', x.assignment_id, x.holder, x.room_id, x.profile, x.profile_rooms FROM (({want}) EXCEPT ({have})) x(tenant_id, assignment_id, holder, room_id, profile, profile_rooms, read_only) \
             UNION ALL SELECT 'extra', y.assignment_id, y.holder, y.room_id, y.profile, y.profile_rooms FROM (({have}) EXCEPT ({want})) y"
        );
        Ok(c.query(&sql, &[&tenant])
            .await
            .map_err(db)?
            .iter()
            .map(|r| json!({"kind": r.get::<_, String>(0), "assignment": r.get::<_, Uuid>(1), "holder": r.get::<_, Uuid>(2), "room": r.get::<_, Uuid>(3), "profile": r.get::<_, String>(4), "profileRooms": r.get::<_, bool>(5)}))
            .collect())
    }

    /// Compute `room_grant` of a tenant anew from its assignments (after a restore, or to repair).
    pub async fn rebuild_room_grant(&self, tenant: Uuid) -> Result<u64> {
        let mut c = self.client().await?;
        let tx = c.transaction().await.map_err(db)?;
        let n = rebuild_room_grant_on(&*tx, &self.model, tenant).await?;
        tx.commit().await.map_err(db)?;
        Ok(n)
    }

    /// Move the rows of the former table `assignment` into objects `base:Assignment` (same id),
    /// once per tenant, each tenant in a transaction of its own: an assignment with a room lies
    /// there; one without lies in the root with `profileRooms`. The old rows stay as they are.
    pub(crate) async fn migrate_assignments<C: GenericClient>(&self, c: &C) -> Result<()> {
        let m = &self.model;
        let (Some(t), Some(r)) = (m.type_def(ASSIGNMENT), m.ref_def(ASSIGNMENT_HOLDER)) else { return Ok(()) };
        let (at, hr) = (type_table(t), ref_table(r));
        let done: bool =
            c.query_one("SELECT EXISTS (SELECT 1 FROM kern_migration WHERE name='assignment-objects')", &[]).await.map_err(db)?.get(0);
        if done {
            return Ok(());
        }
        let tenants: Vec<(Uuid, Uuid)> = c
            .query("SELECT DISTINCT a.tenant_id, t.root_room FROM assignment a JOIN tenant t ON t.id=a.tenant_id WHERE a.valid_to IS NULL AND t.root_room IS NOT NULL", &[])
            .await
            .map_err(db)?
            .iter()
            .map(|r| (r.get(0), r.get(1)))
            .collect();
        // a tenant without a root room has nowhere to put its assignments: they are not
        // converted and give no rights from now on; say so instead of passing over it
        for r in c
            .query(
                "SELECT t.id, t.name, count(*) FROM assignment a JOIN tenant t ON t.id=a.tenant_id WHERE a.valid_to IS NULL AND t.root_room IS NULL GROUP BY t.id, t.name",
                &[],
            )
            .await
            .map_err(db)?
        {
            let (id, name, n): (Uuid, String, i64) = (r.get(0), r.get(1), r.get(2));
            tracing::warn!(tenant = %name, tenant_id = %id, assignments = n, "tenant without a root room: its assignments are not converted to objects and give no rights");
        }
        for (tenant, root) in tenants {
            c.batch_execute("BEGIN").await.map_err(db)?;
            let res = async {
                let (txn, seq) = crate::session::clock(c, tenant).await?;
                c.execute("INSERT INTO txn (tenant_id, id, seq, function) VALUES ($1,$2,$3,'upgrade')", &[&tenant, &txn, &seq])
                    .await
                    .map_err(db)?;
                let rows = c
                    .query(
                        "SELECT a.id, a.profile, a.carrier, a.room_id FROM assignment a WHERE a.tenant_id=$1 AND a.valid_to IS NULL \
                         AND NOT EXISTS (SELECT 1 FROM object o WHERE o.tenant_id=a.tenant_id AND o.id=a.id)",
                        &[&tenant],
                    )
                    .await
                    .map_err(db)?;
                for row in rows {
                    let (id, profile, carrier, room): (Uuid, String, Uuid, Option<Uuid>) = (row.get(0), row.get(1), row.get(2), row.get(3));
                    let at_room = room.unwrap_or(root);
                    let profile_rooms = room.is_none() || room == Some(root);
                    c.execute("INSERT INTO object (tenant_id, id, created_txn) VALUES ($1,$2,$3)", &[&tenant, &id, &txn])
                        .await
                        .map_err(db)?;
                    c.execute("INSERT INTO object_state (tenant_id, object_id, valid_from) VALUES ($1,$2,$3)", &[&tenant, &id, &txn])
                        .await
                        .map_err(db)?;
                    c.execute(
                        "INSERT INTO object_room (tenant_id, object_id, room_id, origin, valid_from) VALUES ($1,$2,$3,'',$4)",
                        &[&tenant, &id, &at_room, &txn],
                    )
                    .await
                    .map_err(db)?;
                    c.execute(
                        "INSERT INTO object_type (tenant_id, object_id, type_name, implied, valid_from) VALUES ($1,$2,$3,false,$4)",
                        &[&tenant, &id, &ASSIGNMENT, &txn],
                    )
                    .await
                    .map_err(db)?;
                    c.execute(
                        &format!(
                            "INSERT INTO {at} (tenant_id, object_id, valid_from, \"profile\", \"profileRooms\") VALUES ($1,$2,$3,$4,$5)"
                        ),
                        &[&tenant, &id, &txn, &profile, &profile_rooms],
                    )
                    .await
                    .map_err(db)?;
                    c.execute(
                        &format!("INSERT INTO {hr} (tenant_id, id, a_id, b_id, valid_from) VALUES ($1,$2,$3,$4,$5)"),
                        &[&tenant, &Uuid::new_v4(), &id, &carrier, &txn],
                    )
                    .await
                    .map_err(db)?;
                    c.execute(
                        "INSERT INTO object_change (tenant_id, object_id, txn, kind) VALUES ($1,$2,$3,0) ON CONFLICT DO NOTHING",
                        &[&tenant, &id, &txn],
                    )
                    .await
                    .map_err(db)?;
                }
                c.execute("DELETE FROM room_grant WHERE tenant_id=$1", &[&tenant]).await.map_err(db)?;
                c.execute(
                    &format!(
                        "INSERT INTO room_grant (tenant_id, assignment_id, holder, room_id, profile, profile_rooms, read_only) {}",
                        derived_sql(m)?
                    ),
                    &[&tenant],
                )
                .await
                .map_err(db)?;
                Ok::<_, BaseError>(())
            }
            .await;
            match res {
                Ok(()) => c.batch_execute("COMMIT").await.map_err(db)?,
                Err(e) => {
                    let _ = c.batch_execute("ROLLBACK").await;
                    return Err(e);
                }
            }
        }
        c.execute("INSERT INTO kern_migration (name) VALUES ('assignment-objects') ON CONFLICT DO NOTHING", &[]).await.map_err(db)?;
        Ok(())
    }
}
