//! Issue #1282: contract testing utilities (first slice).
//!
//! Environment-independent helpers for contract tests, complementing the
//! `Env`-based helpers in `testing_support.rs`:
//!
//! - **Test helpers / assertion library**: [`assert_within_bps`],
//!   [`assert_sums_to`], [`assert_non_decreasing`] and [`assert_conserved`]
//!   express the checks payment-splitting tests repeat (rounding tolerance,
//!   shares adding up, monotonic counters, value conservation).
//! - **Mock factories**: [`TestRng`] is a small deterministic generator and
//!   [`mock_amounts`] / [`mock_bps_split`] build reproducible amounts and
//!   basis-point splits from a seed.
//! - **Coverage reporting**: [`CoverageTracker`] counts which named paths a
//!   test run exercised and reports what is missing.
//!
//! Only compiled for tests. Everything is heap free and panics with a clear
//! message on failure, like the standard assertion macros.
#![allow(dead_code)]

/// Asserts `actual` is within `tolerance_bps` basis points of `expected`
/// (relative to `expected`). When `expected` is zero, `actual` must be zero.
#[track_caller]
pub fn assert_within_bps(actual: i128, expected: i128, tolerance_bps: u32) {
    if expected == 0 {
        assert_eq!(actual, 0, "expected 0, got {actual}");
        return;
    }
    let diff = (actual - expected).abs();
    let allowed = expected.abs() * tolerance_bps as i128 / 10_000;
    assert!(
        diff <= allowed,
        "{actual} is not within {tolerance_bps} bps of {expected} (diff {diff}, allowed {allowed})"
    );
}

/// Asserts the values add up to `total`.
#[track_caller]
pub fn assert_sums_to(values: &[i128], total: i128) {
    let sum: i128 = values.iter().sum();
    assert_eq!(sum, total, "values {values:?} sum to {sum}, expected {total}");
}

/// Asserts the sequence never decreases.
#[track_caller]
pub fn assert_non_decreasing(values: &[i128]) {
    for pair in values.windows(2) {
        assert!(pair[0] <= pair[1], "sequence decreases: {} then {}", pair[0], pair[1]);
    }
}

/// Asserts that value is conserved: `before == after + fees`.
#[track_caller]
pub fn assert_conserved(before: i128, after: i128, fees: i128) {
    assert_eq!(before, after + fees, "value not conserved: {before} != {after} + {fees}");
}

/// Deterministic xorshift64* generator for reproducible test data.
#[derive(Clone, Copy, Debug)]
pub struct TestRng(u64);

impl TestRng {
    /// Creates a generator. A zero seed is replaced with a fixed non-zero one.
    pub fn new(seed: u64) -> Self {
        Self(if seed == 0 { 0x9E37_79B9_7F4A_7C15 } else { seed })
    }

    /// Next pseudo-random `u64`.
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Pseudo-random value in `lo..=hi`.
    pub fn range(&mut self, lo: u64, hi: u64) -> u64 {
        assert!(lo <= hi, "range: lo > hi");
        let span = (hi - lo).wrapping_add(1);
        if span == 0 {
            return self.next_u64();
        }
        lo + self.next_u64() % span
    }
}

/// Fills `out` with reproducible amounts in `min..=max`.
pub fn mock_amounts(seed: u64, min: u64, max: u64, out: &mut [i128]) {
    let mut rng = TestRng::new(seed);
    for slot in out.iter_mut() {
        *slot = rng.range(min, max) as i128;
    }
}

/// Fills `out` with basis-point shares that add up to exactly 10_000.
/// `out` must not be empty.
pub fn mock_bps_split(seed: u64, out: &mut [u32]) {
    assert!(!out.is_empty() && out.len() <= 10_000, "mock_bps_split needs 1..=10_000 shares");
    let mut rng = TestRng::new(seed);
    let n = out.len();
    let mut remaining = 10_000u32;
    for (i, slot) in out.iter_mut().enumerate() {
        if i + 1 == n {
            *slot = remaining;
        } else {
            let left = (n - i - 1) as u32; // shares still to assign, each needs at least 1
            let max = remaining - left;
            let share = rng.range(1, max as u64) as u32;
            *slot = share;
            remaining -= share;
        }
    }
}

/// Counts hits for up to `N` named code paths.
#[derive(Clone, Copy, Debug)]
pub struct CoverageTracker<const N: usize> {
    names: [&'static str; N],
    hits: [u32; N],
}

impl<const N: usize> CoverageTracker<N> {
    /// Creates a tracker for the given path names.
    pub const fn new(names: [&'static str; N]) -> Self {
        Self { names, hits: [0; N] }
    }

    /// Records that `name` was exercised. Panics on an unknown name so typos are caught.
    #[track_caller]
    pub fn hit(&mut self, name: &str) {
        match self.names.iter().position(|n| *n == name) {
            Some(i) => self.hits[i] += 1,
            None => panic!("unknown coverage path: {name}"),
        }
    }

    /// Percentage of paths hit at least once, in basis points (10_000 = 100%).
    pub fn coverage_bps(&self) -> u32 {
        if N == 0 {
            return 10_000;
        }
        let hit = self.hits.iter().filter(|h| **h > 0).count() as u32;
        hit * 10_000 / N as u32
    }

    /// First path never hit, if any.
    pub fn first_missing(&self) -> Option<&'static str> {
        self.hits.iter().position(|h| *h == 0).map(|i| self.names[i])
    }

    /// Asserts every path was exercised.
    #[track_caller]
    pub fn assert_complete(&self) {
        if let Some(name) = self.first_missing() {
            panic!("coverage gap: path '{name}' was never exercised");
        }
    }
}
