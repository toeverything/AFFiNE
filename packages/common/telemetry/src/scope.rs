//! Interned context scopes. A fact carries a 4-byte [`ScopeId`] instead of its context strings.
//!
//! A scope holds the context that changes rarely: tenant, actor, device, workspace, document,
//! session, pane, the shown plan, the document mode, and the block count. Equal scopes share one
//! ID. The table keeps at most [`MAX_SCOPES`] entries and drops the oldest entry first.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::marker::PhantomData;
use std::sync::{Arc, Mutex, PoisonError};

/// The ID of an interned scope. [`ScopeId::ROOT`] is the empty scope.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ScopeId(pub u32);

impl ScopeId {
    pub const ROOT: Self = Self(0);
}

/// The key of one scope attribute.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum ScopeKey {
    Tenant = 1,
    Actor = 2,
    Device = 3,
    Workspace = 4,
    Doc = 5,
    Session = 6,
    Pane = 7,
    ShownPlan = 8,
    Mode = 9,
    Blocks = 10,
}

impl ScopeKey {
    pub const fn from_u8(value: u8) -> Option<Self> {
        Some(match value {
            1 => Self::Tenant,
            2 => Self::Actor,
            3 => Self::Device,
            4 => Self::Workspace,
            5 => Self::Doc,
            6 => Self::Session,
            7 => Self::Pane,
            8 => Self::ShownPlan,
            9 => Self::Mode,
            10 => Self::Blocks,
            _ => return None,
        })
    }
}

/// The value of one scope attribute.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ScopeValue {
    Str(Box<str>),
    U64(u64),
}

impl From<&str> for ScopeValue {
    fn from(value: &str) -> Self {
        Self::Str(value.into())
    }
}

impl From<u64> for ScopeValue {
    fn from(value: u64) -> Self {
        Self::U64(value)
    }
}

/// One interned scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScopeEntry {
    pub id: ScopeId,
    pub parent: ScopeId,
    /// Sorted by key, one value for each key.
    pub attrs: Box<[(ScopeKey, ScopeValue)]>,
}

/// The largest number of live scopes.
pub const MAX_SCOPES: usize = 256;
/// The largest number of string bytes in one scope. Longer strings are cut at a `char` boundary.
pub const MAX_SCOPE_BYTES: usize = 1024;

type ScopeContent = (ScopeId, Box<[(ScopeKey, ScopeValue)]>);

#[derive(Debug)]
struct Inner {
    next: u32,
    evicted: u64,
    by_id: BTreeMap<u32, Arc<ScopeEntry>>,
    by_content: BTreeMap<ScopeContent, ScopeId>,
}

/// The bounded table of interned scopes.
#[derive(Debug)]
pub struct ScopeTable {
    inner: Mutex<Inner>,
}

impl Default for ScopeTable {
    fn default() -> Self {
        Self::new()
    }
}

impl ScopeTable {
    pub const fn new() -> Self {
        Self {
            inner: Mutex::new(Inner {
                next: 1,
                evicted: 0,
                by_id: BTreeMap::new(),
                by_content: BTreeMap::new(),
            }),
        }
    }

    /// Returns the ID of the scope with these attributes under `parent`. A key that occurs more
    /// than once keeps its last value.
    pub fn intern(
        &self,
        parent: ScopeId,
        attrs: impl IntoIterator<Item = (ScopeKey, ScopeValue)>,
    ) -> ScopeId {
        let mut sorted: BTreeMap<ScopeKey, ScopeValue> = BTreeMap::new();
        for (key, value) in attrs {
            sorted.insert(key, value);
        }
        let mut budget = MAX_SCOPE_BYTES;
        let attrs: Box<[(ScopeKey, ScopeValue)]> = sorted
            .into_iter()
            .map(|(key, value)| match value {
                ScopeValue::Str(text) => {
                    let cut = floor_char_boundary(&text, budget);
                    budget -= cut;
                    (key, ScopeValue::Str(text[..cut].into()))
                }
                other => (key, other),
            })
            .collect();
        if attrs.is_empty() && parent == ScopeId::ROOT {
            return ScopeId::ROOT;
        }

        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let content = (parent, attrs);
        if let Some(id) = inner.by_content.get(&content) {
            return *id;
        }
        let Some(next) = inner.next.checked_add(1) else {
            return ScopeId::ROOT;
        };
        let id = ScopeId(inner.next);
        inner.next = next;
        let entry = Arc::new(ScopeEntry {
            id,
            parent,
            attrs: content.1.clone(),
        });
        inner.by_id.insert(id.0, entry);
        inner.by_content.insert(content, id);
        while inner.by_id.len() > MAX_SCOPES {
            let Some((_, oldest)) = inner.by_id.pop_first() else {
                break;
            };
            inner
                .by_content
                .remove(&(oldest.parent, oldest.attrs.clone()));
            inner.evicted += 1;
        }
        id
    }

    pub fn get(&self, id: ScopeId) -> Option<Arc<ScopeEntry>> {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.by_id.get(&id.0).cloned()
    }

    pub fn len(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .by_id
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The number of scopes that the table dropped to stay within [`MAX_SCOPES`].
    pub fn evicted(&self) -> u64 {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .evicted
    }
}

fn floor_char_boundary(text: &str, max: usize) -> usize {
    if text.len() <= max {
        return text.len();
    }
    (0..=max)
        .rev()
        .find(|i| text.is_char_boundary(*i))
        .unwrap_or(0)
}

static SCOPES: ScopeTable = ScopeTable::new();

/// The process scope table.
pub fn scopes() -> &'static ScopeTable {
    &SCOPES
}

thread_local! {
    static CURRENT: Cell<ScopeId> = const { Cell::new(ScopeId::ROOT) };
}

/// The scope that facts of this thread use when the caller names none.
pub fn current_scope() -> ScopeId {
    CURRENT.try_with(Cell::get).unwrap_or(ScopeId::ROOT)
}

/// Makes `id` the current scope of this thread until the guard drops.
pub fn enter_scope(id: ScopeId) -> ScopeGuard {
    let previous = CURRENT
        .try_with(|current| current.replace(id))
        .unwrap_or(ScopeId::ROOT);
    ScopeGuard {
        previous,
        _not_send: PhantomData,
    }
}

/// Restores the previous current scope when it drops.
#[must_use = "the scope ends when the guard drops"]
pub struct ScopeGuard {
    previous: ScopeId,
    _not_send: PhantomData<*const ()>,
}

impl Drop for ScopeGuard {
    fn drop(&mut self) {
        let _ = CURRENT.try_with(|current| current.set(self.previous));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intern_dedups_normalizes_and_bounds_the_table() {
        let table = ScopeTable::new();
        let a = table.intern(
            ScopeId::ROOT,
            [
                (ScopeKey::Doc, "d1".into()),
                (ScopeKey::Workspace, "w1".into()),
                (ScopeKey::Doc, "d2".into()),
            ],
        );
        let b = table.intern(
            ScopeId::ROOT,
            [
                (ScopeKey::Workspace, "w1".into()),
                (ScopeKey::Doc, "d2".into()),
            ],
        );
        assert_eq!(a, b);
        assert_ne!(a, ScopeId::ROOT);
        let entry = table.get(a).unwrap();
        assert_eq!(
            &*entry.attrs,
            [
                (ScopeKey::Workspace, "w1".into()),
                (ScopeKey::Doc, "d2".into())
            ]
        );
        let child = table.intern(a, [(ScopeKey::Blocks, 12u64.into())]);
        assert_eq!(table.get(child).unwrap().parent, a);
        assert_eq!(table.intern(ScopeId::ROOT, []), ScopeId::ROOT);

        for i in 0..(MAX_SCOPES as u64 + 10) {
            table.intern(ScopeId::ROOT, [(ScopeKey::Blocks, i.into())]);
        }
        assert_eq!(table.len(), MAX_SCOPES);
        assert!(table.get(a).is_none());
        assert_eq!(table.evicted(), 12);
        // An evicted scope gets a new ID when it comes back.
        let again = table.intern(
            ScopeId::ROOT,
            [
                (ScopeKey::Workspace, "w1".into()),
                (ScopeKey::Doc, "d2".into()),
            ],
        );
        assert!(again.0 > child.0);
    }

    #[test]
    fn intern_cuts_strings_at_char_boundaries_within_the_budget() {
        let table = ScopeTable::new();
        let long = "é".repeat(MAX_SCOPE_BYTES);
        let id = table.intern(
            ScopeId::ROOT,
            [
                (ScopeKey::Tenant, long.as_str().into()),
                (ScopeKey::Actor, "a".into()),
            ],
        );
        let entry = table.get(id).unwrap();
        let total: usize = entry
            .attrs
            .iter()
            .map(|(_, value)| match value {
                ScopeValue::Str(text) => text.len(),
                ScopeValue::U64(_) => 0,
            })
            .sum();
        assert!(total <= MAX_SCOPE_BYTES);
        let ScopeValue::Str(tenant) = &entry.attrs[0].1 else {
            panic!("tenant is a string");
        };
        assert_eq!(tenant.len(), MAX_SCOPE_BYTES);
    }

    #[test]
    fn scope_guard_restores_the_previous_scope() {
        assert_eq!(current_scope(), ScopeId::ROOT);
        {
            let _outer = enter_scope(ScopeId(5));
            {
                let _inner = enter_scope(ScopeId(6));
                assert_eq!(current_scope(), ScopeId(6));
            }
            assert_eq!(current_scope(), ScopeId(5));
        }
        assert_eq!(current_scope(), ScopeId::ROOT);
    }
}
