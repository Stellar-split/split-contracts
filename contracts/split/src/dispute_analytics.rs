//! Bounded dispute metrics, reports and trend helpers (issue #1260).

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DisputeMetrics { pub opened: u64, pub escalated: u64, pub resolved: u64, pub appealed: u64, pub overturned: u64, pub payer_awarded: i128, pub creator_awarded: i128 }

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ArbitratorStats { pub arbitrator: u64, pub assigned: u64, pub completed: u64, pub upheld: u64, pub overturned: u64 }

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DisputeReport { pub metrics: DisputeMetrics, pub resolution_rate_bps: u32, pub appeal_rate_bps: u32, pub overturn_rate_bps: u32 }

pub fn record_opened(metrics: &mut DisputeMetrics) { metrics.opened = metrics.opened.saturating_add(1); }
pub fn record_escalated(metrics: &mut DisputeMetrics) { metrics.escalated = metrics.escalated.saturating_add(1); }
pub fn record_appeal(metrics: &mut DisputeMetrics) { metrics.appealed = metrics.appealed.saturating_add(1); }
pub fn record_resolution(metrics: &mut DisputeMetrics, payer_amount: i128, creator_amount: i128) {
    metrics.resolved = metrics.resolved.saturating_add(1);
    metrics.payer_awarded = metrics.payer_awarded.saturating_add(payer_amount.max(0));
    metrics.creator_awarded = metrics.creator_awarded.saturating_add(creator_amount.max(0));
}
pub fn record_overturn(metrics: &mut DisputeMetrics) { metrics.overturned = metrics.overturned.saturating_add(1); }

fn rate(numerator: u64, denominator: u64) -> u32 { if denominator == 0 { 0 } else { ((numerator.saturating_mul(10_000)) / denominator).min(10_000) as u32 } }

pub fn report(metrics: DisputeMetrics) -> DisputeReport {
    DisputeReport { metrics, resolution_rate_bps: rate(metrics.resolved, metrics.opened), appeal_rate_bps: rate(metrics.appealed, metrics.resolved), overturn_rate_bps: rate(metrics.overturned, metrics.appealed) }
}

/// Returns the change in resolved disputes between two periods in basis points.
pub fn resolution_trend(previous: u64, current: u64) -> Option<i64> {
    if previous == 0 { return None; }
    let delta = current as i128 - previous as i128;
    Some((delta * 10_000 / previous as i128) as i64)
}

pub fn record_assignment(stats: &mut ArbitratorStats) { stats.assigned = stats.assigned.saturating_add(1); }
pub fn record_completion(stats: &mut ArbitratorStats, overturned: bool) {
    stats.completed = stats.completed.saturating_add(1);
    if overturned { stats.overturned = stats.overturned.saturating_add(1); } else { stats.upheld = stats.upheld.saturating_add(1); }
}
