//! Issue #1288: filtering and query helpers (first slice).
//!
//! A small, heap-free query language over fixed-width records, complementing
//! the event-specific filters in `invoice_event_filtering.rs`:
//!
//! - **Query DSL**: a [`Query`] is up to [`MAX_CONDITIONS`] [`Condition`]s
//!   (`field op value`) joined by [`Combine::All`] or [`Combine::Any`].
//! - **Complex filters**: [`Query::matches`] evaluates a record;
//!   [`Query::select`] writes the indices of matching records into a caller
//!   buffer.
//! - **Aggregations**: [`aggregate`] computes count, sum, min, max and
//!   average in a single pass over the matches.
//! - **Performance**: evaluation short-circuits, and a query with no
//!   conditions matches everything without reading any field.
//!
//! A record is a slice of `i128` field values, so an invoice or payment is
//! described by assigning each attribute a field index. It is not yet wired
//! into any contract entry point.
#![allow(dead_code)]

/// Maximum conditions in one query.
pub const MAX_CONDITIONS: usize = 8;

/// Comparison operator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    /// `field == value`
    Eq,
    /// `field != value`
    Ne,
    /// `field < value`
    Lt,
    /// `field <= value`
    Le,
    /// `field > value`
    Gt,
    /// `field >= value`
    Ge,
}

/// How conditions combine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Combine {
    /// Every condition must hold (AND).
    All,
    /// At least one condition must hold (OR).
    Any,
}

/// One comparison against a record field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Condition {
    /// Index into the record.
    pub field: usize,
    /// Operator.
    pub op: Op,
    /// Value to compare against.
    pub value: i128,
}

impl Condition {
    /// Evaluates against `record`. A missing field never matches.
    pub fn eval(&self, record: &[i128]) -> bool {
        let Some(&actual) = record.get(self.field) else {
            return false;
        };
        match self.op {
            Op::Eq => actual == self.value,
            Op::Ne => actual != self.value,
            Op::Lt => actual < self.value,
            Op::Le => actual <= self.value,
            Op::Gt => actual > self.value,
            Op::Ge => actual >= self.value,
        }
    }
}

/// Errors returned when building or running a query.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueryError {
    /// More than [`MAX_CONDITIONS`] conditions.
    TooManyConditions,
    /// The output buffer is too small.
    BufferTooSmall,
}

/// A filter over records.
#[derive(Clone, Copy, Debug)]
pub struct Query {
    conditions: [Option<Condition>; MAX_CONDITIONS],
    len: usize,
    combine: Combine,
}

impl Query {
    /// Creates a query with no conditions (matches everything).
    pub const fn new(combine: Combine) -> Self {
        Self { conditions: [None; MAX_CONDITIONS], len: 0, combine }
    }

    /// Adds a condition.
    pub fn with(mut self, field: usize, op: Op, value: i128) -> Result<Self, QueryError> {
        if self.len == MAX_CONDITIONS {
            return Err(QueryError::TooManyConditions);
        }
        self.conditions[self.len] = Some(Condition { field, op, value });
        self.len += 1;
        Ok(self)
    }

    /// `true` if `record` satisfies the query.
    pub fn matches(&self, record: &[i128]) -> bool {
        if self.len == 0 {
            return true;
        }
        let mut conds = self.conditions[..self.len].iter().flatten();
        match self.combine {
            Combine::All => conds.all(|c| c.eval(record)),
            Combine::Any => conds.any(|c| c.eval(record)),
        }
    }

    /// Writes the indices of matching records into `out`; returns how many
    /// matched.
    pub fn select(&self, records: &[&[i128]], out: &mut [usize]) -> Result<usize, QueryError> {
        let mut n = 0usize;
        for (i, record) in records.iter().enumerate() {
            if self.matches(record) {
                if n >= out.len() {
                    return Err(QueryError::BufferTooSmall);
                }
                out[n] = i;
                n += 1;
            }
        }
        Ok(n)
    }
}

/// Result of [`aggregate`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Aggregate {
    /// Number of matching records.
    pub count: u32,
    /// Sum of the aggregated field (saturating).
    pub sum: i128,
    /// Smallest value, or `None` when nothing matched.
    pub min: Option<i128>,
    /// Largest value, or `None` when nothing matched.
    pub max: Option<i128>,
}

impl Aggregate {
    /// Integer average (rounded toward zero), or `None` when nothing matched.
    pub fn average(&self) -> Option<i128> {
        if self.count == 0 {
            None
        } else {
            Some(self.sum / self.count as i128)
        }
    }
}

/// Aggregates `field` over the records matching `query`. Records lacking
/// `field` are skipped.
pub fn aggregate(query: &Query, records: &[&[i128]], field: usize) -> Aggregate {
    let mut agg = Aggregate { count: 0, sum: 0, min: None, max: None };
    for record in records {
        if !query.matches(record) {
            continue;
        }
        let Some(&v) = record.get(field) else {
            continue;
        };
        agg.count += 1;
        agg.sum = agg.sum.saturating_add(v);
        agg.min = Some(agg.min.map_or(v, |m| m.min(v)));
        agg.max = Some(agg.max.map_or(v, |m| m.max(v)));
    }
    agg
}
