//! Release gates for escrow-backed invoices.
//!
//! The contract has several release paths, so the conditions are evaluated in
//! one small, deterministic helper instead of being reimplemented by each
//! caller.  The helper is deliberately side-effect free; callers decide how
//! to persist the result and transfer funds.

use soroban_sdk::BytesN;

/// A condition that must be satisfied before escrow may be released.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ReleaseCondition {
    /// No additional gate.
    Immediate,
    /// The ledger sequence must have reached this value.
    AfterLedger(u32),
    /// The ledger timestamp must have reached this value.
    AtTimestamp(u64),
    /// The invoice must have collected at least this amount.
    FundedAmount(i128),
    /// A caller must provide the preimage whose hash is stored here.
    Preimage(BytesN<32>),
}

/// Values observed when a release is checked.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReleaseContext {
    pub ledger: u32,
    pub timestamp: u64,
    pub funded: i128,
    pub preimage_hash: Option<BytesN<32>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReleaseConditionError {
    InvalidThreshold,
    NotMet,
}

/// Returns whether `condition` is satisfied by `context`.
pub fn is_met(condition: &ReleaseCondition, context: &ReleaseContext) -> bool {
    match condition {
        ReleaseCondition::Immediate => true,
        ReleaseCondition::AfterLedger(ledger) => context.ledger >= *ledger,
        ReleaseCondition::AtTimestamp(timestamp) => context.timestamp >= *timestamp,
        ReleaseCondition::FundedAmount(amount) => *amount >= 0 && context.funded >= *amount,
        ReleaseCondition::Preimage(expected) => context
            .preimage_hash
            .as_ref()
            .map(|actual| actual == expected)
            .unwrap_or(false),
    }
}

/// Validate a condition and return a release-ready result.
pub fn check(condition: &ReleaseCondition, context: &ReleaseContext) -> Result<(), ReleaseConditionError> {
    if let ReleaseCondition::FundedAmount(amount) = condition {
        if *amount < 0 {
            return Err(ReleaseConditionError::InvalidThreshold);
        }
    }
    if is_met(condition, context) {
        Ok(())
    } else {
        Err(ReleaseConditionError::NotMet)
    }
}

/// Alias used by release callers that only need a boolean gate.
pub fn can_release(condition: &ReleaseCondition, context: &ReleaseContext) -> bool {
    is_met(condition, context)
}
