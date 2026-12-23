//! Bounded dispute metrics, reports and trend helpers (issue #1260).

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DisputeMetrics {
    pub opened: u64,
    pub escalated: u64,
    pub resolved: u64,
    pub appealed: u64,
    pub overturned: u64,
    pub payer_awarded: i128,
    pub creator_awarded: i128,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ArbitratorStats {
    pub arbitrator: u64,
    pub assigned: u64,
    pub completed: u64,
    pub upheld: u64,
    pub overturned: u64,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DisputeReport {
    pub metrics: DisputeMetrics,
    pub resolution_rate_bps: u32,
    pub appeal_rate_bps: u32,
    pub overturn_rate_bps: u32,
}

pub fn record_opened(metrics: &mut DisputeMetrics) {
    metrics.opened = metrics.opened.saturating_add(1);
}
pub fn record_escalated(metrics: &mut DisputeMetrics) {
    metrics.escalated = metrics.escalated.saturating_add(1);
}
pub fn record_appeal(metrics: &mut DisputeMetrics) {
    metrics.appealed = metrics.appealed.saturating_add(1);
}
pub fn record_resolution(metrics: &mut DisputeMetrics, payer_amount: i128, creator_amount: i128) {
    metrics.resolved = metrics.resolved.saturating_add(1);
    metrics.payer_awarded = metrics.payer_awarded.saturating_add(payer_amount.max(0));
    metrics.creator_awarded = metrics
        .creator_awarded
        .saturating_add(creator_amount.max(0));
}
pub fn record_overturn(metrics: &mut DisputeMetrics) {
    metrics.overturned = metrics.overturned.saturating_add(1);
}

fn rate(numerator: u64, denominator: u64) -> u32 {
    if denominator == 0 {
        0
    } else {
        ((numerator.saturating_mul(10_000)) / denominator).min(10_000) as u32
    }
}

pub fn report(metrics: DisputeMetrics) -> DisputeReport {
    DisputeReport {
        metrics,
        resolution_rate_bps: rate(metrics.resolved, metrics.opened),
        appeal_rate_bps: rate(metrics.appealed, metrics.resolved),
        overturn_rate_bps: rate(metrics.overturned, metrics.appealed),
    }
}

/// Returns the change in resolved disputes between two periods in basis points.
pub fn resolution_trend(previous: u64, current: u64) -> Option<i64> {
    if previous == 0 {
        return None;
    }
    let delta = current as i128 - previous as i128;
    Some((delta * 10_000 / previous as i128) as i64)
}

pub fn record_assignment(stats: &mut ArbitratorStats) {
    stats.assigned = stats.assigned.saturating_add(1);
}
pub fn record_completion(stats: &mut ArbitratorStats, overturned: bool) {
    stats.completed = stats.completed.saturating_add(1);
    if overturned {
        stats.overturned = stats.overturned.saturating_add(1);
    } else {
        stats.upheld = stats.upheld.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_and_escalation_are_counted() {
        let mut m = DisputeMetrics::default();
        record_opened(&mut m);
        record_escalated(&mut m);
        assert_eq!((m.opened, m.escalated), (1, 1));
    }
    #[test]
    fn resolution_tracks_awards_and_rate() {
        let mut m = DisputeMetrics::default();
        record_opened(&mut m);
        record_resolution(&mut m, 70, 30);
        let r = report(m);
        assert_eq!(r.resolution_rate_bps, 10_000);
        assert_eq!(
            (r.metrics.payer_awarded, r.metrics.creator_awarded),
            (70, 30)
        );
    }
    #[test]
    fn invalid_negative_awards_are_ignored() {
        let mut m = DisputeMetrics::default();
        record_resolution(&mut m, -10, 5);
        assert_eq!((m.payer_awarded, m.creator_awarded), (0, 5));
    }
    #[test]
    fn appeal_and_overturn_rates_are_bounded() {
        let mut m = DisputeMetrics::default();
        m.resolved = 2;
        m.appealed = 3;
        m.overturned = 4;
        let r = report(m);
        assert_eq!(r.appeal_rate_bps, 10_000);
        assert_eq!(r.overturn_rate_bps, 10_000);
    }
    #[test]
    fn zero_denominators_have_zero_rates() {
        let r = report(DisputeMetrics::default());
        assert_eq!(
            (
                r.resolution_rate_bps,
                r.appeal_rate_bps,
                r.overturn_rate_bps
            ),
            (0, 0, 0)
        );
    }
    #[test]
    fn trend_handles_growth_decline_and_no_baseline() {
        assert_eq!(resolution_trend(10, 15), Some(5_000));
        assert_eq!(resolution_trend(10, 5), Some(-5_000));
        assert_eq!(resolution_trend(0, 5), None);
    }
}
