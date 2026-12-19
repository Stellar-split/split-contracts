//! Issue #1285: two-phase commit coordinator (first slice).
//!
//! A pure, heap-free state machine for coordinating an operation across up
//! to [`MAX_PARTICIPANTS`] contracts:
//!
//! 1. **Transaction coordination**: the coordinator registers participants
//!    and starts the prepare phase.
//! 2. **Two-phase commit**: each participant votes [`Vote::Yes`] or
//!    [`Vote::No`]; the transaction commits only when every participant voted
//!    yes, and aborts as soon as one votes no.
//! 3. **Failure handling**: a deadline turns a stalled prepare phase into an
//!    abort ([`Transaction::check_timeout`]).
//! 4. **Rollback support**: [`Transaction::pending_rollbacks`] lists the
//!    participants that voted yes and must undo their prepared work after an
//!    abort, and [`Transaction::acknowledge_rollback`] records each undo.
//!
//! The coordinator never calls other contracts; the caller performs the
//! cross-contract calls and feeds the results in. Time is a caller-supplied
//! `u64`. It is not yet wired into any contract entry point.
#![allow(dead_code)]

/// Maximum participants in one transaction.
pub const MAX_PARTICIPANTS: usize = 8;

/// Transaction phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Participants are being registered.
    Init,
    /// Waiting for votes.
    Preparing,
    /// All voted yes; commit may proceed.
    Committed,
    /// Aborted; prepared participants must roll back.
    Aborted,
}

/// A participant's vote.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Vote {
    /// Ready to commit.
    Yes,
    /// Cannot commit.
    No,
}

/// Errors returned by coordinator operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommitError {
    /// Too many participants.
    TooManyParticipants,
    /// The participant is already registered.
    DuplicateParticipant,
    /// The operation is not allowed in the current phase.
    WrongPhase,
    /// The participant is not part of this transaction.
    UnknownParticipant,
    /// The participant has already voted.
    AlreadyVoted,
    /// There are no participants.
    NoParticipants,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Participant {
    id: [u8; 32],
    vote: Option<Vote>,
    rolled_back: bool,
}

/// One distributed transaction.
#[derive(Clone, Copy, Debug)]
pub struct Transaction {
    participants: [Option<Participant>; MAX_PARTICIPANTS],
    phase: Phase,
    deadline: u64,
}

impl Transaction {
    /// Creates a transaction whose prepare phase must finish by `deadline`.
    pub const fn new(deadline: u64) -> Self {
        Self { participants: [None; MAX_PARTICIPANTS], phase: Phase::Init, deadline }
    }

    /// Current phase.
    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// Registers a participant (only before `prepare`).
    pub fn add_participant(&mut self, id: [u8; 32]) -> Result<(), CommitError> {
        if self.phase != Phase::Init {
            return Err(CommitError::WrongPhase);
        }
        if self.participants.iter().flatten().any(|p| p.id == id) {
            return Err(CommitError::DuplicateParticipant);
        }
        let slot = self.participants.iter().position(|p| p.is_none()).ok_or(CommitError::TooManyParticipants)?;
        self.participants[slot] = Some(Participant { id, vote: None, rolled_back: false });
        Ok(())
    }

    /// Starts the prepare phase.
    pub fn prepare(&mut self) -> Result<(), CommitError> {
        if self.phase != Phase::Init {
            return Err(CommitError::WrongPhase);
        }
        if self.participants.iter().all(|p| p.is_none()) {
            return Err(CommitError::NoParticipants);
        }
        self.phase = Phase::Preparing;
        Ok(())
    }

    /// Records a vote. Returns the resulting phase: `Committed` once all
    /// voted yes, `Aborted` on the first no, otherwise `Preparing`.
    pub fn vote(&mut self, id: &[u8; 32], vote: Vote) -> Result<Phase, CommitError> {
        if self.phase != Phase::Preparing {
            return Err(CommitError::WrongPhase);
        }
        let p = self
            .participants
            .iter_mut()
            .flatten()
            .find(|p| p.id == *id)
            .ok_or(CommitError::UnknownParticipant)?;
        if p.vote.is_some() {
            return Err(CommitError::AlreadyVoted);
        }
        p.vote = Some(vote);
        if vote == Vote::No {
            self.phase = Phase::Aborted;
        } else if self.participants.iter().flatten().all(|p| p.vote == Some(Vote::Yes)) {
            self.phase = Phase::Committed;
        }
        Ok(self.phase)
    }

    /// Aborts a stalled prepare phase once `now` reaches the deadline.
    /// Returns `true` if the transaction was aborted by this call.
    pub fn check_timeout(&mut self, now: u64) -> bool {
        if self.phase == Phase::Preparing && now >= self.deadline {
            self.phase = Phase::Aborted;
            return true;
        }
        false
    }

    /// Aborts the transaction explicitly (before it has committed).
    pub fn abort(&mut self) -> Result<(), CommitError> {
        match self.phase {
            Phase::Init | Phase::Preparing => {
                self.phase = Phase::Aborted;
                Ok(())
            }
            _ => Err(CommitError::WrongPhase),
        }
    }

    /// After an abort, how many yes-voters still need to roll back.
    pub fn pending_rollbacks(&self) -> u32 {
        if self.phase != Phase::Aborted {
            return 0;
        }
        self.participants.iter().flatten().filter(|p| p.vote == Some(Vote::Yes) && !p.rolled_back).count() as u32
    }

    /// The first participant (in registration order) that still has to roll back.
    pub fn next_rollback(&self) -> Option<[u8; 32]> {
        if self.phase != Phase::Aborted {
            return None;
        }
        self.participants
            .iter()
            .flatten()
            .find(|p| p.vote == Some(Vote::Yes) && !p.rolled_back)
            .map(|p| p.id)
    }

    /// Records that `id` has undone its prepared work.
    pub fn acknowledge_rollback(&mut self, id: &[u8; 32]) -> Result<(), CommitError> {
        if self.phase != Phase::Aborted {
            return Err(CommitError::WrongPhase);
        }
        let p = self
            .participants
            .iter_mut()
            .flatten()
            .find(|p| p.id == *id)
            .ok_or(CommitError::UnknownParticipant)?;
        p.rolled_back = true;
        Ok(())
    }
}
