//! Issue #1292: reporting engine helpers (first slice).
//!
//! Heap-free building blocks for business-intelligence reports over numeric
//! rows. Rows are slices of `i128` values; each [`Column`] says which field it
//! reads and how to aggregate it:
//!
//! - **Report builder / custom reports**: a [`ReportSpec`] lists columns, an
//!   optional filter and an optional group-by field;
//!   [`ReportSpec::run`] aggregates the rows into a [`ReportTable`].
//! - **Scheduled reports**: [`Schedule::next_run`] computes when a recurring
//!   report is next due, and [`Schedule::is_due`] checks it.
//! - **Export formats**: [`ReportTable::write_csv`] and
//!   [`ReportTable::write_json`] render to any `core::fmt::Write` sink.
//!
//! It is not yet wired into any contract entry point.
#![allow(dead_code)]

use core::fmt::{self, Write};

/// Maximum columns per report.
pub const MAX_COLUMNS: usize = 6;
/// Maximum groups (rows) in a report.
pub const MAX_GROUPS: usize = 16;

/// How a column combines the rows in a group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Aggregation {
    /// Number of rows.
    Count,
    /// Sum of the field.
    Sum,
    /// Smallest value.
    Min,
    /// Largest value.
    Max,
}

/// One report column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Column {
    /// Header text.
    pub name: &'static str,
    /// Row field to read (ignored for [`Aggregation::Count`]).
    pub field: usize,
    /// Aggregation to apply.
    pub aggregation: Aggregation,
}

/// Errors returned while building or running a report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReportError {
    /// More columns than [`MAX_COLUMNS`].
    TooManyColumns,
    /// More distinct groups than [`MAX_GROUPS`].
    TooManyGroups,
}

/// Definition of a report.
#[derive(Clone, Copy, Debug)]
pub struct ReportSpec<'a> {
    /// Columns to produce.
    pub columns: &'a [Column],
    /// Field to group rows by; `None` aggregates everything into one row.
    pub group_by: Option<usize>,
    /// Only rows whose `field` equals `value` are included.
    pub filter_eq: Option<(usize, i128)>,
}

/// One aggregated report row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReportRow {
    /// Group key (0 when not grouping).
    pub group: i128,
    /// Aggregated values, one per column.
    pub values: [i128; MAX_COLUMNS],
    count: u32,
}

/// Aggregated report.
#[derive(Clone, Copy, Debug)]
pub struct ReportTable<'a> {
    columns: &'a [Column],
    grouped: bool,
    rows: [Option<ReportRow>; MAX_GROUPS],
    len: usize,
}

impl ReportSpec<'_> {
    /// Aggregates `rows` according to the spec.
    pub fn run<'s>(&'s self, rows: &[&[i128]]) -> Result<ReportTable<'s>, ReportError> {
        if self.columns.len() > MAX_COLUMNS {
            return Err(ReportError::TooManyColumns);
        }
        let mut table = ReportTable { columns: self.columns, grouped: self.group_by.is_some(), rows: [None; MAX_GROUPS], len: 0 };
        for row in rows {
            if let Some((field, value)) = self.filter_eq {
                if row.get(field).copied() != Some(value) {
                    continue;
                }
            }
            let key = match self.group_by {
                Some(field) => match row.get(field) {
                    Some(&k) => k,
                    None => continue,
                },
                None => 0,
            };
            let idx = match table.rows[..table.len].iter().position(|r| matches!(r, Some(r) if r.group == key)) {
                Some(i) => i,
                None => {
                    if table.len == MAX_GROUPS {
                        return Err(ReportError::TooManyGroups);
                    }
                    table.rows[table.len] = Some(ReportRow { group: key, values: [0; MAX_COLUMNS], count: 0 });
                    table.len += 1;
                    table.len - 1
                }
            };
            if let Some(out) = table.rows[idx].as_mut() {
                for (c, col) in self.columns.iter().enumerate() {
                    let v = row.get(col.field).copied().unwrap_or(0);
                    out.values[c] = match col.aggregation {
                        Aggregation::Count => out.values[c] + 1,
                        Aggregation::Sum => out.values[c].saturating_add(v),
                        Aggregation::Min => if out.count == 0 { v } else { out.values[c].min(v) },
                        Aggregation::Max => if out.count == 0 { v } else { out.values[c].max(v) },
                    };
                }
                out.count += 1;
            }
        }
        Ok(table)
    }
}

impl ReportTable<'_> {
    /// Number of result rows.
    pub fn len(&self) -> usize {
        self.len
    }

    /// `true` when no rows matched.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Row `i`.
    pub fn row(&self, i: usize) -> Option<ReportRow> {
        if i < self.len {
            self.rows[i]
        } else {
            None
        }
    }

    /// Writes the table as CSV with a header line.
    pub fn write_csv<W: Write>(&self, out: &mut W) -> fmt::Result {
        if self.grouped {
            out.write_str("group,")?;
        }
        for (i, c) in self.columns.iter().enumerate() {
            if i > 0 {
                out.write_char(',')?;
            }
            out.write_str(c.name)?;
        }
        out.write_char('\n')?;
        for r in self.rows[..self.len].iter().flatten() {
            if self.grouped {
                write!(out, "{},", r.group)?;
            }
            for i in 0..self.columns.len() {
                if i > 0 {
                    out.write_char(',')?;
                }
                write!(out, "{}", r.values[i])?;
            }
            out.write_char('\n')?;
        }
        Ok(())
    }

    /// Writes the table as a JSON array of objects. Column names are written
    /// as given, so they must not contain quotes or backslashes.
    pub fn write_json<W: Write>(&self, out: &mut W) -> fmt::Result {
        out.write_char('[')?;
        for (n, r) in self.rows[..self.len].iter().flatten().enumerate() {
            if n > 0 {
                out.write_char(',')?;
            }
            out.write_char('{')?;
            if self.grouped {
                write!(out, "\"group\":{},", r.group)?;
            }
            for (i, c) in self.columns.iter().enumerate() {
                if i > 0 {
                    out.write_char(',')?;
                }
                write!(out, "\"{}\":{}", c.name, r.values[i])?;
            }
            out.write_char('}')?;
        }
        out.write_char(']')
    }
}

/// A recurring schedule: runs every `interval` starting at `start`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Schedule {
    /// First run time.
    pub start: u64,
    /// Seconds between runs; `0` means a single run at `start`.
    pub interval: u64,
}

impl Schedule {
    /// The first scheduled time strictly after `last_run` (or `start` if the
    /// report has never run), or `None` for a finished one-off schedule.
    pub fn next_run(&self, last_run: Option<u64>) -> Option<u64> {
        match last_run {
            None => Some(self.start),
            Some(_) if self.interval == 0 => None,
            Some(last) => {
                if last < self.start {
                    return Some(self.start);
                }
                let periods = (last - self.start) / self.interval + 1;
                self.start.checked_add(periods.checked_mul(self.interval)?)
            }
        }
    }

    /// `true` when a run is due at `now`.
    pub fn is_due(&self, last_run: Option<u64>, now: u64) -> bool {
        matches!(self.next_run(last_run), Some(t) if now >= t)
    }
}
