//! Issue #1274: blockchain event synchronization tracking (first slice).
//!
//! Heap-free bookkeeping that keeps an off-chain or cross-contract view of
//! contract state consistent with the ledger's event stream:
//!
//! - **Event listening**: [`SyncCursor::observe`] takes events in whatever
//!   order they arrive, from a stream that numbers them per source.
//! - **State synchronization**: the cursor tracks the highest contiguous
//!   sequence applied, buffers a bounded number of early arrivals and drains
//!   them in order via [`SyncCursor::next_ready`].
//! - **Conflict resolution**: two versions of one record are resolved with
//!   [`resolve_conflict`] (highest ledger wins; equal ledgers prefer the
//!   higher sequence, then the larger digest, so every node picks the same
//!   winner).
//! - **Consistency checks**: [`SyncCursor::gaps`] reports missing sequences
//!   and [`check_digest`] compares a running digest against an expected one.
//!
//! It is not yet wired into any contract entry point.
#![allow(dead_code)]

/// How many out-of-order events are buffered.
pub const BUFFER_CAPACITY: usize = 16;

/// One observed event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SyncEvent {
    /// Sequence within the source stream, starting at 1.
    pub seq: u64,
    /// Ledger the event was emitted in.
    pub ledger: u32,
    /// Digest of the event payload.
    pub digest: [u8; 32],
}

/// What happened to an observed event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Observed {
    /// Next in sequence: ready to apply (call [`SyncCursor::next_ready`]).
    InOrder,
    /// Arrived early and was buffered.
    Buffered,
    /// Already applied or already buffered.
    Duplicate,
    /// Arrived early but the buffer is full; the caller must re-fetch it later.
    BufferFull,
}

/// Cursor over one event stream.
#[derive(Clone, Copy, Debug)]
pub struct SyncCursor {
    applied: u64,
    pending: [Option<SyncEvent>; BUFFER_CAPACITY],
}

impl Default for SyncCursor {
    fn default() -> Self {
        Self::new()
    }
}

impl SyncCursor {
    /// Creates a cursor that has applied nothing.
    pub const fn new() -> Self {
        Self { applied: 0, pending: [None; BUFFER_CAPACITY] }
    }

    /// Resumes from a persisted position (the last applied sequence).
    pub const fn resume(applied: u64) -> Self {
        Self { applied, pending: [None; BUFFER_CAPACITY] }
    }

    /// Highest contiguous sequence applied.
    pub fn applied(&self) -> u64 {
        self.applied
    }

    /// Records an event arrival.
    pub fn observe(&mut self, event: SyncEvent) -> Observed {
        if event.seq <= self.applied || self.pending.iter().flatten().any(|e| e.seq == event.seq) {
            return Observed::Duplicate;
        }
        if event.seq == self.applied + 1 {
            // Stash it in the buffer so `next_ready` is the only way events leave.
            return match self.pending.iter().position(|e| e.is_none()) {
                Some(slot) => {
                    self.pending[slot] = Some(event);
                    Observed::InOrder
                }
                None => Observed::BufferFull,
            };
        }
        match self.pending.iter().position(|e| e.is_none()) {
            Some(slot) => {
                self.pending[slot] = Some(event);
                Observed::Buffered
            }
            None => Observed::BufferFull,
        }
    }

    /// Returns the next event that can be applied in order, advancing the cursor.
    pub fn next_ready(&mut self) -> Option<SyncEvent> {
        let want = self.applied + 1;
        let slot = self.pending.iter().position(|e| matches!(e, Some(e) if e.seq == want))?;
        let event = self.pending[slot].take();
        self.applied = want;
        event
    }

    /// Number of events waiting in the buffer.
    pub fn buffered(&self) -> usize {
        self.pending.iter().flatten().count()
    }

    /// Writes the missing sequence numbers between the cursor and the highest
    /// buffered event into `out`; returns how many gaps there are in total
    /// (which may exceed `out.len()`).
    pub fn gaps(&self, out: &mut [u64]) -> usize {
        let highest = self.pending.iter().flatten().map(|e| e.seq).max().unwrap_or(self.applied);
        let mut count = 0usize;
        let mut seq = self.applied + 1;
        while seq < highest {
            if !self.pending.iter().flatten().any(|e| e.seq == seq) {
                if count < out.len() {
                    out[count] = seq;
                }
                count += 1;
            }
            seq += 1;
        }
        count
    }
}

/// Picks the authoritative one of two versions of the same record.
pub fn resolve_conflict(a: SyncEvent, b: SyncEvent) -> SyncEvent {
    if a.ledger != b.ledger {
        return if a.ledger > b.ledger { a } else { b };
    }
    if a.seq != b.seq {
        return if a.seq > b.seq { a } else { b };
    }
    if a.digest >= b.digest {
        a
    } else {
        b
    }
}

/// Compares a locally computed digest with the expected one without
/// short-circuiting on the first differing byte.
pub fn check_digest(local: &[u8; 32], expected: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for i in 0..32 {
        diff |= local[i] ^ expected[i];
    }
    diff == 0
}
