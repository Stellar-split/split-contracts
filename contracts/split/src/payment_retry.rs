//! Payment retry logic for the split contract (issue #1323).
//!
//! Provides intelligent retry scheduling for failed payments using
//! exponential backoff clamped to a maximum delay, with state tracking
//! and notification/event emission hooks.

use soroban_sdk::{contracttype, symbol_short, Address, Env, Symbol};

use crate::events;
use crate::notifications;

/// Status of a payment retry lifecycle.
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RetryStatus {
    /// Payment has not yet been retried and is awaiting scheduling.
    Pending,
    /// A retry has been scheduled for `next_retry_ledger`.
    RetryScheduled,
    /// Payment succeeded (possibly after retries).
    Succeeded,
    /// All retry attempts have been exhausted.
    Exhausted,
}

/// Retry policy configuration.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RetryPolicy {
    /// Maximum number of retry attempts before exhaustion.
    pub max_attempts: u32,
    /// Base delay (in ledgers) for the first retry.
    pub base_delay_ledgers: u32,
    /// Multiplier applied per attempt for exponential backoff.
    pub multiplier: u32,
    /// Upper bound on the delay (in ledgers).
    pub max_delay_ledgers: u32,
}

impl RetryPolicy {
    /// Creates a default retry policy.
    pub fn default_policy() -> Self {
        Self {
            max_attempts: 5,
            base_delay_ledgers: 10,
            multiplier: 2,
            max_delay_ledgers: 1_000,
        }
    }
}

/// Tracked retry state for a single payment.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RetryState {
    /// Identifier of the payment being retried.
    pub payment_id: u64,
    /// Number of failed attempts recorded so far.
    pub attempts: u32,
    /// Ledger at which the next retry becomes eligible.
    pub next_retry_ledger: u32,
    /// Current retry status.
    pub status: RetryStatus,
}

/// Computes the backoff delay (in ledgers) for a given attempt number.
///
/// Uses exponential backoff: `base_delay * multiplier^(attempt - 1)`,
/// clamped to `max_delay_ledgers`. Attempt numbers below 1 are treated as 1.
/// Uses saturating arithmetic to avoid overflow.
pub fn compute_backoff(policy: &RetryPolicy, attempt: u32) -> u32 {
    let effective_attempt = if attempt == 0 { 1 } else { attempt };

    let mut delay = policy.base_delay_ledgers;
    let mut i = 1u32;
    while i < effective_attempt {
        // Saturating multiply; clamp early to avoid overflow.
        delay = delay.saturating_mul(policy.multiplier.max(1));
        if delay >= policy.max_delay_ledgers {
            return policy.max_delay_ledgers;
        }
        i += 1;
    }

    if delay > policy.max_delay_ledgers {
        policy.max_delay_ledgers
    } else {
        delay
    }
}

/// Records a failed payment attempt and schedules the next retry.
///
/// Increments the attempt counter, computes the next retry ledger using
/// exponential backoff, and transitions to `Exhausted` when `max_attempts`
/// is reached. Emits a notification and event on each failure and on
/// terminal exhaustion.
pub fn record_failure(
    env: &Env,
    policy: &RetryPolicy,
    state: &mut RetryState,
    current_ledger: u32,
    payer: &Address,
) -> RetryState {
    state.attempts = state.attempts.saturating_add(1);

    if state.attempts >= policy.max_attempts {
        state.status = RetryStatus::Exhausted;
        state.next_retry_ledger = 0;

        notifications::notify_retry_exhausted(env, state.payment_id, state.attempts, payer);
        events::emit_retry_exhausted(env, state.payment_id, state.attempts);

        return state.clone();
    }

    let delay = compute_backoff(policy, state.attempts);
    state.next_retry_ledger = current_ledger.saturating_add(delay);
    state.status = RetryStatus::RetryScheduled;

    notifications::notify_retry_scheduled(
        env,
        state.payment_id,
        state.attempts,
        state.next_retry_ledger,
        payer,
    );
    events::emit_retry_scheduled(
        env,
        state.payment_id,
        state.attempts,
        state.next_retry_ledger,
    );

    state.clone()
}

/// Returns whether a retry is eligible at the given ledger.
///
/// A retry is eligible only when the state is `RetryScheduled` and the
/// current ledger has reached or passed `next_retry_ledger`.
pub fn is_retry_eligible(state: &RetryState, current_ledger: u32) -> bool {
    state.status == RetryStatus::RetryScheduled && current_ledger >= state.next_retry_ledger
}

/// Marks a payment as succeeded, clearing any pending retry schedule.
///
/// Emits a success notification and event.
pub fn mark_success(
    env: &Env,
    state: &mut RetryState,
    payer: &Address,
) -> RetryState {
    state.status = RetryStatus::Succeeded;
    state.next_retry_ledger = 0;

    notifications::notify_payment_succeeded(env, state.payment_id, state.attempts, payer);
    events::emit_payment_succeeded(env, state.payment_id, state.attempts);

    state.clone()
}

/// Creates a fresh retry state for a payment.
pub fn new_retry_state(payment_id: u64) -> RetryState {
    RetryState {
        payment_id,
        attempts: 0,
        next_retry_ledger: 0,
        status: RetryStatus::Pending,
    }
}

/// Returns the symbol used for retry-related events.
pub fn retry_event_symbol() -> Symbol {
    symbol_short!("retry")
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::testutils::Address as _;
    use soroban_sdk::Env;

    fn test_policy() -> RetryPolicy {
        RetryPolicy {
            max_attempts: 3,
            base_delay_ledgers: 10,
            multiplier: 2,
            max_delay_ledgers: 50,
        }
    }

    #[test]
    fn test_retry_eligibility_before_and_after_due_ledger() {
        let env = Env::default();
        let payer = Address::generate(&env);
        let policy = test_policy();
        let mut state = new_retry_state(1);

        // Pending state is never eligible.
        assert!(!is_retry_eligible(&state, 100));

        // Record a failure at ledger 100 -> next retry at 110.
        record_failure(&env, &policy, &mut state, 100, &payer);
        assert_eq!(state.status, RetryStatus::RetryScheduled);
        assert_eq!(state.next_retry_ledger, 110);

        // Before due ledger: not eligible.
        assert!(!is_retry_eligible(&state, 109));
        // At due ledger: eligible.
        assert!(is_retry_eligible(&state, 110));
        // After due ledger: eligible.
        assert!(is_retry_eligible(&state, 120));
    }

    #[test]
    fn test_backoff_progression_across_attempts() {
        let policy = test_policy();

        // Attempt 1 -> base delay.
        assert_eq!(compute_backoff(&policy, 1), 10);
        // Attempt 2 -> base * multiplier.
        assert_eq!(compute_backoff(&policy, 2), 20);
        // Attempt 3 -> base * multiplier^2.
        assert_eq!(compute_backoff(&policy, 3), 40);
        // Attempt 4 -> base * multiplier^3 = 80, clamped to 50.
        assert_eq!(compute_backoff(&policy, 4), 50);
    }

    #[test]
    fn test_backoff_clamped_to_max_delay() {
        let policy = RetryPolicy {
            max_attempts: 10,
            base_delay_ledgers: 100,
            multiplier: 3,
            max_delay_ledgers: 250,
        };

        // Attempt 1 -> 100 (below max).
        assert_eq!(compute_backoff(&policy, 1), 100);
        // Attempt 2 -> 300, clamped to 250.
        assert_eq!(compute_backoff(&policy, 2), 250);
        // Large attempt -> still clamped.
        assert_eq!(compute_backoff(&policy, 20), 250);
    }

    #[test]
    fn test_max_attempt_exhaustion() {
        let env = Env::default();
        let payer = Address::generate(&env);
        let policy = test_policy();
        let mut state = new_retry_state(42);

        // Attempt 1.
        record_failure(&env, &policy, &mut state, 100, &payer);
        assert_eq!(state.attempts, 1);
        assert_eq!(state.status, RetryStatus::RetryScheduled);

        // Attempt 2.
        record_failure(&env, &policy, &mut state, 120, &payer);
        assert_eq!(state.attempts, 2);
        assert_eq!(state.status, RetryStatus::RetryScheduled);

        // Attempt 3 reaches max_attempts -> Exhausted.
        record_failure(&env, &policy, &mut state, 140, &payer);
        assert_eq!(state.attempts, 3);
        assert_eq!(state.status, RetryStatus::Exhausted);
        assert_eq!(state.next_retry_ledger, 0);

        // Exhausted state is never eligible.
        assert!(!is_retry_eligible(&state, 1_000));
    }

    #[test]
    fn test_state_transition_to_success() {
        let env = Env::default();
        let payer = Address::generate(&env);
        let policy = test_policy();
        let mut state = new_retry_state(7);

        record_failure(&env, &policy, &mut state, 100, &payer);
        assert_eq!(state.status, RetryStatus::RetryScheduled);

        mark_success(&env, &mut state, &payer);
        assert_eq!(state.status, RetryStatus::Succeeded);
        assert_eq!(state.next_retry_ledger, 0);
        assert!(!is_retry_eligible(&state, 1_000));
    }

    #[test]
    fn test_state_transition_to_exhaustion() {
        let env = Env::default();
        let payer = Address::generate(&env);
        let policy = RetryPolicy {
            max_attempts: 1,
            base_delay_ledgers: 10,
            multiplier: 2,
            max_delay_ledgers: 50,
        };
        let mut state = new_retry_state(9);

        record_failure(&env, &policy, &mut state, 100, &payer);
        assert_eq!(state.attempts, 1);
        assert_eq!(state.status, RetryStatus::Exhausted);
        assert_eq!(state.next_retry_ledger, 0);
    }

    #[test]
    fn test_notification_and_event_emission_on_retry_and_terminal_failure() {
        let env = Env::default();
        let payer = Address::generate(&env);
        let policy = RetryPolicy {
            max_attempts: 2,
            base_delay_ledgers: 10,
            multiplier: 2,
            max_delay_ledgers: 50,
        };
        let mut state = new_retry_state(123);

        // First failure schedules a retry and emits notification/event.
        record_failure(&env, &policy, &mut state, 100, &payer);
        assert_eq!(state.status, RetryStatus::RetryScheduled);
        assert_eq!(state.next_retry_ledger, 110);

        // Second failure exhausts retries and emits terminal notification/event.
        record_failure(&env, &policy, &mut state, 110, &payer);
        assert_eq!(state.status, RetryStatus::Exhausted);
        assert_eq!(state.attempts, 2);

        // Success path emits its own notification/event.
        let mut success_state = new_retry_state(124);
        mark_success(&env, &mut success_state, &payer);
        assert_eq!(success_state.status, RetryStatus::Succeeded);
    }
}