//! Orders: one or more operations executed in one transaction. Rights are checked per
//! operation before it is applied (the start state; for new objects the end state), integrity
//! (preconditions, cardinalities) after all operations on the end state. A dry run performs
//! everything and rolls back.

use crate::Store;
use crate::context::{Ctx, db};
use crate::parts::{By, Other, Valid};
use crate::read::{anc_path, state_of, types_of};
use crate::schema::{col, ref_table, type_table};
use crate::sql::{Param, param, refs};
use i3cm_core::catalog::{ANY, Art, CLONED_FROM, Model, RefDef, RequireMode, Side};
use i3cm_core::rights::{Places, one};
use i3cm_core::values::{Col, to_val};
use i3cm_core::{BaseError, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use tokio_postgres::{Client, GenericClient};
use uuid::Uuid;

mod clone;
mod folders;
mod grants;
mod referenced;
mod rules;
mod seats;
pub use clone::{CloneStep, MAX_CLONE_LINKS, MAX_CLONE_PARTS};
pub use grants::assignment_ops;
pub(crate) use grants::{ASSIGNMENT, ASSIGNMENT_HOLDER, GRANT_TYPES, GROUP, MEMBERSHIP_GROUP, MEMBERSHIP_MEMBER};
pub(crate) use grants::{PendingMove, profile_info, rebuild_room_grant_on};
pub use referenced::NAMED_MAX as REFERENCED_NAMED_MAX;
pub(crate) use rules::{Mode as RulesMode, count_movements, recorded_is_current};
pub use rules::{movements_total, rules_hash};
pub use seats::SeatChange;
pub(crate) use seats::{seat_group_cond, seats_of_room};

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct Order {
    #[serde(default)]
    pub dry_run: bool,
    pub ops: Vec<Op>,
    /// Locks the caller holds and presents (`POST /v1/locks`); objects locked by others refuse
    /// the order with `lock.held`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub locks: Vec<String>,
    /// Release the presented locks when the order commits.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub release: bool,
    /// Expected version per object id (from `_version` or the `ETag` of a read): an object
    /// written by the order with another version refuses it with `version.changed`.
    #[serde(default, rename = "expectVersions", skip_serializing_if = "BTreeMap::is_empty")]
    pub expect: BTreeMap<String, i64>,
    /// The explicit transaction the order belongs to (`POST /v1/transactions`); none: the order
    /// is a transaction of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transaction: Option<String>,
    /// What the caller confirms in advance: `save-conflicts` lets the delete of an account end
    /// its open save conflicts (otherwise `account.open_save_conflicts`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub confirm: Vec<String>,
}

/// The model object of `sameRoomsAs`: its id, or `{"of": id, "fallback": room}` with the room
/// taken when the model object lies in no room of its own.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(untagged)]
pub enum SameRooms {
    Of(String),
    WithFallback(SameRoomsOf),
}

/// `{"of": id, "fallback": room}` of `sameRoomsAs`; other keys are refused.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SameRoomsOf {
    pub of: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<String>,
}

impl SameRooms {
    pub fn of(&self) -> &str {
        match self {
            SameRooms::Of(x) | SameRooms::WithFallback(SameRoomsOf { of: x, .. }) => x,
        }
    }
    pub fn fallback(&self) -> Option<&str> {
        match self {
            SameRooms::Of(_) => None,
            SameRooms::WithFallback(w) => w.fallback.as_deref(),
        }
    }
}

/// Object ids in operations are UUIDs or the local name (`ref`) of an object created earlier
/// in the same order.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    Create {
        #[serde(rename = "ref", default)]
        local: Option<String>,
        #[serde(default)]
        room: Option<String>,
        types: BTreeMap<String, Map<String, Value>>,
        /// Put the object into the rooms of its own of another object (instead of `room`).
        #[serde(rename = "sameRoomsAs", default, skip_serializing_if = "Option::is_none")]
        same_rooms_as: Option<SameRooms>,
        /// Make the object a part of the whole of another object.
        #[serde(rename = "sameWholeAs", default, skip_serializing_if = "Option::is_none")]
        same_whole_as: Option<String>,
    },
    Update {
        id: String,
        types: BTreeMap<String, Map<String, Value>>,
    },
    Attach {
        id: String,
        #[serde(rename = "type")]
        type_name: String,
        #[serde(default)]
        values: Map<String, Value>,
    },
    Detach {
        id: String,
        #[serde(rename = "type")]
        type_name: String,
    },
    Delete {
        id: String,
    },
    /// Freeze the object with its parts at the end of the order: from then on its data stay as
    /// they are (derived texts excepted).
    Freeze {
        id: String,
    },
    /// Hide the object (and its parts with it): from then on only a caller with the right
    /// `hide` reads it. No new version; a frozen object can be hidden as well.
    Hide {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// Show a hidden object again (not a part hidden through its whole: `hide.inherited`).
    Unhide {
        id: String,
    },
    /// Protect room `room` against writing: from then on a path through it grants only reading,
    /// earlier versions and derived texts, to everyone but the kernel. No version; protecting a
    /// protected room changes nothing.
    Protect {
        room: String,
    },
    /// Lift the protection of room `room` (the only write a protected room allows). Lifting the
    /// protection of a room that is not protected changes nothing.
    Unprotect {
        room: String,
    },
    /// Hold the object until the end of the order, without writing it: orders that hold or write
    /// the same object run one after another. No version, also on a frozen object.
    Hold {
        id: String,
    },
    /// Put the object into room `room` and take it out of `from` (where it lies in exactly one
    /// room of its own, `from` may be left out). For a room: hang it under `room`.
    Move {
        id: String,
        room: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<String>,
    },
    /// Put the object into one more room.
    Place {
        id: String,
        room: String,
    },
    /// Take the object out of one of its rooms (not the last one).
    Remove {
        id: String,
        room: String,
    },
    Link {
        reference: String,
        from: String,
        to: String,
        #[serde(default)]
        rank: Option<i32>,
        /// At an end with a maximum that is reached (holder side at `from`, target side at
        /// `to`), the links there end first, as `unlink` would end them, in the same step: a part
        /// whose only room comes from its whole moves to another whole. Ignored for
        /// `base:Room.parent` (a link there moves the room anyway).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        replace: bool,
    },
    /// End a reference: by its link id (`reference` + `id`), or without link ids by the end of an
    /// object (`id` is the object, `end` the name of the end seen from it; `target` limits it to
    /// the link to one object, else every link of that end ends).
    Unlink {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reference: Option<String>,
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        end: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<String>,
    },
    /// New content version of an object, in the same order as structure changes: from a
    /// pickup ticket (`ticket`), or as base64 (transition, small contents only).
    Content {
        id: String,
        /// Taken from the upload when not given (an upload sent with `mediaType`).
        #[serde(rename = "mediaType", default, skip_serializing_if = "Option::is_none")]
        media_type: Option<String>,
        #[serde(default)]
        filename: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ticket: Option<String>,
        /// The older name of `ticket` (module code built against `i3cm:module@0.7.0` passes the
        /// string `put-upload` gave it here).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        upload: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base64: Option<String>,
    },
    /// New version of a text of an object.
    Text {
        id: String,
        #[serde(rename = "textType")]
        text_type: String,
        /// The new text; `null` ends the text (no current version afterwards, history kept).
        content: Option<String>,
    },
    /// Internal (writing files through views, `sed -i`): new content version from a stored blob
    /// (`staged`: a staging copy of the bytes, put at the tenant's blob if it is missing).
    #[serde(skip_deserializing)]
    SetContent {
        id: String,
        sha256: String,
        media_type: String,
        size: i64,
        filename: Option<String>,
        staged: Option<String>,
    },
    /// Internal: new version of a text.
    #[serde(skip_deserializing)]
    SetText {
        id: String,
        text_type: String,
        content: String,
    },
    /// Seat `holder` (an account or a group) on seat `seat` of room `room` (a room with a kind):
    /// a membership in the room's seat group, which the kernel makes with the first holder.
    /// Seating a holder already seated changes nothing.
    Seat {
        room: String,
        seat: String,
        holder: String,
    },
    /// Take `holder` off seat `seat` of room `room` (`seat.not_holder` when it is not seated).
    Unseat {
        room: String,
        seat: String,
        holder: String,
    },
    /// Make group `group`, lying in room `room` (a room with a kind), the seat group of seat
    /// `seat`: its live assignments are exactly the seat's profiles at the room, its members
    /// become the seat's holders. Only a carrier of the kind's module, with the rights to seat.
    Adopt {
        room: String,
        seat: String,
        group: String,
    },
    /// A new object like object `id`: its types, values, content, texts, the links it holds and
    /// its parts, in room `room` (or the rooms of `sameRoomsAs`); a clone of a part hangs at the
    /// same whole. `ref` names the clone in the operations after it; `types` gives values of
    /// the clone (per type it carries) over those taken over, as `create` gives them.
    Clone {
        id: String,
        #[serde(rename = "ref")]
        local: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        room: Option<String>,
        #[serde(rename = "sameRoomsAs", default, skip_serializing_if = "Option::is_none")]
        same_rooms_as: Option<SameRooms>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        types: BTreeMap<String, Map<String, Value>>,
    },
    /// Internal: one object of a clone, as the kernel laid it out from the source.
    #[serde(skip_deserializing)]
    CloneOne {
        step: Box<CloneStep>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrderResult {
    pub txn: i64,
    pub dry_run: bool,
    pub created: BTreeMap<String, Uuid>,
    pub links: Vec<Uuid>,
    /// Notes about the order that did not stop it (deprecated forms).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<Value>,
    /// What the order wrote, as far as the caller may read it (the kernel reports it, not the
    /// module): a client reloads exactly that.
    #[serde(rename = "_written", default, skip_serializing_if = "Option::is_none")]
    pub written: Option<Written>,
    /// Placements the kernel wrote for the order: by placement rules, and parts following their
    /// wholes (none: left out).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub movements: u64,
    /// Per `ref` of a `clone`: the source, the number of parts cloned along and what was left
    /// out (none without a clone in the order).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub cloned: BTreeMap<String, Value>,
    /// The dry run of an order that deletes: `folders`, how many folders the caller reads file
    /// what it deletes (filing protects nothing, the delete ends it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Map<String, Value>>,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// The objects and links an order wrote, readable ones by id; the rest counted in `hidden`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Written {
    pub created: Vec<Uuid>,
    pub updated: Vec<Uuid>,
    pub deleted: Vec<Uuid>,
    pub linked: Vec<Uuid>,
    pub unlinked: Vec<Uuid>,
    /// The links of `linked` and `unlinked` with their ends: reference, `from` (the holder's end)
    /// and `to`; an end the caller cannot read is `null`.
    #[serde(rename = "linkEnds", default)]
    pub link_ends: Vec<LinkEnds>,
    pub txn: i64,
    pub hidden: usize,
    /// More objects or links than reported one by one ([`WRITTEN_MAX`] each); the lists are cut.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

/// A link in `_written` with its ends.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct LinkEnds {
    pub id: Uuid,
    /// The reference; none when the holder's end is not readable (the name tells its type).
    pub reference: Option<String>,
    pub from: Option<Uuid>,
    pub to: Option<Uuid>,
    /// Ended in this order (`unlinked`), else made.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ended: bool,
}

/// What the kernel's ends of `@weak` links ([`Exec::end_weak_links`]) left in an order.
#[derive(Debug, Clone, Default)]
pub(crate) struct WeakEnded {
    /// Each link ended so, with the object that held it (the live end).
    pub(crate) holders: BTreeMap<Uuid, Uuid>,
    /// Holders locked only for such an end (no park-room check): a later write of the order on
    /// one is checked then.
    pub(crate) locked: BTreeSet<Uuid>,
}

/// Objects reported one by one in `_written`; a larger order reports the first ones.
pub const WRITTEN_MAX: usize = 1000;

/// `_written` of an order, read inside its transaction before it commits or rolls back.
/// Links are the caller's own (linking needed read on both ends); objects count as readable
/// when the caller may read them now, or (deleted ones) just before the order.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn written_report(
    store: &Store,
    c: &Client,
    ctx: &Ctx,
    txn: i64,
    written: &BTreeSet<Uuid>,
    new_objects: &BTreeSet<Uuid>,
    links: &[Uuid],
    unlinked: &[Uuid],
    weak: &BTreeMap<Uuid, Uuid>,
) -> Result<Written> {
    let mut w = Written { txn, ..Default::default() };
    // whether the caller may read an object now, and as it was before the order: each asked once
    // (the ends of the links are mostly the objects written)
    let mut now: HashMap<Uuid, bool> = HashMap::new();
    let mut before: HashMap<Uuid, bool> = HashMap::new();
    // a link shows by id only to a caller who can read one of its ends (now, or before the order
    // for an end it deleted); otherwise it counts in `hidden`, like an object. A `@weak` link the
    // kernel ended with its target shows only to a caller who can read its holder: the deleter
    // read the target, and the link would tell what of the holder's they may not see
    // like objects, at most WRITTEN_MAX links are judged one by one; the rest cut the lists
    let (links, unlinked) = if links.len() + unlinked.len() > WRITTEN_MAX {
        w.truncated = true;
        let l = links.len().min(WRITTEN_MAX);
        (&links[..l], &unlinked[..unlinked.len().min(WRITTEN_MAX - l)])
    } else {
        (links, unlinked)
    };
    if !links.is_empty() || !unlinked.is_empty() {
        let ids: Vec<Uuid> = links.iter().chain(unlinked).copied().collect();
        let mut ends: HashMap<Uuid, (Uuid, Uuid)> = HashMap::new();
        let mut names: HashMap<Uuid, String> = HashMap::new();
        let refs: Vec<(String, String)> =
            store.model.catalog.references.iter().map(|r| (crate::schema::ref_table(r), r.name.clone())).collect();
        for chunk in refs.chunks(50) {
            let sql = chunk
                .iter()
                .map(|(t, n)| {
                    format!("SELECT id, a_id, b_id, '{}'::text FROM {t} WHERE tenant_id=$1 AND id = ANY($2)", n.replace('\'', "''"))
                })
                .collect::<Vec<_>>()
                .join(" UNION ");
            for r in c.query(&sql, &[&ctx.tenant, &ids]).await.map_err(db)? {
                ends.insert(r.get(0), (r.get(1), r.get(2)));
                names.insert(r.get(0), r.get(3));
            }
        }
        let mut seen: HashMap<Uuid, bool> = HashMap::new();
        for (list, out) in [(links, 0usize), (unlinked, 1usize)] {
            for l in list {
                let visible = match ends.get(l) {
                    Some((a, b)) => {
                        let mut v = false;
                        for o in [a, b] {
                            let ok = match seen.get(o) {
                                Some(x) => *x,
                                None => {
                                    let n = store.view(c, ctx, *o, None, "en").await.is_ok();
                                    now.insert(*o, n);
                                    let x = n || {
                                        let b = store.view(c, ctx, *o, Some(txn - 1), "en").await.is_ok();
                                        before.insert(*o, b);
                                        b
                                    };
                                    seen.insert(*o, x);
                                    x
                                }
                            };
                            // both ends are judged: `linkEnds` names each end the caller can read
                            v |= ok;
                        }
                        // a weak link the kernel ended: its holder decides
                        match weak.get(l).filter(|_| out == 1) {
                            Some(h) => seen.get(h).copied().unwrap_or(false),
                            None => v,
                        }
                    }
                    None => false,
                };
                if visible {
                    if out == 0 {
                        w.linked.push(*l)
                    } else {
                        w.unlinked.push(*l)
                    }
                    if let Some((a, b)) = ends.get(l) {
                        // an end the caller cannot read stays unnamed
                        let shown = |o: &Uuid| seen.get(o).copied().unwrap_or(false).then_some(*o);
                        let from = shown(a);
                        w.link_ends.push(LinkEnds {
                            id: *l,
                            reference: from.and_then(|_| names.get(l).cloned()),
                            from,
                            to: shown(b),
                            ended: out == 1,
                        });
                    }
                } else {
                    w.hidden += 1;
                }
            }
        }
    }
    // the states of the objects judged, in one statement
    let judged: Vec<Uuid> = written.iter().take(WRITTEN_MAX).copied().collect();
    let states = crate::read::states_of(c, ctx.tenant, &judged).await?;
    for (i, id) in written.iter().enumerate() {
        if i >= WRITTEN_MAX {
            w.truncated = true;
            break;
        }
        let deleted = states.get(id).is_none_or(|s| s.deleted.is_some());
        if deleted {
            if new_objects.contains(id) {
                // created and deleted in the same order: nothing to reload
                continue;
            }
            let b = match before.get(id) {
                Some(b) => *b,
                None => store.view(c, ctx, *id, Some(txn - 1), "en").await.is_ok(),
            };
            if b { w.deleted.push(*id) } else { w.hidden += 1 }
        } else if match now.get(id) {
            Some(n) => *n,
            None => store.view(c, ctx, *id, None, "en").await.is_ok(),
        } {
            if new_objects.contains(id) { w.created.push(*id) } else { w.updated.push(*id) }
        } else {
            w.hidden += 1;
        }
    }
    Ok(w)
}

pub(crate) const GROUP_MEMBERSHIP: &str = "base:GroupMembership";
const ROOM: &str = "base:Room";
const ROOM_PARENT: &str = "base:Room.parent";
const FOLDER_PARENT: &str = i3cm_core::catalog::FOLDER_PARENT;
/// The type that marks a drone account.
pub(crate) const DRONE_ACCOUNT: &str = "base:DroneAccount";

/// The media type as stored and filtered on: lower case, without parameters (`text/plain;
/// charset=utf-8` is `text/plain`), so filters on `_content.mediaType` match whatever form a
/// client sent; an empty value becomes `application/octet-stream`.
pub fn normalize_media_type(m: &str) -> String {
    let base = m.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    if base.is_empty() { "application/octet-stream".into() } else { base }
}

/// Art needed to create objects of a type: groups, memberships and assignments decide who holds
/// which rights and are written only with `grant`.
pub(crate) fn create_art(t: &str) -> Art {
    if GRANT_TYPES.contains(&t) { Art::Grant } else { Art::Create }
}

/// Art needed to change a type part: `grant` for the types of [`GRANT_TYPES`].
pub(crate) fn write_art(t: &str) -> Art {
    if GRANT_TYPES.contains(&t) { Art::Grant } else { Art::Write }
}

/// A write of a type only the module sync writes (`base:Module`, `base:Profile`,
/// `base:Registered`).
fn managed(t: &str) -> BaseError {
    if crate::hosts::OPERATOR_TYPES.contains(&t) {
        return BaseError::conflict("base.managed", "only the operator routes write this type")
            .with("type", t.to_string())
            .hint("hosts and deployments are written through /v1/operator/hosts and /v1/operator/deployments");
    }
    if t == crate::backup::BACKUP_SCOPE {
        return BaseError::conflict("base.managed", "only the operator routes write this type")
            .with("type", t.to_string())
            .hint("the scopes of backup readers are written through /v1/operator/backup-scopes");
    }
    if t == crate::installs::INSTALL || t == crate::installs::REGISTRY_ENTRY {
        return BaseError::conflict("base.managed", "only the kernel and the controller of a host write this type")
            .with("type", t.to_string())
            .hint("installs are made through POST /v1/installs; the catalog through the operator routes");
    }
    if t == crate::credentials::TOKEN || t == crate::credentials::INVITATION {
        return BaseError::conflict("base.managed", "only the kernel writes this type")
            .with("type", t.to_string())
            .hint("tokens, devices and invitations are made and revoked through /v1/tokens, /v1/invitations and the device routes");
    }
    if t == crate::generators::GENERATOR || t == crate::generators::TEMPLATE || t == crate::generators::TEMPLATE_CONTENT {
        return BaseError::conflict("base.managed", "only the kernel writes this type")
            .with("type", t.to_string())
            .hint("generators and their templates are made and changed through /v1/generators, and by module code through the host function generator");
    }
    if t == i3cm_core::catalog::FAILURE_LOG {
        return BaseError::conflict("base.managed", "only the kernel writes this type")
            .with("type", t.to_string())
            .hint("failure logs are written by the kernel when work fails; read them through GET /v1/failures");
    }
    if t == crate::tenant_settings::SETTINGS {
        return BaseError::conflict("base.managed", "only the kernel writes this type")
            .with("type", t.to_string())
            .hint("the settings of the tenant are changed through PUT /v1/tenant/time-zone, PUT /v1/tenant/search-configs and the development switch");
    }
    BaseError::conflict("base.managed", "only the module sync writes this type").with("type", t.to_string())
}

fn assignment_fixed() -> BaseError {
    BaseError::conflict("assignment.fixed", "profile, holder and profileRooms of an assignment never change")
        .hint("end the assignment and create a new one")
}

/// The ends `group` and `member` of a membership: fixed once the membership exists.
fn is_membership_end(reference: &str) -> bool {
    reference == MEMBERSHIP_GROUP || reference == MEMBERSHIP_MEMBER
}

/// `attribute.derived`: the kernel writes the links of a reference derived from seats.
fn derived_error(reference: &str) -> BaseError {
    BaseError::conflict("attribute.derived", "the kernel derives this reference from the holders of seats")
        .with("reference", reference)
        .hint("seat or unseat the holders instead; GET /v1/types/{type} names the seats under derived")
}

fn membership_fixed() -> BaseError {
    BaseError::conflict("membership.fixed", "group and member of a membership never change")
        .hint("delete the membership and create a new one")
}

pub(crate) struct Exec<'a> {
    pub(crate) store: &'a Store,
    pub(crate) tx: &'a Client,
    pub(crate) m: &'a Model,
    pub(crate) ctx: &'a mut Ctx,
    pub(crate) txn: i64,
    pub(crate) local: HashMap<String, Uuid>,
    pub(crate) new_objects: BTreeSet<Uuid>,
    pub(crate) touched: BTreeSet<Uuid>,
    /// Groups whose granting limits this run of operations already checked for the actor: a
    /// change of membership checks each group once, however many members it adds or takes.
    pub(crate) limits_checked: BTreeSet<Uuid>,
    /// Objects at a lookup end of a link made or ended in this order: they get no version, only
    /// their cardinalities are checked on the end state.
    pub(crate) ends: BTreeSet<Uuid>,
    pub(crate) detached: BTreeSet<Uuid>,
    /// Existing objects a type was attached to in this order: with those created and those a
    /// type was detached from, the objects whose `@requires` the end state checks.
    pub(crate) attached: BTreeSet<Uuid>,
    /// Rooms and wholes taken from model objects (`sameRoomsAs`, `sameWholeAs`): errors,
    /// also those of the end state, never name them.
    pub(crate) unnamed: BTreeSet<Uuid>,
    /// What this order found visible for an account ([`check_visible`]).
    pub(crate) seen: Seen,
    /// The read check of the operation [`Exec::apply`] starts with ran already (before the
    /// hooks of module code): it is not asked again.
    pub(crate) pre_checked: bool,
    /// The kernel ends `@weak` links of a deleted object ([`Exec::end_weak_links`]): the objects
    /// it locks for that are no write of the caller's (no park-room check), and a refusal on one
    /// the caller may not read names nothing of it.
    pub(crate) kernel_ends: bool,
    /// The kernel writes folders of its own (the compartments of a new folder): no rights of the
    /// caller asked, no folder rules for callers.
    pub(crate) kernel_folders: bool,
    /// What the kernel's ends of `@weak` links left in this order.
    pub(crate) weak: WeakEnded,
    pub(crate) links: Vec<Uuid>,
    /// Links ended in this order.
    pub(crate) unlinked: Vec<Uuid>,
    /// Largest base64 content (orders of clients; module code keeps the older limit until it
    /// uses handles).
    pub(crate) inline_limit: Option<usize>,
    pub(crate) warnings: Vec<Value>,
    /// Content bytes this order staged: (staging id, sha256), removed after the order ends.
    pub(crate) promote: Vec<(String, String)>,
    /// Existing objects locked by this order (row lock on `object` until commit).
    pub(crate) locked: BTreeSet<Uuid>,
    /// Locked objects whose version (`_version`) this order has raised: placing an object locks it
    /// without a new version.
    pub(crate) bumped: BTreeSet<Uuid>,
    /// What gets frozen at the end of the order.
    pub(crate) to_freeze: Freezing,
    /// Objects whose parts in the full-text index this order changed (searchable attributes or
    /// those of display names, texts, types): their index rows are rewritten at the end.
    pub(crate) searched: BTreeSet<Uuid>,
    /// Placements written by placement rules and by parts following their wholes (`movements`).
    pub(crate) moved: std::sync::atomic::AtomicU64,
    /// Objects made by a clone: their required values and references are checked on the end
    /// state (`value.required`), not when they are created.
    pub(crate) cloned: BTreeSet<Uuid>,
    /// What each clone of the order reports, by the id of the clone.
    pub(crate) clones: BTreeMap<Uuid, Value>,
    /// The original types of objects this order asked placing rights for
    /// ([`Exec::placing_right`]); an entry goes when the order changes the object's types.
    pub(crate) originals: std::sync::Mutex<HashMap<Uuid, BTreeSet<String>>>,
    /// Objects this order created that no part was linked to yet: they have no parts, and
    /// looking for them asks nothing.
    pub(crate) leaves: BTreeSet<Uuid>,
    /// Changes of seating for the `seat` hooks, handed out by the session.
    pub(crate) seat_changes: Vec<SeatChange>,
    /// The order runs lifecycle hooks (`activate`, `upgrade`): only there does a carrier give an
    /// existing room its kind.
    pub(crate) lifecycle: bool,
    /// The seats and their holders of rooms read for derived references, under the room's seat
    /// lock (see [`Exec::lock_seats`]); a room's entry goes when this order changes its seating.
    pub(crate) seat_holders: BTreeMap<Uuid, Vec<(String, Uuid, Vec<Uuid>)>>,
    /// What the session laid out for the operation this run applies before its hooks ran: for a
    /// `create` with `sameWholeAs` the id of the new object and its links to the wholes (see
    /// [`crate::session::Session::reserve_create`]), for a `delete` the parts whose hooks ran
    /// (see [`crate::session::Session::cascade_parts`]).
    pub(crate) reserved: Option<Prepared>,
    /// Rooms whose protection this order lifted: the objects placement rules passed over there
    /// get the rules again after the order's own rules, each in a savepoint of its own.
    pub(crate) released: Vec<Uuid>,
    /// Rooms this order protected (and did not lift again): the end of the order looks again
    /// for open work there (see [`crate::open_work`]).
    pub(crate) protected_new: Vec<Uuid>,
    /// Assignments a carrier of the profile's module created beyond its own rights as a move
    /// (see [`Exec::check_new_grant`]), each with the refusal it gets unless the end of the order
    /// pairs it with an assignment the order ended (see [`Exec::settle_moves`]).
    pub(crate) pending_moves: Vec<PendingMove>,
}

/// What the session laid out for an operation before its hooks ran.
pub(crate) enum Prepared {
    /// A `create` with `sameWholeAs`.
    SameWhole(Reserved),
    /// A `delete` whose parts the hooks of their modules were asked for: every part it took
    /// along then, the modules watching parts, and the parts whose hooks ran with the types of
    /// the modules that ran them (see [`cascade_fires`]). A part that turns up under the delete's
    /// locks and is not among them, or a part whose hooks would now be others, refuses the delete.
    DeleteParts { seen: BTreeSet<Uuid>, watching: BTreeSet<String>, fired: BTreeMap<Uuid, BTreeSet<String>> },
    /// A `link` with `replace` whose ended links the hooks of module code were told: their ids.
    /// Other links at the full ends under the link's locks refuse it (`link.replace_changed`).
    Replace(BTreeSet<Uuid>),
}

/// A part a `delete` takes along that runs the delete hooks of some modules: the part, all its
/// types, and those modules (see [`cascade_fires`]).
#[derive(Debug, Clone)]
pub struct CascadePart {
    pub id: Uuid,
    pub types: Vec<String>,
    pub modules: BTreeSet<String>,
}

/// The modules among `watching` whose `delete` hooks a part with these types runs when it is
/// deleted with its whole, `via` the modules of the part references over which it hangs at the
/// wholes the delete takes along: each module whose type the part carries, unless the part hangs
/// there over references of that module only (its own whole-part structure, whose links the
/// module guards with its own link hooks). A kernel reference (`base`) is foreign to every
/// module, and so is another module's reference, also when the deleted object carries a type
/// of the module.
pub fn cascade_fires<'a>(
    types: impl IntoIterator<Item = &'a String>,
    via: &BTreeSet<&str>,
    watching: &BTreeSet<String>,
) -> BTreeSet<String> {
    types
        .into_iter()
        .map(|t| Model::module_of(t))
        .filter(|m| watching.contains(*m) && (via.is_empty() || via.iter().any(|v| v != m)))
        .map(str::to_string)
        .collect()
}

/// Whether a part reached over references of the modules `via` could run the delete hooks of
/// a module of `watching` at all (before its types are read): some module of `watching` is not
/// the module of every one of these references.
fn cascade_may_fire(via: &BTreeSet<&str>, watching: &BTreeSet<String>) -> bool {
    via.is_empty() || watching.iter().any(|w| via.iter().any(|v| v != w))
}

/// The refusal for an object the caller cannot read that caused `e`: `generic`, which names
/// nothing; a refusal that only asks to repeat the request (`order.retry`, `tenant.busy`,
/// `lock.held`, `value.reserved`) stays that, without its parameters; a fault of the kernel
/// stays as it is.
pub fn generic_refusal(e: BaseError, generic: BaseError) -> BaseError {
    if e.kind == i3cm_core::ErrorKind::Internal {
        return e;
    }
    if crate::transactions::is_transient(&e) {
        let mut e = e;
        e.params.clear();
        return e;
    }
    generic
}

/// The parts whose delete hooks run, each with the types of the modules running them.
pub(crate) fn fired_types(parts: &[CascadePart]) -> BTreeMap<Uuid, BTreeSet<String>> {
    parts.iter().map(|p| (p.id, p.types.iter().filter(|t| p.modules.contains(Model::module_of(t))).cloned().collect())).collect()
}

/// `link.replace_refused`: a link a `link` with `replace` would end cannot be ended, and its
/// other end is an object the caller cannot read (named nowhere).
pub fn replace_refused() -> BaseError {
    BaseError::conflict("link.replace_refused", "a link the replacing link would end cannot be ended")
}

/// `unlink.refused`: a link at the end of an object cannot be ended, and its other end is an
/// object the caller cannot read (named nowhere).
pub fn unlink_refused() -> BaseError {
    BaseError::conflict("unlink.refused", "a link at this end cannot be ended")
}

/// A `create` with `sameWholeAs` laid out before its hooks run: the id of the new object and its
/// links to the model object's wholes (reference, whole), or the error making them would give.
pub(crate) type Reserved = (Uuid, std::result::Result<Vec<(String, Uuid)>, BaseError>);

/// `partOf.kernel_object`: an object of kernel type `t`, whose delete has rules of its own, is
/// not a part of a whole over a module's reference (it would go with the whole without them).
pub(crate) fn kernel_part(t: &str) -> BaseError {
    BaseError::conflict("partOf.kernel_object", "an object of this kernel type is never a part of a whole over a module's reference")
        .with("type", t.to_string())
}

/// What an order freezes at its end, and what that checks then.
#[derive(Default, Clone)]
pub(crate) struct Freezing {
    /// Objects to freeze with their parts: marked by `freeze`, or created with `@autoFreeze`.
    pub(crate) marked: BTreeSet<Uuid>,
    /// Those of them marked by `freeze` (blocks on `freeze` count for their parts).
    pub(crate) explicit: BTreeSet<Uuid>,
    /// The protected rooms as the `freeze` (or the create with `@autoFreeze`) that marked an
    /// object saw them: at the end its parts count as protected only by a room protected then and
    /// at the end, so a run may lift a protection, freeze and protect again, or freeze and lift.
    protected_at: BTreeMap<Uuid, Vec<Uuid>>,
    /// Objects that existed before the order and were attached as parts in it, with their own
    /// placements then: frozen with a whole they need `freeze` on their own types.
    attached: BTreeMap<Uuid, Vec<Vec<Uuid>>>,
}

/// One end of a reference in a rights check: object, where it lies, its types.
type End3<'a> = (Uuid, &'a Places, &'a BTreeMap<String, bool>);

/// The level of a placement through wholes: 0 for one of the object's own, the level of
/// `whole:<reference>:<level>`, 1 for a placement through a whole of an earlier version.
fn origin_level(origin: &str) -> usize {
    if !origin.starts_with("whole") {
        return 0;
    }
    i3cm_core::catalog::whole_level(origin).unwrap_or(1)
}

/// The highest level a placement through wholes counts to (rights reach only the first few).
const MAX_WHOLE_LEVEL: usize = 16;

fn not_found(id: Uuid) -> BaseError {
    BaseError::not_found("object.not_found", "object not found").with("id", id.to_string())
}

/// Objects an order found visible for an account (`(account, object)`): asked once per order,
/// forgotten after every operation that can change what the account sees.
pub(crate) type Seen = BTreeSet<(Uuid, Uuid)>;

/// Can operation `op` change what the caller sees (rights, placements, hiding, deleting)? Then
/// what the order found visible so far is asked again.
fn changes_visibility(m: &Model, op: &Op) -> bool {
    let grant = |t: &str| GRANT_TYPES.iter().any(|g| m.is_a(t, g));
    match op {
        Op::Delete { .. } | Op::Hide { .. } | Op::Unhide { .. } | Op::Place { .. } | Op::Remove { .. } | Op::Move { .. } => true,
        Op::Unlink { .. } => true,
        Op::Link { reference, .. } => {
            let name = m.ref_def(reference).map(|d| d.name.as_str()).unwrap_or(reference.as_str());
            [ASSIGNMENT_HOLDER, MEMBERSHIP_GROUP, MEMBERSHIP_MEMBER, ROOM_PARENT].contains(&name)
        }
        Op::Create { types, .. } => types.keys().any(|t| grant(t)),
        Op::Attach { type_name, .. } | Op::Detach { type_name, .. } => grant(type_name),
        Op::Seat { .. } | Op::Unseat { .. } | Op::Adopt { .. } => true,
        _ => false,
    }
}

/// Forget what the order found visible when operation `op` can change it (see
/// [`changes_visibility`]); `true` when it did. [`Exec::apply`] asks it before and after every
/// operation, also one whose read check ran before the hooks of module code (whose operations
/// may have filled `seen` in between), so no answer kept survives a change of what an account
/// sees.
fn forget_seen(m: &Model, op: &Op, seen: &mut Seen) -> bool {
    let changes = changes_visibility(m, op);
    if changes {
        seen.clear();
    }
    changes
}

/// The existing objects an operation names must be readable for the caller before anything
/// about them is checked or told, and before the `before` hooks of module code see the
/// operation: to a caller who cannot read one (a hidden one included, unless the caller may
/// hide it) it does not exist, `object.not_found` as for an unknown id; a link named by its id
/// shows only to a caller who reads one of its ends (`reference.not_found` otherwise). The
/// rights of the operation and its state errors (`type.already_attached`, `object.frozen`, ...)
/// come after; only the guards for agents a person invited that need nothing but the operation
/// come before ([`check_delegated_op`]). Objects created in this order are the caller's; the
/// kernel reads everything. Groups, memberships and assignments are handled with `grant`: who may
/// grant one of them where it lies sees it. Ends that need no read right stay as they were: the
/// account an assignment is for, the parent of a room (moving a room answers for it as for an
/// unknown room), and the caller's own account or groups. Positive answers are kept in `seen`
/// until an operation that can change them.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn check_visible(
    store: &Store,
    c: &Client,
    ctx: &Ctx,
    local: &HashMap<String, Uuid>,
    new_objects: &BTreeSet<Uuid>,
    seen: &mut Seen,
    op: &Op,
) -> Result<()> {
    if ctx.subject.kernel() {
        return Ok(());
    }
    // what this operation changes may change what the caller sees: nothing kept from before it,
    // and nothing it finds is kept for the operations after it
    let keep = !changes_visibility(&store.model, op);
    if !keep {
        seen.clear();
    }
    let me = ctx.me();
    // a name that is neither a local reference nor a UUID fails in the operation itself
    let resolve = |s: &str| local.get(s).copied().or_else(|| Uuid::parse_str(s).ok());
    let mut must: Vec<Uuid> = vec![];
    // the target of a new link: a deleted one the caller knew answers `object.deleted`
    let mut link_target: Option<Uuid> = None;
    match op {
        Op::Update { id, .. }
        | Op::Attach { id, .. }
        | Op::Detach { id, .. }
        | Op::Delete { id }
        | Op::Freeze { id }
        | Op::Hold { id }
        | Op::Move { id, .. }
        | Op::Place { id, .. }
        | Op::Remove { id, .. }
        | Op::Content { id, .. }
        | Op::SetContent { id, .. }
        | Op::Text { id, .. }
        | Op::SetText { id, .. }
        | Op::Unlink { id, end: Some(_), .. }
        | Op::Clone { id, .. } => must.extend(resolve(id)),
        // the room; a holder the caller cannot read is not seated by it (its own account and
        // groups need no read right, nor, for module code acting as its carrier, the person whose
        // request it serves). A holder takes itself off a seat also at a room it cannot read: the
        // operation answers for an unknown room unless it holds the seat.
        Op::Unseat { holder, .. } if resolve(holder) == Some(me) => {}
        Op::Seat { room, holder, .. } | Op::Unseat { room, holder, .. } => {
            must.extend(resolve(room));
            let asker = ctx.order.as_module.then_some(ctx.order.asker).flatten();
            must.extend(resolve(holder).filter(|h| !ctx.subject.carriers.contains(h) && Some(*h) != asker));
        }
        Op::Adopt { room, group, .. } => {
            must.extend(resolve(room));
            must.extend(resolve(group));
        }
        Op::Link { reference, from, to, .. } => {
            must.extend(resolve(from));
            let name = store.model.ref_def(reference).map(|d| d.name.as_str());
            let free = name == Some(ASSIGNMENT_HOLDER) || name == Some(ROOM_PARENT);
            if let Some(b) = resolve(to)
                && !free
                && !ctx.subject.carriers.contains(&b)
            {
                must.push(b);
                link_target = Some(b);
            }
        }
        Op::Unlink { reference: Some(r), id, end: None, .. } => {
            let (Some(def), Ok(lid)) = (store.model.ref_def(r), Uuid::parse_str(id)) else { return Ok(()) };
            let row = c
                .query_opt(
                    &format!("SELECT a_id, b_id FROM {} WHERE tenant_id=$1 AND id=$2 AND valid_to IS NULL", ref_table(def)),
                    &[&ctx.tenant, &lid],
                )
                .await
                .map_err(db)?;
            if let Some(row) = row {
                let (a, b): (Uuid, Uuid) = (row.get(0), row.get(1));
                let mut found = false;
                for x in [a, b] {
                    if new_objects.contains(&x) || ctx.subject.carriers.contains(&x) || seen_by(store, c, ctx, x).await? {
                        found = true;
                        break;
                    }
                }
                if !found {
                    return Err(BaseError::not_found("reference.not_found", "reference not found").with("id", lid.to_string()));
                }
            }
        }
        _ => {}
    }
    for id in must {
        if new_objects.contains(&id) || seen.contains(&(me, id)) {
            continue;
        }
        if !seen_by(store, c, ctx, id).await? {
            if link_target == Some(id) && referenced::deleted_known(store, c, ctx, id).await? == Some(true) {
                return Err(referenced::object_deleted(id));
            }
            return Err(not_found(id));
        }
        if keep {
            seen.insert((me, id));
        }
    }
    Ok(())
}

/// Does object `id` exist for the caller: readable; or a group, membership or assignment the
/// caller may grant where it lies; or an object of types whose modules are not active in the
/// tenant that the caller may read as if they were (so who reads it may still clean it up). A
/// hidden object only for a caller who may hide it.
pub(crate) async fn seen_by<C: GenericClient>(store: &Store, c: &C, ctx: &Ctx, id: Uuid) -> Result<bool> {
    if store.readable_on(c, ctx, id).await? {
        return Ok(true);
    }
    let Some(places) = Store::live_places(c, ctx.tenant, id).await? else { return Ok(false) };
    let types = types_of(c, ctx.tenant, id, None).await?;
    let mut seen = GRANT_TYPES.iter().any(|g| store.model.set_is_a(types.keys(), g) && ctx.subject.may(Art::Grant, g, &places));
    if !seen && !ctx.inactive.is_empty() {
        for t in store.model.table_types(&types.keys().cloned().collect()) {
            if ctx.inactive.contains(Model::module_of(&t)) && store.may_obj_raw(c, ctx, Art::Read, &t, &places, id).await? {
                seen = true;
                break;
            }
        }
    }
    Ok(seen && store.hidden_seen(c, ctx, id, &places).await?)
}

/// The guards for agents a person invited that need nothing but the operation (no stored
/// object): they come before the read check ([`check_visible`]), the others after it.
pub(crate) fn check_delegated_op(m: &Model, ctx: &Ctx, op: &Op) -> Result<()> {
    let kernel = ctx.subject.kernel();
    let grant_type = |t: &str| GRANT_TYPES.iter().any(|g| m.is_a(t, g));
    let refused = |what: &str| delegated_refusal(ctx, what);
    if !kernel && let Op::Create { types, .. } = op {
        // `origin` and `deactivatedBy` of an agent account are the kernel's to set: a create
        // leaves them empty
        let empty = |v: &Value| v.is_null() || v.as_str() == Some("");
        for (t, v) in types.iter().filter(|(t, _)| m.is_a(t, crate::module_agents::AGENT_ACCOUNT_TYPE)) {
            for attr in AGENT_MANAGED {
                if v.get(attr).is_some_and(|g| !empty(g)) {
                    return Err(managed(t).with("attribute", attr));
                }
            }
        }
    }
    // the names of seat groups and their mark are the kernel's, whether given when a group is
    // created, updated or attached
    if !kernel {
        let given: Vec<(&String, &Map<String, Value>)> = match op {
            Op::Create { types, .. } | Op::Update { types, .. } => types.iter().collect(),
            Op::Attach { type_name, values, .. } => vec![(type_name, values)],
            _ => vec![],
        };
        for (t, v) in given.into_iter().filter(|(t, _)| m.is_a(t, GROUP) || t.as_str() == GROUP) {
            if v.get(i3cm_core::catalog::GROUP_SEAT_ATTR).is_some_and(|x| !x.is_null()) {
                return Err(BaseError::conflict("seat.kernel_only", "only the kernel marks a group as a seat")
                    .with("type", t.clone())
                    .with("attribute", i3cm_core::catalog::GROUP_SEAT_ATTR));
            }
            if v.get("name").and_then(Value::as_str).is_some_and(|n| n.starts_with(i3cm_core::catalog::SEAT_PREFIX)) {
                return Err(BaseError::invalid("group.name_reserved", "group names starting with seat: are reserved for seats")
                    .with("name", v.get("name").cloned().unwrap_or(Value::Null).to_string()));
            }
        }
    }
    match op {
        // an order of an agent a person invited seats and unseats nobody, whatever the room
        Op::Seat { .. } | Op::Unseat { .. } | Op::Adopt { .. } if ctx.delegated.is_some() && !kernel => {
            return Err(refused(GROUP_MEMBERSHIP));
        }
        Op::Create { types, .. } => {
            if let Some(t) = types.keys().find(|t| grant_type(t)).filter(|_| ctx.delegated.is_some()) {
                return Err(refused(t));
            }
            for (t, v) in types.iter().filter(|(t, _)| m.is_a(t, ASSIGNMENT)) {
                if !kernel && v.get("origin").is_some_and(|o| !o.is_null() && o.as_str() != Some("")) {
                    return Err(managed(t).with("attribute", "origin"));
                }
                if !kernel && v.get(grants::MOVED_FROM).is_some_and(|o| !o.is_null()) {
                    return Err(managed(t).with("attribute", grants::MOVED_FROM));
                }
                match v.get("mask") {
                    None | Some(Value::Null) => {}
                    Some(Value::String(mk)) if mk.is_empty() || mk == crate::agents::MASK_READ => {}
                    Some(other) => {
                        return Err(BaseError::invalid("assignment.bad_mask", "the mask of an assignment is \"read\" or nothing")
                            .with("mask", other.to_string()));
                    }
                }
            }
        }
        Op::Attach { type_name, .. } | Op::Detach { type_name, .. } if ctx.delegated.is_some() && grant_type(type_name) => {
            return Err(refused(type_name));
        }
        // ending the parent of a room moves it (see `Exec::check_delegated`)
        Op::Unlink { reference: Some(reference), .. } if ctx.delegated.is_some() && !kernel && reference == ROOM_PARENT => {
            return Err(refused(ROOM));
        }
        // ending a link of an assignment or membership (an unlink by an end comes back here
        // with each link it ends)
        Op::Unlink { reference: Some(reference), .. }
            if ctx.delegated.is_some() && [ASSIGNMENT_HOLDER, MEMBERSHIP_GROUP, MEMBERSHIP_MEMBER].contains(&reference.as_str()) =>
        {
            return Err(refused(reference));
        }
        // the sponsor of an agent is the kernel's to end as well (named by the reference or by
        // one of its ends: `sponsor` on the agent, `sponsored` on the person)
        Op::Unlink { reference, end, .. }
            if !kernel
                && (reference.as_deref() == Some(crate::agents::SPONSOR)
                    || matches!(end.as_deref(), Some("sponsor") | Some("sponsored"))) =>
        {
            return Err(managed("base:AgentAccount").with("reference", crate::agents::SPONSOR));
        }
        Op::Link { reference, .. } => {
            let grants = [ASSIGNMENT_HOLDER, MEMBERSHIP_GROUP, MEMBERSHIP_MEMBER];
            if ctx.delegated.is_some() && grants.contains(&reference.as_str()) {
                return Err(refused(reference));
            }
            if reference == crate::agents::SPONSOR && !kernel {
                return Err(managed("base:AgentAccount").with("reference", reference.clone()));
            }
        }
        _ => {}
    }
    Ok(())
}

/// The refusal of a change to who holds which rights in an order of a delegated account:
/// `rights.denied` for the agent's own request, `grant.reserved` where module code acts for it
/// (on the caller's handle or as a carrier after `impersonate`, also in a hook its write fired,
/// and when it asks `blockers`), whatever rights the carrier holds. `what` names the type or
/// reference.
fn delegated_refusal(ctx: &Ctx, what: &str) -> BaseError {
    match &ctx.delegated {
        Some(d) if d.agent == ctx.me() && ctx.order.module.is_none() => denied(Art::Grant, what).with("reason", "delegated"),
        _ => BaseError::not_found(
            "grant.reserved",
            "an order of an agent a person invited creates or ends no assignment, membership or token, also not through module code",
        )
        .with("type", what.to_string())
        .with("reason", "delegated"),
    }
}

/// Attributes of an agent account only the kernel sets.
const AGENT_MANAGED: [&str; 2] = ["origin", "deactivatedBy"];

/// The answer for a room that does not exist (any more): also for a room the caller cannot read
/// where something about it would be refused.
fn room_unknown(room: Uuid) -> BaseError {
    BaseError::not_found("room.unknown", "the room does not exist (any more)")
        .with("room", room.to_string())
        .hint("choose a room that exists; GET /v1/rooms lists them")
}

/// An error without the ids it must not name (rooms and wholes taken from a model object):
/// parameters that mention one of them are left out.
fn hide_ids<T>(r: Result<T>, hidden: &[Uuid]) -> Result<T> {
    r.map_err(|mut e| {
        if !hidden.is_empty() {
            let ids: Vec<String> = hidden.iter().map(|h| h.to_string()).collect();
            e.params.retain(|_, v| {
                let t = v.to_string();
                !ids.iter().any(|i| t.contains(i.as_str()))
            });
        }
        e
    })
}

/// A part of the same type as its whole below the fourth level.
pub(crate) fn part_too_deep(def: &RefDef) -> BaseError {
    BaseError::conflict("partOf.too_deep", "parts of the same type nest at most four levels below the topmost whole")
        .with("reference", def.name.clone())
        .with("max", i3cm_core::catalog::INHERIT_DEPTH)
}

/// `object.no_freeze`: object `x` (a part of `whole`, when it is not the object frozen) carries
/// type `t`, marked `@noFreeze` itself or through a supertype. A facet or part type so marked is
/// work still to do: the message names it and where it hangs. A part the caller cannot read is
/// not named: then only `whole` and a general description.
fn no_freeze_error(m: &Model, x: Uuid, whole: Option<Uuid>, t: &str, set: &BTreeMap<String, bool>, readable: bool) -> BaseError {
    if let (Some(w), false) = (whole, readable) {
        return BaseError::conflict(
            "object.no_freeze",
            format!("a part of object {w} carries a type marked @noFreeze: the object is not frozen while it hangs there"),
        )
        .with("whole", w.to_string());
    }
    // the type the object carries that is (or derives from) the marked one
    let carried = set.keys().find(|c| m.ancestors(c).iter().any(|d| d.name == t)).map_or(t, String::as_str);
    let facet = m.type_def(carried).is_some_and(|d| !d.requires.types.is_empty() || !d.imprints_on.is_empty());
    let t = carried;
    let at = match whole {
        Some(w) => format!("part {x} of object {w}"),
        None => format!("object {x}"),
    };
    let description = if facet {
        format!("{t} is attached to {at} and is marked @noFreeze: the object is not frozen while it hangs there")
    } else {
        format!("{at} has type {t}, marked @noFreeze: an object with this type cannot be frozen")
    };
    let mut e = BaseError::conflict("object.no_freeze", description).with("id", x.to_string()).with("type", t);
    if let Some(w) = whole {
        e = e.with("whole", w.to_string());
    }
    e
}

fn denied(art: Art, t: &str) -> BaseError {
    BaseError::not_found("rights.denied", "not allowed or not found").with("art", art.as_str()).with("type", t)
}

/// The refusal of a write inside a protected room: `room` is the protecting room (the room itself
/// or one above it), `art` what was refused.
pub(crate) fn protected_error(room: Uuid, art: &str) -> BaseError {
    BaseError::new(i3cm_core::ErrorKind::Forbidden, "room.protected", "the room is protected against writing")
        .with("room", room.to_string())
        .with("art", art)
}

/// A `rights.denied` that a protection caused (`hit`, see
/// [`i3cm_core::rights::Subject::take_protect_hit`]) becomes `room.protected`; any other error
/// stays as it is.
pub(crate) fn protected_refusal(e: BaseError, hit: Option<(Uuid, Art)>) -> BaseError {
    match hit {
        Some((room, art)) if e.error_id == "rights.denied" => {
            let named = e.params.get("art").and_then(Value::as_str).unwrap_or(art.as_str()).to_string();
            let mut out = protected_error(room, &named);
            for (k, v) in e.params.into_iter().filter(|(k, _)| k != "art" && k != "room") {
                out = out.with(&k, v);
            }
            out
        }
        _ => e,
    }
}

impl Store {
    /// Execute an order in one transaction; with a module runtime loaded, its hooks run as well.
    pub async fn execute(&self, ctx: &mut Ctx, order: &Order) -> Result<OrderResult> {
        // what the order brings; a caller (single-object request) may have set it in the context
        if !order.locks.is_empty() {
            ctx.order.locks = order.locks.clone();
            ctx.order.release = order.release;
        }
        for (k, v) in &order.expect {
            let id = Uuid::parse_str(k)
                .map_err(|_| BaseError::invalid("order.bad_expect", "expectVersions names objects by their id").with("id", k.clone()))?;
            ctx.order.expect.insert(id, *v);
        }
        ctx.order.confirm.extend(order.confirm.iter().cloned());
        // a request of an explicit transaction: an error that is not a temporary conflict aborts it
        if let Some(t) = &order.transaction {
            ctx.order.transaction = Some(crate::transactions::parse_id(t)?);
            ctx.order.tx_entered = Default::default();
        }
        let res = match self.order_runner() {
            Some(r) => r.run(self, ctx, order).await,
            None => self.execute_plain(ctx, order).await,
        };
        if let (Err(e), Some(t), false) = (&res, ctx.order.transaction, order.dry_run) {
            self.after_tx_error(ctx, t, e).await;
        }
        res
    }

    /// Execute an order inside an already open session (committed or aborted here), with the
    /// hooks of module code where they are loaded. `ctx.order` is the caller's to fill.
    pub async fn execute_in_session(&self, sess: crate::session::Session, ctx: &mut Ctx, order: &Order) -> Result<OrderResult> {
        match self.order_runner() {
            Some(r) => r.run_in(self, sess, ctx, order).await,
            None => self.execute_plain_in(sess, ctx, order).await,
        }
    }

    /// Execute an order without hooks of module code.
    pub async fn execute_plain(&self, ctx: &mut Ctx, order: &Order) -> Result<OrderResult> {
        if order.ops.is_empty() {
            return Err(BaseError::invalid("order.empty", "order without operations"));
        }
        let sess = self.begin(ctx, &crate::session::Audit::default()).await?;
        self.execute_plain_in(sess, ctx, order).await
    }

    /// Execute an order without hooks of module code inside an open session.
    pub async fn execute_plain_in(&self, mut sess: crate::session::Session, ctx: &mut Ctx, order: &Order) -> Result<OrderResult> {
        if order.ops.is_empty() {
            sess.abort().await;
            return Err(BaseError::invalid("order.empty", "order without operations"));
        }
        for (i, op) in order.ops.iter().enumerate() {
            if let Err(e) = sess.apply(self, ctx, op).await {
                sess.discard_staged(self);
                sess.abort().await;
                return Err(e.with("op_index", i));
            }
        }
        sess.finish(self, ctx, !order.dry_run).await
    }

    /// `GET /v1/objects/{id}/blockers`: the references that stand in the way of deleting the
    /// object, one page of at most `limit` after the anchor `after`, as the caller may see them
    /// (`{blockers, total, more_hidden, next}`). The delete is applied as an order would apply
    /// it (with its rights: the caller needs `delete` on the object, and with its row locks and
    /// refusals) and rolled back; the `delete` hooks of module code do not run. A snapshot, not
    /// a promise.
    pub async fn blockers(&self, ctx: &mut Ctx, id: Uuid, after: Option<&str>, limit: usize) -> Result<Value> {
        let mut sess = self.begin(ctx, &crate::session::Audit::default()).await?;
        // the trial delete is rolled back: open save conflicts of an account do not hide what
        // blocks it (they end with it once the real delete confirms them)
        let added = ctx.order.confirm.insert(crate::save_conflicts::CONFIRM.to_string());
        let applied = sess.apply(self, ctx, &Op::Delete { id: id.to_string() }).await;
        if added {
            ctx.order.confirm.remove(crate::save_conflicts::CONFIRM);
        }
        let res = match applied {
            Ok(_) => sess.blockers_page(self, ctx, after, limit).await,
            Err(e) => Err(e),
        };
        sess.discard_staged(self);
        sess.abort().await;
        res
    }
}

impl Exec<'_> {
    fn tenant(&self) -> Uuid {
        self.ctx.tenant
    }

    /// Types of modules not active in the tenant do not exist for it.
    fn active(&self, t: &str) -> Result<()> {
        if self.ctx.inactive.contains(Model::module_of(t)) {
            return Err(BaseError::not_found("module.inactive", "the module of this type is not active in the tenant").with("type", t));
        }
        Ok(())
    }

    fn resolve(&self, s: &str) -> Result<Uuid> {
        if let Some(id) = self.local.get(s) {
            return Ok(*id);
        }
        Uuid::parse_str(s).map_err(|_| BaseError::invalid("order.unknown_ref", "neither a UUID nor a local reference").with("id", s))
    }

    /// The right `art` on type part `t` of an object carrying `types`, lying at `places`: the
    /// name of a structure follows its room or folder part, rights on a folder type cover the
    /// folder part ([`Model::rights_types`]). A refusal names the type a right would have to
    /// name: the folder type of a folder of one (else `base:Folder`), `base:Room` at a room.
    fn check_part<'b>(&self, art: Art, t: &str, types: impl IntoIterator<Item = &'b String>, places: &Places) -> Result<()> {
        let cands = self.m.rights_types(t, types);
        if self.kernel_folders || self.ctx.subject.may_part(art, &cands, places) {
            Ok(())
        } else if t == i3cm_core::catalog::STRUCTURE || t == i3cm_core::catalog::FOLDER {
            Err(denied(art, cands.last().map(String::as_str).unwrap_or(t)))
        } else {
            Err(denied(art, t))
        }
    }

    /// A delete, freeze or hide (`art`) of a whole takes no part along out of a protected area:
    /// a part that lies in a protected room (or below one) by a placement of its own or of a
    /// placement rule, not only through a whole, and has no placement of its own outside a
    /// protection (a rule's placement there does not lift it) is refused (`room.protected`, the
    /// room its `protectedBy` names, named where the caller reads it).
    async fn part_not_protected(&self, x: Uuid, art: Art) -> Result<()> {
        // no protection binds the kernel or a tenant without protected rooms (as
        // `Store::object_protection` asks it, as for writing: `hide` is free under protection
        // for seeing hidden objects)
        let s = &self.ctx.subject;
        if s.protected.is_empty() || s.account.is_nil() {
            return Ok(());
        }
        // write-protected (the room named as `protectedBy` names it) ...
        let Some(st) = crate::read::state_of(self.tx, self.tenant(), x, None).await? else { return Ok(()) };
        let Some(room) = crate::protect::protected_by(&s.protected, x, &st) else { return Ok(()) };
        // ... and lying in a protected area by more than its whole
        let beyond_whole = st.places.iter().enumerate().any(|(i, path)| {
            self.ctx.subject.on_protected(path) && st.origins.get(i).is_some_and(|os| os.iter().any(|o| !o.starts_with("whole:")))
        });
        if !beyond_whole {
            return Ok(());
        }
        let mut e = protected_error(room, art.as_str());
        if !self.store.readable_on(self.tx, self.ctx, room).await? {
            e.params.remove("room");
        }
        Err(e)
    }

    /// A write-protected object (a protected room itself, or an object none of whose own
    /// placements lies outside a protection, see [`Store::object_protection`]) is changed by
    /// nobody but the kernel: `room.protected` for `art` on object `id`, naming the room its
    /// `protectedBy` names. For the checks that look at paths or types only.
    async fn not_protected(&self, art: Art, id: Uuid) -> Result<()> {
        if self.kernel_folders {
            return Ok(());
        }
        let room = match self.store.protected_itself(self.ctx, art, id) {
            Some(r) => Some(r),
            None => self.store.object_protection(self.tx, self.ctx, art, id).await?,
        };
        match room {
            Some(room) => Err(protected_error(room, art.as_str())),
            None => Ok(()),
        }
    }

    /// A protected room itself is changed by nobody but the kernel: `room.protected` for `art` on
    /// object `id` when it is one (a check on its path alone does not see it).
    fn not_protected_itself(&self, art: Art, id: Uuid) -> Result<()> {
        match self.store.protected_itself(self.ctx, art, id) {
            Some(room) if !self.kernel_folders => Err(protected_error(room, art.as_str())),
            _ => Ok(()),
        }
    }

    /// Like `check_part`, for an existing object (rights inherited from a whole count too).
    async fn allowed_on(&self, art: Art, t: &str, places: &Places, id: Uuid) -> Result<bool> {
        self.store.may_obj(self.tx, self.ctx, art, t, places, id).await
    }

    /// Rights to put object `x` into a room with ancestors `path` (`Art::Place`) or take it out
    /// of one (`Art::Remove`): the art in that room on `*` or on one original type of the object
    /// the caller may read, as [`Store::placing_right`] decides it (types attached later, facets
    /// and parts go along); a block on any type of the object, implied ones and supertypes
    /// included, stops it. An object created in this order is placed with create in the room as
    /// well.
    async fn check_placing(&self, x: Uuid, art: Art, path: &[Uuid]) -> Result<()> {
        let places = one(path);
        let types = self.check_placing_blocks(x, art, &places).await?;
        let new = self.new_objects.contains(&x);
        let fresh = if new { crate::drones::Fresh::Own } else { crate::drones::Fresh::No };
        if let Some(t) = self.placing_right(self.ctx, art, x, &places, &types, fresh).await? {
            return Err(denied(art, &t));
        }
        // a write-protected object gets no placement of its own outside the protection (which
        // would lift it): placing it anywhere is refused like writing it
        if art == Art::Place && !new {
            self.not_protected(art, x).await?;
        }
        Ok(())
    }

    /// The blocks of [`Self::check_placing`] alone: a block of `art` at `places` (a room with its
    /// ancestors) on any type of object `x`, implied ones and supertypes included, refuses
    /// (`rights.denied`). Answers the object's types.
    async fn check_placing_blocks(&self, x: Uuid, art: Art, places: &Places) -> Result<BTreeMap<String, bool>> {
        let types = types_of(self.tx, self.tenant(), x, None).await?;
        if let Some(t) = types
            .keys()
            .flat_map(|t| self.m.ancestors(t).into_iter().map(|d| d.name.clone()).chain(std::iter::once(t.clone())))
            .find(|t| matches!(self.ctx.subject.decide(art, t, places), i3cm_core::rights::Decision::Blocked { .. }))
        {
            return Err(denied(art, &t));
        }
        Ok(types)
    }

    /// [`Store::placing_right`] for `ctx` (the caller, or a rule's carrier) on object `x` with
    /// the types `types`, as this order read them: the original types of an object from before
    /// the order are read once per order and object (until the order changes its types).
    pub(crate) async fn placing_right(
        &self,
        ctx: &Ctx,
        art: Art,
        x: Uuid,
        at: &Places,
        types: &BTreeMap<String, bool>,
        fresh: crate::drones::Fresh,
    ) -> Result<Option<String>> {
        let scope = ctx.subject.check_scope(art);
        let r = self.placing_right_in(ctx, art, x, at, types, fresh).await?;
        if let Some(s) = scope {
            s.done(r.is_none());
        }
        Ok(r)
    }

    async fn placing_right_in(
        &self,
        ctx: &Ctx,
        art: Art,
        x: Uuid,
        at: &Places,
        types: &BTreeMap<String, bool>,
        fresh: crate::drones::Fresh,
    ) -> Result<Option<String>> {
        if ctx.subject.may(art, ANY, at) {
            return Ok(None);
        }
        let original = match fresh {
            crate::drones::Fresh::No => Some(self.original_types(x).await?),
            _ => None,
        };
        let obj = crate::drones::Placing { types, places: None, original: original.as_ref(), fresh };
        self.store.placing_right(self.tx, ctx, art, x, at, obj).await
    }

    /// The original types of object `x` ([`Store::original_types`]), read once per order.
    async fn original_types(&self, x: Uuid) -> Result<BTreeSet<String>> {
        if let Some(o) = self.originals.lock().unwrap_or_else(|e| e.into_inner()).get(&x) {
            return Ok(o.clone());
        }
        let o = Store::original_types(self.tx, self.tenant(), x).await?;
        self.originals.lock().unwrap_or_else(|e| e.into_inner()).insert(x, o.clone());
        Ok(o)
    }

    /// The current placements of `id`: (room, origin).
    async fn placements(&self, id: Uuid) -> Result<Vec<(Uuid, String)>> {
        Ok(self
            .tx
            .query(
                "SELECT room_id, origin FROM object_room WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL ORDER BY room_id, origin",
                &[&self.tenant(), &id],
            )
            .await
            .map_err(db)?
            .iter()
            .map(|r| (r.get(0), r.get(1)))
            .collect())
    }

    /// One change row per object and kind and order (the shipper finds placements this way).
    async fn note_change(&self, id: Uuid, kind: i16) -> Result<()> {
        self.tx
            .execute(
                "INSERT INTO object_change (tenant_id, object_id, txn, kind) VALUES ($1,$2,$3,$4) ON CONFLICT DO NOTHING",
                &[&self.tenant(), &id, &self.txn, &kind],
            )
            .await
            .map_err(db)?;
        Ok(())
    }

    /// Put `id` into `room` with `origin` (nothing if it lies there with that origin already).
    async fn add_placement(&self, id: Uuid, room: Uuid, origin: &str) -> Result<bool> {
        let n = self
            .tx
            .execute(
                "INSERT INTO object_room (tenant_id, object_id, room_id, origin, valid_from) VALUES ($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING",
                &[&self.tenant(), &id, &room, &origin, &self.txn],
            )
            .await
            .map_err(db)?;
        if n > 0 {
            self.note_change(id, 1).await?;
            if !origin.is_empty() {
                self.moved.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        }
        Ok(n > 0)
    }

    /// Take `id` out of `room` for `origin` (a placement made in this order goes without trace).
    async fn close_placement(&self, id: Uuid, room: Uuid, origin: &str) -> Result<bool> {
        let t = self.tenant();
        let gone = self
            .tx
            .execute("DELETE FROM object_room WHERE tenant_id=$1 AND object_id=$2 AND room_id=$3 AND origin=$4 AND valid_from=$5 AND valid_to IS NULL", &[&t, &id, &room, &origin, &self.txn])
            .await
            .map_err(db)?;
        let closed = self
            .tx
            .execute(
                "UPDATE object_room SET valid_to=$5 WHERE tenant_id=$1 AND object_id=$2 AND room_id=$3 AND origin=$4 AND valid_to IS NULL",
                &[&t, &id, &room, &origin, &self.txn],
            )
            .await
            .map_err(db)?;
        if gone + closed > 0 {
            self.note_change(id, 1).await?;
            if !origin.is_empty() {
                self.moved.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        }
        Ok(gone + closed > 0)
    }

    /// Parts lie where their whole lies: per part of `start` (transitively), the placements it
    /// has through its wholes follow the rooms of the wholes, with origin
    /// `whole:<reference>:<level>` (level 1: the whole lies there on its own; one more per whole
    /// in between, the lowest level counts). A part left without any placement refuses the order
    /// (`object.last_room`).
    async fn sync_whole(&mut self, start: Uuid) -> Result<usize> {
        let tenant = self.tenant();
        let mut moved = 0;
        let mut todo = vec![start];
        let mut seen = BTreeSet::new();
        // every part, however many (a large tree of folders included): none is left where its
        // whole no longer lies
        while let Some(x) = todo.pop() {
            if !seen.insert(x) {
                continue;
            }
            // per room and part reference: the lowest level over the live wholes of x
            let mut level: BTreeMap<(Uuid, &str), usize> = BTreeMap::new();
            // the live wholes of x over every part reference in one statement
            let refs = crate::parts::part_refs(self.m);
            let wholes = crate::parts::links(self.tx, self.m, tenant, By::Part, &[x], Other::Live, Valid::Current).await?;
            // a room lies in its parent only: the parent folder of a coincident structure (which
            // the kernel keeps equal to the room's parent) places it nowhere else
            let is_room =
                wholes.iter().any(|l| refs[l.r].name == FOLDER_PARENT) && types_of(self.tx, tenant, x, None).await?.contains_key(ROOM);
            for l in wholes {
                let r = refs[l.r];
                if is_room && r.name == FOLDER_PARENT {
                    continue;
                }
                for (room, origin) in self.placements(l.whole).await? {
                    // capped: a cycle of parts must not count up for ever
                    let lv = (origin_level(&origin) + 1).min(MAX_WHOLE_LEVEL);
                    let e = level.entry((room, r.name.as_str())).or_insert(lv);
                    *e = (*e).min(lv);
                }
            }
            let want: BTreeSet<(Uuid, String)> =
                level.into_iter().map(|((room, r), l)| (room, i3cm_core::catalog::whole_origin(r, l))).collect();
            let had: BTreeSet<(Uuid, String)> = self.placements(x).await?.into_iter().filter(|(_, o)| o.starts_with("whole")).collect();
            for (r, o) in want.difference(&had) {
                if self.add_placement(x, *r, o).await? {
                    moved += 1;
                }
            }
            for (r, o) in had.difference(&want) {
                if self.close_placement(x, *r, o).await? {
                    moved += 1;
                }
            }
            if !had.is_empty() || !want.is_empty() {
                if self.placements(x).await?.is_empty() {
                    return Err(BaseError::conflict("object.last_room", "the object would lie in no room")
                        .with("id", x.to_string())
                        .hint("place the part in a room of its own first"));
                }
                self.touched.insert(x);
            }
            todo.extend(self.parts_of(x).await?);
        }
        Ok(moved)
    }

    /// The ancestors of a new room `id` under `parent` (its own row first).
    async fn anc_insert(&self, id: Uuid, parent: Uuid) -> Result<()> {
        let t = self.tenant();
        self.tx
            .execute("INSERT INTO room_anc (tenant_id, room_id, anc_id, depth) VALUES ($1,$2,$2,0) ON CONFLICT DO NOTHING", &[&t, &id])
            .await
            .map_err(db)?;
        self.tx
            .execute("INSERT INTO room_anc (tenant_id, room_id, anc_id, depth) SELECT $1, $2, anc_id, depth + 1 FROM room_anc WHERE tenant_id=$1 AND room_id=$3 ON CONFLICT DO NOTHING", &[&t, &id, &parent])
            .await
            .map_err(db)?;
        Ok(())
    }

    /// Hang room `id` (with its subtree) under `parent`: its placement, its parent link (kept as
    /// the reference `base:Room.parent`) and the ancestors of the subtree.
    async fn reparent(&mut self, id: Uuid, parent: Uuid) -> Result<()> {
        let t = self.tenant();
        let before = self.placements(id).await?;
        for (r, o) in &before {
            if *r != parent {
                self.close_placement(id, *r, o).await?;
            }
        }
        self.add_placement(id, parent, "").await?;
        // the subtree loses the ancestors above `id` and gains those of `parent`
        self.tx
            .execute(
                "DELETE FROM room_anc r USING room_anc s WHERE s.tenant_id=$1 AND s.anc_id=$2 AND r.tenant_id=$1 AND r.room_id=s.room_id \
                 AND r.anc_id IN (SELECT anc_id FROM room_anc WHERE tenant_id=$1 AND room_id=$2 AND anc_id<>$2)",
                &[&t, &id],
            )
            .await
            .map_err(db)?;
        self.tx
            .execute(
                "INSERT INTO room_anc (tenant_id, room_id, anc_id, depth) SELECT $1, s.room_id, p.anc_id, s.depth + p.depth + 1 FROM room_anc s, room_anc p \
                 WHERE s.tenant_id=$1 AND s.anc_id=$2 AND p.tenant_id=$1 AND p.room_id=$3 ON CONFLICT DO NOTHING",
                &[&t, &id, &parent],
            )
            .await
            .map_err(db)?;
        self.set_parent_link(id, parent).await?;
        self.touched.insert(id);
        // a coincident structure: its parent folder follows
        self.sync_coincident_parent(id).await
    }

    /// The id of the current parent link from room `id` to `parent`.
    async fn parent_link_id(&self, id: Uuid, parent: Uuid) -> Result<Option<Uuid>> {
        let Some(def) = self.m.ref_def(ROOM_PARENT) else { return Ok(None) };
        Ok(self
            .tx
            .query_opt(
                &format!("SELECT id FROM {} WHERE tenant_id=$1 AND a_id=$2 AND b_id=$3 AND valid_to IS NULL", ref_table(def)),
                &[&self.tenant(), &id, &parent],
            )
            .await
            .map_err(db)?
            .map(|r| r.get(0)))
    }

    /// The reference `base:Room.parent` of room `id` names `parent` (and nothing else).
    async fn set_parent_link(&mut self, id: Uuid, parent: Uuid) -> Result<Option<Uuid>> {
        let Some(def) = self.m.ref_def(ROOM_PARENT) else { return Ok(None) };
        let tb = ref_table(def);
        let t = self.tenant();
        if self
            .tx
            .query_opt(&format!("SELECT 1 FROM {tb} WHERE tenant_id=$1 AND a_id=$2 AND b_id=$3 AND valid_to IS NULL"), &[&t, &id, &parent])
            .await
            .map_err(db)?
            .is_some()
        {
            return Ok(None);
        }
        self.tx
            .execute(
                &format!("DELETE FROM {tb} WHERE tenant_id=$1 AND a_id=$2 AND valid_from=$3 AND valid_to IS NULL"),
                &[&t, &id, &self.txn],
            )
            .await
            .map_err(db)?;
        self.tx
            .execute(&format!("UPDATE {tb} SET valid_to=$3 WHERE tenant_id=$1 AND a_id=$2 AND valid_to IS NULL"), &[&t, &id, &self.txn])
            .await
            .map_err(db)?;
        let rid = Uuid::new_v4();
        self.tx
            .execute(
                &format!("INSERT INTO {tb} (tenant_id, id, a_id, b_id, valid_from) VALUES ($1,$2,$3,$4,$5)"),
                &[&t, &rid, &id, &parent, &self.txn],
            )
            .await
            .map_err(db)?;
        Ok(Some(rid))
    }

    /// Attributes unique per room (`@uniqueIn("room")`): no other current object of the type
    /// in the same room has the value. Checks of the same (type, attribute, room, value) wait for
    /// each other, so two orders cannot both pass.
    async fn check_unique_in_room(&self) -> Result<()> {
        let tenant = self.tenant();
        // first everything to check; then one lock per (type, attribute, room) in key order, so
        // orders checking several objects never wait for each other crosswise, and values that
        // are equal in SQL but differ in text (1.0 and 1.00) meet at the same lock
        let mut checks = unique_checks(self.m, self.tx, tenant, &self.touched).await?;
        checks.sort_by(|x, y| x.key.cmp(&y.key).then(x.id.cmp(&y.id)));
        let mut held = BTreeSet::new();
        for u in &checks {
            if held.insert(u.key.clone()) {
                self.tx.execute("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))", &[&u.key]).await.map_err(db)?;
            }
        }
        for u in &checks {
            if let Some((o, deleted)) = unique_other(self.m, self.tx, tenant, u).await? {
                if deleted {
                    return Err(held_by_deleted(u.carrier.as_deref().unwrap_or(&u.t), &u.attr, u.id));
                }
                let mut e = BaseError::conflict("integrity.not_unique", "another object in this room has the value")
                    .with("type", u.carrier.clone().unwrap_or_else(|| u.t.clone()))
                    .with("attribute", u.attr.clone())
                    .with("id", u.id.to_string())
                    .hint("choose another value, or use the existing object");
                // the existing object is named only to who may read it
                if self.store.readable_on(self.tx, self.ctx, o).await? {
                    e = e.with("existing", o.to_string());
                }
                return Err(e);
            }
        }
        Ok(())
    }

    /// `@unique` values declared `@identifying`: a deleted object (not yet removed for good) still
    /// holds its value, so a live object written in this order with the same value refuses the
    /// order with `value.not_unique` (`deleted`). The index of the value counts only live objects;
    /// a delete committed while this order waited on the index is seen here, as each statement
    /// reads what is committed.
    async fn check_identifying(&self) -> Result<()> {
        let tenant = self.tenant();
        // states and types of all of them in two statements
        let ids: Vec<Uuid> = self.touched.iter().copied().collect();
        let states = crate::read::states_of(self.tx, tenant, &ids).await?;
        let mut types = crate::read::types_of_many(self.tx, tenant, &ids).await?;
        for id in &self.touched {
            let Some(st) = states.get(id) else { continue };
            if st.deleted.is_some() {
                continue;
            }
            let set: BTreeSet<String> = types.remove(id).unwrap_or_default().into_keys().collect();
            for t in self.m.table_types(&set) {
                let def = self.m.require_type(&t)?;
                let tb = type_table(def);
                for a in def.attributes.iter().filter(|a| a.unique && a.identifying && !a.list) {
                    let c = col(&a.name);
                    let held = self
                        .tx
                        .query_opt(
                            &format!(
                                "SELECT 1 FROM {tb} x WHERE x.tenant_id=$1 AND x.valid_to IS NULL AND x.deleted_at IS NOT NULL AND x.object_id<>$2 \
                                 AND EXISTS (SELECT 1 FROM object_state s WHERE s.tenant_id=x.tenant_id AND s.object_id=x.object_id AND s.valid_to IS NULL AND s.deleted_at = x.deleted_at) \
                                 AND x.{c} = (SELECT y.{c} FROM {tb} y WHERE y.tenant_id=$1 AND y.object_id=$2 AND y.valid_to IS NULL AND y.deleted_at IS NULL) LIMIT 1"
                            ),
                            &[&tenant, id],
                        )
                        .await
                        .map_err(db)?
                        .is_some();
                    if held {
                        return Err(held_by_deleted(&t, &a.name, *id));
                    }
                }
            }
        }
        Ok(())
    }

    /// An object is a part of at most one whole: at the end of the order, every live object that
    /// this order linked to a whole (over any `@partOf` reference) has at most one live whole
    /// (`object.second_whole`); the same whole over two part references counts once. Only the end
    /// state counts, so moving a part from one whole to another in one order passes; a link to a
    /// deleted whole does not count. At the end of an explicit transaction the links its earlier
    /// requests made (pending in it, current now) count as made by the order. Objects that already
    /// had several wholes before this rule are left alone unless the order links them, then they
    /// are refused even when the link leads to a whole they have. One statement, and none for an
    /// order that made no link (outside the end of a transaction).
    async fn check_single_whole(&self) -> Result<()> {
        let tx = self.ctx.order.transaction.filter(|_| self.ctx.order.tx_end);
        if self.links.is_empty() && tx.is_none() {
            return Ok(());
        }
        let Some(sql) = second_whole_sql(self.m, tx.is_some()) else { return Ok(()) };
        let tenant = self.tenant();
        let rows = match &tx {
            Some(t) => self.tx.query(&sql, &[&tenant, &self.links, t]).await,
            None => self.tx.query(&sql, &[&tenant, &self.links]).await,
        }
        .map_err(db)?;
        let refs = crate::parts::part_refs(self.m);
        // per part: its wholes, each with the part references over which it hangs
        let mut wholes: BTreeMap<Uuid, BTreeMap<Uuid, BTreeSet<&str>>> = BTreeMap::new();
        for r in &rows {
            let k: i32 = r.get(0);
            wholes.entry(r.get(1)).or_default().entry(r.get(2)).or_default().insert(refs[k as usize].name.as_str());
        }
        match wholes.into_iter().find(|(_, w)| w.len() > 1) {
            Some((id, w)) => {
                // the object is named only when the caller may read it; a whole counts, and the
                // references to it are named, only when the caller may read that whole
                let named = !self.unnamed.contains(&id) && (self.new_objects.contains(&id) || self.readable(id).await?);
                let (mut seen, mut via) = (0, BTreeSet::new());
                for (x, names) in w {
                    if self.readable(x).await? {
                        seen += 1;
                        via.extend(names);
                    }
                }
                let via: Vec<&str> = via.into_iter().collect();
                Err(second_whole(named.then_some(id), &via, seen))
            }
            None => Ok(()),
        }
    }

    /// Whether the caller may read live object `id` now, as the order leaves it.
    async fn readable(&self, id: Uuid) -> Result<bool> {
        self.store.readable_on(self.tx, self.ctx, id).await
    }

    /// Lock existing objects this operation changes, in id order, before anything about them is
    /// checked: the row lock on `object` holds until commit, so writers of other objects never
    /// wait. A newer order that already changed an object (its version is above this order's
    /// number) makes this one repeat (`order.retry`), so a version is never closed by an older
    /// order. Objects under a lock of someone else refuse the order (`lock.held`), and an
    /// expected version that differs refuses it with `version.changed`.
    pub(crate) async fn lock(&mut self, ids: &[Uuid]) -> Result<()> {
        self.lock_as(ids, true).await
    }

    /// Like `lock`, without a new version of the objects: placing and taking out (DEC: a
    /// placement changes no data).
    pub(crate) async fn lock_placing(&mut self, ids: &[Uuid]) -> Result<()> {
        self.lock_as(ids, false).await
    }

    /// Like `lock`, without versioning the wholes above them: freezing, and writing a derived
    /// text, are no change of a whole.
    pub(crate) async fn lock_freezing(&mut self, ids: &[Uuid]) -> Result<()> {
        Box::pin(self.lock_now(ids, true, &BTreeSet::new(), None)).await.map(|_| ())
    }

    async fn lock_as(&mut self, ids: &[Uuid], bump: bool) -> Result<()> {
        // a part versions its wholes, over all levels, once per order each: the wholes of what
        // gets a new version now are found first and locked in the same sorted batch (no order
        // locks a part and then waits for a whole that another order holds while it waits for
        // the part)
        let fresh: Vec<Uuid> = if bump && self.m.catalog.references.iter().any(|r| r.part_of) {
            ids.iter().copied().filter(|i| !self.bumped.contains(i) && !self.new_objects.contains(i)).collect()
        } else {
            vec![]
        };
        if fresh.is_empty() {
            // boxed: the future of `lock` is part of every operation's (debug builds run tight
            // on stack)
            return Box::pin(self.lock_now(ids, bump, &BTreeSet::new(), None)).await.map(|_| ());
        }
        let mut done: BTreeSet<Uuid> = BTreeSet::new();
        let mut parts: Vec<Uuid> = ids.to_vec();
        loop {
            let wholes = self.wholes_above(&fresh).await?;
            let todo: BTreeSet<Uuid> =
                wholes.difference(&done).copied().filter(|w| !self.bumped.contains(w) && !self.new_objects.contains(w)).collect();
            if todo.is_empty() && parts.is_empty() {
                return Ok(());
            }
            let mut all = parts.clone();
            all.extend(todo.iter().copied());
            let only: BTreeSet<Uuid> = todo.iter().copied().filter(|w| !ids.contains(w)).collect();
            Box::pin(self.lock_now(&all, true, &only, fresh.first().copied())).await?;
            done.extend(todo);
            // the parts are locked; a whole linked meanwhile is locked in the next round
            parts.clear();
        }
    }

    /// The live, not frozen wholes of `ids` over all levels (`partOf.too_many_wholes` beyond
    /// 10 000).
    async fn wholes_above(&self, ids: &[Uuid]) -> Result<BTreeSet<Uuid>> {
        Ok(self.store.wholes_deep(self.tx, self.tenant(), ids).await?.into_iter().collect())
    }

    /// Lock `ids` (see `lock`); with `bump` they get a new version. Answers the objects that got
    /// their new version in this call. `wholes`: objects locked only because a part of them
    /// changes (`part` names one such part): a newer version of theirs never makes the order
    /// repeat (they take this order's version), and the park rights are not checked on them; a
    /// lock of someone else on one still refuses the order.
    async fn lock_now(&mut self, ids: &[Uuid], bump: bool, wholes: &BTreeSet<Uuid>, part: Option<Uuid>) -> Result<Vec<Uuid>> {
        let mut versioned = vec![];
        // a holder the kernel locked to end a weak link: a write of the caller's on it passes the
        // park-room check now, as on any other object
        if !self.ctx.subject.kernel() && !self.kernel_ends && !self.weak.locked.is_empty() {
            let again: Vec<Uuid> = ids.iter().copied().filter(|i| self.weak.locked.contains(i) && !wholes.contains(i)).collect();
            if !again.is_empty() {
                Box::pin(async {
                    let parks = self.parks_of_objects(&again).await?;
                    self.check_park_write(&parks).await
                })
                .await?;
                self.weak.locked.retain(|i| !again.contains(i));
            }
        }
        // locked earlier without a new version: the version follows now
        if bump {
            let late: Vec<Uuid> = ids
                .iter()
                .copied()
                .filter(|i| self.locked.contains(i) && !self.bumped.contains(i))
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            if !late.is_empty() {
                self.bump(&late).await?;
                versioned.extend(late);
            }
        }
        let mut want: Vec<Uuid> = ids.iter().copied().filter(|i| !self.new_objects.contains(i) && !self.locked.contains(i)).collect();
        want.sort();
        want.dedup();
        if want.is_empty() {
            return Ok(versioned);
        }
        let tenant = self.tenant();
        let rows = self
            .tx
            .query(
                "SELECT id, coalesce(last_txn, created_txn) FROM object WHERE tenant_id=$1 AND id = ANY($2) ORDER BY id FOR UPDATE",
                &[&tenant, &want],
            )
            .await
            .map_err(db)?;
        self.refresh_hides().await?;
        if rows.len() < want.len() {
            let found: BTreeSet<Uuid> = rows.iter().map(|r| r.get(0)).collect();
            let missing = want.iter().find(|i| !found.contains(i)).copied().unwrap_or_default();
            return Err(BaseError::not_found("object.not_found", "object not found").with("id", missing.to_string()));
        }
        // a later order committed one of the objects while this one waited: if this order has not
        // written anything yet, it simply takes a newer number and goes on
        let newest = rows.iter().map(|r| r.get::<_, i64>(1)).max().unwrap_or(0);
        if newest > self.txn && self.locked.is_empty() && self.touched.is_empty() && self.new_objects.is_empty() && self.links.is_empty() {
            let old = self.txn;
            let new: i64 = self.tx.query_one("SELECT nextval('txn_seq')", &[]).await.map_err(db)?.get(0);
            self.tx.execute("UPDATE txn SET id=$3 WHERE tenant_id=$1 AND id=$2", &[&tenant, &old, &new]).await.map_err(db)?;
            self.tx.execute("UPDATE txn_audit SET txn=$3 WHERE tenant_id=$1 AND txn=$2", &[&tenant, &old, &new]).await.map_err(db)?;
            self.txn = new;
        }
        let mut changed = vec![];
        for r in &rows {
            let (id, version): (Uuid, i64) = (r.get(0), r.get(1));
            if version > self.txn && !wholes.contains(&id) {
                let e = BaseError::conflict("order.retry", "a later order changed this object first");
                // the holder of a weak link the kernel ends: named only to who may read it
                let e = if self.kernel_ends && !Box::pin(self.store.readable_on(self.tx, self.ctx, id)).await? {
                    e
                } else {
                    e.with("id", id.to_string())
                };
                return Err(e.hint("repeat the order (with the same Idempotency-Key)"));
            }
            // in an explicit transaction the expected versions are checked at its end
            if let Some(&expected) = self.ctx.order.expect.get(&id)
                && self.ctx.order.transaction.is_none()
                && expected != version
            {
                changed.push((id, expected, version));
            }
        }
        if let Some(&(id, expected, version)) = changed.first() {
            // only a caller who may read the objects learns about their versions; who may, gets
            // the current state of each to decide on
            let mut objects = vec![];
            for (oid, exp, cur) in &changed {
                if !self.store.readable_on(self.tx, self.ctx, *oid).await? {
                    return Err(BaseError::not_found("rights.denied", "not allowed or not found"));
                }
                let view = self.store.view(self.tx, self.ctx, *oid, None, "en").await?;
                objects.push(serde_json::json!({"id": oid, "expected": exp, "current": cur, "object": view}));
            }
            return Err(BaseError::conflict("version.changed", "the object was changed since it was read")
                .with("id", id.to_string())
                .with("expected", expected.to_string())
                .with("current", version.to_string())
                .with("objects", Value::Array(objects)));
        }
        if !self.ctx.subject.kernel() && !self.kernel_ends {
            let own: Vec<Uuid> = want.iter().copied().filter(|i| !wholes.contains(i)).collect();
            let parks = self.parks_of_objects(&own).await?;
            self.check_park_write(&parks).await?;
        }
        // a lock on a whole covers its parts (rows with `part`): the whole is named first, so the
        // answer is the same every time
        let whole_ids: Vec<Uuid> = wholes.iter().copied().collect();
        if let Some(r) = self
            .tx
            .query_opt(
                "SELECT id, object_id, holder, to_char(expires_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"'), mode FROM lease \
                 WHERE tenant_id=$1 AND object_id = ANY($2) AND expires_at > now() AND scope = 'all' AND mode <> 'delete' AND NOT (id = ANY($3) AND id NOT LIKE 'tx\\_%' AND holder = $4 AND mode = 'write') AND id <> $5 \
                 ORDER BY object_id = ANY($6) DESC, object_id, id LIMIT 1",
                &[&tenant, &want, &self.ctx.order.locks, &self.ctx.order.holder.unwrap_or(self.ctx.me()), &self.ctx.order.tx_lease(), &whole_ids],
            )
            .await
            .map_err(db)?
        {
            let (oid, holder, until, mode): (Uuid, Uuid, String, String) = (r.get(1), r.get(2), r.get(3), r.get(4));
            // a whole of a changed part: named, with its lock, only to who may read it
            if wholes.contains(&oid) {
                let mut e = BaseError::conflict("lock.held", "a whole of this part is locked by someone else");
                if let Some(p) = part
                    && self.store.readable_on(self.tx, self.ctx, p).await?
                {
                    e = e.with("part", p.to_string());
                }
                if self.store.readable_on(self.tx, self.ctx, oid).await? {
                    e = e.with("id", oid.to_string()).with("holder", holder.to_string()).with("expires", until).with("mode", mode);
                }
                return Err(e.hint("writing a part changes its whole: wait until the lock on the whole expires or is released, or ask its holder"));
            }
            // only a caller who may read the object learns which it is and who holds it; the
            // objects an order names are readable (checked before the operation), so this is one
            // it locks along (a part of an object it deletes): a lock, not a missing right
            if !self.store.readable_on(self.tx, self.ctx, oid).await? {
                let e = BaseError::conflict("lock.held", "an object the order changes along with this one is locked by someone else");
                // the holder of a weak link the kernel ends: not even the kind of the lock
                let e = if self.kernel_ends { e } else { e.with("mode", mode) };
                return Err(e.hint("wait until the lock expires or is released (an open transaction holds what it wrote until it ends)"));
            }
            let mine = holder == self.ctx.order.holder.unwrap_or(self.ctx.me());
            let lock: String = r.get(0);
            let hint = if mine && mode == "write" {
                format!("present your lock {lock}: header I3cm-Lock: {lock}, or \"locks\": [\"{lock}\"] in the order")
            } else if mine {
                format!("your lock {lock} is a read lock; release it (DELETE /v1/locks/{lock}) or lock for write")
            } else {
                "wait until the lock expires or is released, or ask its holder".to_string()
            };
            let mut e = BaseError::conflict("lock.held", if mine { "the object is under a lock of yours that this order did not present (or under a read lock)" } else { "the object is locked by someone else" })
                .with("id", oid.to_string())
                .with("holder", holder.to_string())
                .with("expires", until)
                .with("mode", mode);
            if mine {
                e = e.with("lock", lock);
            }
            return Err(e.hint(hint));
        }
        if bump {
            self.bump(&want).await?;
            versioned.extend(want.iter().copied());
        }
        self.locked.extend(want);
        Ok(versioned)
    }

    /// A new version of locked objects: `_version` and the object's history.
    async fn bump(&mut self, ids: &[Uuid]) -> Result<()> {
        let tenant = self.tenant();
        self.tx
            .execute("UPDATE object SET last_txn=$3 WHERE tenant_id=$1 AND id = ANY($2)", &[&tenant, &ids, &self.txn])
            .await
            .map_err(db)?;
        // every order that raises `_version` is listed in the object's history
        self.tx
            .execute("INSERT INTO object_change (tenant_id, object_id, txn, kind) SELECT $1, x, $3, 0 FROM unnest($2::uuid[]) x ON CONFLICT DO NOTHING", &[&tenant, &ids, &self.txn])
            .await
            .map_err(db)?;
        self.bumped.extend(ids.iter().copied());
        Ok(())
    }

    /// A lock with `scope = content` (an online office edits the file) refuses writing the
    /// content and deleting or moving the object or its parts, unless the order presents it.
    async fn check_content_lease(&mut self, ids: &[Uuid]) -> Result<()> {
        let tenant = self.tenant();
        let mine = self.ctx.order.wopi.clone().unwrap_or_default();
        // a save of the office presents its lease: it must still run (an unlock or a relock in
        // between ends it, and the save is refused instead of writing past the lock)
        if !mine.is_empty()
            && self
                .tx
                .query_opt("SELECT 1 FROM lease WHERE tenant_id=$1 AND id=$2 AND object_id = ANY($3) AND scope='content' AND expires_at > now() LIMIT 1", &[&tenant, &mine, &ids])
                .await
                .map_err(db)?
                .is_none()
        {
            return Err(BaseError::conflict("wopi.not_locked", "the office's lock ended before the save").hint("lock the file again (WOPI Lock) and save"));
        }
        if let Some(r) = self
            .tx
            .query_opt(
                "SELECT object_id, holder, to_char(expires_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') FROM lease \
                 WHERE tenant_id=$1 AND object_id = ANY($2) AND expires_at > now() AND scope = 'content' AND id <> $3 LIMIT 1",
                &[&tenant, &ids, &mine],
            )
            .await
            .map_err(db)?
        {
            let oid: Uuid = r.get(0);
            // a part locked along: a lock, without naming the part or the holder
            if !self.store.readable_on(self.tx, self.ctx, oid).await? {
                return Err(BaseError::conflict("lock.held", "the file is being edited in an online office")
                    .with("scope", "content")
                    .hint("wait until the office session ends (its lock expires 30 minutes after the last activity)"));
            }
            return Err(BaseError::conflict("lock.held", "the file is being edited in an online office")
                .with("id", oid.to_string())
                .with("holder", r.get::<_, Uuid>(1).to_string())
                .with("expires", r.get::<_, String>(2))
                .with("scope", "content")
                .hint("wait until the office session ends (its lock expires 30 minutes after the last activity), or ask the editor to close the document"));
        }
        Ok(())
    }

    /// Lock objects with their parts (and, if asked, everything their references end at), until
    /// nothing new turns up: an order that committed while this one waited may have added parts.
    async fn lock_parts(&mut self, ids: &[Uuid], neighbours: bool) -> Result<()> {
        self.lock_parts_as(ids, neighbours, false).await
    }

    /// `lock_parts`; `freezing`: without versioning the wholes above (freezing changes none).
    async fn lock_parts_as(&mut self, ids: &[Uuid], neighbours: bool, freezing: bool) -> Result<()> {
        loop {
            let mut all = vec![];
            for id in ids {
                all.extend(self.with_parts(*id).await?);
            }
            let mut lookups = vec![];
            if neighbours {
                // the other ends of every link of all of them in one statement
                let mut wholes = vec![];
                for (_, r, other, holds) in self.neighbour_links_of(&all).await? {
                    if r.part_of && holds { wholes.push(other) } else { lookups.push(other) }
                }
                all.extend(wholes);
            }
            if all.iter().all(|i| self.locked.contains(i) || self.new_objects.contains(i)) {
                // the other ends of a deleted object's links get no version; their
                // cardinalities are counted without it at the end of the order
                self.hold(&lookups, true).await?;
                return Ok(());
            }
            if freezing {
                self.lock_freezing(&all).await?;
            } else {
                self.lock(&all).await?;
            }
        }
    }

    /// An object and its parts, transitively.
    async fn with_parts(&self, id: Uuid) -> Result<Vec<Uuid>> {
        Ok(self.parts_tree(id).await?.order)
    }

    async fn check_on(&self, art: Art, t: &str, places: &Places, id: Uuid) -> Result<()> {
        if self.allowed_on(art, t, places, id).await? { Ok(()) } else { Err(denied(art, t)) }
    }

    /// The refusal of a change to who holds which rights in an order of a delegated account:
    /// `rights.denied` for the agent's own request, `grant.reserved` where module code acts for
    /// it (as a carrier after `impersonate`, also in a hook its write fired), whatever rights the
    /// carrier holds. `what` names the type or reference.
    fn delegated_refusal(&self, what: &str) -> BaseError {
        delegated_refusal(self.ctx, what)
    }

    /// In an order of a delegated account: refused when any of `ids` is an assignment (a block
    /// as well), a group or a membership, or an account with a valid token (`type` `token`)
    /// (`grant.reserved`, see [`Self::delegated_refusal`]).
    /// Objects this order created are left out (it cannot have created such objects). The error
    /// names the type only: an object of a cascade may be one the actor cannot read.
    async fn check_delegated_ending(&self, ids: &[Uuid]) -> Result<()> {
        if self.ctx.delegated.is_none() || self.ctx.subject.kernel() {
            return Ok(());
        }
        let mut accounts = vec![];
        for id in ids.iter().filter(|i| !self.new_objects.contains(i)) {
            let types = types_of(self.tx, self.tenant(), *id, None).await?;
            if let Some(t) = GRANT_TYPES.iter().find(|g| self.m.set_is_a(types.keys(), g)) {
                return Err(self.delegated_refusal(t));
            }
            if self.m.set_is_a(types.keys(), "base:Account") {
                accounts.push(*id);
            }
        }
        // an account that goes takes its valid tokens with it: ending them is refused alike
        if !accounts.is_empty()
            && self
                .tx
                .query_opt(
                    &format!(
                        "SELECT 1 FROM {} t WHERE t.tenant_id=$1 AND t.account = ANY($2) AND t.revoked_at IS NULL AND (t.expires_at IS NULL OR t.expires_at > now()) LIMIT 1",
                        crate::credentials::TOKENS
                    ),
                    &[&self.tenant(), &accounts],
                )
                .await
                .map_err(db)?
                .is_some()
        {
            return Err(self.delegated_refusal("token"));
        }
        Ok(())
    }

    /// The guards around agents a person invited (delegated accounts):
    /// - an order of one creates no assignment, group or membership, and ends none either
    ///   (delete, detach, unlink, also through the cascade of a delete): `rights.denied` for its
    ///   own request, `grant.reserved` where module code acts for it (on the caller's handle or
    ///   as a carrier after `impersonate`), also in a hook its write fired; an account with a valid token does
    ///   not end either, and no room moves (it would leave the blocks of its old ancestors);
    /// - an assignment for a delegated account is made by the kernel or a tenant administrator only
    ///   (`rights.denied` for anyone else), never of an excluded profile or at a park room or a
    ///   person's own room (`grant.reserved`), and for an agent invited read only with the mask
    ///   `read` (`agent.read_only`);
    /// - nobody adds a delegated account to a group (`grant.reserved`);
    /// - `origin` and the sponsor of an agent are the kernel's to set (`base.managed`); `mask` is
    ///   `read` or nothing; `origin` of any agent account is the kernel's alone;
    /// - an assignment or membership for an agent account a module made (`origin` `module:<m>`) is
    ///   made by that module's carrier or the account's sponsor only, never of a profile that
    ///   administers, grants, places, removes or blocks (`grant.agent_reserved`).
    async fn check_delegated(&self, op: &Op) -> Result<()> {
        let kernel = self.ctx.subject.kernel();
        let refused = |what: &str| self.delegated_refusal(what);
        // `origin` and `deactivatedBy` of an agent account are the kernel's to set: an update or
        // attach leaves them as they are (a create: see `check_delegated_op`)
        if !kernel {
            let empty = |v: &Value| v.is_null() || v.as_str() == Some("");
            let agent = |t: &str| self.m.is_a(t, crate::module_agents::AGENT_ACCOUNT_TYPE);
            let changes: Vec<(&str, &str, &Map<String, Value>)> = match op {
                Op::Update { id, types } => types.iter().filter(|(t, _)| agent(t)).map(|(t, v)| (id.as_str(), t.as_str(), v)).collect(),
                Op::Attach { id, type_name, values } if agent(type_name) => vec![(id.as_str(), type_name.as_str(), values)],
                _ => vec![],
            };
            for (id, t, v) in changes {
                for attr in AGENT_MANAGED {
                    let Some(given) = v.get(attr) else { continue };
                    let same = match self.resolve(id) {
                        Ok(obj) => {
                            let stored = self.agent_attr(obj, attr).await?;
                            match given.as_str() {
                                Some(g) if !g.is_empty() => stored.as_deref() == Some(g),
                                _ => empty(given) && stored.as_deref().is_none_or(str::is_empty),
                            }
                        }
                        Err(_) => empty(given),
                    };
                    if !same {
                        return Err(managed(t).with("attribute", attr));
                    }
                }
            }
            // an agent account of a module comes back only while its sponsor is active
            if let Op::Update { id, types } = op
                && types.iter().any(|(t, v)| {
                    self.m.is_a(t, "base:Account") && v.get("deactivated").is_some_and(|d| d == &Value::Bool(false) || d.is_null())
                })
                && let Ok(obj) = self.resolve(id)
                && self.store.agent_origin(self.tx, self.tenant(), obj).await?.is_some()
                && !self.store.account_active(self.tx, self.tenant(), obj).await?
            {
                let sponsor = self.store.sponsor_on(self.tx, self.tenant(), obj).await?;
                let active = match sponsor {
                    Some(sp) => self.store.is_human(self.tx, self.tenant(), sp).await?,
                    None => false,
                };
                if !active {
                    return Err(BaseError::conflict(
                        "agent.sponsor_inactive",
                        "an agent account of a module comes back only while its sponsor is active",
                    )
                    .with("account", obj.to_string())
                    .hint("activate the sponsor first, or have the module pass the account to another sponsor (set-sponsor)"));
                }
            }
        }
        // a room that moves leaves the assignments and blocks of its old ancestors behind: an
        // order of a delegated account moves no room (by `move`, or by ending or linking the
        // parent of a room that exists; ending one: see `check_delegated_op`); other objects
        // move as before. These read what is stored: after the read check.
        match op {
            Op::Move { id, .. } if self.ctx.delegated.is_some() && !kernel => {
                if let Ok(obj) = self.resolve(id)
                    && !self.new_objects.contains(&obj)
                    && types_of(self.tx, self.tenant(), obj, None).await?.contains_key(ROOM)
                {
                    return Err(refused(ROOM));
                }
            }
            Op::Link { reference, from, .. }
                if self.ctx.delegated.is_some()
                    && !kernel
                    && reference == ROOM_PARENT
                    && self.resolve(from).is_ok_and(|f| !self.new_objects.contains(&f)) =>
            {
                return Err(refused(ROOM));
            }
            _ => {}
        }
        if let Op::Link { reference, from, to, .. } = op
            && (reference == ASSIGNMENT_HOLDER || reference == MEMBERSHIP_MEMBER)
        {
            let Ok(target) = self.resolve(to) else { return Ok(()) };
            // an agent account of a module (also one made in this order)
            if let Some(origin) = self.store.agent_origin(self.tx, self.tenant(), target).await? {
                return self.check_module_agent_grant(reference, from, target, &origin).await;
            }
            if self.new_objects.contains(&target) {
                return Ok(());
            }
            let Some(agent) = self.store.delegation_of(self.tx, self.tenant(), target).await? else { return Ok(()) };
            let reserved = |why: &str| {
                BaseError::not_found("grant.reserved", "an agent a person invited never holds this assignment or membership")
                    .with("holder", target.to_string())
                    .with("reason", why.to_string())
            };
            if reference == MEMBERSHIP_MEMBER {
                return Err(reserved("group"));
            }
            if !kernel && !Store::may_grant_root(self.ctx) {
                return Err(denied(Art::Grant, ASSIGNMENT)
                    .with("reason", "delegated")
                    .hint("the person who invited the agent or a tenant administrator manages its assignments"));
            }
            let a = self.resolve(from)?;
            let Some(g) = self.grant_of_any(a).await? else { return Ok(()) };
            if let Some(why) = self.store.agent_excluded(self.tx, self.tenant(), &g.profile, g.room, g.profile_rooms).await? {
                return Err(reserved(why).with("profile", g.profile.clone()));
            }
            if agent.read_only && self.mask_of(a).await?.as_deref() != Some(crate::agents::MASK_READ) {
                return Err(crate::agents::read_only_error(target));
            }
        }
        Ok(())
    }

    /// An assignment or membership for an agent account a module made (`origin` `module:<m>`):
    /// only a carrier of that module or the account's sponsor (a person acting as such) makes it,
    /// not even a tenant administrator; an assignment never of a profile that carries `grant`,
    /// `place`, `remove`, a block or the guardian role, or of administration
    /// (`grant.agent_reserved`). One exception for another module `x`: see
    /// [`Self::check_foreign_module_grant`].
    async fn check_module_agent_grant(&self, reference: &str, from: &str, target: Uuid, origin: &str) -> Result<()> {
        let module = origin.strip_prefix(crate::module_agents::ORIGIN_PREFIX).unwrap_or_default();
        if !self.ctx.subject.kernel() {
            let me = self.ctx.me();
            let carrier = self.ctx.order.as_module && self.store.is_carrier_of(self.tx, self.tenant(), module, me).await?;
            let sponsor =
                self.ctx.delegated.is_none() && !me.is_nil() && self.store.sponsor_on(self.tx, self.tenant(), target).await? == Some(me);
            if !carrier && !sponsor && !self.check_foreign_module_grant(reference, from, target).await? {
                return Err(crate::module_agents::agent_reserved(target, "notSponsor")
                    .with("module", module.to_string())
                    .hint("a carrier of the module or the sponsor of the agent account makes its assignments and memberships"));
            }
        }
        if reference == ASSIGNMENT_HOLDER {
            let a = self.resolve(from)?;
            if let Some(g) = self.grant_of_any(a).await?
                && let Some(why) = self.store.module_agent_excluded(self.tx, self.tenant(), &g.profile).await?
            {
                return Err(crate::module_agents::agent_reserved(target, why).with("profile", g.profile.clone()));
            }
        }
        Ok(())
    }

    /// An assignment for an agent account of another module, made by the code of module `x` as
    /// one of `x`'s carriers, of one of `x`'s own profiles: `Ok(false)` when it is not such a
    /// case (the caller refuses with `notSponsor`), `Ok(true)` when all three conditions hold,
    /// otherwise `grant.agent_reserved` with the condition that failed as `reason`:
    /// - `profileGrants`: the profile, or one it includes, carries `grant`;
    /// - `foreignRoom`: the assignment does not lie in a room of `x`'s own tree (a declared room
    ///   outside the park, or a room below one);
    /// - `notSponsorRequest`: the operation of `x` writing it was not started by a request of the
    ///   agent account's sponsor themself, an active person ([`OrderCtx::requester`], set by the
    ///   module runtime, never by the caller).
    ///
    /// The other limits of a module agent's assignments and of granting apply as for any other.
    ///
    /// [`OrderCtx::requester`]: crate::context::OrderCtx::requester
    async fn check_foreign_module_grant(&self, reference: &str, from: &str, target: Uuid) -> Result<bool> {
        if reference != ASSIGNMENT_HOLDER || !self.ctx.order.as_module || self.ctx.delegated.is_some() {
            return Ok(false);
        }
        let Some(x) = self.ctx.order.module.as_deref() else { return Ok(false) };
        let me = self.ctx.me();
        if me.is_nil() || !self.store.is_carrier_of(self.tx, self.tenant(), x, me).await? {
            return Ok(false);
        }
        let a = self.resolve(from)?;
        let Some(g) = self.grant_of_any(a).await? else { return Ok(false) };
        if Model::module_of(&g.profile) != x {
            return Ok(false);
        }
        let refused = |why: &str, hint: &str| {
            crate::module_agents::agent_reserved(target, why).with("profile", g.profile.clone()).with("module", x.to_string()).hint(hint)
        };
        let passes_on = profile_info(self.tx, self.tenant(), &g.profile)
            .await?
            .is_some_and(|i| i.rights.iter().any(|r| r.sign == i3cm_core::catalog::Sign::Plus && r.arts.contains(&Art::Grant)));
        if passes_on {
            return Err(refused("profileGrants", "assign another module's agent account only a profile that passes on no rights"));
        }
        if g.room.is_nil() || !self.in_module_tree(x, g.room).await? {
            return Err(refused("foreignRoom", "place the assignment in a room of the module's own tree").with("room", g.room.to_string()));
        }
        let sponsor = self.store.sponsor_on(self.tx, self.tenant(), target).await?;
        let asked = match (sponsor, self.ctx.order.requester) {
            (Some(s), Some(r)) if s == r => self.store.is_human(self.tx, self.tenant(), s).await?,
            _ => false,
        };
        if !asked {
            return Err(refused(
                "notSponsorRequest",
                "only an operation the agent account's sponsor started with a request of their own (a token not made in a browser session) assigns it a profile of another module",
            ));
        }
        Ok(true)
    }

    /// A text attribute of agent account `id` as it is in this order (`None`: empty or no account).
    async fn agent_attr(&self, id: Uuid, attr: &str) -> Result<Option<String>> {
        let Some(t) = self.m.type_def(crate::module_agents::AGENT_ACCOUNT_TYPE) else { return Ok(None) };
        if !t.attributes.iter().any(|a| a.name == attr) {
            return Ok(None);
        }
        let at = type_table(t);
        Ok(self
            .tx
            .query_opt(
                &format!("SELECT \"{attr}\" FROM {at} WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL LIMIT 1"),
                &[&self.tenant(), &id],
            )
            .await
            .map_err(db)?
            .and_then(|r| r.get::<_, Option<String>>(0))
            .filter(|v| !v.is_empty()))
    }

    /// The mask of assignment `id` as it is in this order.
    async fn mask_of(&self, id: Uuid) -> Result<Option<String>> {
        let at = type_table(self.m.require_type(ASSIGNMENT)?);
        Ok(self
            .tx
            .query_opt(
                &format!("SELECT \"mask\" FROM {at} WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL LIMIT 1"),
                &[&self.tenant(), &id],
            )
            .await
            .map_err(db)?
            .and_then(|r| r.get::<_, Option<String>>(0))
            .filter(|m| !m.is_empty()))
    }

    /// An assignment created by module code (an operation, a hook, a carrier, the module sync)
    /// carries `origin` `module:<m>`, unless it says where it comes from itself.
    async fn mark_module_origin(&self, id: Uuid, types: &BTreeMap<String, Map<String, Value>>) -> Result<()> {
        if !types.iter().any(|(t, v)| self.m.is_a(t, ASSIGNMENT) && v.get("origin").is_none_or(|o| o.is_null() || o.as_str() == Some(""))) {
            return Ok(());
        }
        // the module whose code makes this part of the order, else the module of the whole order
        let module: Option<String> = match &self.ctx.order.module {
            Some(m) => Some(m.clone()),
            None => self
                .tx
                .query_opt("SELECT module FROM txn WHERE tenant_id=$1 AND id=$2", &[&self.tenant(), &self.txn])
                .await
                .map_err(db)?
                .and_then(|r| r.get(0)),
        };
        if let Some(m) = module {
            let at = type_table(self.m.require_type(ASSIGNMENT)?);
            self.tx
                .execute(
                    &format!("UPDATE {at} SET \"origin\"=$3 WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL"),
                    &[&self.tenant(), &id, &format!("module:{m}")],
                )
                .await
                .map_err(db)?;
        }
        Ok(())
    }

    /// Types `types` are written by the module sync only: anyone else gets `base.managed`.
    fn check_managed<'t>(&self, types: impl IntoIterator<Item = &'t String>) -> Result<()> {
        if self.ctx.subject.kernel() {
            return Ok(());
        }
        match types.into_iter().find(|t| i3cm_core::rights::MANAGED.contains(&t.as_str())) {
            Some(t) => Err(managed(t)),
            None => Ok(()),
        }
    }

    /// Object `a` with types `ta` about to become a part over a module's reference: refused
    /// (`partOf.kernel_object`) when it is a room, a save conflict, a group, membership or
    /// assignment, an object the module sync manages, or a folder's compartment. Each of these is
    /// deleted only under rules of its own that a delete of a whole would pass by.
    async fn check_not_kernel_part(&self, a: Uuid, ta: &BTreeMap<String, bool>) -> Result<()> {
        let kinds = [ROOM, i3cm_core::catalog::SAVE_CONFLICT].into_iter().chain(GRANT_TYPES);
        if let Some(t) = kinds.into_iter().find(|k| self.m.set_is_a(ta.keys(), k)) {
            return Err(kernel_part(t));
        }
        if let Some(t) = ta.keys().find(|t| i3cm_core::rights::MANAGED.contains(&t.as_str()) || crate::save_conflicts::is_case_type(t)) {
            return Err(kernel_part(t));
        }
        if self.m.set_is_a(ta.keys(), i3cm_core::catalog::FOLDER) && self.compartment_of(a).await?.is_some() {
            return Err(kernel_part(i3cm_core::catalog::FOLDER));
        }
        Ok(())
    }

    /// Failure types (`base:Failure` and the types generated for processing types) are attached,
    /// changed and detached by the kernel alone: anyone else gets `failure.kernel_only`, so no
    /// account can keep objects from being frozen or hide a failure by hand.
    fn check_failure_types<'t>(&self, types: impl IntoIterator<Item = &'t String>) -> Result<()> {
        if self.ctx.subject.kernel() {
            return Ok(());
        }
        match types.into_iter().find(|t| t.as_str() == i3cm_core::catalog::FAILURE || self.m.is_failure_type(t)) {
            Some(t) => Err(BaseError::conflict("failure.kernel_only", "only the kernel attaches, changes and detaches a failure type")
                .with("type", t.clone())
                .hint("resolve the failure through POST /v1/failures/{id}/{type}/retry or /discard")),
            None => Ok(()),
        }
    }

    /// The types of a save conflict (`base:SavedDocument`, `base:SaveConflict`) are created,
    /// attached, changed and detached by the kernel alone, whatever a profile grants: anyone else
    /// gets `saveconflict.kernel_only`.
    fn check_case_types<'t>(&self, types: impl IntoIterator<Item = &'t String>) -> Result<()> {
        if self.ctx.subject.kernel() {
            return Ok(());
        }
        match types.into_iter().find(|t| crate::save_conflicts::is_case_type(t)) {
            Some(t) => Err(crate::save_conflicts::kernel_only(t)),
            None => Ok(()),
        }
    }

    /// Object `id` carries a type only the module sync writes (a module record, a room or carrier
    /// it registered): placing, removing or moving it is the module sync's too. A drone account
    /// the kernel registered for a module's drone form is the exception: the tenant places and
    /// moves it like any other account. To a caller who cannot read the object it does not exist.
    async fn check_managed_object(&self, id: Uuid) -> Result<()> {
        if self.ctx.subject.kernel() || self.new_objects.contains(&id) {
            return Ok(());
        }
        let types = types_of(self.tx, self.tenant(), id, None).await?;
        let drone = self.m.set_is_a(types.keys(), "base:DroneAccount");
        if let Err(e) = self.check_managed(types.keys().filter(|t| !(drone && t.as_str() == crate::registry::REGISTERED))) {
            if !self.store.readable_on(self.tx, self.ctx, id).await? {
                return Err(not_found(id));
            }
            return Err(e);
        }
        Ok(())
    }

    /// A refusal at room `room` (rights there, a personal room, the room's place in the tree)
    /// for a caller who cannot read the room: the answer for an unknown room. A `rights.denied`
    /// that a protection caused stays `room.protected`, as for a caller who reads the room; it
    /// names the protecting room only to a caller who reads it.
    async fn at_room<T>(&self, room: Uuid, r: Result<T>) -> Result<T> {
        // a park room keeps its own answers (`park.write_reserved`, `room.park_boundary`): every
        // module's park room is known by its name
        const AT_ROOM: [&str; 6] =
            ["rights.denied", "personal.type_not_allowed", "room.cycle", "settings.not_personal", "object.not_in_room", "placement.owned"];
        match r {
            Err(e)
                if AT_ROOM.contains(&e.error_id.as_str())
                    && !self.ctx.subject.kernel()
                    && !self.ctx.subject.guardian
                    && !self.new_objects.contains(&room)
                    && !self.store.readable_on(self.tx, self.ctx, room).await? =>
            {
                match self.ctx.subject.protect_hit() {
                    Some((by, art)) if e.error_id == "rights.denied" => {
                        let mut out = protected_refusal(e, Some((by, art)));
                        if by == room || !self.store.readable_on(self.tx, self.ctx, by).await? {
                            out.params.remove("room");
                        }
                        Err(out)
                    }
                    _ => Err(room_unknown(room)),
                }
            }
            r => r,
        }
    }

    /// A refusal for want of rights on an existing object: to a caller who cannot read the object
    /// it does not exist (as for an unknown id).
    async fn hidden<T>(&self, id: Uuid, r: Result<T>) -> Result<T> {
        match r {
            Err(e)
                if e.error_id == "rights.denied"
                    && !self.new_objects.contains(&id)
                    && !self.store.readable_on(self.tx, self.ctx, id).await? =>
            {
                Err(not_found(id))
            }
            r => r,
        }
    }

    /// Is the object frozen (now, in this transaction)?
    async fn is_frozen(&self, id: Uuid) -> Result<bool> {
        Ok(self
            .tx
            .query_opt("SELECT frozen FROM object_state WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL", &[&self.tenant(), &id])
            .await
            .map_err(db)?
            .map(|r| r.get::<_, bool>(0))
            .unwrap_or(false))
    }

    /// `object.frozen` when the object is frozen (checked after its rights): only to a caller
    /// who reads it, the rest learn nothing about it.
    async fn not_frozen(&self, id: Uuid, text_type: Option<&str>) -> Result<()> {
        if !self.is_frozen(id).await? {
            return Ok(());
        }
        if !self.store.readable_on(self.tx, self.ctx, id).await? {
            return Err(not_found(id));
        }
        let mut e = BaseError::conflict("object.frozen", "the object is frozen: its data stay as they are").with("id", id.to_string());
        if let Some(tt) = text_type {
            e = e.with("textType", tt);
        }
        Err(e.hint("frozen objects keep their data; write a new object instead, or derived texts with the right `derive`"))
    }

    /// A part of a frozen whole is not deleted on its own (`object.frozen`): only the whole goes
    /// as one, frozen or not. `all` is what the delete takes (the object and its parts); a whole
    /// of any of them (at any level above it) that the delete does not take along and that is
    /// frozen refuses it, so a part shared with a frozen whole stays. The whole is named only to a
    /// caller who reads it. A frozen object deleted as a whole, its parts with it, and the targets
    /// of references held by frozen objects may be deleted: the mark is a state, not content, and
    /// the frozen version stays readable.
    async fn delete_hits_frozen(&self, all: &[Uuid]) -> Result<()> {
        let Some(w) = frozen_whole_left(self.m, self.tx, self.tenant(), all).await? else { return Ok(()) };
        let mut e = BaseError::conflict("object.frozen", "a part of a frozen whole is deleted only with its whole");
        if self.store.readable_on(self.tx, self.ctx, w).await? {
            e = e.with("id", w.to_string());
        }
        Err(e.hint("delete the frozen whole, which takes its parts with it"))
    }

    /// A link another open transaction creates to `id` (pending until it ends) that needs a type
    /// the object has now (`old`) but would no longer have with `new`: the transaction holds the
    /// object for that link, so detaching the type is refused (`lock.held`, mode `delete`) until
    /// it ends. Who holds it, and with which reference, only a caller learns who may read the
    /// object that links.
    async fn check_pending_targets(&self, id: Uuid, old: &BTreeSet<String>, new: &BTreeSet<String>) -> Result<()> {
        let tenant = self.tenant();
        for r in &self.m.catalog.references {
            let need = &r.target.type_name;
            if need == ANY || !self.m.set_is_a(old, need) || self.m.set_is_a(new, need) {
                continue;
            }
            let sql = format!(
                "SELECT x.owner, to_char(x.deadline AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"'), r.a_id FROM {} r \
                 JOIN tx x ON x.tenant_id=r.tenant_id AND x.id=r.pending_tx \
                 WHERE r.tenant_id=$1 AND r.b_id=$2 AND r.pending_tx IS NOT NULL AND r.pending_tx IS DISTINCT FROM $3 \
                 AND x.state IN ('open', 'ending') AND x.deadline > now() LIMIT 1",
                ref_table(r)
            );
            if let Some(row) = self.tx.query_opt(&sql, &[&tenant, &id, &self.ctx.order.transaction]).await.map_err(db)? {
                let (holder, until, from): (Uuid, String, Uuid) = (row.get(0), row.get(1), row.get(2));
                let mut e =
                    BaseError::conflict("lock.held", "an open transaction links to the object with a reference that needs this type")
                        .with("id", id.to_string())
                        .with("mode", "delete")
                        .with("type", need.clone());
                if self.store.readable_on(self.tx, self.ctx, from).await? {
                    e = e.with("holder", holder.to_string()).with("expires", until).with("reference", r.name.clone());
                }
                return Err(e.hint("wait until the transaction ends or is rolled back"));
            }
        }
        Ok(())
    }

    /// A lookup target that another open transaction deletes (pending until it ends): linking
    /// to it is refused (`lock.held`), or its end would leave the link pointing at a deleted
    /// object.
    async fn not_pending_deleted(&self, b: Uuid) -> Result<()> {
        let row = self
            .tx
            .query_opt(
                "SELECT x.owner, to_char(x.deadline AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') FROM object_state s \
                 JOIN tx x ON x.tenant_id=s.tenant_id AND x.id=s.pending_tx \
                 WHERE s.tenant_id=$1 AND s.object_id=$2 AND s.pending_tx IS NOT NULL AND s.pending_tx IS DISTINCT FROM $3 \
                 AND s.deleted_at IS NOT NULL AND x.state IN ('open', 'ending') AND x.deadline > now() LIMIT 1",
                &[&self.tenant(), &b, &self.ctx.order.transaction],
            )
            .await
            .map_err(db)?;
        let Some(row) = row else { return Ok(()) };
        let mut e = BaseError::conflict("lock.held", "an open transaction deletes the object").with("mode", "write");
        if self.store.readable_on(self.tx, self.ctx, b).await? {
            e = e.with("id", b.to_string()).with("holder", row.get::<_, Uuid>(0).to_string()).with("expires", row.get::<_, String>(1));
        }
        Err(e.hint("wait until the transaction ends or is rolled back"))
    }

    /// Delete locks (`mode = delete`) on objects about to be deleted: one of someone else, or
    /// one of another open transaction (it links to the object), refuses (`lock.held` with its
    /// `holders`); the caller's own end with the delete.
    async fn check_delete_locks(&self, ids: &[Uuid]) -> Result<()> {
        let me = self.ctx.order.holder.unwrap_or(self.ctx.me());
        // an open transaction with a pending reference to the object holds it for that
        // reference: it is reported as a reference at the end of the order (`object.referenced`
        // naming the transaction); only the pending references are read here, the live ones at
        // the end
        let linked: Vec<Uuid> = self.pending_blockers_of(ids).await?.into_iter().map(|b| b.target).collect();
        let holders: Vec<String> = self
            .tx
            .query(
                "SELECT DISTINCT holder FROM lease WHERE tenant_id=$1 AND object_id = ANY($2) AND mode='delete' AND expires_at > now() \
                 AND (holder <> $3 OR id LIKE 'tx\\_%') AND id <> $4 AND NOT (id LIKE 'tx\\_%' AND object_id = ANY($5)) ORDER BY holder",
                &[&self.tenant(), &ids, &me, &self.ctx.order.tx_lease(), &linked],
            )
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get::<_, Uuid>(0).to_string())
            .collect();
        if !holders.is_empty() {
            return Err(BaseError::conflict("lock.held", "the object or a part of it is under a delete lock of someone else")
                .with("holders", holders)
                .with("mode", "delete")
                .hint("ask the holders to release their delete locks, or wait until they expire; an open transaction that links to the object holds it until it ends"));
        }
        self.tx
            .execute(
                "DELETE FROM lease WHERE tenant_id=$1 AND object_id = ANY($2) AND mode='delete' AND holder=$3 AND id NOT LIKE 'tx\\_%'",
                &[&self.tenant(), &ids, &me],
            )
            .await
            .map_err(db)?;
        Ok(())
    }

    /// Freeze the objects marked in this order, with their parts at the end state: a new state
    /// row (a version) per object not frozen yet.
    pub(crate) async fn freeze_marked(&mut self) -> Result<()> {
        if self.to_freeze.marked.is_empty() {
            return Ok(());
        }
        // (object, frozen through an explicit `freeze`, the object marked it is frozen with)
        let mut all: Vec<(Uuid, bool, Uuid)> = vec![];
        for id in self.to_freeze.marked.clone() {
            if state_of(self.tx, self.tenant(), id, None).await?.is_none_or(|s| s.deleted.is_some()) {
                continue;
            }
            let explicit = self.to_freeze.explicit.contains(&id);
            for x in self.with_parts(id).await? {
                match all.iter_mut().find(|(o, ..)| *o == x) {
                    Some(e) => e.1 |= explicit,
                    None => all.push((x, explicit, id)),
                }
            }
        }
        self.lock_freezing(&all.iter().map(|(x, ..)| *x).collect::<Vec<_>>()).await?;
        self.not_open_work(&all).await?;
        for (x, explicit, marked) in all {
            if self.is_frozen(x).await? {
                continue;
            }
            // a part write-protected on its own (also one linked after the `freeze`) is not
            // frozen with its whole: by the protection the `freeze` (or the create) saw and the end
            if x != marked {
                match self.to_freeze.protected_at.get(&marked).cloned() {
                    Some(at) => {
                        // protected both when the `freeze` saw it and at the end: a protection
                        // lifted before or after the freeze lets the part go
                        let both: Vec<Uuid> = at.into_iter().filter(|r| self.ctx.subject.protected.contains(r)).collect();
                        let now = std::mem::replace(&mut self.ctx.subject.protected, both);
                        let r = self.part_not_protected(x, Art::Freeze).await;
                        self.ctx.subject.protected = now;
                        r?;
                    }
                    None => self.part_not_protected(x, Art::Freeze).await?,
                }
            }
            // checked again on the end state: types attached, parts linked or created after the
            // `freeze` (or before it, in any order) count as well; a resolved failure does not
            let set = self.store.freeze_types(self.tx, self.tenant(), x).await?;
            if let Some(t) = self.m.no_freeze(set.keys()) {
                let readable = x == marked || self.new_objects.contains(&x) || self.store.readable_on(self.tx, self.ctx, x).await?;
                return Err(no_freeze_error(self.m, x, (x != marked).then_some(marked), &t, &set, readable));
            }
            if explicit {
                let (_, p) = self.live(x).await?;
                if let Some(t) = self.blocked_types(Art::Freeze, x, &p).await? {
                    return Err(denied(Art::Freeze, &t));
                }
            }
            // an existing object attached as a part in this order takes no right from its whole
            // for being frozen: that needs `freeze` on its own types where it lay
            if let Some(own) = self.to_freeze.attached.get(&x) {
                for t in set.iter().filter(|(_, imp)| !**imp).map(|(t, _)| t) {
                    if !self.ctx.subject.may(Art::Freeze, t, own) {
                        return Err(denied(Art::Freeze, t));
                    }
                }
            }
            self.new_state(x, false, true).await?;
            self.touched.insert(x);
        }
        Ok(())
    }

    /// Nothing to freeze (objects and parts, with the object marked each is frozen with) is work
    /// still open at the end state of the order: 409 `object.open_work`, naming the open object
    /// where the caller reads it, the object frozen (`whole`) and the filters that find it.
    /// Objects frozen already stay as they are; the kernel is not bound.
    async fn not_open_work(&self, all: &[(Uuid, bool, Uuid)]) -> Result<()> {
        if self.ctx.subject.account.is_nil() {
            return Ok(());
        }
        let ids: Vec<Uuid> = all.iter().map(|(x, ..)| *x).collect();
        for o in self.store.open_among(self.tx, self.ctx, crate::open_work::Among::Ids(&ids), None).await? {
            if self.is_frozen(o.id).await? {
                continue;
            }
            let marked = all.iter().find(|(x, ..)| *x == o.id).map_or(o.id, |e| e.2);
            let readable = o.id == marked || self.new_objects.contains(&o.id) || self.store.readable_on(self.tx, self.ctx, o.id).await?;
            let mut e =
                BaseError::conflict("object.open_work", "the object or one of its parts is still being worked on: it is not frozen yet")
                    .with("whole", marked.to_string())
                    .with("filter", o.filters.join(","));
            if readable {
                e = e.with("id", o.id.to_string());
            }
            return Err(e);
        }
        Ok(())
    }

    /// Before hiding or showing object `id` again: it exists for the caller (one created in this
    /// order always does), it is locked without a new version, and the caller may hide it.
    async fn hide_check(&mut self, id: Uuid) -> Result<()> {
        if !self.new_objects.contains(&id) && !self.store.readable_on(self.tx, self.ctx, id).await? {
            return Err(not_found(id));
        }
        self.lock_placing(&[id]).await?;
        let (_, path) = self.live(id).await?;
        let types = types_of(self.tx, self.tenant(), id, None).await?;
        if !self.store.may_hide(self.tx, self.ctx, id, &path, &types).await? {
            return Err(denied(Art::Hide, ANY));
        }
        // a write-protected object is neither hidden nor shown again (a rule's or a whole's
        // placement outside does not lift it); `hide` itself is free under protection, for
        // seeing hidden objects, so the protection is asked as for writing
        if !self.new_objects.contains(&id)
            && let Some(room) = self.store.object_protection(self.tx, self.ctx, Art::Write, id).await?
        {
            return Err(protected_error(room, Art::Hide.as_str()));
        }
        // parts take the hidden state of their whole: one write-protected on its own refuses
        if !self.ctx.subject.protected.is_empty() {
            for x in self.with_parts(id).await? {
                if x != id && !self.new_objects.contains(&x) {
                    self.part_not_protected(x, Art::Hide).await?;
                }
            }
        }
        // seeing hidden objects stays under a protection, hiding and showing again do not: the
        // right has to come from a room no protection lies on
        if let Some(room) = self.ctx.subject.protecting(Art::Write, &path) {
            let free: Vec<Vec<Uuid>> = path.iter().filter(|p| !self.ctx.subject.on_protected(p)).cloned().collect();
            if free.is_empty() || !self.store.may_hide(self.tx, self.ctx, id, &free, &types).await? {
                return Err(protected_error(room, Art::Hide.as_str()));
            }
        }
        // what shapes rights and rooms never hides: rights would act from objects nobody sees
        if let Some(t) = types.keys().find(|t| i3cm_core::rights::STRUCTURAL.contains(&t.as_str())) {
            return Err(BaseError::conflict("hide.structural", "objects that shape rights, rooms and modules cannot be hidden")
                .with("id", id.to_string())
                .with("type", t.clone()));
        }
        Ok(())
    }

    /// Hide object `id`: a row in `object_hidden` and a line in the audit trail; its parts are
    /// hidden through it. Hiding a hidden object again changes nothing.
    async fn hide(&mut self, id: Uuid, reason: Option<&str>) -> Result<()> {
        self.hide_check(id).await?;
        let tenant = self.tenant();
        // the carrier a module operation swapped to hides on behalf of the order's caller
        let me = self.ctx.me();
        let behalf = self.ctx.order.holder.filter(|h| *h != me);
        let n = self
            .tx
            .execute(
                "INSERT INTO object_hidden (tenant_id, object_id, by_account, on_behalf_of, reason) VALUES ($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING",
                &[&tenant, &id, &me, &behalf, &reason],
            )
            .await
            .map_err(db)?;
        if n > 0 {
            crate::session::audit_line(self.tx, tenant, self.txn, 0, None, None, me, "hide", Some(&id.to_string())).await?;
        }
        // reads later in the order (and its hooks) ask whether an object is hidden
        self.ctx.hides = true;
        Ok(())
    }

    /// Show object `id` again. A part hidden through its whole stays hidden with it:
    /// `hide.inherited`. Showing an object that is not hidden changes nothing.
    async fn unhide(&mut self, id: Uuid) -> Result<()> {
        self.hide_check(id).await?;
        let tenant = self.tenant();
        if let Some(whole) = self.store.hidden_whole(self.tx, tenant, id).await? {
            let mut e = BaseError::conflict("hide.inherited", "the object is hidden through its whole").with("id", id.to_string());
            // the whole is named only to who may read it
            if self.store.readable_on(self.tx, self.ctx, whole).await? {
                e = e.with("whole", whole.to_string());
            }
            return Err(e);
        }
        let n = self.tx.execute("DELETE FROM object_hidden WHERE tenant_id=$1 AND object_id=$2", &[&tenant, &id]).await.map_err(db)?;
        if n > 0 {
            crate::session::audit_line(self.tx, tenant, self.txn, 0, None, None, self.ctx.me(), "unhide", Some(&id.to_string())).await?;
        }
        Ok(())
    }

    /// Protect room `id` against writing (`on`) or lift its protection: a row in `room_protect`
    /// and a line in the audit trail (`protect`, `unprotect`), no version of the room. Needs read
    /// on the room and `protect` on rooms at the room itself; the root is never protected. The
    /// rights of the order act with the new state at once.
    async fn protect(&mut self, id: Uuid, on: bool) -> Result<()> {
        let tenant = self.tenant();
        let is_room = types_of(self.tx, tenant, id, None).await?.contains_key(ROOM);
        // the right at the room makes it known (a module's carrier protects its own rooms without
        // reading the room objects, which lie above them)
        let path = if is_room { anc_path(self.tx, tenant, id).await? } else { vec![] };
        let may = is_room && (self.ctx.subject.kernel() || self.ctx.subject.may(Art::Protect, ROOM, &one(&path)));
        if !may && !self.new_objects.contains(&id) && !self.store.readable_on(self.tx, self.ctx, id).await? {
            return Err(not_found(id));
        }
        if !is_room {
            return Err(BaseError::invalid("room.unknown", "unknown room").with("room", id.to_string()));
        }
        if id == self.ctx.root {
            return Err(BaseError::invalid("room.root_fixed", "the root room cannot be protected").with("room", id.to_string()));
        }
        if !may {
            return Err(denied(Art::Protect, ROOM).with("room", id.to_string()));
        }
        self.lock_placing(&[id]).await?;
        if !self.new_objects.contains(&id) && state_of(self.tx, tenant, id, None).await?.is_none_or(|s| s.deleted.is_some()) {
            return Err(not_found(id));
        }
        let me = self.ctx.me();
        let n = if on {
            let behalf = self.ctx.order.holder.filter(|h| *h != me);
            self.tx
                .execute(
                    "INSERT INTO room_protect (tenant_id, room_id, by_account, on_behalf_of) VALUES ($1,$2,$3,$4) ON CONFLICT DO NOTHING",
                    &[&tenant, &id, &me, &behalf],
                )
                .await
                .map_err(db)?
        } else {
            self.tx.execute("DELETE FROM room_protect WHERE tenant_id=$1 AND room_id=$2", &[&tenant, &id]).await.map_err(db)?
        };
        // objects still being worked on do not become write-protected (the kernel is not bound);
        // the end of the order looks again, under the tenant's commit lock (see
        // `Store::open_work_at_commit`)
        if on && n > 0 && !self.ctx.subject.account.is_nil() {
            let before = self.ctx.subject.protected.clone();
            let open = self.store.open_under_protection(self.tx, self.ctx, &[id], &before).await?;
            if !open.is_empty() {
                return Err(self.store.open_processing_error(self.tx, self.ctx, &open).await?);
            }
        }
        if n > 0 {
            let action = if on { "protect" } else { "unprotect" };
            crate::session::audit_line(self.tx, tenant, self.txn, 0, None, None, me, action, Some(&id.to_string())).await?;
        }
        self.protected_new.retain(|r| *r != id);
        if on && n > 0 {
            self.protected_new.push(id);
        }
        // the objects placement rules passed over at this room: the rules look at them again
        // after the order's own rules, each on its own (see `Session::settle_rules`); their notes
        // stay until then
        if !on && !self.released.contains(&id) {
            self.released.push(id);
        }
        // the rest of the order (and its hooks) acts with the new state
        let protected = &mut self.ctx.subject.protected;
        protected.retain(|r| *r != id);
        if on {
            protected.push(id);
            protected.sort();
        }
        Ok(())
    }

    /// The rooms an existing, not deleted object lies in, and per room its ancestors.
    async fn live(&self, id: Uuid) -> Result<(Vec<Uuid>, Vec<Vec<Uuid>>)> {
        match state_of(self.tx, self.tenant(), id, None).await? {
            // a hidden object exists only for a caller who may hide it: whatever the operation,
            // the others get the answer for an unknown id
            Some(st) if st.deleted.is_none() => {
                if self.ctx.hides && !self.new_objects.contains(&id) && !self.store.hidden_seen(self.tx, self.ctx, id, &st.places).await? {
                    return Err(not_found(id));
                }
                Ok((st.rooms, st.places))
            }
            _ => Err(BaseError::not_found("object.not_found", "object not found").with("id", id.to_string())),
        }
    }

    /// Like [`Exec::live`], and for a deleted object where it lay.
    async fn live_or_deleted(&self, id: Uuid) -> Result<(Vec<Uuid>, Vec<Vec<Uuid>>)> {
        match state_of(self.tx, self.tenant(), id, None).await? {
            Some(st) if st.deleted.is_some() => Ok((st.rooms, st.places)),
            _ => self.live(id).await,
        }
    }

    /// Split values given per type to the types that define each attribute.
    fn distribute(
        &self,
        given: &BTreeMap<String, Map<String, Value>>,
        allowed: &BTreeSet<String>,
    ) -> Result<BTreeMap<String, Map<String, Value>>> {
        let mut out: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
        for (t, attrs) in given {
            self.m.require_type(t)?;
            for (k, v) in attrs {
                let def = self.m.defining_type(t, k).ok_or_else(|| {
                    BaseError::invalid("attribute.unknown", "unknown attribute").with("type", t.clone()).with("attribute", k.clone())
                })?;
                if !allowed.contains(&def.name) {
                    return Err(BaseError::invalid("type.not_attached", "type is not attached").with("type", def.name.clone()));
                }
                out.entry(def.name.clone()).or_default().insert(k.clone(), v.clone());
            }
        }
        Ok(out)
    }

    async fn insert_type_row(&self, id: Uuid, t: &str, values: &Map<String, Value>) -> Result<()> {
        self.insert_type_row_as(id, t, values, false).await
    }

    /// [`Exec::insert_type_row`]; `lenient`: a required attribute may stay empty (a clone, checked
    /// on the end state).
    async fn insert_type_row_as(&self, id: Uuid, t: &str, values: &Map<String, Value>, lenient: bool) -> Result<()> {
        let def = self.m.require_type(t)?;
        if let Some(k) = values.keys().find(|k| !def.attributes.iter().any(|a| &a.name == *k)) {
            return Err(BaseError::invalid("attribute.unknown", "unknown attribute").with("type", t).with("attribute", k.clone()));
        }
        let mut cols = vec!["tenant_id".to_string(), "object_id".into(), "valid_from".into()];
        let mut params: Vec<Param> = vec![Box::new(self.tenant()), Box::new(id), Box::new(self.txn)];
        for a in &def.attributes {
            let given = values.get(&a.name).unwrap_or(&Value::Null);
            let v =
                if lenient && given.is_null() { i3cm_core::values::Val::Null } else { to_val(a, given).map_err(|e| e.with("type", t))? };
            cols.push(col(&a.name));
            params.push(param(&v, Col::of(&a.vt), a.list));
        }
        let ph: Vec<String> = (1..=cols.len()).map(|i| format!("${i}")).collect();
        let sql = format!("INSERT INTO {} ({}) VALUES ({})", type_table(def), cols.join(","), ph.join(","));
        self.tx.execute(&sql, &refs(&params)).await.map_err(db)?;
        Ok(())
    }

    /// New version of a type row with changed attributes and/or deletion mark.
    async fn version_type_row(&self, id: Uuid, t: &str, changes: &Map<String, Value>, deleted: Option<bool>) -> Result<()> {
        let def = self.m.require_type(t)?;
        let tb = type_table(def);
        let cur: Option<i64> = self
            .tx
            .query_opt(
                &format!("SELECT valid_from FROM {tb} WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL"),
                &[&self.tenant(), &id],
            )
            .await
            .map_err(db)?
            .map(|r| r.get(0));
        let Some(cur) = cur else {
            return Err(BaseError::invalid("type.not_attached", "type is not attached").with("type", t));
        };
        let mut params: Vec<Param> = vec![Box::new(self.tenant()), Box::new(id), Box::new(self.txn)];
        let mut sets: Vec<(String, String)> = vec![];
        for (k, v) in changes {
            let a =
                def.attributes.iter().find(|a| &a.name == k).ok_or_else(|| {
                    BaseError::invalid("attribute.unknown", "unknown attribute").with("type", t).with("attribute", k.clone())
                })?;
            let val = to_val(a, v).map_err(|e| e.with("type", t))?;
            params.push(param(&val, Col::of(&a.vt), a.list));
            sets.push((col(k), format!("${}", params.len())));
        }
        let del_expr = match deleted {
            Some(true) => "now()".to_string(),
            Some(false) => "NULL".to_string(),
            None => "deleted_at".to_string(),
        };
        if cur == self.txn {
            let mut assigns: Vec<String> = sets.iter().map(|(c, p)| format!("{c}={p}")).collect();
            assigns.push(format!("deleted_at={del_expr}"));
            let sql = format!("UPDATE {tb} SET {} WHERE tenant_id=$1 AND object_id=$2 AND valid_from=$3", assigns.join(","));
            self.tx.execute(&sql, &refs(&params)).await.map_err(db)?;
            return Ok(());
        }
        let mut cols = vec!["tenant_id".to_string(), "object_id".into(), "valid_from".into(), "deleted_at".into()];
        let mut exprs = vec!["tenant_id".to_string(), "object_id".into(), "$3".into(), del_expr];
        for a in &def.attributes {
            let c = col(&a.name);
            let e = sets.iter().find(|(x, _)| *x == c).map(|(_, p)| p.clone()).unwrap_or_else(|| c.clone());
            cols.push(c);
            exprs.push(e);
        }
        let sql = format!(
            "WITH old AS (UPDATE {tb} SET valid_to=$3 WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL RETURNING *) \
             INSERT INTO {tb} ({}) SELECT {} FROM old",
            cols.join(","),
            exprs.join(",")
        );
        self.tx.execute(&sql, &refs(&params)).await.map_err(db)?;
        Ok(())
    }

    /// The rows of the types of a deleted object get the mark too (a new version of each, or the
    /// row of this order changed): a deleted object holds no `@unique` value and no place in the
    /// index of one configuration per tenant. Values declared `@identifying` stay taken through
    /// the check at the end of the order ([`Exec::check_identifying`]).
    async fn mark_rows_deleted(&self, id: Uuid) -> Result<()> {
        let set: BTreeSet<String> = types_of(self.tx, self.tenant(), id, None).await?.into_keys().collect();
        for t in self.m.table_types(&set) {
            let tb = type_table(self.m.require_type(&t)?);
            let live = self
                .tx
                .query_opt(
                    &format!("SELECT 1 FROM {tb} WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL AND deleted_at IS NULL"),
                    &[&self.tenant(), &id],
                )
                .await
                .map_err(db)?
                .is_some();
            if live {
                self.version_type_row(id, &t, &Map::new(), Some(true)).await?;
            }
        }
        Ok(())
    }

    async fn version_state(&self, id: Uuid, delete: bool) -> Result<()> {
        self.new_state(id, delete, false).await
    }

    /// A new state row of `id` in this order: deleted (`delete`) and/or frozen (`freeze`), the
    /// rest as before.
    async fn new_state(&self, id: Uuid, delete: bool, freeze: bool) -> Result<()> {
        let t = self.tenant();
        let cur: i64 = self
            .tx
            .query_one("SELECT valid_from FROM object_state WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL", &[&t, &id])
            .await
            .map_err(db)?
            .get(0);
        let del = if delete { "now()" } else { "deleted_at" };
        let fz = if freeze { "true" } else { "frozen" };
        // a deleted object's work is not tried again: its attempts go (in an explicit transaction
        // at its end, `transactions::switch`: a rollback keeps them)
        if delete && self.ctx.order.transaction.is_none() {
            self.tx.execute("DELETE FROM failure_attempt WHERE tenant_id=$1 AND object_id=$2", &[&t, &id]).await.map_err(db)?;
        }
        if cur == self.txn {
            self.tx
                .execute(
                    &format!(
                        "UPDATE object_state SET deleted_at={del}, frozen={fz} WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL"
                    ),
                    &[&t, &id],
                )
                .await
                .map_err(db)?;
        } else {
            self.tx
                .execute(
                    &format!(
                        "WITH old AS (UPDATE object_state SET valid_to=$3 WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL RETURNING *) \
                         INSERT INTO object_state (tenant_id, object_id, deleted_at, frozen, valid_from) SELECT tenant_id, object_id, {del}, {fz}, $3 FROM old"
                    ),
                    &[&t, &id, &self.txn],
                )
                .await
                .map_err(db)?;
        }
        Ok(())
    }

    async fn set_type_entry(&self, id: Uuid, t: &str, implied: bool, deleted: bool) -> Result<()> {
        let tenant = self.tenant();
        // the original types of the object may change with it
        self.originals.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
        self.tx
            .execute("UPDATE object_type SET valid_to=$4 WHERE tenant_id=$1 AND object_id=$2 AND type_name=$3 AND valid_to IS NULL AND valid_from<$4", &[&tenant, &id, &t, &self.txn])
            .await
            .map_err(db)?;
        self.tx
            .execute(
                "INSERT INTO object_type (tenant_id, object_id, type_name, implied, deleted_at, valid_from) VALUES ($1,$2,$3,$4, CASE WHEN $5 THEN now() END, $6) \
                 ON CONFLICT (tenant_id, object_id, type_name, valid_from) DO UPDATE SET implied=EXCLUDED.implied, deleted_at=EXCLUDED.deleted_at",
                &[&tenant, &id, &t, &implied, &deleted, &self.txn],
            )
            .await
            .map_err(db)?;
        Ok(())
    }

    /// Objects that are parts ("part of") of the given whole.
    async fn parts_of(&self, whole: Uuid) -> Result<Vec<Uuid>> {
        if self.leaves.contains(&whole) {
            return Ok(vec![]);
        }
        crate::parts::live_parts(self.tx, self.m, self.tenant(), whole).await
    }

    /// The live parts of `id` over all levels with `id` first ([`crate::parts::Tree`]), level by
    /// level in one statement each.
    async fn parts_tree(&self, id: Uuid) -> Result<crate::parts::Tree> {
        if self.leaves.contains(&id) {
            return Ok(crate::parts::Tree::single(id));
        }
        crate::parts::tree(self.tx, self.m, self.tenant(), id, &self.leaves).await
    }

    /// End the kernel's records of rights and modules at deleted `id` (both ends,
    /// [`referenced::ENDED_WITH_OBJECT`]); every other link of a deleted object stays.
    async fn end_kernel_references(&self, id: Uuid) -> Result<()> {
        // one statement for all of them
        let ends: Vec<String> = self
            .m
            .catalog
            .references
            .iter()
            .filter(|r| referenced::ENDED_WITH_OBJECT.contains(&r.name.as_str()))
            .enumerate()
            .map(|(i, r)| {
                format!(
                    "e{i} AS (UPDATE {} SET valid_to=$3 WHERE tenant_id=$1 AND (a_id=$2 OR b_id=$2) AND valid_to IS NULL)",
                    ref_table(r)
                )
            })
            .collect();
        if ends.is_empty() {
            return Ok(());
        }
        let sql = format!("WITH {} SELECT 1", ends.join(", "));
        self.tx.execute(&sql, &[&self.tenant(), &id, &self.txn]).await.map_err(db)?;
        Ok(())
    }

    /// The `@weak` links that end with the objects `gone` one delete removes (the named object,
    /// its parts, what ends with it): those pointing at one of them (with `@mutual`, at either end)
    /// held by a live object that is not frozen. Called once all of `gone` is marked deleted, so a
    /// holder deleted along keeps its link, as all links of deleted objects do, whatever the order
    /// of the objects. The holder gets a version, as for an `unlink`, but without the caller's
    /// right to write it, also in a park room: its module declared the reference so (a later
    /// write of the order on the holder is checked as any). No `link` or `unlink` hook runs for
    /// it. A link pending in another open transaction is not current here (that transaction holds
    /// the target with its lock; see `check_pending_targets_at_end`); one pending in this order's
    /// own transaction ends like any. A frozen holder keeps its link (it protects nothing either).
    async fn end_weak_links(&mut self, gone: &[Uuid]) -> Result<()> {
        if gone.is_empty() {
            return Ok(());
        }
        let tenant = self.tenant();
        let own_tx = self.ctx.order.transaction;
        let weak: Vec<(String, bool)> = self.m.catalog.references.iter().filter(|r| r.weak).map(|r| (ref_table(r), r.mutual)).collect();
        for (tb, mutual) in weak {
            let at = if mutual { "(x.a_id = ANY($2) OR x.b_id = ANY($2))" } else { "x.b_id = ANY($2)" };
            let rows = self
                .tx
                .query(
                    &format!(
                        "SELECT x.id, s.object_id FROM {tb} x JOIN object_state s ON s.tenant_id=x.tenant_id \
                         AND s.object_id = CASE WHEN x.b_id = ANY($2) THEN x.a_id ELSE x.b_id END AND s.valid_to IS NULL AND s.deleted_at IS NULL AND NOT s.frozen \
                         WHERE x.tenant_id=$1 AND {at} AND x.valid_to IS NULL AND (x.pending_tx IS NULL OR x.pending_tx = $3) ORDER BY x.id"
                    ),
                    &[&tenant, &gone, &own_tx],
                )
                .await
                .map_err(db)?;
            if rows.is_empty() {
                continue;
            }
            let links: Vec<Uuid> = rows.iter().map(|r| r.get(0)).collect();
            let others: Vec<Uuid> = rows.iter().map(|r| r.get(1)).collect();
            let fresh: Vec<Uuid> = others.iter().copied().filter(|o| !self.locked.contains(o)).collect();
            self.kernel_ends = true;
            let locked = self.lock(&others).await;
            self.kernel_ends = false;
            locked?;
            self.weak.locked.extend(fresh);
            self.tx
                .execute(
                    &format!("UPDATE {tb} SET valid_to=$3 WHERE tenant_id=$1 AND id = ANY($2) AND valid_to IS NULL"),
                    &[&tenant, &links, &self.txn],
                )
                .await
                .map_err(db)?;
            for r in &rows {
                self.weak.holders.insert(r.get(0), r.get(1));
            }
            self.unlinked.extend(links);
            self.touched.extend(others);
        }
        Ok(())
    }

    /// Every current link of `id` over every reference, in one statement: (reference, the object
    /// at the other end, whether `id` holds the link), by reference in catalog order. The person
    /// who invited an agent, and the person of a delegation, are no neighbours of theirs (only
    /// links `id` holds count there).
    async fn neighbour_links(&self, id: Uuid) -> Result<Vec<(&RefDef, Uuid, bool)>> {
        Ok(self.neighbour_links_of(&[id]).await?.into_iter().map(|(_, r, o, h)| (r, o, h)).collect())
    }

    /// [`Self::neighbour_links`] of several objects in one statement: (the object, reference,
    /// the object at the other end, whether the object holds the link), by object in the order
    /// given and then by reference in catalog order. A link between two of them comes once for
    /// each; a link of an object to itself once.
    async fn neighbour_links_of(&self, ids: &[Uuid]) -> Result<Vec<(Uuid, &RefDef, Uuid, bool)>> {
        let refs = &self.m.catalog.references;
        if refs.is_empty() || ids.is_empty() {
            return Ok(vec![]);
        }
        let parts: Vec<String> = refs
            .iter()
            .enumerate()
            .map(|(k, r)| {
                let kept = [crate::agents::SPONSOR, crate::agents::DELEGATION_PERSON].contains(&r.name.as_str());
                let tb = ref_table(r);
                let held = format!("SELECT {k} AS k, a_id AS x, b_id AS o, true AS holds FROM {tb} WHERE tenant_id=$1 AND a_id = ANY($2) AND valid_to IS NULL");
                if kept {
                    held
                } else {
                    format!(
                        "{held} UNION ALL SELECT {k}, b_id, a_id, false FROM {tb} WHERE tenant_id=$1 AND b_id = ANY($2) AND a_id <> b_id AND valid_to IS NULL"
                    )
                }
            })
            .collect();
        let sql = format!("SELECT k, x, o, holds FROM ({}) u ORDER BY x, k", parts.join(" UNION ALL "));
        let rows = self.tx.query(&sql, &[&self.tenant(), &ids]).await.map_err(db)?;
        let pos: HashMap<Uuid, usize> = ids.iter().enumerate().map(|(i, x)| (*x, i)).rev().collect();
        let mut out: Vec<(Uuid, &RefDef, Uuid, bool)> =
            rows.iter().map(|row| (row.get::<_, Uuid>(1), &refs[row.get::<_, i32>(0) as usize], row.get(2), row.get(3))).collect();
        // stable: within one object the order of the statement (by reference) stays
        out.sort_by_key(|(x, ..)| pos.get(x).copied().unwrap_or(usize::MAX));
        Ok(out)
    }

    /// The objects at the other end of every current link of deleted `id`: (the wholes it is a
    /// part of, which get a version as any change of a part gives them; all others, which get
    /// none and whose cardinalities the end of the order checks without the deleted object).
    async fn delete_neighbours(&self, id: Uuid) -> Result<(Vec<Uuid>, Vec<Uuid>)> {
        let (mut wholes, mut others) = (vec![], vec![]);
        // the agents a person invited are settled with the person, not counted here
        for (r, other, holds) in self.neighbour_links(id).await? {
            if r.part_of && holds { wholes.push(other) } else { others.push(other) }
        }
        Ok((wholes, others))
    }

    /// Hold existing objects at lookup ends until commit (shared row lock: they cannot be deleted
    /// meanwhile) without giving them a version; they count for the cardinality checks at the
    /// end of the order. A write lock of someone else on them does not stop the link.
    /// The context was loaded before the order (and it may have waited for a lock): while it says
    /// the tenant hides nothing, ask again after each lock, so an object hidden meanwhile is not
    /// written or read as visible. A stale `true` only costs a lookup.
    async fn refresh_hides(&mut self) -> Result<()> {
        if !self.ctx.hides {
            self.ctx.hides = self.store.tenant_hides(self.tx, self.tenant()).await?;
        }
        Ok(())
    }

    pub(crate) async fn hold(&mut self, ids: &[Uuid], strict: bool) -> Result<()> {
        let mut want: Vec<Uuid> = ids.iter().copied().filter(|i| !self.new_objects.contains(i) && !self.locked.contains(i)).collect();
        want.sort();
        want.dedup();
        if want.is_empty() {
            return Ok(());
        }
        let tenant = self.tenant();
        // a lookup end with a cardinality is counted at the end of the order: two orders that
        // link to (or unlink from) the same object must not count side by side, so they take
        // the row exclusively (no new version, no lease check: a write lock of someone else
        // does not stop linking to the object); otherwise a shared hold keeps it alive
        let sql = if strict {
            "SELECT id, coalesce(last_txn, created_txn) FROM object WHERE tenant_id=$1 AND id = ANY($2) ORDER BY id FOR NO KEY UPDATE"
        } else {
            "SELECT id, coalesce(last_txn, created_txn) FROM object WHERE tenant_id=$1 AND id = ANY($2) ORDER BY id FOR SHARE"
        };
        let rows = self.tx.query(sql, &[&tenant, &want]).await.map_err(db)?;
        self.refresh_hides().await?;
        if rows.len() < want.len() {
            return Err(BaseError::not_found("object.not_found", "object not found"));
        }
        let versions: Vec<(Uuid, i64)> = rows.iter().map(|r| (r.get(0), r.get(1))).collect();
        self.not_newer(&versions).await?;
        self.ends.extend(want);
        Ok(())
    }

    /// Objects a later order committed while this one waited: if this order has not written
    /// anything yet, it takes a newer number and goes on; otherwise it repeats (`order.retry`),
    /// so a version or a link is never dated before the object it is about.
    async fn not_newer(&mut self, versions: &[(Uuid, i64)]) -> Result<()> {
        let newest = versions.iter().map(|v| v.1).max().unwrap_or(0);
        if newest > self.txn
            && self.locked.is_empty()
            && self.touched.is_empty()
            && self.new_objects.is_empty()
            && self.links.is_empty()
            && self.ends.is_empty()
        {
            let tenant = self.tenant();
            let old = self.txn;
            let new: i64 = self.tx.query_one("SELECT nextval('txn_seq')", &[]).await.map_err(db)?.get(0);
            self.tx.execute("UPDATE txn SET id=$3 WHERE tenant_id=$1 AND id=$2", &[&tenant, &old, &new]).await.map_err(db)?;
            self.tx.execute("UPDATE txn_audit SET txn=$3 WHERE tenant_id=$1 AND txn=$2", &[&tenant, &old, &new]).await.map_err(db)?;
            self.txn = new;
        }
        if let Some((id, _)) = versions.iter().find(|v| v.1 > self.txn) {
            return Err(BaseError::conflict("order.retry", "a later order changed this object first")
                .with("id", id.to_string())
                .hint("repeat the order (with the same Idempotency-Key)"));
        }
        Ok(())
    }

    /// Lock the objects of a link by the kind of their ends: the holder (and a datum target)
    /// get a version, a lookup target is only held.
    async fn lock_link(&mut self, def: &RefDef, a: Uuid, b: Uuid) -> Result<()> {
        if def.is_datum(Side::Target) {
            return self.lock(&[a, b]).await;
        }
        // in id order, as `lock` takes several objects, so two orders never wait crosswise
        let strict = def.target.min > 0 || def.target.max.is_some();
        if b < a {
            self.hold(&[b], strict).await?;
            self.lock(&[a]).await?;
        } else {
            self.lock(&[a]).await?;
            self.hold(&[b], strict).await?;
        }
        self.not_pending_deleted(b).await
    }

    /// The object whose content an operation writes, after the checks (exists, has a type with
    /// content, write right).
    async fn content_target(&mut self, id: &str) -> Result<Uuid> {
        let tenant = self.ctx.tenant;
        let id = self.resolve(id)?;
        self.lock(&[id]).await?;
        self.check_content_lease(&[id]).await?;
        // an autosave buffer taken as the version: still the same buffer, now under the row lock
        // that saves and autosaves take too; it goes in this transaction
        if let Some((obj, lease, sha)) = self.ctx.order.wopi_adopt.clone()
            && obj == id
            && self
                .tx
                .execute(
                    "DELETE FROM wopi_buffer WHERE tenant_id=$1 AND object_id=$2 AND lease_id=$3 AND sha256=$4",
                    &[&tenant, &id, &lease, &sha],
                )
                .await
                .map_err(db)?
                == 0
        {
            return Err(BaseError::conflict("wopi.buffer_gone", "the autosave buffer changed or went before it was taken"));
        }
        let (_, path) = self.live(id).await?;
        let set = types_of(self.tx, tenant, id, None).await?;
        let tables = self.m.table_types(&set.keys().cloned().collect());
        let t = tables
            .into_iter()
            .find(|t| self.m.type_def(t).map(|d| d.content.is_some()).unwrap_or(false))
            .ok_or_else(|| BaseError::invalid("type.no_such_part", "the object has no type with content"))?;
        if !self.new_objects.contains(&id) {
            let r = self.check_on(Art::Write, &t, &path, id).await;
            self.hidden(id, r).await?;
        }
        self.not_frozen(id, None).await?;
        Ok(id)
    }

    /// New content version of an object from a stored blob.
    async fn set_content(
        &mut self,
        id: &str,
        sha256: &str,
        media_type: &str,
        size: i64,
        filename: &Option<String>,
        staged: Option<&str>,
    ) -> Result<()> {
        let id = self.content_target(id).await?;
        self.insert_content(id, sha256, media_type, size, filename, staged).await
    }

    /// Write the content row; its trigger counts it in the tenant's blob and holds the blob's
    /// row, so the file is put in place (from `staged`, a staging id, if it is missing) while
    /// the collector cannot take it.
    async fn insert_content(
        &mut self,
        id: Uuid,
        sha256: &str,
        media_type: &str,
        size: i64,
        filename: &Option<String>,
        staged: Option<&str>,
    ) -> Result<()> {
        let tenant = self.ctx.tenant;
        let media_type = &normalize_media_type(media_type);
        // a version this order (or an earlier request of its transaction) wrote is replaced in
        // place: the object keeps one version per order, with the last content
        let replaced = self
            .tx
            .execute(
                "UPDATE content SET sha256=$4, media_type=$5, size=$6, filename=$7 WHERE tenant_id=$1 AND object_id=$2 AND valid_from=$3 AND valid_to IS NULL",
                &[&tenant, &id, &self.txn, &sha256, &media_type, &size, filename],
            )
            .await
            .map_err(db)?;
        if replaced == 0 {
            self.tx
                .execute(
                    "UPDATE content SET valid_to=$3 WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL",
                    &[&tenant, &id, &self.txn],
                )
                .await
                .map_err(db)?;
            self.tx
                .execute(
                    "INSERT INTO content (tenant_id, object_id, sha256, media_type, size, filename, valid_from) VALUES ($1,$2,$3,$4,$5,$6,$7)",
                    &[&tenant, &id, &sha256, &media_type, &size, filename, &self.txn],
                )
                .await
                .map_err(db)?;
        }
        let src = match (staged, self.store.files_opt()) {
            (Some(st), Some(fs)) => Some(fs.root().join("staging").join(st).join("data")),
            _ => None,
        };
        self.store.ensure_blob(tenant, sha256, size, src.as_deref())?;
        self.touched.insert(id);
        Ok(())
    }

    /// The model object of `sameRoomsAs` / `sameWholeAs`: it must be readable (or created in this
    /// order).
    async fn model_object(&self, m: &str) -> Result<Uuid> {
        let m = self.resolve(m)?;
        if !self.new_objects.contains(&m) && !self.store.readable_on(self.tx, self.ctx, m).await? {
            return Err(not_found(m));
        }
        Ok(m)
    }

    /// The rooms of `sameRoomsAs`: the rooms the model object lies in of its own (not through a
    /// whole), else the fallback room. Answers the rooms and those not to be named in an answer.
    async fn same_rooms(&self, sr: &SameRooms) -> Result<(Vec<Uuid>, Vec<Uuid>)> {
        let m = self.model_object(sr.of()).await?;
        let rooms: Vec<Uuid> = self
            .tx
            .query("SELECT room_id FROM object_room WHERE tenant_id=$1 AND object_id=$2 AND origin='' AND valid_to IS NULL ORDER BY valid_from, room_id", &[&self.tenant(), &m])
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect();
        if !rooms.is_empty() {
            return Ok((rooms.clone(), rooms));
        }
        match sr.fallback() {
            Some(f) => Ok((vec![self.resolve(f)?], vec![])),
            None => Err(BaseError::conflict("create.no_rooms", "the model object lies in no room of its own")),
        }
    }

    /// `sameWholeAs`: link the new object `id` to each whole of the model object, with the
    /// caller's rights, the whole never named in an answer. `planned`: the links laid out before
    /// the hooks ran ([`Exec::same_whole_links`]), made as the link hooks saw them.
    async fn same_whole(&mut self, id: Uuid, m: &str, planned: Option<std::result::Result<Vec<(String, Uuid)>, BaseError>>) -> Result<()> {
        let links = match planned {
            Some(p) => p?,
            None => {
                let m = self.model_object(m).await?;
                let mine: BTreeSet<String> = types_of(self.tx, self.tenant(), id, None).await?.into_keys().collect();
                self.same_whole_links(&mine, m).await?
            }
        };
        for (reference, w) in links {
            self.unnamed.insert(w);
            let r = self.link(&reference, &id.to_string(), &w.to_string(), &None).await;
            hide_ids(r, &[w])?;
        }
        Ok(())
    }

    /// The links `sameWholeAs` makes for a new object of types `mine` (with those they imply)
    /// after model object `m`: to each whole of `m`, over the same reference if the object can be
    /// a part over it, else over the one part reference that fits both. Reads only.
    pub(crate) async fn same_whole_links(&self, mine: &BTreeSet<String>, m: Uuid) -> Result<Vec<(String, Uuid)>> {
        let tenant = self.tenant();
        let refs = crate::parts::part_refs(self.m);
        let wholes: Vec<(String, Uuid)> = crate::parts::links(self.tx, self.m, tenant, By::Part, &[m], Other::Live, Valid::Current)
            .await?
            .into_iter()
            .map(|l| (refs[l.r].name.clone(), l.whole))
            .collect();
        let mut out = vec![];
        for (name, w) in wholes {
            let fits = self.m.ref_def(&name).is_some_and(|d| self.m.set_is_a(mine.iter(), &d.holder.type_name));
            let reference = if fits {
                name
            } else {
                let theirs: BTreeSet<String> = types_of(self.tx, tenant, w, None).await?.into_keys().collect();
                let cands: Vec<String> = self
                    .m
                    .catalog
                    .references
                    .iter()
                    .filter(|r| {
                        r.part_of
                            && r.target.type_name != ANY
                            && self.m.set_is_a(mine.iter(), &r.holder.type_name)
                            && self.m.set_is_a(theirs.iter(), &r.target.type_name)
                    })
                    .map(|r| r.name.clone())
                    .collect();
                match cands.as_slice() {
                    [one] => one.clone(),
                    _ => {
                        return Err(BaseError::invalid(
                            "create.no_part_reference",
                            "the new object cannot be a part of the model object's whole over one reference",
                        )
                        .with("reference", name));
                    }
                }
            };
            out.push((reference, w));
        }
        Ok(out)
    }

    /// Before a `create` with `sameWholeAs` runs with its hooks: the id the new object will get
    /// and the links to the model object's wholes it will make (or the error that would give,
    /// raised when the operation reaches its wholes; also when the model object cannot be resolved
    /// or read). `None` for any other operation.
    pub(crate) async fn plan_same_whole(&self, op: &Op) -> Result<Option<Reserved>> {
        let Op::Create { types, same_whole_as: Some(m), .. } = op else { return Ok(None) };
        // a model object that cannot be resolved or read: the error is reserved as well, so the
        // operation raises it and never recomputes links without the hooks that watch them
        let m = match self.model_object(m).await {
            Ok(m) => m,
            Err(e) if e.kind == i3cm_core::ErrorKind::Internal => return Err(e),
            Err(e) => return Ok(Some((Uuid::new_v4(), Err(e)))),
        };
        let explicit: BTreeSet<String> = types.keys().filter(|t| self.m.type_def(t).is_some()).cloned().collect();
        let mine = self.m.implied_closure_in(&explicit, &self.ctx.inactive);
        let links = self.same_whole_links(&mine, m).await;
        // a failure to read is the order's own: not deferred
        if let Err(e) = &links
            && e.kind == i3cm_core::ErrorKind::Internal
        {
            return Err(e.clone());
        }
        Ok(Some((Uuid::new_v4(), links)))
    }

    /// The parts a `delete` takes along (the object named not among them), and those that run
    /// the delete hooks of modules of `watching` ([`cascade_fires`]), for those hooks before the
    /// delete runs. Reads only.
    pub(crate) async fn cascade_parts(&self, op: &Op, watching: &BTreeSet<String>) -> Result<(BTreeSet<Uuid>, Vec<CascadePart>)> {
        let Op::Delete { id } = op else { return Ok(Default::default()) };
        let Ok(id) = self.resolve(id) else { return Ok(Default::default()) };
        let tree = self.parts_tree(id).await?;
        let fired = self.cascade_plan(id, &tree, watching).await?;
        Ok((tree.order.iter().copied().filter(|x| *x != id).collect(), fired))
    }

    /// The parts of `tree` (not `id`, the object deleted) that run delete hooks of modules of
    /// `watching` ([`cascade_fires`]): the types are read in one batch, only of parts that hang
    /// at their wholes over a reference foreign to some watching module (a cascade within one
    /// module reads nothing more).
    async fn cascade_plan(&self, id: Uuid, tree: &crate::parts::Tree, watching: &BTreeSet<String>) -> Result<Vec<CascadePart>> {
        if watching.is_empty() {
            return Ok(vec![]);
        }
        let mut seen = BTreeSet::new();
        let ask: Vec<Uuid> = tree
            .order
            .iter()
            .copied()
            .filter(|x| *x != id && seen.insert(*x) && cascade_may_fire(&tree.via(*x).collect(), watching))
            .collect();
        if ask.is_empty() {
            return Ok(vec![]);
        }
        let mut types = crate::read::types_of_many(self.tx, self.tenant(), &ask).await?;
        Ok(ask
            .into_iter()
            .filter_map(|p| {
                let types: Vec<String> = types.remove(&p).map(|t| t.into_keys().collect()).unwrap_or_default();
                let modules = cascade_fires(&types, &tree.via(p).collect(), watching);
                (!modules.is_empty()).then_some(CascadePart { id: p, types, modules })
            })
            .collect())
    }

    /// The parts of a delete (`all`, the object `id` named among them) that are kernel objects
    /// with delete rules of their own: a group, membership or assignment (they end only with
    /// `grant` or their room, group or account) is refused as a part (`partOf.kernel_object`),
    /// and an account among the parts is held to the rules of deleting it by name (an approved or
    /// running deployment, a host's controller account). Rooms, save conflicts, compartments and
    /// objects the module sync manages never become parts over a module's reference (refused at
    /// the link). One read of the parts' types.
    async fn check_kernel_parts(&self, id: Uuid, all: &[Uuid]) -> Result<()> {
        if self.ctx.subject.kernel() {
            return Ok(());
        }
        let parts: Vec<Uuid> = all.iter().copied().filter(|x| *x != id).collect();
        if parts.is_empty() {
            return Ok(());
        }
        let tenant = self.tenant();
        let types = crate::read::types_of_many(self.tx, tenant, &parts).await?;
        for x in &parts {
            let Some(t) = types.get(x) else { continue };
            if let Some(g) = GRANT_TYPES.iter().find(|g| self.m.set_is_a(t.keys(), g)) {
                return Err(kernel_part(g));
            }
            if self.m.set_is_a(t.keys(), "base:Account") && !self.new_objects.contains(x) {
                if let Some(d) = self.store.active_deployment_of(self.tx, tenant, Some(*x)).await? {
                    return Err(crate::hosts::deployment_active(d));
                }
                if crate::hosts::is_host_account(self.tx, self.m, tenant, *x).await? {
                    return Err(kernel_part("base:Account"));
                }
            }
        }
        Ok(())
    }

    /// Link `from` to `to` over `reference` (operation `link` without `replace`).
    async fn link(&mut self, reference: &str, from: &str, to: &str, rank: &Option<i32>) -> Result<()> {
        self.link_as(reference, from, to, rank, false, None).await
    }

    /// The links a `link` with `replace` ends: at each end of `def` with a maximum that is
    /// reached (the holder side at `a`, the target side at `b`), the links counted there (to live
    /// objects, as [`Exec::count_end`] counts them), as (link, holder, target) by link id. Reads
    /// only.
    pub(crate) async fn full_end_links(&self, def: &RefDef, a: Uuid, b: Uuid) -> Result<Vec<(Uuid, Uuid, Uuid)>> {
        let mut out: BTreeMap<Uuid, (Uuid, Uuid)> = BTreeMap::new();
        for (side, end, x) in [(Side::Holder, &def.holder, a), (Side::Target, &def.target, b)] {
            let Some(max) = end.max else { continue };
            if self.count_end(def, side, x).await? < max as i64 {
                continue;
            }
            let (this, other) = match side {
                Side::Holder => ("a_id", "b_id"),
                Side::Target => ("b_id", "a_id"),
            };
            let sql = format!(
                "SELECT x.id, x.a_id, x.b_id FROM {} x JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.{other} AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                 WHERE x.tenant_id=$1 AND x.{this}=$2 AND x.valid_to IS NULL",
                ref_table(def)
            );
            for r in self.tx.query(&sql, &[&self.tenant(), &x]).await.map_err(db)? {
                out.insert(r.get(0), (r.get(1), r.get(2)));
            }
        }
        Ok(out.into_iter().map(|(l, (a, b))| (l, a, b)).collect())
    }

    /// The links a `link` with `replace` would end now (see [`Exec::full_end_links`]), as
    /// (reference, link, holder, target), for its hooks before it runs; none for any other
    /// operation, for `base:Room.parent`, and where the operation refuses anyway (an unknown
    /// reference or object). Reads only.
    pub(crate) async fn replace_plan(&self, op: &Op) -> Result<Vec<(String, Uuid, Uuid, Uuid)>> {
        let Op::Link { reference, from, to, replace: true, .. } = op else { return Ok(vec![]) };
        let Some(def) = self.m.ref_def(reference) else { return Ok(vec![]) };
        if def.name == ROOM_PARENT || def.seat.is_some() {
            return Ok(vec![]);
        }
        let (Ok(a), Ok(b)) = (self.resolve(from), self.resolve(to)) else { return Ok(vec![]) };
        let links = self.full_end_links(def, a, b).await?;
        // the rights of ending each of them, before any hook hears of it: a link the caller may
        // not end is refused here, at an other end it cannot read as `link.replace_refused`
        let tenant = self.tenant();
        for (_, ha, hb) in &links {
            let (Ok((_, pa)), Ok((_, pb))) = (self.live(*ha).await, self.live(*hb).await) else { continue };
            let ta = types_of(self.tx, tenant, *ha, None).await?;
            let tb = types_of(self.tx, tenant, *hb, None).await?;
            if let Err(e) = self.check_link_rights(def, (*ha, &pa, &ta), (*hb, &pb, &tb), true).await {
                // a refusal the protection caused is `room.protected`, as for `unlink`
                let e = protected_refusal(e, self.ctx.subject.take_protect_hit());
                let other = if *ha == a { *hb } else { *ha };
                return Err(self.at_other_end(other, e, replace_refused()).await);
            }
        }
        Ok(links.into_iter().map(|(l, a, b)| (def.name.clone(), l, a, b)).collect())
    }

    /// `e`, a refusal of ending a link whose other end (not named by the operation) is `other`:
    /// when the caller cannot read `other`, `generic` instead, which names nothing (see
    /// [`generic_refusal`]); otherwise `e`.
    async fn at_other_end(&self, other: Uuid, e: BaseError, generic: BaseError) -> BaseError {
        // a fault of the kernel, or a collision with another order (the database transaction
        // may be aborted: nothing more is asked), stays as it is; nothing to hide at a new object
        if e.kind == i3cm_core::ErrorKind::Internal || self.new_objects.contains(&other) {
            return e;
        }
        if crate::transactions::is_transient(&e) {
            return generic_refusal(e, generic);
        }
        match self.store.readable_on(self.tx, self.ctx, other).await {
            Ok(true) => e,
            // unreadable, or not to be asked (the database transaction failed): named nowhere
            Ok(false) | Err(_) => generic_refusal(e, generic),
        }
    }

    /// Link `from` to `to` over `reference` (operation `link`). With `replace`, the links at a
    /// full end are ended as by `unlink` once the new link is written (so a part that lies only
    /// through its whole is never left without a room in between); `planned`: the links the
    /// hooks of module code were told would end.
    async fn link_as(
        &mut self,
        reference: &str,
        from: &str,
        to: &str,
        rank: &Option<i32>,
        replace: bool,
        planned: Option<BTreeSet<Uuid>>,
    ) -> Result<()> {
        let tenant = self.tenant();
        let def = self
            .m
            .ref_def(reference)
            .ok_or_else(|| BaseError::invalid("reference.unknown", "unknown reference").with("reference", reference))?
            .clone();
        self.check_managed([&def.holder.type_name])?;
        let a = self.resolve(from)?;
        let b = self.resolve(to)?;
        // a reference derived from seats is the kernel's; seat groups are the kernel's
        if def.seat.is_some() && !self.ctx.subject.kernel() {
            return Err(derived_error(&def.name));
        }
        if [MEMBERSHIP_GROUP, MEMBERSHIP_MEMBER, ASSIGNMENT_HOLDER].contains(&def.name.as_str()) {
            self.check_seat_link(&def.name, b).await?;
        }
        if def.name == ROOM_PARENT {
            // a room a module registered is moved by the module sync only
            self.check_managed_object(a).await?;
            // the parent of a room is where it lies: linking it moves the room (both ends
            // are rooms; anything else is refused like any end of the wrong type)
            for x in [a, b] {
                if !types_of(self.tx, tenant, x, None).await?.contains_key(ROOM) {
                    return Err(BaseError::invalid("reference.wrong_type", "both ends of a room's parent link are rooms")
                        .with("reference", reference)
                        .with("type", ROOM));
                }
            }
            let r = self.move_room(a, b).await;
            self.at_room(b, r).await?;
            if let Some(rid) = self.parent_link_id(a, b).await?
                && !self.links.contains(&rid)
            {
                self.links.push(rid);
            }
            return Ok(());
        }
        if def.part_of {
            // one sorted batch first (no b-before-a), then parts that turned up meanwhile
            let mut first = self.with_parts(a).await?;
            first.push(b);
            self.lock(&first).await?;
            self.lock_parts(&[a], false).await?;
        } else {
            self.lock_link(&def, a, b).await?;
        }
        // again under the lock of the target: a group adopted as a seat by an order this one
        // waited for is a seat group now
        if [MEMBERSHIP_GROUP, MEMBERSHIP_MEMBER, ASSIGNMENT_HOLDER].contains(&def.name.as_str()) {
            self.check_seat_link(&def.name, b).await?;
        }
        // nothing new points at a deleted object (read under the lock: a delete that committed
        // meanwhile is seen)
        self.not_deleted_target(b).await?;
        let (rooms_a, pa) = self.live(a).await?;
        let (rooms_b, pb) = self.live(b).await?;
        // an existing object put into the rooms of a whole must be readable (as `place`)
        if def.part_of && !self.new_objects.contains(&a) && !self.store.readable_on(self.tx, self.ctx, a).await? {
            return Err(not_found(a));
        }
        let ta = types_of(self.tx, tenant, a, None).await?;
        let tb = types_of(self.tx, tenant, b, None).await?;
        if !self.m.set_is_a(ta.keys(), &def.holder.type_name) {
            return Err(BaseError::invalid("reference.wrong_type", "holder lacks the required type")
                .with("reference", reference)
                .with("type", def.holder.type_name.clone()));
        }
        if !self.m.set_is_a(tb.keys(), &def.target.type_name) {
            return Err(BaseError::invalid("reference.wrong_type", "target lacks the required type")
                .with("reference", reference)
                .with("type", def.target.type_name.clone()));
        }
        if def.name == ASSIGNMENT_HOLDER && !self.new_objects.contains(&a) {
            return Err(assignment_fixed());
        }
        // a kernel object with delete rules of its own never becomes a part over a module's
        // reference: deleting the whole would delete it without them
        if def.part_of && !def.name.starts_with("base:") && !self.ctx.subject.kernel() {
            self.check_not_kernel_part(a, &ta).await?;
        }
        self.check_operator_holder(&def.name, a, b, &tb).await?;
        if is_membership_end(&def.name) && !self.new_objects.contains(&a) {
            return Err(membership_fixed());
        }
        let r = self.check_link_rights(&def, (a, &pa, &ta), (b, &pb, &tb), false).await;
        let r = self.hidden(a, r).await;
        let r = if def.is_datum(Side::Target) { self.hidden(b, r).await } else { r };
        r?;
        self.check_folder_link(&def, a, b, &ta, &tb).await?;
        // a room end of a placement rule or assurance: only the module's carrier (also a link
        // `sameWholeAs` makes)
        self.check_room_end(&def.name).await?;
        // adding a member to a group: the limits of granting for what the group gives
        if def.name == MEMBERSHIP_GROUP && !self.limits_checked.contains(&b) {
            self.check_membership_limits(b, false).await?;
            self.limits_checked.insert(b);
        }
        self.not_frozen(a, None).await?;
        if def.is_datum(Side::Target) {
            self.not_frozen(b, None).await?;
        }
        // `replace`: the links at a full end are ended with this step (read under the locks of
        // the link; the ones the hooks were told, or the link is refused)
        let replaced = if replace { self.full_end_links(&def, a, b).await? } else { vec![] };
        if let Some(told) = planned
            && replaced.iter().map(|(l, _, _)| *l).collect::<BTreeSet<Uuid>>() != told
        {
            return Err(BaseError::conflict(
                "link.replace_changed",
                "the links a replacing link ends changed while the hooks of module code ran",
            )
            .with("reference", def.name.clone()));
        }
        // an end with an upper bound is checked at once: a link past it is refused here, not
        // only at the end of the order, so nothing later in the order (a hook that reads "the
        // one target" of an end) sees more links than the end allows; to replace a link, end
        // the old one first, or link with `replace`
        for (side, end, x) in [(Side::Holder, &def.holder, a), (Side::Target, &def.target, b)] {
            let Some(max) = end.max else { continue };
            let n = self.count_end(&def, side, x).await?;
            if n >= max as i64 && !replace {
                // a whole taken from a model object is not named (as at the end of the order)
                let e = BaseError::conflict("integrity.violated", "the end state violates integrity rules");
                if self.unnamed.contains(&x) {
                    return Err(e.with("unnamed", "1").with("violations", json!([])));
                }
                return Err(e.with(
                    "violations",
                    json!([{"error_id": "cardinality.violated", "object": x, "end": end.end, "reference": def.name, "count": n + 1, "min": end.min, "max": end.max}]),
                ));
            }
        }
        // an existing object attached to a whole that gets frozen in this order is frozen
        // with it; whether it may be is checked at the end of the order (in any order of
        // link and freeze)
        if def.part_of && !self.new_objects.contains(&a) {
            self.to_freeze.attached.entry(a).or_insert_with(|| pa.to_vec());
        }
        // a part lies where its whole lies: attaching an object that existed before the
        // order needs `place` in each room of the whole it does not lie in yet; checked
        // before anything is written
        let follow = def.part_of && rooms_b.iter().any(|r| !rooms_a.contains(r));
        if def.part_of {
            // a part lies where its whole lies: it does not cross between the tree, a park room
            // and a person's personal room (an object without a room of its own yet takes the
            // whole's), and into a personal room only settings follow
            if !rooms_a.is_empty() {
                let (from, to) = (self.zones_of_objects(&[a]).await?, self.zones_of_objects(&[b]).await?);
                self.check_park_boundary(from, to, a).await?;
            }
            let own = self.personal_of_objects(&[b]).await?;
            if !own.is_empty() {
                for x in self.with_parts(a).await? {
                    let explicit: Vec<String> =
                        types_of(self.tx, tenant, x, None).await?.into_iter().filter(|(_, imp)| !*imp).map(|(t, _)| t).collect();
                    for room in &own {
                        self.check_personal(*room, &explicit, x).await?;
                    }
                }
            }
        }
        if follow {
            // an object of this order needs no `place` there (its `create` serves); blocks on
            // `place` still count
            let new = self.new_objects.contains(&a);
            for r in rooms_b.iter().filter(|r| !rooms_a.contains(r)) {
                let path = anc_path(self.tx, tenant, *r).await?;
                if new {
                    self.check_placing_blocks(a, Art::Place, &one(&path)).await?;
                } else {
                    self.check_placing(a, Art::Place, &path).await?;
                }
            }
            let all = self.with_parts(a).await?;
            self.check_content_lease(&all).await?;
        }
        // parts of the same type (a task in a task) nest at most as deep as rights reach
        // an object new in this order has no parts of its own yet
        let part = (!self.new_objects.contains(&a)).then_some(a);
        if def.part_of && !self.store.part_depth_ok(self.tx, tenant, &def, part, b).await? {
            return Err(part_too_deep(&def));
        }
        // an object is filed in a folder once: filing it again changes nothing (under the lock
        // of the link)
        if def.name == i3cm_core::catalog::FOLDER_ITEMS
            && let Some(row) = self
                .tx
                .query_opt(
                    &format!("SELECT id FROM {} WHERE tenant_id=$1 AND a_id=$2 AND b_id=$3 AND valid_to IS NULL LIMIT 1", ref_table(&def)),
                    &[&tenant, &a, &b],
                )
                .await
                .map_err(db)?
        {
            self.links.push(row.get(0));
            return Ok(());
        }
        let rid = Uuid::new_v4();
        self.tx
            .execute(
                &format!("INSERT INTO {} (tenant_id, id, a_id, b_id, rank, valid_from) VALUES ($1,$2,$3,$4,$5,$6)", ref_table(&def)),
                &[&tenant, &rid, &a, &b, rank, &self.txn],
            )
            .await
            .map_err(db)?;
        // the links a replacing link ends, each as `unlink` ends it (rights, frozen objects,
        // versions, the rooms of parts): after the new link is written, so a part that lies only
        // through its whole follows the new whole's rooms instead of being left in none (the
        // check for a part left without a room applies to that state)
        for (lid, ha, hb) in &replaced {
            // the object named is an end of each of them and was read above; a refusal at the
            // other end, which the caller may not be able to read, names nothing of it
            self.pre_checked = true;
            let end = Op::Unlink { reference: Some(def.name.clone()), id: lid.to_string(), end: None, target: None };
            if let Err(e) = Box::pin(self.apply(&end)).await {
                let other = if *ha == a { *hb } else { *ha };
                return Err(self.at_other_end(other, e, replace_refused()).await);
            }
        }
        if def.part_of {
            // `b` has a part now
            self.leaves.remove(&b);
            self.sync_whole(a).await?;
        }
        // a sub-folder lies where its parent folder lies, and moves with it: a new one, and an
        // existing one hung under a parent (its own placements where it now lies through the
        // parent end; those in other rooms stay)
        if def.name == FOLDER_PARENT && !ta.contains_key(ROOM) {
            self.drop_own_placements_below(a).await?;
        }
        self.links.push(rid);
        self.touched.insert(a);
        if def.is_datum(Side::Target) {
            self.touched.insert(b)
        } else {
            self.ends.insert(b)
        };
        // an object linked to the room that serves it: the references derived from its seats
        Box::pin(self.served_changed(a, Some(&def.name), None)).await
    }

    /// Create object `id` with `types` in `rooms` (each needs create there), the first room
    /// being where an assignment or a room lies.
    async fn create_in(&mut self, id: Uuid, rooms: &[Uuid], types: &BTreeMap<String, Map<String, Value>>) -> Result<()> {
        self.create_as(id, rooms, types, None).await
    }

    /// [`Exec::create_in`]; `explicit` for a clone: the types attached of their own (`types` then
    /// holds the values per type part, implied ones too), a required value may stay empty until
    /// the end state, and `@autoFreeze` does not freeze the clone.
    async fn create_as(
        &mut self,
        id: Uuid,
        rooms: &[Uuid],
        types: &BTreeMap<String, Map<String, Value>>,
        explicit: Option<&BTreeSet<String>>,
    ) -> Result<()> {
        let tenant = self.tenant();
        let clone = explicit.is_some();
        let room = *rooms.first().ok_or_else(|| BaseError::internal("create without a room"))?;
        // an assignment at a park room is reserved, before it is a write there (any type
        // that is one or brings one counts)
        let bringing: BTreeSet<String> = match explicit {
            Some(e) => e.clone(),
            None => types.keys().filter(|t| self.m.type_def(t).is_some()).cloned().collect(),
        };
        let brought = self.m.implied_closure_in(&bringing, &self.ctx.inactive);
        self.check_managed(&brought)?;
        self.check_failure_types(&brought)?;
        self.check_case_types(&brought)?;
        // a room lies in one parent, an assignment in one room
        if rooms.len() > 1 && (self.m.set_is_a(&brought, ASSIGNMENT) || brought.contains(ROOM)) {
            return Err(BaseError::invalid("create.one_room", "a room or an assignment lies in exactly one room"));
        }
        if self.m.set_is_a(&brought, ASSIGNMENT) {
            self.check_park_grant(room).await?;
        }
        let mut paths = vec![];
        for r in rooms {
            self.hold_target_room(*r).await?;
            paths.push(one(&anc_path(self.tx, tenant, *r).await?));
        }
        if types.is_empty() && !clone {
            return Err(BaseError::invalid("order.no_types", "an object needs at least one type"));
        }
        let explicit: BTreeSet<String> = match explicit {
            Some(e) => e.clone(),
            None => types.keys().cloned().collect(),
        };
        if !self.ctx.subject.kernel() {
            for module in self.parks_of_rooms(rooms).await? {
                self.check_park_types(&module, &explicit)?;
            }
        }
        // a person's personal room: the person's settings only, one per module
        for own in self.personal_of_rooms(rooms).await? {
            self.check_personal(own, &explicit, id).await?;
        }
        // and settings nowhere else
        self.check_settings_personal(rooms, &brought).await?;
        for t in &explicit {
            if self.m.require_type(t)?.is_abstract {
                return Err(BaseError::invalid("type.abstract", "abstract types cannot be attached").with("type", t.clone()));
            }
            self.active(t)?;
        }
        let closure = self.m.implied_closure_in(&explicit, &self.ctx.inactive);
        let tables = self.m.table_types(&closure);
        let values = self.distribute(types, &tables)?;
        self.check_seat_values(&values)?;
        // a clone takes `compartment` over from its source (what the operation gives is checked
        // when the clone is laid out)
        if !clone {
            self.check_folder_values(id, &values, true).await?;
        }
        let mut need: BTreeSet<&String> = explicit.iter().collect();
        need.extend(values.keys());
        for path in &paths {
            for t in &need {
                self.check_part(create_art(t), t, &closure, path)?;
            }
        }
        if self.m.set_is_a(&closure, ASSIGNMENT) {
            if explicit.len() > 1 || !explicit.contains(ASSIGNMENT) {
                return Err(BaseError::invalid("assignment.alone", "an assignment carries no other type"));
            }
            let v = values.get(ASSIGNMENT).cloned().unwrap_or_default();
            let profile = v
                .get("profile")
                .and_then(Value::as_str)
                .ok_or_else(|| BaseError::invalid("value.required", "an assignment names its profile").with("attribute", "profile"))?;
            let profile_rooms = v.get("profileRooms").and_then(Value::as_bool).unwrap_or(false);
            self.check_new_grant(id, &grants::Grant { profile: profile.to_string(), room, profile_rooms }).await?;
        }
        self.tx
            .execute(
                "INSERT INTO object (tenant_id, id, created_by, created_txn) VALUES ($1,$2,$3,$4)",
                &[&tenant, &id, &self.ctx.me(), &self.txn],
            )
            .await
            .map_err(db)?;
        self.leaves.insert(id);
        self.tx
            .execute("INSERT INTO object_state (tenant_id, object_id, valid_from) VALUES ($1,$2,$3)", &[&tenant, &id, &self.txn])
            .await
            .map_err(db)?;
        for r in rooms {
            self.tx
                .execute(
                    "INSERT INTO object_room (tenant_id, object_id, room_id, origin, valid_from) VALUES ($1,$2,$3,'',$4)",
                    &[&tenant, &id, r, &self.txn],
                )
                .await
                .map_err(db)?;
        }
        for t in &closure {
            self.set_type_entry(id, t, !explicit.contains(t), false).await?;
        }
        let empty = Map::new();
        for t in &tables {
            self.insert_type_row_as(id, t, values.get(t).unwrap_or(&empty), clone).await?;
        }
        self.new_objects.insert(id);
        self.touched.insert(id);
        self.searched.insert(id);
        // created with an `@autoFreeze` type: frozen at the end of the order, without the
        // right `freeze` (not a clone: it is frozen only by an explicit `freeze`)
        if !clone && self.m.auto_freezes(closure.iter()) {
            self.to_freeze.marked.insert(id);
            self.to_freeze.protected_at.insert(id, self.ctx.subject.protected.clone());
        }
        // a room lies in its parent: the room it is created in
        if closure.contains(ROOM) {
            // after a move of an ancestor committed, not before: its subtree is rewritten
            // without this room otherwise
            self.lock_room_tree().await?;
            self.anc_insert(id, room).await?;
            self.set_parent_link(id, room).await?;
            if self.m.set_is_a(&closure, i3cm_core::catalog::FOLDER) {
                self.sync_coincident_parent(id).await?;
            }
        }
        Ok(())
    }

    /// Apply operation `op`. What the order found visible (`seen`) is forgotten before
    /// and after an operation that can change it, also when its read check ran already before the
    /// hooks of module code (the `before` hooks' own operations may have filled it since) and
    /// whatever the operation applied in between (operations it applies in turn, a cascade).
    ///
    /// A `rights.denied` that only a protected room caused is answered as `room.protected`.
    pub(crate) async fn apply(&mut self, op: &Op) -> Result<()> {
        let changes = forget_seen(self.m, op, &mut self.seen);
        // a protected room noted by an enclosing operation is kept for it
        let outer = self.ctx.subject.take_protect_hit();
        let r = self.apply_op(op).await;
        if changes {
            self.seen.clear();
        }
        let hit = self.ctx.subject.take_protect_hit();
        match r {
            Ok(()) => {
                self.ctx.subject.restore_protect_hit(outer);
                Ok(())
            }
            // only a refusal the protection caused in this operation's last refused check
            Err(e) => Err(protected_refusal(e, hit)),
        }
    }

    async fn apply_op(&mut self, op: &Op) -> Result<()> {
        let tenant = self.tenant();
        check_delegated_op(self.m, self.ctx, op)?;
        // checked already before the hooks of module code ran (only for this operation)
        if !std::mem::take(&mut self.pre_checked) {
            check_visible(self.store, self.tx, self.ctx, &self.local, &self.new_objects, &mut self.seen, op).await?;
        }
        self.check_delegated(op).await?;
        match op {
            Op::Clone { .. } => {
                for step in self.clone_plan(op).await? {
                    self.clone_one(&step).await?;
                }
            }
            Op::CloneOne { step } => self.clone_one(step).await?,
            Op::Seat { room, seat, holder } => Box::pin(self.seat_op(room, seat, holder, true)).await?,
            Op::Unseat { room, seat, holder } => Box::pin(self.seat_op(room, seat, holder, false)).await?,
            Op::Adopt { room, seat, group } => Box::pin(self.adopt_op(room, seat, group)).await?,
            Op::Create { local, room, types, same_rooms_as, same_whole_as } => {
                // a `sameWholeAs` laid out before its hooks: the id and links they saw
                let planned = match (same_whole_as, self.reserved.take()) {
                    (Some(_), Some(Prepared::SameWhole(r))) => Some(r),
                    _ => None,
                };
                let id = planned.as_ref().map_or_else(Uuid::new_v4, |(id, _)| *id);
                if let Some(l) = local
                    && self.local.insert(l.clone(), id).is_some()
                {
                    return Err(BaseError::invalid("order.duplicate_ref", "local reference used twice").with("ref", l.clone()));
                }
                // the rooms: given, those of a model object (never named in an answer), or the root
                let (rooms, hidden) = match (room, same_rooms_as) {
                    (Some(_), Some(_)) => {
                        return Err(BaseError::invalid("create.room_and_same_rooms", "give either `room` or `sameRoomsAs`, not both"));
                    }
                    (_, Some(sr)) => self.same_rooms(sr).await?,
                    (Some(r), None) => (vec![self.resolve(r)?], vec![]),
                    (None, None) => (vec![self.ctx.root], vec![]),
                };
                self.unnamed.extend(hidden.iter().copied());
                if let Some(k) = types
                    .get(ROOM)
                    .and_then(|v| v.get(i3cm_core::catalog::ROOM_KIND_ATTR))
                    .and_then(Value::as_str)
                    .filter(|k| !k.is_empty())
                {
                    let folder = self.m.set_is_a(
                        &self.m.implied_closure_in(&types.keys().cloned().collect(), &self.ctx.inactive),
                        i3cm_core::catalog::FOLDER,
                    );
                    self.check_room_kind(id, k, folder, true).await?;
                }
                let mut r = self.create_in(id, &rooms, types).await;
                if room.is_some() {
                    r = self.at_room(rooms[0], r).await;
                }
                hide_ids(r, &hidden)?;
                if types.keys().any(|t| self.m.folder_type(t).is_some()) {
                    self.create_compartments(id).await?;
                }
                self.mark_module_origin(id, types).await?;
                if let Some(m) = same_whole_as {
                    self.same_whole(id, m, planned.map(|(_, l)| l)).await?;
                }
            }
            Op::Update { id, types } => {
                let id = self.resolve(id)?;
                self.check_managed(types.keys())?;
                self.check_failure_types(types.keys())?;
                // the kind a room has already (or none for a room without one) changes nothing:
                // dropped; an update that is left with no value (none given, empty types, only
                // the kind the room has) writes no version and needs no right beyond reading the
                // object (checked before the operation)
                let kind_given = |v: &Value| v.as_str().filter(|k| !k.is_empty()).map(str::to_string);
                // (a value refused is refused below, after the object is found live)
                let set = types_of(self.tx, tenant, id, None).await?;
                if let Ok(mut values) = self.distribute(types, &self.m.table_types(&set.keys().cloned().collect())) {
                    if let Some(k) = values.get(ROOM).and_then(|c| c.get(i3cm_core::catalog::ROOM_KIND_ATTR)).map(kind_given)
                        && set.contains_key(ROOM)
                        && self.room_kind_of(id).await? == k
                        && let Some(c) = values.get_mut(ROOM)
                    {
                        c.remove(i3cm_core::catalog::ROOM_KIND_ATTR);
                        if c.is_empty() {
                            values.remove(ROOM);
                        }
                    }
                    if values.is_empty() {
                        self.live(id).await?;
                        return Ok(());
                    }
                }
                self.lock(&[id]).await?;
                let (_, path) = self.live(id).await?;
                let set = types_of(self.tx, tenant, id, None).await?;
                let tables = self.m.table_types(&set.keys().cloned().collect());
                let mut values = self.distribute(types, &tables)?;
                if let Some(k) = values.get(ROOM).and_then(|c| c.get(i3cm_core::catalog::ROOM_KIND_ATTR)).map(kind_given)
                    && set.contains_key(ROOM)
                    && self.room_kind_of(id).await? == k
                    && let Some(c) = values.get_mut(ROOM)
                {
                    c.remove(i3cm_core::catalog::ROOM_KIND_ATTR);
                    if c.is_empty() {
                        values.remove(ROOM);
                    }
                }
                self.check_folder_values(id, &values, self.new_objects.contains(&id)).await?;
                if values.keys().any(|t| GRANT_TYPES.iter().any(|g| self.m.is_a(t, g) || t == g)) {
                    let r = self.check_seat_object(id, &set).await;
                    self.hidden(id, r).await?;
                }
                // giving a room its kind needs what creating the room there needs (`create` on
                // base:Room in its parent), not `write`
                let kind_set = values.get(ROOM).and_then(|c| c.get(i3cm_core::catalog::ROOM_KIND_ATTR)).cloned();
                let kind_only = kind_set.is_some() && values.get(ROOM).is_some_and(|c| c.len() == 1);
                if !self.new_objects.contains(&id) {
                    for t in values.keys() {
                        if kind_only && t == ROOM {
                            continue;
                        }
                        let r = self.check_on(write_art(t), t, &path, id).await;
                        self.hidden(id, r).await?;
                    }
                }
                let mut new_kind = None;
                if let Some(k) = &kind_set {
                    let k = k.as_str().filter(|k| !k.is_empty());
                    match (self.room_kind_of(id).await?, k) {
                        (Some(cur), Some(k)) if cur == k => {}
                        (None, None) => {}
                        (Some(_), _) => return Err(seats::room_kind_fixed(id)),
                        (None, Some(k)) => {
                            if !self.new_objects.contains(&id)
                                && !self.ctx.subject.kernel()
                                && !self.ctx.subject.may(Art::Create, ROOM, &path)
                            {
                                let r = Err(denied(Art::Create, ROOM).with("reason", "kind"));
                                self.hidden(id, r).await?;
                            }
                            // a write of the room: its protection holds, the room's own as well
                            if !self.new_objects.contains(&id)
                                && let Some(room) = self.store.object_protection(self.tx, self.ctx, Art::Write, id).await?
                            {
                                return Err(protected_error(room, Art::Write.as_str()));
                            }
                            let folder = set.contains_key(i3cm_core::catalog::FOLDER);
                            self.check_room_kind(id, k, folder, self.new_objects.contains(&id)).await?;
                            new_kind = Some(k.to_string());
                        }
                    }
                }
                // after the rights: the person, who reads a case and writes nothing of it, is
                // refused for the right
                self.check_case_types(values.keys())?;
                // not even in the order that created it: its values were checked as created
                if !values.is_empty() && self.m.set_is_a(set.keys(), ASSIGNMENT) {
                    return Err(assignment_fixed());
                }
                if !values.is_empty() {
                    self.not_frozen(id, None).await?;
                }
                for (t, changes) in &values {
                    self.version_type_row(id, t, changes, None).await?;
                }
                if values.iter().any(|(t, changes)| changes.keys().any(|k| self.store.search_relevant(t, k))) {
                    self.searched.insert(id);
                }
                self.touched.insert(id);
                if let Some(k) = new_kind {
                    self.kind_given(id, &k).await?;
                }
            }
            Op::Attach { id, type_name, values } => {
                self.active(type_name)?;
                // an object becomes a room only when it is created as one (it needs a place in
                // the room tree); likewise it stops being one only when it is deleted
                if self.m.is_a(type_name, ROOM) || type_name == ROOM {
                    return Err(BaseError::conflict("object.fixed_room", "an object becomes a room only when it is created as one")
                        .with("type", type_name.clone()));
                }
                if self.m.is_a(type_name, ASSIGNMENT) {
                    return Err(assignment_fixed().with("type", type_name.clone()));
                }
                // a room becomes a folder only when it is created as one (a coincident structure),
                // also through a type that brings `base:Folder`
                if !self.ctx.subject.kernel()
                    && self
                        .m
                        .set_is_a(&self.m.implied_closure_in(&[type_name.clone()].into(), &self.ctx.inactive), i3cm_core::catalog::FOLDER)
                    && let Ok(rid) = self.resolve(id)
                    && types_of(self.tx, tenant, rid, None).await?.contains_key(ROOM)
                {
                    return Err(BaseError::conflict("folder.attach_room", "a room becomes a folder only when it is created as one")
                        .with("id", rid.to_string())
                        .with("type", type_name.clone())
                        .hint("create the coincident structure with base:Room and base:Folder in one create"));
                }
                self.check_managed([type_name])?;
                self.check_failure_types([type_name])?;
                self.check_case_types([type_name])?;
                let id = self.resolve(id)?;
                self.lock(&[id]).await?;
                if !self.ctx.subject.kernel() {
                    for module in self.parks_of_objects(&[id]).await? {
                        self.check_park_types(&module, [type_name])?;
                    }
                }
                for own in self.personal_of_objects(&[id]).await? {
                    self.check_personal(own, [type_name], id).await?;
                }
                let (_, path) = self.live(id).await?;
                let def = self.m.require_type(type_name)?;
                if def.is_abstract {
                    return Err(BaseError::invalid("type.abstract", "abstract types cannot be attached").with("type", type_name.clone()));
                }
                let cur = types_of(self.tx, tenant, id, None).await?;
                self.check_seat_object(id, &cur).await?;
                if cur.get(type_name) == Some(&false) {
                    return Err(BaseError::conflict("type.already_attached", "type already attached").with("type", type_name.clone()));
                }
                let explicit: BTreeSet<String> =
                    cur.iter().filter(|(_, imp)| !**imp).map(|(t, _)| t.clone()).chain([type_name.clone()]).collect();
                let closure = self.m.implied_closure_in(&explicit, &self.ctx.inactive);
                // an object becomes an assignment only when it is created as one, and an
                // assignment carries nothing else (also through a type that brings one)
                if self.m.set_is_a(&closure, ASSIGNMENT) {
                    return Err(assignment_fixed().with("type", type_name.clone()));
                }
                self.check_managed(closure.iter().filter(|t| !cur.contains_key(*t)))?;
                self.check_failure_types(closure.iter().filter(|t| !cur.contains_key(*t)))?;
                self.check_case_types(closure.iter().filter(|t| !cur.contains_key(*t)))?;
                let old_tables = self.m.table_types(&cur.keys().cloned().collect());
                let new_tables = self.m.table_types(&closure);
                let given: BTreeMap<String, Map<String, Value>> = [(type_name.clone(), values.clone())].into();
                let vals = self.distribute(&given, &new_tables)?;
                // a group becomes a seat group only as the kernel makes it: neither by the values
                // given now nor by those an earlier attachment left
                self.check_seat_values(&vals)?;
                if !self.ctx.subject.kernel() && self.m.set_is_a(&closure, GROUP) && self.seat_of_group(id).await?.is_some() {
                    return Err(seats::kernel_only(id));
                }
                // a conditional create decides on the end state of the order, as for a new object
                let mut need: BTreeSet<&String> = [type_name].into();
                need.extend(vals.keys());
                for t in need {
                    // a write-protected object (the protected room itself included, whose path
                    // lies above it) takes no new part. A caller who lacks the right anyway gets
                    // that refusal; otherwise the object's protection answers, so that the
                    // refusal names the room its `protectedBy` names (a refusal the protection
                    // of one of its paths caused is no lack of the right)
                    let r = self.check_part(create_art(t), t, &closure, &path);
                    // (`check_part` refuses with `rights.denied` only)
                    let by_protection = |e: &BaseError| {
                        e.error_id == "rights.denied" && {
                            let hit = self.ctx.subject.take_protect_hit();
                            let some = hit.is_some();
                            self.ctx.subject.restore_protect_hit(hit);
                            some
                        }
                    };
                    let r = match r {
                        Err(e) if !by_protection(&e) => Err(e),
                        r if self.new_objects.contains(&id) => r,
                        r => self.not_protected(create_art(t), id).await.and(r),
                    };
                    self.hidden(id, r).await?;
                }
                // settings of a person only in the person's own room, never on an object elsewhere
                if closure.iter().any(|t| !cur.contains_key(t) && self.m.is_settings(t)) {
                    let rooms: Vec<Uuid> = self.placements(id).await?.into_iter().map(|(r, _)| r).collect();
                    self.check_settings_personal(&rooms, closure.iter().filter(|t| !cur.contains_key(*t))).await?;
                }
                self.not_frozen(id, None).await?;
                for t in &closure {
                    let implied = !explicit.contains(t);
                    if cur.get(t) != Some(&implied) {
                        self.set_type_entry(id, t, implied, false).await?;
                    }
                }
                let empty = Map::new();
                for t in &new_tables {
                    let v = vals.get(t).unwrap_or(&empty);
                    if old_tables.contains(t) {
                        if !v.is_empty() {
                            self.version_type_row(id, t, v, None).await?;
                        }
                        continue;
                    }
                    let exists = self
                        .tx
                        .query_opt(
                            &format!(
                                "SELECT 1 FROM {} WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL",
                                type_table(self.m.require_type(t)?)
                            ),
                            &[&tenant, &id],
                        )
                        .await
                        .map_err(db)?
                        .is_some();
                    if exists {
                        // re-attach after an earlier detach: the type starts as on a first
                        // attach, with the values given now and nothing else; the values of the
                        // earlier attachment stay only in the object's versions
                        let mut fresh = v.clone();
                        for a in &self.m.require_type(t)?.attributes {
                            fresh.entry(a.name.clone()).or_insert(Value::Null);
                        }
                        self.version_type_row(id, t, &fresh, Some(false)).await?;
                    } else {
                        self.insert_type_row(id, t, v).await?;
                    }
                }
                self.touched.insert(id);
                self.attached.insert(id);
                self.searched.insert(id);
                // a folder type attached to a folder: its compartments, always there
                if self.m.folder_type(type_name).is_some() {
                    self.create_compartments(id).await?;
                }
                // an object that becomes one a room kind serves: the references derived from the
                // seats of the rooms it is linked to
                let added: BTreeSet<String> = closure.iter().filter(|t| !cur.contains_key(*t)).cloned().collect();
                Box::pin(self.served_changed(id, None, Some(&added))).await?;
            }
            Op::Detach { id, type_name } => {
                if self.m.is_a(type_name, ROOM) || type_name == ROOM {
                    return Err(
                        BaseError::conflict("object.fixed_room", "a room stays a room until it is deleted").with("type", type_name.clone())
                    );
                }
                if self.m.is_a(type_name, ASSIGNMENT) {
                    return Err(assignment_fixed().with("type", type_name.clone()));
                }
                self.check_managed([type_name])?;
                self.check_failure_types([type_name])?;
                self.check_case_types([type_name])?;
                let id = self.resolve(id)?;
                self.lock(&[id]).await?;
                let (_, path) = self.live(id).await?;
                let cur = types_of(self.tx, tenant, id, None).await?;
                if self.m.set_is_a(cur.keys(), ASSIGNMENT) {
                    return Err(assignment_fixed().with("type", type_name.clone()));
                }
                self.check_seat_object(id, &cur).await?;
                match cur.get(type_name) {
                    Some(false) => {}
                    Some(true) => {
                        return Err(BaseError::invalid("type.implied", "implied types are detached with the type that implies them")
                            .with("type", type_name.clone()));
                    }
                    None => return Err(BaseError::invalid("type.not_attached", "type is not attached").with("type", type_name.clone())),
                }
                let r = self
                    .check_on(if GRANT_TYPES.contains(&type_name.as_str()) { Art::Grant } else { Art::Delete }, type_name, &path, id)
                    .await;
                self.hidden(id, r).await?;
                self.not_frozen(id, None).await?;
                let explicit: BTreeSet<String> = cur.iter().filter(|(t, imp)| !**imp && *t != type_name).map(|(t, _)| t.clone()).collect();
                if explicit.is_empty() {
                    return Err(BaseError::invalid("type.last", "the last type cannot be detached; delete the object instead"));
                }
                let closure = self.m.implied_closure_in(&explicit, &self.ctx.inactive);
                // an order of a delegated account takes no group or membership type away, also
                // not as an implied one
                if self.ctx.delegated.is_some()
                    && let Some(t) = cur.keys().filter(|t| !closure.contains(*t)).find(|t| GRANT_TYPES.iter().any(|g| self.m.is_a(t, g)))
                {
                    return Err(self.delegated_refusal(t).with("id", id.to_string()));
                }
                self.check_pending_targets(id, &cur.keys().cloned().collect(), &closure).await?;
                self.check_folder_detach(id, &cur, &closure).await?;
                self.check_managed(cur.keys().filter(|t| !closure.contains(*t)))?;
                self.check_failure_types(cur.keys().filter(|t| !closure.contains(*t)))?;
                self.check_case_types(cur.keys().filter(|t| !closure.contains(*t)))?;
                // a drone account stays one: it is deactivated or deleted, never turned into an
                // account that may grant rights
                if cur.contains_key(DRONE_ACCOUNT) && !closure.contains(DRONE_ACCOUNT) {
                    return Err(BaseError::invalid("account.drone_fixed", "a drone account cannot stop being one")
                        .with("type", type_name.clone())
                        .hint("deactivate or delete the drone account instead"));
                }
                let old_tables = self.m.table_types(&cur.keys().cloned().collect());
                let new_tables = self.m.table_types(&closure);
                // dropping the type that carries the content is refused while an online office
                // edits the file
                if old_tables.difference(&new_tables).any(|t| self.store.model.type_def(t).is_some_and(|d| d.content.is_some())) {
                    self.check_content_lease(&[id]).await?;
                }
                for t in cur.keys().filter(|t| !closure.contains(*t)) {
                    self.set_type_entry(id, t, cur[t], true).await?;
                }
                // the attempts of work that is no longer attached go with it (in an explicit
                // transaction at its end, `transactions::switch`: a rollback keeps them)
                let dropped: Vec<String> = cur.keys().filter(|t| !closure.contains(*t)).cloned().collect();
                if self.ctx.order.transaction.is_none() {
                    self.tx
                        .execute(
                            "DELETE FROM failure_attempt WHERE tenant_id=$1 AND object_id=$2 AND type_name = ANY($3)",
                            &[&tenant, &id, &dropped],
                        )
                        .await
                        .map_err(db)?;
                }
                for t in old_tables.difference(&new_tables) {
                    self.version_type_row(id, t, &Map::new(), Some(true)).await?;
                }
                self.release_compartments(id, &cur, &closure).await?;
                self.touched.insert(id);
                self.detached.insert(id);
                self.searched.insert(id);
                // a detach makes and ends no link: only the neighbours over a reference whose end
                // at this object needs a type it loses now are checked with it (the end of the
                // order refuses such links, `reference.type_lost`); the parts of a whole that
                // loses a working type are not walked
                let had: BTreeSet<String> = cur.keys().cloned().collect();
                let lost = |need: &str| need != ANY && self.m.set_is_a(&had, need) && !self.m.set_is_a(&closure, need);
                let affected: BTreeSet<String> = self
                    .m
                    .catalog
                    .references
                    .iter()
                    .filter(|r| lost(&r.holder.type_name) || lost(&r.target.type_name))
                    .map(|r| r.name.clone())
                    .collect();
                if !affected.is_empty() {
                    let (mut datum, mut lookup) = (vec![], vec![]);
                    for (r, other, holds) in self.neighbour_links(id).await? {
                        if !affected.contains(&r.name) {
                            continue;
                        }
                        // `holds`: the neighbour is the target; otherwise the holder (a datum)
                        let side = if holds { Side::Target } else { Side::Holder };
                        if r.is_datum(side) { datum.push(other) } else { lookup.push(other) }
                    }
                    self.touched.extend(datum);
                    self.ends.extend(lookup);
                }
            }
            Op::Delete { id } => {
                let id = self.resolve(id)?;
                self.ctx.order.named_deletes.insert(id);
                // the room tree before any object (the order moves take the locks in)
                let first_types = types_of(self.tx, tenant, id, None).await?;
                // what the module sync created for a module (its records, the rooms and carriers it
                // registered) ends only with the module sync; a drone account the kernel registered
                // for a module's drone form stays the tenant's to delete (its deployment gets a new
                // one), as long as no approved or running deployment holds it (below)
                let drone = self.m.set_is_a(first_types.keys(), "base:DroneAccount");
                if let Err(e) = self.check_managed(first_types.keys().filter(|t| !(drone && t.as_str() == crate::registry::REGISTERED))) {
                    if !self.new_objects.contains(&id) && !self.store.readable_on(self.tx, self.ctx, id).await? {
                        return Err(not_found(id));
                    }
                    return Err(e);
                }
                // an open save conflict ends through `discard` (or the kernel), never by an order
                if !self.ctx.subject.kernel() && first_types.contains_key(i3cm_core::catalog::SAVE_CONFLICT) {
                    if !self.store.readable_on(self.tx, self.ctx, id).await? {
                        return Err(not_found(id));
                    }
                    return Err(crate::save_conflicts::use_discard(id));
                }
                // seat groups, their assignments and memberships end with `unseat`, their room or
                // their holder
                self.check_seat_object(id, &first_types).await?;
                // a compartment goes only with its folder
                if !self.kernel_folders
                    && self.m.set_is_a(first_types.keys(), i3cm_core::catalog::FOLDER)
                    && self.compartment_of(id).await?.is_some()
                    && let Some(p) = self.folder_parent_of(id).await?
                    && state_of(self.tx, tenant, p, None).await?.is_some_and(|s| s.deleted.is_none())
                {
                    if !self.new_objects.contains(&id) && !self.store.readable_on(self.tx, self.ctx, id).await? {
                        return Err(not_found(id));
                    }
                    return Err(folders::compartment_fixed(id));
                }
                // a drone account with an approved or running deployment stays until an operator
                // stops the deployment
                if self.m.set_is_a(first_types.keys(), "base:Account") && !self.new_objects.contains(&id) {
                    if let Some(d) = self.store.active_deployment_of(self.tx, tenant, Some(id)).await? {
                        return Err(crate::hosts::deployment_active(d));
                    }
                    // a host's controller account goes only with a replacement of the account
                    if crate::hosts::is_host_account(self.tx, self.m, tenant, id).await? {
                        return Err(BaseError::conflict("host.active", "this account is the controller account of a host")
                            .with("account", id.to_string())
                            .hint("replace the host's account with POST /v1/operator/hosts/{id}/account"));
                    }
                }
                let is_room = first_types.contains_key(ROOM);
                if is_room {
                    self.lock_room_tree().await?;
                }
                // the object, its parts and the groups, memberships and assignments that end with
                // it in one batch in id order (two deletes of overlapping cascades never wait on
                // each other crosswise), then everything a reference of them ends at
                let mut first = self.with_parts(id).await?;
                for x in first.clone() {
                    first.extend(self.cascade_of(x).await?);
                }
                // the own rooms of the accounts among them (the object and its parts) end with
                // them, unchecked, with what lies there
                first.extend(self.personal_rooms_of(&first.clone()).await?);
                self.lock(&first).await?;
                // an order of a delegated account ends no assignment (a block neither), group or
                // membership, also not through the cascade of a delete
                let r = self.check_delegated_ending(&first).await;
                self.hidden(id, r).await?;
                self.lock_parts(&[id], true).await?;
                // what lies in those rooms, read under the lock of the rooms: settings created in
                // the meantime (an order holds the room while it creates there) are seen
                let owners = self.with_parts(id).await?;
                let own_rooms = self.personal_rooms_of(&owners).await?;
                self.lock(&own_rooms).await?;
                let own = self.personal_cascade(&own_rooms).await?;
                self.lock(&own).await?;
                let parts = self.with_parts(id).await?;
                self.check_content_lease(&parts).await?;
                let (_, path) = self.live(id).await?;
                // groups, memberships and assignments end only with `grant` (an assignment with the
                // limits of granting); other objects with the right on the whole as `whole_right`
                // decides it (`*` or an original type in a room of it; the other types go with
                // it); a block at any of its rooms stops it
                let now_types = types_of(self.tx, tenant, id, None).await?;
                let granting: Vec<&str> = GRANT_TYPES.iter().copied().filter(|t| self.m.set_is_a(now_types.keys(), t)).collect();
                if !granting.is_empty() {
                    for t in granting {
                        let r = if t == ASSIGNMENT { self.check_ending(id).await } else { self.check_on(Art::Grant, t, &path, id).await };
                        self.hidden(id, r).await?;
                        // taking a member out of a group: the limits of granting for what the
                        // group gives
                        if t == GROUP_MEMBERSHIP
                            && let Some(g) = self.group_of_membership(id).await?
                            && !self.limits_checked.contains(&g)
                        {
                            let r = self.check_membership_limits(g, true).await;
                            self.hidden(id, r).await?;
                            self.limits_checked.insert(g);
                        }
                    }
                } else if let Some(t) =
                    self.store.whole_right(self.tx, self.ctx, Art::Delete, id, self.new_objects.contains(&id), None).await?
                {
                    let r: Result<()> = Err(denied(Art::Delete, &t));
                    self.hidden(id, r).await?;
                }
                if let Some(t) = self.blocked_types(Art::Delete, id, &path).await? {
                    let r = Err(denied(Art::Delete, &t));
                    return self.hidden(id, r).await;
                }
                // a room is deleted only without child rooms and without a live object that lies
                // only there; other objects lose their placement there
                if types_of(self.tx, tenant, id, None).await?.contains_key(ROOM) {
                    if id == self.ctx.root {
                        return Err(BaseError::invalid("room.root_fixed", "the root room cannot be deleted"));
                    }
                    // deleting a room a room end of a rule or assurance points at unlinks that end
                    self.check_room_end_delete(id).await?;
                    // the objects lying there, locked before they are counted: a concurrent
                    // `remove` elsewhere cannot leave one of them without any room
                    let placed: Vec<Uuid> = self
                        .tx
                        .query(
                            "SELECT DISTINCT p.object_id FROM object_room p JOIN object_state s ON s.tenant_id=p.tenant_id AND s.object_id=p.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                             WHERE p.tenant_id=$1 AND p.room_id=$2 AND p.valid_to IS NULL",
                            &[&tenant, &id],
                        )
                        .await
                        .map_err(db)?
                        .iter()
                        .map(|r| r.get(0))
                        .collect();
                    self.lock_placing(&placed).await?;
                    self.check_room_empty(id).await?;
                    self.empty_room(id).await?;
                }
                // parts ("part of") go with their whole: the right to delete the whole suffices;
                // the links of a deleted object stay (only the kernel's records of rights end);
                // live references from outside protect it, checked at the end of the order
                // a block on a part stops the delete of its whole
                for x in self.with_parts(id).await? {
                    if x == id {
                        continue;
                    }
                    let (_, p) = self.live(x).await?;
                    if let Some(t) = self.blocked_types(Art::Delete, x, &p).await? {
                        return Err(denied(Art::Delete, &t));
                    }
                    self.part_not_protected(x, Art::Delete).await?;
                }
                // open save conflicts end with the account only when the order confirms it; asked
                // after every right and block, so that the refusal names cases only to a caller
                // who may delete the account
                if !self.ctx.subject.kernel() && !self.ctx.order.confirm.contains(crate::save_conflicts::CONFIRM) {
                    self.store.refuse_open_cases(self.tx, self.ctx, &own).await?;
                }
                // a part of a frozen whole goes only with its whole; a frozen object as a whole
                // and the targets of frozen references may be deleted
                let tree = self.parts_tree(id).await?;
                let all = tree.order.clone();
                // the parts the hooks of their modules were asked for before: one more (linked
                // meanwhile by another order) would go without them
                // (or a part whose hooks are others now: a type attached or detached, a link
                // over another reference)
                if let Some(Prepared::DeleteParts { seen, watching, fired }) = self.reserved.take() {
                    let changed = all.iter().any(|x| *x != id && !seen.contains(x))
                        || fired_types(&self.cascade_plan(id, &tree, &watching).await?) != fired;
                    if changed {
                        return Err(BaseError::conflict(
                            "delete.parts_changed",
                            "the parts of the object changed while the hooks of their modules ran",
                        ));
                    }
                }
                // kernel objects among the parts keep their own rules (see `check_kernel_parts`)
                self.check_kernel_parts(id, &all).await?;
                self.delete_hits_frozen(&all).await?;
                // groups, memberships and assignments that end with it (room, group, account)
                // of the object and of each part (an account that is a part takes its assignments)
                let mut cascade: Vec<Uuid> = vec![];
                for x in &all {
                    for y in self.cascade_of(*x).await? {
                        if !own.contains(&y) && !cascade.contains(&y) {
                            cascade.push(y);
                        }
                    }
                }
                // a delete lock of someone else (or of an open transaction) on the object, a part,
                // or what ends with it stops it; the caller's own go with the delete
                let mut ending = all.clone();
                ending.extend(cascade.iter().copied());
                ending.extend(own.iter().copied());
                self.check_delete_locks(&ending).await?;
                if !cascade.is_empty() {
                    self.lock(&cascade).await?;
                }
                // once more on what really ends, read under all locks (the early check above ran
                // on the set before the parts and own rooms were locked)
                let r = self.check_delegated_ending(&ending).await;
                self.hidden(id, r).await?;
                if !cascade.is_empty() {
                    // the life of an account or a group is not held up by a protection: what
                    // ends with it ends in a protected area as well
                    let protected = std::mem::take(&mut self.ctx.subject.protected);
                    let r = self.check_cascade(&cascade, &all).await;
                    self.ctx.subject.protected = protected;
                    r?;
                }
                // holders taken off seats with their memberships (not where the seat goes too)
                let seats_ended = self.cascaded_seats(&cascade, &all).await?;
                let mut todo = vec![id];
                // everything this delete removes: weak links to it end once all of it is marked
                let mut gone: Vec<Uuid> = vec![];
                while let Some(x) = todo.pop() {
                    self.version_state(x, true).await?;
                    self.mark_rows_deleted(x).await?;
                    self.touched.insert(x);
                    let (wholes, others) = self.delete_neighbours(x).await?;
                    self.touched.extend(wholes);
                    self.ends.extend(others);
                    // its live parts: read with the tree above (under the locks), less what this
                    // delete marked since
                    todo.extend(tree.parts(x).filter(|p| *p != x && !gone.contains(p)));
                    self.end_kernel_references(x).await?;
                    gone.push(x);
                }
                // the row of the room stays: purging the account finds the room and its settings
                // through it
                for x in cascade.into_iter().chain(own) {
                    if state_of(self.tx, tenant, x, None).await?.is_none_or(|s| s.deleted.is_some()) {
                        continue;
                    }
                    self.version_state(x, true).await?;
                    self.mark_rows_deleted(x).await?;
                    self.touched.insert(x);
                    let (wholes, others) = self.delete_neighbours(x).await?;
                    self.touched.extend(wholes);
                    self.ends.extend(others);
                    self.end_kernel_references(x).await?;
                    gone.push(x);
                }
                // boxed: the future of a delete is part of every operation's (debug builds run
                // tight on the stack of module code)
                Box::pin(self.end_weak_links(&gone)).await?;
                if !seats_ended.is_empty() {
                    Box::pin(self.seats_ended(seats_ended)).await?;
                }
            }
            Op::Freeze { id } => {
                let id = self.resolve(id)?;
                if !self.new_objects.contains(&id) && !self.store.readable_on(self.tx, self.ctx, id).await? {
                    return Err(not_found(id));
                }
                self.lock_parts_as(&[id], false, true).await?;
                self.live(id).await?;
                // freeze on the whole as `whole_right` decides it (`*` or an original type in a
                // room of it); the right on the whole covers its parts; a block on a part stops it
                if let Some(t) = self.store.whole_right(self.tx, self.ctx, Art::Freeze, id, self.new_objects.contains(&id), None).await? {
                    return Err(denied(Art::Freeze, &t));
                }
                for x in self.with_parts(id).await? {
                    let (_, p) = self.live(x).await?;
                    if let Some(t) = self.blocked_types(Art::Freeze, x, &p).await? {
                        return Err(denied(Art::Freeze, &t));
                    }
                    // a part write-protected on its own is not frozen with its whole (one frozen
                    // already does not change, so it does not stop the freeze)
                    if x != id && !self.ctx.subject.protected.is_empty() && !self.is_frozen(x).await? {
                        self.part_not_protected(x, Art::Freeze).await?;
                    }
                    let set = self.store.freeze_types(self.tx, tenant, x).await?;
                    if let Some(t) = self.m.no_freeze(set.keys()) {
                        let readable = x == id || self.new_objects.contains(&x) || self.store.readable_on(self.tx, self.ctx, x).await?;
                        return Err(no_freeze_error(self.m, x, (x != id).then_some(id), &t, &set, readable));
                    }
                    // work in an online office is not done while its lock runs or its autosave
                    // buffer waits: frozen now, that text could never be stored
                    let busy = self
                        .tx
                        .query_one(
                            "SELECT EXISTS (SELECT 1 FROM lease WHERE tenant_id=$1 AND object_id=$2 AND scope='content' AND expires_at > now()) \
                             OR EXISTS (SELECT 1 FROM wopi_buffer WHERE tenant_id=$1 AND object_id=$2)",
                            &[&tenant, &x],
                        )
                        .await
                        .map_err(db)?
                        .get::<_, bool>(0);
                    if busy {
                        // a part the caller cannot read is not named
                        let mut e = BaseError::conflict("object.office_session", "the object is being edited in an online office");
                        if x == id || self.store.readable_on(self.tx, self.ctx, x).await? {
                            e = e.with("id", x.to_string());
                        }
                        return Err(e.hint("wait until the office session ends, then take over (POST /v1/objects/{id}/wopi-buffer/adopt) or drop (DELETE /v1/objects/{id}/wopi-buffer) its autosave"));
                    }
                }
                self.to_freeze.marked.insert(id);
                self.to_freeze.explicit.insert(id);
                self.to_freeze.protected_at.insert(id, self.ctx.subject.protected.clone());
                self.touched.insert(id);
            }
            Op::Hide { id, reason } => {
                let id = self.resolve(id)?;
                self.hide(id, reason.as_deref()).await?;
            }
            Op::Unhide { id } => {
                let id = self.resolve(id)?;
                self.unhide(id).await?;
            }
            Op::Protect { room } => {
                let id = self.resolve(room)?;
                self.protect(id, true).await?;
            }
            Op::Unprotect { room } => {
                let id = self.resolve(room)?;
                self.protect(id, false).await?;
            }
            Op::Hold { id } => {
                let id = self.resolve(id)?;
                // one created in this order is held already
                if self.new_objects.contains(&id) {
                    return Ok(());
                }
                // an object the caller cannot read does not exist for it
                if !self.store.readable_on(self.tx, self.ctx, id).await? {
                    return Err(not_found(id));
                }
                self.lock_placing(&[id]).await?;
                // holding stops writers: only who may write one of the object's types holds it
                let (_, path) = self.live(id).await?;
                let types = types_of(self.tx, tenant, id, None).await?;
                let mut may = false;
                for t in self.m.table_types(&types.keys().cloned().collect()) {
                    if self.check_on(Art::Write, &t, &path, id).await.is_ok() {
                        may = true;
                        break;
                    }
                }
                if !may {
                    return Err(denied(Art::Write, ANY));
                }
            }
            Op::Move { id, room, from } => {
                let id = self.resolve(id)?;
                let target = self.resolve(room)?;
                self.check_managed_object(id).await?;
                self.check_placing_folder(id).await?;
                // an object the caller cannot read does not exist for it (whatever it is)
                if !self.new_objects.contains(&id) && !self.store.readable_on(self.tx, self.ctx, id).await? {
                    return Err(BaseError::not_found("object.not_found", "object not found").with("id", id.to_string()));
                }
                if types_of(self.tx, tenant, id, None).await?.contains_key(ROOM) {
                    // a room moves with its subtree: it is hung under the target
                    let r = self.move_room(id, target).await;
                    self.at_room(target, r).await?;
                    return Ok(());
                }
                let from = match from {
                    Some(f) => self.resolve(f)?,
                    None => {
                        let own: Vec<Uuid> = self.placements(id).await?.into_iter().filter(|(_, o)| o.is_empty()).map(|(r, _)| r).collect();
                        match own.as_slice() {
                            [one] => *one,
                            _ => {
                                return Err(BaseError::invalid(
                                    "move.from_required",
                                    "the object lies in several rooms of its own; name the one it leaves",
                                )
                                .with("id", id.to_string())
                                .hint("give `from`"));
                            }
                        }
                    }
                };
                if from != target {
                    let r = self.place(id, target).await;
                    self.at_room(target, r).await?;
                    let r = self.remove(id, from).await;
                    self.at_room(from, r).await?;
                }
            }
            Op::Place { id, room } => {
                let id = self.resolve(id)?;
                let target = self.resolve(room)?;
                self.check_managed_object(id).await?;
                self.check_placing_folder(id).await?;
                let r = self.place(id, target).await;
                self.at_room(target, r).await?;
            }
            Op::Remove { id, room } => {
                let id = self.resolve(id)?;
                let r = self.resolve(room)?;
                self.check_managed_object(id).await?;
                self.check_placing_folder(id).await?;
                let res = self.remove(id, r).await;
                self.at_room(r, res).await?;
            }
            Op::Link { reference, from, to, rank, replace } => {
                // the links ended by a replacing link that its hooks were told (if any ran)
                let planned = match self.reserved.take() {
                    Some(Prepared::Replace(ids)) => Some(ids),
                    _ => None,
                };
                // the link of a clone to its source is the kernel's to make (`unlink` ends it)
                if self.m.ref_def(reference).is_some_and(|d| d.name == CLONED_FROM) {
                    return Err(BaseError::invalid("reference.kernel_managed", "only a clone links an object to its source")
                        .with("reference", CLONED_FROM)
                        .hint("the operation `clone` makes this link; `unlink` ends it"));
                }
                self.link_as(reference, from, to, rank, *replace, planned).await?;
            }
            Op::Content { id, media_type, filename, ticket, upload, base64 } => match (ticket.as_ref().or(upload.as_ref()), base64) {
                (Some(t), None) => {
                    if ticket.is_some() && upload.is_some() {
                        return Err(BaseError::invalid("content.source", "give either `ticket` or `upload`, not both")
                            .hint("`upload` is the older name of `ticket`"));
                    }
                    // rights first: a ticket is taken only by an order that may write the object
                    let target = self.content_target(id).await?;
                    let up = self.store.take_ticket(self.tx, tenant, t).await?;
                    let (sha, size) = (up.sha256, up.size);
                    // what the order says wins; otherwise what the upload was sent with
                    let mt = media_type.clone().or(up.media_type).ok_or_else(|| {
                        BaseError::invalid("content.media_type_missing", "the content needs a media type")
                            .hint("give `mediaType` in the order or with the upload")
                    })?;
                    let filename = filename.clone().or(up.filename);
                    self.insert_content(target, &sha, &mt, size, &filename, None).await?;
                }
                (None, Some(b64)) => {
                    use base64::Engine as _;
                    let data = base64::engine::general_purpose::STANDARD
                        .decode(b64.as_bytes())
                        .map_err(|_| BaseError::invalid("content.bad_base64", "content is not valid base64"))?;
                    if let Some(limit) = self.inline_limit
                        && data.len() > limit
                    {
                        return Err(BaseError::invalid("content.inline_too_large", "content as base64 is limited")
                            .hint("upload the file (POST /v1/upload-tokens) and pass its ticket as `ticket`")
                            .with("limit", limit.to_string()));
                    }
                    // rights first; the bytes wait in the staging area until the order commits
                    let mt = media_type.clone().ok_or_else(|| {
                        BaseError::invalid("content.media_type_missing", "the content needs a media type").hint("give `mediaType`")
                    })?;
                    let target = self.content_target(id).await?;
                    let (sha, staged) = self.store.stage_bytes(self.tx, &data).await?;
                    let size = data.len() as i64;
                    // registered first, so a failure below still removes the staging copy
                    if let Some(st) = &staged {
                        self.promote.push((st.clone(), sha.clone()));
                    }
                    self.insert_content(target, &sha, &mt, size, filename, staged.as_deref()).await?;
                    self.warnings.push(json!({"warning": "content.inline_deprecated", "description": "content as base64 is deprecated; upload the file (POST /v1/upload-tokens) and pass its ticket as `ticket`"}));
                }
                _ => {
                    return Err(BaseError::invalid("content.source", "give exactly one of `ticket` or `base64`")
                        .hint("upload the file (POST /v1/upload-tokens) and pass its ticket as `ticket`"));
                }
            },
            Op::SetContent { id, sha256, media_type, size, filename, staged } => {
                if let Some(st) = staged {
                    self.promote.push((st.clone(), sha256.clone()));
                }
                self.set_content(id, sha256, media_type, *size, filename, staged.as_deref()).await?;
            }
            Op::Text { .. } | Op::SetText { .. } => {
                let (id, text_type, content): (&String, &String, Option<&String>) = match op {
                    Op::Text { id, text_type, content } => (id, text_type, content.as_ref()),
                    Op::SetText { id, text_type, content } => (id, text_type, Some(content)),
                    _ => unreachable!(),
                };
                let id = self.resolve(id)?;
                let def = self
                    .m
                    .text_type(text_type)
                    .ok_or_else(|| BaseError::invalid("text.unknown_type", "unknown text type").with("textType", text_type.clone()))?
                    .clone();
                // a derived text (a rendering, OCR) is no change of the wholes above the object
                if def.derived {
                    self.lock_freezing(&[id]).await?;
                } else {
                    self.lock(&[id]).await?;
                }
                let (_, path) = self.live(id).await?;
                let set = types_of(self.tx, tenant, id, None).await?;
                if !self.m.table_types(&set.keys().cloned().collect()).contains(&def.owner) {
                    return Err(BaseError::invalid("type.no_such_part", "the object has no type with this text")
                        .with("textType", text_type.clone()));
                }
                let frozen = self.is_frozen(id).await?;
                if def.derived {
                    // a derived text: `derive`, or on an object not frozen `write` as well
                    let new = self.new_objects.contains(&id);
                    if !new || frozen {
                        let write = !frozen && self.allowed_on(Art::Write, &def.owner, &path, id).await?;
                        let ok = write || self.allowed_on(Art::Derive, &def.owner, &path, id).await?;
                        // `derive` does not cover reading: an object the caller cannot read does not exist for it
                        if ok && !write && !new && !self.store.readable_on(self.tx, self.ctx, id).await? {
                            return Err(not_found(id));
                        }
                        let r = if ok { Ok(()) } else { Err(denied(if frozen { Art::Derive } else { Art::Write }, &def.owner)) };
                        self.hidden(id, r).await?;
                    }
                } else {
                    if !self.new_objects.contains(&id) {
                        let r = self.check_on(Art::Write, &def.owner, &path, id).await;
                        self.hidden(id, r).await?;
                    }
                    self.not_frozen(id, Some(text_type)).await?;
                }
                // a version this order (or an earlier request of its transaction) wrote goes: the
                // object keeps one version of the text per order, with the last content
                let dropped = self
                    .tx
                    .execute(
                        "DELETE FROM text_part WHERE tenant_id=$1 AND object_id=$2 AND text_type=$3 AND valid_from=$4 AND valid_to IS NULL",
                        &[&tenant, &id, text_type, &self.txn],
                    )
                    .await
                    .map_err(db)?;
                let ended = dropped
                    + self
                        .tx
                        .execute(
                            "UPDATE text_part SET valid_to=$4 WHERE tenant_id=$1 AND object_id=$2 AND text_type=$3 AND valid_to IS NULL",
                            &[&tenant, &id, text_type, &self.txn],
                        )
                        .await
                        .map_err(db)?;
                let Some(content) = content else {
                    // `content: null` ends the text; ending a text that is not there is an error
                    if ended == 0 {
                        return Err(BaseError::not_found("text.none", "the object has no such text").with("textType", text_type.clone()));
                    }
                    self.touched.insert(id);
                    if def.search {
                        self.searched.insert(id);
                    }
                    return Ok(());
                };
                if def.owner == "base:DroneConfig" {
                    crate::drones::check_drone_settings(content)?;
                }
                self.tx
                    .execute(
                        "INSERT INTO text_part (tenant_id, object_id, text_type, content, media_type, valid_from) VALUES ($1,$2,$3,$4,$5,$6)",
                        &[&tenant, &id, text_type, content, &def.media_type, &self.txn],
                    )
                    .await
                    .map_err(db)?;
                self.touched.insert(id);
                if def.search {
                    self.searched.insert(id);
                }
            }
            Op::Unlink { reference, id, end: Some(end), target } => {
                let obj = self.resolve(id)?;
                let set = types_of(self.tx, tenant, obj, None).await?;
                // an object the caller cannot see is not found, whatever the end, before anything
                // else is checked or locked: no answer (managed, a lock, a retry) may tell an
                // existing object from a missing one, and such a caller takes no row lock. The
                // read check before the operation ([`check_visible`]) asked it already, as for
                // every operation on an existing object; an object without types is gone.
                if set.is_empty() {
                    return Err(not_found(obj));
                }
                let st = crate::read::end_step(self.m, set.keys(), end, reference.as_deref(), self.ctx.module_code.as_deref())?;
                let def = self.m.ref_def(&st.reference).ok_or_else(|| BaseError::internal("checked reference"))?.clone();
                self.check_managed([&def.holder.type_name])?;
                let (this, other) = if st.from_holder { ("a_id", "b_id") } else { ("b_id", "a_id") };
                let want = target.as_deref().map(|t| self.resolve(t)).transpose()?;
                // a target the caller named but cannot see (nor could, before it was deleted)
                // answers as one not linked, whether a link to it exists or not: nothing of it is
                // locked, read or ended. The caller's own account and groups need no read right
                // (as for `link`)
                let blind = match want {
                    Some(t) if !self.new_objects.contains(&t) && !self.ctx.subject.carriers.contains(&t) => {
                        !self.store.sees(self.tx, self.ctx, t).await?
                    }
                    _ => false,
                };
                // the object and every other end in one sorted batch (no crosswise waiting); with
                // the object locked no link can be added at it, so the links read afterwards are
                // exactly the ones ended (and the ones the hooks saw)
                let others_sql = format!(
                    "SELECT {other} FROM {} WHERE tenant_id=$1 AND {this}=$2 AND ($3::uuid IS NULL OR {other}=$3) AND valid_to IS NULL",
                    ref_table(&def)
                );
                let others: Vec<Uuid> = if blind {
                    vec![]
                } else {
                    self.tx.query(&others_sql, &[&tenant, &obj, &want]).await.map_err(db)?.iter().map(|r| r.get(0)).collect()
                };
                let mut all = others.clone();
                all.push(obj);
                // ends of the other side are data when the object holds the reference and the
                // target end is a datum, or when the object is the target (the others hold it)
                let others_datum = !st.from_holder || def.is_datum(Side::Target);
                let this_datum = st.from_holder || def.is_datum(Side::Target);
                let (mut lock, mut hold) = (vec![], vec![]);
                if this_datum {
                    lock.push(obj)
                } else {
                    hold.push(obj)
                }
                if others_datum {
                    lock.extend(others)
                } else {
                    hold.extend(others)
                }
                let strict = def.target.min > 0 || def.target.max.is_some();
                // locked without a version: each link ended below gives the versions it changes,
                // an empty end none
                self.lock_placing(&lock).await?;
                self.hold(&hold, strict).await?;
                let (_, places) = self.live(obj).await?;
                let rows = if blind {
                    vec![]
                } else {
                    self.tx
                        .query(
                            &format!("SELECT id, {other} FROM {} WHERE tenant_id=$1 AND {this}=$2 AND ($3::uuid IS NULL OR {other}=$3) AND valid_to IS NULL ORDER BY id", ref_table(&def)),
                            &[&tenant, &obj, &want],
                        )
                        .await
                        .map_err(db)?
                };
                if rows.is_empty() {
                    // the rights of ending a link at this end, so that an empty end answers as a
                    // populated one would: write where the object's end is a datum, read at a
                    // lookup end (where ending a link needs nothing of the object itself)
                    let (need, write) =
                        if st.from_holder { (&def.holder.type_name, true) } else { (&def.target.type_name, def.is_datum(Side::Target)) };
                    let end3: End3<'_> = (obj, &places, &set);
                    let ok = if write { self.may_write_end(need, end3).await? } else { self.may_read_end(need, end3).await? };
                    let art = if write { Art::Write } else { Art::Read };
                    let r = if ok { Ok(()) } else { Err(denied(art, need)) };
                    self.hidden(obj, r).await?;
                    if want.is_some() {
                        return Err(BaseError::not_found("reference.not_found", "no such link at this end").with("end", end.clone()));
                    }
                    // nothing to end: no change, no new version
                    return Ok(());
                }
                // an end linked meanwhile (before the object was locked) is locked as well
                let late: Vec<Uuid> = rows.iter().map(|r| r.get::<_, Uuid>(1)).filter(|o| !all.contains(o)).collect();
                if others_datum {
                    self.lock_placing(&late).await?
                } else {
                    self.hold(&late, strict).await?
                }
                for r in rows {
                    let (lid, other): (Uuid, Uuid) = (r.get(0), r.get(1));
                    // the object named is one end of each of its links: read once, above; a
                    // refusal at the other end, which the caller may not be able to read, names
                    // nothing of it
                    self.pre_checked = true;
                    let end = Op::Unlink { reference: Some(def.name.clone()), id: lid.to_string(), end: None, target: None };
                    if let Err(e) = Box::pin(self.apply(&end)).await {
                        return Err(self.at_other_end(other, e, unlink_refused()).await);
                    }
                }
            }
            Op::Unlink { reference, id, end: None, .. } => {
                let reference = reference.as_ref().ok_or_else(|| {
                    BaseError::invalid("order.unlink_form", "unlink names a link by `reference` and `id`, or an end by `id` and `end`")
                })?;
                Box::pin(self.unlink_by_id(reference, id)).await?;
            }
        }
        Ok(())
    }

    /// `unlink` of link `id` over `reference`. An answer that would name an end of the link the
    /// caller cannot see (`object.not_found` for it, from a check at that end) is the answer for
    /// an unknown link id: whether a link to an object the caller cannot see exists, and which
    /// object that is, shows nowhere.
    async fn unlink_by_id(&mut self, reference: &str, id: &str) -> Result<()> {
        let r = self.unlink_by_id_inner(reference, id).await;
        let Err(e) = r else { return Ok(()) };
        let (Ok(lid), Some(def)) = (Uuid::parse_str(id), self.m.ref_def(reference)) else { return Err(e) };
        let named = e.params.get("id").and_then(Value::as_str).and_then(|x| Uuid::parse_str(x).ok());
        let Some(named) = named.filter(|_| e.error_id == "object.not_found") else { return Err(e) };
        let ends = self
            .tx
            .query_opt(&format!("SELECT a_id, b_id FROM {} WHERE tenant_id=$1 AND id=$2 LIMIT 1", ref_table(def)), &[&self.tenant(), &lid])
            .await
            .map_err(db)?;
        match ends {
            Some(row) if row.get::<_, Uuid>(0) == named || row.get::<_, Uuid>(1) == named => {
                Err(BaseError::not_found("reference.not_found", "reference not found").with("id", lid.to_string()))
            }
            _ => Err(e),
        }
    }

    async fn unlink_by_id_inner(&mut self, reference: &str, id: &str) -> Result<()> {
        let tenant = self.tenant();
        let id = &Uuid::parse_str(id).map_err(|_| {
            BaseError::invalid("reference.bad_id", "a link id is a UUID").hint("to end links without their ids, give `end`")
        })?;
        let def = self
            .m
            .ref_def(reference)
            .ok_or_else(|| BaseError::invalid("reference.unknown", "unknown reference").with("reference", reference))?
            .clone();
        self.check_managed([&def.holder.type_name])?;
        if def.seat.is_some() && !self.ctx.subject.kernel() {
            return Err(derived_error(&def.name));
        }
        let tb = ref_table(&def);
        let row = self
            .tx
            .query_opt(&format!("SELECT a_id, b_id FROM {tb} WHERE tenant_id=$1 AND id=$2 AND valid_to IS NULL"), &[&tenant, id])
            .await
            .map_err(db)?
            .ok_or_else(|| BaseError::not_found("reference.not_found", "reference not found").with("id", id.to_string()))?;
        let (a, b): (Uuid, Uuid) = (row.get(0), row.get(1));
        self.check_folder_unlink(&def, a).await?;
        if def.name == ROOM_PARENT {
            self.check_managed_object(a).await?;
            // a room always lies in its parent: ending the link alone moves nothing (the
            // room stays where it is until a new parent is linked in the same order, and
            // the link is restored at the end otherwise); it needs `remove` on rooms in
            // the parent, like moving the room
            self.lock_room_tree().await?;
            if a != self.ctx.root && !self.new_objects.contains(&a) {
                let (_, places) = self.live(a).await?;
                // a protected room stays where it hangs
                if self.ctx.subject.may(Art::Remove, ROOM, &places) {
                    self.not_protected_itself(Art::Remove, a)?;
                } else {
                    return Err(denied(Art::Remove, ROOM).hint("taking a room out of its parent needs `remove` on rooms (`base:Room`) in that parent; a module usually moves rooms as its carrier"));
                }
            }
            self.tx
                .execute(
                    &format!("UPDATE {tb} SET valid_to=$3 WHERE tenant_id=$1 AND id=$2 AND valid_to IS NULL"),
                    &[&tenant, id, &self.txn],
                )
                .await
                .map_err(db)?;
            self.unlinked.push(*id);
            self.touched.insert(a);
            return Ok(());
        }
        // the live end lets go of a deleted one (what a `delete` hook does to release a
        // reference), whichever side holds, at a lookup or a datum end: only the live
        // object is written; the deleted one is held and gets no version
        let tx = self.tx;
        let deleted = |x: Uuid| async move { state_of(tx, tenant, x, None).await.map(|st| st.is_some_and(|st| st.deleted.is_some())) };
        let (a_gone, b_gone) = (deleted(a).await?, deleted(b).await?);
        let dead = match (a_gone, b_gone) {
            (true, false) => Some((a, b)),
            (false, true) => Some((b, a)),
            _ => None,
        };
        match dead {
            // in id order, as `lock` takes several objects
            Some((d, l)) if d < l => {
                self.hold(&[d], false).await?;
                self.lock(&[l]).await?;
            }
            Some((d, l)) => {
                self.lock(&[l]).await?;
                self.hold(&[d], false).await?;
            }
            None => self.lock_link(&def, a, b).await?,
        }
        let (a_gone, b_gone) = (dead.is_some() && a_gone, dead.is_some() && b_gone);
        // the reference may have ended while this order waited for its ends
        if self
            .tx
            .query_opt(&format!("SELECT 1 FROM {tb} WHERE tenant_id=$1 AND id=$2 AND valid_to IS NULL"), &[&tenant, id])
            .await
            .map_err(db)?
            .is_none()
        {
            return Err(BaseError::not_found("reference.not_found", "reference not found").with("id", id.to_string()));
        }
        if def.name == ASSIGNMENT_HOLDER && !self.new_objects.contains(&a) {
            return Err(assignment_fixed());
        }
        if is_membership_end(&def.name) && !self.new_objects.contains(&a) {
            return Err(membership_fixed());
        }
        let (_, pa) = if a_gone { self.live_or_deleted(a).await? } else { self.live(a).await? };
        let (_, pb) = self.live_or_deleted(b).await?;
        let ta = types_of(self.tx, tenant, a, None).await?;
        let tb_types = types_of(self.tx, tenant, b, None).await?;
        self.check_operator_holder(&def.name, a, b, &tb_types).await?;
        if a_gone || b_gone {
            // the rights of the live end alone: write where its end is a datum, read at
            // a lookup end
            let (l, places, types, need, write) = if a_gone {
                (b, &pb, &tb_types, &def.target.type_name, def.is_datum(Side::Target))
            } else {
                (a, &pa, &ta, &def.holder.type_name, true)
            };
            let end3: End3<'_> = (l, places, types);
            let ok = if write { self.may_write_end(need, end3).await? } else { self.may_read_end(need, end3).await? };
            let r = if ok { Ok(()) } else { Err(denied(if write { Art::Write } else { Art::Read }, need)) };
            self.hidden(l, r).await?;
        } else {
            let r = self.check_link_rights(&def, (a, &pa, &ta), (b, &pb, &tb_types), true).await;
            let r = self.hidden(a, r).await;
            let r = if def.is_datum(Side::Target) { self.hidden(b, r).await } else { r };
            r?;
        }
        self.check_room_end(&def.name).await?;
        if !a_gone {
            self.not_frozen(a, None).await?;
        }
        if def.is_datum(Side::Target) && !b_gone {
            self.not_frozen(b, None).await?;
        }
        self.tx
            .execute(&format!("UPDATE {tb} SET valid_to=$3 WHERE tenant_id=$1 AND id=$2 AND valid_to IS NULL"), &[&tenant, id, &self.txn])
            .await
            .map_err(db)?;
        if def.part_of && !a_gone {
            self.sync_whole(a).await?;
        }
        self.unlinked.push(*id);
        if a_gone {
            self.ends.insert(a);
        } else {
            self.touched.insert(a);
        }
        if def.is_datum(Side::Target) && !b_gone {
            self.touched.insert(b)
        } else {
            self.ends.insert(b)
        };
        // an object let go of the room that served it: the references derived from that
        // room's seats go
        if !a_gone {
            Box::pin(self.served_changed(a, Some(&def.name), None)).await?;
        }
        Ok(())
    }

    /// The room objects are put into: held (shared) until commit so it cannot be deleted
    /// meanwhile, and alive now (not deleted earlier in this order or by an order that committed
    /// while this one waited).
    async fn hold_target_room(&self, room: Uuid) -> Result<()> {
        if self.new_objects.contains(&room) {
            return Ok(());
        }
        let tenant = self.tenant();
        self.tx.execute("SELECT 1 FROM object WHERE tenant_id=$1 AND id=$2 FOR SHARE", &[&tenant, &room]).await.map_err(db)?;
        let alive = self
            .tx
            .query_opt(
                "SELECT 1 FROM object_state s JOIN object_type t ON t.tenant_id=s.tenant_id AND t.object_id=s.object_id AND t.type_name='base:Room' AND t.valid_to IS NULL AND t.deleted_at IS NULL \
                 WHERE s.tenant_id=$1 AND s.object_id=$2 AND s.valid_to IS NULL AND s.deleted_at IS NULL",
                &[&tenant, &room],
            )
            .await
            .map_err(db)?
            .is_some();
        if !alive {
            return Err(room_unknown(room));
        }
        if !self.ctx.subject.kernel() {
            let parks = self.parks_of_rooms(&[room]).await?;
            self.check_park_write(&parks).await?;
        }
        Ok(())
    }

    /// Refuse to delete room `id` while it has live child rooms or holds a live object that lies
    /// nowhere else.
    async fn check_room_empty(&self, id: Uuid) -> Result<()> {
        let tenant = self.tenant();
        let rooms: i64 = self
            .tx
            .query_one(
                "SELECT count(*) FROM room_anc a JOIN object_state s ON s.tenant_id=a.tenant_id AND s.object_id=a.room_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                 WHERE a.tenant_id=$1 AND a.anc_id=$2 AND a.depth=1",
                &[&tenant, &id],
            )
            .await
            .map_err(db)?
            .get(0);
        let objects: i64 = self
            .tx
            .query_one(
                "SELECT count(DISTINCT p.object_id) FROM object_room p JOIN object_state s ON s.tenant_id=p.tenant_id AND s.object_id=p.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                 WHERE p.tenant_id=$1 AND p.room_id=$2 AND p.valid_to IS NULL \
                 AND NOT EXISTS (SELECT 1 FROM object_room q WHERE q.tenant_id=p.tenant_id AND q.object_id=p.object_id AND q.valid_to IS NULL AND q.room_id<>$2) \
                 AND NOT EXISTS (SELECT 1 FROM object_type t WHERE t.tenant_id=p.tenant_id AND t.object_id=p.object_id AND t.type_name = ANY($3) AND t.valid_to IS NULL AND t.deleted_at IS NULL)",
                &[&tenant, &id, &["base:Room", ASSIGNMENT, grants::GROUP, GROUP_MEMBERSHIP].to_vec()],
            )
            .await
            .map_err(db)?
            .get(0);
        if objects > 0 || rooms > 0 {
            return Err(BaseError::conflict("room.not_empty", "the room still holds objects that lie only there, or rooms")
                .with("room", id.to_string())
                .with("objects", objects.to_string())
                .with("rooms", rooms.to_string())
                .hint("move or delete those objects and the child rooms first, in the same order if you like"));
        }
        Ok(())
    }

    /// Objects with other placements lose their placement in room `id` (it is being deleted).
    async fn empty_room(&mut self, id: Uuid) -> Result<()> {
        let tenant = self.tenant();
        let rows = self
            .tx
            // deleted objects keep their placement (a restore finds the room gone)
            // groups, memberships and assignments end with the room and keep their placement
            .query(
                "SELECT p.object_id, p.origin FROM object_room p JOIN object_state s ON s.tenant_id=p.tenant_id AND s.object_id=p.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                 WHERE p.tenant_id=$1 AND p.room_id=$2 AND p.valid_to IS NULL \
                 AND NOT EXISTS (SELECT 1 FROM object_type t WHERE t.tenant_id=p.tenant_id AND t.object_id=p.object_id AND t.type_name = ANY($3) AND t.valid_to IS NULL AND t.deleted_at IS NULL)",
                &[&tenant, &id, &GRANT_TYPES.to_vec()],
            )
            .await
            .map_err(db)?;
        let mut left: BTreeSet<Uuid> = BTreeSet::new();
        for r in rows {
            let (o, origin): (Uuid, String) = (r.get(0), r.get(1));
            self.close_placement(o, id, &origin).await?;
            left.insert(o);
        }
        for o in left {
            self.touched.insert(o);
            // parts lying there through this object follow
            for p in self.parts_of(o).await? {
                self.sync_whole(p).await?;
            }
        }
        Ok(())
    }

    /// Put object `id` into room `target` (`place`): `place` in the target for each of its
    /// explicit types, read on the object (otherwise it does not exist for the caller); its parts
    /// follow. Rooms, groups and memberships lie in exactly one room.
    async fn place(&mut self, id: Uuid, target: Uuid) -> Result<()> {
        let tenant = self.tenant();
        let new = self.new_objects.contains(&id);
        if !new && !self.store.readable_on(self.tx, self.ctx, id).await? {
            return Err(BaseError::not_found("object.not_found", "object not found").with("id", id.to_string()));
        }
        let types = types_of(self.tx, tenant, id, None).await?;
        if [ROOM, "base:Group", GROUP_MEMBERSHIP, ASSIGNMENT].iter().any(|t| types.contains_key(*t)) {
            return Err(BaseError::conflict("object.fixed_room", "rooms, groups, memberships and assignments lie in exactly one room")
                .with("id", id.to_string())
                .hint("move a room with `move`; a membership lies in the room of its group"));
        }
        let parts = self.with_parts(id).await?;
        self.lock_placing(&parts).await?;
        self.hold_target_room(target).await?;
        // neither between the tree and a park room or a person's own room, nor between those
        let (from, to) = (self.zones_of_objects(&[id]).await?, self.zones_of_rooms(&[target]).await?);
        self.check_park_boundary(from, to, id).await?;
        if !self.ctx.subject.kernel() {
            for module in self.parks_of_rooms(&[target]).await? {
                self.check_park_types(&module, types.keys())?;
            }
        }
        self.check_content_lease(&parts).await?;
        let (rooms, _) = self.live(id).await?;
        let path = anc_path(self.tx, tenant, target).await?;
        self.check_placing(id, Art::Place, &path).await?;
        if rooms.contains(&target) && self.placements(id).await?.iter().any(|(r, o)| *r == target && o.is_empty()) {
            return Ok(());
        }
        self.add_placement(id, target, "").await?;
        self.touched.insert(id);
        for p in self.parts_of(id).await? {
            self.sync_whole(p).await?;
        }
        Ok(())
    }

    /// Take object `id` out of room `room` (`remove`): `remove` there for each of its explicit
    /// types; never its last placement, never one only a whole gives it; its parts follow.
    async fn remove(&mut self, id: Uuid, room: Uuid) -> Result<()> {
        let tenant = self.tenant();
        if !self.new_objects.contains(&id) && !self.store.readable_on(self.tx, self.ctx, id).await? {
            return Err(BaseError::not_found("object.not_found", "object not found").with("id", id.to_string()));
        }
        let types = types_of(self.tx, tenant, id, None).await?;
        if [ROOM, "base:Group", GROUP_MEMBERSHIP, ASSIGNMENT].iter().any(|t| types.contains_key(*t)) {
            return Err(BaseError::conflict("object.fixed_room", "rooms, groups, memberships and assignments lie in exactly one room")
                .with("id", id.to_string()));
        }
        let parts = self.with_parts(id).await?;
        self.lock_placing(&parts).await?;
        self.check_content_lease(&parts).await?;
        let path = anc_path(self.tx, tenant, room).await?;
        // an object this order created needs no `remove` to be taken out again; blocks still count
        if self.new_objects.contains(&id) {
            self.check_placing_blocks(id, Art::Remove, &one(&path)).await?;
        } else {
            self.check_placing(id, Art::Remove, &path).await?;
        }
        let here = self.placements(id).await?;
        if !here.iter().any(|(r, o)| *r == room && o.is_empty()) {
            if let Some((_, o)) = here.iter().find(|(r, o)| *r == room && o.starts_with("rule:")) {
                let rule = o.trim_start_matches("rule:").to_string();
                return Err(BaseError::conflict(
                    "placement.owned",
                    "the object lies in this room through a placement rule; it leaves when the rule no longer holds",
                )
                .with("id", id.to_string())
                .with("room", room.to_string())
                .with("rule", rule));
            }
            if here.iter().any(|(r, _)| *r == room) {
                return Err(BaseError::conflict("placement.owned", "the object lies in this room through its whole; it leaves with it")
                    .with("id", id.to_string())
                    .with("room", room.to_string()));
            }
            return Err(BaseError::conflict("object.not_in_room", "the object does not lie in this room")
                .with("id", id.to_string())
                .with("room", room.to_string()));
        }
        if !here.iter().any(|(r, o)| !(*r == room && o.is_empty())) {
            return Err(BaseError::conflict("object.last_room", "the object would lie in no room")
                .with("id", id.to_string())
                .hint("place it in another room first, or use `move`"));
        }
        // its last own placement outside a protection: an object still being worked on does not
        // become write-protected (the kernel is not bound)
        let binds = !self.ctx.subject.protected.is_empty()
            && !self.ctx.subject.account.is_nil()
            && !self.store.open_work_filters(self.ctx).is_empty();
        let was_protected = if binds {
            state_of(self.tx, tenant, id, None)
                .await?
                .is_some_and(|st| crate::protect::protected_by(&self.ctx.subject.protected, id, &st).is_some())
        } else {
            true
        };
        self.close_placement(id, room, "").await?;
        if !was_protected
            && state_of(self.tx, tenant, id, None)
                .await?
                .is_some_and(|st| crate::protect::protected_by(&self.ctx.subject.protected, id, &st).is_some())
        {
            let open = self.store.open_among(self.tx, self.ctx, crate::open_work::Among::Ids(&[id]), None).await?;
            if !open.is_empty() {
                return Err(self.store.open_processing_error(self.tx, self.ctx, &open).await?);
            }
        }
        self.touched.insert(id);
        for p in self.parts_of(id).await? {
            self.sync_whole(p).await?;
        }
        Ok(())
    }

    /// Hang room `child` under `parent`: `remove` on rooms in the current parent and `place` on
    /// rooms in the new one (for a room of this order `create` on rooms there serves and no
    /// `remove` is needed, but blocks on either still refuse), read on both rooms; no cycle, never
    /// the root. These are reported after the rights, so they tell a
    /// stranger nothing.
    async fn move_room(&mut self, child: Uuid, parent: Uuid) -> Result<()> {
        let tenant = self.tenant();
        self.lock_room_tree().await?;
        // a placement changes no data: the room's version stays
        self.lock_placing(&[child]).await?;
        self.hold_target_room(parent).await?;
        // a room of this order is created in its parent: only a later move is a crossing
        if !self.new_objects.contains(&child) {
            let (from, to) = (self.zones_of_rooms(&[child]).await?, self.zones_of_rooms(&[parent]).await?);
            self.check_park_boundary(from, to, child).await?;
        }
        if !self.new_objects.contains(&child) && !self.store.readable_on(self.tx, self.ctx, child).await? {
            return Err(BaseError::not_found("object.not_found", "object not found").with("id", child.to_string()));
        }
        // a protected room stays where it hangs
        if let Some(room) = self.store.protected_itself(self.ctx, Art::Remove, child) {
            return Err(protected_error(room, Art::Remove.as_str()));
        }
        let (_, places) = self.live(child).await?;
        let to = one(&anc_path(self.tx, tenant, parent).await?);
        let new = self.new_objects.contains(&child);
        // a room of this order: `create` on rooms in the new parent serves as `place`, and it
        // needs no `remove` where it lies; blocks on either, on any type of the room, still count
        if new {
            let here = self.placements(child).await?;
            if !here.iter().any(|(r, _)| *r == parent) {
                self.check_placing_blocks(child, Art::Place, &to).await?;
            }
            for (r, _) in here.iter().filter(|(r, _)| *r != parent) {
                let path = anc_path(self.tx, tenant, *r).await?;
                self.check_placing_blocks(child, Art::Remove, &one(&path)).await?;
            }
        }
        let placed = self.ctx.subject.may(Art::Place, ROOM, &to) || (new && self.ctx.subject.may(Art::Create, ROOM, &to));
        if !placed {
            return Err(denied(if new { Art::Create } else { Art::Place }, ROOM).with("room", parent.to_string()).hint(
                "hanging a room under a parent needs `place` on rooms (`base:Room`) in the new parent (`create` on rooms there for a room of the same order)",
            ));
        }
        // where the room lies now: in its parent (the places of a room are its parent's)
        if !new && !self.ctx.subject.may(Art::Remove, ROOM, &places) {
            return Err(denied(Art::Remove, ROOM).hint("taking a room out of its parent needs `remove` on rooms (`base:Room`) in that parent; a module usually moves rooms as its carrier"));
        }
        let parent_places = self.live(parent).await.map(|(_, p)| p).unwrap_or_default();
        if !self.store.may_obj(self.tx, self.ctx, Art::Read, ROOM, &parent_places, parent).await? && !self.ctx.subject.guardian {
            return Err(denied(Art::Read, ROOM));
        }
        if child == self.ctx.root {
            return Err(BaseError::invalid("room.root_fixed", "the root room has no parent").with("room", child.to_string()));
        }
        let cycle = self
            .tx
            .query_opt("SELECT 1 FROM room_anc WHERE tenant_id=$1 AND room_id=$2 AND anc_id=$3", &[&tenant, &parent, &child])
            .await
            .map_err(db)?
            .is_some();
        if cycle {
            return Err(BaseError::invalid("room.cycle", "rooms must form a tree").with("room", child.to_string()));
        }
        self.reparent(child, parent).await
    }

    /// One change of the room tree at a time per tenant, until commit (taken again within the
    /// same order at no cost).
    async fn lock_room_tree(&self) -> Result<()> {
        let tenant = self.tenant();
        self.tx
            .execute("SELECT pg_advisory_xact_lock(hashtextextended('i3cm-room-tree:' || ($1::uuid)::text, 0))", &[&tenant])
            .await
            .map_err(db)?;
        Ok(())
    }

    /// A type of object `id` (any it carries, implied ones and supertypes included) on which a
    /// block stops `art` at one of `places`.
    async fn blocked_types(&self, art: Art, id: Uuid, places: &Places) -> Result<Option<String>> {
        self.store.blocked_on(self.tx, self.ctx, art, id, places).await
    }

    /// Candidate types for a right at one end of a reference: the end type, or for `*` every
    /// table type of the object.
    fn end_candidates(&self, need: &str, types: &BTreeMap<String, bool>) -> Vec<String> {
        if need == ANY { self.m.table_types(&types.keys().cloned().collect()).into_iter().collect() } else { vec![need.to_string()] }
    }

    /// May the caller write (create, for an object of this order) the object at this end?
    async fn may_write_end(&self, need: &str, (id, path, types): End3<'_>) -> Result<bool> {
        if self.kernel_folders {
            return Ok(true);
        }
        for t in self.end_candidates(need, types) {
            let ok = if self.new_objects.contains(&id) {
                let cands = self.m.rights_types(&t, types.keys());
                self.ctx.subject.may_part(Art::Create, &cands, path) || self.ctx.subject.may_part(Art::Write, &cands, path)
            } else {
                self.allowed_on(Art::Write, &t, path, id).await?
            };
            if ok {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// May the caller read the object at this end?
    async fn may_read_end(&self, need: &str, (id, path, types): End3<'_>) -> Result<bool> {
        // an end at the caller's own account or one of its groups needs no read right: linking
        // to oneself reveals nothing
        if self.ctx.subject.carriers.contains(&id) {
            return Ok(true);
        }
        for t in self.m.table_types(&types.keys().cloned().collect()) {
            if (need == ANY || types.contains_key(&t) || self.m.is_a(&t, need)) && self.allowed_on(Art::Read, &t, path, id).await? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Rights to link or unlink, by the kind of each end:
    /// - the holder's end is a datum: write on the holder (create for an object of this order);
    /// - the target's end is a datum with `@mutual` or `@partOf`: write (or create) there too;
    ///   otherwise it is a lookup: read on the target to link (none at the caller's own account
    ///   or groups), nothing to unlink;
    /// - technical group memberships need the right to grant rights on the membership, and read
    ///   on the member.
    ///
    /// Writing data never grants rights: profiles at rooms decide who may write which object,
    /// and the tenant administrator who gets a profile.
    async fn check_link_rights(&self, def: &RefDef, a: End3<'_>, b: End3<'_>, unlink: bool) -> Result<()> {
        let (holder, target) = (&def.holder.type_name, &def.target.type_name);
        if def.name == ASSIGNMENT_HOLDER {
            // the limits of granting were checked when the assignment was created; the holder
            // needs no read right (like the profile it names)
            if !self.ctx.subject.may(Art::Grant, holder, a.1) {
                return Err(denied(Art::Grant, holder));
            }
            return Ok(());
        }
        if holder == GROUP_MEMBERSHIP {
            if !self.ctx.subject.may(Art::Grant, holder, a.1) {
                return Err(denied(Art::Grant, holder));
            }
            if !self.may_read_end(target, b).await? {
                return Err(denied(Art::Read, target));
            }
        } else {
            // a datum end is part of its object's data: write (create for an object of this
            // order) to link and to unlink; a lookup end is a search aid: read to link (none at
            // the caller's own account or groups), nothing to unlink
            let art = |id: Uuid| if self.new_objects.contains(&id) { Art::Create } else { Art::Write };
            if !self.may_write_end(holder, a).await? {
                return Err(denied(art(a.0), holder));
            }
            if def.is_datum(Side::Target) {
                if !self.may_write_end(target, b).await? {
                    return Err(denied(art(b.0), target));
                }
            } else if !unlink && !self.may_read_end(target, b).await? {
                return Err(denied(Art::Read, target));
            }
        }
        Ok(())
    }

    async fn count_end(&self, r: &RefDef, side: Side, id: Uuid) -> Result<i64> {
        let (this, other) = match side {
            Side::Holder => ("a_id", "b_id"),
            Side::Target => ("b_id", "a_id"),
        };
        let sql = format!(
            "SELECT count(*) FROM {} x JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.{other} AND s.valid_to IS NULL AND s.deleted_at IS NULL \
             WHERE x.tenant_id=$1 AND x.{this}=$2 AND x.valid_to IS NULL",
            ref_table(r)
        );
        Ok(self.tx.query_one(&sql, &[&self.tenant(), &id]).await.map_err(db)?.get(0))
    }

    /// A room whose parent link ended in this order without a new one keeps lying where it lies:
    /// the link to its parent is made again.
    async fn restore_parent_links(&mut self) -> Result<()> {
        let Some(def) = self.m.ref_def(ROOM_PARENT) else { return Ok(()) };
        let tb = ref_table(def);
        let tenant = self.tenant();
        // only rooms whose parent link ended in this order
        if self.unlinked.is_empty() {
            return Ok(());
        }
        let cand: Vec<Uuid> = self
            .tx
            .query(&format!("SELECT a_id FROM {tb} WHERE tenant_id=$1 AND id = ANY($2)"), &[&tenant, &self.unlinked])
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect();
        if cand.is_empty() {
            return Ok(());
        }
        let rows = self
            .tx
            .query(
                &format!(
                    "SELECT p.object_id, p.room_id FROM object_room p JOIN object_state s ON s.tenant_id=p.tenant_id AND s.object_id=p.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                     WHERE p.tenant_id=$1 AND p.object_id = ANY($2) AND p.valid_to IS NULL AND p.origin='' \
                     AND EXISTS (SELECT 1 FROM room_anc a WHERE a.tenant_id=p.tenant_id AND a.room_id=p.object_id AND a.depth=0) \
                     AND NOT EXISTS (SELECT 1 FROM {tb} l WHERE l.tenant_id=p.tenant_id AND l.a_id=p.object_id AND l.valid_to IS NULL)"
                ),
                &[&tenant, &cand],
            )
            .await
            .map_err(db)?;
        for r in rows {
            self.set_parent_link(r.get(0), r.get(1)).await?;
        }
        Ok(())
    }

    /// The targets of the links transaction `t` creates, at its end: each one still exists
    /// (`reference.target_deleted`) and has the type its reference needs (`reference.type_lost`).
    /// What it deletes is checked like the deletes of any order ([`Exec::check_referenced`]). A
    /// link whose holder is deleted as well is no longer checked: the links of a deleted object
    /// stay as its record (a hook deleted what pointed at an object the transaction deletes).
    async fn check_pending_targets_at_end(&self, t: Uuid, violations: &mut Vec<Value>) -> Result<()> {
        let tenant = self.tenant();
        for r in &self.m.catalog.references {
            let sql = format!(
                "SELECT DISTINCT x.b_id FROM {} x JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.a_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                 WHERE x.tenant_id=$1 AND x.pending_tx=$2 AND x.valid_to IS NULL ORDER BY x.b_id",
                ref_table(r)
            );
            for row in self.tx.query(&sql, &[&tenant, &t]).await.map_err(db)? {
                let b: Uuid = row.get(0);
                match state_of(self.tx, tenant, b, None).await? {
                    Some(st) if st.deleted.is_none() => {}
                    _ => {
                        violations
                            .push(json!({"error_id": "reference.target_deleted", "object": b, "reference": r.name, "end": r.target.end}));
                        continue;
                    }
                }
                let need = &r.target.type_name;
                // a type the transaction detached itself is reported with its detach
                if need == ANY || self.detached.contains(&b) {
                    continue;
                }
                let set: BTreeSet<String> = types_of(self.tx, tenant, b, None).await?.into_keys().collect();
                if !self.m.set_is_a(&set, need) {
                    violations.push(
                        json!({"error_id": "reference.type_lost", "object": b, "reference": r.name, "end": r.target.end, "type": need}),
                    );
                }
            }
        }
        Ok(())
    }

    pub(crate) async fn check_end_state(&mut self) -> Result<()> {
        self.restore_parent_links().await?;
        self.settle_moves().await?;
        self.settle_room_grant().await?;
        self.freeze_marked().await?;
        self.check_unique_in_room().await?;
        self.check_identifying().await?;
        self.check_single_whole().await?;
        self.check_cloned().await?;
        // nothing the order deleted is still pointed at by a live reference from outside
        self.check_referenced().await?;
        let tenant = self.tenant();
        let mut violations: Vec<Value> = vec![];
        let checked: BTreeSet<Uuid> = self.touched.union(&self.ends).copied().collect();
        // states and types of all of them in two statements
        let list: Vec<Uuid> = checked.iter().copied().collect();
        let states = crate::read::states_of(self.tx, tenant, &list).await?;
        let mut types = crate::read::types_of_many(self.tx, tenant, &list).await?;
        for id in checked {
            match states.get(&id) {
                Some(st) if st.deleted.is_none() => {}
                _ => continue, // deleted objects only matter for their neighbours
            }
            let set: BTreeSet<String> = types.remove(&id).unwrap_or_default().into_keys().collect();
            // `@requires` is checked where the order changed the object's types (created,
            // attached, detached): an object never gains or loses a type into a set that misses
            // what one of its types requires. An object whose types the order left alone is not
            // held to a requirement that a newer catalog added (the module's upgrade attaches
            // the host; frozen objects keep their types); the module sync counts them
            // (`requiresUnmet`).
            let retyped = self.new_objects.contains(&id) || self.attached.contains(&id) || self.detached.contains(&id);
            for t in set.iter().filter(|_| retyped) {
                let def = self.m.require_type(t)?;
                let req = &def.requires;
                if req.types.is_empty() {
                    continue;
                }
                let ok = match req.mode {
                    RequireMode::Any => req.types.iter().any(|x| self.m.set_is_a(&set, x)),
                    RequireMode::All => req.types.iter().all(|x| self.m.set_is_a(&set, x)),
                };
                if !ok {
                    violations.push(json!({"error_id": "type.precondition", "object": id, "type": t, "requires": req.types}));
                }
            }
            for (r, side) in self.m.ends_for(&set) {
                let end = match side {
                    Side::Holder => &r.holder,
                    Side::Target => &r.target,
                };
                if end.min == 0 && end.max.is_none() {
                    continue;
                }
                let n = self.count_end(r, side, id).await?;
                // a datum end of an object frozen before this order lost a link only through the
                // delete of its target: its frozen version keeps the link, nobody can mend it
                let short = n < end.min as i64
                    && !(r.is_datum(side) && crate::read::frozen_version(self.tx, tenant, id).await?.is_some_and(|v| v < self.txn));
                if short || end.max.map(|mx| n > mx as i64).unwrap_or(false) {
                    violations.push(json!({"error_id": "cardinality.violated", "object": id, "end": end.end, "reference": r.name, "count": n, "min": end.min, "max": end.max}));
                }
            }
            if self.detached.contains(&id) {
                // references that need a type the object no longer has
                for r in &self.m.catalog.references {
                    for (side, col_this, col_other, need) in
                        [(Side::Holder, "a_id", "b_id", &r.holder.type_name), (Side::Target, "b_id", "a_id", &r.target.type_name)]
                    {
                        if need == ANY || self.m.set_is_a(&set, need) {
                            continue;
                        }
                        // a link to a deleted object stays open but does not hold the type
                        let sql = format!(
                            "SELECT count(*) FROM {} x JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.{col_other} \
                             AND s.valid_to IS NULL AND s.deleted_at IS NULL WHERE x.tenant_id=$1 AND x.{col_this}=$2 AND x.valid_to IS NULL",
                            ref_table(r)
                        );
                        let n: i64 = self.tx.query_one(&sql, &[&tenant, &id]).await.map_err(db)?.get(0);
                        if n > 0 {
                            let end = if side == Side::Holder { &r.holder.end } else { &r.target.end };
                            violations.push(json!({"error_id": "reference.type_lost", "object": id, "reference": r.name, "end": end, "count": n, "type": need}));
                        }
                    }
                }
            }
        }
        // the end of an explicit transaction: what its links point to stayed (a delete lock of
        // the transaction kept it), checked once more here
        if let Some(t) = self.ctx.order.transaction.filter(|_| self.ctx.order.tx_end) {
            self.check_pending_targets_at_end(t, &mut violations).await?;
        }
        if violations.is_empty() {
            Ok(())
        } else {
            // a violation at a room or whole taken from a model object is reported without it
            let mut e = BaseError::conflict("integrity.violated", "the end state violates integrity rules");
            let n = violations.len();
            violations.retain(|v| {
                v.get("object").and_then(|o| o.as_str()).and_then(|o| Uuid::parse_str(o).ok()).is_none_or(|o| !self.unnamed.contains(&o))
            });
            if violations.len() < n {
                e = e.with("unnamed", (n - violations.len()).to_string());
            }
            Err(e.with("violations", Value::Array(violations)))
        }
    }
}

/// `value.not_unique` for an `@identifying` value a deleted object holds: it lies in the deleted
/// objects until they are restored or removed for good. The deleted object is not named.
fn held_by_deleted(t: &str, attr: &str, id: Uuid) -> BaseError {
    BaseError::conflict("value.not_unique", "the value is held by a deleted object: it lies in the deleted")
        .with("type", t)
        .with("attribute", attr)
        .with("id", id.to_string())
        .with("deleted", true)
        .hint("the value lies in the deleted: choose another value; it becomes free when the deleted object is removed for good")
}

/// `object.second_whole`: object `id` ends the order as a part of more than one live whole;
/// `count` of them the caller may read, over the part references `via`. The wholes are not
/// named, nor the object when it was taken from a model object or the caller may not read it.
fn second_whole(id: Option<Uuid>, via: &[&str], count: usize) -> BaseError {
    let mut e = BaseError::conflict("object.second_whole", "an object is a part of one whole only");
    if let Some(id) = id {
        e = e.with("id", id.to_string());
    }
    e.with("references", via.join(", "))
        .with("count", count)
        .hint("an object is a part of one whole only: end its links to its other wholes in the same order (unlink, or link with replace over the same reference); `count` says how many of its wholes you may read")
}

/// The live part links (rows: part reference index, part, whole) of the live objects that hold a
/// current part link among the link ids `$2` (tenant `$1`), with `pending` also those pending in
/// transaction `$3`, over every part reference in one statement; none without part references.
fn second_whole_sql(m: &Model, pending: bool) -> Option<String> {
    let refs = crate::parts::part_refs(m);
    if refs.is_empty() {
        return None;
    }
    let mut made: Vec<String> = refs
        .iter()
        .map(|r| format!("SELECT a_id FROM {} WHERE tenant_id=$1 AND id = ANY($2) AND valid_to IS NULL", ref_table(r)))
        .collect();
    if pending {
        made.extend(
            refs.iter().map(|r| format!("SELECT a_id FROM {} WHERE tenant_id=$1 AND pending_tx=$3 AND valid_to IS NULL", ref_table(r))),
        );
    }
    let all: Vec<String> = refs
        .iter()
        .enumerate()
        .map(|(k, r)| {
            format!(
                "SELECT {k}::int4 AS k, x.a_id, x.b_id FROM {} x \
                 JOIN object_state w ON w.tenant_id=x.tenant_id AND w.object_id=x.b_id AND w.valid_to IS NULL AND w.deleted_at IS NULL \
                 WHERE x.tenant_id=$1 AND x.a_id = ANY(ARRAY(SELECT a_id FROM c)) AND x.valid_to IS NULL",
                ref_table(r)
            )
        })
        .collect();
    Some(format!(
        "WITH c AS (SELECT DISTINCT m.a_id FROM ({}) m JOIN object_state s ON s.tenant_id=$1 AND s.object_id=m.a_id \
         AND s.valid_to IS NULL AND s.deleted_at IS NULL) SELECT k, a_id, b_id FROM ({}) u",
        made.join(" UNION ALL "),
        all.join(" UNION ALL ")
    ))
}

/// Live objects that are parts of more than one live whole, per tenant: (tenant, how many, up to
/// `examples` of their ids), over every part reference in one statement. Such objects stem from
/// before the kernel kept an object to one whole, or from a module update that made an existing
/// reference a part reference; they stay as they are, and an order that links one of them to a
/// whole while it keeps more than one is refused (`object.second_whole`).
pub async fn several_wholes<C: GenericClient>(c: &C, m: &Model, examples: i32) -> Result<Vec<(Uuid, i64, Vec<Uuid>)>> {
    let refs = crate::parts::part_refs(m);
    if refs.is_empty() {
        return Ok(vec![]);
    }
    let all: Vec<String> = refs
        .iter()
        .map(|r| {
            format!(
                "SELECT x.tenant_id, x.a_id, x.b_id FROM {} x \
                 JOIN object_state w ON w.tenant_id=x.tenant_id AND w.object_id=x.b_id AND w.valid_to IS NULL AND w.deleted_at IS NULL \
                 WHERE x.valid_to IS NULL",
                ref_table(r)
            )
        })
        .collect();
    let sql = format!(
        "WITH l AS ({}), p AS (SELECT l.tenant_id, l.a_id FROM l \
         JOIN object_state s ON s.tenant_id=l.tenant_id AND s.object_id=l.a_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
         GROUP BY l.tenant_id, l.a_id HAVING count(DISTINCT l.b_id) > 1) \
         SELECT tenant_id, count(*), (array_agg(a_id ORDER BY a_id))[1:$1] FROM p GROUP BY tenant_id ORDER BY tenant_id",
        all.join(" UNION ALL ")
    );
    let rows = c.query(&sql, &[&examples]).await.map_err(db)?;
    Ok(rows.iter().map(|r| (r.get(0), r.get(1), r.get(2))).collect())
}

/// One uniqueness check (`@uniqueIn("room")`): object `id`, attribute `attr` of table type `t`
/// in `room`; with `carrier` among the objects carrying that type only. `key` is the lock key.
pub(crate) struct UniqueCheck {
    key: String,
    id: Uuid,
    t: String,
    attr: String,
    room: Uuid,
    carrier: Option<String>,
    /// `@identifying`: a deleted object still holds the value.
    keep: bool,
}

/// The frozen whole that a delete of `all` (the object and its parts) leaves behind, if any: a
/// whole of any of them, at any level above it, that the delete does not take along and that is
/// frozen. Such a delete is refused (`object.frozen`, [`Exec::delete_hits_frozen`]), and `_may`
/// answers `delete: false` for it ([`Store::may_now`]).
pub(crate) async fn frozen_whole_left<C: GenericClient>(m: &Model, c: &C, tenant: Uuid, all: &[Uuid]) -> Result<Option<Uuid>> {
    let taken: BTreeSet<Uuid> = all.iter().copied().collect();
    let mut seen: BTreeSet<Uuid> = taken.clone();
    // level by level: the wholes of a level in one statement, which of them are frozen in another.
    // No cap: `seen` ends cycles, and a cap would let a large delete skip the check
    let mut level: Vec<Uuid> = all.to_vec();
    while !level.is_empty() {
        let mut next: Vec<Uuid> = vec![];
        for l in crate::parts::links(c, m, tenant, By::Part, &level, Other::Any, Valid::Current).await? {
            if seen.insert(l.whole) {
                next.push(l.whole);
            }
        }
        if next.is_empty() {
            break;
        }
        let frozen: BTreeSet<Uuid> = c
            .query(
                "SELECT object_id FROM object_state WHERE tenant_id=$1 AND object_id = ANY($2) AND valid_to IS NULL AND frozen",
                &[&tenant, &next],
            )
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect();
        if let Some(w) = next.iter().find(|w| frozen.contains(w)) {
            return Ok(Some(*w));
        }
        level = next;
    }
    Ok(None)
}

/// The uniqueness checks the objects `ids` are subject to.
pub(crate) async fn unique_checks<C: GenericClient>(
    m: &i3cm_core::Model,
    tx: &C,
    tenant: Uuid,
    ids: &BTreeSet<Uuid>,
) -> Result<Vec<UniqueCheck>> {
    let mut checks = vec![];
    // states and types of all of them in two statements
    let list: Vec<Uuid> = ids.iter().copied().collect();
    let states = crate::read::states_of(tx, tenant, &list).await?;
    let mut types = crate::read::types_of_many(tx, tenant, &list).await?;
    for id in ids {
        let Some(st) = states.get(id) else { continue };
        if st.deleted.is_some() {
            continue;
        }
        let set: BTreeSet<String> = types.remove(id).unwrap_or_default().into_keys().collect();
        for room in st.rooms.iter().copied() {
            for t in m.table_types(&set) {
                let def = m.require_type(&t)?;
                for a in def.attributes.iter().filter(|a| a.unique_in.as_deref() == Some("room") && !a.list) {
                    checks.push(UniqueCheck {
                        key: format!("{tenant}|{t}|{}|{room}", a.name),
                        id: *id,
                        t: t.clone(),
                        attr: a.name.clone(),
                        room,
                        carrier: None,
                        keep: a.identifying,
                    });
                }
                // declared on the class: among the objects carrying this type only
                for a in &def.unique_in_room {
                    let Some(owner) = m.defining_type(&t, a) else { continue };
                    checks.push(UniqueCheck {
                        key: format!("{tenant}|{t}|{a}|{room}"),
                        id: *id,
                        t: owner.name.clone(),
                        attr: a.clone(),
                        room,
                        carrier: Some(t.clone()),
                        keep: def.identifying.contains(a),
                    });
                }
            }
        }
    }
    Ok(checks)
}

/// Another current object in the room with the same value, if any, and whether it is deleted
/// (only for an `@identifying` value: a deleted object holds it until it is removed for good;
/// a live holder is found first).
async fn unique_other<C: GenericClient>(m: &i3cm_core::Model, tx: &C, tenant: Uuid, u: &UniqueCheck) -> Result<Option<(Uuid, bool)>> {
    let tb = type_table(m.require_type(&u.t)?);
    let c = crate::schema::col(&u.attr);
    // the rows of a deleted object carry the mark as well, set in the same transaction as the
    // object's (the same `now()`); a type taken off earlier, from a live object or before the
    // object was deleted, does not hold the value
    let live_row = |a: &str| {
        if u.keep {
            format!(" AND ({a}.deleted_at IS NULL OR {a}.deleted_at = s.deleted_at)")
        } else {
            format!(" AND {a}.deleted_at IS NULL")
        }
    };
    // with a carrier type: only the other objects that carry it count
    let only = match &u.carrier {
        Some(ct) => {
            let ctb = type_table(m.require_type(ct)?);
            format!(
                " AND EXISTS (SELECT 1 FROM {ctb} z WHERE z.tenant_id=x.tenant_id AND z.object_id=x.object_id AND z.valid_to IS NULL{})",
                live_row("z")
            )
        }
        None => String::new(),
    };
    let xl = live_row("x");
    let sl = if u.keep { "" } else { " AND s.deleted_at IS NULL" };
    Ok(tx
        .query_opt(
            &format!(
                "SELECT x.object_id, s.deleted_at IS NOT NULL FROM {tb} x JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.object_id AND s.valid_to IS NULL{sl} \
                 WHERE x.tenant_id=$1 AND x.valid_to IS NULL{xl} AND x.object_id<>$2 AND EXISTS (SELECT 1 FROM object_room p WHERE p.tenant_id=x.tenant_id AND p.object_id=x.object_id AND p.room_id=$3 AND p.valid_to IS NULL){only} \
                 AND x.{c} = (SELECT y.{c} FROM {tb} y WHERE y.tenant_id=$1 AND y.object_id=$2 AND y.valid_to IS NULL AND y.deleted_at IS NULL) \
                 ORDER BY s.deleted_at IS NOT NULL LIMIT 1"
            ),
            &[&tenant, &u.id, &u.room],
        )
        .await
        .map_err(db)?
        .map(|r| (r.get(0), r.get(1))))
}

/// The first conflict with `@uniqueIn("room")` object `id` has now in one of the attributes
/// `attrs` (defining type, attribute), under the locks the end of an order takes: the type named
/// in the error, the attribute and the other object.
pub(crate) async fn unique_in_room_conflict<C: GenericClient>(
    m: &i3cm_core::Model,
    tx: &C,
    tenant: Uuid,
    id: Uuid,
    attrs: &BTreeSet<(String, String)>,
) -> Result<Option<(String, String, Uuid)>> {
    let mut checks: Vec<UniqueCheck> = unique_checks(m, tx, tenant, &BTreeSet::from([id]))
        .await?
        .into_iter()
        .filter(|u| attrs.contains(&(u.t.clone(), u.attr.clone())))
        .collect();
    checks.sort_by(|x, y| x.key.cmp(&y.key));
    checks.dedup_by(|x, y| x.key == y.key);
    for u in &checks {
        tx.execute("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))", &[&u.key]).await.map_err(db)?;
    }
    for u in &checks {
        if let Some((o, _)) = unique_other(m, tx, tenant, u).await? {
            return Ok(Some((u.carrier.clone().unwrap_or_else(|| u.t.clone()), u.attr.clone(), o)));
        }
    }
    Ok(None)
}

/// Conflicts with `@uniqueIn("room")` the objects `ids` have now, without judgement and without a
/// lock (a concurrent order is not seen): `error_id`, the existing object `id` (only if `ctx` may
/// read it), `object` (the object checked), `type`, `attribute`, `room`. The check at the end of
/// the order stays the one that decides.
pub async fn unique_conflicts<C: GenericClient>(store: &crate::Store, tx: &C, ctx: &Ctx, ids: &BTreeSet<Uuid>) -> Result<Vec<Value>> {
    let mut out = vec![];
    for u in unique_checks(&store.model, tx, ctx.tenant, ids).await? {
        if let Some((o, deleted)) = unique_other(&store.model, tx, ctx.tenant, &u).await? {
            let id = if deleted { "value.not_unique" } else { "integrity.not_unique" };
            let mut v = serde_json::json!({"error_id": id, "object": u.id.to_string(), "type": u.carrier.clone().unwrap_or_else(|| u.t.clone()), "attribute": u.attr, "room": u.room.to_string()});
            if deleted {
                v["deleted"] = Value::Bool(true);
            } else if store.readable_on(tx, ctx, o).await? {
                v["id"] = Value::String(o.to_string());
            }
            out.push(v);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod seen_tests {
    use super::*;
    use serde_json::json;

    /// A part runs the delete hooks of a module whose type it carries unless it hangs at the
    /// wholes of the delete over that module's own references only.
    #[test]
    fn cascade_fires_unless_over_the_modules_own_references() {
        let watching: BTreeSet<String> = ["m".to_string(), "x".to_string()].into();
        let types = vec!["m:Doc".to_string(), "x:Item".to_string(), "base:Object".to_string()];
        let set = |v: &[&'static str]| v.iter().copied().collect::<BTreeSet<&str>>();
        let fires = |via: &[&'static str]| cascade_fires(&types, &set(via), &watching).into_iter().collect::<Vec<_>>();
        assert_eq!(fires(&["m"]), vec!["x"], "over m's own reference only x runs");
        assert_eq!(fires(&["x"]), vec!["m"], "over x's reference m runs");
        assert_eq!(fires(&["base"]), vec!["m", "x"], "the kernel's references are foreign to every module");
        assert_eq!(fires(&["m", "x"]), vec!["m", "x"], "one foreign link suffices");
        assert!(cascade_fires(&types, &set(&["m"]), &["m".to_string()].into()).is_empty());
        assert!(!cascade_may_fire(&set(&["m"]), &["m".to_string()].into()), "a cascade within one module reads no types");
        assert!(cascade_may_fire(&set(&["base"]), &["m".to_string()].into()));
    }

    fn model() -> Model {
        Model::new(
            serde_json::from_value(json!({
                "format": 1,
                "modules": [{"name": "m", "requires": [], "rooms": [], "profiles": [], "i18n": {}}],
                "types": [{"name": "m:A", "ns": "m", "local": "A", "abstract": false, "extends": null, "attributes": [],
                    "requires": {"mode": "any", "types": []}, "imprintsOn": [], "brings": [], "content": null, "textTypes": []}],
                "references": [],
                "textTypes": []
            }))
            .unwrap(),
        )
        .unwrap()
    }

    /// An operation that can change what an account sees empties the cache (also the entries the
    /// hooks of module code made after its read check); one that cannot keeps it.
    #[test]
    fn a_visibility_change_forgets_what_was_seen() {
        let m = model();
        let (me, x, room) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let op = |v: Value| serde_json::from_value::<Op>(v).unwrap();
        for changing in [
            op(json!({"op": "remove", "id": x.to_string(), "room": room.to_string()})),
            op(json!({"op": "move", "id": x.to_string(), "room": room.to_string()})),
            op(json!({"op": "delete", "id": x.to_string()})),
            op(json!({"op": "unlink", "id": x.to_string(), "end": "parent"})),
        ] {
            let mut seen: Seen = [(me, x)].into();
            assert!(forget_seen(&m, &changing, &mut seen), "{changing:?}");
            assert!(seen.is_empty(), "{changing:?}");
        }
        let mut seen: Seen = [(me, x)].into();
        let update = op(json!({"op": "update", "id": x.to_string(), "types": {"m:A": {}}}));
        assert!(!forget_seen(&m, &update, &mut seen));
        assert!(seen.contains(&(me, x)));
    }
}

#[cfg(test)]
mod hint_tests {
    /// The hint of `object.second_whole` is the table's, so that it is given in the caller's
    /// language (only a hint equal to the table's is translated).
    #[test]
    fn the_second_whole_hint_is_the_tables() {
        let e = super::second_whole(None, &["x:A.b"], 1);
        assert_eq!(e.hint.as_deref(), i3cm_core::hints::hint_for("object.second_whole"));
        assert!(i3cm_core::hints::description_in("object.second_whole", "de").is_some());
    }
}

#[cfg(test)]
mod media_type_tests {
    #[test]
    fn media_types_are_stored_lower_case_without_parameters() {
        assert_eq!(super::normalize_media_type("Text/Plain; charset=UTF-8"), "text/plain");
        assert_eq!(super::normalize_media_type(" application/PDF "), "application/pdf");
        assert_eq!(super::normalize_media_type(""), "application/octet-stream");
    }
}
