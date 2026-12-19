//! Issue #1267: fraud risk scoring (first slice).
//!
//! Heap-free helpers that turn the on-chain signals described in
//! `docs/ISSUE_1007_FRAUD_DETECTION_DESIGN.md` into a risk score, a risk
//! level and alert triggers:
//!
//! - **Anomaly detection**: [`is_amount_anomaly`] compares an amount against
//!   the payer's running average.
//! - **Pattern matching**: [`detect_patterns`] flags repeated cancellations,
//!   bursts of payments, round-tripping (fund then cancel) and a payer
//!   spread across many invoices.
//! - **Risk scoring**: [`score`] adds weighted signals into 0..=100.
//! - **Alert triggers**: [`FraudThresholds`] map a score to a [`RiskLevel`]
//!   and [`should_alert`] reports when review is required.
//!
//! Detection only reads the caller-supplied [`PayerActivity`]; it does not
//! hold or release transactions. It is a standalone helper and is not yet
//! wired into any contract entry point.
#![allow(dead_code)]

/// What the contract has observed about one payer, supplied by the caller.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PayerActivity {
    /// Payments in the lookback window, including the one being scored.
    pub payments_in_window: u32,
    /// Invoices the payer funded and then cancelled in the window.
    pub cancellations_in_window: u32,
    /// Distinct invoices the payer touched in the window.
    pub distinct_invoices: u32,
    /// Average payment amount over the payer's history (0 if none).
    pub average_amount: i128,
    /// Payments the payer has ever made (0 for a first-time payer).
    pub lifetime_payments: u32,
}

/// Bit flags for the patterns [`detect_patterns`] can raise.
pub mod pattern {
    /// Many payments in a short window.
    pub const BURST: u8 = 1 << 0;
    /// Repeated fund-then-cancel behaviour.
    pub const REPEATED_CANCELLATION: u8 = 1 << 1;
    /// Cancellations make up most of the payer's activity.
    pub const ROUND_TRIPPING: u8 = 1 << 2;
    /// One payer active across an unusually large number of invoices.
    pub const WIDE_SPREAD: u8 = 1 << 3;
    /// First-ever payment is unusually large.
    pub const LARGE_FIRST_PAYMENT: u8 = 1 << 4;
}

/// Tunable limits. Scores are in points out of 100.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FraudThresholds {
    /// Payments in the window at or above this count as a burst.
    pub burst_payments: u32,
    /// Cancellations at or above this count as repeated cancellation.
    pub cancellation_limit: u32,
    /// Distinct invoices at or above this count as wide spread.
    pub wide_spread_invoices: u32,
    /// An amount above `average * anomaly_multiple` is an anomaly.
    pub anomaly_multiple: u32,
    /// A first payment above this amount is flagged.
    pub large_first_payment: i128,
    /// Score at or above which risk is [`RiskLevel::Medium`].
    pub medium_score: u32,
    /// Score at or above which risk is [`RiskLevel::High`].
    pub high_score: u32,
}

impl Default for FraudThresholds {
    fn default() -> Self {
        Self {
            burst_payments: 10,
            cancellation_limit: 3,
            wide_spread_invoices: 20,
            anomaly_multiple: 5,
            large_first_payment: 10_000_0000000,
            medium_score: 30,
            high_score: 60,
        }
    }
}

/// Coarse risk classification.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RiskLevel {
    /// No review needed.
    Low,
    /// Worth a closer look.
    Medium,
    /// Should be held for review.
    High,
}

/// `true` when `amount` is more than `anomaly_multiple` times the payer's average.
/// Returns `false` when the payer has no history.
pub fn is_amount_anomaly(amount: i128, average_amount: i128, anomaly_multiple: u32) -> bool {
    if average_amount <= 0 || amount <= 0 {
        return false;
    }
    amount > average_amount.saturating_mul(anomaly_multiple as i128)
}

/// Returns the [`pattern`] flags raised by `activity` for a payment of `amount`.
pub fn detect_patterns(amount: i128, activity: &PayerActivity, t: &FraudThresholds) -> u8 {
    let mut flags = 0u8;
    if activity.payments_in_window >= t.burst_payments {
        flags |= pattern::BURST;
    }
    if activity.cancellations_in_window >= t.cancellation_limit {
        flags |= pattern::REPEATED_CANCELLATION;
    }
    if activity.payments_in_window > 0
        && activity.cancellations_in_window.saturating_mul(2) > activity.payments_in_window
    {
        flags |= pattern::ROUND_TRIPPING;
    }
    if activity.distinct_invoices >= t.wide_spread_invoices {
        flags |= pattern::WIDE_SPREAD;
    }
    if activity.lifetime_payments == 0 && amount > t.large_first_payment {
        flags |= pattern::LARGE_FIRST_PAYMENT;
    }
    flags
}

/// Points each signal adds to the score.
const AMOUNT_ANOMALY_POINTS: u32 = 25;
const BURST_POINTS: u32 = 20;
const REPEATED_CANCELLATION_POINTS: u32 = 20;
const ROUND_TRIPPING_POINTS: u32 = 15;
const WIDE_SPREAD_POINTS: u32 = 10;
const LARGE_FIRST_PAYMENT_POINTS: u32 = 20;

/// Risk score from 0 to 100 for a payment of `amount` by a payer with `activity`.
pub fn score(amount: i128, activity: &PayerActivity, t: &FraudThresholds) -> u32 {
    let flags = detect_patterns(amount, activity, t);
    let mut total = 0u32;
    if is_amount_anomaly(amount, activity.average_amount, t.anomaly_multiple) {
        total += AMOUNT_ANOMALY_POINTS;
    }
    if flags & pattern::BURST != 0 {
        total += BURST_POINTS;
    }
    if flags & pattern::REPEATED_CANCELLATION != 0 {
        total += REPEATED_CANCELLATION_POINTS;
    }
    if flags & pattern::ROUND_TRIPPING != 0 {
        total += ROUND_TRIPPING_POINTS;
    }
    if flags & pattern::WIDE_SPREAD != 0 {
        total += WIDE_SPREAD_POINTS;
    }
    if flags & pattern::LARGE_FIRST_PAYMENT != 0 {
        total += LARGE_FIRST_PAYMENT_POINTS;
    }
    if total > 100 {
        100
    } else {
        total
    }
}

/// Maps a score to a [`RiskLevel`].
pub fn risk_level(score: u32, t: &FraudThresholds) -> RiskLevel {
    if score >= t.high_score {
        RiskLevel::High
    } else if score >= t.medium_score {
        RiskLevel::Medium
    } else {
        RiskLevel::Low
    }
}

/// `true` when a payment at `level` should raise an alert for review.
pub fn should_alert(level: RiskLevel) -> bool {
    level >= RiskLevel::Medium
}
