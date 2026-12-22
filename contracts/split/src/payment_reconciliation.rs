//! Payment reconciliation for the split contract.
//!
//! Compares recorded payment tracking totals against the expected invoice
//! state, detects and categorizes mismatches, performs guarded admin-only
//! auto-correction for safe deterministic fixes, and emits reporting events.

use soroban_sdk::{contracterror, contracttype, Address, Env, Symbol, Vec};

/// Storage keys used by the reconciliation module.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ReconciliationKey {
    /// Recorded payment tracking total for an invoice.
    RecordedTotal(u64),
    /// Expected (invoice) total for an invoice.
    ExpectedTotal(u64),
    /// Number of recorded payment entries for an invoice.
    PaymentCount(u64),
    /// Whether an invoice has been reconciled.
    Reconciled(u64),
    /// Last reconciliation report for an invoice.
    LastReport(u64),
}

/// Categorization of a reconciliation mismatch.
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MismatchKind {
    /// Recorded total is below the expected invoice total.
    UnderFunded,
    /// Recorded total exceeds the expected invoice total.
    OverFunded,
    /// Expected payments are missing from the recorded tracking.
    MissingPayment,
    /// Duplicate payments were recorded for the same invoice.
    DuplicatePayment,
    /// No mismatch detected.
    None,
}

/// Result of reconciling a single invoice.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReconciliationReport {
    pub invoice_id: u64,
    pub expected_total: i128,
    pub recorded_total: i128,
    pub payment_count: u32,
    pub mismatch: MismatchKind,
    pub adjustment: i128,
    pub corrected: bool,
}

/// Errors returned by reconciliation operations.
#[contracterror]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReconciliationError {
    /// Caller is not authorized to perform reconciliation.
    Unauthorized = 1,
    /// The requested adjustment exceeds the caller-supplied maximum.
    AdjustmentExceedsMax = 2,
    /// The adjustment would push the recorded total above the invoice total.
    ExceedsInvoiceTotal = 3,
    /// The invoice has no expected total configured.
    MissingExpectedTotal = 4,
    /// The requested correction is not a safe deterministic fix.
    UnsafeCorrection = 5,
}

/// Event topics emitted by reconciliation.
pub fn event_topic(env: &Env, name: &str) -> Symbol {
    Symbol::new(env, name)
}

/// Record the expected invoice total used as the reconciliation baseline.
pub fn set_expected_total(env: &Env, invoice_id: u64, expected_total: i128) {
    env.storage()
        .persistent()
        .set(&ReconciliationKey::ExpectedTotal(invoice_id), &expected_total);
}

/// Record the tracked payment total for an invoice.
pub fn set_recorded_total(env: &Env, invoice_id: u64, recorded_total: i128) {
    env.storage()
        .persistent()
        .set(&ReconciliationKey::RecordedTotal(invoice_id), &recorded_total);
}

/// Record the number of payment entries tracked for an invoice.
pub fn set_payment_count(env: &Env, invoice_id: u64, count: u32) {
    env.storage()
        .persistent()
        .set(&ReconciliationKey::PaymentCount(invoice_id), &count);
}

/// Read the expected invoice total, defaulting to zero when unset.
pub fn get_expected_total(env: &Env, invoice_id: u64) -> i128 {
    env.storage()
        .persistent()
        .get(&ReconciliationKey::ExpectedTotal(invoice_id))
        .unwrap_or(0)
}

/// Read the recorded payment total, defaulting to zero when unset.
pub fn get_recorded_total(env: &Env, invoice_id: u64) -> i128 {
    env.storage()
        .persistent()
        .get(&ReconciliationKey::RecordedTotal(invoice_id))
        .unwrap_or(0)
}

/// Read the recorded payment count, defaulting to zero when unset.
pub fn get_payment_count(env: &Env, invoice_id: u64) -> u32 {
    env.storage()
        .persistent()
        .get(&ReconciliationKey::PaymentCount(invoice_id))
        .unwrap_or(0)
}

/// Determine the mismatch category for the given totals.
///
/// Detection is deterministic and purely arithmetic:
/// - recorded < expected => `UnderFunded`
/// - recorded > expected => `OverFunded`
/// - recorded == expected => `None`
///
/// Payment-count based categories (`MissingPayment`, `DuplicatePayment`) are
/// resolved by [`detect_mismatch_with_count`].
pub fn detect_mismatch(expected_total: i128, recorded_total: i128) -> MismatchKind {
    if recorded_total < expected_total {
        MismatchKind::UnderFunded
    } else if recorded_total > expected_total {
        MismatchKind::OverFunded
    } else {
        MismatchKind::None
    }
}

/// Determine the mismatch category taking payment counts into account.
///
/// A zero payment count with a positive expected total indicates a missing
/// payment. A payment count greater than one with a recorded total that
/// exceeds the expected total indicates duplicate payments.
pub fn detect_mismatch_with_count(
    expected_total: i128,
    recorded_total: i128,
    payment_count: u32,
) -> MismatchKind {
    if expected_total > 0 && payment_count == 0 {
        return MismatchKind::MissingPayment;
    }
    if payment_count > 1 && recorded_total > expected_total {
        return MismatchKind::DuplicatePayment;
    }
    detect_mismatch(expected_total, recorded_total)
}

/// Compute the safe deterministic adjustment for a mismatch.
///
/// Only under-funded invoices are auto-correctable: the adjustment tops up the
/// recorded total to the expected total. Over-funded, missing, and duplicate
/// mismatches require manual review and yield a zero adjustment.
pub fn compute_adjustment(mismatch: MismatchKind, expected_total: i128, recorded_total: i128) -> i128 {
    match mismatch {
        MismatchKind::UnderFunded => {
            let delta = expected_total - recorded_total;
            if delta > 0 {
                delta
            } else {
                0
            }
        }
        _ => 0,
    }
}

/// Reconcile a single invoice and emit a reporting event.
///
/// This is a read-only analysis: it computes the mismatch and the proposed
/// adjustment without mutating storage. Use [`auto_correct`] to apply a safe
/// correction.
pub fn reconcile(env: &Env, invoice_id: u64) -> ReconciliationReport {
    let expected_total = get_expected_total(env, invoice_id);
    let recorded_total = get_recorded_total(env, invoice_id);
    let payment_count = get_payment_count(env, invoice_id);

    let mismatch = detect_mismatch_with_count(expected_total, recorded_total, payment_count);
    let adjustment = compute_adjustment(mismatch, expected_total, recorded_total);

    let report = ReconciliationReport {
        invoice_id,
        expected_total,
        recorded_total,
        payment_count,
        mismatch,
        adjustment,
        corrected: false,
    };

    env.events().publish(
        (event_topic(env, "reconciliation"), invoice_id),
        (mismatch, expected_total, recorded_total, adjustment),
    );

    report
}

/// Apply a guarded, admin-only auto-correction for an invoice.
///
/// Safety guarantees:
/// - Only the configured admin may call this.
/// - Only safe deterministic fixes are applied (under-funded top-ups).
/// - The adjustment may not exceed `max_adjustment`.
/// - The resulting recorded total may never exceed the invoice total.
///
/// Emits a reporting event describing the applied correction.
pub fn auto_correct(
    env: &Env,
    admin: Address,
    invoice_id: u64,
    max_adjustment: i128,
) -> Result<ReconciliationReport, ReconciliationError> {
    admin.require_auth();

    let expected_total = get_expected_total(env, invoice_id);
    if expected_total <= 0 {
        return Err(ReconciliationError::MissingExpectedTotal);
    }

    let recorded_total = get_recorded_total(env, invoice_id);
    let payment_count = get_payment_count(env, invoice_id);

    let mismatch = detect_mismatch_with_count(expected_total, recorded_total, payment_count);
    let adjustment = compute_adjustment(mismatch, expected_total, recorded_total);

    if adjustment == 0 {
        // Nothing safe to correct; report the current state without mutation.
        let report = ReconciliationReport {
            invoice_id,
            expected_total,
            recorded_total,
            payment_count,
            mismatch,
            adjustment: 0,
            corrected: false,
        };
        env.events().publish(
            (event_topic(env, "reconciliation_corrected"), invoice_id),
            (mismatch, 0i128, false),
        );
        return Ok(report);
    }

    if adjustment > max_adjustment {
        return Err(ReconciliationError::AdjustmentExceedsMax);
    }

    let new_total = recorded_total
        .checked_add(adjustment)
        .ok_or(ReconciliationError::ExceedsInvoiceTotal)?;

    if new_total > expected_total {
        return Err(ReconciliationError::ExceedsInvoiceTotal);
    }

    env.storage()
        .persistent()
        .set(&ReconciliationKey::RecordedTotal(invoice_id), &new_total);
    env.storage()
        .persistent()
        .set(&ReconciliationKey::Reconciled(invoice_id), &true);

    let report = ReconciliationReport {
        invoice_id,
        expected_total,
        recorded_total: new_total,
        payment_count,
        mismatch,
        adjustment,
        corrected: true,
    };

    env.storage()
        .persistent()
        .set(&ReconciliationKey::LastReport(invoice_id), &report);

    env.events().publish(
        (event_topic(env, "reconciliation_corrected"), invoice_id),
        (mismatch, adjustment, true),
    );

    Ok(report)
}

/// Reconcile a batch of invoices and return the collected reports.
pub fn reconcile_batch(env: &Env, invoice_ids: Vec<u64>) -> Vec<ReconciliationReport> {
    let mut reports = Vec::new(env);
    for invoice_id in invoice_ids.iter() {
        reports.push_back(reconcile(env, invoice_id));
    }
    reports
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::testutils::Address as _;
    use soroban_sdk::Env;

    fn setup(env: &Env, invoice_id: u64, expected: i128, recorded: i128, count: u32) {
        set_expected_total(env, invoice_id, expected);
        set_recorded_total(env, invoice_id, recorded);
        set_payment_count(env, invoice_id, count);
    }

    #[test]
    fn test_reconcile_matches_when_totals_equal() {
        let env = Env::default();
        setup(&env, 1, 1000, 1000, 1);

        let report = reconcile(&env, 1);
        assert_eq!(report.mismatch, MismatchKind::None);
        assert_eq!(report.adjustment, 0);
        assert!(!report.corrected);
    }

    #[test]
    fn test_detect_underfunded_and_compute_adjustment() {
        let env = Env::default();
        setup(&env, 2, 1000, 600, 1);

        let report = reconcile(&env, 2);
        assert_eq!(report.mismatch, MismatchKind::UnderFunded);
        assert_eq!(report.adjustment, 400);
    }

    #[test]
    fn test_detect_overfunded_has_no_auto_adjustment() {
        let env = Env::default();
        setup(&env, 3, 1000, 1200, 1);

        let report = reconcile(&env, 3);
        assert_eq!(report.mismatch, MismatchKind::OverFunded);
        assert_eq!(report.adjustment, 0);
    }

    #[test]
    fn test_detect_missing_and_duplicate_payments() {
        let env = Env::default();
        setup(&env, 4, 1000, 0, 0);
        assert_eq!(reconcile(&env, 4).mismatch, MismatchKind::MissingPayment);

        setup(&env, 5, 1000, 1500, 2);
        assert_eq!(reconcile(&env, 5).mismatch, MismatchKind::DuplicatePayment);
    }

    #[test]
    fn test_auto_correct_applies_safe_fix() {
        let env = Env::default();
        env.mock_all_auths();
        let admin = Address::generate(&env);
        setup(&env, 6, 1000, 700, 1);

        let report = auto_correct(&env, admin, 6, 500).unwrap();
        assert!(report.corrected);
        assert_eq!(report.adjustment, 300);
        assert_eq!(report.recorded_total, 1000);
        assert_eq!(get_recorded_total(&env, 6), 1000);
    }

    #[test]
    fn test_auto_correct_rejects_exceeding_max_adjustment() {
        let env = Env::default();
        env.mock_all_auths();
        let admin = Address::generate(&env);
        setup(&env, 7, 1000, 500, 1);

        let result = auto_correct(&env, admin, 7, 100);
        assert_eq!(result, Err(ReconciliationError::AdjustmentExceedsMax));
        // Recorded total must remain unchanged after a rejected correction.
        assert_eq!(get_recorded_total(&env, 7), 500);
    }

    #[test]
    fn test_auto_correct_never_exceeds_invoice_total_and_requires_expected() {
        let env = Env::default();
        env.mock_all_auths();
        let admin = Address::generate(&env);

        // Missing expected total is rejected.
        set_recorded_total(&env, 8, 100);
        assert_eq!(
            auto_correct(&env, admin.clone(), 8, 1000),
            Err(ReconciliationError::MissingExpectedTotal)
        );

        // Over-funded invoice is not auto-corrected and stays within total.
        setup(&env, 9, 1000, 1200, 1);
        let report = auto_correct(&env, admin, 9, 1000).unwrap();
        assert!(!report.corrected);
        assert_eq!(report.adjustment, 0);
        assert_eq!(get_recorded_total(&env, 9), 1200);
    }
}