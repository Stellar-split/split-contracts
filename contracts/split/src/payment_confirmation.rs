#![allow(dead_code)]
//! Payment confirmation state management (issue #1326).
//!
//! Tracks the confirmation lifecycle for a payment identified by
//! `(invoice_id, nonce)`. Each confirmation progresses through:
//!
//!   `Pending` → `Confirmed`  (success path)
//!   `Pending` → `Failed`     (after MAX_CONFIRMATION_ATTEMPTS failures)
//!   `Pending` → `Expired`    (caller-driven expiry)
//!
//! Storage key: `(symbol_short!("pc_conf"), invoice_id, nonce)` in persistent
//! storage, matching the tuple-key convention used elsewhere in this crate.

use soroban_sdk::{contracttype, symbol_short, Address, Env, Symbol};

// ── Constants ────────────────────────────────────────────────────────────────

/// Maximum number of confirmation attempts before a confirmation is marked
/// `Failed` permanently.
pub const MAX_CONFIRMATION_ATTEMPTS: u32 = 3;

/// Validity window in seconds. Confirmations older than this relative to the
/// ledger timestamp at the time of the check are considered expired.
pub const CONFIRMATION_EXPIRY_SECS: u64 = 3600;

// ── Types ────────────────────────────────────────────────────────────────────

/// Lifecycle state of a payment confirmation.
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConfirmationState {
    /// Awaiting confirmation; not yet succeeded, failed, or expired.
    Pending,
    /// Successfully confirmed by the confirming party.
    Confirmed,
    /// All retry attempts exhausted without a successful confirmation.
    Failed,
    /// Confirmation window closed before success was recorded.
    Expired,
}

/// Persistent record for a single payment confirmation attempt.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaymentConfirmation {
    /// The invoice this confirmation belongs to.
    pub invoice_id: u64,
    /// Address of the payer who initiated the payment.
    pub payer: Address,
    /// Payment amount in the smallest token unit.
    pub amount: i128,
    /// Caller-supplied nonce that uniquely identifies this confirmation
    /// within the invoice. Prevents duplicate-confirmation attacks.
    pub nonce: u64,
    /// Current lifecycle state.
    pub state: ConfirmationState,
    /// Ledger timestamp (seconds) at which this confirmation was created.
    pub created_at: u64,
    /// Ledger timestamp (seconds) at which the confirmation was successfully
    /// confirmed. `0` when the confirmation has not yet been confirmed.
    pub confirmed_at: u64,
    /// Number of failed confirmation attempts recorded so far.
    pub attempts: u32,
}

// ── Storage key ──────────────────────────────────────────────────────────────

/// Persistent storage key for a `PaymentConfirmation`.
///
/// The tuple `(symbol, invoice_id, nonce)` is unique per confirmation within
/// the contract, matching the crate-wide tuple-key convention.
pub fn confirmation_key(invoice_id: u64, nonce: u64) -> (Symbol, u64, u64) {
    (symbol_short!("pc_conf"), invoice_id, nonce)
}

// ── Core operations ──────────────────────────────────────────────────────────

/// Create and persist a new `Pending` confirmation.
///
/// # Panics
///
/// - If `amount` is not strictly positive (`amount > 0`).
/// - If a confirmation for `(invoice_id, nonce)` already exists (duplicate
///   nonce reuse attack).
pub fn create_confirmation(
    env: &Env,
    invoice_id: u64,
    payer: &Address,
    amount: i128,
    nonce: u64,
) -> PaymentConfirmation {
    assert!(
        amount > 0,
        "payment_confirmation: amount must be positive, got {}",
        amount
    );

    let key = confirmation_key(invoice_id, nonce);
    assert!(
        !env.storage().persistent().has(&key),
        "payment_confirmation: nonce {} already used for invoice {}",
        nonce,
        invoice_id
    );

    let confirmation = PaymentConfirmation {
        invoice_id,
        payer: payer.clone(),
        amount,
        nonce,
        state: ConfirmationState::Pending,
        created_at: env.ledger().timestamp(),
        confirmed_at: 0,
        attempts: 0,
    };

    env.storage().persistent().set(&key, &confirmation);
    confirmation
}

/// Mark an existing `Pending` confirmation as `Confirmed`.
///
/// Sets `confirmed_at` to the current ledger timestamp and transitions the
/// state to `Confirmed`.
///
/// # Panics
///
/// - If no confirmation exists for `(invoice_id, nonce)`.
/// - If the confirmation is already `Confirmed` or `Expired`.
/// - If `attempts` has already reached `MAX_CONFIRMATION_ATTEMPTS` (the
///   confirmation was exhausted and should be `Failed`).
pub fn confirm_payment(env: &Env, invoice_id: u64, nonce: u64) -> PaymentConfirmation {
    let key = confirmation_key(invoice_id, nonce);
    let mut confirmation: PaymentConfirmation = env
        .storage()
        .persistent()
        .get(&key)
        .unwrap_or_else(|| panic!(
            "payment_confirmation: no confirmation found for invoice {} nonce {}",
            invoice_id, nonce
        ));

    assert!(
        confirmation.state != ConfirmationState::Confirmed,
        "payment_confirmation: confirmation for invoice {} nonce {} is already Confirmed",
        invoice_id,
        nonce
    );
    assert!(
        confirmation.state != ConfirmationState::Expired,
        "payment_confirmation: confirmation for invoice {} nonce {} has Expired and cannot be confirmed",
        invoice_id,
        nonce
    );
    assert!(
        confirmation.attempts < MAX_CONFIRMATION_ATTEMPTS,
        "payment_confirmation: confirmation for invoice {} nonce {} has exhausted all {} attempts",
        invoice_id,
        nonce,
        MAX_CONFIRMATION_ATTEMPTS
    );

    confirmation.state = ConfirmationState::Confirmed;
    confirmation.confirmed_at = env.ledger().timestamp();

    env.storage().persistent().set(&key, &confirmation);
    confirmation
}

/// Record a failed confirmation attempt.
///
/// Increments `attempts`. When `attempts` reaches `MAX_CONFIRMATION_ATTEMPTS`
/// the state is set to `Failed`; otherwise it stays `Pending`.
///
/// # Panics
///
/// - If no confirmation exists for `(invoice_id, nonce)`.
pub fn fail_confirmation(env: &Env, invoice_id: u64, nonce: u64) -> PaymentConfirmation {
    let key = confirmation_key(invoice_id, nonce);
    let mut confirmation: PaymentConfirmation = env
        .storage()
        .persistent()
        .get(&key)
        .unwrap_or_else(|| panic!(
            "payment_confirmation: no confirmation found for invoice {} nonce {}",
            invoice_id, nonce
        ));

    confirmation.attempts = confirmation.attempts.saturating_add(1);

    if confirmation.attempts >= MAX_CONFIRMATION_ATTEMPTS {
        confirmation.state = ConfirmationState::Failed;
    }
    // State stays Pending until the attempt budget is exhausted.

    env.storage().persistent().set(&key, &confirmation);
    confirmation
}

/// Expire a `Pending` confirmation.
///
/// Only a `Pending` confirmation may be expired. `Failed` confirmations are
/// silently left in their terminal state (already not confirmable).
///
/// # Panics
///
/// - If no confirmation exists for `(invoice_id, nonce)`.
/// - If the confirmation is already `Confirmed` (a confirmed payment cannot
///   be retroactively expired).
pub fn expire_confirmation(env: &Env, invoice_id: u64, nonce: u64) -> PaymentConfirmation {
    let key = confirmation_key(invoice_id, nonce);
    let mut confirmation: PaymentConfirmation = env
        .storage()
        .persistent()
        .get(&key)
        .unwrap_or_else(|| panic!(
            "payment_confirmation: no confirmation found for invoice {} nonce {}",
            invoice_id, nonce
        ));

    assert!(
        confirmation.state != ConfirmationState::Confirmed,
        "payment_confirmation: cannot expire a Confirmed confirmation (invoice {} nonce {})",
        invoice_id,
        nonce
    );

    // Only transition Pending → Expired; Failed stays Failed.
    if confirmation.state == ConfirmationState::Pending {
        confirmation.state = ConfirmationState::Expired;
        env.storage().persistent().set(&key, &confirmation);
    }

    confirmation
}

// ── Query helpers ─────────────────────────────────────────────────────────────

/// Return the stored confirmation, or `None` if it does not exist.
pub fn get_confirmation(
    env: &Env,
    invoice_id: u64,
    nonce: u64,
) -> Option<PaymentConfirmation> {
    env.storage()
        .persistent()
        .get(&confirmation_key(invoice_id, nonce))
}

/// Return `true` iff a `Confirmed` confirmation exists for
/// `(invoice_id, nonce)`.
pub fn is_confirmed(env: &Env, invoice_id: u64, nonce: u64) -> bool {
    get_confirmation(env, invoice_id, nonce)
        .map(|c| c.state == ConfirmationState::Confirmed)
        .unwrap_or(false)
}

/// Verify that a stored confirmation matches the supplied `payer` and `amount`
/// and that its state is `Confirmed`.
///
/// Returns `false` for any mismatch (missing entry, wrong payer, wrong amount,
/// or non-Confirmed state) without panicking, so callers can branch on the
/// result.
pub fn verify_confirmation(
    env: &Env,
    invoice_id: u64,
    nonce: u64,
    payer: &Address,
    amount: i128,
) -> bool {
    match get_confirmation(env, invoice_id, nonce) {
        Some(c) => {
            c.state == ConfirmationState::Confirmed && c.payer == *payer && c.amount == amount
        }
        None => false,
    }
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::Env;

    // Helper: returns a fresh Env with a contract context and a generated
    // address. All auth checks are bypassed.
    fn setup() -> (Env, Address) {
        let env = Env::default();
        env.mock_all_auths();
        // `Address::generate` requires the `testutils` feature.
        let payer = Address::generate(&env);
        (env, payer)
    }

    // ── test_create_and_confirm_payment ───────────────────────────────────────

    #[test]
    fn test_create_and_confirm_payment() {
        let (env, payer) = setup();

        env.ledger().set_timestamp(1_000);
        let invoice_id = 42u64;
        let nonce = 1u64;
        let amount = 500i128;

        let created = create_confirmation(&env, invoice_id, &payer, amount, nonce);
        assert_eq!(created.state, ConfirmationState::Pending);
        assert_eq!(created.confirmed_at, 0);

        env.ledger().set_timestamp(1_100);
        let confirmed = confirm_payment(&env, invoice_id, nonce);

        assert_eq!(confirmed.state, ConfirmationState::Confirmed);
        assert_eq!(confirmed.confirmed_at, 1_100);
        assert_eq!(confirmed.invoice_id, invoice_id);
        assert_eq!(confirmed.payer, payer);
        assert_eq!(confirmed.amount, amount);
        assert_eq!(confirmed.nonce, nonce);
    }

    // ── test_confirm_already_confirmed_panics ─────────────────────────────────

    #[test]
    #[should_panic(expected = "already Confirmed")]
    fn test_confirm_already_confirmed_panics() {
        let (env, payer) = setup();

        let invoice_id = 10u64;
        let nonce = 2u64;

        create_confirmation(&env, invoice_id, &payer, 100, nonce);
        confirm_payment(&env, invoice_id, nonce);
        // Second confirm must panic.
        confirm_payment(&env, invoice_id, nonce);
    }

    // ── test_fail_increments_attempts ─────────────────────────────────────────

    #[test]
    fn test_fail_increments_attempts() {
        let (env, payer) = setup();

        let invoice_id = 7u64;
        let nonce = 3u64;

        create_confirmation(&env, invoice_id, &payer, 200, nonce);

        // First two failures keep state Pending.
        let after_1 = fail_confirmation(&env, invoice_id, nonce);
        assert_eq!(after_1.attempts, 1);
        assert_eq!(after_1.state, ConfirmationState::Pending);

        let after_2 = fail_confirmation(&env, invoice_id, nonce);
        assert_eq!(after_2.attempts, 2);
        assert_eq!(after_2.state, ConfirmationState::Pending);

        // Third failure exhausts the budget → Failed.
        let after_3 = fail_confirmation(&env, invoice_id, nonce);
        assert_eq!(after_3.attempts, MAX_CONFIRMATION_ATTEMPTS);
        assert_eq!(after_3.state, ConfirmationState::Failed);
    }

    // ── test_expire_pending_confirmation ──────────────────────────────────────

    #[test]
    fn test_expire_pending_confirmation() {
        let (env, payer) = setup();

        let invoice_id = 99u64;
        let nonce = 4u64;

        env.ledger().set_timestamp(500);
        create_confirmation(&env, invoice_id, &payer, 50, nonce);

        // Advance ledger past the expiry window.
        env.ledger().set_timestamp(500 + CONFIRMATION_EXPIRY_SECS + 1);
        let expired = expire_confirmation(&env, invoice_id, nonce);

        assert_eq!(expired.state, ConfirmationState::Expired);
    }

    // ── test_verify_confirmation_checks_payer_and_amount ──────────────────────

    #[test]
    fn test_verify_confirmation_checks_payer_and_amount() {
        let (env, payer) = setup();
        let other_payer = Address::generate(&env);

        let invoice_id = 55u64;
        let nonce = 5u64;
        let amount = 1_000i128;

        create_confirmation(&env, invoice_id, &payer, amount, nonce);
        confirm_payment(&env, invoice_id, nonce);

        // Correct payer and amount → true.
        assert!(verify_confirmation(&env, invoice_id, nonce, &payer, amount));

        // Wrong payer → false.
        assert!(!verify_confirmation(&env, invoice_id, nonce, &other_payer, amount));

        // Wrong amount → false.
        assert!(!verify_confirmation(&env, invoice_id, nonce, &payer, amount + 1));

        // Wrong payer and wrong amount → false.
        assert!(!verify_confirmation(&env, invoice_id, nonce, &other_payer, amount - 1));

        // Non-existent nonce → false.
        assert!(!verify_confirmation(&env, invoice_id, nonce + 1, &payer, amount));
    }

    // ── test_duplicate_nonce_panics ───────────────────────────────────────────

    #[test]
    #[should_panic(expected = "nonce")]
    fn test_duplicate_nonce_panics() {
        let (env, payer) = setup();

        let invoice_id = 1u64;
        let nonce = 6u64;

        create_confirmation(&env, invoice_id, &payer, 300, nonce);
        // Same invoice_id + nonce must panic.
        create_confirmation(&env, invoice_id, &payer, 300, nonce);
    }
}
