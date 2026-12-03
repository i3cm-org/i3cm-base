//! Per-request context: who is `me` (carriers, rights) and the room tree.

use crate::schema::{ref_table, type_table};
use crate::Store;
use i3cm_core::catalog::{Art, Sign};
use i3cm_core::rights::{EffRight, Subject};
use i3cm_core::{BaseError, Result};
use std::collections::{BTreeSet, HashMap};
use tokio_postgres::GenericClient;
use uuid::Uuid;

#[derive(Debug, Clone, Default)]
pub struct RoomTree {
    pub root: Uuid,
    pub parent: HashMap<Uuid, Option<Uuid>>,
    /// Read inside the order's transaction under the room tree lock and kept up to date by the
    /// order since: later changes of the tree in the same order need not read it again.
    pub fresh: bool,
}

impl RoomTree {
    /// Path from the root down to `room`; error if the room is unknown.
    pub fn path(&self, room: Uuid) -> Result<Vec<Uuid>> {
        let mut out = vec![room];
        let mut cur = room;
        if !self.parent.contains_key(&room) {
            return Err(BaseError::invalid("room.unknown", "unknown room").with("room", room.to_string()));
        }
        while let Some(Some(p)) = self.parent.get(&cur) {
            if out.contains(p) || out.len() > 256 {
                break;
            }
            out.push(*p);
            cur = *p;
        }
        out.reverse();
        Ok(out)
    }
    pub fn rooms(&self) -> impl Iterator<Item = &Uuid> {
        self.parent.keys()
    }
}

/// For a module's carrier: an unconditional plus or minus right that writes rooms
/// (`base:Room`, also through `*`) brings `place` and `remove` on rooms in the same room with the
/// same sign. Blocks name exactly what they stop and bring nothing.
fn carrier_room_moves(r: &EffRight) -> Option<EffRight> {
    (r.cond.is_none() && r.sign != Sign::Block && r.covers(Art::Write, "base:Room") && !(r.covers(Art::Place, "base:Room") && r.covers(Art::Remove, "base:Room")))
        .then(|| EffRight { sign: r.sign, arts: vec![Art::Place, Art::Remove], types: vec!["base:Room".into()], room: r.room, profile: r.profile.clone(), cond: None })
}

#[derive(Debug, Clone)]
pub struct Ctx {
    pub tenant: Uuid,
    pub subject: Subject,
    pub rooms: RoomTree,
    /// Installed modules not active in this tenant: their types are invisible.
    pub inactive: std::collections::BTreeSet<String>,
    /// Development tenant (studio): set at creation, allowed by the operator.
    pub development: bool,
    /// The tenant's time zone (IANA name such as `Europe/Berlin`), if set; `today()` is the
    /// calendar day there (see [`crate::Store::zone_of`]).
    pub time_zone: Option<String>,
    /// What the current order brings beyond its operations: locks it holds, expected versions,
    /// its idempotency key.
    pub order: OrderCtx,
}

/// Per-order settings carried in the context (empty outside an order).
#[derive(Debug, Clone, Default)]
pub struct OrderCtx {
    /// Ids of locks the caller holds and presents with this order.
    pub locks: Vec<String>,
    /// Release the presented locks when the order commits.
    pub release: bool,
    /// Expected version per object: the order is refused with `version.changed` if an object
    /// it writes has another version.
    pub expect: std::collections::BTreeMap<Uuid, i64>,
    /// Idempotency key: the answer is recorded in the same transaction as the order.
    pub idem: Option<String>,
    /// Who presented the locks (a carrier's handle writes with the locks of the order's caller).
    pub holder: Option<Uuid>,
    /// Uploads a module carrier may assign for the caller of the running operation: the
    /// caller's account and the handles that came in the operation's parameters unchanged.
    pub uploads_of: Option<UploadsOf>,
    /// The WOPI lock (lease id) a save of an online office presents: content writes and the
    /// object's lock with `scope = content` let it through.
    pub wopi: Option<String>,
    /// Taking an office's autosave buffer as the version: (object, lease id, SHA-256). Under the
    /// object's row lock the order removes exactly this buffer row with the content write and
    /// refuses (`wopi.buffer_gone`) when it is no longer there (a save or another autosave came
    /// first).
    pub wopi_adopt: Option<(Uuid, String, String)>,
}

/// Uploads of another account a handle may assign: the caller of a module operation whose
/// carrier writes, limited to the handles passed to the operation.
#[derive(Debug, Clone)]
pub struct UploadsOf {
    pub owner: Uuid,
    pub handles: std::sync::Arc<std::collections::BTreeSet<String>>,
}

impl Ctx {
    /// The accounts whose upload `id` this context may assign: its own, and the caller of the
    /// running operation when a carrier writes with a handle passed in.
    pub fn upload_owners(&self, id: &str) -> Vec<Uuid> {
        let mut out = vec![self.me()];
        if let Some(u) = &self.order.uploads_of
            && u.owner != self.me()
            && u.handles.contains(id)
        {
            out.push(u.owner);
        }
        out
    }

    pub fn me(&self) -> Uuid {
        self.subject.account
    }
}

pub(crate) fn db(e: tokio_postgres::Error) -> BaseError {
    if let Some(dbe) = e.as_db_error() {
        // another writer holds an object this order needs (lock timeout) or both wait for each
        // other (deadlock): nothing was written, the order can simply be repeated
        if dbe.code().code() == "40P01" || dbe.code().code() == "55P03" {
            return BaseError::conflict("order.retry", "another order is changing the same objects").hint("repeat the order (with the same Idempotency-Key)");
        }
        if dbe.code().code() == "23505" {
            return BaseError::conflict("value.not_unique", "value must be unique").with("constraint", dbe.constraint().unwrap_or("").to_string());
        }
        // the SQLSTATE tells a fault of the database or connection from one of the statement
        return BaseError::internal(format!("database: {}", dbe.message())).with("sqlstate", dbe.code().code());
    }
    BaseError::internal(format!("database: {e}"))
}

impl Store {
    pub(crate) async fn load_ctx<C: GenericClient>(&self, c: &C, tenant: Uuid, account: Uuid) -> Result<Ctx> {
        let m = &self.model;
        let member = ref_table(m.ref_def("base:GroupMembership.member").ok_or_else(|| BaseError::internal("catalog lacks base:GroupMembership"))?);
        let group = ref_table(m.ref_def("base:GroupMembership.group").unwrap());
        let sql = format!(
            "WITH RECURSIVE c(id) AS (SELECT $2::uuid UNION \
             SELECT g.b_id FROM c JOIN {member} mm ON mm.tenant_id=$1 AND mm.b_id=c.id AND mm.valid_to IS NULL \
             JOIN {group} g ON g.tenant_id=$1 AND g.a_id=mm.a_id AND g.valid_to IS NULL \
             JOIN object_state s ON s.tenant_id=$1 AND s.object_id=mm.a_id AND s.valid_to IS NULL AND s.deleted_at IS NULL) \
             SELECT id FROM c"
        );
        let carriers: Vec<Uuid> = c.query(&sql, &[&tenant, &account]).await.map_err(db)?.iter().map(|r| r.get(0)).collect();

        // profiles assigned to any carrier, expanded with includes
        let rows = c
            .query("SELECT carrier, profile FROM assignment WHERE tenant_id=$1 AND valid_to IS NULL AND carrier = ANY($2)", &[&tenant, &carriers])
            .await
            .map_err(db)?;
        let includes: Vec<(String, String)> = c
            .query("SELECT profile, includes FROM profile_include WHERE tenant_id=$1", &[&tenant])
            .await
            .map_err(db)?
            .iter()
            .map(|r| (r.get(0), r.get(1)))
            .collect();
        let mut profile_rights: HashMap<String, Vec<EffRight>> = HashMap::new();
        let mut guardians = BTreeSet::new();
        for r in c.query("SELECT name, guardian FROM profile WHERE tenant_id=$1", &[&tenant]).await.map_err(db)? {
            if r.get::<_, bool>(1) {
                guardians.insert(r.get::<_, String>(0));
            }
        }
        for r in c.query("SELECT profile, sign, arts, types, room_id, cond FROM profile_right WHERE tenant_id=$1 ORDER BY profile, idx", &[&tenant]).await.map_err(db)? {
            let profile: String = r.get(0);
            let sign = match r.get::<_, String>(1).as_str() {
                "+" => Sign::Plus,
                "-" => Sign::Minus,
                _ => Sign::Block,
            };
            let arts: Vec<Art> = r.get::<_, Vec<String>>(2).iter().filter_map(|a| Art::parse(a)).collect();
            // a right on a type applies to that type's part of every object carrying it, also
            // of objects of a subtype (their supertype part); never to the subtype's own part
            let types: Vec<String> = r.get(3);
            // named filters without namespace belong to the profile's module, also where the
            // right applies to a subtype of another module
            let cond: Option<String> = r.get::<_, Option<String>>(5).map(|c| i3cm_core::paths::qualify_named(&c, i3cm_core::Model::module_of(&profile)));
            profile_rights.entry(profile.clone()).or_default().push(EffRight { sign, arts, types, room: r.get(4), profile, cond });
        }
        // profiles of modules installed but not loaded give nothing, not even what they include
        // (rows of an earlier version stay in the database)
        let loaded: BTreeSet<&str> = self.model.catalog.modules.iter().map(|m| m.name.as_str()).collect();
        let not_loaded: BTreeSet<&str> = self.model.not_loaded.iter().map(|n| n.name.as_str()).filter(|n| !loaded.contains(n)).collect();
        let off = |p: &str| not_loaded.contains(i3cm_core::Model::module_of(p));
        let expand = |profile: &str| -> BTreeSet<String> {
            if off(profile) {
                return BTreeSet::new();
            }
            let mut set: BTreeSet<String> = [profile.to_string()].into();
            loop {
                let more: Vec<String> = includes.iter().filter(|(r, i)| set.contains(r) && !off(r) && !set.contains(i)).map(|(_, i)| i.clone()).collect();
                if more.is_empty() {
                    return set;
                }
                set.extend(more);
            }
        };
        // a module's carrier never acts as a guardian (assignments of an earlier version stay),
        // neither through its own assignments nor through a group it is a member of
        let module_carriers: BTreeSet<Uuid> =
            c.query("SELECT account FROM module_carrier WHERE tenant_id=$1 AND account = ANY($2)", &[&tenant, &carriers]).await.map_err(db)?.iter().map(|r| r.get(0)).collect();
        let acting_as_module = module_carriers.contains(&account);
        let mut subject = Subject { account, carriers: carriers.clone(), ..Default::default() };
        for r in rows {
            let carrier: Uuid = r.get(0);
            let profile: String = r.get(1);
            for x in expand(&profile) {
                if off(&x) {
                    continue;
                }
                if guardians.contains(&x) && !acting_as_module && !module_carriers.contains(&carrier) {
                    subject.guardian = true;
                }
                if let Some(rs) = profile_rights.get(&x) {
                    let mine = subject.rights.entry(carrier).or_default();
                    mine.extend(rs.iter().cloned());
                    // moving and linking rooms needs `place` and `remove` on rooms since 0.11.2;
                    // a module's carrier acting keeps doing it where it may write rooms, also
                    // through a group it is a member of (transitional, until modules name these
                    // rights themselves); a person never gets it
                    if acting_as_module {
                        mine.extend(rs.iter().filter_map(carrier_room_moves));
                    }
                }
            }
        }

        // a drone acts with the abilities of its profiles, never with the right to grant rights
        if self.is_drone(c, tenant, account).await? {
            subject.drone = true;
            // a guardian profile would allow everything, granting included
            subject.guardian = false;
            for rs in subject.rights.values_mut() {
                for r in rs.iter_mut() {
                    r.arts.retain(|a| *a != Art::Grant);
                }
            }
        }
        let rooms = self.load_rooms(c, tenant).await?;
        let inactive = self.inactive_modules(c, tenant).await?;
        let (development, time_zone): (bool, Option<String>) =
            c.query_opt("SELECT development, time_zone FROM tenant WHERE id=$1", &[&tenant]).await.map_err(db)?.map(|r| (r.get(0), r.get(1))).unwrap_or((false, None));
        Ok(Ctx { tenant, subject, rooms, inactive, development, time_zone, order: Default::default() })
    }

    /// Modules of the catalog that are neither default nor activated in the tenant.
    pub(crate) async fn inactive_modules<C: GenericClient>(&self, c: &C, tenant: Uuid) -> Result<std::collections::BTreeSet<String>> {
        let active: std::collections::BTreeSet<String> =
            c.query("SELECT name FROM module_active WHERE tenant_id=$1", &[&tenant]).await.map_err(db)?.iter().map(|r| r.get(0)).collect();
        Ok(self.model.catalog.modules.iter().filter(|m| !self.model.is_default_module(&m.name) && !active.contains(&m.name)).map(|m| m.name.clone()).collect())
    }

    pub(crate) async fn load_rooms<C: GenericClient>(&self, c: &C, tenant: Uuid) -> Result<RoomTree> {
        let m = &self.model;
        let room_t = type_table(m.require_type("base:Room")?);
        let parent_t = ref_table(m.ref_def("base:Room.parent").ok_or_else(|| BaseError::internal("catalog lacks base:Room.parent"))?);
        let root: Option<Uuid> = c
            .query_one("SELECT root_room FROM tenant WHERE id=$1", &[&tenant])
            .await
            .map_err(db)?
            .get(0);
        let mut tree = RoomTree { root: root.unwrap_or_default(), parent: HashMap::new(), fresh: false };
        for r in c
            .query(&format!("SELECT object_id FROM {room_t} WHERE tenant_id=$1 AND valid_to IS NULL AND deleted_at IS NULL"), &[&tenant])
            .await
            .map_err(db)?
        {
            tree.parent.insert(r.get(0), None);
        }
        for r in c
            .query(&format!("SELECT a_id, b_id FROM {parent_t} WHERE tenant_id=$1 AND valid_to IS NULL"), &[&tenant])
            .await
            .map_err(db)?
        {
            tree.parent.insert(r.get(0), Some(r.get(1)));
        }
        Ok(tree)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn right(sign: Sign, arts: &[Art], types: &[&str], cond: Option<&str>) -> EffRight {
        EffRight { sign, arts: arts.to_vec(), types: types.iter().map(|t| t.to_string()).collect(), room: Uuid::nil(), profile: "m:carrier".into(), cond: cond.map(String::from) }
    }

    #[test]
    fn carriers_that_write_rooms_may_move_them() {
        let d = carrier_room_moves(&right(Sign::Plus, &[Art::Write], &["base:Room"], None)).expect("write on rooms");
        assert_eq!((d.sign, d.arts.clone(), d.types.clone()), (Sign::Plus, vec![Art::Place, Art::Remove], vec!["base:Room".to_string()]));
        assert!(carrier_room_moves(&right(Sign::Plus, &[Art::Write], &["*"], None)).is_some(), "`*` covers rooms");
        assert_eq!(carrier_room_moves(&right(Sign::Minus, &[Art::Write], &["base:Room"], None)).map(|d| d.sign), Some(Sign::Minus), "a minus stays a minus");
        assert!(carrier_room_moves(&right(Sign::Plus, &[Art::Create, Art::Read], &["base:Room"], None)).is_none(), "create alone moves nothing");
        assert!(carrier_room_moves(&right(Sign::Plus, &[Art::Write], &["x:Doc"], None)).is_none());
        assert!(carrier_room_moves(&right(Sign::Plus, &[Art::Write], &["base:Room"], Some("a = %me"))).is_none(), "conditions give no remove");
        assert!(carrier_room_moves(&right(Sign::Block, &[Art::Write], &["base:Room"], None)).is_none());
        assert!(carrier_room_moves(&right(Sign::Plus, &[Art::Write, Art::Place, Art::Remove], &["*"], None)).is_none(), "already there");
    }
}
