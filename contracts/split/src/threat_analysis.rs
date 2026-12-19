//! Issue #1273: threat analysis and security reporting (first slice).
//!
//! Heap-free analysis of security events that `security_audit.rs` and the
//! monitoring module record:
//!
//! - **Threat analysis**: [`ThreatTally`] counts events per [`ThreatCategory`]
//!   and keeps the most severe one seen.
//! - **Risk assessment**: [`ThreatTally::risk_score`] weights each category by
//!   severity into 0..=100 and [`risk_level`] classifies it.
//! - **Report generation**: [`ThreatTally::report`] summarises a period as a
//!   [`ThreatReport`]; [`ThreatReport::write_summary`] renders it as text.
//! - **Trend analysis**: [`trend`] compares two periods' scores and says
//!   whether risk is rising, stable or falling.
//!
//! It is not yet wired into any contract entry point.
#![allow(dead_code)]

use core::fmt::{self, Write};

/// Number of threat categories.
pub const CATEGORY_COUNT: usize = 5;

/// Kinds of threat the tally tracks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThreatCategory {
    /// A caller failed an authorization check.
    UnauthorizedAccess,
    /// A rate or velocity limit was hit repeatedly.
    AbuseOfLimits,
    /// A payment was flagged by fraud scoring.
    SuspectedFraud,
    /// An admin or configuration change was made.
    PrivilegedChange,
    /// An integrity or invariant check failed.
    IntegrityFailure,
}

impl ThreatCategory {
    const ALL: [ThreatCategory; CATEGORY_COUNT] = [
        ThreatCategory::UnauthorizedAccess,
        ThreatCategory::AbuseOfLimits,
        ThreatCategory::SuspectedFraud,
        ThreatCategory::PrivilegedChange,
        ThreatCategory::IntegrityFailure,
    ];

    fn index(self) -> usize {
        self as usize
    }

    /// Points one event of this category adds to the risk score.
    pub fn weight(self) -> u32 {
        match self {
            ThreatCategory::UnauthorizedAccess => 8,
            ThreatCategory::AbuseOfLimits => 3,
            ThreatCategory::SuspectedFraud => 12,
            ThreatCategory::PrivilegedChange => 2,
            ThreatCategory::IntegrityFailure => 25,
        }
    }

    /// Short label.
    pub fn label(self) -> &'static str {
        match self {
            ThreatCategory::UnauthorizedAccess => "unauthorized_access",
            ThreatCategory::AbuseOfLimits => "abuse_of_limits",
            ThreatCategory::SuspectedFraud => "suspected_fraud",
            ThreatCategory::PrivilegedChange => "privileged_change",
            ThreatCategory::IntegrityFailure => "integrity_failure",
        }
    }
}

/// Coarse risk classification.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RiskLevel {
    /// Little or no threat activity.
    Low,
    /// Notable activity.
    Elevated,
    /// Serious activity needing attention.
    Critical,
}

/// Maps a 0..=100 score to a [`RiskLevel`] (Elevated from 25, Critical from 60).
pub fn risk_level(score: u32) -> RiskLevel {
    if score >= 60 {
        RiskLevel::Critical
    } else if score >= 25 {
        RiskLevel::Elevated
    } else {
        RiskLevel::Low
    }
}

/// Event counts for one period.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ThreatTally {
    counts: [u32; CATEGORY_COUNT],
}

impl ThreatTally {
    /// Creates an empty tally.
    pub const fn new() -> Self {
        Self { counts: [0; CATEGORY_COUNT] }
    }

    /// Records one event.
    pub fn record(&mut self, category: ThreatCategory) {
        let c = &mut self.counts[category.index()];
        *c = c.saturating_add(1);
    }

    /// Events recorded for `category`.
    pub fn count(&self, category: ThreatCategory) -> u32 {
        self.counts[category.index()]
    }

    /// Total events.
    pub fn total(&self) -> u32 {
        self.counts.iter().fold(0u32, |a, c| a.saturating_add(*c))
    }

    /// Weighted risk score, capped at 100.
    pub fn risk_score(&self) -> u32 {
        let mut score = 0u32;
        for cat in ThreatCategory::ALL {
            score = score.saturating_add(self.count(cat).saturating_mul(cat.weight()));
        }
        if score > 100 {
            100
        } else {
            score
        }
    }

    /// Category with the most events (the first one wins ties); `None` when empty.
    pub fn dominant(&self) -> Option<ThreatCategory> {
        let mut best: Option<(ThreatCategory, u32)> = None;
        for cat in ThreatCategory::ALL {
            let n = self.count(cat);
            if n > 0 && best.map_or(true, |(_, b)| n > b) {
                best = Some((cat, n));
            }
        }
        best.map(|(c, _)| c)
    }

    /// Builds the report for the period `from..=to`.
    pub fn report(&self, from: u64, to: u64) -> ThreatReport {
        let score = self.risk_score();
        ThreatReport { from, to, tally: *self, score, level: risk_level(score), dominant: self.dominant() }
    }
}

/// Summary of one reporting period.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThreatReport {
    /// Period start.
    pub from: u64,
    /// Period end.
    pub to: u64,
    /// Counts the report was built from.
    pub tally: ThreatTally,
    /// Risk score, 0..=100.
    pub score: u32,
    /// Risk classification.
    pub level: RiskLevel,
    /// Most frequent category, if any events occurred.
    pub dominant: Option<ThreatCategory>,
}

impl ThreatReport {
    /// Writes a plain-text summary.
    pub fn write_summary<W: Write>(&self, out: &mut W) -> fmt::Result {
        writeln!(out, "period: {}..={}", self.from, self.to)?;
        writeln!(out, "events: {}", self.tally.total())?;
        writeln!(out, "risk: {} ({:?})", self.score, self.level)?;
        if let Some(d) = self.dominant {
            writeln!(out, "dominant: {}", d.label())?;
        }
        for cat in ThreatCategory::ALL {
            writeln!(out, "{}: {}", cat.label(), self.tally.count(cat))?;
        }
        Ok(())
    }
}

/// Direction risk is moving.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trend {
    /// Score rose by more than the tolerance.
    Rising,
    /// Score changed by no more than the tolerance.
    Stable,
    /// Score fell by more than the tolerance.
    Falling,
}

/// Compares `current` with `previous` scores; changes within `tolerance` points are `Stable`.
pub fn trend(previous: u32, current: u32, tolerance: u32) -> Trend {
    if current > previous.saturating_add(tolerance) {
        Trend::Rising
    } else if previous > current.saturating_add(tolerance) {
        Trend::Falling
    } else {
        Trend::Stable
    }
}
