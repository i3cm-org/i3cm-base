//! The type catalog produced by `typecat` from the TypeScript type definitions.

use crate::error::{BaseError, Result};
use crate::pages::PageDef;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

pub const FORMAT: u32 = 1;
/// Pseudo type name for "any object" (reference targets) and "all types" (rights).
pub const ANY: &str = "*";

/// The link of a clone to the object it was cloned from (`{"op": "clone"}`).
pub const CLONED_FROM: &str = "base:clonedFrom";
/// The end names of `base:clonedFrom`, reserved for it (typecat: `reference.reserved_end`).
pub const RESERVED_ENDS: [&str; 2] = ["clonedFrom", "clones"];

/// `base:clonedFrom`: held by any object, a lookup at the source. No cardinality: the kernel sets
/// one link per clone, and an end without bounds costs no check at the end of every order.
fn cloned_from_ref() -> RefDef {
    RefDef {
        name: CLONED_FROM.into(),
        holder: End { type_name: ANY.into(), end: "clonedFrom".into(), min: 0, max: None, kind: String::new() },
        target: End { type_name: ANY.into(), end: "clones".into(), min: 0, max: None, kind: String::new() },
        part_of: false,
        inherit_rights: false,
        rights_widened: false,
        ordered: false,
        mutual: false,
        rights_relevant: false,
        no_clone: true,
        weak: false,
        seat: None,
    }
}
/// The fields every failure type carries (generated per processing type, `@retries`).
pub const FAILURE: &str = "base:Failure";
/// The technical log of a failure: an object of the kernel in the park room of `base`.
pub const FAILURE_LOG: &str = "base:FailureLog";
/// Most attempts a processing type may declare (`@retries`).
pub const MAX_RETRIES: u32 = 20;
/// The settings of a person for one module (see [`Model::settings_type`]).
pub const PERSON_SETTINGS: &str = "base:PersonSettings";
/// The configuration of a module in a tenant (see [`Model::config_type`]).
pub const MODULE_CONFIG: &str = "base:ModuleConfig";
/// The profile the kernel assigns to each person at the person's own room.
pub const SELF_PROFILE: &str = "base:self";
/// The abstract supertype of rooms and folders (`name`). Its part follows the right on
/// `base:Room`, else on `base:Folder` of the same object; rights never name it.
pub const STRUCTURE: &str = "base:Structure";
/// A room: carrier of rights.
pub const ROOM: &str = "base:Room";
/// A folder: orders objects without giving rights.
pub const FOLDER: &str = "base:Folder";
/// A sub-folder is a part of its parent folder: a chain without a depth limit (only cycles are
/// refused, `folder.cycle`).
pub const FOLDER_PARENT: &str = "base:Folder.parent";
/// The reference of a room to its parent room; on a room that is a folder too its ends `parent`
/// and `children` win over the folder's.
pub const ROOM_PARENT: &str = "base:Room.parent";
/// A top folder as a part of the object it belongs to.
pub const FOLDER_OF: &str = "base:Folder.of";
/// What a folder files: a weak reference to any object.
pub const FOLDER_ITEMS: &str = "base:Folder.items";
/// Content the kernel kept for a person from a refused save (a case in the person's own room).
pub const SAVED_DOCUMENT: &str = "base:SavedDocument";
/// Why a save did not reach its object: the part that makes a kept document an open case.
pub const SAVE_CONFLICT: &str = "base:SaveConflict";
/// The kind of a room (`base:Room.kind`, `<module>:<kind>`): set once, never changed.
pub const ROOM_KIND_ATTR: &str = "kind";
/// The seat a group is (`base:Group.seat`, `<module>:<kind>/<seat>`): set by the kernel only.
pub const GROUP_SEAT_ATTR: &str = "seat";
/// Prefix of the names of seat groups (`seat:<room>:<seat>`), reserved for them, and of the
/// `origin` of their assignments (`seat:<module>:<kind>/<seat>`).
pub const SEAT_PREFIX: &str = "seat:";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Catalog {
    pub format: u32,
    pub modules: Vec<Module>,
    pub types: Vec<TypeDef>,
    pub references: Vec<RefDef>,
    #[serde(rename = "textTypes")]
    pub text_types: Vec<TextTypeDef>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Module {
    pub name: String,
    pub requires: Vec<String>,
    pub rooms: Vec<String>,
    pub profiles: Vec<ProfileDef>,
    pub i18n: BTreeMap<String, String>,
    #[serde(default)]
    pub aspects: Vec<AspectDef>,
    #[serde(default)]
    pub operations: Vec<OperationDef>,
    #[serde(default)]
    pub hooks: Vec<HookDef>,
    #[serde(default)]
    pub schedules: Vec<ScheduleDef>,
    #[serde(default)]
    pub carriers: Vec<CarrierDef>,
    /// Named filters (qualified names), referenced as `@name` from profiles and aspects.
    #[serde(default)]
    pub filters: Vec<FilterDef>,
    /// Activated by the kernel itself: in every tenant (`true`), or in every development tenant
    /// and nowhere else (`"development"`); see [`Mandatory`].
    #[serde(default)]
    pub mandatory: Mandatory,
    /// Only for development tenants: activation elsewhere is refused.
    #[serde(rename = "developmentOnly", default)]
    pub development_only: bool,
    /// The smallest kernel version the module runs on (`MAJOR.MINOR.PATCH`, optionally with a
    /// SemVer pre-release such as `0.13.0-alpha.2`); an older kernel leaves the module out at
    /// start and refuses to install it.
    #[serde(rename = "minKernel", default, skip_serializing_if = "Option::is_none")]
    pub min_kernel: Option<String>,
    /// Features the kernel must list in `GET /v1/version` (`features`) for the module to run; a
    /// kernel lacking one leaves the module out at start and refuses to install it.
    #[serde(rename = "kernelFeatures", default, skip_serializing_if = "Vec::is_empty")]
    pub kernel_features: Vec<String>,
    /// Entry file of the module's browser code (`<name>.js` under `ui/<name>/`), if it has any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui: Option<String>,
    /// The module's own version (`module.version` in its declaration), if it names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// What the module's park room may hold besides structure (`park.types`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub park: Option<ParkDef>,
    /// Browser pages of the module, each for one level (see [`crate::pages`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pages: Vec<PageDef>,
    /// Where the module starts in the color scheme (`color` in `module.ts`); none: 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<ColorDef>,
    /// Placement rules (see [`crate::placement`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub placements: Vec<crate::placement::PlacementDef>,
    /// Assurances (see [`crate::placement`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assurances: Vec<crate::placement::AssuranceDef>,
    /// The module's icons (`ui/icons/*.svg`) as typecat checked them, by file name; served under
    /// `/v1/ui/modules/<module>/icons/<file>`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub icons: BTreeMap<String, String>,
    /// The drone forms the module brings (`drones.json` of its package, see [`crate::drones`]):
    /// activating the module in a tenant requests a deployment per form.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drones: Option<serde_json::Value>,
    /// The module offers the panes of agents (`pane` in `module.ts`): `GET /v1/agents/{a}/pane`
    /// and `POST /v1/agents/{a}/pane/keys` run its operations `show` and `keys`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane: Option<PaneDef>,
    /// The module's folder types (`folderTypes` in `module.ts`): subtypes of `base:Folder` of
    /// its own, with their compartments and what may be filed in them.
    #[serde(rename = "folderTypes", default, skip_serializing_if = "Vec::is_empty")]
    pub folder_types: Vec<FolderTypeDef>,
    /// The module's room kinds (`roomKinds` in `module.ts`): templates of rooms with seats.
    #[serde(rename = "roomKinds", default, skip_serializing_if = "Vec::is_empty")]
    pub room_kinds: Vec<RoomKindDef>,
}

/// The text of a title in language `lang`, else in English, else in any language; `None` without
/// any.
pub fn title_in(title: &BTreeMap<String, String>, lang: &str) -> Option<String> {
    let primary = lang.split(['-', '_']).next().unwrap_or(lang);
    title.get(primary).or_else(|| title.get("en")).or_else(|| title.values().next()).cloned()
}

/// A room kind of a module (`roomKinds` in `module.ts`): the template of rooms that carry it in
/// `base:Room.kind` (`<module>:<name>`). It names the seats of such a room, each with the
/// profiles of the module a holder gets at the room (and below it). `serves`: the type of the
/// module's objects such a room serves and their reference to the room (`via`). `folder`: rooms
/// of the kind are coincident structures (`true`, or `{types}` to limit what the folder shows),
/// with the module's operations for the folder routes (`folderOperations`). `retired`: no new
/// rooms of the kind and no new seating.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RoomKindDef {
    pub name: String,
    #[serde(default)]
    pub title: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serves: Option<ServesDef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<KindFolder>,
    #[serde(rename = "folderOperations", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub folder_operations: BTreeMap<String, FolderOperationDef>,
    #[serde(default)]
    pub seats: Vec<SeatDef>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub retired: bool,
}

impl RoomKindDef {
    /// Rooms of the kind are coincident structures (room and folder in one).
    pub fn is_folder(&self) -> bool {
        match &self.folder {
            Some(KindFolder::Flag(b)) => *b,
            Some(KindFolder::Types { .. }) => true,
            None => false,
        }
    }

    /// The seat `name` of the kind.
    pub fn seat(&self, name: &str) -> Option<&SeatDef> {
        self.seats.iter().find(|s| s.name == name)
    }
}

/// The keys `folderOperations` of a room kind may name: the folder routes on a coincident
/// structure run these operations of the module.
pub const FOLDER_OPERATION_KEYS: [&str; 6] = ["file", "unfile", "mkdir", "rmdir", "rename", "upload"];

/// The type a room kind serves, and the reference of that type to the room (`Ref<base:Room>`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ServesDef {
    #[serde(rename = "type")]
    pub type_name: String,
    pub via: String,
}

/// `folder` of a room kind: `true`, or the types the folder shows.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum KindFolder {
    Flag(bool),
    Types { types: Vec<String> },
}

/// An operation of the module the folder routes run on a coincident structure of the kind, with
/// its title per language.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FolderOperationDef {
    pub op: String,
    #[serde(default)]
    pub title: BTreeMap<String, String>,
}

/// How a seat is filled: only by the module's code (`operation`), or also directly by anyone who
/// may grant its profiles there (`grant`).
pub const SEAT_FILL: [&str; 2] = ["operation", "grant"];

/// A seat of a room kind: holders (accounts and groups; with `single` one account) get the
/// profiles of the seat at the room. `fill` says who seats (see [`SEAT_FILL`]); `operation` names
/// the module's operation the frame offers for seating (input `{room, seat, holder, change}`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SeatDef {
    pub name: String,
    #[serde(default)]
    pub title: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub description: BTreeMap<String, String>,
    pub profiles: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub single: bool,
    pub fill: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<String>,
    #[serde(rename = "operationTitle", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub operation_title: BTreeMap<String, String>,
}

impl SeatDef {
    /// Seated directly (`grant`) as well as by the module's code.
    pub fn by_grant(&self) -> bool {
        self.fill == "grant"
    }
}

/// A reference whose links the kernel derives from the holders of seats (`@seat(kind, seats)`):
/// the kind (`<module>:<name>`) and its seats, whose holders the reference names (a union).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SeatSource {
    pub kind: String,
    pub seats: Vec<String>,
}

/// A folder type of a module: a subtype of `base:Folder` the module defines. The kernel creates
/// its compartments as sub-folders with each new folder of the type (not for a coincident
/// structure), and files only objects of the types `accepts` names (`folder.type_not_accepted`;
/// none: any). `upload` names the operation of the module that uploads into such a folder.
/// `itemsFrom` and `nameFrom` name, for a type that became a folder type later (`extends
/// base:Folder` added in an update), the stored names its items and its name had under the
/// type's own part before: the module sync moves those values into `base:Folder.items` and
/// `base:Structure.name` of each existing object.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FolderTypeDef {
    #[serde(rename = "type")]
    pub type_name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub compartments: Vec<CompartmentDef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accepts: Vec<String>,
    #[serde(rename = "itemsFrom", default, skip_serializing_if = "Option::is_none")]
    pub items_from: Option<String>,
    #[serde(rename = "nameFrom", default, skip_serializing_if = "Option::is_none")]
    pub name_from: Option<String>,
    /// The folder type a new sub-folder of such a folder takes when the route is given none
    /// (`children`); none: the folder's own type.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub children: Option<String>,
}

/// A compartment of a folder type: a sub-folder that always exists, with its key (`compartment`
/// of the sub-folder) and its title per language.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CompartmentDef {
    pub key: String,
    #[serde(default)]
    pub title: BTreeMap<String, String>,
}

impl CompartmentDef {
    /// The title in language `lang`, else in English, else any, else the key.
    pub fn title_in(&self, lang: &str) -> String {
        title_in(&self.title, lang).unwrap_or_else(|| self.key.clone())
    }
}

/// A module as provider of agent panes: the type of its objects that point to an agent account
/// (over exactly one reference to `base:AgentAccount` or a subtype), and the two operations the
/// kernel runs in the caller's identity. Both operations are `directOnly` (`pane.not_direct`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PaneDef {
    #[serde(rename = "type")]
    pub type_name: String,
    pub show: String,
    pub keys: String,
}

/// The module's place in the color scheme: the number it starts at. The kernel does not check it
/// against the length of a scheme; after the scheme's last number it goes on at 0.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ColorDef {
    pub start: u32,
}

/// When the kernel activates a module by itself (`mandatory` in the catalog): `false` never (the
/// tenant administrator activates it), `true` in every tenant from its creation, `"development"`
/// in every development tenant (at creation and in the module sync) and never elsewhere.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Mandatory {
    #[default]
    No,
    Yes,
    Development,
}

impl Mandatory {
    /// Whether the module is active by itself in a tenant of this kind.
    pub fn in_tenant(self, development: bool) -> bool {
        match self {
            Mandatory::No => false,
            Mandatory::Yes => true,
            Mandatory::Development => development,
        }
    }
}

impl Serialize for Mandatory {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        match self {
            Mandatory::No => s.serialize_bool(false),
            Mandatory::Yes => s.serialize_bool(true),
            Mandatory::Development => s.serialize_str("development"),
        }
    }
}

impl<'de> Deserialize<'de> for Mandatory {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Flag(bool),
            Word(String),
        }
        match Raw::deserialize(d)? {
            Raw::Flag(false) => Ok(Mandatory::No),
            Raw::Flag(true) => Ok(Mandatory::Yes),
            Raw::Word(w) if w == "development" => Ok(Mandatory::Development),
            Raw::Word(w) => Err(serde::de::Error::custom(format!("mandatory is true, false or \"development\", not {w:?}"))),
        }
    }
}

/// The park room of a module: a room outside the tree under `root` that only the module writes
/// (its carriers through `impersonate`, and the module sync).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ParkDef {
    /// Types allowed in the park room and below it, besides rooms, groups, memberships and
    /// assignments: the module's own types and those of modules it requires.
    #[serde(default)]
    pub types: Vec<String>,
}

impl Module {
    /// The declared room paths of the module under `root` (not under its park room).
    pub fn tree_rooms(&self) -> impl Iterator<Item = &String> {
        self.rooms.iter().filter(|r| !is_park_path(r))
    }

    /// `mandatory` as the kernel lists it (`GET /v1/modules`, WIT `modules`): `base` is always
    /// mandatory, whatever its declaration says.
    pub fn listed_mandatory(&self) -> Mandatory {
        if self.name == "base" { Mandatory::Yes } else { self.mandatory }
    }
}

/// Whether a declared room path lies in the module's park room (`park` or `park/...`).
pub fn is_park_path(path: &str) -> bool {
    path == "park" || path.starts_with("park/")
}

/// An operation exported by a module's WebAssembly component.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OperationDef {
    pub name: String,
    /// Carriers of the same module the operation may impersonate.
    #[serde(default)]
    pub impersonates: Vec<String>,
    /// A data source: it only reads, whoever calls it (REST, another module, a schedule); every
    /// write it or what it calls tries is refused with `module.read_only`.
    #[serde(rename = "dataSource", default, skip_serializing_if = "std::ops::Not::not")]
    pub data_source: bool,
    /// Runs only as a hook of its module: a request, a schedule, a user function or another
    /// operation (`call`, `call-data`) calling it is refused with `module.hook_only`, so nobody can
    /// pass it hook parameters (`phase`, `on`, …) of their own.
    #[serde(rename = "hookOnly", default, skip_serializing_if = "std::ops::Not::not")]
    pub hook_only: bool,
    /// Runs only when an account started it with a request of its own (`POST
    /// /v1/modules/{m}/ops/{op}`, a function at a node, a pane route): a call from module code
    /// (`call`, `call-data`, also of its own module), a hook, a schedule or a generator is refused
    /// with `operation.direct_only`.
    #[serde(rename = "directOnly", default, skip_serializing_if = "std::ops::Not::not")]
    pub direct_only: bool,
    /// As `directOnly`, and the account is a person's: an agent account (a drone, a module
    /// carrier, an invited agent) is refused with `operation.human_only`.
    #[serde(rename = "humanOnly", default, skip_serializing_if = "std::ops::Not::not")]
    pub human_only: bool,
    /// The answer carries a secret (a redemption code from `issue-redeem-code`): it is not kept
    /// for a repeat with the same `Idempotency-Key` (a repeat answers
    /// `idempotency.secret_result`), nor as the result of a generator run.
    #[serde(rename = "secretResult", default, skip_serializing_if = "std::ops::Not::not")]
    pub secret_result: bool,
    /// Runs only when the kernel starts it for a caller (the operations of folder routes and
    /// uploads): a request, a hook, a schedule or module code calling it is refused with
    /// `operation.kernel_only`; `caller` is in the call's context, never in its input.
    #[serde(rename = "kernelOnly", default, skip_serializing_if = "std::ops::Not::not")]
    pub kernel_only: bool,
}

impl OperationDef {
    /// Started only by a request of an account (`directOnly`, or `humanOnly`, which implies it).
    pub fn direct(&self) -> bool {
        self.direct_only || self.human_only
    }
}

/// A named filter: a condition in the filter language on objects of a type (and its subtypes).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FilterDef {
    /// Qualified name, e.g. `dms:needsMd`.
    pub name: String,
    #[serde(rename = "type")]
    pub type_name: String,
    #[serde(rename = "where")]
    pub filter: String,
    /// Only the first `n` objects per group (`first`): a window over all objects matching
    /// `where`, see [`FirstDef`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first: Option<FirstDef>,
    /// `openWork`: an object the filter finds is work still in progress. It keeps its room from
    /// being protected and itself from being frozen (finally failed objects excepted). Evaluated
    /// by the kernel without a caller, so the filter may not use `%me`.
    #[serde(rename = "openWork", default, skip_serializing_if = "std::ops::Not::not")]
    pub open_work: bool,
}

/// `first: { n, per, order }` of a named filter: of the objects matching its `where`, only the
/// first `n` per group count, the groups formed by the keys `per` (none: one group), the
/// objects ranked by the keys `order` (none: creation time), ties by id. A key names an
/// attribute (also of a host or attached type) or `_createdAt`, in `per` also a reference end that
/// reaches at most one object or `_room`; an order key may end in ` asc` or ` desc`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FirstDef {
    pub n: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub per: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub order: Vec<String>,
}

/// A hook: an operation of the module run around writes. Either on a type (`on`: `create`,
/// `update`, `delete`, `content`, `text`) or on a named filter (`filter` with `on`: `enter`,
/// `leave`: an object written in the order entered or left the filter). A hook in phase
/// `transaction` runs once at the end of a transaction with the list of the changed objects of
/// its type; its `on` is one kind, a list of kinds (stored comma-separated, see
/// [`HookDef::kinds`]) or empty for all kinds.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HookDef {
    #[serde(rename = "type", default, skip_serializing_if = "String::is_empty")]
    pub type_name: String,
    /// Only for `on: "seat"`: the room kind (`<module>:<name>`) whose seating changes fire it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Named filter (`@name` or `@ns:name`) of a filter hook.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<String>,
    /// Only for `on: "text"`: the (qualified) text type.
    #[serde(rename = "textType", default, skip_serializing_if = "Option::is_none")]
    pub text_type: Option<String>,
    /// Only for `on: "link"` / `"unlink"`: the reference end, seen from an object of `type`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<String>,
    /// The event; in phase `transaction` the kinds of change, comma-separated (written as a list
    /// in the manifest and the catalog), empty for all.
    #[serde(default, skip_serializing_if = "String::is_empty", serialize_with = "on_ser", deserialize_with = "on_de")]
    pub on: String,
    #[serde(default = "after_phase")]
    pub phase: String,
    pub op: String,
}

/// The phase of transaction hooks: once at the end of a transaction, per type, with the list of
/// the changed objects.
pub const TRANSACTION_PHASE: &str = "transaction";

/// The kinds of change a transaction hook can ask for (`on`).
pub const TRANSACTION_KINDS: &[&str] =
    &["create", "update", "delete", "attach", "detach", "link", "unlink", "content", "text", "freeze", "part"];

impl HookDef {
    /// The kinds of change of a transaction hook (`on`); empty: all kinds.
    pub fn kinds(&self) -> Vec<&str> {
        self.on.split(',').map(str::trim).filter(|k| !k.is_empty()).collect()
    }

    /// Whether a transaction hook asks for a change of one of these kinds.
    pub fn wants_any<'a>(&self, kinds: impl IntoIterator<Item = &'a str>) -> bool {
        let want = self.kinds();
        want.is_empty() || kinds.into_iter().any(|k| want.contains(&k))
    }
}

/// `on` as written: one kind as a string, several (phase `transaction`) as a list.
fn on_ser<S: serde::Serializer>(on: &str, s: S) -> std::result::Result<S::Ok, S::Error> {
    if on.contains(',') { s.collect_seq(on.split(',').map(str::trim)) } else { s.serialize_str(on) }
}

fn on_de<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<String, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum On {
        One(String),
        Many(Vec<String>),
    }
    Ok(match On::deserialize(d)? {
        On::One(s) => s,
        On::Many(v) => v.join(","),
    })
}

fn after_phase() -> String {
    "after".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduleDef {
    pub op: String,
    pub rrule: String,
}

/// A rights carrier owned by a module: an agent account created on activation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CarrierDef {
    pub name: String,
    #[serde(default)]
    pub profiles: Vec<String>,
    /// Tenant administrators may let tenant generators run as this carrier.
    #[serde(default, rename = "forTenantGenerators", skip_serializing_if = "std::ops::Not::not")]
    pub for_tenant_generators: bool,
}

/// A business aspect: traversal and display rules (views).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AspectDef {
    /// Qualified name, e.g. `mail:mailbox`.
    pub name: String,
    pub entry: AspectEntry,
    pub nodes: BTreeMap<String, NodeDef>,
    /// Per type, an icon of the aspect's module that replaces the type's default icon where the
    /// default view is asked for in this aspect.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub icons: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AspectEntry {
    #[serde(rename = "type")]
    pub type_name: String,
    #[serde(rename = "groupBy", default)]
    pub group_by: Vec<String>,
    /// View filter (`entry.where`), see `paths::view_filter`.
    #[serde(rename = "where", default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<String>,
    /// Tabs of the group nodes, one list per grouping level (index 0 = first `groupBy`). The rows
    /// of a group tab are the entry objects below the group, over all deeper levels.
    #[serde(rename = "groupTabs", default, skip_serializing_if = "Vec::is_empty")]
    pub group_tabs: Vec<Vec<GroupTabDef>>,
}

/// A tab of a group node: with columns a grid, without a list of the objects below the group.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupTabDef {
    pub label: String,
    #[serde(default)]
    pub columns: Vec<Labeled>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NodeDef {
    #[serde(default)]
    pub attributes: Vec<Labeled>,
    #[serde(rename = "subNodes", default)]
    pub sub_nodes: Vec<SubNodeDef>,
    #[serde(default)]
    pub files: Vec<FileDef>,
    #[serde(default)]
    pub tabs: Vec<TabDef>,
    #[serde(default)]
    pub functions: Vec<FunctionDef>,
    /// The files block comes before the sub-node block in the definition.
    #[serde(rename = "filesFirst", default = "yes")]
    pub files_first: bool,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Labeled {
    pub label: String,
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubNodeDef {
    pub label: String,
    pub path: String,
    #[serde(default)]
    pub folder: bool,
    /// Files copied into this folder become new objects of this type (writable views).
    #[serde(rename = "dropType", default, skip_serializing_if = "Option::is_none")]
    pub drop_type: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileDef {
    /// File name; `{attr}` is replaced by an attribute of the object.
    pub name: String,
    pub path: String,
    /// Further sources read when `path` is absent, in order; writing always goes to `path`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fallback: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TabDef {
    pub label: String,
    pub path: String,
    pub columns: Vec<Labeled>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FunctionDef {
    pub name: String,
    /// A page of the module the user interface opens.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
    /// Or an operation of the aspect's module (`ns:op`) the kernel runs at the node
    /// (`POST /v1/aspects/{aspect}/function`), with the node as `_context`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub op: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileDef {
    pub name: String,
    #[serde(default)]
    pub guardian: bool,
    #[serde(default)]
    pub includes: Vec<String>,
    pub rights: Vec<RightDef>,
    /// Reason why this profile may write what its own conditions depend on (silences the
    /// `rights.self_service` warning of `typecat check`).
    #[serde(rename = "selfService", default, skip_serializing_if = "Option::is_none")]
    pub self_service: Option<String>,
    /// Who the profile is meant for: `person` (none given), `account` (drones, workers,
    /// carriers) or `data` (assigned by module code from data, not by hand).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assign: Option<String>,
}

impl ProfileDef {
    /// Who the profile is meant for (see `assign`).
    pub fn assign(&self) -> &str {
        self.assign.as_deref().unwrap_or("person")
    }
}

/// The values of `assign` in a profile.
pub const PROFILE_ASSIGN: [&str; 3] = ["person", "account", "data"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RightDef {
    pub sign: Sign,
    pub art: Vec<Art>,
    pub types: Vec<String>,
    /// The fixed room of the right: "root", the path of a module room (`tpl/active`), "park" or a
    /// path under it (the module's park room), or a room of a required module. Empty: no fixed
    /// room; the right acts only at the room of an assignment without `profileRooms`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub room: String,
    /// Rights path: the right applies only to objects for which this condition holds, e.g.
    /// `applicant.team.leader = %me` (plus rights and blocks).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub enum Sign {
    #[serde(rename = "+")]
    Plus,
    #[serde(rename = "-")]
    Minus,
    #[serde(rename = "block")]
    Block,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Art {
    Read,
    Write,
    Create,
    Place,
    Remove,
    Delete,
    Grant,
    /// Freeze an object: from then on its data stay as they are.
    Freeze,
    /// Write derived texts (`derived` text types), also on a frozen object.
    Derive,
    /// Read earlier versions of an object.
    History,
    /// Hide an object and show it again, and see hidden objects.
    Hide,
    /// Protect a room against writing and lift the protection again (a right on `base:Room`,
    /// checked at the room itself).
    Protect,
    /// Read the backup of tenants (the routes under `/v1/backup/` and contents named with
    /// `tenant`); never part of the joker `*`.
    Backup,
    /// Every art (`*` in a profile): expanded into [`Art::EVERY`] when rights are loaded.
    #[serde(rename = "*")]
    All,
}

impl Art {
    /// Every art a right can name, without the joker.
    pub const EVERY: [Art; 12] = [
        Art::Read,
        Art::Write,
        Art::Create,
        Art::Place,
        Art::Remove,
        Art::Delete,
        Art::Grant,
        Art::Freeze,
        Art::Derive,
        Art::History,
        Art::Hide,
        Art::Protect,
    ];

    /// Arts checked on an object (not on a room or a type): a part takes them from its whole.
    pub fn on_object(&self) -> bool {
        matches!(self, Art::Read | Art::Write | Art::Delete | Art::Freeze | Art::Derive | Art::History | Art::Hide)
    }

    /// Arts a path through a protected room still grants: reading, earlier versions, derived
    /// texts (they change no data), the protection itself, and reading the backup. Hiding counts
    /// here too, because the same right lets a caller see hidden objects; hiding and showing again
    /// under a protection are refused by the order operation itself.
    pub fn free_under_protection(&self) -> bool {
        matches!(self, Art::Read | Art::History | Art::Derive | Art::Protect | Art::Backup | Art::Hide)
    }

    /// The arts of a right with the joker `*` expanded, each once.
    pub fn expand(arts: &[Art]) -> Vec<Art> {
        if !arts.contains(&Art::All) {
            return arts.to_vec();
        }
        Art::EVERY.to_vec()
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Art::Read => "read",
            Art::Write => "write",
            Art::Create => "create",
            Art::Place => "place",
            Art::Remove => "remove",
            Art::Delete => "delete",
            Art::Grant => "grant",
            Art::Freeze => "freeze",
            Art::Derive => "derive",
            Art::History => "history",
            Art::Hide => "hide",
            Art::Protect => "protect",
            Art::Backup => "backup",
            Art::All => "*",
        }
    }
    pub fn parse(s: &str) -> Option<Art> {
        serde_json::from_value(serde_json::Value::String(s.to_string())).ok()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TypeDef {
    pub name: String,
    pub ns: String,
    pub local: String,
    #[serde(rename = "abstract")]
    pub is_abstract: bool,
    pub extends: Option<String>,
    pub attributes: Vec<AttrDef>,
    pub requires: Requires,
    #[serde(rename = "imprintsOn")]
    pub imprints_on: Vec<String>,
    pub brings: Vec<String>,
    pub content: Option<ContentDef>,
    #[serde(rename = "textTypes")]
    pub text_types: Vec<String>,
    /// Attributes (own or inherited) unique per room among the objects carrying this type.
    #[serde(rename = "uniqueInRoom", default, skip_serializing_if = "Vec::is_empty")]
    pub unique_in_room: Vec<String>,
    /// Attributes of `unique_in_room` whose value stays taken while an object holding it is
    /// deleted, until it is removed for good (`@identifying("attr")` on the class).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub identifying: Vec<String>,
    /// An object created with this type is frozen at the end of the creating order (`@autoFreeze`).
    #[serde(rename = "autoFreeze", default, skip_serializing_if = "std::ops::Not::not")]
    pub auto_freeze: bool,
    /// An object carrying this type cannot be frozen (`@noFreeze`).
    #[serde(rename = "noFreeze", default, skip_serializing_if = "std::ops::Not::not")]
    pub no_freeze: bool,
    /// A facet left out of a clone (`@noClone`; see [`Model::drops_on_clone`]).
    #[serde(rename = "noClone", default, skip_serializing_if = "std::ops::Not::not")]
    pub no_clone: bool,
    /// A facet that comes along with a clone although a named filter names it (`@keepOnClone`).
    #[serde(rename = "keepOnClone", default, skip_serializing_if = "std::ops::Not::not")]
    pub keep_on_clone: bool,
    /// An object carrying this type cannot be cloned (`@notClonable`, `object.no_clone`).
    #[serde(rename = "notClonable", default, skip_serializing_if = "std::ops::Not::not")]
    pub not_clonable: bool,
    /// The mark `@movesWithHost` (only on a type with `@requires`, `@requiresAll` or
    /// `@imprintsOn`). Accepted so that catalogs carrying it keep loading, without effect: moving
    /// an object needs the right on `*` or on one original type, and every other type, facets
    /// included, goes along without a right of its own.
    #[serde(rename = "movesWithHost", default, skip_serializing_if = "std::ops::Not::not")]
    pub moves_with_host: bool,
    /// How an object of this type shows in mixed lists (`@defaultView`); subtypes without their
    /// own inherit it (see [`Model::default_view`]).
    #[serde(rename = "defaultView", default, skip_serializing_if = "Option::is_none")]
    pub default_view: Option<DefaultViewDef>,
    /// Order of the icons and default-view entries of an object's types (`@iconWeight`, 0 to
    /// 1000); subtypes without their own inherit it, none anywhere is 0.
    #[serde(rename = "iconWeight", default, skip_serializing_if = "Option::is_none")]
    pub icon_weight: Option<i64>,
    /// A processing type (`@retries`): failed attempts the kernel counts before it attaches the
    /// failure type (1 to 20).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retries: Option<u32>,
    /// The failure type generated for this processing type (`<Type>Failure`, a `base:Failure`).
    #[serde(rename = "failureType", default, skip_serializing_if = "Option::is_none")]
    pub failure_type: Option<String>,
    /// The failure context of this processing type (`@failureContext`, else the type itself).
    #[serde(rename = "failureContext", default, skip_serializing_if = "Option::is_none")]
    pub failure_context: Option<String>,
    /// On a generated failure type: the processing type it belongs to.
    #[serde(rename = "failureOf", default, skip_serializing_if = "Option::is_none")]
    pub failure_of: Option<String>,
}

/// The default view of a type: an icon of its module, optionally another icon by the value of an
/// enumeration, and the aspects that show its objects as nodes.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DefaultViewDef {
    pub icon: String,
    #[serde(rename = "iconRule", default, skip_serializing_if = "Option::is_none")]
    pub icon_rule: Option<IconRule>,
    #[serde(default)]
    pub views: Vec<String>,
    /// The view provider (`ns:op`): a data-source operation of the declaring type's module that
    /// assembles display values and fields for a page of objects, with the caller's rights.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
}

/// An icon by the value of an enumeration attribute (`map`: value -> file; others show `icon`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct IconRule {
    pub attr: String,
    pub map: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Requires {
    pub mode: RequireMode,
    pub types: Vec<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum RequireMode {
    Any,
    All,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContentDef {
    #[serde(rename = "mediaType")]
    pub media_type: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttrDef {
    pub name: String,
    pub vt: ValueType,
    pub required: bool,
    pub list: bool,
    pub indexed: bool,
    pub unique: bool,
    /// Unique within a scope instead of the tenant: `"room"` (among current objects of the
    /// type in the same room).
    #[serde(rename = "uniqueIn", default, skip_serializing_if = "Option::is_none")]
    pub unique_in: Option<String>,
    /// A value by which a module recognises what it has seen (`@identifying`, with `@unique` or
    /// `@uniqueIn`): it stays taken while an object holding it is deleted, until the object is
    /// removed for good.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub identifying: bool,
    /// Found by the full-text search (`@searchable`), with the weight of its words: `A` (highest)
    /// to `D`; `B` when the decorator names none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub searchable: Option<String>,
    /// Not taken over by a clone (`@noClone`).
    #[serde(rename = "noClone", default, skip_serializing_if = "std::ops::Not::not")]
    pub no_clone: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum ValueType {
    String,
    Boolean,
    Int,
    Decimal { precision: u32, scale: u32 },
    Text { formats: Vec<String> },
    Date,
    Datetime,
    Time,
    Duration,
    Enum { values: Vec<String> },
    Money,
    Formatted { format: String },
    Recurrence,
    Struct { fields: Vec<StructField> },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StructField {
    pub name: String,
    pub vt: ValueType,
    pub required: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RefDef {
    pub name: String,
    pub holder: End,
    pub target: End,
    #[serde(rename = "partOf")]
    pub part_of: bool,
    /// The part (holder) takes every right the caller has on the whole (target): always with
    /// `partOf` (set when the model is built; `@inheritsRights` is accepted and changes nothing).
    #[serde(rename = "inheritRights", default, skip_serializing_if = "std::ops::Not::not")]
    pub inherit_rights: bool,
    /// A part reference declared without `@inheritsRights`: before kernel 0.12 the part did not
    /// take the rights on its whole, now it does (the module sync lists it as `partsWidened`
    /// whenever a new version of the module reaches a tenant).
    #[serde(rename = "rightsWidened", default, skip_serializing_if = "std::ops::Not::not")]
    pub rights_widened: bool,
    pub ordered: bool,
    /// Both ends are data of their objects (`@mutual`): linking needs write on both, and both
    /// get a version. Otherwise only the holder's end is a datum; the target's end is a lookup.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mutual: bool,
    /// Former `@rightsRelevant` marker; ignored. Which references are rights-relevant follows from
    /// the rights paths of the profiles (`Model::is_rights_relevant`).
    #[serde(rename = "rightsRelevant", default, skip_serializing_if = "std::ops::Not::not")]
    pub rights_relevant: bool,
    /// The link the holder holds is not taken over by a clone of the holder (`@noClone`).
    #[serde(rename = "noClone", default, skip_serializing_if = "std::ops::Not::not")]
    pub no_clone: bool,
    /// The reference protects neither end from being deleted (`@weak`): when its target is
    /// deleted (with `@mutual`, either object), the kernel ends the link in the same order, and
    /// the live object at the other end gets a version. Never on `@partOf` or on an end that needs
    /// a link (min 1) at an object that keeps living (`reference.weak_not_allowed`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub weak: bool,
    /// The kernel writes the links from the holders of seats (`@seat`): nobody else writes them
    /// (`attribute.derived`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seat: Option<SeatSource>,
}

impl RefDef {
    /// Is the end on this side a datum of its object (else a lookup)? The holder's end always
    /// is; the target's end with `@mutual` or `@partOf`.
    pub fn is_datum(&self, side: Side) -> bool {
        match side {
            Side::Holder => true,
            Side::Target => self.mutual || self.part_of,
        }
    }

    /// `datum` or `lookup`, as the catalog and the type descriptions name an end.
    pub fn end_kind(&self, side: Side) -> &'static str {
        if self.is_datum(side) { "datum" } else { "lookup" }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct End {
    #[serde(rename = "type")]
    pub type_name: String,
    pub end: String,
    pub min: u32,
    pub max: Option<u32>,
    /// `datum` (part of the object's data: linking needs write, the object gets a version) or
    /// `lookup` (a search aid: linking needs read only, no version). Set when the model is built.
    #[serde(default)]
    pub kind: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TextTypeDef {
    pub name: String,
    #[serde(rename = "mediaType")]
    pub media_type: String,
    pub owner: String,
    /// Searched by `grep` (default); off for texts such as the OCR layer of a scan.
    #[serde(default = "yes")]
    pub grep: bool,
    /// Derived from the object (`@derivedTexts`: a rendering, OCR): written with the art `derive`,
    /// also on a frozen object. Otherwise the text is content and freezes with the object.
    #[serde(default)]
    pub derived: bool,
    /// Found by the full-text search (default); off with `@noSearch`. Independent of `grep`.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub search: bool,
}

fn is_true(b: &bool) -> bool {
    *b
}

/// Which side of a reference an end belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Holder,
    Target,
}

/// Catalog plus lookup indices. Built once at startup.
#[derive(Debug)]
pub struct Model {
    pub catalog: Catalog,
    types: HashMap<String, usize>,
    refs: HashMap<String, usize>,
    /// direct subtypes
    children: HashMap<String, Vec<String>>,
    /// Rights-relevant references: those a rights path of some profile runs over. Linking them
    /// needs no more than any other reference; writing data never grants rights.
    rights_relevant: HashSet<String>,
    /// Modules found installed but not loaded, with the reason (set by whoever loads the module
    /// parts; nothing is switched off silently).
    pub not_loaded: Vec<NotLoaded>,
    /// Modules loaded although their package is not trusted (development instances only).
    pub untrusted: Vec<String>,
    /// Modules loaded from the image's bundle (byte for byte), not from an installed package.
    pub bundled: Vec<String>,
    /// Per type part, the placements a part has through its wholes (see [`Model::whole_plan`]).
    whole_plans: std::sync::Mutex<HashMap<String, std::sync::Arc<Vec<WholeOrigin>>>>,
    /// Per module, its subtypes of `base:PersonSettings` and `base:ModuleConfig` (filled once).
    module_subtypes: HashMap<(String, &'static str), String>,
    /// The checked code of the modules loaded from a trusted package or from the image's bundle:
    /// what the code and browser files must be when they are read for use (a file changed after
    /// the check is refused). Modules without an entry were loaded unchecked.
    pub code: BTreeMap<String, ModuleCode>,
    /// The module parts were checked for production (no unsigned packages): browser files are
    /// then served only for modules in [`Model::code`], never unchecked ones.
    pub checking: bool,
    /// The placement rules and assurances of the modules, resolved.
    rules: crate::placement::RuleIndex,
}

/// How many levels of wholes a part takes its rights from (part of a part of …): a part deeper
/// down still lies where its wholes lie, but needs rights of its own.
pub const INHERIT_DEPTH: usize = 4;

/// How far down parts take the hidden state of their whole: four times as far as rights reach,
/// so a part is hidden with its whole however its chain mixes part types (each nesting up to
/// [`INHERIT_DEPTH`] levels); the bound also ends a cycle of part references. A part further
/// down is not hidden through that whole.
pub const HIDDEN_DEPTH: usize = 4 * INHERIT_DEPTH;

/// One origin of the placements a part has through its wholes: `whole:<reference>:<level>`, and
/// the whole types up the chain whose rights reach a placement of that origin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WholeOrigin {
    pub origin: String,
    pub types: Vec<String>,
}

/// The origin of a placement a part has through its whole over `reference` at `level` (1: the
/// whole lies there on its own).
pub fn whole_origin(reference: &str, level: usize) -> String {
    format!("whole:{reference}:{level}")
}

/// The level of a placement through a whole (`whole:<reference>:<level>`); none for other origins.
pub fn whole_level(origin: &str) -> Option<usize> {
    origin.strip_prefix("whole:")?.rsplit_once(':')?.1.parse().ok()
}

/// The checksums (SHA-256, hex) a module's files had when its package or bundle was checked.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ModuleCode {
    /// `<module>.wasm`, if the module brings code.
    pub wasm: Option<String>,
    /// Browser files, by their path below the UI directory (`<module>.html`, `<module>/…`).
    pub ui: BTreeMap<String, String>,
    /// The kept package the module was loaded from (its SHA-256); none for the image's bundle.
    pub package: Option<String>,
}

/// A module that was not loaded, and why.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct NotLoaded {
    pub name: String,
    pub error_id: String,
    pub hint: String,
    /// Its kept package or signature is missing: fetched from the registry after the start.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fetch: bool,
}

/// The first way a module other than `base` in `catalog` reaches a guardian profile: a profile
/// of its own that is a guardian, a profile that includes one (directly or through other
/// includes), or a carrier holding one. Guardian profiles come only from `base`. Returns the
/// module and a description. See [`guardian_reached_with`] for a part checked against others.
pub fn guardian_outside_base(catalog: &Catalog) -> Option<(String, String)> {
    guardian_reached_with(catalog, &[])
}

/// Like [`guardian_outside_base`] for the modules of `part`, the profiles it includes or its
/// carriers hold looked up in `part` and in `others` (the base catalog and the other parts).
pub fn guardian_reached_with(part: &Catalog, others: &[&Catalog]) -> Option<(String, String)> {
    let mut profiles: HashMap<&str, &ProfileDef> = HashMap::new();
    for c in others.iter().copied().chain(std::iter::once(part)) {
        for m in &c.modules {
            for p in &m.profiles {
                profiles.insert(p.name.as_str(), p);
            }
        }
    }
    fn reaches(name: &str, profiles: &HashMap<&str, &ProfileDef>, seen: &mut HashSet<String>) -> bool {
        if !seen.insert(name.to_string()) {
            return false;
        }
        match profiles.get(name) {
            Some(p) => p.guardian || p.includes.iter().any(|i| reaches(i, profiles, seen)),
            // an unknown profile is refused by the catalog check itself
            None => false,
        }
    }
    for m in part.modules.iter().filter(|m| m.name != "base") {
        for p in &m.profiles {
            if p.guardian {
                return Some((m.name.clone(), format!("the profile {} is a guardian", p.name)));
            }
            if let Some(i) = p.includes.iter().find(|i| reaches(i, &profiles, &mut HashSet::new())) {
                return Some((m.name.clone(), format!("the profile {} includes {i}, a guardian profile or one including it", p.name)));
            }
        }
        for c in &m.carriers {
            if let Some(p) = c.profiles.iter().find(|p| reaches(p, &profiles, &mut HashSet::new())) {
                return Some((m.name.clone(), format!("the carrier {} holds {p}, a guardian profile or one including it", c.name)));
            }
        }
    }
    None
}

impl Model {
    pub fn new(mut catalog: Catalog) -> Result<Model> {
        // the link of a clone to its source: a datum end at every object, a lookup at the source
        if catalog.types.iter().any(|t| t.name == "base:Room") && !catalog.references.iter().any(|r| r.name == CLONED_FROM) {
            catalog.references.push(cloned_from_ref());
        }
        for r in catalog.references.iter_mut() {
            r.holder.kind = r.end_kind(Side::Holder).to_string();
            r.target.kind = r.end_kind(Side::Target).to_string();
            // a part always takes the rights on its whole (a whole of any type has none to give)
            if r.part_of && r.target.type_name != ANY {
                r.inherit_rights = true;
            }
        }
        if let Some((module, how)) = guardian_outside_base(&catalog) {
            return Err(BaseError::invalid("profile.guardian_not_allowed", "only the module base brings guardian profiles")
                .with("module", module)
                .with("profile", how));
        }
        let mut types = HashMap::new();
        for (i, t) in catalog.types.iter().enumerate() {
            if types.insert(t.name.clone(), i).is_some() {
                return Err(BaseError::invalid("catalog.duplicate_type", "type defined twice").with("type", t.name.clone()));
            }
        }
        let mut refs = HashMap::new();
        for (i, r) in catalog.references.iter().enumerate() {
            if refs.insert(r.name.clone(), i).is_some() {
                return Err(BaseError::invalid("catalog.duplicate_reference", "reference defined twice").with("reference", r.name.clone()));
            }
        }
        let mut children: HashMap<String, Vec<String>> = HashMap::new();
        for t in &catalog.types {
            if let Some(p) = &t.extends {
                children.entry(p.clone()).or_default().push(t.name.clone());
            }
        }
        let mut m = Model {
            catalog,
            types,
            refs,
            children,
            rights_relevant: HashSet::new(),
            whole_plans: Default::default(),
            module_subtypes: HashMap::new(),
            not_loaded: vec![],
            untrusted: vec![],
            bundled: vec![],
            code: BTreeMap::new(),
            checking: false,
            rules: Default::default(),
        };
        crate::checker::check(&m)?;
        m.rules = crate::placement::RuleIndex::build(&m)?;
        let mut subtypes = HashMap::new();
        for base in [PERSON_SETTINGS, MODULE_CONFIG] {
            for t in m.catalog.types.iter().filter(|t| t.name != base && m.is_a(&t.name, base)) {
                subtypes.entry((t.ns.clone(), base)).or_insert_with(|| t.name.clone());
            }
        }
        m.module_subtypes = subtypes;
        let mut relevant: HashSet<String> = HashSet::new();
        for p in m.profiles() {
            for r in &p.rights {
                let Some(w) = &r.when else { continue };
                for t in &r.types {
                    // the checker accepted every condition; an error here must not be swallowed
                    let rc = crate::paths::rights_cond_in(&m, t, w, Model::module_of(&p.name), &std::collections::BTreeSet::new())
                        .map_err(|e| e.with("profile", p.name.clone()))?;
                    // `_room` is the room assignment, not a reference
                    relevant.extend(rc.steps().iter().filter(|st| !st.is_room()).map(|st| st.reference.clone()));
                }
            }
        }
        m.rights_relevant = relevant;
        Ok(m)
    }

    pub fn from_json(json: &str) -> Result<Model> {
        let c: Catalog = serde_json::from_str(json)
            .map_err(|e| BaseError::invalid("catalog.parse", "catalog.json cannot be read").with("reason", e.to_string()))?;
        if c.format != FORMAT {
            return Err(BaseError::invalid("catalog.format", "unsupported catalog format").with("format", c.format));
        }
        Model::new(c)
    }

    /// The placement rules and assurances of the catalog.
    pub fn rules(&self) -> &crate::placement::RuleIndex {
        &self.rules
    }

    pub fn type_def(&self, name: &str) -> Option<&TypeDef> {
        self.types.get(name).map(|&i| &self.catalog.types[i])
    }
    pub fn require_type(&self, name: &str) -> Result<&TypeDef> {
        self.type_def(name).ok_or_else(|| BaseError::invalid("type.unknown", "unknown type").with("type", name))
    }
    /// Is the reference used by some rights path?
    pub fn is_rights_relevant(&self, reference: &str) -> bool {
        self.rights_relevant.contains(reference)
    }

    pub fn ref_def(&self, name: &str) -> Option<&RefDef> {
        self.refs.get(name).map(|&i| &self.catalog.references[i])
    }

    /// The type and all its supertypes, most general last.
    pub fn ancestors(&self, name: &str) -> Vec<&TypeDef> {
        let mut out = Vec::new();
        let mut cur = self.type_def(name);
        while let Some(t) = cur {
            out.push(t);
            cur = t.extends.as_deref().and_then(|p| self.type_def(p));
            if out.len() > 64 {
                break;
            }
        }
        out
    }

    /// The processing type `t` (a type with `@retries`), if it is one.
    pub fn processing(&self, t: &str) -> Option<&TypeDef> {
        self.type_def(t).filter(|d| d.retries.is_some() && d.failure_type.is_some())
    }

    /// The processing types of the catalog.
    pub fn processing_types(&self) -> impl Iterator<Item = &TypeDef> {
        self.catalog.types.iter().filter(|d| d.retries.is_some() && d.failure_type.is_some())
    }

    /// Whether `t` is a failure type (generated for a processing type).
    pub fn is_failure_type(&self, t: &str) -> bool {
        self.type_def(t).is_some_and(|d| d.failure_of.is_some())
    }

    /// True if `t` equals `of` or is a subtype of it; everything is a subtype of ANY.
    /// The default view in force for type `t`: its own, else the nearest supertype's; with the
    /// type that declares it (whose module holds its icons).
    pub fn default_view(&self, t: &str) -> Option<(&TypeDef, &DefaultViewDef)> {
        self.ancestors(t).into_iter().find_map(|a| a.default_view.as_ref().map(|d| (a, d)))
    }

    /// The icon weight in force for type `t`: its own, else the nearest supertype's, else 0.
    pub fn icon_weight(&self, t: &str) -> i64 {
        self.ancestors(t).iter().find_map(|a| a.icon_weight).unwrap_or(0)
    }

    pub fn is_a(&self, t: &str, of: &str) -> bool {
        of == ANY || self.ancestors(t).iter().any(|a| a.name == of)
    }

    /// True if an object carrying the given types counts as `of`.
    pub fn set_is_a<'a>(&self, set: impl IntoIterator<Item = &'a String>, of: &str) -> bool {
        set.into_iter().any(|t| self.is_a(t, of))
    }

    /// Types whose attributes are readable in paths at `t`: `t`, its supertypes, and the host types
    /// it requires where carrying them is guaranteed (`@requires` with one type, `@requiresAll`,
    /// or `@imprintsOn` with one type).
    pub fn path_types(&self, t: &str) -> Vec<&TypeDef> {
        let mut out: Vec<&TypeDef> = self.ancestors(t);
        let mut i = 0;
        while i < out.len() {
            let d = out[i];
            // hosts an object of `d` is guaranteed to carry: required (one type, or all), or the
            // single type it imprints on (it is only ever attached to such objects)
            let mut hosts: Vec<&String> = vec![];
            if d.requires.mode == RequireMode::All || d.requires.types.len() == 1 {
                hosts.extend(&d.requires.types);
            }
            if d.imprints_on.len() == 1 {
                hosts.extend(&d.imprints_on);
            }
            {
                for h in hosts {
                    for a in self.ancestors(h) {
                        if !out.iter().any(|x| x.name == a.name) {
                            out.push(a);
                        }
                    }
                }
            }
            i += 1;
            if out.len() > 128 {
                break;
            }
        }
        out
    }

    /// Like `defining_type`, also searching the guaranteed host types (`path_types`).
    pub fn path_defining_type(&self, t: &str, attr: &str) -> Option<&TypeDef> {
        self.path_types(t).into_iter().find(|a| a.attributes.iter().any(|x| x.name == attr))
    }

    /// Type that defines attribute `attr`, searching `t` and its supertypes.
    pub fn defining_type(&self, t: &str, attr: &str) -> Option<&TypeDef> {
        self.ancestors(t).into_iter().find(|a| a.attributes.iter().any(|x| x.name == attr))
    }

    /// The folder type a module declares for `t` or its nearest supertype that has one.
    pub fn folder_type(&self, t: &str) -> Option<&FolderTypeDef> {
        self.ancestors(t)
            .into_iter()
            .find_map(|a| self.catalog.modules.iter().flat_map(|m| &m.folder_types).find(|f| f.type_name == a.name))
    }

    /// The types whose rights cover type part `t` of an object carrying `types` (its types,
    /// implied ones and supertypes included): `t` itself, with two exceptions. The part
    /// `base:Structure` (the name) follows the room part of a room, else the folder part. The
    /// part `base:Folder` is covered by rights on `base:Folder` and on the folder types (subtypes
    /// of `base:Folder`) the object carries. A block on any of them stops what a plus right on
    /// another allows ([`crate::rights::Subject::may_part`]).
    pub fn rights_types<'a>(&self, t: &str, types: impl IntoIterator<Item = &'a String>) -> Vec<String> {
        let types: Vec<&String> = types.into_iter().collect();
        let t = if t == STRUCTURE { if types.iter().any(|x| *x == ROOM) { ROOM } else { FOLDER } } else { t };
        let mut out = vec![t.to_string()];
        if t == FOLDER {
            for x in types {
                if x != FOLDER && self.is_a(x, FOLDER) && !out.contains(x) {
                    out.push(x.clone());
                }
            }
        }
        out
    }

    /// The module types that derive from `base:Folder` (folder types), as rights on them cover
    /// the folder part of their objects ([`Model::rights_types`]).
    pub fn folder_subtypes(&self) -> Vec<String> {
        self.catalog.types.iter().filter(|t| t.name != FOLDER && self.is_a(&t.name, FOLDER)).map(|t| t.name.clone()).collect()
    }

    /// The reference type `t` (or a supertype of it) holds at its end `end`.
    pub fn ref_at(&self, t: &str, end: &str) -> Option<&RefDef> {
        self.catalog.references.iter().find(|r| r.holder.end == end && (r.holder.type_name == t || self.is_a(t, &r.holder.type_name)))
    }

    /// The room kind `full` (`<module>:<name>`) with its module.
    pub fn room_kind(&self, full: &str) -> Option<(&Module, &RoomKindDef)> {
        let (module, name) = full.split_once(':')?;
        let m = self.catalog.modules.iter().find(|m| m.name == module)?;
        m.room_kinds.iter().find(|k| k.name == name).map(|k| (m, k))
    }

    /// Every room kind of the module declarations with its full name (`<module>:<name>`).
    pub fn room_kinds(&self) -> impl Iterator<Item = (String, &Module, &RoomKindDef)> {
        self.catalog.modules.iter().flat_map(|m| m.room_kinds.iter().map(move |k| (format!("{}:{}", m.name, k.name), m, k)))
    }

    /// The references the kernel derives from the holders of seats of kind `kind`.
    pub fn seat_refs(&self, kind: &str) -> impl Iterator<Item = &RefDef> {
        self.catalog.references.iter().filter(move |r| r.seat.as_ref().is_some_and(|s| s.kind == kind))
    }

    /// The folder types of the module declarations, with the module that declares each.
    pub fn folder_types(&self) -> impl Iterator<Item = (&str, &FolderTypeDef)> {
        self.catalog.modules.iter().flat_map(|m| m.folder_types.iter().map(move |f| (m.name.as_str(), f)))
    }

    /// Module (namespace) of a type or reference name.
    pub fn module_of(name: &str) -> &str {
        name.split(':').next().unwrap_or("")
    }

    /// Modules a tenant has without activation: the base and the mandatory ones.
    /// The types allowed in park rooms besides what modules declare in `park.types`: rooms and
    /// what shapes rights.
    pub const PARK_STRUCTURE: [&'static str; 4] = ["base:Room", "base:Group", "base:GroupMembership", "base:Assignment"];

    /// May type `t` (or the type part `t` of an object) lie in a park room of `module`: a
    /// structural type, a type the module names in `park.types` or one of its subtypes.
    pub fn allowed_in_park(&self, module: &str, t: &str) -> bool {
        Self::PARK_STRUCTURE.contains(&t)
            || self
                .catalog
                .modules
                .iter()
                .filter(|m| m.name == module)
                .flat_map(|m| m.park.iter().flat_map(|p| &p.types))
                .any(|p| p == t || self.ancestors(t).iter().any(|a| &a.name == p))
    }

    /// Can objects carrying type part `t` lie in some park room? Queries over such types keep
    /// to the root where they would otherwise take everything.
    pub fn parkable(&self, t: &str) -> bool {
        // settings lie in the person's own room, outside the tree as well
        if t == ANY || Self::PARK_STRUCTURE.contains(&t) || self.is_settings(t) {
            return true;
        }
        let ancestors_t: Vec<&str> = self.ancestors(t).iter().map(|a| a.name.as_str()).collect();
        let imprints: Vec<&String> = self.type_def(t).map(|d| d.imprints_on.iter().collect()).unwrap_or_default();
        self.catalog.modules.iter().flat_map(|m| m.park.iter().flat_map(|p| &p.types)).any(|p| {
            let up: Vec<&str> = self.ancestors(p).iter().map(|a| a.name.as_str()).collect();
            // a subtype of a park type, a supertype of one, or a type imprinted on one
            ancestors_t.contains(&p.as_str()) || up.contains(&t) || p == t || imprints.iter().any(|h| up.contains(&h.as_str()))
        })
    }

    /// Is `t` the settings of a person (`base:PersonSettings` or a subtype)?
    pub fn is_settings(&self, t: &str) -> bool {
        t != ANY && self.is_a(t, PERSON_SETTINGS)
    }

    /// The subtype of `base` (`base:PersonSettings`, `base:ModuleConfig`) that `module` declares,
    /// if any (typecat and the checker allow at most one).
    pub fn module_subtype(&self, module: &str, base: &str) -> Option<&str> {
        let base: &'static str = match base {
            PERSON_SETTINGS => PERSON_SETTINGS,
            MODULE_CONFIG => MODULE_CONFIG,
            _ => {
                return self
                    .catalog
                    .types
                    .iter()
                    .find(|t| t.ns == module && t.name != base && self.is_a(&t.name, base))
                    .map(|t| t.name.as_str());
            }
        };
        self.module_subtypes.get(&(module.to_string(), base)).map(String::as_str)
    }

    /// The type of the person settings `module` declares, if any.
    pub fn settings_type(&self, module: &str) -> Option<&str> {
        self.module_subtype(module, PERSON_SETTINGS)
    }

    /// The type of the configuration `module` declares, if any.
    pub fn config_type(&self, module: &str) -> Option<&str> {
        self.module_subtype(module, MODULE_CONFIG)
    }

    /// Whether a module is active in every tenant by itself: `base`, the modules mandatory
    /// everywhere and the modules they require (not those mandatory in development tenants only;
    /// see [`Self::is_default_module_in`]).
    pub fn is_default_module(&self, name: &str) -> bool {
        self.is_default_module_in(name, false)
    }

    /// Whether a module is active by itself in a tenant that is (`development`) or is not a
    /// development tenant (see [`Self::default_modules_in`]).
    pub fn is_default_module_in(&self, name: &str, development: bool) -> bool {
        name == "base" || self.default_modules_in(development).contains(name)
    }

    /// The modules a tenant that is (`development`) or is not a development tenant has without
    /// activation: `base`, the modules mandatory there, and every module of the catalog they
    /// require, directly or through other modules. A module only for development tenants
    /// (`developmentOnly`, or mandatory there only) is never in the set of other tenants, not even
    /// when a mandatory module requires it.
    pub fn default_modules_in(&self, development: bool) -> BTreeSet<String> {
        let allowed = |m: &Module| development || !(m.development_only || m.mandatory == Mandatory::Development);
        let mut out: BTreeSet<String> = BTreeSet::from(["base".to_string()]);
        let mut todo: Vec<&Module> = self.catalog.modules.iter().filter(|m| m.mandatory.in_tenant(development) && allowed(m)).collect();
        while let Some(m) = todo.pop() {
            if !out.insert(m.name.clone()) {
                continue;
            }
            for r in &m.requires {
                if out.contains(r) {
                    continue;
                }
                if let Some(q) = self.catalog.modules.iter().find(|q| &q.name == r).filter(|q| allowed(q)) {
                    todo.push(q);
                }
            }
        }
        out
    }

    /// How a module of the catalog is mandatory (`No` for one the catalog lacks).
    pub fn mandatory_of(&self, name: &str) -> Mandatory {
        self.catalog.modules.iter().find(|m| m.name == name).map(|m| m.mandatory).unwrap_or_default()
    }

    /// Whether some module of the catalog is only for development tenants (`developmentOnly`, or
    /// mandatory in development tenants only): only then does the kind of a tenant change which
    /// modules are active there.
    pub fn has_development_modules(&self) -> bool {
        self.catalog.modules.iter().any(|m| m.development_only || m.mandatory == Mandatory::Development)
    }

    /// Closure under implications, leaving out types of modules not active in the tenant.
    pub fn implied_closure_in(&self, attached: &BTreeSet<String>, inactive: &BTreeSet<String>) -> BTreeSet<String> {
        if inactive.is_empty() {
            return self.implied_closure(attached);
        }
        let mut set = attached.clone();
        loop {
            let mut added = false;
            let snapshot: Vec<String> = set.iter().cloned().collect();
            for t in &snapshot {
                for a in self.ancestors(t) {
                    for b in &a.brings {
                        added |= set.insert(b.clone());
                    }
                }
            }
            for cand in &self.catalog.types {
                if set.contains(&cand.name) || inactive.contains(Self::module_of(&cand.name)) {
                    continue;
                }
                if cand.imprints_on.iter().any(|on| self.set_is_a(&set, on)) {
                    set.insert(cand.name.clone());
                    added = true;
                }
            }
            if !added {
                return set;
            }
        }
    }

    /// Closure of attached types under implications (brings, imprintsOn).
    pub fn implied_closure(&self, attached: &BTreeSet<String>) -> BTreeSet<String> {
        let mut set = attached.clone();
        loop {
            let mut added = false;
            let snapshot: Vec<String> = set.iter().cloned().collect();
            for t in &snapshot {
                for a in self.ancestors(t) {
                    for b in &a.brings {
                        added |= set.insert(b.clone());
                    }
                }
            }
            for cand in &self.catalog.types {
                if set.contains(&cand.name) {
                    continue;
                }
                if cand.imprints_on.iter().any(|on| self.set_is_a(&set, on)) {
                    set.insert(cand.name.clone());
                    added = true;
                }
            }
            if !added {
                return set;
            }
        }
    }

    /// All concrete types (attached + ancestors) whose tables hold rows for the given set.
    pub fn table_types(&self, attached: &BTreeSet<String>) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        for t in attached {
            for a in self.ancestors(t) {
                out.insert(a.name.clone());
            }
        }
        out
    }

    /// Reference ends visible from an object carrying `set`: (reference, side of this object).
    pub fn ends_for(&self, set: &BTreeSet<String>) -> Vec<(&RefDef, Side)> {
        let mut out = Vec::new();
        for r in &self.catalog.references {
            if self.set_is_a(set, &r.holder.type_name) {
                out.push((r, Side::Holder));
            }
            if r.target.type_name == ANY || self.set_is_a(set, &r.target.type_name) {
                out.push((r, Side::Target));
            }
        }
        out
    }

    /// Find an end by name for an object carrying `set`. An end of a module named like an end of
    /// `base:clonedFrom` (see [`Model::reserved_end_clashes`]) hides the kernel's.
    pub fn end_by_name(&self, set: &BTreeSet<String>, name: &str) -> Option<(&RefDef, Side)> {
        let found: Vec<(&RefDef, Side)> = self
            .ends_for(set)
            .into_iter()
            .filter(|(r, side)| match side {
                Side::Holder => r.holder.end == name,
                Side::Target => r.target.end == name,
            })
            .collect();
        let room = found.iter().any(|(r, _)| r.name == ROOM_PARENT);
        found.iter().find(|(r, _)| r.name != CLONED_FROM && !(room && r.name == FOLDER_PARENT)).or(found.first()).copied()
    }

    /// The end `name` of an object carrying `set` as a read names it (`GET …/ends/{end}`, the
    /// references of an object, module code): `None` when the object has no end of this name. When
    /// several references have an end of this name there, a module end named like an end of
    /// `base:clonedFrom` hides the kernel's (as in [`Model::end_by_name`]); then, for module code
    /// (`prefer`: the module whose code reads), the ends of the module's own types win, else those
    /// of the base (see [`Model::prefer_module`]). Still several: 400 `path.ambiguous`, as a write
    /// naming the bare end answers.
    pub fn read_end(&self, set: &BTreeSet<String>, name: &str, prefer: Option<&str>) -> Result<Option<(&RefDef, Side)>> {
        let mut found: Vec<(&RefDef, Side)> = self
            .ends_for(set)
            .into_iter()
            .filter(|(r, side)| match side {
                Side::Holder => r.holder.end == name,
                Side::Target => r.target.end == name,
            })
            .collect();
        if found.len() > 1 && found.iter().any(|(r, _)| r.name == CLONED_FROM) {
            found.retain(|(r, _)| r.name != CLONED_FROM);
        }
        // a room that is a folder too: `parent` and `children` are the room's ends
        if found.len() > 1 && found.iter().any(|(r, _)| r.name == ROOM_PARENT) {
            found.retain(|(r, _)| r.name != FOLDER_PARENT);
        }
        if found.len() > 1
            && let Some(ns) = prefer
        {
            found = self.prefer_module(ns, found, |(r, side)| {
                let at = match side {
                    Side::Holder => r.holder.type_name.as_str(),
                    Side::Target => r.target.type_name.as_str(),
                };
                (at, Some(r.name.as_str()))
            });
        }
        match found.len() {
            0 => Ok(None),
            1 => Ok(found.pop()),
            _ => Err(BaseError::invalid("path.ambiguous", "several references of the object have an end with this name")
                .with("end", name)
                .with("references", found.iter().map(|(r, _)| r.name.clone()).collect::<Vec<_>>())
                .hint("the end is named by several types the object carries; module code reads the end of its own types")),
        }
    }

    /// Whether type `t` is one of module `ns`'s own for name resolution: declared by it, or a type
    /// one of its types extends (a supertype).
    pub fn owned_by(&self, ns: &str, t: &str) -> bool {
        Self::module_of(t) == ns
            || self.catalog.types.iter().any(|d| Self::module_of(&d.name) == ns && d.name != t && self.is_a(&d.name, t))
    }

    /// Of several candidates for a bare name (an attribute or reference end that more than one
    /// type at an object declares), those module `ns` means: the ones of its own types (or
    /// references), else the ones of the base, else all of them (still ambiguous). `of` gives a
    /// candidate's type and, for an end, its reference. A name thus never changes its meaning for
    /// a module because another module brings a type with the same name.
    pub fn prefer_module<T>(&self, ns: &str, items: Vec<T>, of: impl Fn(&T) -> (&str, Option<&str>)) -> Vec<T> {
        if items.len() < 2 {
            return items;
        }
        let module = |x: &T| {
            let (t, r) = of(x);
            r.map(Self::module_of).unwrap_or_else(|| Self::module_of(t)).to_string()
        };
        let own: Vec<bool> = items
            .iter()
            .map(|x| {
                let (t, r) = of(x);
                r.is_some_and(|r| Self::module_of(r) == ns) || self.owned_by(ns, t)
            })
            .collect();
        if own.iter().any(|o| *o) {
            return items.into_iter().zip(own).filter(|(_, o)| *o).map(|(x, _)| x).collect();
        }
        if items.iter().any(|x| module(x) == "base") {
            return items.into_iter().filter(|x| module(x) == "base").collect();
        }
        items
    }

    /// The type and all its subtypes, transitively.
    pub fn subtypes_closure(&self, name: &str) -> Vec<String> {
        let mut out = vec![name.to_string()];
        let mut i = 0;
        while i < out.len() {
            let more: Vec<String> = self.subtypes(&out[i]).to_vec();
            for x in more {
                if !out.contains(&x) {
                    out.push(x);
                }
            }
            i += 1;
        }
        out
    }

    pub fn subtypes(&self, name: &str) -> &[String] {
        self.children.get(name).map(|v| v.as_slice()).unwrap_or(&[])
    }

    /// Named filter by qualified name (`ns:name`), or by local name within module `ns`.
    pub fn named_filter(&self, name: &str, ns: &str) -> Option<&FilterDef> {
        let all = || self.catalog.modules.iter().flat_map(|m| m.filters.iter());
        if name.contains(':') {
            return all().find(|f| f.name == name);
        }
        let q = format!("{ns}:{name}");
        all().find(|f| f.name == q)
    }

    /// Types that can be attached to an object of type `t` (their `@requires` names `t` or a
    /// supertype of it); a filter on `t` may read their attributes, absent when not attached.
    pub fn attachable_types(&self, t: &str) -> Vec<&TypeDef> {
        let anc: Vec<String> = self.ancestors(t).iter().map(|d| d.name.clone()).collect();
        self.catalog.types.iter().filter(|d| d.requires.types.iter().any(|r| anc.contains(r))).collect()
    }

    pub fn profiles(&self) -> impl Iterator<Item = &ProfileDef> {
        self.catalog.modules.iter().flat_map(|m| m.profiles.iter())
    }

    pub fn aspect(&self, name: &str) -> Option<&AspectDef> {
        self.catalog.modules.iter().flat_map(|m| m.aspects.iter()).find(|a| a.name == name)
    }

    pub fn aspects(&self) -> impl Iterator<Item = &AspectDef> {
        self.catalog.modules.iter().flat_map(|m| m.aspects.iter())
    }

    /// Node definition for an object carrying `set`: the first attached type (or supertype)
    /// the aspect defines.
    pub fn aspect_node<'a>(&self, a: &'a AspectDef, set: &BTreeSet<String>) -> Option<(String, &'a NodeDef)> {
        for t in set {
            for anc in self.ancestors(t) {
                if let Some(n) = a.nodes.get(&anc.name) {
                    return Some((t.clone(), n));
                }
            }
        }
        None
    }

    /// Text type by full or local name, owned by one of the given types.
    pub fn text_type_for(&self, set: &BTreeSet<String>, name: &str) -> Option<&TextTypeDef> {
        let tables = self.table_types(set);
        self.catalog
            .text_types
            .iter()
            .find(|t| tables.contains(&t.owner) && (t.name == name || t.name.split_once(':').map(|x| x.1) == Some(name)))
    }

    /// A text type by its name (`md` or `dms:md`) whose owner is one of the given table types.
    pub fn text_type_in(&self, tables: &BTreeSet<String>, name: &str) -> Option<&TextTypeDef> {
        self.catalog
            .text_types
            .iter()
            .find(|t| tables.contains(&t.owner) && (t.name == name || t.name.split_once(':').map(|x| x.1) == Some(name)))
    }

    pub fn text_type(&self, name: &str) -> Option<&TextTypeDef> {
        self.catalog.text_types.iter().find(|t| t.name == name)
    }

    /// Does an object carrying `set` carry a type (or a subtype of one) marked `@autoFreeze`?
    pub fn auto_freezes<'a>(&self, set: impl IntoIterator<Item = &'a String>) -> bool {
        set.into_iter().any(|t| self.ancestors(t).iter().any(|d| d.auto_freeze))
    }

    /// Whether an object carrying type `t` cannot be cloned (`object.no_clone`): `t` or a
    /// supertype is marked `@notClonable`, or `t` is a structural type of the base or a subtype of
    /// one, also in a module (rooms, groups, memberships, assignments, accounts, settings such as
    /// `base:ModuleConfig` and `base:PersonSettings`, and the other types of the base marked
    /// `@noFreeze` that are not facets).
    pub fn not_clonable(&self, t: &str) -> bool {
        let chain = self.ancestors(t);
        if chain.iter().any(|d| d.not_clonable) {
            return true;
        }
        chain
            .iter()
            .filter(|d| Self::module_of(&d.name) == "base")
            .any(|d| d.name == "base:Account" || (d.no_freeze && !self.is_facet(&d.name)))
    }

    /// Whether `t` (or a supertype) is a facet: a type with `@requires`, `@requiresAll` or
    /// `@imprintsOn`.
    pub fn is_facet(&self, t: &str) -> bool {
        self.ancestors(t).iter().any(|d| !d.requires.types.is_empty() || !d.imprints_on.is_empty())
    }

    /// Whether what type `t` requires (`@requires`, `@requiresAll`) is met by the type set `set`,
    /// as the end of an order checks it (`type.precondition`). A type without such a mark always
    /// meets it.
    pub fn requires_met(&self, t: &str, set: &BTreeSet<String>) -> bool {
        let Some(req) = self.type_def(t).map(|d| &d.requires) else { return true };
        match req.mode {
            RequireMode::Any => req.types.is_empty() || req.types.iter().any(|x| self.set_is_a(set, x)),
            RequireMode::All => req.types.iter().all(|x| self.set_is_a(set, x)),
        }
    }

    /// Whether facet `t` is left out of a clone: marked `@noClone` (or a supertype), or by
    /// default when it is marked `@noFreeze` (work still to do) or a named filter names it (or a
    /// supertype) as its `type`, unless `@keepOnClone` lifts that (never at `@noFreeze`). Types that
    /// are not facets are never left out.
    pub fn drops_on_clone(&self, t: &str) -> bool {
        if !self.is_facet(t) {
            return false;
        }
        let chain = self.ancestors(t);
        if chain.iter().any(|d| d.no_clone || d.no_freeze) {
            return true;
        }
        if chain.iter().any(|d| d.keep_on_clone) {
            return false;
        }
        self.catalog.modules.iter().flat_map(|m| m.filters.iter()).any(|f| chain.iter().any(|d| d.name == f.type_name))
    }

    /// Whether the clone of an object with the explicit types `explicit` leaves type `t` out: a
    /// facet as [`Model::drops_on_clone`] says; a type that is no facet only when it (or a
    /// supertype) is marked `@noClone` and the object carries a type of another module that is
    /// not so marked (a task attached to a foreign object stays with the original; an object of
    /// the module's types alone is cloned whole).
    pub fn drops_on_clone_in<'a>(&self, t: &str, explicit: impl IntoIterator<Item = &'a String>) -> bool {
        if self.is_facet(t) {
            return self.drops_on_clone(t);
        }
        if !self.ancestors(t).iter().any(|d| d.no_clone) {
            return false;
        }
        let module = Self::module_of(t);
        explicit.into_iter().any(|x| Self::module_of(x) != module && !self.ancestors(x).iter().any(|d| d.no_clone))
    }

    /// Ends of module references named like an end of `base:clonedFrom` (`clonedFrom`,
    /// `clones`), as packages built before the names were reserved bring them: (reference, end).
    /// At its type the module's end keeps the name and hides the kernel's.
    pub fn reserved_end_clashes(&self) -> Vec<(String, String)> {
        let mut out = vec![];
        for r in self.catalog.references.iter().filter(|r| r.name != CLONED_FROM) {
            for e in [&r.holder.end, &r.target.end] {
                if RESERVED_ENDS.contains(&e.as_str()) {
                    out.push((r.name.clone(), e.clone()));
                }
            }
        }
        out
    }

    /// The first type of `set` (or a supertype) marked `@noFreeze`.
    pub fn no_freeze<'a>(&self, set: impl IntoIterator<Item = &'a String>) -> Option<String> {
        set.into_iter().find_map(|t| self.ancestors(t).iter().find(|d| d.no_freeze).map(|d| d.name.clone()))
    }

    /// References over which an object with type part `t` can be a part: the part references
    /// held by `t`, a supertype or a subtype of it (the supertype part of such a part follows
    /// the whole as well), with a concrete whole type.
    pub fn part_refs(&self, t: &str) -> Vec<&RefDef> {
        self.catalog
            .references
            .iter()
            .filter(|r| {
                r.part_of
                    && r.target.type_name != ANY
                    && (r.holder.type_name == t || self.is_a(t, &r.holder.type_name) || self.is_a(&r.holder.type_name, t))
            })
            .collect()
    }

    /// The placements a part with type part `t` can have through its wholes, up to
    /// [`INHERIT_DEPTH`] levels: per origin, the whole types whose rights reach such a placement
    /// (the immediate whole, and at deeper levels the wholes above it). Computed once per type.
    pub fn whole_plan(&self, t: &str) -> std::sync::Arc<Vec<WholeOrigin>> {
        if let Some(p) = self.whole_plans.lock().unwrap_or_else(|e| e.into_inner()).get(t) {
            return p.clone();
        }
        let p = std::sync::Arc::new(self.plan_down(t, INHERIT_DEPTH));
        self.whole_plans.lock().unwrap_or_else(|e| e.into_inner()).insert(t.to_string(), p.clone());
        p
    }

    fn plan_down(&self, t: &str, depth: usize) -> Vec<WholeOrigin> {
        let mut out: Vec<WholeOrigin> = vec![];
        if depth == 0 {
            return out;
        }
        for r in self.part_refs(t) {
            let w = &r.target.type_name;
            out.push(WholeOrigin { origin: whole_origin(&r.name, 1), types: vec![w.clone()] });
            for up in self.plan_down(w, depth - 1) {
                let Some(level) = whole_level(&up.origin) else { continue };
                let origin = whole_origin(&r.name, level + 1);
                let mut types = vec![w.clone()];
                for x in up.types {
                    if !types.contains(&x) {
                        types.push(x);
                    }
                }
                // one origin, several chains (a whole that is itself part of several wholes):
                // the union of their types
                match out.iter_mut().find(|o| o.origin == origin) {
                    Some(o) => {
                        for x in types {
                            if !o.types.contains(&x) {
                                o.types.push(x);
                            }
                        }
                    }
                    None => out.push(WholeOrigin { origin, types }),
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod mandatory_tests {
    use super::*;

    #[test]
    fn mandatory_reads_true_false_and_development_and_nothing_else() {
        let m = |v: &str| serde_json::from_str::<Mandatory>(v);
        assert_eq!(m("false").unwrap(), Mandatory::No);
        assert_eq!(m("true").unwrap(), Mandatory::Yes);
        assert_eq!(m("\"development\"").unwrap(), Mandatory::Development);
        assert!(m("\"always\"").is_err());
        assert!(m("1").is_err());
        for v in [Mandatory::No, Mandatory::Yes, Mandatory::Development] {
            assert_eq!(m(&serde_json::to_string(&v).unwrap()).unwrap(), v);
        }
        assert_eq!(serde_json::to_string(&Mandatory::Development).unwrap(), "\"development\"");
        assert!(Mandatory::Development.in_tenant(true) && !Mandatory::Development.in_tenant(false));
        assert!(Mandatory::Yes.in_tenant(false) && !Mandatory::No.in_tenant(true));
    }

    #[test]
    fn a_module_without_mandatory_or_min_kernel_reads_as_before() {
        let m: Module = serde_json::from_str(r#"{"name": "x", "requires": [], "rooms": [], "profiles": [], "i18n": {}}"#).unwrap();
        assert_eq!((m.mandatory, m.min_kernel.as_deref()), (Mandatory::No, None));
        let v = serde_json::to_value(&m).unwrap();
        assert_eq!(v["mandatory"], serde_json::json!(false));
        assert!(v.get("minKernel").is_none());
        let m: Module = serde_json::from_str(r#"{"name": "x", "requires": [], "rooms": [], "profiles": [], "i18n": {}, "mandatory": "development", "developmentOnly": true, "minKernel": "0.12.1"}"#).unwrap();
        assert_eq!((m.mandatory, m.min_kernel.as_deref()), (Mandatory::Development, Some("0.12.1")));
    }

    fn module(name: &str, requires: &[&str], mandatory: Mandatory, development_only: bool) -> serde_json::Value {
        serde_json::json!({"name": name, "requires": requires, "rooms": [], "profiles": [], "i18n": {}, "mandatory": mandatory, "developmentOnly": development_only})
    }

    #[test]
    fn mandatory_modules_bring_the_modules_they_require() {
        use Mandatory::*;
        let modules = vec![
            module("base", &[], No, false),
            module("dms", &["base"], No, false),
            module("contacts", &["base"], No, false),
            module("mail", &["base", "dms", "contacts"], Yes, false),
            module("crm", &["base", "contacts"], No, false),
            module("devtool", &["base"], No, true),
            module("studio", &["base", "devtool", "crm"], Development, false),
            module("broken", &["base", "devtool"], Yes, false),
        ];
        let c: Catalog =
            serde_json::from_value(serde_json::json!({"format": 1, "modules": modules, "types": [], "references": [], "textTypes": []}))
                .unwrap();
        let m = Model::new(c).unwrap();
        let set = |dev: bool| m.default_modules_in(dev).into_iter().collect::<Vec<_>>();
        // mail brings dms and contacts with it, directly required, and so on down the chain
        assert_eq!(set(false), vec!["base", "broken", "contacts", "dms", "mail"]);
        // in a development tenant studio is mandatory, and with it devtool and crm
        assert_eq!(set(true), vec!["base", "broken", "contacts", "crm", "devtool", "dms", "mail", "studio"]);
        assert!(m.is_default_module("contacts") && !m.is_default_module("crm"));
        assert!(m.is_default_module_in("crm", true) && !m.is_default_module_in("devtool", false));
    }

    #[test]
    fn a_cycle_in_requires_ends_the_chain() {
        use Mandatory::*;
        let modules = vec![
            module("base", &[], No, false),
            module("ringa", &["base", "ringb"], Yes, false),
            module("ringb", &["base", "ringc"], No, false),
            module("ringc", &["base", "ringa"], No, false),
            module("selfish", &["base", "selfish"], No, false),
            module("usesselfish", &["selfish"], Yes, false),
            module("outside", &["ringa"], No, false),
        ];
        let c: Catalog =
            serde_json::from_value(serde_json::json!({"format": 1, "modules": modules, "types": [], "references": [], "textTypes": []}))
                .unwrap();
        let m = Model::new(c).unwrap();
        let set = m.default_modules_in(false).into_iter().collect::<Vec<_>>();
        assert_eq!(set, vec!["base", "ringa", "ringb", "ringc", "selfish", "usesselfish"]);
        assert!(!m.is_default_module("outside"));
    }
}

#[cfg(test)]
mod moves_with_host_tests {
    use super::*;

    fn ty(name: &str, requires: &[&str], moves: bool) -> serde_json::Value {
        let (ns, local) = name.split_once(':').unwrap();
        serde_json::json!({"name": name, "ns": ns, "local": local, "abstract": false, "extends": null, "attributes": [],
            "requires": {"mode": "any", "types": requires}, "imprintsOn": [], "brings": [], "content": null, "textTypes": [],
            "movesWithHost": moves})
    }

    fn model(types: Vec<serde_json::Value>) -> Result<Model> {
        let modules = vec![serde_json::json!({"name": "x", "requires": [], "rooms": [], "profiles": [], "i18n": {}})];
        let c: Catalog =
            serde_json::from_value(serde_json::json!({"format": 1, "modules": modules, "types": types, "references": [], "textTypes": []}))
                .unwrap();
        Model::new(c)
    }

    /// The mark is still accepted on a facet (catalogs carrying it keep loading) and refused on
    /// a type without a host.
    #[test]
    fn the_mark_loads_on_a_facet_only() {
        let m = model(vec![ty("x:Task", &[], false), ty("x:Step", &["x:Task"], true)]).unwrap();
        assert!(m.type_def("x:Step").unwrap().moves_with_host);
        assert_eq!(model(vec![ty("x:Alone", &[], true)]).unwrap_err().error_id, "type.moves_with_host_not_facet");
    }
}

#[cfg(test)]
mod clone_tests {
    use super::*;

    fn ty(name: &str, extends: Option<&str>, requires: &[&str], extra: serde_json::Value) -> serde_json::Value {
        let (ns, local) = name.split_once(':').unwrap();
        let mut t = serde_json::json!({"name": name, "ns": ns, "local": local, "abstract": false, "extends": extends, "attributes": [],
            "requires": {"mode": "any", "types": requires}, "imprintsOn": [], "brings": [], "content": null, "textTypes": []});
        for (k, v) in extra.as_object().unwrap() {
            t[k] = v.clone();
        }
        t
    }

    fn model() -> Model {
        let module = |n: &str| serde_json::json!({"name": n, "requires": [], "rooms": [], "profiles": [], "i18n": {}});
        let no_freeze = serde_json::json!({"noFreeze": true, "abstract": true});
        let types = vec![
            ty("base:ModuleConfig", None, &[], no_freeze.clone()),
            ty("base:PersonSettings", None, &[], no_freeze),
            ty("base:Document", None, &[], serde_json::json!({})),
            ty("x:Config", Some("base:ModuleConfig"), &[], serde_json::json!({})),
            ty("x:Settings", Some("base:PersonSettings"), &[], serde_json::json!({})),
            ty("x:Plain", None, &[], serde_json::json!({})),
            ty("x:Locked", None, &[], serde_json::json!({"notClonable": true})),
            ty("x:Sub", Some("x:Locked"), &[], serde_json::json!({})),
            ty("tasks:Task", None, &[], serde_json::json!({"noClone": true})),
            ty("tasks:Step", None, &[], serde_json::json!({})),
            ty("tasks:Hidden", None, &[], serde_json::json!({"noClone": true})),
            ty("tasks:Job", None, &["base:Document"], serde_json::json!({"noClone": true})),
        ];
        let c: Catalog = serde_json::from_value(serde_json::json!({"format": 1,
            "modules": [module("base"), module("x"), module("tasks")], "types": types, "references": [], "textTypes": []}))
        .unwrap();
        Model::new(c).unwrap()
    }

    #[test]
    fn subtypes_of_types_that_cannot_be_cloned_cannot_be_cloned_either() {
        let m = model();
        for t in ["base:ModuleConfig", "base:PersonSettings", "x:Config", "x:Settings", "x:Locked", "x:Sub"] {
            assert!(m.not_clonable(t), "{t}");
        }
        for t in ["base:Document", "x:Plain", "tasks:Task"] {
            assert!(!m.not_clonable(t), "{t}");
        }
    }

    #[test]
    fn a_type_marked_no_clone_that_is_no_facet_stays_with_a_foreign_object() {
        let m = model();
        let set = |ts: &[&str]| ts.iter().map(|t| t.to_string()).collect::<Vec<String>>();
        // at an object of another module: left out
        assert!(m.drops_on_clone_in("tasks:Task", &set(&["base:Document", "tasks:Task"])));
        assert!(m.drops_on_clone_in("tasks:Task", &set(&["x:Plain", "tasks:Task", "tasks:Step"])));
        // the module's own types alone, or only other types so marked: cloned whole
        assert!(!m.drops_on_clone_in("tasks:Task", &set(&["tasks:Task"])));
        assert!(!m.drops_on_clone_in("tasks:Task", &set(&["tasks:Task", "tasks:Step"])));
        assert!(!m.drops_on_clone_in("tasks:Task", &set(&["tasks:Task", "tasks:Hidden"])));
        // unmarked types never, facets as before (always)
        assert!(!m.drops_on_clone_in("tasks:Step", &set(&["base:Document", "tasks:Step"])));
        assert!(m.drops_on_clone_in("tasks:Job", &set(&["tasks:Job"])));
        assert!(!m.drops_on_clone("tasks:Task"), "no facet: decided per object");
    }
}
