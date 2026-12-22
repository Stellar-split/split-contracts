//! Payment-specific analytics dashboard (issue #1328).
//!
//! Tracks per-invoice payment metrics, computes forecasts and surfaces a
//! unified dashboard view. This is distinct from `analytics.rs`, which tracks
//! contract-level usage aggregates; here every data structure is scoped to a
//! single invoice and focused on payment behaviour and completion projection.
//!
//! # What is tracked
//!
//! - **[`PaymentMetrics`]** — running stats (count, volume, min/max/avg,
//!   first/last timestamp) updated by [`record_payment_metric`] on every
//!   payment.
//! - **[`PaymentForecast`]** — a velocity-based projection of when the invoice
//!   will be fully paid, computed by [`compute_forecast`]. Confidence rises
//!   with the number of data points, expressed in basis points capped at
//!   10 000.
//! - **[`PaymentAnalyticsDashboard`]** — the two above bundled with completion
//!   progress (basis points) and an on-track flag, returned by
//!   [`get_dashboard`].
//!
//! # Storage
//!
//! Metrics use persistent storage keyed by `("pa_met", invoice_id)`.
//! Forecasts use persistent storage keyed by `("pa_fore", invoice_id)`.
//! Neither entry is TTL-managed here; callers that need TTL extension should
//! call `bump_persistent_ttl` around the payment path.

#![allow(dead_code)]

use soroban_sdk::{contracttype, symbol_short, Env, Symbol, Vec};

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

/// Maximum number of days a forecast may project into the future.
pub const MAX_FORECAST_DAYS: u32 = 365;

/// Seconds per day, used to convert timestamps to daily velocity.
const SECONDS_PER_DAY: u64 = 86_400;

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

/// Running payment statistics for one invoice.
///
/// All monetary values are in the token's smallest denomination (i.e. the
/// same unit as the payment `amount` passed to [`record_payment_metric`]).
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaymentMetrics {
    pub invoice_id: u64,
    pub total_payments: u32,
    pub total_volume: i128,
    /// Integer average: `total_volume / total_payments` (0 when no payments).
    pub avg_payment: i128,
    /// Smallest individual payment seen (0 when no payments).
    pub min_payment: i128,
    /// Largest individual payment seen (0 when no payments).
    pub max_payment: i128,
    /// Ledger timestamp of the most recent recorded payment (0 when none).
    pub last_payment_at: u64,
    /// Ledger timestamp of the first recorded payment (0 when none).
    pub first_payment_at: u64,
}

impl PaymentMetrics {
    /// Returns an empty metrics object for `invoice_id`.
    fn empty(invoice_id: u64) -> Self {
        PaymentMetrics {
            invoice_id,
            total_payments: 0,
            total_volume: 0,
            avg_payment: 0,
            min_payment: 0,
            max_payment: 0,
            last_payment_at: 0,
            first_payment_at: 0,
        }
    }
}

/// Velocity-based completion forecast for one invoice.
///
/// `confidence_bps` starts low when few payments have been observed and
/// saturates at 10 000 (100 %) once at least ten payments have been recorded.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaymentForecast {
    pub invoice_id: u64,
    /// Projected completion timestamp (ledger seconds). `0` when no data.
    pub expected_completion_at: u64,
    /// Tokens paid per day based on observed history. `0` when no data.
    pub velocity_per_day: i128,
    /// Days until the invoice is expected to be fully paid.
    /// Capped at [`MAX_FORECAST_DAYS`]. `0` when already complete or no data.
    pub days_to_completion: u32,
    /// Confidence in the forecast in basis points (0–10 000).
    pub confidence_bps: u32,
}

impl PaymentForecast {
    /// Returns a zero/unknown forecast for `invoice_id`.
    fn zero(invoice_id: u64) -> Self {
        PaymentForecast {
            invoice_id,
            expected_completion_at: 0,
            velocity_per_day: 0,
            days_to_completion: 0,
            confidence_bps: 0,
        }
    }
}

/// A consolidated view of payment progress and projection for one invoice.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaymentAnalyticsDashboard {
    pub metrics: PaymentMetrics,
    pub forecast: PaymentForecast,
    /// Fraction of `total_due` already paid, in basis points (0–10 000).
    pub completion_bps: u32,
    /// `true` when the forecast projects completion within [`MAX_FORECAST_DAYS`]
    /// and confidence is at least 30 % (3 000 bps).
    pub is_on_track: bool,
}

// ---------------------------------------------------------------------------
// Storage key functions
// ---------------------------------------------------------------------------

/// Persistent storage key for [`PaymentMetrics`].
pub fn metrics_key(invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("pa_met"), invoice_id)
}

/// Persistent storage key for [`PaymentForecast`].
pub fn forecast_key(invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("pa_fore"), invoice_id)
}

// ---------------------------------------------------------------------------
// Metrics collection
// ---------------------------------------------------------------------------

/// Record one payment of `amount` for `invoice_id`.
///
/// Loads the existing [`PaymentMetrics`] (or creates a fresh one), updates
/// every field and writes back to persistent storage. Fields updated:
///
/// - `total_payments` incremented by 1 (saturating).
/// - `total_volume` increased by `amount` (saturating).
/// - `avg_payment` recomputed as the integer mean.
/// - `min_payment` / `max_payment` updated if this is a new extreme.
/// - `first_payment_at` set to the current ledger timestamp on the first call,
///   then never changed again.
/// - `last_payment_at` always updated to the current ledger timestamp.
pub fn record_payment_metric(env: &Env, invoice_id: u64, amount: i128) {
    let now = env.ledger().timestamp();
    let mut m: PaymentMetrics = env
        .storage()
        .persistent()
        .get(&metrics_key(invoice_id))
        .unwrap_or_else(|| PaymentMetrics::empty(invoice_id));

    m.total_payments = m.total_payments.saturating_add(1);
    m.total_volume = m.total_volume.saturating_add(amount);

    // min / max
    if m.total_payments == 1 {
        // First payment — initialise both bounds.
        m.min_payment = amount;
        m.max_payment = amount;
    } else {
        if amount < m.min_payment {
            m.min_payment = amount;
        }
        if amount > m.max_payment {
            m.max_payment = amount;
        }
    }

    // Average — integer division, truncates toward zero.
    m.avg_payment = m.total_volume / m.total_payments as i128;

    // Timestamps
    if m.first_payment_at == 0 {
        m.first_payment_at = now;
    }
    m.last_payment_at = now;

    env.storage().persistent().set(&metrics_key(invoice_id), &m);
}

// ---------------------------------------------------------------------------
// Forecasting
// ---------------------------------------------------------------------------

/// Compute (and store) a velocity-based [`PaymentForecast`] for `invoice_id`.
///
/// If no payments have been recorded yet, a zero forecast is stored and
/// returned.
///
/// # Velocity calculation
///
/// ```text
/// days_elapsed  = max(1, (now - first_payment_at) / SECONDS_PER_DAY)
/// velocity      = total_volume / days_elapsed
/// remaining     = total_due - total_volume
/// days_to_comp  = min(MAX_FORECAST_DAYS, remaining / velocity)   (if remaining > 0)
/// ```
///
/// `confidence_bps` = `min(total_payments * 1_000, 10_000)`.
pub fn compute_forecast(env: &Env, invoice_id: u64, total_due: i128) -> PaymentForecast {
    let now = env.ledger().timestamp();

    let m: PaymentMetrics = match env
        .storage()
        .persistent()
        .get(&metrics_key(invoice_id))
    {
        Some(v) => v,
        None => {
            let f = PaymentForecast::zero(invoice_id);
            env.storage().persistent().set(&forecast_key(invoice_id), &f);
            return f;
        }
    };

    if m.total_payments == 0 {
        let f = PaymentForecast::zero(invoice_id);
        env.storage().persistent().set(&forecast_key(invoice_id), &f);
        return f;
    }

    // Days elapsed since the first payment, minimum 1.
    let elapsed_secs = now.saturating_sub(m.first_payment_at);
    let days_elapsed = {
        let d = elapsed_secs / SECONDS_PER_DAY;
        if d == 0 { 1u64 } else { d }
    };

    let velocity_per_day = m.total_volume / days_elapsed as i128;

    let remaining = total_due.saturating_sub(m.total_volume);

    let days_to_completion: u32 = if remaining <= 0 || velocity_per_day <= 0 {
        0
    } else {
        let d = remaining / velocity_per_day;
        // Cap and fit into u32.
        if d >= MAX_FORECAST_DAYS as i128 {
            MAX_FORECAST_DAYS
        } else {
            d as u32
        }
    };

    let expected_completion_at = now.saturating_add(days_to_completion as u64 * SECONDS_PER_DAY);

    // Each observed payment adds 1 000 bps of confidence up to the max.
    let confidence_bps = {
        let raw = (m.total_payments as u32).saturating_mul(1_000);
        raw.min(10_000)
    };

    let f = PaymentForecast {
        invoice_id,
        expected_completion_at,
        velocity_per_day,
        days_to_completion,
        confidence_bps,
    };

    env.storage().persistent().set(&forecast_key(invoice_id), &f);
    f
}

// ---------------------------------------------------------------------------
// Point reads
// ---------------------------------------------------------------------------

/// Return stored metrics for `invoice_id`, or `None` if no payment has been
/// recorded yet.
pub fn get_metrics(env: &Env, invoice_id: u64) -> Option<PaymentMetrics> {
    env.storage().persistent().get(&metrics_key(invoice_id))
}

/// Return the last stored forecast for `invoice_id`, or `None` if
/// [`compute_forecast`] has never been called for it.
pub fn get_forecast(env: &Env, invoice_id: u64) -> Option<PaymentForecast> {
    env.storage().persistent().get(&forecast_key(invoice_id))
}

// ---------------------------------------------------------------------------
// Dashboard
// ---------------------------------------------------------------------------

/// Build a full [`PaymentAnalyticsDashboard`] for `invoice_id`.
///
/// If no metrics exist yet, an empty metrics record is used (no storage write
/// for metrics). A fresh forecast is always computed and stored.
///
/// `completion_bps` is capped at 10 000 to guard against `total_volume`
/// exceeding `total_due` (e.g. due to rounding or over-payment).
pub fn get_dashboard(env: &Env, invoice_id: u64, total_due: i128) -> PaymentAnalyticsDashboard {
    let metrics: PaymentMetrics = get_metrics(env, invoice_id)
        .unwrap_or_else(|| PaymentMetrics::empty(invoice_id));

    let forecast = compute_forecast(env, invoice_id, total_due);

    let completion_bps: u32 = if total_due <= 0 {
        0
    } else {
        let bps = metrics.total_volume.saturating_mul(10_000) / total_due;
        bps.min(10_000) as u32
    };

    let is_on_track =
        forecast.days_to_completion <= MAX_FORECAST_DAYS && forecast.confidence_bps >= 3_000;

    PaymentAnalyticsDashboard {
        metrics,
        forecast,
        completion_bps,
        is_on_track,
    }
}

// ---------------------------------------------------------------------------
// Reporting
// ---------------------------------------------------------------------------

/// Return a [`Vec<PaymentMetrics>`] with one entry per element of
/// `invoice_ids`.
///
/// Invoices with no recorded payments are represented by an empty
/// [`PaymentMetrics`] (all numeric fields zero, timestamps zero) so the
/// caller always receives a list of the same length as the input.
pub fn generate_report(env: &Env, invoice_ids: &Vec<u64>) -> Vec<PaymentMetrics> {
    let mut out: Vec<PaymentMetrics> = Vec::new(env);
    for id in invoice_ids.iter() {
        let m = get_metrics(env, id).unwrap_or_else(|| PaymentMetrics::empty(id));
        out.push_back(m);
    }
    out
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::Env;

    /// Register the split contract and return its address so tests can call
    /// `env.as_contract(&id, || { … })`, which is required to access storage.
    fn setup() -> (Env, soroban_sdk::Address) {
        let env = Env::default();
        let id = env.register(crate::SplitContract, ());
        (env, id)
    }

    // -----------------------------------------------------------------------
    // 1. record_payment_metric updates all fields correctly
    // -----------------------------------------------------------------------

    #[test]
    fn test_record_payment_metric_updates_all_fields() {
        let (env, id) = setup();
        env.as_contract(&id, || {
            record_payment_metric(&env, 1, 100);
            record_payment_metric(&env, 1, 300);
            record_payment_metric(&env, 1, 200);

            let m = get_metrics(&env, 1).expect("metrics must exist");
            assert_eq!(m.total_payments, 3);
            assert_eq!(m.total_volume, 600);
            assert_eq!(m.avg_payment, 200);  // 600 / 3
            assert_eq!(m.min_payment, 100);
            assert_eq!(m.max_payment, 300);
        });
    }

    // -----------------------------------------------------------------------
    // 2. first_payment_at / last_payment_at timestamp semantics
    // -----------------------------------------------------------------------

    #[test]
    fn test_first_last_payment_timestamps() {
        let (env, id) = setup();
        env.as_contract(&id, || {
            // Ledger timestamp starts at 0 in default Env; advance manually.
            env.ledger().set_timestamp(1_000);
            record_payment_metric(&env, 2, 50);

            let m1 = get_metrics(&env, 2).unwrap();
            assert_eq!(m1.first_payment_at, 1_000, "first payment sets first_payment_at");
            assert_eq!(m1.last_payment_at, 1_000);

            // Second payment at a later time.
            env.ledger().set_timestamp(2_000);
            record_payment_metric(&env, 2, 75);

            let m2 = get_metrics(&env, 2).unwrap();
            assert_eq!(m2.first_payment_at, 1_000, "first_payment_at must not change");
            assert_eq!(m2.last_payment_at, 2_000, "last_payment_at updated to latest");
        });
    }

    // -----------------------------------------------------------------------
    // 3. compute_forecast returns zero confidence when no payments recorded
    // -----------------------------------------------------------------------

    #[test]
    fn test_compute_forecast_zero_payments() {
        let (env, id) = setup();
        env.as_contract(&id, || {
            // No calls to record_payment_metric for invoice 99.
            let f = compute_forecast(&env, 99, 10_000);
            assert_eq!(f.invoice_id, 99);
            assert_eq!(f.confidence_bps, 0, "zero payments → zero confidence");
            assert_eq!(f.velocity_per_day, 0);
            assert_eq!(f.days_to_completion, 0);
            assert_eq!(f.expected_completion_at, 0);
        });
    }

    // -----------------------------------------------------------------------
    // 4. compute_forecast velocity and days_to_completion
    // -----------------------------------------------------------------------

    #[test]
    fn test_compute_forecast_velocity() {
        let (env, id) = setup();
        env.as_contract(&id, || {
            // First payment at day 0.
            env.ledger().set_timestamp(0);
            record_payment_metric(&env, 3, 1_000);

            // Second payment 2 days later; total_volume = 2 000 over 2 days
            // → velocity = 1 000 / day.
            env.ledger().set_timestamp(2 * SECONDS_PER_DAY);
            record_payment_metric(&env, 3, 1_000);

            // total_due = 5_000; remaining = 3_000; velocity = 1_000/day
            // → days_to_completion = 3.
            let f = compute_forecast(&env, 3, 5_000);
            assert_eq!(f.velocity_per_day, 1_000);
            assert_eq!(f.days_to_completion, 3);
            // confidence: 2 payments × 1 000 = 2 000 bps.
            assert_eq!(f.confidence_bps, 2_000);
        });
    }

    // -----------------------------------------------------------------------
    // 5. get_dashboard completion_bps reflects partial payment
    // -----------------------------------------------------------------------

    #[test]
    fn test_dashboard_completion_bps() {
        let (env, id) = setup();
        env.as_contract(&id, || {
            // Pay half of 10 000 → completion_bps should be 5 000.
            record_payment_metric(&env, 4, 2_500);
            record_payment_metric(&env, 4, 2_500);

            let dash = get_dashboard(&env, 4, 10_000);
            assert_eq!(dash.completion_bps, 5_000);
        });
    }

    // -----------------------------------------------------------------------
    // 6. generate_report returns one entry per invoice id
    // -----------------------------------------------------------------------

    #[test]
    fn test_generate_report_multiple_invoices() {
        let (env, id) = setup();
        env.as_contract(&id, || {
            record_payment_metric(&env, 10, 100);
            record_payment_metric(&env, 20, 200);
            record_payment_metric(&env, 30, 300);

            let mut ids = Vec::new(&env);
            ids.push_back(10u64);
            ids.push_back(20u64);
            ids.push_back(30u64);

            let report = generate_report(&env, &ids);
            assert_eq!(report.len(), 3);
            assert_eq!(report.get(0).unwrap().invoice_id, 10);
            assert_eq!(report.get(0).unwrap().total_volume, 100);
            assert_eq!(report.get(1).unwrap().invoice_id, 20);
            assert_eq!(report.get(1).unwrap().total_volume, 200);
            assert_eq!(report.get(2).unwrap().invoice_id, 30);
            assert_eq!(report.get(2).unwrap().total_volume, 300);
        });
    }

    // -----------------------------------------------------------------------
    // 7. generate_report returns empty metrics for an unknown invoice id
    // -----------------------------------------------------------------------

    #[test]
    fn test_generate_report_missing_invoice_returns_empty_metrics() {
        let (env, id) = setup();
        env.as_contract(&id, || {
            let mut ids = Vec::new(&env);
            ids.push_back(999u64);

            let report = generate_report(&env, &ids);
            assert_eq!(report.len(), 1);

            let m = report.get(0).unwrap();
            assert_eq!(m.invoice_id, 999);
            assert_eq!(m.total_payments, 0);
            assert_eq!(m.total_volume, 0);
            assert_eq!(m.avg_payment, 0);
            assert_eq!(m.min_payment, 0);
            assert_eq!(m.max_payment, 0);
            assert_eq!(m.first_payment_at, 0);
            assert_eq!(m.last_payment_at, 0);
        });
    }
}
