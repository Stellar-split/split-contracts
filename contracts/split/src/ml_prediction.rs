//! Issue #1291: fixed-point prediction helpers (first slice).
//!
//! Smart contracts cannot run floating point or load trained models, so this
//! module covers the part of "ML integration" that can run on-chain: scoring
//! with a model trained and quantised off-chain. Weights are integers scaled
//! by [`SCALE`] (1 000), so the arithmetic is deterministic.
//!
//! - **Model integration**: [`LinearModel`] holds up to [`MAX_FEATURES`]
//!   weights and a bias, loaded from off-chain training.
//! - **Feature engineering**: [`normalize`] min-max scales a raw value into
//!   `0..=SCALE`, and [`FeatureSpec`] describes one feature's range.
//! - **Prediction API**: [`LinearModel::predict`] returns a raw score,
//!   [`LinearModel::probability_bps`] maps it through a piecewise-linear
//!   sigmoid to 0..=10 000 basis points, and [`LinearModel::classify`]
//!   thresholds it.
//! - **Performance tuning**: everything is integer-only, allocation-free and
//!   uses saturating arithmetic, so cost is `O(features)`.
//!
//! It is not yet wired into any contract entry point.
#![allow(dead_code)]

/// Fixed-point scale: `1.0 == 1_000`.
pub const SCALE: i64 = 1_000;
/// Maximum number of features.
pub const MAX_FEATURES: usize = 8;

/// Errors returned by model operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelError {
    /// More than [`MAX_FEATURES`] weights supplied.
    TooManyFeatures,
    /// The input length does not match the model.
    FeatureCountMismatch,
    /// A feature range has `max <= min`.
    InvalidRange,
}

/// Range used to scale one raw feature.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeatureSpec {
    /// Smallest expected raw value.
    pub min: i64,
    /// Largest expected raw value.
    pub max: i64,
}

/// Min-max scales `raw` into `0..=SCALE`, clamping values outside the range.
pub fn normalize(raw: i64, spec: FeatureSpec) -> Result<i64, ModelError> {
    if spec.max <= spec.min {
        return Err(ModelError::InvalidRange);
    }
    let clamped = raw.clamp(spec.min, spec.max);
    let span = (spec.max as i128) - (spec.min as i128);
    Ok((((clamped as i128 - spec.min as i128) * SCALE as i128) / span) as i64)
}

/// A linear model: `score = bias + sum(weight[i] * feature[i] / SCALE)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinearModel {
    weights: [i64; MAX_FEATURES],
    len: usize,
    bias: i64,
}

impl LinearModel {
    /// Builds a model from scaled weights and a scaled bias.
    pub fn new(weights: &[i64], bias: i64) -> Result<Self, ModelError> {
        if weights.len() > MAX_FEATURES {
            return Err(ModelError::TooManyFeatures);
        }
        let mut w = [0i64; MAX_FEATURES];
        w[..weights.len()].copy_from_slice(weights);
        Ok(Self { weights: w, len: weights.len(), bias })
    }

    /// Number of features the model expects.
    pub fn feature_count(&self) -> usize {
        self.len
    }

    /// Raw score (scaled by [`SCALE`]) for `features`, each scaled by [`SCALE`].
    pub fn predict(&self, features: &[i64]) -> Result<i64, ModelError> {
        if features.len() != self.len {
            return Err(ModelError::FeatureCountMismatch);
        }
        let mut acc: i128 = self.bias as i128;
        for (w, f) in self.weights[..self.len].iter().zip(features) {
            acc += (*w as i128 * *f as i128) / SCALE as i128;
        }
        Ok(acc.clamp(i64::MIN as i128, i64::MAX as i128) as i64)
    }

    /// Probability in basis points (0..=10 000) via a piecewise-linear sigmoid.
    pub fn probability_bps(&self, features: &[i64]) -> Result<u32, ModelError> {
        Ok(sigmoid_bps(self.predict(features)?))
    }

    /// `true` when the probability is at least `threshold_bps`.
    pub fn classify(&self, features: &[i64], threshold_bps: u32) -> Result<bool, ModelError> {
        Ok(self.probability_bps(features)? >= threshold_bps)
    }
}

/// Piecewise-linear approximation of the logistic function for a score scaled
/// by [`SCALE`]: 0 below -4.0, 10 000 above +4.0, linear in between with a
/// slightly steeper slope near zero.
pub fn sigmoid_bps(score: i64) -> u32 {
    let limit = 4 * SCALE;
    if score <= -limit {
        return 0;
    }
    if score >= limit {
        return 10_000;
    }
    // Knots (score in thousandths, probability in bps) of the logistic curve.
    const KNOTS: [(i64, i64); 9] = [
        (-4_000, 180),
        (-3_000, 474),
        (-2_000, 1_192),
        (-1_000, 2_689),
        (0, 5_000),
        (1_000, 7_311),
        (2_000, 8_808),
        (3_000, 9_526),
        (4_000, 9_820),
    ];
    let mut i = 0;
    while i + 1 < KNOTS.len() {
        let (x0, y0) = KNOTS[i];
        let (x1, y1) = KNOTS[i + 1];
        if score >= x0 && score <= x1 {
            return (y0 + (y1 - y0) * (score - x0) / (x1 - x0)) as u32;
        }
        i += 1;
    }
    5_000
}
