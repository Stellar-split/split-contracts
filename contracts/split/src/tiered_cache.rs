//! Issue #1284: two-level cache with invalidation and consistency tracking
//! (first slice).
//!
//! A small L1 in front of a larger L2, both fixed-capacity and heap free.
//! `tx_result_cache.rs` and `lazy_loader.rs` are single-level caches; this
//! module composes the idea:
//!
//! - **L1 memory cache**: a few hot entries, checked first.
//! - **L2 cache**: more entries; a hit promotes the entry into L1.
//! - **Cache invalidation**: [`TieredCache::invalidate`] removes one key from
//!   both levels, and [`TieredCache::invalidate_generation`] bumps a
//!   generation counter so every older entry is treated as stale at once.
//! - **Consistency management**: entries remember the generation and a
//!   caller-supplied version of the source value; [`TieredCache::get`] only
//!   returns an entry when both are still current.
//!
//! "Distributed" L2 storage is the caller's concern: this module only holds
//! the bookkeeping. Time is a caller-supplied `u64`. It is not yet wired into
//! any contract entry point.
#![allow(dead_code)]

/// L1 slot count.
pub const L1_CAPACITY: usize = 4;
/// L2 slot count.
pub const L2_CAPACITY: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Entry {
    key: [u8; 32],
    value: i128,
    /// Version of the source value when cached.
    version: u64,
    generation: u32,
    inserted_at: u64,
    ttl: u64,
    last_used: u64,
}

impl Entry {
    fn is_live(&self, now: u64, generation: u32) -> bool {
        self.generation == generation && now < self.inserted_at.saturating_add(self.ttl)
    }
}

/// Which level answered a lookup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    /// Served from L1.
    L1,
    /// Served from L2 (and promoted into L1).
    L2,
}

/// Lookup counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TieredStats {
    /// Lookups answered by L1.
    pub l1_hits: u32,
    /// Lookups answered by L2.
    pub l2_hits: u32,
    /// Lookups answered by neither level.
    pub misses: u32,
    /// Entries dropped as stale (expired, wrong generation or wrong version).
    pub stale_drops: u32,
}

/// Two-level cache.
#[derive(Clone, Copy, Debug)]
pub struct TieredCache {
    l1: [Option<Entry>; L1_CAPACITY],
    l2: [Option<Entry>; L2_CAPACITY],
    generation: u32,
    stats: TieredStats,
}

impl Default for TieredCache {
    fn default() -> Self {
        Self::new()
    }
}

fn find(slots: &[Option<Entry>], key: &[u8; 32]) -> Option<usize> {
    slots.iter().position(|s| matches!(s, Some(e) if e.key == *key))
}

/// Index of a free slot, or of the least recently used one when full.
fn victim(slots: &[Option<Entry>]) -> usize {
    if let Some(i) = slots.iter().position(|s| s.is_none()) {
        return i;
    }
    let mut best = 0usize;
    let mut oldest = u64::MAX;
    for (i, s) in slots.iter().enumerate() {
        if let Some(e) = s {
            if e.last_used < oldest {
                oldest = e.last_used;
                best = i;
            }
        }
    }
    best
}

impl TieredCache {
    /// Creates an empty cache at generation 0.
    pub const fn new() -> Self {
        Self { l1: [None; L1_CAPACITY], l2: [None; L2_CAPACITY], generation: 0, stats: TieredStats { l1_hits: 0, l2_hits: 0, misses: 0, stale_drops: 0 } }
    }

    /// Counters since creation.
    pub fn stats(&self) -> TieredStats {
        self.stats
    }

    /// Current generation.
    pub fn generation(&self) -> u32 {
        self.generation
    }

    /// Stores `value` for `key` in both levels. `version` identifies the
    /// source value, so a later lookup with a newer version misses.
    pub fn put(&mut self, key: [u8; 32], value: i128, version: u64, now: u64, ttl: u64) {
        let entry = Entry { key, value, version, generation: self.generation, inserted_at: now, ttl, last_used: now };
        for level in [&mut self.l1[..], &mut self.l2[..]] {
            let i = find(level, &key).unwrap_or_else(|| victim(level));
            level[i] = Some(entry);
        }
    }

    /// Looks up `key`. `current_version` is the version of the source value
    /// the caller expects; entries cached under another version are dropped.
    pub fn get(&mut self, key: &[u8; 32], current_version: u64, now: u64) -> Option<(i128, Level)> {
        let generation = self.generation;
        if let Some(i) = find(&self.l1, key) {
            let e = self.l1[i].unwrap_or_else(|| unreachable_entry());
            if e.is_live(now, generation) && e.version == current_version {
                self.l1[i] = Some(Entry { last_used: now, ..e });
                self.stats.l1_hits += 1;
                return Some((e.value, Level::L1));
            }
            self.l1[i] = None;
            self.stats.stale_drops += 1;
        }
        if let Some(i) = find(&self.l2, key) {
            let e = self.l2[i].unwrap_or_else(|| unreachable_entry());
            if e.is_live(now, generation) && e.version == current_version {
                let promoted = Entry { last_used: now, ..e };
                self.l2[i] = Some(promoted);
                let slot = find(&self.l1, key).unwrap_or_else(|| victim(&self.l1));
                self.l1[slot] = Some(promoted);
                self.stats.l2_hits += 1;
                return Some((e.value, Level::L2));
            }
            self.l2[i] = None;
            self.stats.stale_drops += 1;
        }
        self.stats.misses += 1;
        None
    }

    /// Removes `key` from both levels. Returns `true` if it was present.
    pub fn invalidate(&mut self, key: &[u8; 32]) -> bool {
        let mut removed = false;
        for level in [&mut self.l1[..], &mut self.l2[..]] {
            if let Some(i) = find(level, key) {
                level[i] = None;
                removed = true;
            }
        }
        removed
    }

    /// Marks every currently cached entry stale by advancing the generation.
    pub fn invalidate_generation(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }
}

#[cold]
fn unreachable_entry() -> Entry {
    // `find` only returns indices of occupied slots, so this is never reached.
    Entry { key: [0; 32], value: 0, version: 0, generation: u32::MAX, inserted_at: 0, ttl: 0, last_used: 0 }
}
