//! Bounded lifecycle primitives for recoverable payment payouts.
//!
//! A token transfer that fails during a multi-recipient release must not
//! repeatedly consume transaction budget.  This module deliberately models
//! the retry as data: callers can inspect the state, wait for its deterministic
//! ledger backoff, and distinguish a scheduled retry from a terminal failure.

use soroban_sdk::contracttype;

/// Maximum transfer attempts, including the initial failed transfer.
pub const MAX_PAYMENT_ATTEMPTS: u32 = 5;
/// First retry delay in ledgers (about one minute at five seconds per ledger).
pub const RETRY_BASE_LEDGERS: u32 = 12;
/// Ceiling for one retry delay (about one hour).
pub const RETRY_MAX_BACKOFF_LEDGERS: u32 = 720;

/// Lifecycle for a recoverable payment payout.
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PaymentState {
    /// The payout was recorded but has not yet encountered a transfer failure.
    Initiated,
    /// A transient transfer failure was recorded and a retry is scheduled.
    RetryScheduled,
    /// The recipient transfer completed successfully.
    Completed,
    /// The bounded retry budget was exhausted.
    Failed,
}

/// Persistent retry metadata for a failed recipient payout.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaymentRetry {
    pub amount: i128,
    /// Number of transfer attempts already made, including the initial failure.
    pub attempts: u32,
    /// The first ledger at which another retry may be attempted; zero when terminal.
    pub next_retry_ledger: u32,
    pub state: PaymentState,
}

/// Exponential retry delay for a failed attempt count.
pub fn backoff_ledgers(attempts: u32) -> u32 {
    let shift = attempts.saturating_sub(1).min(16);
    RETRY_BASE_LEDGERS
        .saturating_mul(1u32 << shift)
        .min(RETRY_MAX_BACKOFF_LEDGERS)
}

/// Whether a lifecycle state change is allowed.
pub fn can_transition(from: PaymentState, to: PaymentState) -> bool {
    from == to
        || matches!(
            (from, to),
            (PaymentState::Initiated, PaymentState::RetryScheduled)
                | (PaymentState::Initiated, PaymentState::Completed)
                | (PaymentState::RetryScheduled, PaymentState::RetryScheduled)
                | (PaymentState::RetryScheduled, PaymentState::Completed)
                | (PaymentState::RetryScheduled, PaymentState::Failed)
        )
}

/// Build the next persisted retry record after a failed transfer.
///
/// `previous_attempts` is the number already recorded before the failure. The
/// returned count includes this failure, which keeps the retry budget bounded
/// even when a keeper repeatedly submits recovery transactions.
pub fn after_failure(amount: i128, previous_attempts: u32, current_ledger: u32) -> PaymentRetry {
    let attempts = previous_attempts.saturating_add(1);
    let terminal = attempts >= MAX_PAYMENT_ATTEMPTS;
    PaymentRetry {
        amount,
        attempts,
        next_retry_ledger: if terminal {
            0
        } else {
            current_ledger.saturating_add(backoff_ledgers(attempts))
        },
        state: if terminal {
            PaymentState::Failed
        } else {
            PaymentState::RetryScheduled
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exponential_backoff_is_bounded() {
        assert_eq!(backoff_ledgers(1), RETRY_BASE_LEDGERS);
        assert_eq!(backoff_ledgers(2), RETRY_BASE_LEDGERS * 2);
        assert_eq!(backoff_ledgers(99), RETRY_MAX_BACKOFF_LEDGERS);
    }

    #[test]
    fn terminal_states_cannot_be_reopened() {
        assert!(can_transition(PaymentState::RetryScheduled, PaymentState::Completed));
        assert!(can_transition(PaymentState::RetryScheduled, PaymentState::Failed));
        assert!(!can_transition(PaymentState::Completed, PaymentState::RetryScheduled));
        assert!(!can_transition(PaymentState::Failed, PaymentState::RetryScheduled));
    }

    #[test]
    fn failed_transfers_schedule_then_exhaust_retries() {
        let first = after_failure(500, 0, 100);
        assert_eq!(first.amount, 500);
        assert_eq!(first.attempts, 1);
        assert_eq!(first.next_retry_ledger, 100 + RETRY_BASE_LEDGERS);
        assert_eq!(first.state, PaymentState::RetryScheduled);

        let terminal = after_failure(500, MAX_PAYMENT_ATTEMPTS - 1, 999);
        assert_eq!(terminal.attempts, MAX_PAYMENT_ATTEMPTS);
        assert_eq!(terminal.next_retry_ledger, 0);
        assert_eq!(terminal.state, PaymentState::Failed);
    }
}
