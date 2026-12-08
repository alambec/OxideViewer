//! Least-recently-used cache bounded by a byte budget.

use std::collections::{BTreeMap, HashMap};
use std::hash::Hash;

struct Entry<V> {
    value: V,
    bytes: usize,
    tick: u64,
}

/// LRU cache whose capacity is a total size in bytes, declared per entry.
pub struct ByteLru<K, V> {
    budget: usize,
    used: usize,
    tick: u64,
    entries: HashMap<K, Entry<V>>,
    /// Last-use tick → key, oldest first.
    order: BTreeMap<u64, K>,
}

impl<K: Eq + Hash + Clone, V> ByteLru<K, V> {
    pub fn new(budget_bytes: usize) -> ByteLru<K, V> {
        ByteLru {
            budget: budget_bytes,
            used: 0,
            tick: 0,
            entries: HashMap::new(),
            order: BTreeMap::new(),
        }
    }

    fn next_tick(&mut self) -> u64 {
        self.tick += 1;
        self.tick
    }

    /// Inserts or replaces `key`, then evicts least recently used entries
    /// until the budget holds (the new entry itself is never evicted).
    /// Returns the evicted entries.
    pub fn insert(&mut self, key: K, value: V, bytes: usize) -> Vec<(K, V)> {
        if let Some(old) = self.entries.remove(&key) {
            self.used -= old.bytes;
            self.order.remove(&old.tick);
        }
        let tick = self.next_tick();
        self.used += bytes;
        self.order.insert(tick, key.clone());
        self.entries
            .insert(key.clone(), Entry { value, bytes, tick });
        self.evict_to_budget(Some(tick))
    }

    /// Changes the budget, evicting least recently used entries beyond it.
    /// Returns the evicted entries.
    pub fn set_budget(&mut self, budget_bytes: usize) -> Vec<(K, V)> {
        self.budget = budget_bytes;
        self.evict_to_budget(None)
    }

    /// Evicts oldest entries until the budget holds, never `keep`.
    fn evict_to_budget(&mut self, keep: Option<u64>) -> Vec<(K, V)> {
        let mut evicted = Vec::new();
        while self.used > self.budget {
            let Some((&oldest, _)) = self.order.iter().next() else {
                break;
            };
            if Some(oldest) == keep {
                break;
            }
            let victim = self.order.remove(&oldest).expect("tick present");
            if let Some(entry) = self.entries.remove(&victim) {
                self.used -= entry.bytes;
                evicted.push((victim, entry.value));
            }
        }
        evicted
    }

    /// Returns the value and marks it as most recently used.
    pub fn get(&mut self, key: &K) -> Option<&V> {
        let tick = self.next_tick();
        let entry = self.entries.get_mut(key)?;
        self.order.remove(&entry.tick);
        entry.tick = tick;
        self.order.insert(tick, key.clone());
        Some(&entry.value)
    }

    /// Empties the cache and returns the values (e.g. to release GPU objects).
    pub fn clear(&mut self) -> Vec<V> {
        self.order.clear();
        self.used = 0;
        self.entries.drain().map(|(_, e)| e.value).collect()
    }

    pub fn contains(&self, key: &K) -> bool {
        self.entries.contains_key(key)
    }

    pub fn used_bytes(&self) -> usize {
        self.used
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_budget_evicts_down_to_the_new_budget() {
        let mut lru = ByteLru::new(12);
        lru.insert("a", 1, 4);
        lru.insert("b", 2, 4);
        lru.insert("c", 3, 4);
        lru.get(&"a");
        assert_eq!(lru.set_budget(8), vec![("b", 2)]);
        assert_eq!(lru.set_budget(0), vec![("c", 3), ("a", 1)]);
        assert!(lru.is_empty());
        assert!(lru.set_budget(100).is_empty());
    }

    #[test]
    fn lru_evicts_least_recently_used_over_budget() {
        let mut lru = ByteLru::new(10);
        assert!(lru.insert("a", 1, 4).is_empty());
        assert!(lru.insert("b", 2, 4).is_empty());
        assert_eq!(lru.get(&"a"), Some(&1));
        assert_eq!(lru.insert("c", 3, 4), vec![("b", 2)]);
        assert!(lru.contains(&"a") && lru.contains(&"c") && !lru.contains(&"b"));
        assert_eq!(lru.used_bytes(), 8);
    }

    #[test]
    fn lru_value_larger_than_budget_is_still_kept_alone() {
        let mut lru = ByteLru::new(10);
        lru.insert("a", 1, 4);
        assert_eq!(lru.insert("big", 2, 50), vec![("a", 1)]);
        assert_eq!(lru.get(&"big"), Some(&2));
        assert_eq!(lru.used_bytes(), 50);
    }

    #[test]
    fn clear_returns_every_value() {
        let mut lru = ByteLru::new(10);
        lru.insert("a", 1, 4);
        lru.insert("b", 2, 4);
        let mut values = lru.clear();
        values.sort();
        assert_eq!(values, vec![1, 2]);
        assert!(lru.is_empty());
        assert_eq!(lru.used_bytes(), 0);
    }

    #[test]
    fn lru_replacing_a_key_updates_its_size() {
        let mut lru = ByteLru::new(10);
        lru.insert("a", 1, 4);
        assert!(lru.insert("a", 9, 6).is_empty());
        assert_eq!(lru.get(&"a"), Some(&9));
        assert_eq!(lru.used_bytes(), 6);
        assert_eq!(lru.len(), 1);
    }
}
