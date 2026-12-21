//! Bounded escalation workflow for disputes (issue #1257).
//!
//! The module deliberately contains no side effects: callers persist the returned
//! state and use the notification records to deliver messages off-chain.

/// Maximum number of escalation levels, including the initial level.
pub const MAX_ESCALATION_LEVEL: u8 = 3;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum EscalationLevel { Initial, Senior, Panel, Emergency }

impl EscalationLevel {
    pub fn number(self) -> u8 { self as u8 }
    pub fn next(self) -> Option<Self> {
        match self { Self::Initial => Some(Self::Senior), Self::Senior => Some(Self::Panel), Self::Panel => Some(Self::Emergency), Self::Emergency => None }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EscalationReason { DeadlineMissed, PartyRequested, ConflictOfInterest, NoDecision }

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EscalationError { AlreadyAtMaximum, DeadlineNotReached, InvalidDeadline, AlreadyClosed }

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EscalationState {
    pub level: EscalationLevel,
    pub deadline: u64,
    pub escalated_at: u64,
    pub closed: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EscalationNotice { pub level: EscalationLevel, pub reason: EscalationReason, pub deadline: u64 }

impl EscalationState {
    pub fn new(now: u64, deadline: u64) -> Result<Self, EscalationError> {
        if deadline < now { return Err(EscalationError::InvalidDeadline); }
        Ok(Self { level: EscalationLevel::Initial, deadline, escalated_at: now, closed: false })
    }

    pub fn can_escalate(&self, now: u64) -> bool { !self.closed && now >= self.deadline && self.level.next().is_some() }

    pub fn escalate(&mut self, now: u64, reason: EscalationReason, next_deadline: u64) -> Result<EscalationNotice, EscalationError> {
        if self.closed { return Err(EscalationError::AlreadyClosed); }
        if now < self.deadline && reason == EscalationReason::DeadlineMissed { return Err(EscalationError::DeadlineNotReached); }
        let level = self.level.next().ok_or(EscalationError::AlreadyAtMaximum)?;
        if next_deadline < now { return Err(EscalationError::InvalidDeadline); }
        self.level = level; self.escalated_at = now; self.deadline = next_deadline;
        Ok(EscalationNotice { level, reason, deadline: next_deadline })
    }

    pub fn close(&mut self) -> Result<(), EscalationError> {
        if self.closed { return Err(EscalationError::AlreadyClosed); }
        self.closed = true; Ok(())
    }
}
