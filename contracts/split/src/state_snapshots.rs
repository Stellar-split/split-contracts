//! Issue #1278: contract state snapshots (first slice).
//!
//! `storage_snapshot.rs` is a test that pins storage key names. This module
//! covers backup and recovery of *state values*: a heap-free store of
//! snapshots of a small fixed set of numeric state slots.
//!
//! - **Snapshot creation**: [`SnapshotStore::create`] captures the slots plus
//!   a ledger and timestamp and a digest over the contents.
//! - **Snapshot storage**: a bounded ring; when full the oldest unpinned
//!   snapshot is replaced, and [`SnapshotStore::pin`] protects one from
//!   eviction.
//! - **Restoration logic**: [`SnapshotStore::restore`] returns the captured
//!   slots after re-verifying the digest.
//! - **Consistency verification**: [`SnapshotStore::verify`] re-computes the
//!   digest, and [`diff_slots`] lists which slots differ from current state.
//!
//! The digest is a 64-bit FNV-1a over the slot values; it detects accidental
//! corruption and mismatched restores, not tampering, so anything that needs
//! tamper evidence should additionally anchor a cryptographic hash. It is not
//! yet wired into any contract entry point.
#![allow(dead_code)]

/// State slots captured per snapshot.
pub const SLOTS: usize = 8;
/// Snapshots retained.
pub const SNAPSHOT_CAPACITY: usize = 4;

/// Errors returned by snapshot operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapshotError {
    /// Every stored snapshot is pinned, so none can be replaced.
    AllPinned,
    /// No snapshot has this id.
    NotFound,
    /// The snapshot's contents no longer match its digest.
    Corrupted,
}

/// A captured copy of the state slots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Snapshot {
    /// Increasing identifier, starting at 1.
    pub id: u64,
    /// Ledger sequence when captured.
    pub ledger: u32,
    /// Timestamp when captured.
    pub at: u64,
    /// Captured values.
    pub slots: [i128; SLOTS],
    /// Digest over `slots`.
    pub digest: u64,
    /// Pinned snapshots are never replaced.
    pub pinned: bool,
}

/// FNV-1a digest of the slot values.
pub fn digest_slots(slots: &[i128; SLOTS]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for v in slots {
        for b in v.to_be_bytes() {
            hash ^= b as u64;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    hash
}

/// Indices of slots whose values differ between `a` and `b`, written into
/// `out`; returns the number of differences (which may exceed `out.len()`).
pub fn diff_slots(a: &[i128; SLOTS], b: &[i128; SLOTS], out: &mut [usize]) -> usize {
    let mut n = 0usize;
    for i in 0..SLOTS {
        if a[i] != b[i] {
            if n < out.len() {
                out[n] = i;
            }
            n += 1;
        }
    }
    n
}

/// Bounded snapshot store.
#[derive(Clone, Copy, Debug)]
pub struct SnapshotStore {
    snapshots: [Option<Snapshot>; SNAPSHOT_CAPACITY],
    next_id: u64,
}

impl Default for SnapshotStore {
    fn default() -> Self {
        Self::new()
    }
}

impl SnapshotStore {
    /// Creates an empty store.
    pub const fn new() -> Self {
        Self { snapshots: [None; SNAPSHOT_CAPACITY], next_id: 1 }
    }

    /// Captures `slots`. Returns the new snapshot.
    pub fn create(&mut self, slots: [i128; SLOTS], ledger: u32, at: u64) -> Result<Snapshot, SnapshotError> {
        let target = match self.snapshots.iter().position(|s| s.is_none()) {
            Some(i) => i,
            None => {
                // Replace the oldest unpinned snapshot.
                let mut oldest: Option<(usize, u64)> = None;
                for (i, s) in self.snapshots.iter().enumerate() {
                    if let Some(s) = s {
                        if !s.pinned && oldest.map_or(true, |(_, id)| s.id < id) {
                            oldest = Some((i, s.id));
                        }
                    }
                }
                oldest.map(|(i, _)| i).ok_or(SnapshotError::AllPinned)?
            }
        };
        let snapshot = Snapshot { id: self.next_id, ledger, at, slots, digest: digest_slots(&slots), pinned: false };
        self.next_id += 1;
        self.snapshots[target] = Some(snapshot);
        Ok(snapshot)
    }

    /// The snapshot with `id`.
    pub fn get(&self, id: u64) -> Option<Snapshot> {
        self.snapshots.iter().flatten().find(|s| s.id == id).copied()
    }

    /// The most recent snapshot.
    pub fn latest(&self) -> Option<Snapshot> {
        self.snapshots.iter().flatten().max_by_key(|s| s.id).copied()
    }

    /// Protects (or releases) a snapshot from replacement.
    pub fn pin(&mut self, id: u64, pinned: bool) -> Result<(), SnapshotError> {
        let s = self.snapshots.iter_mut().flatten().find(|s| s.id == id).ok_or(SnapshotError::NotFound)?;
        s.pinned = pinned;
        Ok(())
    }

    /// `Ok` when the snapshot's contents still match its digest.
    pub fn verify(&self, id: u64) -> Result<(), SnapshotError> {
        let s = self.get(id).ok_or(SnapshotError::NotFound)?;
        if digest_slots(&s.slots) == s.digest {
            Ok(())
        } else {
            Err(SnapshotError::Corrupted)
        }
    }

    /// Returns the captured slots after verifying integrity.
    pub fn restore(&self, id: u64) -> Result<[i128; SLOTS], SnapshotError> {
        self.verify(id)?;
        Ok(self.get(id).ok_or(SnapshotError::NotFound)?.slots)
    }
}
