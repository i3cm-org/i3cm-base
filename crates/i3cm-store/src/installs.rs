//! The catalog and installing modules through objects. `base:RegistryEntry` objects in the
//! operator tenant say what the instance may install; the controller of a host writes them per
//! source from its checked lists, an operator offers them. `base:Install` objects in a tenant
//! say "module X in version Y for this tenant": the kernel checks them when they are made,
//! carries out those whose package is already on the instance, and leaves the others to the
//! controller, which may restart the kernel for a new package only within the operator's window
//! or after the operator confirmed the install.

use crate::Store;
use crate::context::{Ctx, db};
use crate::hosts::{
    Actor, HostCaller, OpWrite, bad, check_controller, in_window, lock_host, other_line,
};
use crate::operator::{OperatorCaller, kernel_ctx};
use crate::order::Op;
use crate::schema::type_table;
use chrono::Utc;
use i3cm_core::{BaseError, ErrorKind, Result};
use serde_json::{Map, Value, json};
use tokio_postgres::GenericClient;
use tokio_postgres::types::ToSql;
use uuid::Uuid;

pub const REGISTRY_ENTRY: &str = "base:RegistryEntry";
pub const INSTALL: &str = "base:Install";
/// The profile that lets an account install modules for its tenant (the tenant's administrators
/// may anyway).
pub const INSTALLER_PROFILE: &str = "base:installer";
/// Installs of a new package per tenant in 24 hours (`install.rate`).
pub const NEW_PACKAGES_PER_DAY: i64 = 3;
/// Entries in one list of a source.
pub const MAX_ENTRIES: usize = 5000;
/// States of an install that is still in work.
pub const OPEN: &[&str] = &["requested", "fetching", "waiting_restart", "syncing"];
/// Roles of entries that are never installed through objects.
const NOT_INSTALLABLE: &[&str] = &["kernel", "database", "start"];

/// Whether new entries are offered at once: `I3CM_REGISTRY_OFFER_DEFAULT` `all`; `none` (the
/// default) or anything else: not until an operator offers them.
pub fn offer_default() -> bool {
    std::env::var("I3CM_REGISTRY_OFFER_DEFAULT")
        .map(|v| v.trim().eq_ignore_ascii_case("all"))
        .unwrap_or(false)
}

/// Whether this is a development instance (`I3CM_ALLOW_DEVELOPMENT`): entries of the source `dev`
/// are installed only there.
fn development_instance() -> bool {
    std::env::var("I3CM_ALLOW_DEVELOPMENT")
        .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "true" | "1" | "yes"))
        .unwrap_or(false)
}

/// A name, version or source: starts with a letter or digit, then letters, digits, `.`, `-`, `_`,
/// `+`; no `..` (so never `.` or `..` either, nor a leading `-`).
fn is_word(s: &str, max: usize) -> bool {
    !s.is_empty()
        && s.len() <= max
        && s.starts_with(|c: char| c.is_ascii_alphanumeric())
        && !s.contains("..")
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+'))
}

/// Whether a version is a pre-release (`1.2.0-rc.1`): never chosen when no version is named.
pub fn is_prerelease(v: &str) -> bool {
    v.split('+').next().unwrap_or("").contains('-')
}

/// How long an operator's confirmation of a restart holds.
pub const CONFIRM_HOURS: i64 = 24;

/// Compare two versions part by part, numbers as numbers (`1.10.0` after `1.9.2`).
pub fn version_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    // build metadata after '+' does not count; a pre-release ('-…') sorts before its release
    let split = |s: &str| {
        let s = s.split('+').next().unwrap_or("");
        match s.split_once('-') {
            Some((core, pre)) => (core.to_string(), Some(pre.to_string())),
            None => (s.to_string(), None),
        }
    };
    let parts = |s: &str| {
        s.split('.')
            .map(|p| p.parse::<u64>().map_err(|_| p.to_string()))
            .collect::<Vec<_>>()
    };
    let cmp_parts = |a: &str, b: &str| {
        let (pa, pb) = (parts(a), parts(b));
        for (x, y) in pa.iter().zip(pb.iter()) {
            let o = match (x, y) {
                (Ok(x), Ok(y)) => x.cmp(y),
                (Ok(_), Err(_)) => Ordering::Less,
                (Err(_), Ok(_)) => Ordering::Greater,
                (Err(x), Err(y)) => x.cmp(y),
            };
            if o != Ordering::Equal {
                return o;
            }
        }
        pa.len().cmp(&pb.len())
    };
    let ((ca, pa), (cb, pb)) = (split(a), split(b));
    match cmp_parts(&ca, &cb) {
        Ordering::Equal => match (pa, pb) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (Some(x), Some(y)) => cmp_parts(&x, &y),
        },
        o => o,
    }
}

/// An install with its tenant: (tenant, install, attributes).
type TenantInstall = (Uuid, Uuid, Value);

/// One entry of a list, checked.
#[derive(Debug, Clone, PartialEq)]
struct Entry {
    kind: String,
    name: String,
    version: String,
    digest: Option<String>,
    sha256: Option<String>,
    length: Option<i64>,
    roles: Vec<String>,
    requires: Vec<String>,
}

impl Entry {
    fn parse(v: &Value, i: usize) -> Result<Entry> {
        let at = |reason: &str| bad("registry.bad_entry", reason).with("entry", i as i64);
        let o = v.as_object().ok_or_else(|| at("an entry is an object"))?;
        for k in o.keys() {
            if ![
                "kind", "name", "version", "digest", "sha256", "length", "roles", "requires",
            ]
            .contains(&k.as_str())
            {
                return Err(at("unknown field of an entry").with("field", k.clone()));
            }
        }
        let s = |k: &str| o.get(k).and_then(Value::as_str).map(str::to_string);
        let list = |k: &str| -> Result<Vec<String>> {
            match o.get(k) {
                None | Some(Value::Null) => Ok(vec![]),
                Some(Value::Array(a))
                    if a.iter().all(|x| x.as_str().is_some_and(|x| is_word(x, 64))) =>
                {
                    Ok(a.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect())
                }
                _ => Err(at("roles and requires are lists of names").with("field", k.to_string())),
            }
        };
        let kind = s("kind").ok_or_else(|| at("kind is package or image"))?;
        let name = s("name").filter(|n| is_word(n, 128)).ok_or_else(|| at("name is 1 to 128 letters, digits, '.', '-', '_' or '+', starting with a letter or digit, without '..'"))?;
        let version = s("version").filter(|n| is_word(n, 64)).ok_or_else(|| at("version is 1 to 64 letters, digits, '.', '-', '_' or '+', starting with a letter or digit, without '..'"))?;
        let digest = s("digest");
        let sha256 = s("sha256");
        let length = o.get("length").and_then(Value::as_i64);
        let hex64 = |x: &str| {
            x.len() == 64
                && x.chars()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        };
        match kind.as_str() {
            "package" => {
                if digest.is_some() {
                    return Err(at("a package entry carries sha256 and length, not digest")
                        .with("field", "digest"));
                }
                if !sha256.as_deref().is_some_and(hex64) || !length.is_some_and(|l| l > 0) {
                    return Err(at("a package entry carries sha256 (64 lowercase hexadecimal digits) and length (bytes)").with("field", "sha256"));
                }
            }
            "image" => {
                if sha256.is_some() || o.contains_key("length") {
                    return Err(at("an image entry carries digest, not sha256 or length")
                        .with("field", "sha256"));
                }
                if !digest
                    .as_deref()
                    .and_then(|d| d.strip_prefix("sha256:"))
                    .is_some_and(hex64)
                {
                    return Err(at(
                        "an image entry carries digest (sha256:<64 hexadecimal digits>)",
                    )
                    .with("field", "digest"));
                }
            }
            _ => return Err(at("kind is package or image").with("field", "kind")),
        }
        let (mut roles, mut requires) = (list("roles")?, list("requires")?);
        roles.sort();
        requires.sort();
        Ok(Entry {
            kind,
            name,
            version,
            digest,
            sha256,
            length,
            roles,
            requires,
        })
    }

    fn from_row(v: &Value) -> Entry {
        let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
        let list = |k: &str| {
            let mut l: Vec<String> = v
                .get(k)
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            l.sort();
            l
        };
        Entry {
            kind: s("kind").unwrap_or_default(),
            name: s("name").unwrap_or_default(),
            version: s("version").unwrap_or_default(),
            digest: s("digest"),
            sha256: s("sha256"),
            length: v.get("length").and_then(Value::as_i64),
            roles: list("roles"),
            requires: list("requires"),
        }
    }

    fn key(&self) -> (String, String, String) {
        (self.kind.clone(), self.name.clone(), self.version.clone())
    }

    fn attrs(&self) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("kind".into(), json!(self.kind));
        m.insert("name".into(), json!(self.name));
        m.insert("version".into(), json!(self.version));
        m.insert(
            "digest".into(),
            self.digest.as_ref().map_or(Value::Null, |d| json!(d)),
        );
        m.insert(
            "sha256".into(),
            self.sha256.as_ref().map_or(Value::Null, |d| json!(d)),
        );
        m.insert(
            "length".into(),
            self.length.map_or(Value::Null, |d| json!(d)),
        );
        m.insert("roles".into(), json!(self.roles));
        m.insert("requires".into(), json!(self.requires));
        m
    }

    /// The check values: they never change for the same kind, name and version.
    fn checks(&self) -> (Option<&String>, Option<&String>, Option<i64>) {
        (self.digest.as_ref(), self.sha256.as_ref(), self.length)
    }

    fn installable(&self) -> bool {
        self.kind == "package"
            && !self
                .roles
                .iter()
                .any(|r| NOT_INSTALLABLE.contains(&r.as_str()))
    }
}

fn flag(v: &Value, k: &str) -> bool {
    v.get(k).and_then(Value::as_bool).unwrap_or(false)
}

fn text(v: &Value, k: &str) -> String {
    v.get(k)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// Whether an operator's confirmation of the restart holds: given within the last day.
fn confirmed_now(v: &Value) -> bool {
    flag(v, "confirmed")
        && v.get("confirmedAt")
            .and_then(Value::as_str)
            .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
            .is_some_and(|t| {
                Utc::now().signed_duration_since(t) < chrono::Duration::hours(CONFIRM_HOURS)
            })
}

fn install_not_found(id: &str) -> BaseError {
    BaseError::not_found("install.not_found", "no such install").with("install", id.to_string())
}

impl Store {
    // ------------------------------------------------------------------ catalog

    /// Write the list of a source (the controller of a host): its version and all its entries.
    /// Entries the list no longer names become `withdrawn`; an older list is refused
    /// (`registry.stale_list`), the same list again changes nothing.
    pub async fn registry_put(&self, h: &HostCaller, source: &str, body: &Value) -> Result<Value> {
        if !is_word(source, 64) {
            return Err(bad("registry.bad_request", "a source is 1 to 64 letters, digits, '.', '-', '_' or '+', starting with a letter or digit, without '..'").with("source", source.to_string()));
        }
        let lv = body
            .get("listVersion")
            .and_then(Value::as_i64)
            .filter(|v| *v >= 0)
            .ok_or_else(|| {
                bad(
                    "registry.bad_request",
                    "listVersion is the version of the signed list, a whole number",
                )
            })?;
        let list = body
            .get("entries")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                bad(
                    "registry.bad_request",
                    "entries is the list of the source's entries",
                )
            })?;
        if list.len() > MAX_ENTRIES {
            return Err(bad("registry.bad_request", "too many entries in one list")
                .with("limit", MAX_ENTRIES as i64));
        }
        let mut entries: Vec<Entry> = vec![];
        for (i, v) in list.iter().enumerate() {
            let e = Entry::parse(v, i)?;
            if entries.iter().any(|x| x.key() == e.key()) {
                return Err(
                    bad("registry.bad_entry", "an entry is named twice").with("entry", i as i64)
                );
            }
            entries.push(e);
        }
        let (op, root) = self.op_tenant().await?;
        let actor = Actor::Host(h);
        let mut w = self.op_begin(op, root, &actor).await?;
        // the host's lock first, as for every step of the controller: a token revoked or an
        // account replaced while this waited ends it here
        lock_host(w.sess.client(), h.host).await?;
        check_controller(self, w.sess.client(), h).await?;
        w.sess
            .client()
            .execute(
                "SELECT pg_advisory_xact_lock(hashtextextended('i3cm-registry:' || $1, 0))",
                &[&source],
            )
            .await
            .map_err(db)?;
        let stored: Option<i64> = w
            .sess
            .client()
            .query_opt(
                "SELECT list_version FROM registry_source WHERE source=$1",
                &[&source],
            )
            .await
            .map_err(db)?
            .map(|r| r.get(0));
        let current: Vec<(Uuid, Value)> = self
            .live_rows(
                w.sess.client(),
                op,
                REGISTRY_ENTRY,
                "x.\"source\"=$2",
                &[&source],
            )
            .await?;
        let mut live: Vec<Entry> = current
            .iter()
            .filter(|(_, v)| !flag(v, "withdrawn"))
            .map(|(_, v)| Entry::from_row(v))
            .collect();
        let mut want = entries.clone();
        live.sort_by_key(Entry::key);
        want.sort_by_key(Entry::key);
        if let Some(s) = stored {
            if lv < s {
                return Err(BaseError::conflict(
                    "registry.stale_list",
                    "the list is older than the one written",
                )
                .with("listVersion", lv)
                .with("stored", s));
            }
            if lv == s {
                if live == want {
                    return Ok(
                        json!({"source": source, "listVersion": lv, "unchanged": true, "entries": want.len()}),
                    );
                }
                return Err(BaseError::conflict(
                    "registry.stale_list",
                    "the same list version with another content",
                )
                .with("listVersion", lv)
                .with("stored", s)
                .hint("a changed list carries a higher listVersion"));
            }
        }
        let offered = offer_default();
        let by_key: std::collections::HashMap<(String, String, String), (Uuid, Entry, bool)> =
            current
                .iter()
                .map(|(id, v)| {
                    let e = Entry::from_row(v);
                    (e.key(), (*id, e, flag(v, "withdrawn")))
                })
                .collect();
        // an entry keeps its check values for good: another artefact needs another version
        for (i, e) in entries.iter().enumerate() {
            if let Some((_, old, _)) = by_key.get(&e.key())
                && old.checks() != e.checks()
            {
                return Err(bad(
                    "registry.bad_entry",
                    "an entry of this kind, name and version is known with other check values",
                )
                .with("entry", i as i64)
                .with(
                    "field",
                    if e.kind == "image" {
                        "digest"
                    } else {
                        "sha256"
                    },
                )
                .hint("a changed package or image carries a new version"));
            }
        }
        let (mut created, mut changed, mut withdrawn) = (0, 0, 0);
        for e in &entries {
            match by_key.get(&e.key()) {
                Some((id, old, was_withdrawn)) => {
                    if old != e || *was_withdrawn {
                        let mut a = e.attrs();
                        a.insert("withdrawn".into(), json!(false));
                        w.sess
                            .apply(
                                self,
                                &mut w.ctx,
                                &Op::Update {
                                    id: id.to_string(),
                                    types: [(REGISTRY_ENTRY.to_string(), a)].into(),
                                },
                            )
                            .await?;
                        changed += 1;
                    }
                }
                None => {
                    let park = self.base_park(w.sess.client(), op).await?;
                    let mut a = e.attrs();
                    a.insert("source".into(), json!(source));
                    a.insert("offered".into(), json!(offered));
                    a.insert("withdrawn".into(), json!(false));
                    w.sess
                        .apply(
                            self,
                            &mut w.ctx,
                            &Op::Create {
                                local: None,
                                room: Some(park.to_string()),
                                types: [(REGISTRY_ENTRY.to_string(), a)].into(),
                                same_rooms_as: None,
                                same_whole_as: None,
                            },
                        )
                        .await?;
                    created += 1;
                }
            }
        }
        let wanted: std::collections::HashSet<(String, String, String)> =
            entries.iter().map(Entry::key).collect();
        for (key, (id, _, was_withdrawn)) in &by_key {
            if !was_withdrawn && !wanted.contains(key) {
                let mut a = Map::new();
                a.insert("withdrawn".into(), json!(true));
                w.sess
                    .apply(
                        self,
                        &mut w.ctx,
                        &Op::Update {
                            id: id.to_string(),
                            types: [(REGISTRY_ENTRY.to_string(), a)].into(),
                        },
                    )
                    .await?;
                withdrawn += 1;
            }
        }
        w.sess
            .client()
            .execute("INSERT INTO registry_source (source, list_version) VALUES ($1,$2) ON CONFLICT (source) DO UPDATE SET list_version=$2, updated_at=now()", &[&source, &lv])
            .await
            .map_err(db)?;
        self.op_end(
            w,
            &actor,
            "registry.written",
            &format!("{source} {lv} +{created} ~{changed} -{withdrawn}"),
        )
        .await?;
        Ok(
            json!({"source": source, "listVersion": lv, "unchanged": false, "entries": entries.len(), "created": created, "changed": changed, "withdrawn": withdrawn}),
        )
    }

    /// Offer an entry, or take the offer back (an operator): every kind of `name` in `version`
    /// from `source`.
    pub async fn registry_offer(
        &self,
        caller: &OperatorCaller,
        source: &str,
        name: &str,
        version: &str,
        body: &Map<String, Value>,
    ) -> Result<Value> {
        let offered = body
            .get("offered")
            .and_then(Value::as_bool)
            .ok_or_else(|| {
                bad(
                    "registry.bad_request",
                    "the body is {\"offered\": true | false}",
                )
            })?;
        if let Some(k) = body.keys().find(|k| k.as_str() != "offered") {
            return Err(
                bad("registry.bad_request", "only offered changes here").with("field", k.clone())
            );
        }
        let (op, root) = self.op_tenant().await?;
        let actor = Actor::Operator(caller);
        let mut w = self.op_begin(op, root, &actor).await?;
        let rows = self
            .live_rows(
                w.sess.client(),
                op,
                REGISTRY_ENTRY,
                "x.\"source\"=$2 AND x.\"name\"=$3 AND x.\"version\"=$4",
                &[&source, &name, &version],
            )
            .await?;
        if rows.is_empty() {
            return Err(BaseError::not_found("registry.not_found", "no such entry")
                .with("source", source.to_string())
                .with("name", name.to_string())
                .with("version", version.to_string()));
        }
        for (id, _) in &rows {
            let mut a = Map::new();
            a.insert("offered".into(), json!(offered));
            w.sess
                .apply(
                    self,
                    &mut w.ctx,
                    &Op::Update {
                        id: id.to_string(),
                        types: [(REGISTRY_ENTRY.to_string(), a)].into(),
                    },
                )
                .await?;
        }
        self.op_end(
            w,
            &actor,
            if offered {
                "registry.offered"
            } else {
                "registry.unoffered"
            },
            &format!("{source} {name} {version}"),
        )
        .await?;
        let c = self.client().await?;
        let rows = self
            .live_rows(
                &**c,
                op,
                REGISTRY_ENTRY,
                "x.\"source\"=$2 AND x.\"name\"=$3 AND x.\"version\"=$4",
                &[&source, &name, &version],
            )
            .await?;
        Ok(json!(
            rows.iter()
                .map(|(id, v)| entry_view(*id, v, true))
                .collect::<Vec<_>>()
        ))
    }

    /// Reset a source (an operator): its stored list version is forgotten and its entries become
    /// withdrawn, so that the controller can write the list again from any version.
    pub async fn registry_reset(&self, caller: &OperatorCaller, source: &str) -> Result<Value> {
        let (op, root) = self.op_tenant().await?;
        let actor = Actor::Operator(caller);
        let mut w = self.op_begin(op, root, &actor).await?;
        w.sess
            .client()
            .execute(
                "SELECT pg_advisory_xact_lock(hashtextextended('i3cm-registry:' || $1, 0))",
                &[&source],
            )
            .await
            .map_err(db)?;
        let stored: Option<i64> = w
            .sess
            .client()
            .query_opt(
                "DELETE FROM registry_source WHERE source=$1 RETURNING list_version",
                &[&source],
            )
            .await
            .map_err(db)?
            .map(|r| r.get(0));
        let rows = self
            .live_rows(
                w.sess.client(),
                op,
                REGISTRY_ENTRY,
                "x.\"source\"=$2",
                &[&source],
            )
            .await?;
        if stored.is_none() && rows.is_empty() {
            return Err(BaseError::not_found("registry.not_found", "no such source")
                .with("source", source.to_string()));
        }
        let mut withdrawn = 0;
        for (id, v) in &rows {
            if !flag(v, "withdrawn") {
                let mut a = Map::new();
                a.insert("withdrawn".into(), json!(true));
                w.sess
                    .apply(
                        self,
                        &mut w.ctx,
                        &Op::Update {
                            id: id.to_string(),
                            types: [(REGISTRY_ENTRY.to_string(), a)].into(),
                        },
                    )
                    .await?;
                withdrawn += 1;
            }
        }
        self.op_end(
            w,
            &actor,
            "registry.reset",
            &format!(
                "{source} {}",
                stored.map(|v| v.to_string()).unwrap_or_default()
            ),
        )
        .await?;
        Ok(json!({"source": source, "listVersion": stored, "withdrawn": withdrawn}))
    }

    /// What is offered, for any signed-in caller of any tenant; nothing else of the operator
    /// tenant. Nothing offered: `"note": "nothing_offered"`.
    pub async fn registry_offered(&self, _ctx: &Ctx) -> Result<Value> {
        let (op, _) = self.op_tenant().await?;
        let c = self.client().await?;
        let mut rows = self
            .live_rows(
                &**c,
                op,
                REGISTRY_ENTRY,
                "coalesce(x.\"offered\", false) AND NOT coalesce(x.\"withdrawn\", false)",
                &[],
            )
            .await?;
        rows.sort_by(|a, b| {
            text(&a.1, "name")
                .cmp(&text(&b.1, "name"))
                .then_with(|| version_cmp(&text(&b.1, "version"), &text(&a.1, "version")))
        });
        let entries: Vec<Value> = rows
            .iter()
            .map(|(id, v)| entry_view(*id, v, false))
            .collect();
        if entries.is_empty() {
            return Ok(json!({"entries": [], "note": "nothing_offered"}));
        }
        Ok(json!({"entries": entries}))
    }

    // ------------------------------------------------------------------ installs

    /// Whether the caller may install for its tenant: an administrator (grant at the root) or an
    /// account to which `base:installer` is assigned itself, at the root.
    pub(crate) async fn may_install(&self, ctx: &Ctx) -> Result<bool> {
        if Self::may_grant_root(ctx) {
            return Ok(true);
        }
        let me = ctx.me();
        if me.is_nil() {
            return Ok(false);
        }
        let c = self.client().await?;
        // assigned to the account itself (not through a group) at the root
        Ok(c.query_opt("SELECT 1 FROM room_grant WHERE tenant_id=$1 AND holder=$2 AND profile=$3 AND room_id=$4 LIMIT 1", &[&ctx.tenant, &me, &INSTALLER_PROFILE, &ctx.root])
            .await
            .map_err(db)?
            .is_some())
    }

    /// Installs of every tenant matching `cond` (parameters from `$1`): (tenant, id, attributes).
    async fn installs_any<C: GenericClient>(
        &self,
        c: &C,
        cond: &str,
        params: &[&(dyn ToSql + Sync)],
    ) -> Result<Vec<(Uuid, Uuid, Value)>> {
        let tb = type_table(self.model.require_type(INSTALL)?);
        let sql = format!(
            "SELECT x.tenant_id, x.object_id, to_jsonb(x) FROM {tb} x \
             JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
             WHERE x.valid_to IS NULL AND x.deleted_at IS NULL AND ({cond}) ORDER BY x.object_id"
        );
        Ok(c.query(&sql, params)
            .await
            .map_err(db)?
            .iter()
            .map(|r| (r.get(0), r.get(1), r.get(2)))
            .collect())
    }

    /// The version of module `name` on this instance: the package the installer recorded, else
    /// the version the loaded module names (`Some(None)`: loaded, no version named); `None` when
    /// it is not loaded.
    async fn version_here(&self, name: &str) -> Result<Option<Option<String>>> {
        let Some(m) = self.model.catalog.modules.iter().find(|m| m.name == name) else {
            return Ok(None);
        };
        let installed = self.installed_packages().await?;
        Ok(Some(
            installed
                .get(name)
                .map(|(v, _)| v.clone())
                .or_else(|| m.version.clone()),
        ))
    }

    /// Whether the package of `name` in `version` is on the instance: the package the installer
    /// recorded in that version (with `sha256`, when both are known, the same bytes), else a loaded
    /// module that names that version. A loaded module that names no version is no version.
    async fn present(&self, name: &str, version: &str, sha256: Option<&str>) -> Result<bool> {
        if !self.model.catalog.modules.iter().any(|m| m.name == name) {
            return Ok(false);
        }
        let installed = self.installed_packages().await?;
        if let Some((v, sha)) = installed.get(name) {
            return Ok(v == version && sha256.is_none_or(|s| s.eq_ignore_ascii_case(sha)));
        }
        Ok(self.version_here(name).await?.flatten().as_deref() == Some(version))
    }

    /// A kernel context of `tenant` that sees which modules are inactive (for an activation).
    async fn kernel_ctx_of(&self, tenant: Uuid) -> Result<Ctx> {
        let c = self.client().await?;
        let root = self
            .tenant_root(tenant)
            .await?
            .ok_or_else(|| BaseError::internal("tenant without root room"))?;
        let op: bool = c
            .query_opt("SELECT operator FROM tenant WHERE id=$1", &[&tenant])
            .await
            .map_err(db)?
            .map(|r| r.get(0))
            .unwrap_or(false);
        let mut k = kernel_ctx(tenant, root, op);
        k.inactive = self.inactive_modules(&**c, tenant).await?;
        k.development = self.development_on(&**c, tenant).await?;
        Ok(k)
    }

    /// Request an install of module `name` for the caller's tenant: `version`, or else the version
    /// on the instance when it is offered, or else the newest offered release (never a
    /// pre-release unless named).
    pub async fn install_create(
        &self,
        ctx: &Ctx,
        name: &str,
        version: Option<&str>,
    ) -> Result<Value> {
        if !self.may_install(ctx).await? {
            return Err(
                BaseError::not_found("rights.denied", "not allowed or not found")
                    .with("profile", INSTALLER_PROFILE),
            );
        }
        let (op, _) = self.op_tenant().await?;
        let not_offered = || {
            BaseError::conflict("install.not_offered", "no such entry is offered")
                .with("name", name.to_string())
        };
        let c = self.client().await?;
        let rows = self
            .live_rows(
                &**c,
                op,
                REGISTRY_ENTRY,
                "x.\"name\"=$2 AND coalesce(x.\"offered\", false)",
                &[&name],
            )
            .await?;
        let rows: Vec<&(Uuid, Value)> = rows
            .iter()
            .filter(|(_, v)| version.is_none_or(|ver| text(v, "version") == ver))
            .collect();
        if rows.is_empty() {
            return Err(not_offered());
        }
        // where an entry may come from: a known source, `dev` only on a development instance
        let sources: std::collections::HashSet<String> = c
            .query("SELECT source FROM registry_source", &[])
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect();
        let origin_ok = |v: &Value| {
            let src = text(v, "source");
            sources.contains(&src) && (src != "dev" || development_instance())
        };
        let rows: Vec<&(Uuid, Value)> = rows.into_iter().filter(|(_, v)| origin_ok(v)).collect();
        if rows.is_empty() {
            return Err(not_offered());
        }
        let mut live: Vec<&(Uuid, Value)> = rows
            .iter()
            .copied()
            .filter(|(_, v)| !flag(v, "withdrawn"))
            .collect();
        if live.is_empty() {
            return Err(BaseError::conflict(
                "install.withdrawn",
                "the entry was withdrawn from the catalog",
            )
            .with("name", name.to_string())
            .with("version", version.map(String::from).unwrap_or_default()));
        }
        let here = self.version_here(name).await?.flatten();
        if version.is_none() {
            live.retain(|(_, v)| !is_prerelease(&text(v, "version")));
            if live.is_empty() {
                return Err(not_offered()
                    .hint("only pre-releases are offered; name the version to install one"));
            }
            // the version on the instance, when it is offered, is active at once
            if let Some(h) = &here
                && live.iter().any(|(_, v)| &text(v, "version") == h)
            {
                live.retain(|(_, v)| &text(v, "version") == h);
            }
        }
        live.sort_by(|a, b| version_cmp(&text(&b.1, "version"), &text(&a.1, "version")));
        // a package entry of the version if there is one
        let chosen = live
            .iter()
            .find(|(_, v)| text(v, "kind") == "package")
            .unwrap_or(&live[0]);
        let entry = Entry::from_row(&chosen.1);
        let source = text(&chosen.1, "source");
        if !entry.installable() {
            return Err(BaseError::conflict("install.not_installable", "the kernel, the database and the controller are not installed through objects")
                .with("name", name.to_string())
                .hint("the kernel and the database are renewed by a person after a backup, the controller on its machine"));
        }
        let mine = self
            .live_rows(
                &**c,
                ctx.tenant,
                INSTALL,
                "x.\"name\"=$2 AND x.\"state\"<>'failed'",
                &[&name],
            )
            .await?;
        if let Some((id, _)) = mine.first() {
            return Err(BaseError::conflict(
                "install.exists",
                "the tenant has an install of this module",
            )
            .with("install", id.to_string()));
        }
        let version = entry.version.clone();
        let inactive = self.inactive_modules(&**c, ctx.tenant).await?;
        for r in &entry.requires {
            let loaded = self.model.catalog.modules.iter().any(|m| &m.name == r);
            let pending = !self
                .live_rows(
                    &**c,
                    ctx.tenant,
                    INSTALL,
                    "x.\"name\"=$2 AND x.\"state\"<>'failed'",
                    &[r],
                )
                .await?
                .is_empty();
            if !(loaded && !inactive.contains(r)) && !pending {
                return Err(BaseError::conflict("install.requires", "a module the package requires is neither active nor being installed in the tenant").with("name", name.to_string()).with("requires", r.clone()));
            }
        }
        let present = self
            .present(name, &version, entry.sha256.as_deref())
            .await?;
        let active = present && !inactive.contains(name);
        drop(c);
        let me = ctx.me();
        let actor = Actor::Account(me);
        let mut w: OpWrite = self
            .begin_in(ctx.tenant, ctx.root, &actor, ctx.tenant == op)
            .await?;
        // two requests of the same tenant at once: one wins; two tenants asking for two versions
        // of one package at once: the second sees the first
        w.sess.client().execute("SELECT pg_advisory_xact_lock(hashtextextended('i3cm-install:' || ($1::uuid)::text, 0))", &[&ctx.tenant]).await.map_err(db)?;
        w.sess
            .client()
            .execute(
                "SELECT pg_advisory_xact_lock(hashtextextended('i3cm-install-name:' || $1, 0))",
                &[&name],
            )
            .await
            .map_err(db)?;
        if !self
            .live_rows(
                w.sess.client(),
                ctx.tenant,
                INSTALL,
                "x.\"name\"=$2 AND x.\"state\"<>'failed'",
                &[&name],
            )
            .await?
            .is_empty()
        {
            return Err(BaseError::conflict(
                "install.exists",
                "the tenant has an install of this module",
            ));
        }
        let others = self
            .installs_any(
                w.sess.client(),
                "x.\"name\"=$1 AND x.\"version\"<>$2 AND x.\"state\" = ANY($3)",
                &[
                    &name,
                    &version,
                    &OPEN.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
                ],
            )
            .await?;
        if here.as_ref().is_some_and(|v| v != &version) || !others.is_empty() {
            // only what is on the instance is named, never another tenant's install
            let mut e = BaseError::conflict(
                "install.version_conflict",
                "another version of the package is on the instance or being installed",
            )
            .with("name", name.to_string())
            .with("version", version.clone())
            .hint("the operator confirms the change of version for all tenants");
            if let Some(h) = here.as_ref().filter(|v| *v != &version) {
                e = e.with("present", h.clone());
            }
            return Err(e);
        }
        if !present {
            let n: i64 = w
                .sess
                .client()
                .query_one("SELECT count(*) FROM install_request WHERE tenant_id=$1 AND new_package AND created_at > now() - interval '24 hours'", &[&ctx.tenant])
                .await
                .map_err(db)?
                .get(0);
            if n >= NEW_PACKAGES_PER_DAY {
                return Err(BaseError::new(
                    ErrorKind::TooMany,
                    "install.rate",
                    "the tenant requested its installs of new packages for 24 hours",
                )
                .with("limit", NEW_PACKAGES_PER_DAY));
            }
        }
        let park = self.base_park(w.sess.client(), ctx.tenant).await?;
        let mut a = Map::new();
        a.insert("name".into(), json!(name));
        a.insert("version".into(), json!(version));
        a.insert("source".into(), json!(source));
        a.insert(
            "sha256".into(),
            entry.sha256.as_ref().map_or(Value::Null, |s| json!(s)),
        );
        a.insert(
            "state".into(),
            json!(if active { "active" } else { "requested" }),
        );
        a.insert("newPackage".into(), json!(!present));
        a.insert("confirmed".into(), json!(false));
        a.insert("requestedBy".into(), json!(me.to_string()));
        let id = w
            .sess
            .apply(
                self,
                &mut w.ctx,
                &Op::Create {
                    local: None,
                    room: Some(park.to_string()),
                    types: [(INSTALL.to_string(), a)].into(),
                    same_rooms_as: None,
                    same_whole_as: None,
                },
            )
            .await?
            .ok_or_else(|| BaseError::internal("install not created"))?;
        w.sess
            .client()
            .execute("INSERT INTO install_request (id, tenant_id, name, version, new_package) VALUES ($1,$2,$3,$4,$5)", &[&id, &ctx.tenant, &name, &version, &!present])
            .await
            .map_err(db)?;
        self.op_end(
            w,
            &actor,
            "install.requested",
            &format!("{id} {name}@{version}"),
        )
        .await?;
        if present && !active {
            self.carry_out(ctx.tenant, id).await?;
        }
        self.install_view(ctx.tenant, id).await
    }

    /// Activate the module of an install whose package is on the instance, and mark it `active`
    /// (or `failed` with the activation's error).
    async fn carry_out(&self, tenant: Uuid, id: Uuid) -> Result<()> {
        let c = self.client().await?;
        let Some((_, v)) = self
            .live_rows(&**c, tenant, INSTALL, "x.object_id=$2", &[&id])
            .await?
            .into_iter()
            .next()
        else {
            return Ok(());
        };
        drop(c);
        let name = text(&v, "name");
        let k = self.kernel_ctx_of(tenant).await?;
        let mut a = Map::new();
        let action = if !k.inactive.contains(&name) {
            a.insert("state".into(), json!("active"));
            "install.active"
        } else {
            match self.activate_module_with(&k, &name, false).await {
                Ok(_) => {
                    a.insert("state".into(), json!("active"));
                    "install.active"
                }
                Err(e) => {
                    a.insert("state".into(), json!("failed"));
                    a.insert("error".into(), json!(e.error_id));
                    a.insert(
                        "next".into(),
                        json!(e.hint.clone().unwrap_or_else(|| e.description.clone())),
                    );
                    "install.failed"
                }
            }
        };
        a.insert("next".into(), a.get("next").cloned().unwrap_or(Value::Null));
        let actor = Actor::Kernel;
        let mut w = self.begin_in(tenant, k.root, &actor, k.operator).await?;
        // taken back meanwhile: nothing to mark
        if self
            .live_rows(w.sess.client(), tenant, INSTALL, "x.object_id=$2", &[&id])
            .await?
            .is_empty()
        {
            return Ok(());
        }
        a.insert("confirmed".into(), json!(false));
        w.sess
            .apply(
                self,
                &mut w.ctx,
                &Op::Update {
                    id: id.to_string(),
                    types: [(INSTALL.to_string(), a)].into(),
                },
            )
            .await?;
        self.op_end(w, &actor, action, &format!("{id} {name}"))
            .await
    }

    /// Carry out every install in work whose package is now on the instance (after a restart,
    /// at the module sync).
    pub async fn settle_installs(&self) -> Result<()> {
        if self.model.type_def(INSTALL).is_none() {
            return Ok(());
        }
        let open = {
            let c = self.client().await?;
            self.installs_any(
                &**c,
                "x.\"state\" = ANY($1)",
                &[&OPEN.iter().map(|s| s.to_string()).collect::<Vec<_>>()],
            )
            .await?
        };
        for (tenant, id, v) in open {
            if self
                .present(
                    &text(&v, "name"),
                    &text(&v, "version"),
                    v.get("sha256").and_then(Value::as_str),
                )
                .await?
            {
                self.carry_out(tenant, id).await?;
            }
        }
        Ok(())
    }

    /// The installs of the caller's tenant.
    pub async fn installs(&self, ctx: &Ctx) -> Result<Value> {
        if !self.may_install(ctx).await? {
            return Err(
                BaseError::not_found("rights.denied", "not allowed or not found")
                    .with("profile", INSTALLER_PROFILE),
            );
        }
        let c = self.client().await?;
        let rows = self
            .live_rows(&**c, ctx.tenant, INSTALL, "true", &[])
            .await?;
        let mut out = vec![];
        for (id, v) in &rows {
            out.push(self.install_json(*id, v).await?);
        }
        Ok(json!(out))
    }

    /// One install of the caller's tenant.
    pub async fn install_get(&self, ctx: &Ctx, id: &str) -> Result<Value> {
        if !self.may_install(ctx).await? {
            return Err(
                BaseError::not_found("rights.denied", "not allowed or not found")
                    .with("profile", INSTALLER_PROFILE),
            );
        }
        let uid = Uuid::parse_str(id).map_err(|_| install_not_found(id))?;
        self.install_view(ctx.tenant, uid).await
    }

    async fn install_view(&self, tenant: Uuid, id: Uuid) -> Result<Value> {
        let c = self.client().await?;
        let (_, v) = self
            .live_rows(&**c, tenant, INSTALL, "x.object_id=$2", &[&id])
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| install_not_found(&id.to_string()))?;
        drop(c);
        self.install_json(id, &v).await
    }

    async fn install_json(&self, id: Uuid, v: &Value) -> Result<Value> {
        let state = text(v, "state");
        let mut next = v.get("next").cloned().unwrap_or(Value::Null);
        if state == "requested" && flag(v, "newPackage") {
            next = json!(self.waits_for(confirmed_now(v)).await?);
        }
        let mut o = json!({
            "id": id, "name": text(v, "name"), "version": text(v, "version"), "source": v.get("source"), "state": state,
            "newPackage": flag(v, "newPackage"), "confirmed": confirmed_now(v), "requestedBy": v.get("requestedBy"),
        });
        if let Some(e) = v.get("error").filter(|e| !e.is_null()) {
            o["error"] = e.clone();
        }
        if !next.is_null() {
            o["next"] = next;
        }
        Ok(o)
    }

    /// What a requested install of a new package waits for.
    async fn waits_for(&self, confirmed: bool) -> Result<&'static str> {
        let Ok((op, _)) = self.op_tenant().await else {
            return Ok("no host carries it out");
        };
        let hosts = self.host_rows(op, None).await?;
        if hosts.is_empty() {
            return Ok("no host carries it out");
        }
        if confirmed
            || hosts
                .iter()
                .any(|(_, h)| h.get("restartWindow").and_then(Value::as_str).is_some())
        {
            return Ok("waits for the controller of a host");
        }
        Ok("waits for the operator's restart window")
    }

    /// Take an install back while it is not active.
    pub async fn install_delete(&self, ctx: &Ctx, id: &str) -> Result<Value> {
        if !self.may_install(ctx).await? {
            return Err(
                BaseError::not_found("rights.denied", "not allowed or not found")
                    .with("profile", INSTALLER_PROFILE),
            );
        }
        let uid = Uuid::parse_str(id).map_err(|_| install_not_found(id))?;
        let actor = Actor::Account(ctx.me());
        let (op, _) = self.op_tenant().await?;
        let mut w = self
            .begin_in(ctx.tenant, ctx.root, &actor, ctx.tenant == op)
            .await?;
        let (_, v) = self
            .live_rows(
                w.sess.client(),
                ctx.tenant,
                INSTALL,
                "x.object_id=$2",
                &[&uid],
            )
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| install_not_found(id))?;
        let name = text(&v, "name");
        if self
            .model
            .catalog
            .modules
            .iter()
            .any(|m| m.name == name && m.mandatory.in_tenant(ctx.development))
        {
            return Err(
                BaseError::conflict("install.mandatory", "a mandatory module stays")
                    .with("name", name),
            );
        }
        if text(&v, "state") == "active" {
            return Err(BaseError::conflict(
                "install.active",
                "an active install is not taken back",
            )
            .with("name", name)
            .hint("modules cannot be deactivated yet"));
        }
        w.sess
            .apply(
                self,
                &mut w.ctx,
                &Op::Delete {
                    id: uid.to_string(),
                },
            )
            .await?;
        self.op_end(w, &actor, "install.removed", &format!("{uid} {name}"))
            .await?;
        Ok(json!({"removed": uid}))
    }

    /// The tenant of an install (from the record of requests).
    async fn install_tenant(&self, id: &str) -> Result<(Uuid, Uuid)> {
        let uid = Uuid::parse_str(id).map_err(|_| install_not_found(id))?;
        let c = self.client().await?;
        let t: Uuid = c
            .query_opt("SELECT tenant_id FROM install_request WHERE id=$1", &[&uid])
            .await
            .map_err(db)?
            .map(|r| r.get(0))
            .ok_or_else(|| install_not_found(id))?;
        Ok((t, uid))
    }

    /// The controller of a host moves an install on: `fetching`, `waiting_restart` (only within
    /// its host's window or within a day after an operator confirmed the install), `syncing`,
    /// `failed` (with `error` and `next`). The first host that moves an install serves it; no
    /// other host's controller moves it afterwards (`install.other_host`).
    pub async fn install_progress(
        &self,
        h: &HostCaller,
        id: &str,
        body: &Map<String, Value>,
    ) -> Result<Value> {
        let (tenant, uid) = self.install_tenant(id).await?;
        let st = body.get("state").and_then(Value::as_str).ok_or_else(|| {
            bad(
                "install.bad_request",
                "the body is {\"state\", \"error\"?, \"next\"?}",
            )
        })?;
        if let Some(k) = body
            .keys()
            .find(|k| !["state", "error", "next"].contains(&k.as_str()))
        {
            return Err(bad(
                "install.bad_request",
                "only state, error and next change here",
            )
            .with("field", k.clone()));
        }
        let (op, _) = self.op_tenant().await?;
        let root = self
            .tenant_root(tenant)
            .await?
            .ok_or_else(|| install_not_found(id))?;
        let actor = Actor::Named(format!("host:{}", h.name));
        let mut w = self.begin_in(tenant, root, &actor, tenant == op).await?;
        // the host's lock first, as for every step of the controller
        lock_host(w.sess.client(), h.host).await?;
        check_controller(self, w.sess.client(), h).await?;
        w.sess.client().execute("SELECT pg_advisory_xact_lock(hashtextextended('i3cm-install:' || ($1::uuid)::text, 0))", &[&tenant]).await.map_err(db)?;
        let (_, v) = self
            .live_rows(w.sess.client(), tenant, INSTALL, "x.object_id=$2", &[&uid])
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| install_not_found(id))?;
        if let Some(other) = v
            .get("host")
            .and_then(Value::as_str)
            .filter(|x| *x != h.host.to_string())
        {
            return Err(BaseError::conflict(
                "install.other_host",
                "another host serves this install",
            )
            .with("host", other.to_string())
            .hint("the host that fetches the package carries the install out"));
        }
        let from = text(&v, "state");
        let ok = match (from.as_str(), st) {
            ("requested" | "failed" | "fetching", "fetching") => true,
            ("requested" | "fetching" | "waiting_restart", "waiting_restart") => true,
            ("waiting_restart" | "syncing", "syncing") => true,
            (f, "failed") => OPEN.contains(&f) || f == "failed",
            _ => false,
        };
        if !ok {
            return Err(BaseError::conflict(
                "install.bad_state",
                "this change of state is not possible",
            )
            .with("from", from)
            .with("to", st.to_string())
            .hint("active is set by the kernel"));
        }
        // a failed install comes back only while the tenant has not asked for the module again
        if from == "failed" && st == "fetching" {
            let name = text(&v, "name");
            let again = self
                .live_rows(
                    w.sess.client(),
                    tenant,
                    INSTALL,
                    "x.\"name\"=$2 AND x.\"state\"<>'failed' AND x.object_id<>$3",
                    &[&name, &uid],
                )
                .await?;
            if !again.is_empty() {
                return Err(BaseError::conflict(
                    "install.bad_state",
                    "the tenant asked for the module again; this install stays failed",
                )
                .with("from", from)
                .with("to", st.to_string()));
            }
        }
        if st == "waiting_restart" && from != "waiting_restart" {
            let window = self
                .host_rows(op, Some(h.host))
                .await?
                .first()
                .and_then(|(_, r)| {
                    r.get("restartWindow")
                        .and_then(Value::as_str)
                        .map(String::from)
                });
            if !confirmed_now(&v) && !in_window(window.as_deref(), Utc::now()) {
                return Err(BaseError::conflict("install.window_closed", "the restart window of the host is closed and the operator has not confirmed this install")
                    .with("window", window.unwrap_or_default())
                    .hint("wait for the window, or ask the operator to confirm the install (confirmRestart)"));
            }
        }
        let mut a = Map::new();
        a.insert("state".into(), json!(st));
        a.insert("host".into(), json!(h.host.to_string()));
        let next = body
            .get("next")
            .and_then(Value::as_str)
            .map(|n| json!(n.chars().take(500).collect::<String>()))
            .unwrap_or(Value::Null);
        if st == "failed" {
            let e = body
                .get("error")
                .and_then(Value::as_str)
                .filter(|e| is_word(e, 128))
                .ok_or_else(|| {
                    bad(
                        "install.bad_request",
                        "a failed install names its error (an error id)",
                    )
                })?;
            a.insert("error".into(), json!(e));
            // a confirmation does not outlive the attempt it was given for
            a.insert("confirmed".into(), json!(false));
        } else {
            a.insert("error".into(), Value::Null);
        }
        a.insert("next".into(), next);
        w.sess
            .apply(
                self,
                &mut w.ctx,
                &Op::Update {
                    id: uid.to_string(),
                    types: [(INSTALL.to_string(), a)].into(),
                },
            )
            .await?;
        if tenant != op {
            other_line(
                w.sess.client(),
                op,
                h.auth.account,
                &format!("host:{}", h.name),
                &format!("install.{st}"),
                &format!("{uid} {}", text(&v, "name")),
            )
            .await?;
        }
        self.op_end(
            w,
            &actor,
            &format!("install.{st}"),
            &format!("{uid} {}@{}", text(&v, "name"), text(&v, "version")),
        )
        .await?;
        if st == "syncing"
            && self
                .present(
                    &text(&v, "name"),
                    &text(&v, "version"),
                    v.get("sha256").and_then(Value::as_str),
                )
                .await?
        {
            self.carry_out(tenant, uid).await?;
        }
        self.install_view(tenant, uid).await
    }

    /// An operator confirms the restart for one install (`confirmRestart`), outside the window.
    pub async fn install_confirm(
        &self,
        caller: &OperatorCaller,
        id: &str,
        body: &Map<String, Value>,
    ) -> Result<Value> {
        if body.get("confirmRestart").and_then(Value::as_bool) != Some(true) || body.len() != 1 {
            return Err(bad(
                "install.bad_request",
                "the body is {\"confirmRestart\": true}",
            ));
        }
        let (tenant, uid) = self.install_tenant(id).await?;
        let (op, _) = self.op_tenant().await?;
        let root = self
            .tenant_root(tenant)
            .await?
            .ok_or_else(|| install_not_found(id))?;
        let who = caller.actor();
        let actor = Actor::Named(who.clone());
        let mut w = self.begin_in(tenant, root, &actor, tenant == op).await?;
        let (_, v) = self
            .live_rows(w.sess.client(), tenant, INSTALL, "x.object_id=$2", &[&uid])
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| install_not_found(id))?;
        if !OPEN.contains(&text(&v, "state").as_str()) {
            return Err(BaseError::conflict(
                "install.bad_state",
                "only an install in work is confirmed",
            )
            .with("from", text(&v, "state")));
        }
        let mut a = Map::new();
        a.insert("confirmed".into(), json!(true));
        a.insert("confirmedAt".into(), json!(Utc::now().to_rfc3339()));
        w.sess
            .apply(
                self,
                &mut w.ctx,
                &Op::Update {
                    id: uid.to_string(),
                    types: [(INSTALL.to_string(), a)].into(),
                },
            )
            .await?;
        if tenant != op {
            let ident = match caller {
                OperatorCaller::Person { ctx, .. } => ctx.me(),
                _ => Uuid::nil(),
            };
            other_line(
                w.sess.client(),
                op,
                ident,
                &who,
                "install.confirmed",
                &format!("{uid} {}", text(&v, "name")),
            )
            .await?;
        }
        self.op_end(
            w,
            &actor,
            "install.confirmed",
            &format!("{uid} {} {who}", text(&v, "name")),
        )
        .await?;
        self.install_view(tenant, uid).await
    }

    /// Every tenant's installs, for an operator (`state`: only those in that state), so that the
    /// install to confirm can be found.
    pub async fn operator_installs(
        &self,
        _caller: &OperatorCaller,
        state: Option<&str>,
    ) -> Result<Value> {
        self.op_tenant().await?;
        if self.model.type_def(INSTALL).is_none() {
            return Ok(json!([]));
        }
        let c = self.client().await?;
        let rows = match state {
            Some(st) => self.installs_any(&**c, "x.\"state\"=$1", &[&st]).await?,
            None => self.installs_any(&**c, "true", &[]).await?,
        };
        let names = self.tenant_names().await?;
        let mut out = vec![];
        for (t, id, v) in &rows {
            let mut o = self.install_json(*id, v).await?;
            o["tenant"] = json!(t);
            o["tenantName"] = json!(names.get(t).cloned().unwrap_or_default());
            o["host"] = v.get("host").cloned().unwrap_or(Value::Null);
            out.push(o);
        }
        Ok(json!(out))
    }

    /// The installs in work that need a new package, for the desired state of a host: one entry
    /// per package (two tenants asking for the same package share one fetch and one restart).
    pub(crate) async fn installs_for_hosts<C: GenericClient>(
        &self,
        c: &C,
        host: Uuid,
        window: Option<&str>,
    ) -> Result<Vec<Value>> {
        if self.model.type_def(INSTALL).is_none() {
            return Ok(vec![]);
        }
        // the installs no host serves yet, and those this host serves
        let open = self.installs_any(
            c,
            "x.\"state\" = ANY($1) AND coalesce(x.\"newPackage\", false) AND (x.\"host\" IS NULL OR x.\"host\"=$2)",
            &[&OPEN.iter().map(|s| s.to_string()).collect::<Vec<_>>(), &host.to_string()],
        )
        .await?;
        let names = self.tenant_names().await?;
        let mut groups: std::collections::BTreeMap<(String, String), Vec<TenantInstall>> =
            Default::default();
        for (t, id, v) in open {
            groups
                .entry((text(&v, "name"), text(&v, "version")))
                .or_default()
                .push((t, id, v));
        }
        let open_window = in_window(window, Utc::now());
        let op = self.op_tenant().await.ok().map(|x| x.0);
        let mut out = vec![];
        for ((name, version), items) in groups {
            let source = text(&items[0].2, "source");
            let entry = match op {
                Some(op) => self
                    .live_rows(c, op, REGISTRY_ENTRY, "x.\"source\"=$2 AND x.\"name\"=$3 AND x.\"version\"=$4 AND x.\"kind\"='package'", &[&source, &name, &version])
                    .await?
                    .into_iter()
                    .next()
                    .map(|(_, v)| v),
                None => None,
            };
            let allowed = |v: &Value| open_window || confirmed_now(v);
            out.push(json!({
                "name": name, "version": version, "source": source,
                "sha256": entry.as_ref().and_then(|e| e.get("sha256").cloned()),
                "length": entry.as_ref().and_then(|e| e.get("length").cloned()),
                "restartAllowed": items.iter().any(|(_, _, v)| allowed(v)),
                "installs": items.iter().map(|(t, id, v)| json!({
                    "id": id, "tenant": names.get(t).cloned().unwrap_or_default(), "state": text(v, "state"),
                    "confirmed": confirmed_now(v), "restartAllowed": allowed(v),
                })).collect::<Vec<_>>(),
            }));
        }
        Ok(out)
    }
}

fn entry_view(id: Uuid, v: &Value, operator: bool) -> Value {
    let e = Entry::from_row(v);
    let mut o = json!({"kind": e.kind, "name": e.name, "version": e.version, "source": text(v, "source"), "roles": e.roles, "requires": e.requires, "installable": e.installable()});
    if let Some(d) = e.digest {
        o["digest"] = json!(d);
    }
    if let Some(s) = e.sha256 {
        o["sha256"] = json!(s);
    }
    if let Some(l) = e.length {
        o["length"] = json!(l);
    }
    if operator {
        o["id"] = json!(id);
        o["offered"] = json!(flag(v, "offered"));
        o["withdrawn"] = json!(flag(v, "withdrawn"));
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        use std::cmp::Ordering::*;
        assert_eq!(version_cmp("1.10.0", "1.9.2"), Greater);
        assert_eq!(version_cmp("1.2.0", "1.2.0"), Equal);
        assert_eq!(version_cmp("1.2", "1.2.1"), Less);
        assert_eq!(version_cmp("2.0.0", "2.0.0-rc1"), Greater);
        assert_eq!(version_cmp("2.0.0-rc.2", "2.0.0-rc.10"), Less);
        assert_eq!(version_cmp("2.0.0+b1", "2.0.0"), Equal);
    }

    #[test]
    fn entries() {
        let sha = "a".repeat(64);
        assert!(Entry::parse(&json!({"kind": "package", "name": "dms", "version": "1.0.0", "sha256": sha, "length": 10}), 0).is_ok());
        assert_eq!(Entry::parse(&json!({"kind": "package", "name": "dms", "version": "1.0.0", "digest": format!("sha256:{sha}")}), 0).unwrap_err().error_id, "registry.bad_entry");
        assert!(Entry::parse(&json!({"kind": "image", "name": "kern", "version": "0.12.3", "digest": format!("sha256:{sha}"), "roles": ["kernel"]}), 0).is_ok_and(|e| !e.installable()));
        assert!(Entry::parse(&json!({"kind": "image", "name": "kern", "version": "0.12.3", "sha256": sha, "length": 1}), 0).is_err());
    }
}
