//! Issue #1281: contract lifecycle management (first slice).
//!
//! A pure state machine for the life of a contract instance, from creation
//! to archive:
//!
//! `Created -> Active <-> Suspended -> Terminated -> Archived`
//!
//! - **Creation to termination**: [`Lifecycle::activate`], [`Lifecycle::suspend`],
//!   [`Lifecycle::resume`] and [`Lifecycle::terminate`].
//! - **State transitions**: [`is_valid_transition`] is the single source of
//!   truth; every change goes through [`Lifecycle::transition`], which records
//!   a bounded history.
//! - **Cleanup procedures**: [`Lifecycle::cleanup_due`] says when a terminated
//!   contract has passed its cleanup grace period.
//! - **Archive support**: [`Lifecycle::archive`] is only allowed after
//!   cleanup is due, and `Archived` is final.
//!
//! Time is a caller-supplied `u64` (for example the ledger timestamp). It is a
//! standalone helper and is not yet wired into any contract entry point.
#![allow(dead_code)]

/// Number of transitions kept in the history ring.
pub const HISTORY_CAPACITY: usize = 16;

/// Lifecycle states.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LifecycleState {
    /// Deployed but not yet accepting operations.
    Created,
    /// Fully operational.
    Active,
    /// Temporarily not accepting operations.
    Suspended,
    /// Permanently closed; waiting for cleanup.
    Terminated,
    /// Cleaned up and archived. Final.
    Archived,
}

/// Errors returned by lifecycle operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LifecycleError {
    /// The requested transition is not allowed from the current state.
    InvalidTransition,
    /// Cleanup grace period has not elapsed yet.
    CleanupNotDue,
}

/// `true` when moving from `from` to `to` is allowed.
pub fn is_valid_transition(from: LifecycleState, to: LifecycleState) -> bool {
    use LifecycleState::*;
    matches!(
        (from, to),
        (Created, Active)
            | (Created, Terminated)
            | (Active, Suspended)
            | (Active, Terminated)
            | (Suspended, Active)
            | (Suspended, Terminated)
            | (Terminated, Archived)
    )
}

/// One recorded transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransitionRecord {
    /// State before the transition.
    pub from: LifecycleState,
    /// State after the transition.
    pub to: LifecycleState,
    /// Time of the transition.
    pub at: u64,
}

/// Lifecycle state plus a bounded transition history.
#[derive(Clone, Copy, Debug)]
pub struct Lifecycle {
    state: LifecycleState,
    created_at: u64,
    terminated_at: Option<u64>,
    cleanup_grace: u64,
    history: [Option<TransitionRecord>; HISTORY_CAPACITY],
    next: usize,
}

impl Lifecycle {
    /// Starts a lifecycle in `Created`. `cleanup_grace` is how long after
    /// termination cleanup may begin, in the same unit as `now`.
    pub const fn new(now: u64, cleanup_grace: u64) -> Self {
        Self {
            state: LifecycleState::Created,
            created_at: now,
            terminated_at: None,
            cleanup_grace,
            history: [None; HISTORY_CAPACITY],
            next: 0,
        }
    }

    /// Current state.
    pub fn state(&self) -> LifecycleState {
        self.state
    }

    /// Time the lifecycle started.
    pub fn created_at(&self) -> u64 {
        self.created_at
    }

    /// `true` while the contract accepts operations.
    pub fn is_operational(&self) -> bool {
        self.state == LifecycleState::Active
    }

    /// Moves to `to`, recording the change. The oldest history entry is
    /// overwritten once the ring is full.
    pub fn transition(&mut self, to: LifecycleState, now: u64) -> Result<(), LifecycleError> {
        if !is_valid_transition(self.state, to) {
            return Err(LifecycleError::InvalidTransition);
        }
        self.history[self.next] = Some(TransitionRecord { from: self.state, to, at: now });
        self.next = (self.next + 1) % HISTORY_CAPACITY;
        if to == LifecycleState::Terminated {
            self.terminated_at = Some(now);
        }
        self.state = to;
        Ok(())
    }

    /// `Created`/`Suspended` -> `Active`.
    pub fn activate(&mut self, now: u64) -> Result<(), LifecycleError> {
        self.transition(LifecycleState::Active, now)
    }

    /// `Active` -> `Suspended`.
    pub fn suspend(&mut self, now: u64) -> Result<(), LifecycleError> {
        self.transition(LifecycleState::Suspended, now)
    }

    /// `Suspended` -> `Active`.
    pub fn resume(&mut self, now: u64) -> Result<(), LifecycleError> {
        self.transition(LifecycleState::Active, now)
    }

    /// Any non-final state -> `Terminated`.
    pub fn terminate(&mut self, now: u64) -> Result<(), LifecycleError> {
        self.transition(LifecycleState::Terminated, now)
    }

    /// `true` once a terminated contract has passed its cleanup grace period.
    pub fn cleanup_due(&self, now: u64) -> bool {
        match (self.state, self.terminated_at) {
            (LifecycleState::Terminated, Some(t)) => now >= t.saturating_add(self.cleanup_grace),
            _ => false,
        }
    }

    /// `Terminated` -> `Archived`, only after cleanup is due.
    pub fn archive(&mut self, now: u64) -> Result<(), LifecycleError> {
        if self.state == LifecycleState::Terminated && !self.cleanup_due(now) {
            return Err(LifecycleError::CleanupNotDue);
        }
        self.transition(LifecycleState::Archived, now)
    }

    /// Number of transitions recorded so far (capped at the ring size).
    pub fn history_len(&self) -> usize {
        self.history.iter().flatten().count()
    }

    /// The `n`-th most recent transition (0 = latest), if any.
    pub fn recent(&self, n: usize) -> Option<TransitionRecord> {
        if n >= HISTORY_CAPACITY {
            return None;
        }
        let idx = (self.next + HISTORY_CAPACITY - 1 - n) % HISTORY_CAPACITY;
        self.history[idx]
    }
}
