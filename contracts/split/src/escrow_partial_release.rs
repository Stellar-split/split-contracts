//! Bounded partial-release accounting for escrow balances (issue #1248).
//!
//! This helper keeps the accounting for a multi-step escrow release in one
//! place.  Callers can persist the value alongside their invoice and perform
//! the token transfers only after [`PartialEscrow::release`] succeeds.  The
//! operation is deliberately side-effect free with respect to the contract,
//! making it safe to validate the complete release before moving funds.

/// Lifecycle of an escrow that may be released in multiple steps.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PartialReleaseStatus {
    /// No amount has been released yet.
    Open,
    /// At least one, but not all, units have been released.
    PartiallyReleased,
    /// The complete escrow has been released.
    Released,
}

/// Errors returned by partial-release accounting.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PartialReleaseError {
    /// The escrow total or requested amount is not positive.
    InvalidAmount,
    /// The requested amount is larger than the amount still held.
    ExceedsAvailable,
    /// The escrow has already been fully released.
    AlreadyReleased,
}

/// Result of one successful release step.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReleaseStep {
    /// Amount released by this step.
    pub amount: i128,
    /// Amount still held after this step.
    pub remaining: i128,
    /// Whether this step completed the escrow.
    pub completed: bool,
}

/// Accounting state for an escrow released over one or more calls.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PartialEscrow {
    total: i128,
    released: i128,
}

impl PartialEscrow {
    /// Create a new escrow with all funds available for release.
    pub fn new(total: i128) -> Result<Self, PartialReleaseError> {
        if total <= 0 {
            return Err(PartialReleaseError::InvalidAmount);
        }
        Ok(Self { total, released: 0 })
    }

    /// Original escrow amount.
    pub fn total(&self) -> i128 {
        self.total
    }

    /// Amount released across all successful steps.
    pub fn released(&self) -> i128 {
        self.released
    }

    /// Amount that remains held by the escrow.
    pub fn remaining(&self) -> i128 {
        self.total - self.released
    }

    /// Current lifecycle status.
    pub fn status(&self) -> PartialReleaseStatus {
        if self.released == 0 {
            PartialReleaseStatus::Open
        } else if self.released == self.total {
            PartialReleaseStatus::Released
        } else {
            PartialReleaseStatus::PartiallyReleased
        }
    }

    /// Release `amount` and return the resulting accounting step.
    pub fn release(&mut self, amount: i128) -> Result<ReleaseStep, PartialReleaseError> {
        if amount <= 0 {
            return Err(PartialReleaseError::InvalidAmount);
        }
        let remaining = self.remaining();
        if remaining == 0 {
            return Err(PartialReleaseError::AlreadyReleased);
        }
        if amount > remaining {
            return Err(PartialReleaseError::ExceedsAvailable);
        }

        self.released += amount;
        Ok(ReleaseStep {
            amount,
            remaining: self.remaining(),
            completed: self.released == self.total,
        })
    }

    /// Release the entire outstanding balance in one final step.
    pub fn release_remaining(&mut self) -> Result<ReleaseStep, PartialReleaseError> {
        let remaining = self.remaining();
        if remaining == 0 {
            return Err(PartialReleaseError::AlreadyReleased);
        }
        self.release(remaining)
    }
}
