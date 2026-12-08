//! Versioned objects and conflicts as results (optimistic concurrency), for module code
//! (`wasm32-wasip2`, no I/O here) and for clients (`i3cm-client`).
//!
//! A write against the version that was read either succeeds or meets a newer version. The
//! newer version is not an exception: [`Saved`] is a result the caller must look at
//! (`#[must_use]`), with the current state to decide on.
//!
//! ```
//! use i3cm_sdk::{Saved, Versioned, retry};
//! use serde_json::json;
//! let read = Versioned::from_json(json!({"_id": "a", "_version": 3, "n": 1})).unwrap();
//! let r: Saved<Versioned> = Saved::Saved(Versioned { version: 4, ..read.clone() });
//! assert_eq!(r.throw_on_conflict().unwrap().version, 4);
//! // reread and reapply on a conflict, at most three times
//! let mut tries = 0;
//! let saved = retry(3, || { tries += 1; Ok::<_, ()>(if tries < 2 { Saved::conflict_of("a", 3, 5, None) } else { Saved::Saved(7) }) });
//! assert_eq!(saved.unwrap(), 7);
//! ```
use serde_json::Value;
use std::fmt;

/// An object as read, with the version a later write is checked against.
#[derive(Debug, Clone, PartialEq)]
pub struct Versioned<T = Value> {
    pub id: String,
    pub version: i64,
    pub value: T,
}

impl Versioned<Value> {
    /// From the JSON of an object (`GET /v1/objects/{id}`, `get` of module code): `_id` (or `id`)
    /// and `_version`. `None` if either is missing.
    pub fn from_json(v: Value) -> Option<Self> {
        let id = v.get("_id").or_else(|| v.get("id"))?.as_str()?.to_string();
        let version = v.get("_version")?.as_i64()?;
        Some(Versioned {
            id,
            version,
            value: v,
        })
    }
}

/// One changed object of a conflict: the version the write expected, the current one, and the
/// current state (`None` when it was not given).
#[derive(Debug, Clone, PartialEq)]
pub struct Changed {
    pub id: String,
    pub expected: i64,
    pub current: i64,
    pub object: Option<Value>,
}

/// Every object of a write that was changed since it was read (`version.changed`).
#[derive(Debug, Clone, PartialEq)]
pub struct Conflict {
    pub objects: Vec<Changed>,
}

impl Conflict {
    /// The current state of an object of the conflict, versioned, to decide on and write again.
    pub fn current(&self, id: &str) -> Option<Versioned> {
        let c = self.objects.iter().find(|c| c.id == id)?;
        Some(Versioned {
            id: c.id.clone(),
            version: c.current,
            value: c.object.clone()?,
        })
    }
}

/// The result of a write against a version: written, or a conflict (nothing was written).
#[must_use = "a write against a version may meet a conflict; look at it (throw_on_conflict, retry, match)"]
#[derive(Debug, Clone, PartialEq)]
pub enum Saved<T> {
    Saved(T),
    Conflict(Conflict),
}

/// A conflict turned into an error ([`Saved::throw_on_conflict`], [`retry`]).
#[derive(Debug, Clone, PartialEq)]
pub struct ConflictError(pub Conflict);

impl fmt::Display for ConflictError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ids: Vec<&str> = self.0.objects.iter().map(|c| c.id.as_str()).collect();
        write!(f, "version.changed: changed since read: {}", ids.join(", "))
    }
}
impl std::error::Error for ConflictError {}

impl<T> Saved<T> {
    /// The written value, or the conflict as an error.
    pub fn throw_on_conflict(self) -> Result<T, ConflictError> {
        match self {
            Saved::Saved(t) => Ok(t),
            Saved::Conflict(c) => Err(ConflictError(c)),
        }
    }
    pub fn is_conflict(&self) -> bool {
        matches!(self, Saved::Conflict(_))
    }
    /// A conflict over one object (tests, adapters).
    pub fn conflict_of(id: &str, expected: i64, current: i64, object: Option<Value>) -> Self {
        Saved::Conflict(Conflict {
            objects: vec![Changed {
                id: id.into(),
                expected,
                current,
                object,
            }],
        })
    }
}

/// The conflict in an error body (`{"error_id": "version.changed", "params": {"objects": …}}`),
/// as JSON text (module code: the error string of `order`) or value; `None` for any other error.
pub fn conflict_of_error(error: &Value) -> Option<Conflict> {
    if error.get("error_id")?.as_str()? != "version.changed" {
        return None;
    }
    let params = error.get("params")?;
    let num = |v: Option<&Value>| {
        v.and_then(|x| {
            x.as_i64()
                .or_else(|| x.as_str().and_then(|s| s.parse().ok()))
        })
    };
    let objects: Vec<Changed> = match params.get("objects").and_then(Value::as_array) {
        Some(list) => list
            .iter()
            .filter_map(|o| {
                Some(Changed {
                    id: o.get("id")?.as_str()?.to_string(),
                    expected: num(o.get("expected"))?,
                    current: num(o.get("current"))?,
                    object: o.get("object").filter(|v| !v.is_null()).cloned(),
                })
            })
            .collect(),
        None => vec![Changed {
            id: params.get("id")?.as_str()?.to_string(),
            expected: num(params.get("expected"))?,
            current: num(params.get("current"))?,
            object: None,
        }],
    };
    Some(Conflict { objects })
}

/// Like [`conflict_of_error`] for the error string module code gets from `order`.
pub fn conflict_of_error_text(error: &str) -> Option<Conflict> {
    conflict_of_error(&serde_json::from_str(error).ok()?)
}

/// Run `attempt` until it writes; on a conflict run it again (it rereads), at most `times`
/// attempts. Errors of `attempt` end at once; the last conflict comes back as [`RetryError::Conflict`].
pub fn retry<T, E>(
    times: usize,
    mut attempt: impl FnMut() -> Result<Saved<T>, E>,
) -> Result<T, RetryError<E>> {
    let mut last = None;
    for _ in 0..times.max(1) {
        match attempt().map_err(RetryError::Failed)? {
            Saved::Saved(t) => return Ok(t),
            Saved::Conflict(c) => last = Some(c),
        }
    }
    Err(RetryError::Conflict(ConflictError(
        last.expect("at least one attempt"),
    )))
}

/// Why [`retry`] gave up.
#[derive(Debug)]
pub enum RetryError<E> {
    Conflict(ConflictError),
    Failed(E),
}

impl<E: fmt::Display> fmt::Display for RetryError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RetryError::Conflict(c) => write!(f, "{c} (after retries)"),
            RetryError::Failed(e) => write!(f, "{e}"),
        }
    }
}
impl<E: fmt::Debug + fmt::Display> std::error::Error for RetryError<E> {}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_unreadable_current_state_is_none_not_null() {
        let e = serde_json::json!({"error_id": "version.changed", "params": {"objects": [{"id": "a", "expected": 1, "current": 2, "object": null}]}});
        assert!(conflict_of_error(&e).unwrap().objects[0].object.is_none());
    }

    #[test]
    fn conflicts_are_read_from_the_error_body_with_the_current_state() {
        let e = json!({"error_id": "version.changed", "params": {"id": "a", "expected": "3", "current": "5", "objects": [{"id": "a", "expected": 3, "current": 5, "object": {"_id": "a", "_version": 5, "n": 7}}]}});
        let c = conflict_of_error(&e).unwrap();
        assert_eq!(c.current("a").unwrap().version, 5);
        assert_eq!(c.current("a").unwrap().value["n"], 7);
        assert!(conflict_of_error(&json!({"error_id": "lock.held", "params": {}})).is_none());
        assert!(conflict_of_error_text(&e.to_string()).is_some());
        // older answers without objects: ids and versions only
        let c = conflict_of_error(&json!({"error_id": "version.changed", "params": {"id": "b", "expected": "1", "current": "2"}})).unwrap();
        assert_eq!(
            (c.objects[0].expected, c.objects[0].current, c.current("b")),
            (1, 2, None)
        );
    }

    #[test]
    fn retry_gives_up_with_the_last_conflict_and_ends_at_errors() {
        let mut n = 0;
        let r: Result<i32, RetryError<&str>> = retry(2, || {
            n += 1;
            Ok(Saved::conflict_of("a", 1, n + 1, None))
        });
        match r {
            Err(RetryError::Conflict(ConflictError(c))) => assert_eq!(c.objects[0].current, 3),
            other => panic!("{other:?}"),
        }
        let r: Result<i32, RetryError<&str>> = retry(5, || Err("boom"));
        assert!(matches!(r, Err(RetryError::Failed("boom"))));
    }
}
