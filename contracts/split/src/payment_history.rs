//! Payment history log, status updates, and query support (issue #1327).
//!
//! This module complements `payment_tracking.rs` (which owns the core
//! tracker/milestone logic) with three additional capabilities:
//!
//! - **History log** — a bounded, append-only ring of [`PaymentHistoryEntry`]
//!   records keyed per invoice. When the log reaches [`MAX_HISTORY_ENTRIES`]
//!   the oldest entry is dropped to make room.
//! - **Status updates** — a lightweight [`PaymentStatusUpdate`] snapshot
//!   computed whenever a payment amount changes, holding the percentage paid
//!   in basis points and a completion flag.
//! - **Query support** — helpers to filter the history by event kind or by
//!   minimum timestamp, and a fast path to read the completion percentage.

#![allow(dead_code)]

use soroban_sdk::{contracttype, symbol_short, Address, Env, Symbol, Vec};

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

/// Maximum number of history entries retained per invoice. Older entries are
/// evicted (from the front) when this limit is exceeded.
pub const MAX_HISTORY_ENTRIES: u32 = 100;

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

/// The kind of event recorded in a [`PaymentHistoryEntry`].
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PaymentEventKind {
    /// A payment amount was recorded against the invoice.
    PaymentRecorded,
    /// A payment milestone threshold was crossed.
    MilestoneReached,
    /// A payment milestone was explicitly settled by the creator.
    MilestoneSettled,
    /// The invoice reached full payment (total_paid >= total_due).
    PaymentCompleted,
}

/// One entry in the per-invoice history log.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaymentHistoryEntry {
    /// The invoice this entry belongs to.
    pub invoice_id: u64,
    /// What kind of event occurred.
    pub kind: PaymentEventKind,
    /// The recipient involved in the event, if applicable.
    pub recipient: Option<Address>,
    /// The amount associated with the event (0 when not applicable).
    pub amount: i128,
    /// Ledger timestamp at the time of the event.
    pub timestamp: u64,
    /// Monotonically increasing counter scoped to this invoice, starting at 0.
    pub sequence: u32,
}

/// A lightweight payment-progress snapshot for one invoice.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaymentStatusUpdate {
    pub invoice_id: u64,
    /// Cumulative amount paid so far.
    pub total_paid: i128,
    /// Total amount due for the invoice.
    pub total_due: i128,
    /// Percentage paid expressed in basis points (0–10 000), capped at 10 000.
    pub percent_bps: u32,
    /// Ledger timestamp of the most recent status update.
    pub last_updated: u64,
    /// True when `total_paid >= total_due`.
    pub is_complete: bool,
}

// ---------------------------------------------------------------------------
// Storage key helpers
// ---------------------------------------------------------------------------

/// Persistent storage key for the history log of `invoice_id`.
fn history_key(invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("ph_hist"), invoice_id)
}

/// Persistent storage key for the status snapshot of `invoice_id`.
fn status_key(invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("ph_stat"), invoice_id)
}

/// Persistent storage key for the sequence counter of `invoice_id`.
fn seq_key(invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("ph_seq"), invoice_id)
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

/// Load the current sequence counter for `invoice_id` (0 if not set).
fn load_sequence(env: &Env, invoice_id: u64) -> u32 {
    env.storage()
        .persistent()
        .get(&seq_key(invoice_id))
        .unwrap_or(0u32)
}

/// Persist the sequence counter for `invoice_id`.
fn store_sequence(env: &Env, invoice_id: u64, seq: u32) {
    env.storage()
        .persistent()
        .set(&seq_key(invoice_id), &seq);
}

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

/// Append a new [`PaymentHistoryEntry`] to the invoice's history log.
///
/// If the log already contains [`MAX_HISTORY_ENTRIES`] entries the oldest
/// entry (index 0) is dropped before the new one is appended, keeping the
/// log size bounded.
///
/// The sequence number is loaded from storage, assigned to the entry, and
/// then incremented and stored back atomically with the new log.
pub fn log_payment_event(
    env: &Env,
    invoice_id: u64,
    kind: PaymentEventKind,
    recipient: Option<Address>,
    amount: i128,
) {
    let mut history: Vec<PaymentHistoryEntry> = env
        .storage()
        .persistent()
        .get(&history_key(invoice_id))
        .unwrap_or_else(|| Vec::new(env));

    let sequence = load_sequence(env, invoice_id);

    let entry = PaymentHistoryEntry {
        invoice_id,
        kind,
        recipient,
        amount,
        timestamp: env.ledger().timestamp(),
        sequence,
    };

    // Evict the oldest entry when the cap is reached.
    if history.len() >= MAX_HISTORY_ENTRIES {
        // Rebuild the vec without the first element.
        let mut trimmed: Vec<PaymentHistoryEntry> = Vec::new(env);
        for i in 1..history.len() {
            trimmed.push_back(history.get(i).unwrap());
        }
        history = trimmed;
    }

    history.push_back(entry);

    env.storage()
        .persistent()
        .set(&history_key(invoice_id), &history);

    // Increment and persist the sequence counter.
    store_sequence(env, invoice_id, sequence.saturating_add(1));
}

/// Record a payment-progress snapshot for `invoice_id`.
///
/// `percent_bps` is computed as `total_paid * 10_000 / total_due`, capped at
/// 10 000. `is_complete` is set when `total_paid >= total_due`.
pub fn update_status(env: &Env, invoice_id: u64, total_paid: i128, total_due: i128) {
    let percent_bps: u32 = if total_due <= 0 || total_paid <= 0 {
        0
    } else if total_paid >= total_due {
        10_000
    } else {
        let bps = total_paid.saturating_mul(10_000) / total_due;
        // Saturate at 10_000 (defensive — the branch above already handles
        // total_paid >= total_due, but guard against rounding edge cases).
        bps.min(10_000) as u32
    };

    let status = PaymentStatusUpdate {
        invoice_id,
        total_paid,
        total_due,
        percent_bps,
        last_updated: env.ledger().timestamp(),
        is_complete: total_paid >= total_due,
    };

    env.storage()
        .persistent()
        .set(&status_key(invoice_id), &status);
}

/// Return the full history log for `invoice_id`, or an empty vec if none exists.
pub fn get_history(env: &Env, invoice_id: u64) -> Vec<PaymentHistoryEntry> {
    env.storage()
        .persistent()
        .get(&history_key(invoice_id))
        .unwrap_or_else(|| Vec::new(env))
}

/// Return the latest [`PaymentStatusUpdate`] for `invoice_id`, or `None`.
pub fn get_status(env: &Env, invoice_id: u64) -> Option<PaymentStatusUpdate> {
    env.storage().persistent().get(&status_key(invoice_id))
}

/// Return every history entry for `invoice_id` whose `kind` matches `kind`.
pub fn query_history_by_kind(
    env: &Env,
    invoice_id: u64,
    kind: PaymentEventKind,
) -> Vec<PaymentHistoryEntry> {
    let history = get_history(env, invoice_id);
    let mut result: Vec<PaymentHistoryEntry> = Vec::new(env);
    for entry in history.iter() {
        if entry.kind == kind {
            result.push_back(entry);
        }
    }
    result
}

/// Return every history entry for `invoice_id` whose `timestamp` is at or
/// after `since_timestamp`.
pub fn query_history_since(
    env: &Env,
    invoice_id: u64,
    since_timestamp: u64,
) -> Vec<PaymentHistoryEntry> {
    let history = get_history(env, invoice_id);
    let mut result: Vec<PaymentHistoryEntry> = Vec::new(env);
    for entry in history.iter() {
        if entry.timestamp >= since_timestamp {
            result.push_back(entry);
        }
    }
    result
}

/// Return `percent_bps` from the stored status snapshot, or `0` if no status
/// has been recorded yet for `invoice_id`.
pub fn get_completion_percent(env: &Env, invoice_id: u64) -> u32 {
    get_status(env, invoice_id)
        .map(|s| s.percent_bps)
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::testutils::Ledger;
    use soroban_sdk::Env;

    // Helper: create a test Env with a fixed timestamp.
    fn make_env() -> Env {
        let env = Env::default();
        env.ledger().with_mut(|li| {
            li.timestamp = 1_000_000;
        });
        env
    }

    // ---------------------------------------------------------------------------
    // test_log_and_retrieve_history
    // ---------------------------------------------------------------------------

    /// Log three events, then verify the history contains exactly three entries
    /// in insertion order.
    #[test]
    fn test_log_and_retrieve_history() {
        let env = make_env();
        let invoice_id: u64 = 1;

        log_payment_event(&env, invoice_id, PaymentEventKind::PaymentRecorded, None, 100);
        log_payment_event(&env, invoice_id, PaymentEventKind::MilestoneReached, None, 0);
        log_payment_event(&env, invoice_id, PaymentEventKind::PaymentCompleted, None, 100);

        let history = get_history(&env, invoice_id);
        assert_eq!(history.len(), 3);
        assert_eq!(history.get(0).unwrap().kind, PaymentEventKind::PaymentRecorded);
        assert_eq!(history.get(1).unwrap().kind, PaymentEventKind::MilestoneReached);
        assert_eq!(history.get(2).unwrap().kind, PaymentEventKind::PaymentCompleted);
    }

    // ---------------------------------------------------------------------------
    // test_history_capped_at_max
    // ---------------------------------------------------------------------------

    /// Log MAX_HISTORY_ENTRIES + 5 events and verify the log stays at exactly
    /// MAX_HISTORY_ENTRIES, with the oldest entries evicted.
    #[test]
    fn test_history_capped_at_max() {
        let env = make_env();
        let invoice_id: u64 = 2;
        let total = MAX_HISTORY_ENTRIES + 5;

        for _ in 0..total {
            log_payment_event(
                &env,
                invoice_id,
                PaymentEventKind::PaymentRecorded,
                None,
                10,
            );
        }

        let history = get_history(&env, invoice_id);
        assert_eq!(history.len(), MAX_HISTORY_ENTRIES);

        // The oldest entries were dropped; the first retained entry should
        // have sequence == 5 (entries 0-4 were evicted).
        assert_eq!(history.get(0).unwrap().sequence, 5);
    }

    // ---------------------------------------------------------------------------
    // test_update_and_get_status
    // ---------------------------------------------------------------------------

    /// Update the status and check that percent_bps and is_complete are correct.
    #[test]
    fn test_update_and_get_status() {
        let env = make_env();
        let invoice_id: u64 = 3;

        // 50 % paid
        update_status(&env, invoice_id, 500, 1_000);
        let status = get_status(&env, invoice_id).expect("status must be present");
        assert_eq!(status.percent_bps, 5_000);
        assert!(!status.is_complete);

        // 100 % paid
        update_status(&env, invoice_id, 1_000, 1_000);
        let status = get_status(&env, invoice_id).expect("status must be present");
        assert_eq!(status.percent_bps, 10_000);
        assert!(status.is_complete);
    }

    // ---------------------------------------------------------------------------
    // test_query_by_kind_filters_correctly
    // ---------------------------------------------------------------------------

    /// Log events of mixed kinds, then query for one kind and confirm only
    /// entries of that kind are returned.
    #[test]
    fn test_query_by_kind_filters_correctly() {
        let env = make_env();
        let invoice_id: u64 = 4;

        log_payment_event(&env, invoice_id, PaymentEventKind::PaymentRecorded, None, 50);
        log_payment_event(&env, invoice_id, PaymentEventKind::MilestoneReached, None, 0);
        log_payment_event(&env, invoice_id, PaymentEventKind::PaymentRecorded, None, 50);
        log_payment_event(&env, invoice_id, PaymentEventKind::MilestoneSettled, None, 0);
        log_payment_event(&env, invoice_id, PaymentEventKind::PaymentCompleted, None, 100);

        let recorded = query_history_by_kind(&env, invoice_id, PaymentEventKind::PaymentRecorded);
        assert_eq!(recorded.len(), 2);
        for entry in recorded.iter() {
            assert_eq!(entry.kind, PaymentEventKind::PaymentRecorded);
        }

        let milestones =
            query_history_by_kind(&env, invoice_id, PaymentEventKind::MilestoneReached);
        assert_eq!(milestones.len(), 1);
    }

    // ---------------------------------------------------------------------------
    // test_query_since_timestamp_filters
    // ---------------------------------------------------------------------------

    /// Log entries at three different timestamps, then query with a midpoint
    /// and verify only the entries at or after that timestamp are returned.
    #[test]
    fn test_query_since_timestamp_filters() {
        let env = make_env();
        let invoice_id: u64 = 5;

        // Entry at t = 1_000
        env.ledger().with_mut(|li| li.timestamp = 1_000);
        log_payment_event(&env, invoice_id, PaymentEventKind::PaymentRecorded, None, 10);

        // Entry at t = 2_000
        env.ledger().with_mut(|li| li.timestamp = 2_000);
        log_payment_event(&env, invoice_id, PaymentEventKind::PaymentRecorded, None, 20);

        // Entry at t = 3_000
        env.ledger().with_mut(|li| li.timestamp = 3_000);
        log_payment_event(&env, invoice_id, PaymentEventKind::PaymentRecorded, None, 30);

        // Query since 2_000 — should return the last two entries.
        let recent = query_history_since(&env, invoice_id, 2_000);
        assert_eq!(recent.len(), 2);
        assert_eq!(recent.get(0).unwrap().timestamp, 2_000);
        assert_eq!(recent.get(1).unwrap().timestamp, 3_000);
    }

    // ---------------------------------------------------------------------------
    // test_completion_percent_zero_before_update
    // ---------------------------------------------------------------------------

    /// A fresh invoice_id with no status update stored should return 0.
    #[test]
    fn test_completion_percent_zero_before_update() {
        let env = make_env();
        let invoice_id: u64 = 999;

        assert_eq!(get_completion_percent(&env, invoice_id), 0);
    }
}
