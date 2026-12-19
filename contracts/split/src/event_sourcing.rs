//! Issue #1286: event sourcing helpers (first slice).
//!
//! A fixed-capacity, heap-free, append-only event log with replay:
//!
//! - **Event storage**: [`EventLog::append`] assigns increasing sequence
//!   numbers and refuses to overwrite history.
//! - **Event replay / state reconstruction**: [`EventLog::replay`] folds the
//!   events (optionally from a snapshot) through a caller-supplied reducer to
//!   rebuild state; [`Snapshot`] lets replay start part-way through the log.
//! - **Event queries**: [`EventLog::count_kind`], [`EventLog::in_range`] and
//!   [`EventLog::latest_of_kind`].
//!
//! Events carry a numeric `kind` and an `i128` payload, which covers the
//! amounts and identifiers payment events are made of. It is not yet wired
//! into any contract entry point.
#![allow(dead_code)]

/// Maximum events held in one log.
pub const LOG_CAPACITY: usize = 64;

/// One recorded event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Event {
    /// Position in the log, starting at 1.
    pub seq: u64,
    /// Application-defined event type.
    pub kind: u16,
    /// Event data (an amount, an id, ...).
    pub payload: i128,
    /// Time the event was recorded.
    pub at: u64,
}

/// State captured after applying events up to `seq`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Snapshot<S> {
    /// Last event applied.
    pub seq: u64,
    /// Reconstructed state at that point.
    pub state: S,
}

/// Errors returned by log operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventLogError {
    /// The log is full; history is never overwritten.
    Full,
    /// The snapshot is newer than the log.
    SnapshotAheadOfLog,
}

/// Append-only event log.
#[derive(Clone, Copy, Debug)]
pub struct EventLog {
    events: [Option<Event>; LOG_CAPACITY],
    len: usize,
}

impl Default for EventLog {
    fn default() -> Self {
        Self::new()
    }
}

impl EventLog {
    /// Creates an empty log.
    pub const fn new() -> Self {
        Self { events: [None; LOG_CAPACITY], len: 0 }
    }

    /// Number of events.
    pub fn len(&self) -> usize {
        self.len
    }

    /// `true` if there are no events.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Sequence number of the last event (0 for an empty log).
    pub fn last_seq(&self) -> u64 {
        self.len as u64
    }

    /// Appends an event and returns it with its sequence number.
    pub fn append(&mut self, kind: u16, payload: i128, at: u64) -> Result<Event, EventLogError> {
        if self.len == LOG_CAPACITY {
            return Err(EventLogError::Full);
        }
        let event = Event { seq: self.len as u64 + 1, kind, payload, at };
        self.events[self.len] = Some(event);
        self.len += 1;
        Ok(event)
    }

    /// Event with sequence number `seq`.
    pub fn get(&self, seq: u64) -> Option<Event> {
        if seq == 0 || seq > self.len as u64 {
            return None;
        }
        self.events[(seq - 1) as usize]
    }

    /// Rebuilds state by applying every event after `from` (or from the
    /// start) through `reduce`.
    pub fn replay<S, F>(&self, initial: S, from: Option<&Snapshot<S>>, mut reduce: F) -> Result<Snapshot<S>, EventLogError>
    where
        S: Copy,
        F: FnMut(S, &Event) -> S,
    {
        let (mut state, start) = match from {
            Some(snap) => {
                if snap.seq > self.last_seq() {
                    return Err(EventLogError::SnapshotAheadOfLog);
                }
                (snap.state, snap.seq as usize)
            }
            None => (initial, 0),
        };
        for event in self.events[start..self.len].iter().flatten() {
            state = reduce(state, event);
        }
        Ok(Snapshot { seq: self.last_seq(), state })
    }

    /// Number of events of `kind`.
    pub fn count_kind(&self, kind: u16) -> u32 {
        self.events[..self.len].iter().flatten().filter(|e| e.kind == kind).count() as u32
    }

    /// Number of events recorded in `from..=to` (inclusive timestamps).
    pub fn in_range(&self, from: u64, to: u64) -> u32 {
        self.events[..self.len].iter().flatten().filter(|e| e.at >= from && e.at <= to).count() as u32
    }

    /// The most recent event of `kind`.
    pub fn latest_of_kind(&self, kind: u16) -> Option<Event> {
        self.events[..self.len].iter().rev().flatten().find(|e| e.kind == kind).copied()
    }
}
