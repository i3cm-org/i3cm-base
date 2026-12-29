//! Part links (`@partOf` references) read over all part references of the catalog in one
//! statement: a statement per part reference and object made an order's cost grow with the
//! number of part references every module brings, also where none of them is used.

use crate::context::db;
use crate::schema::ref_table;
use i3cm_core::catalog::RefDef;
use i3cm_core::{Model, Result};
use tokio_postgres::GenericClient;
use uuid::Uuid;

/// Which end of the part links the ids given are.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum By {
    /// The ids are parts (`a_id`): their wholes are read.
    Part,
    /// The ids are wholes (`b_id`): their parts are read.
    Whole,
}

/// What the other end of a link must be.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Other {
    /// Anything (a deleted object as well).
    Any,
    /// A live object (not deleted).
    Live,
    /// A live object that is not frozen.
    LiveNotFrozen,
}

/// Which links count.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Valid {
    /// Current links.
    Current,
    /// Current links and those ended at version `.0`.
    CurrentOrEndedAt(i64),
    /// Every link ever made.
    Ever,
}

/// One part link.
#[derive(Clone, Debug)]
pub(crate) struct PartLink {
    /// The part reference: an index into [`part_refs`].
    pub(crate) r: usize,
    pub(crate) part: Uuid,
    pub(crate) whole: Uuid,
    pub(crate) rank: Option<i32>,
}

/// The part references of the catalog, in catalog order.
pub(crate) fn part_refs(m: &Model) -> Vec<&RefDef> {
    m.catalog.references.iter().filter(|r| r.part_of).collect()
}

/// The statement of [`links`]: `$1` tenant, `$2` the ids, `$3` the version of
/// [`Valid::CurrentOrEndedAt`]. Rows (reference index, part, whole, rank), by reference in catalog
/// order and then in the order the links were made; none without part references.
fn links_sql(m: &Model, by: By, other: Other, valid: Valid) -> Option<String> {
    let (this, that) = match by {
        By::Part => ("a_id", "b_id"),
        By::Whole => ("b_id", "a_id"),
    };
    let join = match other {
        Other::Any => String::new(),
        Other::Live => format!(
            " JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.{that} AND s.valid_to IS NULL AND s.deleted_at IS NULL"
        ),
        Other::LiveNotFrozen => format!(
            " JOIN object_state s ON s.tenant_id=x.tenant_id AND s.object_id=x.{that} AND s.valid_to IS NULL AND s.deleted_at IS NULL AND NOT s.frozen"
        ),
    };
    let valid = match valid {
        Valid::Current => " AND x.valid_to IS NULL",
        Valid::CurrentOrEndedAt(_) => " AND (x.valid_to IS NULL OR x.valid_to=$3)",
        Valid::Ever => "",
    };
    let parts: Vec<String> = part_refs(m)
        .iter()
        .enumerate()
        .map(|(k, r)| {
            format!(
                "SELECT {k} AS k, x.a_id, x.b_id, x.rank, x.seq FROM {} x{join} WHERE x.tenant_id=$1 AND x.{this} = ANY($2){valid}",
                ref_table(r)
            )
        })
        .collect();
    if parts.is_empty() {
        return None;
    }
    Some(format!("SELECT k, a_id, b_id, rank FROM ({}) u ORDER BY k, seq", parts.join(" UNION ALL ")))
}

/// The part links at `ids` (parts or wholes, see [`By`]) over every part reference, in one
/// statement: by reference in catalog order, then in the order the links were made.
pub(crate) async fn links<C: GenericClient>(
    c: &C,
    m: &Model,
    tenant: Uuid,
    by: By,
    ids: &[Uuid],
    other: Other,
    valid: Valid,
) -> Result<Vec<PartLink>> {
    if ids.is_empty() {
        return Ok(vec![]);
    }
    let Some(sql) = links_sql(m, by, other, valid) else { return Ok(vec![]) };
    crate::read::trip();
    let rows = match valid {
        Valid::CurrentOrEndedAt(v) => c.query(&sql, &[&tenant, &ids, &v]).await,
        _ => c.query(&sql, &[&tenant, &ids]).await,
    }
    .map_err(db)?;
    Ok(rows.iter().map(|r| PartLink { r: r.get::<_, i32>(0) as usize, part: r.get(1), whole: r.get(2), rank: r.get(3) }).collect())
}

/// The live parts of `whole` (current links), one level down.
pub(crate) async fn live_parts<C: GenericClient>(c: &C, m: &Model, tenant: Uuid, whole: Uuid) -> Result<Vec<Uuid>> {
    Ok(links(c, m, tenant, By::Whole, &[whole], Other::Live, Valid::Current).await?.into_iter().map(|l| l.part).collect())
}

/// The live parts of an object over all levels, read level by level (one statement per level).
#[derive(Clone, Debug, Default)]
pub(crate) struct Tree {
    /// The object and its parts in the order a walk visits them: depth first, each once, the
    /// object first (as asking one object after the other would visit them).
    pub(crate) order: Vec<Uuid>,
    /// The live parts of each object of the tree, one level down, as [`links`] answers them.
    kids: std::collections::HashMap<Uuid, Vec<Uuid>>,
    /// For each part of the tree: the modules of the part references over which it hangs at
    /// wholes of the tree (`base` for the kernel's).
    via: std::collections::HashMap<Uuid, std::collections::BTreeSet<String>>,
}

impl Tree {
    /// An object without parts.
    pub(crate) fn single(id: Uuid) -> Tree {
        Tree { order: vec![id], kids: Default::default(), via: Default::default() }
    }

    /// The modules of the part references over which part `x` hangs at wholes of the tree.
    pub(crate) fn via(&self, x: Uuid) -> impl Iterator<Item = &str> + '_ {
        self.via.get(&x).into_iter().flatten().map(String::as_str)
    }

    /// The live parts of `x` (one level down) as they were read.
    pub(crate) fn parts(&self, x: Uuid) -> impl Iterator<Item = Uuid> + '_ {
        self.kids.get(&x).into_iter().flatten().copied()
    }
}

/// The live parts of `root` over all levels ([`Tree`]); objects in `leaves` are known to have
/// none and are not asked.
pub(crate) async fn tree<C: GenericClient>(
    c: &C,
    m: &Model,
    tenant: Uuid,
    root: Uuid,
    leaves: &std::collections::BTreeSet<Uuid>,
) -> Result<Tree> {
    let mut kids: std::collections::HashMap<Uuid, Vec<Uuid>> = Default::default();
    let mut via: std::collections::HashMap<Uuid, std::collections::BTreeSet<String>> = Default::default();
    let refs = part_refs(m);
    let mut seen: std::collections::HashSet<Uuid> = [root].into();
    let mut level = vec![root];
    while !level.is_empty() {
        let ask: Vec<Uuid> = level.iter().copied().filter(|x| !leaves.contains(x)).collect();
        let mut next = vec![];
        for l in links(c, m, tenant, By::Whole, &ask, Other::Live, Valid::Current).await? {
            kids.entry(l.whole).or_default().push(l.part);
            if let Some(r) = refs.get(l.r) {
                via.entry(l.part).or_default().insert(Model::module_of(&r.name).to_string());
            }
            if seen.insert(l.part) {
                next.push(l.part);
            }
        }
        level = next;
    }
    // the walk of one object after the other: the last part found is visited next
    let mut order = vec![];
    let mut done: std::collections::HashSet<Uuid> = Default::default();
    let mut todo = vec![root];
    while let Some(x) = todo.pop() {
        if done.insert(x) {
            order.push(x);
            if let Some(k) = kids.get(&x) {
                todo.extend(k.iter().copied());
            }
        }
    }
    Ok(Tree { order, kids, via })
}
