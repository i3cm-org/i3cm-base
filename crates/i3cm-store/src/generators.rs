//! Generators: time orders of the base. A generator runs, after a recurrence rule, either an
//! operation of a module or the cloning of its templates.
//!
//! - **Origin** decides who may change, delete and resume it (not rights): `module` only the
//!   module (from its code), `tenant` only tenant administrators, `user` only that user. Tenant
//!   administrators may also resume a resting module generator.
//! - **Identity** is the account it runs as: a carrier of a module (module generators, or tenant
//!   generators under a carrier the module offers with `forTenantGenerators`), or a user (user
//!   generators, and module generators created from module code running for that user). Every
//!   run uses the identity's rights at that moment.
//! - **Objects**: a generator is an object `base:Generator`, each of its templates an object
//!   `base:GeneratorTemplate`, both in the park room of `base`, `@noFreeze`, written only by the
//!   kernel (`base.managed` for every order) and read by no profile: users reach them through the
//!   routes `/v1/generators…` only, which check the origin. Every change is a version with its
//!   transaction and `seq`; so is every run.
//! - **Templates** belong to exactly one generator and are no business data: no profile reads
//!   them, so they appear in no aspect, list, search, `grep`, FUSE view or export. Required
//!   attributes may be empty until a clone is made. A template names the object its clones take
//!   their content from; a run reads that object's content as it is then.
//! - **Runs**: each run is a version of its generator (`lastRun`, `runs`, `failures`, `notice`);
//!   the run that succeeds writes it in its own order, under the order's transaction, after the
//!   generator's lock and a look at `lastRun`, so an occurrence runs exactly once, and with what
//!   the run created in `lastRun.created`. The list of recent runs comes from the versions. A
//!   passing conflict writes nothing: the occurrence stays open for a later pass.
//! - **Errors**: every run is logged at the generator; a failed run leaves one notice per
//!   generator (updated on later failures) for the user or the tenant administrators; three
//!   failures in a row put the generator to rest until it is resumed.

use crate::Store;
use crate::context::{Ctx, db};
use crate::credentials::{CredWrite, values};
use crate::order::Op;
use crate::session::Session;
use chrono::{DateTime, Datelike, Duration, NaiveDate, TimeZone, Utc};
use i3cm_core::catalog::{ANY, Art, ValueType};
use i3cm_core::{BaseError, Result};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use tokio_postgres::GenericClient;
use uuid::Uuid;

/// Shortest interval between two runs of tenant and user generators (module generators are exempt).
pub const MIN_INTERVAL_SECS: i64 = 3600;
/// Generators one user may own.
pub const MAX_PER_USER: i64 = 20;
/// Tenant and user generators per tenant, unless the operator sets `I3CM_GENERATORS_PER_TENANT`.
pub const DEFAULT_TENANT_LIMIT: i64 = 500;
/// Templates per generator.
pub const MAX_TEMPLATES: i64 = 20;
/// Runs kept in the log of a generator.
pub const RUN_LOG: i64 = 100;
/// Failures in a row that put a generator to rest.
pub const FAILURES_TO_REST: i32 = 3;

/// The operator's limit; a set but unreadable value is an error, never a silent default.
fn tenant_limit() -> Result<i64> {
    match std::env::var("I3CM_GENERATORS_PER_TENANT") {
        Err(_) => Ok(DEFAULT_TENANT_LIMIT),
        Ok(v) => v.trim().parse::<i64>().ok().filter(|n| *n >= 0).ok_or_else(|| {
            BaseError::internal("I3CM_GENERATORS_PER_TENANT is not a non-negative number")
                .with("value", v.clone())
                .hint("the operator sets I3CM_GENERATORS_PER_TENANT to a whole number or removes it")
        }),
    }
}

// ---------------------------------------------------------------------------------------------
// Recurrence rules
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
enum Freq {
    Minutely,
    Hourly,
    Daily,
    Weekly,
    Monthly,
}

/// A recurrence rule (subset of RFC 5545, evaluated in UTC): `FREQ=MINUTELY|HOURLY|DAILY|WEEKLY|
/// MONTHLY`, `INTERVAL=n`, `BYDAY=MO,TH` (daily, weekly), `BYMONTHDAY=1,15` (monthly),
/// `BYHOUR=8,17`, `BYMINUTE=0,30`. Intervals count from 1970-01-01 (weeks from Monday).
#[derive(Debug, Clone)]
pub struct Rule {
    freq: Freq,
    interval: i64,
    byday: Vec<u32>,
    bymonthday: Vec<u32>,
    byhour: Vec<u32>,
    byminute: Vec<u32>,
}

fn bad_rrule(rrule: &str, why: &str) -> BaseError {
    BaseError::invalid("generator.bad_rrule", format!("recurrence rule not supported: {why}"))
        .with("rrule", rrule)
        .hint("use FREQ=MINUTELY|HOURLY|DAILY|WEEKLY|MONTHLY with optional INTERVAL, BYDAY, BYMONTHDAY, BYHOUR, BYMINUTE, e.g. FREQ=WEEKLY;BYDAY=MO,TH;BYHOUR=8")
}

fn nums(rrule: &str, v: &str, max: u32, min: u32) -> Result<Vec<u32>> {
    let mut out = vec![];
    for p in v.split(',') {
        let n: u32 = p.trim().parse().map_err(|_| bad_rrule(rrule, "a BY part takes numbers"))?;
        if n < min || n > max {
            return Err(bad_rrule(rrule, "a BY value is out of range"));
        }
        out.push(n);
    }
    out.sort_unstable();
    out.dedup();
    Ok(out)
}

impl Rule {
    pub fn parse(rrule: &str) -> Result<Rule> {
        let mut r = Rule { freq: Freq::Daily, interval: 1, byday: vec![], bymonthday: vec![], byhour: vec![], byminute: vec![] };
        let mut freq = None;
        for part in rrule.trim().trim_start_matches("RRULE:").split(';').filter(|p| !p.is_empty()) {
            let Some((k, v)) = part.split_once('=') else { return Err(bad_rrule(rrule, "parts are NAME=value")) };
            match k.trim().to_ascii_uppercase().as_str() {
                "FREQ" => {
                    freq = Some(match v.trim().to_ascii_uppercase().as_str() {
                        "MINUTELY" => Freq::Minutely,
                        "HOURLY" => Freq::Hourly,
                        "DAILY" => Freq::Daily,
                        "WEEKLY" => Freq::Weekly,
                        "MONTHLY" => Freq::Monthly,
                        _ => return Err(bad_rrule(rrule, "FREQ")),
                    })
                }
                "INTERVAL" => {
                    r.interval = v
                        .trim()
                        .parse::<i64>()
                        .ok()
                        .filter(|n| (1..=1000).contains(n))
                        .ok_or_else(|| bad_rrule(rrule, "INTERVAL is 1 to 1000"))?
                }
                "BYDAY" => {
                    for d in v.split(',') {
                        let n = match d.trim().to_ascii_uppercase().as_str() {
                            "MO" => 0,
                            "TU" => 1,
                            "WE" => 2,
                            "TH" => 3,
                            "FR" => 4,
                            "SA" => 5,
                            "SU" => 6,
                            _ => return Err(bad_rrule(rrule, "BYDAY takes MO,TU,WE,TH,FR,SA,SU")),
                        };
                        r.byday.push(n);
                    }
                    r.byday.sort_unstable();
                    r.byday.dedup();
                }
                "BYMONTHDAY" => r.bymonthday = nums(rrule, v, 31, 1)?,
                "BYHOUR" => r.byhour = nums(rrule, v, 23, 0)?,
                "BYMINUTE" => r.byminute = nums(rrule, v, 59, 0)?,
                other => return Err(bad_rrule(rrule, &format!("part {other}"))),
            }
        }
        r.freq = freq.ok_or_else(|| bad_rrule(rrule, "FREQ is missing"))?;
        let by_any = !r.byday.is_empty() || !r.bymonthday.is_empty() || !r.byhour.is_empty() || !r.byminute.is_empty();
        match r.freq {
            Freq::Minutely if by_any => return Err(bad_rrule(rrule, "MINUTELY takes no BY parts")),
            Freq::Hourly if !r.byday.is_empty() || !r.bymonthday.is_empty() || !r.byhour.is_empty() => {
                return Err(bad_rrule(rrule, "HOURLY takes only BYMINUTE"));
            }
            Freq::Daily | Freq::Weekly if !r.bymonthday.is_empty() => return Err(bad_rrule(rrule, "BYMONTHDAY belongs to MONTHLY")),
            Freq::Monthly if !r.byday.is_empty() => return Err(bad_rrule(rrule, "MONTHLY takes BYMONTHDAY, not BYDAY")),
            _ => {}
        }
        // Every rule must recur within the 800-day window the evaluation scans.
        let max_interval = match r.freq {
            Freq::Minutely => 1_000,
            Freq::Hourly => 1_000,
            Freq::Daily => 730,
            Freq::Weekly => 104,
            Freq::Monthly => 24,
        };
        if r.interval > max_interval {
            return Err(bad_rrule(rrule, &format!("INTERVAL is at most {max_interval} for this FREQ")));
        }
        if r.next_after(Utc::now()).is_none() {
            return Err(bad_rrule(rrule, "the rule never yields an occurrence"));
        }
        Ok(r)
    }

    fn times(&self) -> Vec<(u32, u32)> {
        let hours = if self.byhour.is_empty() { vec![0] } else { self.byhour.clone() };
        let mins = if self.byminute.is_empty() { vec![0] } else { self.byminute.clone() };
        let mut out = vec![];
        for h in &hours {
            for m in &mins {
                out.push((*h, *m));
            }
        }
        out.sort_unstable();
        out.reverse();
        out
    }

    fn day_matches(&self, d: NaiveDate) -> bool {
        let epoch = NaiveDate::from_ymd_opt(1970, 1, 1).unwrap();
        let days = (d - epoch).num_days();
        let wd = d.weekday().num_days_from_monday();
        match self.freq {
            Freq::Daily => days.rem_euclid(self.interval) == 0 && (self.byday.is_empty() || self.byday.contains(&wd)),
            Freq::Weekly => {
                // weeks counted from Monday 1969-12-29
                let week = (days + 3).div_euclid(7);
                let days_ok = if self.byday.is_empty() { wd == 0 } else { self.byday.contains(&wd) };
                week.rem_euclid(self.interval) == 0 && days_ok
            }
            Freq::Monthly => {
                let month = (d.year() as i64 - 1970) * 12 + d.month0() as i64;
                let md = if self.bymonthday.is_empty() { vec![1] } else { self.bymonthday.clone() };
                month.rem_euclid(self.interval) == 0 && md.contains(&d.day())
            }
            _ => true,
        }
    }

    /// The latest occurrence at or before `t` (None if there is none in the last 800 days).
    pub fn last_at_or_before(&self, t: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let ts = t.timestamp();
        match self.freq {
            Freq::Minutely => {
                let p = 60 * self.interval;
                Utc.timestamp_opt(ts.div_euclid(p) * p, 0).single()
            }
            Freq::Hourly => {
                let mins = if self.byminute.is_empty() { vec![0] } else { self.byminute.clone() };
                let mut hour = ts.div_euclid(3600);
                for _ in 0..(self.interval * 2 + 2) {
                    if hour.rem_euclid(self.interval) == 0 {
                        for m in mins.iter().rev() {
                            let c = hour * 3600 + *m as i64 * 60;
                            if c <= ts {
                                return Utc.timestamp_opt(c, 0).single();
                            }
                        }
                    }
                    hour -= 1;
                }
                None
            }
            _ => {
                let mut day = t.date_naive();
                for _ in 0..800 {
                    if self.day_matches(day) {
                        for (h, m) in self.times() {
                            let c = Utc.from_utc_datetime(&day.and_hms_opt(h, m, 0)?);
                            if c <= t {
                                return Some(c);
                            }
                        }
                    }
                    day = day.pred_opt()?;
                }
                None
            }
        }
    }

    /// The first occurrence after `t`: the latest occurrence before the smallest horizon that
    /// has one after `t`, stepped back to the first one after `t`.
    pub fn next_after(&self, t: DateTime<Utc>) -> Option<DateTime<Utc>> {
        for h in [60, 3600, 86400, 8 * 86400, 32 * 86400, 400 * 86400, 800 * 86400] {
            let Some(mut o) = self.last_at_or_before(t + Duration::seconds(h)) else { continue };
            if o <= t {
                continue;
            }
            while let Some(p) = self.last_at_or_before(o - Duration::seconds(1)) {
                if p <= t {
                    break;
                }
                o = p;
            }
            return Some(o);
        }
        None
    }

    /// Shortest possible gap between two occurrences, computed from the rule itself (not
    /// sampled): the closest two times of one period, and the step from the last time of one
    /// period to the first of the next, assuming adjacent periods may both match.
    pub fn min_gap_secs(&self, _now: DateTime<Utc>) -> i64 {
        fn closest(points: &[i64], period: i64) -> i64 {
            let mut gap = period;
            for w in points.windows(2) {
                gap = gap.min(w[1] - w[0]);
            }
            if let (Some(first), Some(last)) = (points.first(), points.last()) {
                gap = gap.min(period - (last - first));
            }
            gap
        }
        match self.freq {
            Freq::Minutely => 60 * self.interval,
            Freq::Hourly => {
                let mins: Vec<i64> =
                    if self.byminute.is_empty() { vec![0] } else { self.byminute.iter().map(|m| *m as i64 * 60).collect() };
                closest(&mins, 3600 * self.interval)
            }
            _ => {
                let mut t: Vec<i64> = self.times().iter().map(|(h, m)| *h as i64 * 3600 + *m as i64 * 60).collect();
                t.sort_unstable();
                closest(&t, 86400)
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Rules for clones: ISO durations and placeholders
// ---------------------------------------------------------------------------------------------

/// `P[nY][nM][nW][nD][T[nH][nM][nS]]` added to `t` (months and years by calendar).
pub fn add_iso_duration(t: DateTime<Utc>, d: &str) -> Option<DateTime<Utc>> {
    let s = d.strip_prefix('P')?;
    let (date, time) = match s.split_once('T') {
        Some((a, b)) => (a, b),
        None => (s, ""),
    };
    let mut out = t;
    let mut num = String::new();
    let mut any = false;
    for c in date.chars() {
        if c.is_ascii_digit() {
            num.push(c);
            continue;
        }
        let n: i64 = num.parse().ok()?;
        num.clear();
        any = true;
        out = match c {
            'Y' => out.checked_add_months(chrono::Months::new(u32::try_from(n * 12).ok()?))?,
            'M' => out.checked_add_months(chrono::Months::new(u32::try_from(n).ok()?))?,
            'W' => out + Duration::weeks(n),
            'D' => out + Duration::days(n),
            _ => return None,
        };
    }
    if !num.is_empty() {
        return None;
    }
    for c in time.chars() {
        if c.is_ascii_digit() {
            num.push(c);
            continue;
        }
        let n: i64 = num.parse().ok()?;
        num.clear();
        any = true;
        out = match c {
            'H' => out + Duration::hours(n),
            'M' => out + Duration::minutes(n),
            'S' => out + Duration::seconds(n),
            _ => return None,
        };
    }
    if !num.is_empty() || !any {
        return None;
    }
    Some(out)
}

/// Replace `{date}`, `{month}`, `{year}` and `{run}` with the values of this run.
pub fn placeholders(s: &str, due: DateTime<Utc>, run: i64) -> String {
    s.replace("{date}", &due.format("%Y-%m-%d").to_string())
        .replace("{month}", &due.format("%Y-%m").to_string())
        .replace("{year}", &due.format("%Y").to_string())
        .replace("{run}", &run.to_string())
}

// ---------------------------------------------------------------------------------------------
// Generators
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Origin {
    Module,
    Tenant,
    User,
}

impl Origin {
    fn as_str(self) -> &'static str {
        match self {
            Origin::Module => "module",
            Origin::Tenant => "tenant",
            Origin::User => "user",
        }
    }
    fn parse(s: &str) -> Origin {
        match s {
            "module" => Origin::Module,
            "tenant" => Origin::Tenant,
            _ => Origin::User,
        }
    }
}

/// The type of a generator and of its templates.
pub const GENERATOR: &str = "base:Generator";
pub const TEMPLATE: &str = "base:GeneratorTemplate";
/// The type of the content a template of an earlier version was given, kept by the kernel when
/// the object it was taken from changed or went since.
pub const TEMPLATE_CONTENT: &str = "base:TemplateContent";

/// Seconds a route that changes a generator waits for it while a run holds it.
pub const RUNNING_WAIT_SECS: u64 = 5;

/// Largest `lastRun.created` kept in a run's version (its JSON text, in bytes).
const CREATED_MAX: usize = 16 * 1024;

/// The current generators with the columns of the former table `generator` (`target` and `rules`
/// as JSON, `runs`, `last_run` and `notice` besides). Used as `FROM {GENS} g`.
pub(crate) const GENS: &str = "(SELECT x.tenant_id, x.object_id AS id, x.\"origin\" AS origin, x.\"module\" AS module, x.\"name\" AS name, \
     x.\"identity\"::uuid AS identity, x.\"owner\"::uuid AS owner, x.\"rrule\" AS rrule, x.\"target\"::jsonb AS target, coalesce(x.\"rules\", '{}')::jsonb AS rules, \
     x.\"state\" AS state, coalesce(x.\"failures\", 0)::int AS failures, x.\"since\" AS since, coalesce(x.\"runs\", 0)::bigint AS runs, \
     x.\"lastRun\" AS last_run, x.\"notice\" AS notice \
     FROM t_base_generator x WHERE x.valid_to IS NULL AND x.deleted_at IS NULL)";

/// The current templates: `tenant_id`, `id`, `generator`, `ord`, `data` (JSON), `content_from`.
/// Used as `FROM {TEMPLATES} t`.
pub(crate) const TEMPLATES: &str = "(SELECT x.tenant_id, x.object_id AS id, x.\"generator\"::uuid AS generator, coalesce(x.\"ord\", 0) AS ord, \
     x.\"data\"::jsonb AS data, x.\"contentFrom\"::uuid AS content_from \
     FROM t_base_generatortemplate x WHERE x.valid_to IS NULL AND x.deleted_at IS NULL)";

/// A generator as stored.
#[derive(Debug, Clone)]
pub struct Generator {
    pub tenant: Uuid,
    pub id: Uuid,
    pub origin: Origin,
    pub module: Option<String>,
    pub name: Option<String>,
    pub identity: Uuid,
    pub owner: Option<Uuid>,
    pub rrule: String,
    pub target: Value,
    pub rules: Map<String, Value>,
    pub state: String,
    pub failures: i32,
    pub since: DateTime<Utc>,
}

const COLS: &str = "tenant_id, id, origin, module, name, identity, owner, rrule, target, rules, state, failures, since";

/// A generator whose occurrence is open, as read under its lock.
struct Open {
    runs: i64,
    /// The count of the open notice (0 without one).
    notices: i64,
    g: Generator,
}

fn row_gen(r: &tokio_postgres::Row) -> Generator {
    Generator {
        tenant: r.get(0),
        id: r.get(1),
        origin: Origin::parse(r.get::<_, String>(2).as_str()),
        module: r.get(3),
        name: r.get(4),
        identity: r.get(5),
        owner: r.get(6),
        rrule: r.get(7),
        target: r.get(8),
        rules: r.get::<_, Value>(9).as_object().cloned().unwrap_or_default(),
        state: r.get(10),
        failures: r.get(11),
        since: r.get(12),
    }
}

/// A date-time as the attributes of a generator hold it.
fn at(t: DateTime<Utc>) -> Value {
    Value::String(t.to_rfc3339_opts(chrono::SecondsFormat::Micros, true))
}

/// A JSON value held as text in an attribute.
fn json_text(v: &Value) -> Value {
    Value::String(v.to_string())
}

/// A JSON value from an attribute's text (`null` for none or unreadable).
fn from_text(v: Option<&Value>) -> Value {
    v.and_then(Value::as_str).and_then(|s| serde_json::from_str(s).ok()).unwrap_or(Value::Null)
}

/// The attributes of a new generator.
#[allow(clippy::too_many_arguments)]
fn new_values(
    origin: Origin,
    module: Option<&str>,
    name: Option<&str>,
    identity: Uuid,
    owner: Option<Uuid>,
    rrule: &str,
    target: &Value,
    rules: &Map<String, Value>,
    since: Value,
) -> Map<String, Value> {
    values([
        ("origin", Value::String(origin.as_str().into())),
        ("module", module.map(|m| Value::String(m.into())).unwrap_or(Value::Null)),
        ("name", name.map(|n| Value::String(n.into())).unwrap_or(Value::Null)),
        ("identity", Value::String(identity.to_string())),
        ("owner", owner.map(|o| Value::String(o.to_string())).unwrap_or(Value::Null)),
        ("rrule", Value::String(rrule.into())),
        ("target", json_text(target)),
        ("rules", json_text(&Value::Object(rules.clone()))),
        ("state", Value::String("active".into())),
        ("failures", json!(0)),
        ("runs", json!(0)),
        ("since", since),
    ])
}

fn gone(id: Uuid) -> impl Fn(BaseError) -> BaseError {
    move |e| if e.error_id == "object.not_found" { not_found(id) } else { e }
}

/// Body of `POST /v1/generators`.
#[derive(Debug, Deserialize, Default)]
pub struct NewGenerator {
    /// `user` (default) or `tenant`.
    #[serde(default)]
    pub origin: Option<String>,
    /// Tenant generators: the carrier to run as (`ns:name`), offered with `forTenantGenerators`.
    #[serde(default)]
    pub carrier: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    pub rrule: String,
    /// `{"op": "ns:op", "params": {...}}` or `{"clone": true, "room": "<room id>"}`.
    pub target: Value,
    #[serde(default)]
    pub rules: Map<String, Value>,
}

/// Body of `PATCH /v1/generators/{id}`.
#[derive(Debug, Deserialize, Default)]
pub struct GeneratorPatch {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub rrule: Option<String>,
    #[serde(default)]
    pub target: Option<Value>,
    #[serde(default)]
    pub rules: Option<Map<String, Value>>,
}

fn schedule_owned() -> BaseError {
    BaseError::invalid("generator.bad_request", "generators named schedule: are the module's declared schedules")
        .hint("change the schedules in the module's catalog, or use another name")
}

fn not_found(id: Uuid) -> BaseError {
    BaseError::not_found("generator.not_found", "no such generator")
        .with("id", id.to_string())
        .hint("list your generators with GET /v1/generators")
}

fn origin_error(g: &Generator) -> BaseError {
    let who = match g.origin {
        Origin::Module => "only its module changes it (from module code); tenant administrators may resume it",
        Origin::Tenant => "only tenant administrators change it",
        Origin::User => "only the user who owns it changes it",
    };
    BaseError::invalid("generator.origin", format!("the origin of this generator decides who may change it: {who}"))
        .with("origin", g.origin.as_str())
        .with("id", g.id.to_string())
}

fn admin(ctx: &Ctx) -> bool {
    ctx.subject.may(Art::Grant, ANY, &[vec![ctx.root]])
}

fn may_change(ctx: &Ctx, g: &Generator) -> bool {
    match g.origin {
        Origin::User => g.owner == Some(ctx.me()),
        Origin::Tenant => admin(ctx),
        Origin::Module => false,
    }
}

fn may_resume(ctx: &Ctx, g: &Generator) -> bool {
    may_change(ctx, g) || (g.origin == Origin::Module && admin(ctx))
}

/// Check and normalize a target: an operation of an active module, or cloning (with a room).
async fn check_target(store: &Store, ctx: &Ctx, target: &Value) -> Result<Value> {
    let o = target.as_object().ok_or_else(|| {
        BaseError::invalid("generator.bad_target", "the target is an object")
            .hint("{\"op\": \"ns:op\", \"params\": {}} or {\"clone\": true, \"room\": \"<room id>\"}")
    })?;
    if let Some(op) = o.get("op").and_then(Value::as_str) {
        let (m, name) =
            op.split_once(':').ok_or_else(|| BaseError::invalid("generator.bad_target", "an operation is named ns:op").with("op", op))?;
        let def = store.model.catalog.modules.iter().find(|md| md.name == m).and_then(|md| md.operations.iter().find(|x| x.name == name));
        if def.is_none() || ctx.inactive.contains(m) {
            return Err(BaseError::not_found("module.unknown_operation", "no such operation in an active module").with("op", op));
        }
        if def.is_some_and(|d| d.hook_only) {
            return Err(BaseError::invalid("module.hook_only", "the operation runs only as a hook of its module")
                .with("op", op)
                .hint("the operation runs only as a hook of its module; call the operation the module offers for this instead"));
        }
        // an operation only a request starts: no generator runs it
        if def.is_some_and(|d| d.direct()) {
            return Err(BaseError::conflict(
                "operation.direct_only",
                "the operation runs only when an account starts it with a request of its own",
            )
            .with("op", op));
        }
        let params = o.get("params").cloned().unwrap_or(json!({}));
        if !params.is_object() {
            return Err(BaseError::invalid("generator.bad_target", "params is an object"));
        }
        return Ok(json!({"op": op, "params": params}));
    }
    if o.get("clone").and_then(Value::as_bool) == Some(true) {
        let room = match o.get("room") {
            None | Some(Value::Null) => None,
            Some(Value::String(r)) => {
                let id = Uuid::parse_str(r)
                    .map_err(|_| BaseError::invalid("generator.bad_target", "room is a room id").with("room", r.clone()))?;
                crate::read::anc_path(&**store.client().await?, ctx.tenant, id).await?;
                Some(id.to_string())
            }
            Some(_) => return Err(BaseError::invalid("generator.bad_target", "room is a room id")),
        };
        return Ok(json!({"clone": true, "room": room}));
    }
    Err(BaseError::invalid("generator.bad_target", "the target names an operation or cloning")
        .hint("{\"op\": \"ns:op\", \"params\": {}} or {\"clone\": true, \"room\": \"<room id>\"}"))
}

/// A tenant generator runs as a carrier of one module: it may only run operations of that module.
fn same_module(target: &Value, module: &str) -> Result<()> {
    match target.get("op").and_then(Value::as_str).and_then(|op| op.split_once(':')) {
        Some((m, _)) if m != module => {
            Err(BaseError::invalid("generator.bad_target", "a tenant generator runs operations of the module whose carrier it uses")
                .with("op", target["op"].clone())
                .with("module", module))
        }
        _ => Ok(()),
    }
}

fn check_rrule(rrule: &str, origin: Origin) -> Result<()> {
    let r = Rule::parse(rrule)?;
    if origin != Origin::Module {
        let gap = r.min_gap_secs(Utc::now());
        if gap < MIN_INTERVAL_SECS {
            return Err(BaseError::invalid("generator.too_frequent", "this generator would run more often than once per hour")
                .with("rrule", rrule)
                .with("limit", "1 per hour")
                .hint("use FREQ=HOURLY or a coarser rule"));
        }
    }
    Ok(())
}

fn check_rules(rules: &Map<String, Value>) -> Result<()> {
    for (k, v) in rules {
        if !v.is_string() {
            return Err(BaseError::invalid(
                "generator.bad_rule",
                "a rule is a text: an ISO duration (P3D) or a text with {date}, {month}, {year}, {run}",
            )
            .with("rule", k.clone()));
        }
    }
    Ok(())
}

/// The lock of a tenant's generators for counting and naming (creates of parallel requests and
/// containers cannot both pass a limit or take one name).
const GEN_LOCK: &str = "SELECT pg_advisory_xact_lock(hashtextextended('generator:' || $1::uuid::text, 0))";

/// The templates of the generator `gid` (ids in order).
async fn template_ids<C: GenericClient>(c: &C, tenant: Uuid, gid: Uuid) -> Result<Vec<Uuid>> {
    Ok(c.query(&format!("SELECT t.id FROM {TEMPLATES} t WHERE t.tenant_id=$1 AND t.generator=$2 ORDER BY t.ord, t.id"), &[&tenant, &gid])
        .await
        .map_err(db)?
        .iter()
        .map(|r| r.get(0))
        .collect())
}

/// Lock the generator `id` for a change through a route, waiting at most
/// [`RUNNING_WAIT_SECS`] for a run that holds it (`409 generator.running`).
async fn route_lock<C: GenericClient>(c: &C, w: &mut CredWrite, id: Uuid) -> Result<()> {
    c.batch_execute(&format!("SET LOCAL lock_timeout = '{RUNNING_WAIT_SECS}s'")).await.map_err(db)?;
    let tenant = w.tenant();
    if let Err(e) = c.query("SELECT 1 FROM object WHERE tenant_id=$1 AND id=$2 FOR UPDATE", &[&tenant, &id]).await {
        if e.as_db_error().is_some_and(|d| d.code().code() == "55P03") {
            return Err(BaseError::conflict("generator.running", "the generator is running right now")
                .with("id", id.to_string())
                .hint("repeat the request when the run is done"));
        }
        return Err(db(e));
    }
    // held now; the look at its version as any write takes it
    w.lock(c, &[id]).await
}

/// Whether `id` is content the kernel keeps for a template (not an object of the tenant's).
async fn kept_content<C: GenericClient>(c: &C, tenant: Uuid, id: Uuid) -> Result<bool> {
    Ok(c.query_opt(
        "SELECT 1 FROM object_type WHERE tenant_id=$1 AND object_id=$2 AND type_name=$3 AND valid_to IS NULL",
        &[&tenant, &id, &TEMPLATE_CONTENT],
    )
    .await
    .map_err(db)?
    .is_some())
}

/// Delete the content the kernel kept for a template, if `from` is such content.
async fn drop_kept<C: GenericClient>(
    c: &C,
    m: &i3cm_core::catalog::Model,
    w: &mut CredWrite,
    tenant: Uuid,
    from: Option<Uuid>,
) -> Result<()> {
    if let Some(f) = from
        && kept_content(c, tenant, f).await?
    {
        w.delete(c, m, TEMPLATE_CONTENT, f).await?;
    }
    Ok(())
}

/// The object a template takes its content from.
async fn content_from_of<C: GenericClient>(c: &C, tenant: Uuid, tid: Uuid) -> Result<Option<Uuid>> {
    Ok(c.query_opt(&format!("SELECT t.content_from FROM {TEMPLATES} t WHERE t.tenant_id=$1 AND t.id=$2"), &[&tenant, &tid])
        .await
        .map_err(db)?
        .and_then(|r| r.get(0)))
}

/// Delete the template `tid` with the content the kernel kept for it.
async fn delete_template_obj<C: GenericClient>(
    c: &C,
    m: &i3cm_core::catalog::Model,
    w: &mut CredWrite,
    tenant: Uuid,
    tid: Uuid,
) -> Result<()> {
    let from = content_from_of(c, tenant, tid).await?;
    w.delete(c, m, TEMPLATE, tid).await?;
    drop_kept(c, m, w, tenant, from).await
}

/// Delete the generator `id` with its templates, with `w`.
async fn delete_gen<C: GenericClient>(c: &C, m: &i3cm_core::catalog::Model, w: &mut CredWrite, tenant: Uuid, id: Uuid) -> Result<()> {
    for t in template_ids(c, tenant, id).await? {
        delete_template_obj(c, m, w, tenant, t).await?;
    }
    w.delete(c, m, GENERATOR, id).await?;
    Ok(())
}

/// What a run created (the clones, or the operation's answer), into the version its claim wrote
/// under the run's transaction `txn`, before the run commits. Too large an answer is kept as
/// `{"truncated": true}`.
pub(crate) async fn note_created<C: GenericClient>(c: &C, tenant: Uuid, id: Uuid, txn: i64, created: &Value) -> Result<()> {
    let mut text = created.to_string();
    if text.len() > CREATED_MAX {
        text = json!({"truncated": true}).to_string();
    }
    c.execute(
        "UPDATE t_base_generator SET \"lastRun\" = jsonb_set(\"lastRun\", '{created}', to_jsonb($4::text)) WHERE tenant_id=$1 AND object_id=$2 AND valid_from=$3 AND valid_to IS NULL AND \"lastRun\" IS NOT NULL",
        &[&tenant, &id, &txn, &text],
    )
    .await
    .map_err(db)?;
    Ok(())
}

/// A template as the routes show it: its parts, and the content as the object it is taken from
/// holds it now. The content's details only for a caller who may read that object (or for
/// content the kernel keeps for the template); else, and when that object has none, `from` alone.
async fn template_view<C: GenericClient>(store: &Store, c: &C, ctx: &Ctx, data: &Value, content_from: Option<Uuid>) -> Result<Value> {
    let mut out = data.as_object().cloned().unwrap_or_default();
    out.remove("content");
    if let Some(from) = content_from {
        let may = kept_content(c, ctx.tenant, from).await? || store.readable_on(c, ctx, from).await?;
        let row = if may {
            c.query_opt(
                "SELECT sha256, media_type, size, filename FROM content WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL",
                &[&ctx.tenant, &from],
            )
            .await
            .map_err(db)?
        } else {
            None
        };
        let content = match row {
            Some(r) => {
                json!({"from": from, "sha256": r.get::<_, String>(0), "mediaType": r.get::<_, String>(1), "size": r.get::<_, i64>(2), "filename": r.get::<_, Option<String>>(3)})
            }
            None => json!({"from": from}),
        };
        out.insert("content".into(), content);
    }
    Ok(Value::Object(out))
}

impl Store {
    async fn gen_on<C: GenericClient>(&self, c: &C, tenant: Uuid, id: Uuid) -> Result<Option<Generator>> {
        Ok(c.query_opt(&format!("SELECT {COLS} FROM {GENS} g WHERE tenant_id=$1 AND id=$2"), &[&tenant, &id])
            .await
            .map_err(db)?
            .map(|r| row_gen(&r)))
    }

    /// A generator the caller may see (change or resume); else `generator.not_found`.
    async fn visible_gen(&self, ctx: &Ctx, id: Uuid) -> Result<Generator> {
        let c = self.client().await?;
        match self.gen_on(&**c, ctx.tenant, id).await? {
            Some(g) if may_resume(ctx, &g) => Ok(g),
            _ => Err(not_found(id)),
        }
    }

    async fn changeable_gen(&self, ctx: &Ctx, id: Uuid) -> Result<Generator> {
        let g = self.visible_gen(ctx, id).await?;
        if !may_change(ctx, &g) {
            return Err(origin_error(&g));
        }
        Ok(g)
    }

    /// `POST /v1/generators`: a user generator (own routine) or, for tenant administrators, a
    /// tenant generator under a carrier the module offers for it.
    pub async fn create_generator(&self, ctx: &Ctx, b: &NewGenerator) -> Result<Value> {
        if ctx.subject.drone {
            return Err(BaseError::invalid("generator.drone", "drone accounts own no generators")
                .hint("create the generator with a person's or the tenant's account"));
        }
        let origin = match b.origin.as_deref() {
            None | Some("user") => Origin::User,
            Some("tenant") => Origin::Tenant,
            Some(o) => {
                return Err(BaseError::invalid(
                    "generator.bad_origin",
                    "origin is user or tenant (module generators come from module code)",
                )
                .with("origin", o));
            }
        };
        check_rrule(&b.rrule, origin)?;
        check_rules(&b.rules)?;
        let target = check_target(self, ctx, &b.target).await?;
        let mut gen_module: Option<String> = None;
        let (identity, owner) = match origin {
            Origin::User => {
                if b.carrier.is_some() {
                    return Err(BaseError::invalid("generator.identity", "a user generator runs as its user, not as a carrier")
                        .hint("leave out carrier, or let a tenant administrator create a tenant generator"));
                }
                (ctx.me(), Some(ctx.me()))
            }
            _ => {
                if !admin(ctx) {
                    return Err(
                        BaseError::not_found("rights.denied", "only tenant administrators create tenant generators").with("art", "grant")
                    );
                }
                let name = b.carrier.as_deref().ok_or_else(|| {
                    BaseError::invalid("generator.identity", "a tenant generator names the carrier it runs as")
                        .hint("set carrier to a carrier a module offers with forTenantGenerators")
                })?;
                let found = self.model.catalog.modules.iter().find_map(|m| {
                    m.carriers
                        .iter()
                        .find(|c| c.name == name || format!("{}:{}", m.name, c.name) == name)
                        .map(|c| (m.name.clone(), c.clone()))
                });
                let Some((module, carrier)) = found.filter(|(m, c)| c.for_tenant_generators && !ctx.inactive.contains(m.as_str())) else {
                    return Err(BaseError::invalid("generator.identity", "this carrier is not offered for tenant generators")
                        .with("carrier", name)
                        .hint("a module offers a carrier with forTenantGenerators: true"));
                };
                same_module(&target, &module)?;
                let account = self.module_carrier(ctx.tenant, &module, &carrier.name).await?;
                gen_module = Some(module);
                (account, None)
            }
        };
        let limit = tenant_limit()?;
        let mut c = self.client().await?;
        let c = c.transaction().await.map_err(db)?;
        // counting and creating under one lock per tenant: parallel creates cannot both pass
        c.execute(GEN_LOCK, &[&ctx.tenant]).await.map_err(db)?;
        if origin == Origin::User {
            let n: i64 = c
                .query_one(
                    &format!("SELECT count(*) FROM {GENS} g WHERE tenant_id=$1 AND origin='user' AND owner=$2"),
                    &[&ctx.tenant, &ctx.me()],
                )
                .await
                .map_err(db)?
                .get(0);
            if n >= MAX_PER_USER {
                return Err(BaseError::invalid("generator.too_many", "you own the largest number of generators")
                    .with("limit", MAX_PER_USER)
                    .hint("delete a generator you no longer need"));
            }
        }
        let n: i64 = c
            .query_one(&format!("SELECT count(*) FROM {GENS} g WHERE tenant_id=$1 AND origin <> 'module'"), &[&ctx.tenant])
            .await
            .map_err(db)?
            .get(0);
        if n >= limit {
            return Err(BaseError::invalid(
                "generator.tenant_limit",
                "the tenant has the largest number of generators the operator allows",
            )
            .with("limit", limit)
            .hint("delete a generator the tenant no longer needs, or ask the operator to raise the limit"));
        }
        let id = Uuid::new_v4();
        let mut w = CredWrite::new(ctx.tenant, ctx.me()).function("generator");
        let now = w.now(&*c).await?;
        let vals = new_values(origin, gen_module.as_deref(), b.name.as_deref(), identity, owner, &b.rrule, &target, &b.rules, at(now));
        w.create_object(&*c, &self.model, GENERATOR, id, vals).await?;
        c.commit().await.map_err(db)?;
        self.generator(ctx, id).await
    }

    fn gen_view(g: &Generator, ctx: &Ctx) -> Value {
        let next = Rule::parse(&g.rrule).ok().and_then(|r| r.next_after(Utc::now()));
        json!({
            "id": g.id, "origin": g.origin.as_str(), "module": g.module, "name": g.name,
            "identity": g.identity, "owner": g.owner, "rrule": g.rrule, "target": g.target, "rules": g.rules,
            "state": g.state, "failures": g.failures, "since": g.since.to_rfc3339(),
            "next": if g.state == "active" { next.map(|n| n.to_rfc3339()) } else { None },
            "mayChange": may_change(ctx, g),
        })
    }

    /// `GET /v1/generators`: the generators the caller may change or resume.
    pub async fn generators(&self, ctx: &Ctx) -> Result<Vec<Value>> {
        let c = self.client().await?;
        let rows = c
            .query(&format!("SELECT {COLS} FROM {GENS} g WHERE tenant_id=$1 ORDER BY origin, module, name, id"), &[&ctx.tenant])
            .await
            .map_err(db)?;
        Ok(rows.iter().map(row_gen).filter(|g| may_resume(ctx, g)).map(|g| Self::gen_view(&g, ctx)).collect())
    }

    /// `GET /v1/generators/{id}`: the generator with its templates, its recent runs (from its
    /// versions) and its notice.
    pub async fn generator(&self, ctx: &Ctx, id: Uuid) -> Result<Value> {
        let g = self.visible_gen(ctx, id).await?;
        let c = self.client().await?;
        let mut v = Self::gen_view(&g, ctx);
        let mut templates = vec![];
        for r in c
            .query(
                &format!(
                    "SELECT t.id, t.data, t.content_from FROM {TEMPLATES} t WHERE t.tenant_id=$1 AND t.generator=$2 ORDER BY t.ord, t.id"
                ),
                &[&ctx.tenant, &id],
            )
            .await
            .map_err(db)?
        {
            let view = template_view(self, &**c, ctx, &r.get::<_, Value>(1), r.get(2)).await?;
            templates.push(json!({"id": r.get::<_, Uuid>(0), "template": view}));
        }
        // each run is a version: the first version with a run's `lastRun` is that run (among the
        // latest versions only: the list is short, the versions are many)
        let runs: Vec<Value> = c
            .query(
                "SELECT s.r FROM (SELECT DISTINCT ON ((v.\"lastRun\"->>'due')::timestamptz) v.\"lastRun\" AS r, (v.\"lastRun\"->>'due')::timestamptz AS due \
                 FROM (SELECT x.\"lastRun\", x.valid_from FROM t_base_generator x WHERE x.tenant_id=$1 AND x.object_id=$2 AND x.\"lastRun\" IS NOT NULL ORDER BY x.valid_from DESC LIMIT $3::bigint * 4) v \
                 ORDER BY (v.\"lastRun\"->>'due')::timestamptz, v.valid_from) s ORDER BY s.due DESC LIMIT $3",
                &[&ctx.tenant, &id, &RUN_LOG],
            )
            .await
            .map_err(db)?
            .iter()
            .map(|r| {
                let run: Value = r.get(0);
                let ts = |k: &str| run.get(k).and_then(Value::as_str).and_then(|s| DateTime::parse_from_rfc3339(s).ok()).map(|d| d.with_timezone(&Utc).to_rfc3339());
                json!({"due": ts("due"), "doneAt": ts("doneAt"), "result": run.get("result").cloned().unwrap_or(Value::Null),
                       "error": from_text(run.get("error")), "created": from_text(run.get("created"))})
            })
            .collect();
        let notice = c
            .query_opt(
                &format!("SELECT g.notice FROM {GENS} g WHERE g.tenant_id=$1 AND g.id=$2 AND g.notice IS NOT NULL"),
                &[&ctx.tenant, &id],
            )
            .await
            .map_err(db)?
            .map(|r| notice_view(&r.get::<_, Value>(0)));
        v["templates"] = Value::Array(templates);
        v["runs"] = Value::Array(runs);
        v["notice"] = notice.unwrap_or(Value::Null);
        Ok(v)
    }

    /// `GET /v1/generators/{id}/preview`: the next occurrences of the rule and, for a generator
    /// that clones, the operations its next run would send (templates with the rules applied).
    /// Nothing is written; rights are checked when the run happens, as the run's account.
    pub async fn generator_preview(&self, ctx: &Ctx, id: Uuid, count: usize) -> Result<Value> {
        let g = self.visible_gen(ctx, id).await?;
        let rule = Rule::parse(&g.rrule)?;
        let mut next = vec![];
        let mut t = Utc::now().max(g.since);
        while next.len() < count.clamp(1, 20) {
            let Some(n) = rule.next_after(t) else { break };
            next.push(n);
            t = n;
        }
        let c = self.client().await?;
        // removed meanwhile: the same answer as for a generator that never existed
        let runs: i64 = c
            .query_opt(&format!("SELECT runs FROM {GENS} g WHERE tenant_id=$1 AND id=$2"), &[&ctx.tenant, &id])
            .await
            .map_err(db)?
            .ok_or_else(|| BaseError::not_found("generator.not_found", "no such generator").with("id", id.to_string()))?
            .get(0);
        // with the rights of the account the generator runs as, as the run would
        let ops = match (g.target.get("clone").and_then(Value::as_bool), next.first()) {
            (Some(true), Some(due)) => match self.ctx(ctx.tenant, g.identity).await {
                Ok(ictx) => match self.clone_ops(&**c, &ictx, &g, *due, runs + 1).await {
                    Ok(ops) => json!(ops),
                    Err(e) => json!({"error": e}),
                },
                Err(e) => json!({"error": e}),
            },
            _ => Value::Null,
        };
        Ok(
            json!({"id": id, "state": g.state, "next": next.iter().map(|d| d.to_rfc3339()).collect::<Vec<_>>(), "run": runs + 1, "ops": ops}),
        )
    }

    /// `PATCH /v1/generators/{id}` (origin decides; identity and origin never change).
    pub async fn update_generator(&self, ctx: &Ctx, id: Uuid, p: &GeneratorPatch) -> Result<Value> {
        let g = self.changeable_gen(ctx, id).await?;
        if let Some(r) = &p.rrule {
            check_rrule(r, g.origin)?;
        }
        if let Some(r) = &p.rules {
            check_rules(r)?;
        }
        let target = match &p.target {
            Some(t) => {
                let t = check_target(self, ctx, t).await?;
                if let (Origin::Tenant, Some(m)) = (g.origin, &g.module) {
                    same_module(&t, m)?;
                }
                Some(t)
            }
            None => None,
        };
        let mut changes = Map::new();
        if let Some(n) = &p.name {
            changes.insert("name".into(), Value::String(n.clone()));
        }
        if let Some(r) = &p.rrule {
            changes.insert("rrule".into(), Value::String(r.clone()));
        }
        if let Some(t) = &target {
            changes.insert("target".into(), json_text(t));
        }
        if let Some(r) = &p.rules {
            changes.insert("rules".into(), json_text(&Value::Object(r.clone())));
        }
        let mut c = self.client().await?;
        let tx = c.transaction().await.map_err(db)?;
        let mut w = CredWrite::new(ctx.tenant, ctx.me()).function("generator");
        route_lock(&*tx, &mut w, id).await?;
        if !changes.is_empty() {
            w.set(&*tx, &self.model, GENERATOR, id, changes).await.map_err(gone(id))?;
        }
        // a generator that no longer clones keeps no templates
        if target.as_ref().is_some_and(|t| t.get("clone").and_then(Value::as_bool) != Some(true)) {
            for t in template_ids(&*tx, ctx.tenant, id).await? {
                delete_template_obj(&*tx, &self.model, &mut w, ctx.tenant, t).await?;
            }
        }
        tx.commit().await.map_err(db)?;
        self.generator(ctx, id).await
    }

    /// `DELETE /v1/generators/{id}`: the generator with its templates.
    pub async fn delete_generator(&self, ctx: &Ctx, id: Uuid) -> Result<()> {
        self.changeable_gen(ctx, id).await?;
        let mut c = self.client().await?;
        let tx = c.transaction().await.map_err(db)?;
        let mut w = CredWrite::new(ctx.tenant, ctx.me()).function("generator");
        route_lock(&*tx, &mut w, id).await?;
        delete_gen(&*tx, &self.model, &mut w, ctx.tenant, id).await?;
        tx.commit().await.map_err(db)
    }

    /// `POST /v1/generators/{id}/resume`: back to `active` without changing rule, target or
    /// identity; runs due before the resume are not made up.
    pub async fn resume_generator(&self, ctx: &Ctx, id: Uuid) -> Result<Value> {
        let g = self.visible_gen(ctx, id).await?;
        if !may_resume(ctx, &g) {
            return Err(origin_error(&g));
        }
        let mut c = self.client().await?;
        let tx = c.transaction().await.map_err(db)?;
        let mut w = CredWrite::new(ctx.tenant, ctx.me()).function("generator");
        route_lock(&*tx, &mut w, id).await?;
        let now = w.now(&*tx).await?;
        w.set(
            &*tx,
            &self.model,
            GENERATOR,
            id,
            values([("state", json!("active")), ("failures", json!(0)), ("since", at(now)), ("notice", Value::Null)]),
        )
        .await
        .map_err(gone(id))?;
        tx.commit().await.map_err(db)?;
        self.generator(ctx, id).await
    }

    /// `GET /v1/generators/notices`: open notices of failed generators addressed to the caller
    /// (own user generators; tenant and module generators for tenant administrators).
    pub async fn generator_notices(&self, ctx: &Ctx) -> Result<Vec<Value>> {
        let c = self.client().await?;
        let rows = c
            .query(&format!("SELECT {COLS}, notice FROM {GENS} g WHERE g.tenant_id=$1 AND g.notice IS NOT NULL ORDER BY (g.notice->>'updatedAt')::timestamptz DESC"), &[&ctx.tenant])
            .await
            .map_err(db)?;
        let mut out = vec![];
        for r in rows {
            let g = row_gen(&r);
            let mine = match g.origin {
                Origin::User => g.owner == Some(ctx.me()),
                _ => admin(ctx),
            };
            if mine {
                let n = notice_view(&r.get::<_, Value>(13));
                out.push(json!({"generator": g.id, "name": g.name, "origin": g.origin.as_str(), "state": g.state,
                                "error": n["error"], "count": n["count"], "updatedAt": n["updatedAt"]}));
            }
        }
        Ok(out)
    }

    /// Check a template: known types and attributes, texts as strings, content taken from an
    /// object the caller may read, links to existing objects. Required attributes may be empty.
    /// Returns the parts to keep and the object the content is taken from.
    async fn check_template(&self, ctx: &Ctx, g: &Generator, data: &Value) -> Result<(Value, Option<Uuid>)> {
        let o = data.as_object().ok_or_else(|| {
            BaseError::invalid("template.bad", "a template is an object")
                .hint("{\"types\": {\"ns:Type\": {attributes}}, \"texts\": {}, \"content\": {\"from\": \"<object id>\"}, \"links\": []}")
        })?;
        for k in o.keys() {
            if !matches!(k.as_str(), "types" | "texts" | "content" | "links") {
                return Err(BaseError::invalid("template.bad", "unknown part of a template")
                    .with("part", k.clone())
                    .hint("parts: types, texts, content, links"));
            }
        }
        let types = o
            .get("types")
            .and_then(Value::as_object)
            .filter(|t| !t.is_empty())
            .ok_or_else(|| BaseError::invalid("template.bad", "a template names at least one type with its attributes"))?;
        for (t, attrs) in types {
            let def = self.model.type_def(t).ok_or_else(|| BaseError::not_found("type.unknown", "unknown type").with("type", t.clone()))?;
            if def.is_abstract {
                return Err(BaseError::invalid("type.abstract", "abstract types cannot be attached")
                    .with("type", t.clone())
                    .hint("name a concrete subtype in the template"));
            }
            if ctx.inactive.contains(i3cm_core::Model::module_of(t)) {
                return Err(BaseError::not_found("type.unknown", "unknown type").with("type", t.clone()));
            }
            let a = attrs
                .as_object()
                .ok_or_else(|| BaseError::invalid("template.bad", "the attributes of a type are an object").with("type", t.clone()))?;
            for k in a.keys() {
                // inherited attributes of supertypes count as the type's own
                if self.model.defining_type(t, k).is_none() {
                    return Err(BaseError::invalid("attribute.unknown", "unknown attribute")
                        .with("type", t.clone())
                        .with("attribute", k.clone())
                        .hint("use an attribute of the type or one of its supertypes"));
                }
            }
        }
        let mut out = o.clone();
        if let Some(texts) = o.get("texts") {
            let ok = texts.as_object().map(|m| m.values().all(Value::is_string)).unwrap_or(false);
            if !ok {
                return Err(BaseError::invalid("template.bad", "texts map a text type to its text")
                    .hint("{\"texts\": {\"ns:textType\": \"text\"}}"));
            }
            for tt in texts.as_object().into_iter().flat_map(|m| m.keys()) {
                if self.model.text_type(tt).is_none() {
                    return Err(BaseError::invalid("text.unknown_type", "unknown text type")
                        .with("textType", tt.clone())
                        .hint("use a text type the catalog defines"));
                }
            }
        }
        let mut from_obj = None;
        if let Some(content) = o.get("content") {
            let from = content.get("from").and_then(Value::as_str).ok_or_else(|| {
                BaseError::invalid("template.bad", "content names the object to take it from")
                    .hint("{\"content\": {\"from\": \"<object id>\"}}")
            })?;
            let id = Uuid::parse_str(from).map_err(|_| BaseError::invalid("object.bad_id", "not a UUID"))?;
            // readable by the caller, with content
            self.content_info(ctx, id).await?;
            // and by the account the generator runs as: its runs read it
            if g.identity != ctx.me() {
                let c = self.client().await?;
                let ictx = self.ctx(ctx.tenant, g.identity).await?;
                if !self.readable_on(&**c, &ictx, id).await? {
                    return Err(BaseError::not_found(
                        "template.source_unreadable",
                        "the account this generator runs as cannot read the object the content is taken from",
                    )
                    .with("id", id.to_string())
                    .with("identity", g.identity.to_string())
                    .hint("give the generator's account read access to that object, or take the content from another one"));
                }
            }
            out.remove("content");
            from_obj = Some(id);
        }
        if let Some(links) = o.get("links") {
            let arr = links.as_array().ok_or_else(|| BaseError::invalid("template.bad", "links is a list"))?;
            let c = self.client().await?;
            for l in arr {
                let r = l.get("reference").and_then(Value::as_str).ok_or_else(|| {
                    BaseError::invalid("template.bad", "a link names its reference")
                        .hint("{\"reference\": \"ns:Type.end\", \"to\": \"<id>\"} or with \"from\"")
                })?;
                if self.model.ref_def(r).is_none() {
                    return Err(BaseError::not_found("reference.unknown", "unknown reference").with("reference", r));
                }
                let other =
                    l.get("to").or_else(|| l.get("from")).and_then(Value::as_str).ok_or_else(|| {
                        BaseError::invalid("template.bad", "a link names the object outside the template with to or from")
                    })?;
                let oid = Uuid::parse_str(other).map_err(|_| BaseError::invalid("object.bad_id", "not a UUID"))?;
                if !self.readable_on(&**c, ctx, oid).await? {
                    return Err(BaseError::not_found("rights.denied", "not allowed or not found").with("id", other));
                }
            }
        }
        Ok((Value::Object(out), from_obj))
    }

    /// `POST /v1/generators/{id}/templates`.
    pub async fn add_template(&self, ctx: &Ctx, id: Uuid, data: &Value) -> Result<Value> {
        let g = self.changeable_gen(ctx, id).await?;
        if g.target.get("clone").and_then(Value::as_bool) != Some(true) {
            return Err(BaseError::invalid("template.no_clone", "only a generator that clones takes templates")
                .hint("set the target to {\"clone\": true, \"room\": \"<room id>\"}"));
        }
        let (data, from) = self.check_template(ctx, &g, data).await?;
        let mut c = self.client().await?;
        let c = c.transaction().await.map_err(db)?;
        let mut w = CredWrite::new(ctx.tenant, ctx.me()).function("generator");
        // the generator's lock: parallel adds count one after the other
        route_lock(&*c, &mut w, id).await?;
        match self.gen_on(&*c, ctx.tenant, id).await? {
            None => return Err(not_found(id)),
            // changed meanwhile to a target that does not clone
            Some(now) if now.target.get("clone").and_then(Value::as_bool) != Some(true) => {
                return Err(BaseError::invalid("template.no_clone", "only a generator that clones takes templates")
                    .hint("set the target to {\"clone\": true, \"room\": \"<room id>\"}"));
            }
            Some(_) => {}
        }
        let n = template_ids(&*c, ctx.tenant, id).await?.len() as i64;
        if n >= MAX_TEMPLATES {
            return Err(BaseError::invalid("generator.too_many_templates", "this generator has the largest number of templates")
                .with("limit", MAX_TEMPLATES));
        }
        let tid = Uuid::new_v4();
        let vals = values([
            ("generator", Value::String(id.to_string())),
            ("ord", json!(n)),
            ("data", json_text(&data)),
            ("contentFrom", from.map(|f| Value::String(f.to_string())).unwrap_or(Value::Null)),
        ]);
        w.create_object(&*c, &self.model, TEMPLATE, tid, vals).await?;
        let view = template_view(self, &*c, ctx, &data, from).await?;
        c.commit().await.map_err(db)?;
        Ok(json!({"id": tid, "template": view}))
    }

    /// `PUT /v1/generators/{id}/templates/{tid}`: replace a template.
    pub async fn put_template(&self, ctx: &Ctx, id: Uuid, tid: Uuid, data: &Value) -> Result<Value> {
        let g = self.changeable_gen(ctx, id).await?;
        let (data, from) = self.check_template(ctx, &g, data).await?;
        let mut c = self.client().await?;
        let c = c.transaction().await.map_err(db)?;
        let mut w = CredWrite::new(ctx.tenant, ctx.me()).function("generator");
        route_lock(&*c, &mut w, id).await?;
        if !template_ids(&*c, ctx.tenant, id).await?.contains(&tid) {
            return Err(BaseError::not_found("template.not_found", "no such template at this generator").with("template", tid.to_string()));
        }
        let before = content_from_of(&*c, ctx.tenant, tid).await?;
        let vals = values([("data", json_text(&data)), ("contentFrom", from.map(|f| Value::String(f.to_string())).unwrap_or(Value::Null))]);
        w.set(&*c, &self.model, TEMPLATE, tid, vals).await?;
        if before != from {
            drop_kept(&*c, &self.model, &mut w, ctx.tenant, before).await?;
        }
        let view = template_view(self, &*c, ctx, &data, from).await?;
        c.commit().await.map_err(db)?;
        Ok(json!({"id": tid, "template": view}))
    }

    /// `DELETE /v1/generators/{id}/templates/{tid}`.
    pub async fn delete_template(&self, ctx: &Ctx, id: Uuid, tid: Uuid) -> Result<()> {
        self.changeable_gen(ctx, id).await?;
        let mut c = self.client().await?;
        let c = c.transaction().await.map_err(db)?;
        let mut w = CredWrite::new(ctx.tenant, ctx.me()).function("generator");
        route_lock(&*c, &mut w, id).await?;
        if !template_ids(&*c, ctx.tenant, id).await?.contains(&tid) {
            return Err(BaseError::not_found("template.not_found", "no such template at this generator").with("template", tid.to_string()));
        }
        delete_template_obj(&*c, &self.model, &mut w, ctx.tenant, tid).await?;
        c.commit().await.map_err(db)
    }

    /// Generators from module code (`generator` on a connection), inside the open order: the
    /// module's own generators only, written under the order's transaction. Identity is the
    /// handle's: a carrier of the module, or the user the code runs for. Request
    /// `{"action": "create"|"update"|"remove"|"list", ...}`.
    pub async fn module_generator(&self, sess: &mut Session, ctx: &Ctx, module: &str, req: &Value) -> Result<Value> {
        let action = req.get("action").and_then(Value::as_str).unwrap_or("");
        let own = |g: &Generator| g.origin == Origin::Module && g.module.as_deref() == Some(module);
        let get_id = || -> Result<Uuid> {
            req.get("id")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
                .ok_or_else(|| BaseError::invalid("generator.bad_request", "the request names the generator by id"))
        };
        let check_op = |op: &str| -> Result<()> {
            match op.split_once(':') {
                Some((m, _)) if m == module => Ok(()),
                _ => Err(BaseError::invalid("generator.bad_target", "module code schedules operations of its own module").with("op", op)),
            }
        };
        let tenant = ctx.tenant;
        match action {
            "create" => {
                if ctx.subject.drone {
                    return Err(BaseError::invalid("generator.drone", "drone accounts own no generators"));
                }
                let rrule = req
                    .get("rrule")
                    .and_then(Value::as_str)
                    .ok_or_else(|| BaseError::invalid("generator.bad_request", "create needs rrule"))?;
                check_rrule(rrule, Origin::Module)?;
                let target = check_target(self, ctx, req.get("target").unwrap_or(&Value::Null)).await?;
                let op = target
                    .get("op")
                    .and_then(Value::as_str)
                    .ok_or_else(|| BaseError::invalid("generator.bad_target", "module code schedules operations"))?;
                check_op(op)?;
                let rules = req.get("rules").and_then(Value::as_object).cloned().unwrap_or_default();
                check_rules(&rules)?;
                let name = req.get("name").and_then(Value::as_str).map(str::to_string);
                if name.as_deref().is_some_and(|n| n.starts_with("schedule:")) {
                    return Err(schedule_owned());
                }
                // names are unique per module: decided under the lock of the tenant's generators
                sess.client().execute(GEN_LOCK, &[&tenant]).await.map_err(db)?;
                let taken = match &name {
                    Some(n) => sess
                        .client()
                        .query_opt(
                            &format!("SELECT 1 FROM {GENS} g WHERE tenant_id=$1 AND origin='module' AND module=$2 AND name=$3"),
                            &[&tenant, &module, n],
                        )
                        .await
                        .map_err(db)?
                        .is_some(),
                    None => false,
                };
                if taken {
                    return Err(BaseError::conflict("generator.exists", "this module already has a generator of this name")
                        .with("name", name.clone().unwrap_or_default())
                        .hint("update it with action update, or choose another name"));
                }
                let id = Uuid::new_v4();
                let txn = sess.kernel_lock(tenant, &[], false).await?.unwrap_or(sess.txn);
                let mut w = CredWrite::at(tenant, ctx.me(), txn);
                let now = w.now(sess.client()).await?;
                let vals = new_values(Origin::Module, Some(module), name.as_deref(), ctx.me(), None, rrule, &target, &rules, at(now));
                w.create_object(sess.client(), &self.model, GENERATOR, id, vals).await?;
                sess.kernel_wrote(&[id]);
                Ok(json!({"id": id}))
            }
            "update" => {
                let id = get_id()?;
                let g = self.gen_on(sess.client(), tenant, id).await?.filter(own).ok_or_else(|| not_found(id))?;
                if g.name.as_deref().is_some_and(|n| n.starts_with("schedule:")) {
                    return Err(schedule_owned());
                }
                let rrule = req.get("rrule").and_then(Value::as_str).map(str::to_string);
                if let Some(r) = &rrule {
                    check_rrule(r, Origin::Module)?;
                }
                let target = match req.get("target") {
                    Some(t) => {
                        let t = check_target(self, ctx, t).await?;
                        check_op(t.get("op").and_then(Value::as_str).unwrap_or(""))?;
                        Some(t)
                    }
                    None => None,
                };
                let state = match req.get("state").and_then(Value::as_str) {
                    None => None,
                    Some(s @ ("active" | "resting")) => Some(s.to_string()),
                    Some(s) => return Err(BaseError::invalid("generator.bad_request", "state is active or resting").with("state", s)),
                };
                let txn = sess.kernel_lock(tenant, &[id], false).await?.unwrap_or(sess.txn);
                let mut w = CredWrite::at(tenant, ctx.me(), txn);
                let now = w.now(sess.client()).await?;
                let mut changes = Map::new();
                if let Some(r) = rrule {
                    changes.insert("rrule".into(), Value::String(r));
                }
                if let Some(t) = &target {
                    changes.insert("target".into(), json_text(t));
                }
                match state.as_deref() {
                    // activating clears failures and the notice; a generator that was resting
                    // starts over from now
                    Some("active") => {
                        if g.state != "active" {
                            changes.insert("since".into(), at(now));
                        }
                        changes.insert("state".into(), json!("active"));
                        changes.insert("failures".into(), json!(0));
                        changes.insert("notice".into(), Value::Null);
                    }
                    Some(s) => {
                        changes.insert("state".into(), json!(s));
                    }
                    None => {}
                }
                if !changes.is_empty() {
                    w.set(sess.client(), &self.model, GENERATOR, id, changes).await.map_err(gone(id))?;
                }
                Ok(json!({"id": id}))
            }
            "remove" => {
                let id = get_id()?;
                let g = self.gen_on(sess.client(), tenant, id).await?.filter(own).ok_or_else(|| not_found(id))?;
                if g.name.as_deref().is_some_and(|n| n.starts_with("schedule:")) {
                    return Err(schedule_owned());
                }
                let mut ids = template_ids(sess.client(), tenant, id).await?;
                ids.push(id);
                let txn = sess.kernel_lock(tenant, &ids, false).await?.unwrap_or(sess.txn);
                let mut w = CredWrite::at(tenant, ctx.me(), txn);
                delete_gen(sess.client(), &self.model, &mut w, tenant, id).await?;
                Ok(json!({"id": id}))
            }
            "list" => {
                let rows = sess
                    .client()
                    .query(
                        &format!("SELECT {COLS} FROM {GENS} g WHERE tenant_id=$1 AND origin='module' AND module=$2 ORDER BY name, id"),
                        &[&tenant, &module],
                    )
                    .await
                    .map_err(db)?;
                Ok(Value::Array(rows.iter().map(row_gen).map(|g| json!({"id": g.id, "name": g.name, "identity": g.identity, "rrule": g.rrule, "target": g.target, "state": g.state, "failures": g.failures})).collect()))
            }
            _ => Err(BaseError::invalid("generator.bad_request", "action is create, update, remove or list").with("action", action)),
        }
    }

    // ---- scheduler side ------------------------------------------------------------------

    /// The `schedules` of active modules as module generators under the module's first carrier:
    /// new ones are created, removed ones deleted, changed ones overwritten; a resting state is
    /// kept. Run on every scheduler pass (cheap when nothing changed: nothing is written). A pass
    /// that finds the tenant's generators locked (a create elsewhere) leaves it to the next pass.
    pub async fn reconcile_module_generators(&self, tenant: Uuid) -> Result<()> {
        let inactive = {
            let c = self.client().await?;
            self.inactive_modules(&**c, tenant).await?
        };
        let mut want: BTreeMap<(String, String), (String, Uuid)> = BTreeMap::new();
        for m in &self.model.catalog.modules {
            if m.schedules.is_empty() || inactive.contains(&m.name) {
                continue;
            }
            let Some(carrier) = m.carriers.first() else { continue };
            let Ok(account) = self.module_carrier(tenant, &m.name, &carrier.name).await else { continue };
            for s in &m.schedules {
                want.insert((m.name.clone(), format!("schedule:{}", s.op)), (s.rrule.clone(), account));
            }
        }
        let mut c = self.client().await?;
        let have_rows = c
            .query(&format!("SELECT id, module, name, rrule, identity, target FROM {GENS} g WHERE tenant_id=$1 AND origin='module' AND name LIKE 'schedule:%'"), &[&tenant])
            .await
            .map_err(db)?;
        let declared = |module: &str, name: &str| json!({"op": format!("{module}:{}", name.trim_start_matches("schedule:")), "params": {}});
        // nothing to do (the common case): no transaction
        let mut work = have_rows.len() != want.len();
        for r in &have_rows {
            let (module, name, rrule, identity, target): (String, String, String, Uuid, Value) =
                (r.get(1), r.get(2), r.get(3), r.get(4), r.get(5));
            match want.get(&(module.clone(), name.clone())) {
                Some((w, acc)) if &rrule == w && &identity == acc && target == declared(&module, &name) => {}
                _ => work = true,
            }
        }
        if !work {
            return Ok(());
        }
        let tx = c.transaction().await.map_err(db)?;
        let got: bool = tx
            .query_one("SELECT pg_try_advisory_xact_lock(hashtextextended('generator:' || $1::uuid::text, 0))", &[&tenant])
            .await
            .map_err(db)?
            .get(0);
        if !got {
            return Ok(());
        }
        let mut w = CredWrite::new(tenant, Uuid::nil()).function("generator");
        let have = tx
            .query(&format!("SELECT id, module, name, rrule, identity, target FROM {GENS} g WHERE tenant_id=$1 AND origin='module' AND name LIKE 'schedule:%'"), &[&tenant])
            .await
            .map_err(db)?;
        let mut seen = std::collections::BTreeSet::new();
        for r in have {
            let (id, module, name, rrule, identity, target): (Uuid, String, String, String, Uuid, Value) =
                (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4), r.get(5));
            match want.get(&(module.clone(), name.clone())) {
                // a second generator of the same schedule (two passes before this lock existed)
                Some(_) if seen.contains(&(module.clone(), name.clone())) => delete_gen(&*tx, &self.model, &mut w, tenant, id).await?,
                Some((wr, acc)) => {
                    // the declared operation is restored as well, whatever changed it
                    let decl = declared(&module, &name);
                    if &rrule != wr || &identity != acc || target != decl {
                        w.set(
                            &*tx,
                            &self.model,
                            GENERATOR,
                            id,
                            values([("rrule", json!(wr)), ("identity", json!(acc.to_string())), ("target", json_text(&decl))]),
                        )
                        .await?;
                    }
                    seen.insert((module, name));
                }
                // a module that is missing (its package left out at start) or inactive keeps
                // its schedules: they are skipped until it is back
                None if !self.model.catalog.modules.iter().any(|m| m.name == module) || inactive.contains(&module) => {}
                None => delete_gen(&*tx, &self.model, &mut w, tenant, id).await?,
            }
        }
        for ((module, name), (rrule, account)) in want {
            if seen.contains(&(module.clone(), name.clone())) {
                continue;
            }
            let target = declared(&module, &name);
            // schedules ran from the first due period on; keep that (no wait for the next one)
            let vals = new_values(
                Origin::Module,
                Some(&module),
                Some(&name),
                account,
                None,
                &rrule,
                &target,
                &Map::new(),
                json!("1970-01-01T00:00:00Z"),
            );
            w.create_object(&*tx, &self.model, GENERATOR, Uuid::new_v4(), vals).await?;
        }
        tx.commit().await.map_err(db)?;
        Ok(())
    }

    /// Due runs of active generators, oldest first: (generator, due). An occurrence is due when
    /// it is the latest at or before now, not before `since`, and later than the generator's last
    /// run (missed earlier occurrences are not made up).
    pub async fn open_generator_runs(&self, limit: i64) -> Result<Vec<(Generator, DateTime<Utc>)>> {
        let c = self.client().await?;
        let have: bool = c.query_one("SELECT to_regclass('t_base_generator') IS NOT NULL", &[]).await.map_err(db)?.get(0);
        if !have {
            return Ok(vec![]);
        }
        let now = Utc::now();
        let rows = c
            .query(&format!("SELECT {COLS}, (last_run->>'due')::timestamptz FROM {GENS} g WHERE state='active'"), &[])
            .await
            .map_err(db)?;
        let mut out = vec![];
        for r in rows {
            let g = row_gen(&r);
            let last: Option<DateTime<Utc>> = r.get(13);
            let Ok(rule) = Rule::parse(&g.rrule) else { continue };
            let Some(due) = rule.last_at_or_before(now) else { continue };
            if due < g.since || last.is_some_and(|l| l >= due) {
                continue;
            }
            out.push((g, due));
        }
        out.sort_by_key(|(_, due)| *due);
        out.truncate(limit.max(0) as usize);
        Ok(out)
    }

    /// The generator of the module's declared schedule `name` (`schedule:<op>`), if it has one.
    pub async fn schedule_generator<C: GenericClient>(&self, c: &C, tenant: Uuid, module: &str, name: &str) -> Result<Option<Uuid>> {
        Ok(c.query_opt(
            &format!("SELECT id FROM {GENS} g WHERE tenant_id=$1 AND origin='module' AND module=$2 AND name=$3 ORDER BY id LIMIT 1"),
            &[&tenant, &module, &name],
        )
        .await
        .map_err(db)?
        .map(|r| r.get(0)))
    }

    /// Like [`Self::identity_active`], inside the run's own order (no gap to a deactivation).
    pub async fn identity_active_on<C: GenericClient>(&self, c: &C, tenant: Uuid, account: Uuid) -> Result<bool> {
        self.account_active(c, tenant, account).await
    }

    /// Whether the identity of a generator can still act (exists, not deleted, not deactivated).
    pub async fn identity_active(&self, tenant: Uuid, account: Uuid) -> Result<bool> {
        let c = self.client().await?;
        self.account_active(&**c, tenant, account).await
    }

    /// The current generator `id` locked for this transaction, if its occurrence `due` is still
    /// open: active, not before `since`, later than its last run.
    async fn open_on<C: GenericClient>(&self, c: &C, tenant: Uuid, id: Uuid, due: DateTime<Utc>) -> Result<Option<Open>> {
        let row = c
            .query_opt(&format!("SELECT {COLS}, runs, (last_run->>'due')::timestamptz, coalesce((notice->>'count')::bigint, 0) FROM {GENS} g WHERE tenant_id=$1 AND id=$2"), &[&tenant, &id])
            .await
            .map_err(db)?;
        Ok(row.and_then(|r| {
            let g = row_gen(&r);
            let (runs, last, notices): (i64, Option<DateTime<Utc>>, i64) = (r.get(13), r.get(14), r.get(15));
            (g.state == "active" && due >= g.since && last.is_none_or(|l| l < due)).then_some(Open { runs, notices, g })
        }))
    }

    /// Claim an open run inside the order that will execute it: a new version of the generator
    /// under the order's transaction (`lastRun`, one more run, no failures, no notice), after its
    /// lock and a look at `lastRun`, so an occurrence runs exactly once; what the run creates goes
    /// into that version when the order commits. Skipped (`None`) if another container holds the
    /// generator or the occurrence is no longer open; else the number of this run and the
    /// generator as it is now, under its lock (the run goes by it).
    pub async fn claim_generator_run(&self, sess: &mut Session, g: &Generator, due: DateTime<Utc>) -> Result<Option<(i64, Generator)>> {
        let Some(txn) = sess.kernel_lock(g.tenant, &[g.id], true).await? else {
            return Ok(None);
        };
        let Some(Open { runs, g: now_g, .. }) = self.open_on(sess.client(), g.tenant, g.id, due).await? else {
            return Ok(None);
        };
        let mut w = CredWrite::at(g.tenant, g.identity, txn);
        let now = w.now(sess.client()).await?;
        let run = runs + 1;
        w.set(
            sess.client(),
            &self.model,
            GENERATOR,
            g.id,
            values([
                ("lastRun", json!({"due": at(due), "doneAt": at(now), "result": "ok"})),
                ("runs", json!(run)),
                ("failures", json!(0)),
                ("notice", Value::Null),
            ]),
        )
        .await?;
        sess.run_of = Some(g.id);
        Ok(Some((run, now_g)))
    }

    /// Write the outcome of an occurrence that did not run: a version of the generator, under a
    /// transaction of its own, if the occurrence is still open. `change` adds what else changes
    /// (failures, state, notice) from the failures and the count of notices as they are under
    /// the lock. A generator another container holds (running it) is left to that container.
    async fn note_run(
        &self,
        g: &Generator,
        due: DateTime<Utc>,
        result: &str,
        e: &BaseError,
        change: impl Fn(i32, i64, &mut Map<String, Value>),
    ) -> Result<()> {
        let mut c = self.client().await?;
        let tx = c.transaction().await.map_err(db)?;
        let held = tx
            .query_opt("SELECT 1 FROM object WHERE tenant_id=$1 AND id=$2 FOR UPDATE SKIP LOCKED", &[&g.tenant, &g.id])
            .await
            .map_err(db)?;
        if held.is_none() {
            return Ok(());
        }
        let mut w = CredWrite::new(g.tenant, Uuid::nil()).function("generator");
        // only an occurrence still open counts: a repeat of this note, or a run another
        // container completed meanwhile, changes nothing
        let Some(open) = self.open_on(&*tx, g.tenant, g.id, due).await? else {
            return Ok(());
        };
        let now = w.now(&*tx).await?;
        let err = json!({"error_id": e.error_id, "description": e.description, "params": e.params});
        let mut changes = values([("lastRun", json!({"due": at(due), "doneAt": at(now), "result": result, "error": err.to_string()}))]);
        change(open.g.failures, open.notices, &mut changes);
        w.set(&*tx, &self.model, GENERATOR, g.id, changes).await?;
        tx.commit().await.map_err(db)?;
        Ok(())
    }

    /// A run that did not count: skipped because its module is not installed or not active
    /// (`result` `skipped`). Logged without a notice and without counting toward rest; the next
    /// occurrence tries again. (A passing conflict writes nothing: the occurrence stays open.)
    pub async fn note_generator_passed(&self, g: &Generator, due: DateTime<Utc>, result: &str, e: &BaseError) -> Result<()> {
        self.note_run(g, due, result, e, |_, _, _| {}).await
    }

    /// A failed run: logged, a notice (one per generator, updated on later failures), and rest
    /// after three failures in a row. `notify` false: rest without a notice (inactive account
    /// of a user generator).
    pub async fn note_generator_failure(
        &self,
        g: &Generator,
        due: DateTime<Utc>,
        e: &BaseError,
        notify: bool,
        rest_now: bool,
    ) -> Result<()> {
        let err = json!({"error_id": e.error_id, "description": e.description, "params": e.params}).to_string();
        self.note_run(g, due, &e.error_id, e, |failures, count, ch| {
            let failures = failures + 1;
            ch.insert("failures".into(), json!(failures));
            if rest_now || failures >= FAILURES_TO_REST {
                ch.insert("state".into(), json!("resting"));
            }
            if notify {
                ch.insert("notice".into(), json!({"error": err, "count": count + 1, "updatedAt": at(Utc::now())}));
            }
        })
        .await
    }

    /// The operations that clone the templates of a generator for run number `run`, read in
    /// the run's own order (after its claim: the templates as they are at that moment, the
    /// content as the object it is taken from holds it then).
    pub async fn clone_ops<C: GenericClient>(&self, c: &C, ctx: &Ctx, g: &Generator, due: DateTime<Utc>, run: i64) -> Result<Vec<Op>> {
        let rows = c
            .query(
                &format!("SELECT t.data, t.content_from FROM {TEMPLATES} t WHERE t.tenant_id=$1 AND t.generator=$2 ORDER BY t.ord, t.id"),
                &[&g.tenant, &g.id],
            )
            .await
            .map_err(db)?;
        if rows.is_empty() {
            return Err(BaseError::invalid("generator.no_templates", "this generator clones but has no templates")
                .hint("add one with POST /v1/generators/{id}/templates"));
        }
        let room = g.target.get("room").and_then(Value::as_str).map(str::to_string);
        let mut ops = vec![];
        for (i, r) in rows.iter().enumerate() {
            let data: Value = r.get(0);
            let from: Option<Uuid> = r.get(1);
            let local = format!("t{i}");
            let mut types: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
            for (t, attrs) in data.get("types").and_then(Value::as_object).cloned().unwrap_or_default() {
                let mut a = attrs.as_object().cloned().unwrap_or_default();
                self.apply_rules(&t, &mut a, &g.rules, due, run);
                types.insert(t, a);
            }
            ops.push(Op::Create { local: Some(local.clone()), room: room.clone(), types, same_rooms_as: None, same_whole_as: None });
            for (tt, text) in data.get("texts").and_then(Value::as_object).cloned().unwrap_or_default() {
                ops.push(Op::Text { id: local.clone(), text_type: tt, content: text.as_str().map(str::to_string) });
            }
            if let Some(f) = from {
                // the object the content is taken from was deleted
                let live = c
                    .query_opt(
                        "SELECT 1 FROM object_state WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL AND deleted_at IS NULL",
                        &[&g.tenant, &f],
                    )
                    .await
                    .map_err(db)?
                    .is_some();
                if !live {
                    return Err(BaseError::not_found("template.source_gone", "the object the template takes its content from was deleted")
                        .with("id", f.to_string())
                        .hint("replace the template with one that takes its content from another object (PUT /v1/generators/{id}/templates/{tid})"));
                }
                // the run's identity must still read it (content the kernel keeps for the
                // template is the template's own)
                if !kept_content(c, g.tenant, f).await? && !self.readable_on(c, ctx, f).await? {
                    return Err(BaseError::not_found(
                        "rights.denied",
                        "the account this generator runs as cannot read the object the template takes its content from",
                    )
                    .with("id", f.to_string())
                    .hint("give the generator's account read access to that object, or replace the template"));
                }
                let ct = c
                    .query_opt(
                        "SELECT sha256, media_type, size, filename FROM content WHERE tenant_id=$1 AND object_id=$2 AND valid_to IS NULL",
                        &[&g.tenant, &f],
                    )
                    .await
                    .map_err(db)?
                    .ok_or_else(|| {
                        BaseError::not_found("content.none", "the object the template takes its content from has no content")
                            .with("id", f.to_string())
                            .hint("give that object a content, or replace the template")
                    })?;
                ops.push(Op::SetContent {
                    id: local.clone(),
                    sha256: ct.get(0),
                    media_type: ct.get(1),
                    size: ct.get(2),
                    filename: ct.get(3),
                    staged: None,
                });
            }
            for l in data.get("links").and_then(Value::as_array).cloned().unwrap_or_default() {
                let reference = l.get("reference").and_then(Value::as_str).unwrap_or_default().to_string();
                if let Some(to) = l.get("to").and_then(Value::as_str) {
                    ops.push(Op::Link { reference, from: local.clone(), to: to.to_string(), rank: None, replace: false });
                } else if let Some(from) = l.get("from").and_then(Value::as_str) {
                    ops.push(Op::Link { reference, from: from.to_string(), to: local.clone(), rank: None, replace: false });
                }
            }
        }
        Ok(ops)
    }

    /// Rules of the generator on the attributes of type `t`: a key `attr` or `ns:Type.attr`; an
    /// ISO duration is added to the run's date (dates and date-times), any other text gets the
    /// placeholders replaced.
    fn apply_rules(&self, t: &str, attrs: &mut Map<String, Value>, rules: &Map<String, Value>, due: DateTime<Utc>, run: i64) {
        for (k, v) in rules {
            let Some(rule) = v.as_str() else { continue };
            let name = match k.rsplit_once('.') {
                Some((ty, n)) if ty == t => n,
                Some(_) => continue,
                None => k.as_str(),
            };
            let Some(def) = self.model.defining_type(t, name).and_then(|d| d.attributes.iter().find(|a| a.name == name)) else { continue };
            let value = match (&def.vt, add_iso_duration(due, rule)) {
                (ValueType::Date, Some(d)) => json!(d.format("%Y-%m-%d").to_string()),
                (ValueType::Datetime, Some(d)) => json!(d.to_rfc3339()),
                _ => json!(placeholders(rule, due, run)),
            };
            attrs.insert(name.to_string(), value);
        }
    }
}

// ---------------------------------------------------------------------- migration

/// A row of the former tables that cannot become an object: copied to `generators_unmoved` and
/// logged; it stays in its table (renamed `*_moved` later) and is not tried again.
async fn keep_unmoved<C: GenericClient>(c: &C, tenant: Uuid, kind: &str, row: &Value, why: &str) -> Result<()> {
    c.execute("INSERT INTO generators_unmoved (tenant_id, kind, reason, row) VALUES ($1,$2,$3,$4)", &[&tenant, &kind, &why, row])
        .await
        .map_err(db)?;
    tracing::warn!(tenant = %tenant, kind, id = ?row.get("id"), reason = why, "a row of the former generator tables could not become an object; kept in generators_unmoved");
    Ok(())
}

/// The former tables, renamed `<t>_moved` (or `<t>_moved_<YYYYMMDDHHMMSS>` when that name is
/// taken) once every tenant is moved.
pub(crate) const OLD_TABLES: [&str; 4] = ["generator", "generator_template", "generator_run", "generator_notice"];

/// The record that a tenant's rows of the former tables were moved (they stay in the tables).
pub(crate) fn moved_marker(tenant: Uuid) -> String {
    format!("generators-moved:{tenant}")
}

impl Store {
    /// Move the rows of the former tables `generator`, `generator_template`, `generator_run` and
    /// `generator_notice` into objects (same ids; the latest run with what it created as
    /// `lastRun`, the notice as `notice`; a template's content as the object it was taken from,
    /// or as content the kernel keeps for it when that object changed or went since), each
    /// tenant in a transaction of its own, recorded in `kern_migration`. The rows stay in their
    /// tables. A tenant without the park room of `base` yet waits for its module sync, which
    /// calls this again. When every existing tenant is moved, the former tables are renamed
    /// `*_moved` for one release, with all their rows. At every start, cheap once they are gone.
    pub(crate) async fn migrate_generators<C: GenericClient>(&self, c: &C) -> Result<()> {
        match self.migrate_generators_all(c).await {
            // another container renamed the former tables meanwhile: nothing left to do
            Err(e) if e.params.get("sqlstate").and_then(Value::as_str) == Some("42P01") => Ok(()),
            other => other,
        }
    }

    /// [`Self::migrate_generators`] after a module sync (on a connection of its own).
    pub(crate) async fn migrate_generators_now(&self) -> Result<()> {
        let c = self.client().await?;
        self.migrate_generators(&**c).await
    }

    async fn old_generator_tables<C: GenericClient>(c: &C) -> Result<bool> {
        Ok(c.query_one(
            "SELECT to_regclass('generator') IS NOT NULL AND to_regclass('generator_template') IS NOT NULL AND to_regclass('generator_run') IS NOT NULL \
             AND to_regclass('generator_notice') IS NOT NULL AND to_regclass('t_base_generator') IS NOT NULL AND to_regclass('t_base_generatortemplate') IS NOT NULL",
            &[],
        )
        .await
        .map_err(db)?
        .get(0))
    }

    /// Tenants with rows in the former tables that are not moved yet.
    const UNMOVED_TENANTS: &'static str = "SELECT t.id FROM tenant t WHERE (EXISTS (SELECT 1 FROM generator x WHERE x.tenant_id=t.id) OR EXISTS (SELECT 1 FROM generator_template x WHERE x.tenant_id=t.id)) \
         AND NOT EXISTS (SELECT 1 FROM kern_migration k WHERE k.name = 'generators-moved:' || t.id::text)";

    async fn migrate_generators_all<C: GenericClient>(&self, c: &C) -> Result<()> {
        if !Self::old_generator_tables(c).await? {
            return Ok(());
        }
        let tenants: Vec<Uuid> = c
            .query(
                &format!(
                    "{} AND EXISTS (SELECT 1 FROM module_room r WHERE r.tenant_id=t.id AND r.name='base:park') ORDER BY t.id",
                    Self::UNMOVED_TENANTS
                ),
                &[],
            )
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect();
        for tenant in tenants {
            c.batch_execute(&crate::context::begin_sql()).await.map_err(db)?;
            match self.migrate_generators_of(c, tenant).await {
                Ok(n) => {
                    c.batch_execute("COMMIT").await.map_err(db)?;
                    if let Some(n) = n {
                        tracing::info!(tenant = %tenant, moved = n, "generators and their templates became objects");
                    }
                }
                Err(e) if e.params.get("sqlstate").and_then(Value::as_str) == Some("42P01") => {
                    let _ = c.batch_execute("ROLLBACK").await;
                    return Err(e);
                }
                // one tenant's failure does not stop the others or the start; it is tried again
                // at the next start or module sync
                Err(e) => {
                    let _ = c.batch_execute("ROLLBACK").await;
                    tracing::warn!(tenant = %tenant, error = %e, "generators of the tenant could not be moved");
                }
            }
        }
        c.batch_execute(&crate::context::begin_sql()).await.map_err(db)?;
        let res = async {
            c.execute("SELECT pg_advisory_xact_lock(hashtextextended('i3cm-generators-migration', 0))", &[]).await.map_err(db)?;
            if !Self::old_generator_tables(c).await? {
                return Ok(());
            }
            let left = c.query_opt(&format!("{} LIMIT 1", Self::UNMOVED_TENANTS), &[]).await.map_err(db)?.is_some();
            if left {
                return Ok(());
            }
            // kept under another name for one release with all their rows (an operator may drop
            // them); the templates of an earlier version no longer hold their blobs then (the
            // content they were given is the object it was taken from, or kept for them)
            c.batch_execute(
                "SELECT tenant_blob_adjust(tenant_id, data->'content'->>'sha256', (data->'content'->>'size')::bigint, -1) FROM generator_template WHERE data->'content'->>'sha256' IS NOT NULL;
                 DROP TRIGGER IF EXISTS generator_template_blob_count ON generator_template",
            )
            .await
            .map_err(db)?;
            let stamp: String = c.query_one("SELECT to_char(now(), 'YYYYMMDDHH24MISS')", &[]).await.map_err(db)?.get(0);
            for t in OLD_TABLES {
                let free: bool = c.query_one(&format!("SELECT to_regclass('{t}_moved') IS NULL"), &[]).await.map_err(db)?.get(0);
                let to = if free { format!("{t}_moved") } else { format!("{t}_moved_{stamp}") };
                c.batch_execute(&format!("ALTER TABLE {t} RENAME TO {to}")).await.map_err(db)?;
                tracing::info!(table = t, renamed = %to, "a former generator table is kept under another name for one release");
            }
            Ok::<_, BaseError>(())
        }
        .await;
        match res {
            Ok(()) => c.batch_execute("COMMIT").await.map_err(db),
            Err(e) => {
                let _ = c.batch_execute("ROLLBACK").await;
                Err(e)
            }
        }
    }

    /// The tenant's rows of the former tables, inside an open transaction: how many became
    /// objects (`None` if another container moved them meanwhile).
    async fn migrate_generators_of<C: GenericClient>(&self, c: &C, tenant: Uuid) -> Result<Option<usize>> {
        // one mover at a time (a start and module syncs in several containers)
        c.execute("SELECT pg_advisory_xact_lock(hashtextextended('i3cm-generators-migration', 0))", &[]).await.map_err(db)?;
        if !Self::old_generator_tables(c).await? {
            return Ok(None);
        }
        let marker = moved_marker(tenant);
        if c.query_opt("SELECT 1 FROM kern_migration WHERE name=$1", &[&marker]).await.map_err(db)?.is_some() {
            return Ok(None);
        }
        let m = &self.model;
        let mut w = CredWrite::upgrade(tenant);
        let mut n = 0;
        let mut moved: std::collections::BTreeSet<Uuid> = Default::default();
        let gens: Vec<Value> = c
            .query("SELECT to_jsonb(x) FROM generator x WHERE x.tenant_id=$1 ORDER BY x.created_at, x.id", &[&tenant])
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect();
        for v in &gens {
            let Some(id) = v.get("id").and_then(Value::as_str).and_then(|s| Uuid::parse_str(s).ok()) else {
                keep_unmoved(c, tenant, "generator", v, "no id").await?;
                continue;
            };
            let Some(identity) = v.get("identity").and_then(Value::as_str).and_then(|s| Uuid::parse_str(s).ok()) else {
                keep_unmoved(c, tenant, "generator", v, "no identity").await?;
                continue;
            };
            if c.query_opt("SELECT 1 FROM object WHERE tenant_id=$1 AND id=$2", &[&tenant, &id]).await.map_err(db)?.is_some() {
                keep_unmoved(c, tenant, "generator", v, "an object has its id").await?;
                continue;
            }
            let text = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
            // the latest run done, with what it created, as `lastRun`; the notice as it is
            let last = c
                .query_opt(
                    "SELECT jsonb_strip_nulls(jsonb_build_object('due', to_jsonb(due), 'doneAt', to_jsonb(done_at), 'result', result, 'error', error::text, 'created', created::text)) \
                     FROM generator_run WHERE tenant_id=$1 AND generator_id=$2 AND done_at IS NOT NULL ORDER BY due DESC LIMIT 1",
                    &[&tenant, &id],
                )
                .await
                .map_err(db)?
                .map(|r| r.get::<_, Value>(0));
            let notice = c
                .query_opt("SELECT jsonb_build_object('error', error::text, 'count', count, 'updatedAt', to_jsonb(updated_at)) FROM generator_notice WHERE tenant_id=$1 AND generator_id=$2", &[&tenant, &id])
                .await
                .map_err(db)?
                .map(|r| r.get::<_, Value>(0));
            let empty = json!({});
            let vals = values([
                ("origin", Value::String(text("origin").unwrap_or_else(|| "user".into()))),
                ("module", text("module").map(Value::String).unwrap_or(Value::Null)),
                ("name", text("name").map(Value::String).unwrap_or(Value::Null)),
                ("identity", Value::String(identity.to_string())),
                ("owner", text("owner").map(Value::String).unwrap_or(Value::Null)),
                ("rrule", Value::String(text("rrule").unwrap_or_default())),
                ("target", json_text(v.get("target").unwrap_or(&Value::Null))),
                ("rules", json_text(v.get("rules").filter(|r| r.is_object()).unwrap_or(&empty))),
                ("state", Value::String(text("state").unwrap_or_else(|| "active".into()))),
                ("failures", v.get("failures").cloned().unwrap_or(json!(0))),
                ("runs", v.get("runs").cloned().unwrap_or(json!(0))),
                ("since", v.get("since").cloned().unwrap_or(Value::Null)),
                ("lastRun", last.unwrap_or(Value::Null)),
                ("notice", notice.unwrap_or(Value::Null)),
            ]);
            w.create_object(c, m, GENERATOR, id, vals).await?;
            c.execute(
                "UPDATE object SET created_at=coalesce(($3::jsonb)->>'created_at', now()::text)::timestamptz WHERE tenant_id=$1 AND id=$2",
                &[&tenant, &id, v],
            )
            .await
            .map_err(db)?;
            moved.insert(id);
            n += 1;
        }
        let templates: Vec<Value> = c
            .query("SELECT to_jsonb(x) FROM generator_template x WHERE x.tenant_id=$1 ORDER BY x.generator_id, x.ord, x.id", &[&tenant])
            .await
            .map_err(db)?
            .iter()
            .map(|r| r.get(0))
            .collect();
        for v in &templates {
            let id = v.get("id").and_then(Value::as_str).and_then(|s| Uuid::parse_str(s).ok());
            let gid = v.get("generator_id").and_then(Value::as_str).and_then(|s| Uuid::parse_str(s).ok());
            let (Some(id), Some(gid)) = (id, gid) else {
                keep_unmoved(c, tenant, "template", v, "no id").await?;
                continue;
            };
            if !moved.contains(&gid) {
                keep_unmoved(c, tenant, "template", v, "its generator was not moved").await?;
                continue;
            }
            if c.query_opt("SELECT 1 FROM object WHERE tenant_id=$1 AND id=$2", &[&tenant, &id]).await.map_err(db)?.is_some() {
                keep_unmoved(c, tenant, "template", v, "an object has its id").await?;
                continue;
            }
            let mut data = v.get("data").and_then(Value::as_object).cloned().unwrap_or_default();
            let content = data.remove("content");
            let from = match &content {
                Some(ct) => self.template_source(c, &mut w, tenant, gid, id, ct).await?,
                None => None,
            };
            let vals = values([
                ("generator", Value::String(gid.to_string())),
                ("ord", v.get("ord").cloned().unwrap_or(json!(0))),
                ("data", json_text(&Value::Object(data))),
                ("contentFrom", from.map(|f| Value::String(f.to_string())).unwrap_or(Value::Null)),
            ]);
            w.create_object(c, m, TEMPLATE, id, vals).await?;
            n += 1;
        }
        c.execute("INSERT INTO kern_migration (name) VALUES ($1)", &[&marker]).await.map_err(db)?;
        Ok(Some(n))
    }

    /// The object a moved template takes its content from: the object it was taken from, if
    /// that still holds the same content; else content the kernel keeps for the template, made
    /// from what the template was given (the blob is still the tenant's), so that no run takes
    /// other content than before. Each such case is logged.
    async fn template_source<C: GenericClient>(
        &self,
        c: &C,
        w: &mut CredWrite,
        tenant: Uuid,
        gid: Uuid,
        tid: Uuid,
        ct: &Value,
    ) -> Result<Option<Uuid>> {
        let from = ct.get("from").and_then(Value::as_str).and_then(|s| Uuid::parse_str(s).ok());
        let (Some(sha), Some(size)) = (ct.get("sha256").and_then(Value::as_str), ct.get("size").and_then(Value::as_i64)) else {
            return Ok(from);
        };
        let same = match from {
            Some(f) => c
                .query_opt(
                    "SELECT 1 FROM content k JOIN object_state s ON s.tenant_id=k.tenant_id AND s.object_id=k.object_id AND s.valid_to IS NULL AND s.deleted_at IS NULL \
                     WHERE k.tenant_id=$1 AND k.object_id=$2 AND k.valid_to IS NULL AND k.sha256=$3 AND k.size=$4",
                    &[&tenant, &f, &sha, &size],
                )
                .await
                .map_err(db)?
                .is_some(),
            None => false,
        };
        if same {
            return Ok(from);
        }
        let have_blob = c
            .query_opt("SELECT 1 FROM tenant_blob WHERE tenant_id=$1 AND sha256=$2 AND size=$3", &[&tenant, &sha, &size])
            .await
            .map_err(db)?
            .is_some();
        if !have_blob {
            tracing::warn!(tenant = %tenant, generator = %gid, template = %tid, from = ?from, "the content a template was given is gone; its runs take the content of the object it was taken from as it is then");
            return Ok(from);
        }
        let kept = Uuid::new_v4();
        w.create_object(c, &self.model, TEMPLATE_CONTENT, kept, values([("template", Value::String(tid.to_string()))])).await?;
        let txn: i64 =
            c.query_one("SELECT created_txn FROM object WHERE tenant_id=$1 AND id=$2", &[&tenant, &kept]).await.map_err(db)?.get(0);
        let media = ct.get("mediaType").and_then(Value::as_str).unwrap_or("application/octet-stream");
        let filename = ct.get("filename").and_then(Value::as_str);
        c.execute(
            "INSERT INTO content (tenant_id, object_id, sha256, media_type, size, filename, valid_from) VALUES ($1,$2,$3,$4,$5,$6,$7)",
            &[&tenant, &kept, &sha, &media, &size, &filename, &txn],
        )
        .await
        .map_err(db)?;
        tracing::warn!(tenant = %tenant, generator = %gid, template = %tid, from = ?from, kept = %kept,
            "the object a template took its content from changed or went since; the content the template was given is kept for it as an object of the kernel");
        Ok(Some(kept))
    }
}

/// A notice as the routes show it (`error` as JSON).
fn notice_view(n: &Value) -> Value {
    json!({"error": from_text(n.get("error")), "count": n.get("count").cloned().unwrap_or(json!(0)), "updatedAt": n.get("updatedAt").and_then(Value::as_str).and_then(|s| DateTime::parse_from_rfc3339(s).ok()).map(|d| d.with_timezone(&Utc).to_rfc3339())})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    #[test]
    fn rules_find_the_latest_occurrence() {
        let r = Rule::parse("FREQ=HOURLY").unwrap();
        assert_eq!(r.last_at_or_before(at("2026-11-28T10:17:00Z")), Some(at("2026-11-28T10:00:00Z")));
        let r = Rule::parse("FREQ=WEEKLY;BYDAY=MO,TH;BYHOUR=8").unwrap();
        // 2026-11-28 is a Saturday: the latest is Thursday 26th at 08:00
        assert_eq!(r.last_at_or_before(at("2026-11-28T10:00:00Z")), Some(at("2026-11-26T08:00:00Z")));
        assert_eq!(r.last_at_or_before(at("2026-11-26T07:59:00Z")), Some(at("2026-11-23T08:00:00Z")));
        let r = Rule::parse("FREQ=MONTHLY;BYMONTHDAY=1,15").unwrap();
        assert_eq!(r.last_at_or_before(at("2026-11-28T10:00:00Z")), Some(at("2026-11-15T00:00:00Z")));
        let r = Rule::parse("FREQ=DAILY;INTERVAL=2").unwrap();
        let a = r.last_at_or_before(at("2026-11-28T10:00:00Z")).unwrap();
        let b = r.last_at_or_before(a - Duration::seconds(1)).unwrap();
        assert_eq!((a - b).num_days(), 2);
    }

    #[test]
    fn the_next_occurrence() {
        let now = at("2026-11-28T10:17:30Z");
        assert_eq!(Rule::parse("FREQ=MINUTELY").unwrap().next_after(now), Some(at("2026-11-28T10:18:00Z")));
        assert_eq!(Rule::parse("FREQ=HOURLY").unwrap().next_after(now), Some(at("2026-11-28T11:00:00Z")));
        assert_eq!(Rule::parse("FREQ=WEEKLY;BYDAY=MO,TH;BYHOUR=8").unwrap().next_after(now), Some(at("2026-11-30T08:00:00Z")));
        assert_eq!(Rule::parse("FREQ=MONTHLY;BYMONTHDAY=1").unwrap().next_after(now), Some(at("2026-12-01T00:00:00Z")));
    }

    #[test]
    fn gaps_and_bad_rules() {
        assert_eq!(Rule::parse("FREQ=MINUTELY;INTERVAL=30").unwrap().min_gap_secs(Utc::now()), 1800);
        assert_eq!(Rule::parse("FREQ=HOURLY;BYMINUTE=0,30").unwrap().min_gap_secs(Utc::now()), 1800);
        assert!(Rule::parse("FREQ=WEEKLY;BYDAY=MO,TH").unwrap().min_gap_secs(Utc::now()) >= 3600);
        // sampled gaps used to report i64::MAX here and let a two-minute rule through
        assert_eq!(Rule::parse("FREQ=MONTHLY;INTERVAL=24;BYMINUTE=0,1").unwrap().min_gap_secs(Utc::now()), 60);
        assert_eq!(Rule::parse("FREQ=DAILY;BYHOUR=0,23;BYMINUTE=30").unwrap().min_gap_secs(Utc::now()), 3600);
        assert!(Rule::parse("FREQ=MONTHLY;INTERVAL=30").is_err());
        assert!(Rule::parse("FREQ=WEEKLY;INTERVAL=105").is_err());
        assert_eq!(Rule::parse("FREQ=YEARLY").unwrap_err().error_id, "generator.bad_rrule");
        assert_eq!(Rule::parse("FREQ=DAILY;COUNT=3").unwrap_err().error_id, "generator.bad_rrule");
        assert_eq!(check_rrule("FREQ=MINUTELY;INTERVAL=30", Origin::User).unwrap_err().error_id, "generator.too_frequent");
        assert!(check_rrule("FREQ=MINUTELY", Origin::Module).is_ok());
    }

    #[test]
    fn a_tenant_generator_stays_in_its_carriers_module() {
        assert!(same_module(&json!({"op": "example:tick"}), "example").is_ok());
        assert_eq!(same_module(&json!({"op": "fibu:post"}), "example").unwrap_err().error_id, "generator.bad_target");
        assert!(same_module(&json!({"clone": true}), "example").is_ok());
    }

    #[test]
    fn durations_and_placeholders() {
        let d = at("2026-01-31T08:00:00Z");
        assert_eq!(add_iso_duration(d, "P3D"), Some(at("2026-02-03T08:00:00Z")));
        assert_eq!(add_iso_duration(d, "P1M"), Some(at("2026-02-28T08:00:00Z")));
        assert_eq!(add_iso_duration(d, "PT2H"), Some(at("2026-01-31T10:00:00Z")));
        assert_eq!(add_iso_duration(d, "P"), None);
        assert_eq!(add_iso_duration(d, "Monatsabschluss"), None);
        assert_eq!(placeholders("Abschluss {month} ({run}.)", d, 4), "Abschluss 2026-01 (4.)");
    }
}
