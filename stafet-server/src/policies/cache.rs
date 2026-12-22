//! Parsed policies, kept per set of policy versions. Parsing costs about
//! ten times what a decision does, and a version never changes, so a set
//! of (id, version) pairs is a complete key: nothing is ever stale. A
//! changed policy has a new version and so a new key; entries for the old
//! one age out, and [`forget`] drops them sooner.

use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex, OnceLock, PoisonError},
};

use stafet_kernel::{Error, Result};
use stafet_policy::{Bundle, StoredPolicy};

/// Entries kept; the oldest goes first. A bundle is a few kilobytes, and
/// there is about one per agent and channel in use.
const CAPACITY: usize = 2048;

type Key = Vec<(String, u32)>;

#[derive(Default)]
struct Cache {
    map: HashMap<Key, Arc<Bundle>>,
    order: VecDeque<Key>,
}

impl Cache {
    /// Adds `key` unless it is there, dropping the oldest to stay within `cap`.
    fn put(&mut self, key: Key, b: &Arc<Bundle>, cap: usize) {
        if self.map.contains_key(&key) {
            return;
        }
        while self.order.len() >= cap {
            if let Some(old) = self.order.pop_front() {
                self.map.remove(&old);
            }
        }
        self.order.push_back(key.clone());
        self.map.insert(key, Arc::clone(b));
    }

    fn forget(&mut self, id: &str) {
        self.order.retain(|k| !k.iter().any(|(i, _)| i == id));
        let Cache { map, order } = self;
        let live: std::collections::HashSet<&Key> = order.iter().collect();
        map.retain(|k, _| live.contains(k));
    }
}

fn cache() -> &'static Mutex<Cache> {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    CACHE.get_or_init(Mutex::default)
}

fn lock() -> std::sync::MutexGuard<'static, Cache> {
    cache().lock().unwrap_or_else(PoisonError::into_inner)
}

/// The bundle for these policies (what [`super::in_scope`] answers), parsed
/// at most once per set. The order they come in does not matter.
pub fn bundle(policies: &[StoredPolicy]) -> Result<Arc<Bundle>> {
    let mut key: Key = policies.iter().map(|p| (p.id.clone(), p.version)).collect();
    key.sort_unstable();
    if let Some(b) = lock().map.get(&key) {
        return Ok(Arc::clone(b));
    }
    // Parsed outside the lock; two callers racing both parse, once each.
    let built = Arc::new(
        Bundle::new(policies).map_err(|e| Error::internal(format!("stored policies: {e}")))?,
    );
    lock().put(key, &built, CAPACITY);
    Ok(built)
}

/// Drops every entry that holds `id`, at any version.
pub fn forget(id: &str) {
    lock().forget(id);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(id: &str, version: u32) -> StoredPolicy {
        StoredPolicy {
            id: id.into(),
            version,
            source: "permit (principal, action == Action::\"take\", resource);".into(),
        }
    }

    #[test]
    fn one_parse_per_set_whatever_its_order() {
        let a = bundle(&[p("pol_t1a", 1), p("pol_t1b", 1)]).unwrap();
        let b = bundle(&[p("pol_t1b", 1), p("pol_t1a", 1)]).unwrap();
        assert!(Arc::ptr_eq(&a, &b));
        let c = bundle(&[p("pol_t1a", 2), p("pol_t1b", 1)]).unwrap();
        assert!(!Arc::ptr_eq(&a, &c), "a new version is a new key");
    }

    #[test]
    fn forget_drops_every_set_that_holds_the_policy() {
        let a = bundle(&[p("pol_t2a", 1)]).unwrap();
        let other = bundle(&[p("pol_t2z", 1)]).unwrap();
        forget("pol_t2a");
        assert!(!Arc::ptr_eq(&a, &bundle(&[p("pol_t2a", 1)]).unwrap()));
        assert!(Arc::ptr_eq(&other, &bundle(&[p("pol_t2z", 1)]).unwrap()));
    }

    #[test]
    fn the_cache_is_bounded_and_drops_the_oldest_first() {
        let mut c = Cache::default();
        let b = Arc::new(Bundle::new(&[]).unwrap());
        for i in 0..10_u32 {
            c.put(vec![(format!("pol_{i}"), 1)], &b, 4);
        }
        assert_eq!((c.map.len(), c.order.len()), (4, 4));
        assert!(!c.map.contains_key(&vec![("pol_5".to_owned(), 1)]));
        assert!(c.map.contains_key(&vec![("pol_9".to_owned(), 1)]));
    }
}
