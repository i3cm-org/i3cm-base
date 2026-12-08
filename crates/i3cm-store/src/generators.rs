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
//! - **Templates** belong to exactly one generator and are no business data: they are kept with
//!   the generator, never as objects, so they appear in no aspect, list, search, `grep`, FUSE view
//!   or export. Required attributes may be empty until a clone is made.
//! - **Errors**: every run is logged at the generator; a failed run leaves one notice per
//!   generator (updated on later failures) for the user or the tenant administrators; three
//!   failures in a row put the generator to rest until it is resumed.

use crate::Store;
use crate::context::{Ctx, db};
use crate::order::Op;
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
        let n: u32 = p
            .trim()
            .parse()
            .map_err(|_| bad_rrule(rrule, "a BY part takes numbers"))?;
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
        let mut r = Rule {
            freq: Freq::Daily,
            interval: 1,
            byday: vec![],
            bymonthday: vec![],
            byhour: vec![],
            byminute: vec![],
        };
        let mut freq = None;
        for part in rrule
            .trim()
            .trim_start_matches("RRULE:")
            .split(';')
            .filter(|p| !p.is_empty())
        {
            let Some((k, v)) = part.split_once('=') else {
                return Err(bad_rrule(rrule, "parts are NAME=value"));
            };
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
        let by_any = !r.byday.is_empty()
            || !r.bymonthday.is_empty()
            || !r.byhour.is_empty()
            || !r.byminute.is_empty();
        match r.freq {
            Freq::Minutely if by_any => return Err(bad_rrule(rrule, "MINUTELY takes no BY parts")),
            Freq::Hourly
                if !r.byday.is_empty() || !r.bymonthday.is_empty() || !r.byhour.is_empty() =>
            {
                return Err(bad_rrule(rrule, "HOURLY takes only BYMINUTE"));
            }
            Freq::Daily | Freq::Weekly if !r.bymonthday.is_empty() => {
                return Err(bad_rrule(rrule, "BYMONTHDAY belongs to MONTHLY"));
            }
            Freq::Monthly if !r.byday.is_empty() => {
                return Err(bad_rrule(rrule, "MONTHLY takes BYMONTHDAY, not BYDAY"));
            }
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
            return Err(bad_rrule(
                rrule,
                &format!("INTERVAL is at most {max_interval} for this FREQ"),
            ));
        }
        if r.next_after(Utc::now()).is_none() {
            return Err(bad_rrule(rrule, "the rule never yields an occurrence"));
        }
        Ok(r)
    }

    fn times(&self) -> Vec<(u32, u32)> {
        let hours = if self.byhour.is_empty() {
            vec![0]
        } else {
            self.byhour.clone()
        };
        let mins = if self.byminute.is_empty() {
            vec![0]
        } else {
            self.byminute.clone()
        };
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
            Freq::Daily => {
                days.rem_euclid(self.interval) == 0
                    && (self.byday.is_empty() || self.byday.contains(&wd))
            }
            Freq::Weekly => {
                // weeks counted from Monday 1969-12-29
                let week = (days + 3).div_euclid(7);
                let days_ok = if self.byday.is_empty() {
                    wd == 0
                } else {
                    self.byday.contains(&wd)
                };
                week.rem_euclid(self.interval) == 0 && days_ok
            }
            Freq::Monthly => {
                let month = (d.year() as i64 - 1970) * 12 + d.month0() as i64;
                let md = if self.bymonthday.is_empty() {
                    vec![1]
                } else {
                    self.bymonthday.clone()
                };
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
                let mins = if self.byminute.is_empty() {
                    vec![0]
                } else {
                    self.byminute.clone()
                };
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
        for h in [
            60,
            3600,
            86400,
            8 * 86400,
            32 * 86400,
            400 * 86400,
            800 * 86400,
        ] {
            let Some(mut o) = self.last_at_or_before(t + Duration::seconds(h)) else {
                continue;
            };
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
                let mins: Vec<i64> = if self.byminute.is_empty() {
                    vec![0]
                } else {
                    self.byminute.iter().map(|m| *m as i64 * 60).collect()
                };
                closest(&mins, 3600 * self.interval)
            }
            _ => {
                let mut t: Vec<i64> = self
                    .times()
                    .iter()
                    .map(|(h, m)| *h as i64 * 3600 + *m as i64 * 60)
                    .collect();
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
        rules: r
            .get::<_, Value>(9)
            .as_object()
            .cloned()
            .unwrap_or_default(),
        state: r.get(10),
        failures: r.get(11),
        since: r.get(12),
    }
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
    BaseError::invalid(
        "generator.bad_request",
        "generators named schedule: are the module's declared schedules",
    )
    .hint("change the schedules in the module's catalog, or use another name")
}

fn not_found(id: Uuid) -> BaseError {
    BaseError::not_found("generator.not_found", "no such generator")
        .with("id", id.to_string())
        .hint("list your generators with GET /v1/generators")
}

fn origin_error(g: &Generator) -> BaseError {
    let who = match g.origin {
        Origin::Module => {
            "only its module changes it (from module code); tenant administrators may resume it"
        }
        Origin::Tenant => "only tenant administrators change it",
        Origin::User => "only the user who owns it changes it",
    };
    BaseError::invalid(
        "generator.origin",
        format!("the origin of this generator decides who may change it: {who}"),
    )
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
        BaseError::invalid("generator.bad_target", "the target is an object").hint(
            "{\"op\": \"ns:op\", \"params\": {}} or {\"clone\": true, \"room\": \"<room id>\"}",
        )
    })?;
    if let Some(op) = o.get("op").and_then(Value::as_str) {
        let (m, name) = op.split_once(':').ok_or_else(|| {
            BaseError::invalid("generator.bad_target", "an operation is named ns:op").with("op", op)
        })?;
        let def = store
            .model
            .catalog
            .modules
            .iter()
            .find(|md| md.name == m)
            .and_then(|md| md.operations.iter().find(|x| x.name == name));
        if def.is_none() || ctx.inactive.contains(m) {
            return Err(BaseError::not_found(
                "module.unknown_operation",
                "no such operation in an active module",
            )
            .with("op", op));
        }
        if def.is_some_and(|d| d.hook_only) {
            return Err(BaseError::invalid("module.hook_only", "the operation runs only as a hook of its module").with("op", op).hint("the operation runs only as a hook of its module; call the operation the module offers for this instead"));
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
            return Err(BaseError::invalid(
                "generator.bad_target",
                "params is an object",
            ));
        }
        return Ok(json!({"op": op, "params": params}));
    }
    if o.get("clone").and_then(Value::as_bool) == Some(true) {
        let room = match o.get("room") {
            None | Some(Value::Null) => None,
            Some(Value::String(r)) => {
                let id = Uuid::parse_str(r).map_err(|_| {
                    BaseError::invalid("generator.bad_target", "room is a room id")
                        .with("room", r.clone())
                })?;
                crate::read::anc_path(&**store.client().await?, ctx.tenant, id).await?;
                Some(id.to_string())
            }
            Some(_) => {
                return Err(BaseError::invalid(
                    "generator.bad_target",
                    "room is a room id",
                ));
            }
        };
        return Ok(json!({"clone": true, "room": room}));
    }
    Err(BaseError::invalid(
        "generator.bad_target",
        "the target names an operation or cloning",
    )
    .hint("{\"op\": \"ns:op\", \"params\": {}} or {\"clone\": true, \"room\": \"<room id>\"}"))
}

/// A tenant generator runs as a carrier of one module: it may only run operations of that module.
fn same_module(target: &Value, module: &str) -> Result<()> {
    match target
        .get("op")
        .and_then(Value::as_str)
        .and_then(|op| op.split_once(':'))
    {
        Some((m, _)) if m != module => Err(BaseError::invalid(
            "generator.bad_target",
            "a tenant generator runs operations of the module whose carrier it uses",
        )
        .with("op", target["op"].clone())
        .with("module", module)),
        _ => Ok(()),
    }
}

fn check_rrule(rrule: &str, origin: Origin) -> Result<()> {
    let r = Rule::parse(rrule)?;
    if origin != Origin::Module {
        let gap = r.min_gap_secs(Utc::now());
        if gap < MIN_INTERVAL_SECS {
            return Err(BaseError::invalid(
                "generator.too_frequent",
                "this generator would run more often than once per hour",
            )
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
            return Err(BaseError::invalid("generator.bad_rule", "a rule is a text: an ISO duration (P3D) or a text with {date}, {month}, {year}, {run}").with("rule", k.clone()));
        }
    }
    Ok(())
}

impl Store {
    async fn gen_on<C: GenericClient>(
        &self,
        c: &C,
        tenant: Uuid,
        id: Uuid,
    ) -> Result<Option<Generator>> {
        Ok(c.query_opt(
            &format!("SELECT {COLS} FROM generator WHERE tenant_id=$1 AND id=$2"),
            &[&tenant, &id],
        )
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
            return Err(
                BaseError::invalid("generator.drone", "drone accounts own no generators")
                    .hint("create the generator with a person's or the tenant's account"),
            );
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
                    return Err(BaseError::invalid("generator.identity", "a user generator runs as its user, not as a carrier").hint("leave out carrier, or let a tenant administrator create a tenant generator"));
                }
                (ctx.me(), Some(ctx.me()))
            }
            _ => {
                if !admin(ctx) {
                    return Err(BaseError::not_found(
                        "rights.denied",
                        "only tenant administrators create tenant generators",
                    )
                    .with("art", "grant"));
                }
                let name = b.carrier.as_deref().ok_or_else(|| {
                    BaseError::invalid(
                        "generator.identity",
                        "a tenant generator names the carrier it runs as",
                    )
                    .hint("set carrier to a carrier a module offers with forTenantGenerators")
                })?;
                let found = self.model.catalog.modules.iter().find_map(|m| {
                    m.carriers
                        .iter()
                        .find(|c| c.name == name || format!("{}:{}", m.name, c.name) == name)
                        .map(|c| (m.name.clone(), c.clone()))
                });
                let Some((module, carrier)) = found
                    .filter(|(m, c)| c.for_tenant_generators && !ctx.inactive.contains(m.as_str()))
                else {
                    return Err(BaseError::invalid(
                        "generator.identity",
                        "this carrier is not offered for tenant generators",
                    )
                    .with("carrier", name)
                    .hint("a module offers a carrier with forTenantGenerators: true"));
                };
                same_module(&target, &module)?;
                let account = self
                    .module_carrier(ctx.tenant, &module, &carrier.name)
                    .await?;
                gen_module = Some(module);
                (account, None)
            }
        };
        let limit = tenant_limit()?;
        let mut c = self.client().await?;
        let c = c.transaction().await.map_err(db)?;
        // counting and inserting under one lock per tenant: parallel creates cannot both pass
        c.execute(
            "SELECT pg_advisory_xact_lock(hashtextextended('generator:' || $1::uuid::text, 0))",
            &[&ctx.tenant],
        )
        .await
        .map_err(db)?;
        if origin == Origin::User {
            let n: i64 = c.query_one("SELECT count(*) FROM generator WHERE tenant_id=$1 AND origin='user' AND owner=$2", &[&ctx.tenant, &ctx.me()]).await.map_err(db)?.get(0);
            if n >= MAX_PER_USER {
                return Err(BaseError::invalid(
                    "generator.too_many",
                    "you own the largest number of generators",
                )
                .with("limit", MAX_PER_USER)
                .hint("delete a generator you no longer need"));
            }
        }
        let n: i64 = c
            .query_one(
                "SELECT count(*) FROM generator WHERE tenant_id=$1 AND origin <> 'module'",
                &[&ctx.tenant],
            )
            .await
            .map_err(db)?
            .get(0);
        if n >= limit {
            return Err(BaseError::invalid("generator.tenant_limit", "the tenant has the largest number of generators the operator allows").with("limit", limit).hint("delete a generator the tenant no longer needs, or ask the operator to raise the limit"));
        }
        let id = Uuid::new_v4();
        c.execute(
            "INSERT INTO generator (tenant_id, id, origin, module, name, identity, owner, rrule, target, rules, state, failures, since) VALUES ($1,$2,$3,$10,$4,$5,$6,$7,$8,$9,'active',0,now())",
            &[&ctx.tenant, &id, &origin.as_str(), &b.name, &identity, &owner, &b.rrule, &target, &Value::Object(b.rules.clone()), &gen_module],
        )
        .await
        .map_err(db)?;
        c.commit().await.map_err(db)?;
        self.generator(ctx, id).await
    }

    fn gen_view(g: &Generator, ctx: &Ctx) -> Value {
        let next = Rule::parse(&g.rrule)
            .ok()
            .and_then(|r| r.next_after(Utc::now()));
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
        let rows = c.query(&format!("SELECT {COLS} FROM generator WHERE tenant_id=$1 ORDER BY origin, module, name, id"), &[&ctx.tenant]).await.map_err(db)?;
        Ok(rows
            .iter()
            .map(row_gen)
            .filter(|g| may_resume(ctx, g))
            .map(|g| Self::gen_view(&g, ctx))
            .collect())
    }

    /// `GET /v1/generators/{id}`: the generator with its templates, its recent runs and its notice.
    pub async fn generator(&self, ctx: &Ctx, id: Uuid) -> Result<Value> {
        let g = self.visible_gen(ctx, id).await?;
        let c = self.client().await?;
        let mut v = Self::gen_view(&g, ctx);
        let templates: Vec<Value> = c
            .query("SELECT id, data FROM generator_template WHERE tenant_id=$1 AND generator_id=$2 ORDER BY ord, id", &[&ctx.tenant, &id])
            .await
            .map_err(db)?
            .iter()
            .map(|r| json!({"id": r.get::<_, Uuid>(0), "template": r.get::<_, Value>(1)}))
            .collect();
        let runs: Vec<Value> = c
            .query("SELECT due, done_at, result, error, created FROM generator_run WHERE tenant_id=$1 AND generator_id=$2 ORDER BY due DESC LIMIT $3", &[&ctx.tenant, &id, &RUN_LOG])
            .await
            .map_err(db)?
            .iter()
            .map(|r| {
                json!({"due": r.get::<_, DateTime<Utc>>(0).to_rfc3339(), "doneAt": r.get::<_, Option<DateTime<Utc>>>(1).map(|d| d.to_rfc3339()),
                       "result": r.get::<_, Option<String>>(2), "error": r.get::<_, Option<Value>>(3), "created": r.get::<_, Option<Value>>(4)})
            })
            .collect();
        let notice = c
            .query_opt("SELECT error, count, updated_at FROM generator_notice WHERE tenant_id=$1 AND generator_id=$2", &[&ctx.tenant, &id])
            .await
            .map_err(db)?
            .map(|r| json!({"error": r.get::<_, Value>(0), "count": r.get::<_, i32>(1), "updatedAt": r.get::<_, DateTime<Utc>>(2).to_rfc3339()}));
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
            .query_opt(
                "SELECT runs FROM generator WHERE tenant_id=$1 AND id=$2",
                &[&ctx.tenant, &id],
            )
            .await
            .map_err(db)?
            .ok_or_else(|| {
                BaseError::not_found("generator.not_found", "no such generator")
                    .with("id", id.to_string())
            })?
            .get(0);
        let ops = match (g.target.get("clone").and_then(Value::as_bool), next.first()) {
            (Some(true), Some(due)) => match self.clone_ops(&**c, ctx, &g, *due, runs + 1).await {
                Ok(ops) => json!(ops),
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
        let mut c = self.client().await?;
        let tx = c.transaction().await.map_err(db)?;
        tx.execute(
            "UPDATE generator SET name=coalesce($3, name), rrule=coalesce($4, rrule), target=coalesce($5, target), rules=coalesce($6, rules), updated_at=now() WHERE tenant_id=$1 AND id=$2",
            &[&ctx.tenant, &id, &p.name, &p.rrule, &target, &p.rules.clone().map(Value::Object)],
        )
        .await
        .map_err(db)?;
        // a generator that no longer clones keeps no templates
        if target
            .as_ref()
            .is_some_and(|t| t.get("clone").and_then(Value::as_bool) != Some(true))
        {
            tx.execute(
                "DELETE FROM generator_template WHERE tenant_id=$1 AND generator_id=$2",
                &[&ctx.tenant, &id],
            )
            .await
            .map_err(db)?;
        }
        tx.commit().await.map_err(db)?;
        self.generator(ctx, id).await
    }

    /// `DELETE /v1/generators/{id}`: the generator with its templates, runs and notice.
    pub async fn delete_generator(&self, ctx: &Ctx, id: Uuid) -> Result<()> {
        self.changeable_gen(ctx, id).await?;
        let mut c = self.client().await?;
        let tx = c.transaction().await.map_err(db)?;
        delete_gen_rows(&*tx, ctx.tenant, id).await?;
        tx.commit().await.map_err(db)
    }

    /// `POST /v1/generators/{id}/resume`: back to `active` without changing rule, target or
    /// identity; runs due before the resume are not made up.
    pub async fn resume_generator(&self, ctx: &Ctx, id: Uuid) -> Result<Value> {
        let g = self.visible_gen(ctx, id).await?;
        if !may_resume(ctx, &g) {
            return Err(origin_error(&g));
        }
        let c = self.client().await?;
        c.execute("UPDATE generator SET state='active', failures=0, since=now(), updated_at=now() WHERE tenant_id=$1 AND id=$2", &[&ctx.tenant, &id]).await.map_err(db)?;
        c.execute(
            "DELETE FROM generator_notice WHERE tenant_id=$1 AND generator_id=$2",
            &[&ctx.tenant, &id],
        )
        .await
        .map_err(db)?;
        self.generator(ctx, id).await
    }

    /// `GET /v1/generators/notices`: open notices of failed generators addressed to the caller
    /// (own user generators; tenant and module generators for tenant administrators).
    pub async fn generator_notices(&self, ctx: &Ctx) -> Result<Vec<Value>> {
        let c = self.client().await?;
        let rows = c
            .query(
                &format!("SELECT {}, n.error, n.count, n.updated_at FROM generator g JOIN generator_notice n ON n.tenant_id=g.tenant_id AND n.generator_id=g.id WHERE g.tenant_id=$1 ORDER BY n.updated_at DESC", COLS.split(", ").map(|c| format!("g.{c}")).collect::<Vec<_>>().join(", ")),
                &[&ctx.tenant],
            )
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
                out.push(json!({"generator": g.id, "name": g.name, "origin": g.origin.as_str(), "state": g.state,
                                "error": r.get::<_, Value>(13), "count": r.get::<_, i32>(14), "updatedAt": r.get::<_, DateTime<Utc>>(15).to_rfc3339()}));
            }
        }
        Ok(out)
    }

    /// Check a template: known types and attributes, texts as strings, content taken from an
    /// object the caller may read (same blob), links to existing objects. Required attributes
    /// may be empty.
    async fn check_template(&self, ctx: &Ctx, data: &Value) -> Result<Value> {
        let o = data.as_object().ok_or_else(|| BaseError::invalid("template.bad", "a template is an object").hint("{\"types\": {\"ns:Type\": {attributes}}, \"texts\": {}, \"content\": {\"from\": \"<object id>\"}, \"links\": []}"))?;
        for k in o.keys() {
            if !matches!(k.as_str(), "types" | "texts" | "content" | "links") {
                return Err(
                    BaseError::invalid("template.bad", "unknown part of a template")
                        .with("part", k.clone())
                        .hint("parts: types, texts, content, links"),
                );
            }
        }
        let types = o
            .get("types")
            .and_then(Value::as_object)
            .filter(|t| !t.is_empty())
            .ok_or_else(|| {
                BaseError::invalid(
                    "template.bad",
                    "a template names at least one type with its attributes",
                )
            })?;
        for (t, attrs) in types {
            let def = self.model.type_def(t).ok_or_else(|| {
                BaseError::not_found("type.unknown", "unknown type").with("type", t.clone())
            })?;
            if def.is_abstract {
                return Err(BaseError::invalid(
                    "type.abstract",
                    "abstract types cannot be attached",
                )
                .with("type", t.clone())
                .hint("name a concrete subtype in the template"));
            }
            if ctx.inactive.contains(i3cm_core::Model::module_of(t)) {
                return Err(
                    BaseError::not_found("type.unknown", "unknown type").with("type", t.clone())
                );
            }
            let a = attrs.as_object().ok_or_else(|| {
                BaseError::invalid("template.bad", "the attributes of a type are an object")
                    .with("type", t.clone())
            })?;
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
            let ok = texts
                .as_object()
                .map(|m| m.values().all(Value::is_string))
                .unwrap_or(false);
            if !ok {
                return Err(BaseError::invalid(
                    "template.bad",
                    "texts map a text type to its text",
                )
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
        if let Some(content) = o.get("content") {
            let from = content.get("from").and_then(Value::as_str).ok_or_else(|| {
                BaseError::invalid("template.bad", "content names the object to take it from")
                    .hint("{\"content\": {\"from\": \"<object id>\"}}")
            })?;
            let id = Uuid::parse_str(from)
                .map_err(|_| BaseError::invalid("object.bad_id", "not a UUID"))?;
            let info = self.content_info(ctx, id).await?;
            out.insert("content".into(), json!({"from": id, "sha256": info.sha256, "mediaType": info.media_type, "size": info.size, "filename": info.filename}));
        }
        if let Some(links) = o.get("links") {
            let arr = links
                .as_array()
                .ok_or_else(|| BaseError::invalid("template.bad", "links is a list"))?;
            let c = self.client().await?;
            for l in arr {
                let r = l.get("reference").and_then(Value::as_str).ok_or_else(|| {
                    BaseError::invalid("template.bad", "a link names its reference")
                        .hint("{\"reference\": \"ns:Type.end\", \"to\": \"<id>\"} or with \"from\"")
                })?;
                if self.model.ref_def(r).is_none() {
                    return Err(
                        BaseError::not_found("reference.unknown", "unknown reference")
                            .with("reference", r),
                    );
                }
                let other = l
                    .get("to")
                    .or_else(|| l.get("from"))
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        BaseError::invalid(
                            "template.bad",
                            "a link names the object outside the template with to or from",
                        )
                    })?;
                let oid = Uuid::parse_str(other)
                    .map_err(|_| BaseError::invalid("object.bad_id", "not a UUID"))?;
                if !self.readable_on(&**c, ctx, oid).await? {
                    return Err(
                        BaseError::not_found("rights.denied", "not allowed or not found")
                            .with("id", other),
                    );
                }
            }
        }
        Ok(Value::Object(out))
    }

    /// `POST /v1/generators/{id}/templates`.
    pub async fn add_template(&self, ctx: &Ctx, id: Uuid, data: &Value) -> Result<Value> {
        let g = self.changeable_gen(ctx, id).await?;
        if g.target.get("clone").and_then(Value::as_bool) != Some(true) {
            return Err(BaseError::invalid(
                "template.no_clone",
                "only a generator that clones takes templates",
            )
            .hint("set the target to {\"clone\": true, \"room\": \"<room id>\"}"));
        }
        let mut c = self.client().await?;
        let c = c.transaction().await.map_err(db)?;
        // the template's row counts in the blob it names (the object it was taken from holds it too)
        let data = self.check_template(ctx, data).await?;
        c.execute(
            "SELECT 1 FROM generator WHERE tenant_id=$1 AND id=$2 FOR UPDATE",
            &[&ctx.tenant, &id],
        )
        .await
        .map_err(db)?;
        let n: i64 = c
            .query_one(
                "SELECT count(*) FROM generator_template WHERE tenant_id=$1 AND generator_id=$2",
                &[&ctx.tenant, &id],
            )
            .await
            .map_err(db)?
            .get(0);
        if n >= MAX_TEMPLATES {
            return Err(BaseError::invalid(
                "generator.too_many_templates",
                "this generator has the largest number of templates",
            )
            .with("limit", MAX_TEMPLATES));
        }
        let tid = Uuid::new_v4();
        c.execute("INSERT INTO generator_template (tenant_id, generator_id, id, ord, data) VALUES ($1,$2,$3,$4,$5)", &[&ctx.tenant, &id, &tid, &(n as i32), &data]).await.map_err(db)?;
        c.commit().await.map_err(db)?;
        Ok(json!({"id": tid, "template": data}))
    }

    /// `PUT /v1/generators/{id}/templates/{tid}`: replace a template.
    pub async fn put_template(
        &self,
        ctx: &Ctx,
        id: Uuid,
        tid: Uuid,
        data: &Value,
    ) -> Result<Value> {
        self.changeable_gen(ctx, id).await?;
        let mut c = self.client().await?;
        let c = c.transaction().await.map_err(db)?;
        let data = self.check_template(ctx, data).await?;
        let n = c.execute("UPDATE generator_template SET data=$4 WHERE tenant_id=$1 AND generator_id=$2 AND id=$3", &[&ctx.tenant, &id, &tid, &data]).await.map_err(db)?;
        if n == 0 {
            return Err(BaseError::not_found(
                "template.not_found",
                "no such template at this generator",
            )
            .with("template", tid.to_string()));
        }
        c.commit().await.map_err(db)?;
        Ok(json!({"id": tid, "template": data}))
    }

    /// `DELETE /v1/generators/{id}/templates/{tid}`.
    pub async fn delete_template(&self, ctx: &Ctx, id: Uuid, tid: Uuid) -> Result<()> {
        self.changeable_gen(ctx, id).await?;
        let c = self.client().await?;
        let n = c
            .execute(
                "DELETE FROM generator_template WHERE tenant_id=$1 AND generator_id=$2 AND id=$3",
                &[&ctx.tenant, &id, &tid],
            )
            .await
            .map_err(db)?;
        if n == 0 {
            return Err(BaseError::not_found(
                "template.not_found",
                "no such template at this generator",
            )
            .with("template", tid.to_string()));
        }
        Ok(())
    }

    /// Generators from module code (`generator` on a connection), inside the open order: the
    /// module's own generators only. Identity is the handle's: a carrier of the module, or the
    /// user the code runs for. Request `{"action": "create"|"update"|"remove"|"list", ...}`.
    pub async fn module_generator<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        module: &str,
        req: &Value,
    ) -> Result<Value> {
        let action = req.get("action").and_then(Value::as_str).unwrap_or("");
        let own = |g: &Generator| g.origin == Origin::Module && g.module.as_deref() == Some(module);
        let get_id = || -> Result<Uuid> {
            req.get("id")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
                .ok_or_else(|| {
                    BaseError::invalid(
                        "generator.bad_request",
                        "the request names the generator by id",
                    )
                })
        };
        let check_op = |op: &str| -> Result<()> {
            match op.split_once(':') {
                Some((m, _)) if m == module => Ok(()),
                _ => Err(BaseError::invalid(
                    "generator.bad_target",
                    "module code schedules operations of its own module",
                )
                .with("op", op)),
            }
        };
        match action {
            "create" => {
                if ctx.subject.drone {
                    return Err(BaseError::invalid(
                        "generator.drone",
                        "drone accounts own no generators",
                    ));
                }
                let rrule = req.get("rrule").and_then(Value::as_str).ok_or_else(|| {
                    BaseError::invalid("generator.bad_request", "create needs rrule")
                })?;
                check_rrule(rrule, Origin::Module)?;
                let target =
                    check_target(self, ctx, req.get("target").unwrap_or(&Value::Null)).await?;
                let op = target.get("op").and_then(Value::as_str).ok_or_else(|| {
                    BaseError::invalid("generator.bad_target", "module code schedules operations")
                })?;
                check_op(op)?;
                let rules = req
                    .get("rules")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                check_rules(&rules)?;
                let name = req.get("name").and_then(Value::as_str).map(str::to_string);
                if name.as_deref().is_some_and(|n| n.starts_with("schedule:")) {
                    return Err(schedule_owned());
                }
                let id = Uuid::new_v4();
                let taken = match &name {
                    Some(n) => c.query_opt("SELECT 1 FROM generator WHERE tenant_id=$1 AND origin='module' AND module=$2 AND name=$3", &[&ctx.tenant, &module, n]).await.map_err(db)?.is_some(),
                    None => false,
                };
                if taken {
                    return Err(BaseError::conflict(
                        "generator.exists",
                        "this module already has a generator of this name",
                    )
                    .with("name", name.clone().unwrap_or_default())
                    .hint("update it with action update, or choose another name"));
                }
                c.execute(
                    "INSERT INTO generator (tenant_id, id, origin, module, name, identity, owner, rrule, target, rules, state, failures, since) VALUES ($1,$2,'module',$3,$4,$5,NULL,$6,$7,$8,'active',0,now())",
                    &[&ctx.tenant, &id, &module, &name, &ctx.me(), &rrule, &target, &Value::Object(rules)],
                )
                .await
                .map_err(db)?;
                Ok(json!({"id": id}))
            }
            "update" => {
                let id = get_id()?;
                let g = self
                    .gen_on(c, ctx.tenant, id)
                    .await?
                    .filter(own)
                    .ok_or_else(|| not_found(id))?;
                if g.name
                    .as_deref()
                    .is_some_and(|n| n.starts_with("schedule:"))
                {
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
                    Some(s) => {
                        return Err(BaseError::invalid(
                            "generator.bad_request",
                            "state is active or resting",
                        )
                        .with("state", s));
                    }
                };
                c.execute(
                    "UPDATE generator SET rrule=coalesce($3, rrule), target=coalesce($4, target), state=coalesce($5, state), \
                     since=CASE WHEN $5::text='active' AND state<>'active' THEN now() ELSE since END, \
                     failures=CASE WHEN $5::text='active' THEN 0 ELSE failures END, updated_at=now() WHERE tenant_id=$1 AND id=$2",
                    &[&ctx.tenant, &g.id, &rrule, &target, &state],
                )
                .await
                .map_err(db)?;
                if state.as_deref() == Some("active") {
                    c.execute(
                        "DELETE FROM generator_notice WHERE tenant_id=$1 AND generator_id=$2",
                        &[&ctx.tenant, &g.id],
                    )
                    .await
                    .map_err(db)?;
                }
                Ok(json!({"id": id}))
            }
            "remove" => {
                let id = get_id()?;
                let g = self
                    .gen_on(c, ctx.tenant, id)
                    .await?
                    .filter(own)
                    .ok_or_else(|| not_found(id))?;
                if g.name
                    .as_deref()
                    .is_some_and(|n| n.starts_with("schedule:"))
                {
                    return Err(schedule_owned());
                }
                delete_gen_rows(c, ctx.tenant, id).await?;
                Ok(json!({"id": id}))
            }
            "list" => {
                let rows = c.query(&format!("SELECT {COLS} FROM generator WHERE tenant_id=$1 AND origin='module' AND module=$2 ORDER BY name, id"), &[&ctx.tenant, &module]).await.map_err(db)?;
                Ok(Value::Array(rows.iter().map(row_gen).map(|g| json!({"id": g.id, "name": g.name, "identity": g.identity, "rrule": g.rrule, "target": g.target, "state": g.state, "failures": g.failures})).collect()))
            }
            _ => Err(BaseError::invalid(
                "generator.bad_request",
                "action is create, update, remove or list",
            )
            .with("action", action)),
        }
    }

    // ---- scheduler side ------------------------------------------------------------------

    /// The `schedules` of active modules as module generators under the module's first carrier:
    /// new ones are created, removed ones deleted, changed ones overwritten; a resting state is
    /// kept. Run on every scheduler pass (cheap when nothing changed).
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
            let Some(carrier) = m.carriers.first() else {
                continue;
            };
            let Ok(account) = self.module_carrier(tenant, &m.name, &carrier.name).await else {
                continue;
            };
            for s in &m.schedules {
                want.insert(
                    (m.name.clone(), format!("schedule:{}", s.op)),
                    (s.rrule.clone(), account),
                );
            }
        }
        let c = self.client().await?;
        let have = c
            .query("SELECT id, module, name, rrule, identity, target FROM generator WHERE tenant_id=$1 AND origin='module' AND name LIKE 'schedule:%'", &[&tenant])
            .await
            .map_err(db)?;
        let mut seen = std::collections::BTreeSet::new();
        for r in have {
            let (id, module, name, rrule, identity, target): (
                Uuid,
                String,
                String,
                String,
                Uuid,
                Value,
            ) = (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4), r.get(5));
            match want.get(&(module.clone(), name.clone())) {
                Some((w, acc)) => {
                    // the declared operation is restored as well, whatever changed it
                    let declared = json!({"op": format!("{module}:{}", name.trim_start_matches("schedule:")), "params": {}});
                    if &rrule != w || &identity != acc || target != declared {
                        c.execute("UPDATE generator SET rrule=$3, identity=$4, target=$5, updated_at=now() WHERE tenant_id=$1 AND id=$2", &[&tenant, &id, w, acc, &declared]).await.map_err(db)?;
                    }
                    seen.insert((module, name));
                }
                // a module that is missing (its package left out at start) or inactive keeps
                // its schedules: they are skipped until it is back
                None if !self.model.catalog.modules.iter().any(|m| m.name == module)
                    || inactive.contains(&module) => {}
                None => delete_gen_rows(&**c, tenant, id).await?,
            }
        }
        for ((module, name), (rrule, account)) in want {
            if seen.contains(&(module.clone(), name.clone())) {
                continue;
            }
            let op = format!("{module}:{}", name.trim_start_matches("schedule:"));
            // schedules ran from the first due period on; keep that (no wait for the next one)
            c.execute(
                "INSERT INTO generator (tenant_id, id, origin, module, name, identity, owner, rrule, target, rules, state, failures, since) \
                 VALUES ($1,$2,'module',$3,$4,$5,NULL,$6,$7,'{}'::jsonb,'active',0,'1970-01-01'::timestamptz) \
                 ON CONFLICT (tenant_id, module, name) WHERE origin = 'module' DO NOTHING",
                &[&tenant, &Uuid::new_v4(), &module, &name, &account, &rrule, &json!({"op": op, "params": {}})],
            )
            .await
            .map_err(db)?;
        }
        Ok(())
    }

    /// Create the due run of every active generator (one row per occurrence, exactly once).
    pub async fn plan_generator_runs(&self, now: DateTime<Utc>) -> Result<()> {
        let c = self.client().await?;
        let rows = c
            .query(
                &format!("SELECT {COLS} FROM generator WHERE state='active'"),
                &[],
            )
            .await
            .map_err(db)?;
        for r in rows {
            let g = row_gen(&r);
            let Ok(rule) = Rule::parse(&g.rrule) else {
                continue;
            };
            let Some(due) = rule.last_at_or_before(now) else {
                continue;
            };
            if due < g.since {
                continue;
            }
            c.execute("INSERT INTO generator_run (tenant_id, generator_id, due) VALUES ($1,$2,$3) ON CONFLICT DO NOTHING", &[&g.tenant, &g.id, &due]).await.map_err(db)?;
        }
        Ok(())
    }

    /// Open runs that are due, oldest first: (generator, due).
    pub async fn open_generator_runs(&self, limit: i64) -> Result<Vec<(Generator, DateTime<Utc>)>> {
        let c = self.client().await?;
        let rows = c
            .query(
                &format!(
                    "SELECT {}, r.due FROM generator_run r JOIN generator g ON g.tenant_id=r.tenant_id AND g.id=r.generator_id \
                     WHERE r.done_at IS NULL AND r.due <= now() AND g.state='active' AND r.due >= g.since ORDER BY r.due LIMIT $1",
                    COLS.split(", ").map(|c| format!("g.{c}")).collect::<Vec<_>>().join(", ")
                ),
                &[&limit],
            )
            .await
            .map_err(db)?;
        Ok(rows.iter().map(|r| (row_gen(r), r.get(13))).collect())
    }

    /// Like [`Self::identity_active`], inside the run's own order (no gap to a deactivation).
    pub async fn identity_active_on<C: GenericClient>(
        &self,
        c: &C,
        tenant: Uuid,
        account: Uuid,
    ) -> Result<bool> {
        self.account_active(c, tenant, account).await
    }

    /// Whether the identity of a generator can still act (exists, not deleted, not deactivated).
    pub async fn identity_active(&self, tenant: Uuid, account: Uuid) -> Result<bool> {
        let c = self.client().await?;
        self.account_active(&**c, tenant, account).await
    }

    /// Claim an open run inside the order that will execute it (skipped if another container
    /// holds it); true if claimed.
    pub async fn claim_generator_run<C: GenericClient>(
        &self,
        c: &C,
        g: &Generator,
        due: DateTime<Utc>,
        worker: &str,
    ) -> Result<Option<i64>> {
        let row = c
            .query_opt("SELECT 1 FROM generator_run r WHERE r.tenant_id=$1 AND r.generator_id=$2 AND r.due=$3 AND r.done_at IS NULL \
                 AND EXISTS (SELECT 1 FROM generator g WHERE g.tenant_id=$1 AND g.id=$2 AND g.state='active' AND r.due >= g.since) FOR UPDATE OF r SKIP LOCKED", &[&g.tenant, &g.id, &due])
            .await
            .map_err(db)?;
        if row.is_none() {
            return Ok(None);
        }
        c.execute("UPDATE generator_run SET done_at=now(), worker=$4, result='ok' WHERE tenant_id=$1 AND generator_id=$2 AND due=$3", &[&g.tenant, &g.id, &due, &worker]).await.map_err(db)?;
        let run: i64 = c.query_one("UPDATE generator SET failures=0, runs=runs+1 WHERE tenant_id=$1 AND id=$2 RETURNING runs", &[&g.tenant, &g.id]).await.map_err(db)?.get(0);
        c.execute(
            "DELETE FROM generator_notice WHERE tenant_id=$1 AND generator_id=$2",
            &[&g.tenant, &g.id],
        )
        .await
        .map_err(db)?;
        Ok(Some(run))
    }

    /// Note what a successful run created (after its commit) and trim the log.
    pub async fn note_generator_success(
        &self,
        g: &Generator,
        due: DateTime<Utc>,
        created: Value,
    ) -> Result<()> {
        let c = self.client().await?;
        c.execute(
            "UPDATE generator_run SET created=$4 WHERE tenant_id=$1 AND generator_id=$2 AND due=$3",
            &[&g.tenant, &g.id, &due, &created],
        )
        .await
        .map_err(db)?;
        trim_log(&**c, g).await
    }

    /// A run that did not count: met a passing conflict (a lock, a newer version, a busy
    /// tenant; `result` `conflict`) or was skipped because its module is not installed or not
    /// active (`skipped`). Logged without a notice and without counting toward rest; the next
    /// occurrence tries again.
    pub async fn note_generator_passed(
        &self,
        g: &Generator,
        due: DateTime<Utc>,
        worker: &str,
        result: &str,
        e: &BaseError,
    ) -> Result<()> {
        let c = self.client().await?;
        let err = json!({"error_id": e.error_id, "description": e.description, "params": e.params});
        c.execute(
            "UPDATE generator_run SET done_at=now(), worker=$4, result=$5, error=$6 WHERE tenant_id=$1 AND generator_id=$2 AND due=$3 AND done_at IS NULL",
            &[&g.tenant, &g.id, &due, &worker, &result, &err],
        )
        .await
        .map_err(db)?;
        let _ = trim_log(&**c, g).await;
        Ok(())
    }

    /// A failed run: logged, a notice (one per generator, updated on later failures), and rest
    /// after three failures in a row. `notify` false: rest without a notice (inactive account
    /// of a user generator).
    pub async fn note_generator_failure(
        &self,
        g: &Generator,
        due: DateTime<Utc>,
        worker: &str,
        e: &BaseError,
        notify: bool,
        rest_now: bool,
    ) -> Result<()> {
        let mut c = self.client().await?;
        let tx = c.transaction().await.map_err(db)?;
        let err = json!({"error_id": e.error_id, "description": e.description, "params": e.params});
        // only an occurrence still open counts: a repeat of this note, or a run another
        // container completed meanwhile, changes nothing
        let open = tx
            .execute(
                "UPDATE generator_run SET done_at=now(), worker=$4, result=$5, error=$6 WHERE tenant_id=$1 AND generator_id=$2 AND due=$3 AND done_at IS NULL",
                &[&g.tenant, &g.id, &due, &worker, &e.error_id, &err],
            )
            .await
            .map_err(db)?;
        if open == 0 {
            return Ok(());
        }
        let failures: i32 = tx.query_one("UPDATE generator SET failures=failures+1 WHERE tenant_id=$1 AND id=$2 RETURNING failures", &[&g.tenant, &g.id]).await.map_err(db)?.get(0);
        if rest_now || failures >= FAILURES_TO_REST {
            tx.execute("UPDATE generator SET state='resting', updated_at=now() WHERE tenant_id=$1 AND id=$2", &[&g.tenant, &g.id]).await.map_err(db)?;
        }
        if notify {
            tx.execute(
                "INSERT INTO generator_notice (tenant_id, generator_id, error, count, updated_at) VALUES ($1,$2,$3,1,now()) \
                 ON CONFLICT (tenant_id, generator_id) DO UPDATE SET error=excluded.error, count=generator_notice.count+1, updated_at=now()",
                &[&g.tenant, &g.id, &err],
            )
            .await
            .map_err(db)?;
        }
        tx.commit().await.map_err(db)?;
        let _ = trim_log(&**c, g).await;
        Ok(())
    }

    /// The operations that clone the templates of a generator for run number `run`, read in
    /// the run's own order (after its claim: the templates as they are at that moment).
    pub async fn clone_ops<C: GenericClient>(
        &self,
        c: &C,
        ctx: &Ctx,
        g: &Generator,
        due: DateTime<Utc>,
        run: i64,
    ) -> Result<Vec<Op>> {
        let rows = c.query("SELECT data FROM generator_template WHERE tenant_id=$1 AND generator_id=$2 ORDER BY ord, id", &[&g.tenant, &g.id]).await.map_err(db)?;
        if rows.is_empty() {
            return Err(BaseError::invalid(
                "generator.no_templates",
                "this generator clones but has no templates",
            )
            .hint("add one with POST /v1/generators/{id}/templates"));
        }
        let room = g
            .target
            .get("room")
            .and_then(Value::as_str)
            .map(str::to_string);
        let mut ops = vec![];
        for (i, r) in rows.iter().enumerate() {
            let data: Value = r.get(0);
            let local = format!("t{i}");
            let mut types: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
            for (t, attrs) in data
                .get("types")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default()
            {
                let mut a = attrs.as_object().cloned().unwrap_or_default();
                self.apply_rules(&t, &mut a, &g.rules, due, run);
                types.insert(t, a);
            }
            ops.push(Op::Create {
                local: Some(local.clone()),
                room: room.clone(),
                types,
                same_rooms_as: None,
                same_whole_as: None,
            });
            for (tt, text) in data
                .get("texts")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default()
            {
                ops.push(Op::Text {
                    id: local.clone(),
                    text_type: tt,
                    content: text.as_str().map(str::to_string),
                });
            }
            if let Some(ct) = data.get("content") {
                // the run's identity must still read the object the content was taken from
                let from = ct
                    .get("from")
                    .and_then(Value::as_str)
                    .and_then(|f| Uuid::parse_str(f).ok());
                let readable = match from {
                    Some(f) => self.readable_on(c, ctx, f).await?,
                    None => false,
                };
                if !readable {
                    return Err(BaseError::not_found("rights.denied", "the account this generator runs as cannot read the object the template takes its content from")
                        .with("id", from.map(|f| f.to_string()).unwrap_or_default())
                        .hint("give the generator's account read access to that object, or replace the template"));
                }
                ops.push(Op::SetContent {
                    id: local.clone(),
                    sha256: ct
                        .get("sha256")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    media_type: ct
                        .get("mediaType")
                        .and_then(Value::as_str)
                        .unwrap_or("application/octet-stream")
                        .to_string(),
                    size: ct.get("size").and_then(Value::as_i64).unwrap_or(0),
                    filename: ct
                        .get("filename")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    staged: None,
                });
            }
            for l in data
                .get("links")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
            {
                let reference = l
                    .get("reference")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                if let Some(to) = l.get("to").and_then(Value::as_str) {
                    ops.push(Op::Link {
                        reference,
                        from: local.clone(),
                        to: to.to_string(),
                        rank: None,
                    });
                } else if let Some(from) = l.get("from").and_then(Value::as_str) {
                    ops.push(Op::Link {
                        reference,
                        from: from.to_string(),
                        to: local.clone(),
                        rank: None,
                    });
                }
            }
        }
        Ok(ops)
    }

    /// Rules of the generator on the attributes of type `t`: a key `attr` or `ns:Type.attr`; an
    /// ISO duration is added to the run's date (dates and date-times), any other text gets the
    /// placeholders replaced.
    fn apply_rules(
        &self,
        t: &str,
        attrs: &mut Map<String, Value>,
        rules: &Map<String, Value>,
        due: DateTime<Utc>,
        run: i64,
    ) {
        for (k, v) in rules {
            let Some(rule) = v.as_str() else { continue };
            let name = match k.rsplit_once('.') {
                Some((ty, n)) if ty == t => n,
                Some(_) => continue,
                None => k.as_str(),
            };
            let Some(def) = self
                .model
                .defining_type(t, name)
                .and_then(|d| d.attributes.iter().find(|a| a.name == name))
            else {
                continue;
            };
            let value = match (&def.vt, add_iso_duration(due, rule)) {
                (ValueType::Date, Some(d)) => json!(d.format("%Y-%m-%d").to_string()),
                (ValueType::Datetime, Some(d)) => json!(d.to_rfc3339()),
                _ => json!(placeholders(rule, due, run)),
            };
            attrs.insert(name.to_string(), value);
        }
    }
}

async fn delete_gen_rows<C: GenericClient>(c: &C, tenant: Uuid, id: Uuid) -> Result<()> {
    for t in ["generator_template", "generator_run", "generator_notice"] {
        c.execute(
            &format!("DELETE FROM {t} WHERE tenant_id=$1 AND generator_id=$2"),
            &[&tenant, &id],
        )
        .await
        .map_err(db)?;
    }
    c.execute(
        "DELETE FROM generator WHERE tenant_id=$1 AND id=$2",
        &[&tenant, &id],
    )
    .await
    .map_err(db)?;
    Ok(())
}

async fn trim_log<C: GenericClient>(c: &C, g: &Generator) -> Result<()> {
    c.execute(
        "DELETE FROM generator_run WHERE tenant_id=$1 AND generator_id=$2 AND done_at IS NOT NULL AND due < (SELECT due FROM generator_run WHERE tenant_id=$1 AND generator_id=$2 ORDER BY due DESC OFFSET $3 LIMIT 1)",
        &[&g.tenant, &g.id, &(RUN_LOG - 1)],
    )
    .await
    .map_err(db)?;
    Ok(())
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
        assert_eq!(
            r.last_at_or_before(at("2026-11-28T10:17:00Z")),
            Some(at("2026-11-28T10:00:00Z"))
        );
        let r = Rule::parse("FREQ=WEEKLY;BYDAY=MO,TH;BYHOUR=8").unwrap();
        // 2026-11-28 is a Saturday: the latest is Thursday 26th at 08:00
        assert_eq!(
            r.last_at_or_before(at("2026-11-28T10:00:00Z")),
            Some(at("2026-11-26T08:00:00Z"))
        );
        assert_eq!(
            r.last_at_or_before(at("2026-11-26T07:59:00Z")),
            Some(at("2026-11-23T08:00:00Z"))
        );
        let r = Rule::parse("FREQ=MONTHLY;BYMONTHDAY=1,15").unwrap();
        assert_eq!(
            r.last_at_or_before(at("2026-11-28T10:00:00Z")),
            Some(at("2026-11-15T00:00:00Z"))
        );
        let r = Rule::parse("FREQ=DAILY;INTERVAL=2").unwrap();
        let a = r.last_at_or_before(at("2026-11-28T10:00:00Z")).unwrap();
        let b = r.last_at_or_before(a - Duration::seconds(1)).unwrap();
        assert_eq!((a - b).num_days(), 2);
    }

    #[test]
    fn the_next_occurrence() {
        let now = at("2026-11-28T10:17:30Z");
        assert_eq!(
            Rule::parse("FREQ=MINUTELY").unwrap().next_after(now),
            Some(at("2026-11-28T10:18:00Z"))
        );
        assert_eq!(
            Rule::parse("FREQ=HOURLY").unwrap().next_after(now),
            Some(at("2026-11-28T11:00:00Z"))
        );
        assert_eq!(
            Rule::parse("FREQ=WEEKLY;BYDAY=MO,TH;BYHOUR=8")
                .unwrap()
                .next_after(now),
            Some(at("2026-11-30T08:00:00Z"))
        );
        assert_eq!(
            Rule::parse("FREQ=MONTHLY;BYMONTHDAY=1")
                .unwrap()
                .next_after(now),
            Some(at("2026-12-01T00:00:00Z"))
        );
    }

    #[test]
    fn gaps_and_bad_rules() {
        assert_eq!(
            Rule::parse("FREQ=MINUTELY;INTERVAL=30")
                .unwrap()
                .min_gap_secs(Utc::now()),
            1800
        );
        assert_eq!(
            Rule::parse("FREQ=HOURLY;BYMINUTE=0,30")
                .unwrap()
                .min_gap_secs(Utc::now()),
            1800
        );
        assert!(
            Rule::parse("FREQ=WEEKLY;BYDAY=MO,TH")
                .unwrap()
                .min_gap_secs(Utc::now())
                >= 3600
        );
        // sampled gaps used to report i64::MAX here and let a two-minute rule through
        assert_eq!(
            Rule::parse("FREQ=MONTHLY;INTERVAL=24;BYMINUTE=0,1")
                .unwrap()
                .min_gap_secs(Utc::now()),
            60
        );
        assert_eq!(
            Rule::parse("FREQ=DAILY;BYHOUR=0,23;BYMINUTE=30")
                .unwrap()
                .min_gap_secs(Utc::now()),
            3600
        );
        assert!(Rule::parse("FREQ=MONTHLY;INTERVAL=30").is_err());
        assert!(Rule::parse("FREQ=WEEKLY;INTERVAL=105").is_err());
        assert_eq!(
            Rule::parse("FREQ=YEARLY").unwrap_err().error_id,
            "generator.bad_rrule"
        );
        assert_eq!(
            Rule::parse("FREQ=DAILY;COUNT=3").unwrap_err().error_id,
            "generator.bad_rrule"
        );
        assert_eq!(
            check_rrule("FREQ=MINUTELY;INTERVAL=30", Origin::User)
                .unwrap_err()
                .error_id,
            "generator.too_frequent"
        );
        assert!(check_rrule("FREQ=MINUTELY", Origin::Module).is_ok());
    }

    #[test]
    fn a_tenant_generator_stays_in_its_carriers_module() {
        assert!(same_module(&json!({"op": "example:tick"}), "example").is_ok());
        assert_eq!(
            same_module(&json!({"op": "fibu:post"}), "example")
                .unwrap_err()
                .error_id,
            "generator.bad_target"
        );
        assert!(same_module(&json!({"clone": true}), "example").is_ok());
    }

    #[test]
    fn durations_and_placeholders() {
        let d = at("2026-01-31T08:00:00Z");
        assert_eq!(add_iso_duration(d, "P3D"), Some(at("2026-02-03T08:00:00Z")));
        assert_eq!(add_iso_duration(d, "P1M"), Some(at("2026-02-28T08:00:00Z")));
        assert_eq!(
            add_iso_duration(d, "PT2H"),
            Some(at("2026-01-31T10:00:00Z"))
        );
        assert_eq!(add_iso_duration(d, "P"), None);
        assert_eq!(add_iso_duration(d, "Monatsabschluss"), None);
        assert_eq!(
            placeholders("Abschluss {month} ({run}.)", d, 4),
            "Abschluss 2026-01 (4.)"
        );
    }
}
