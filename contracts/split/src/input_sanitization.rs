//! Issue #1271: input validation and output sanitization (first slice).
//!
//! Heap-free helpers for the checks the issue lists. They complement the
//! invoice-specific guards in `validation.rs` with reusable building blocks:
//!
//! - **Input validation / constraint validation**: [`Constraint`] describes a
//!   rule (range, length, allowed characters) and [`Constraint::check`]
//!   evaluates it.
//! - **Type checking**: [`check_type`] verifies that a raw value fits the
//!   declared [`ValueType`] (for example `u32` or `bool`).
//! - **Output sanitization**: [`sanitize_into`] copies text into a caller
//!   buffer, dropping control characters and replacing markup-significant
//!   bytes so stored text is safe to render.
//!
//! It is a standalone helper and is not yet wired into any contract entry
//! point.
#![allow(dead_code)]

/// Reasons a value is rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValidationError {
    /// A number is outside its allowed range.
    OutOfRange,
    /// A byte string is shorter or longer than allowed.
    BadLength,
    /// A byte string contains a disallowed character.
    DisallowedCharacter,
    /// A raw value does not fit its declared type.
    TypeMismatch,
    /// The output buffer is too small.
    BufferTooSmall,
}

/// A rule a value must satisfy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Constraint {
    /// Integer must lie in `min..=max`.
    Range { min: i128, max: i128 },
    /// Byte string length must lie in `min..=max`.
    Length { min: usize, max: usize },
    /// Every byte must be ASCII alphanumeric, or one of `extra`.
    AlphanumericPlus { extra: &'static [u8] },
}

impl Constraint {
    /// Checks an integer against a [`Constraint::Range`]. Other kinds always pass.
    pub fn check_number(&self, value: i128) -> Result<(), ValidationError> {
        match *self {
            Constraint::Range { min, max } if value < min || value > max => Err(ValidationError::OutOfRange),
            _ => Ok(()),
        }
    }

    /// Checks a byte string against `Length` and `AlphanumericPlus`. A
    /// `Range` constraint always passes here.
    pub fn check_bytes(&self, value: &[u8]) -> Result<(), ValidationError> {
        match *self {
            Constraint::Length { min, max } if value.len() < min || value.len() > max => Err(ValidationError::BadLength),
            Constraint::AlphanumericPlus { extra } => {
                if value.iter().all(|b| b.is_ascii_alphanumeric() || extra.contains(b)) {
                    Ok(())
                } else {
                    Err(ValidationError::DisallowedCharacter)
                }
            }
            _ => Ok(()),
        }
    }
}

/// Declared type of a raw value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueType {
    /// `0` or `1`.
    Bool,
    /// Fits in `u32`.
    U32,
    /// Fits in `u64`.
    U64,
    /// Non-negative and fits in `i128` (always true for `i128` input >= 0).
    NonNegativeI128,
}

/// Verifies that `value` fits `ty`.
pub fn check_type(value: i128, ty: ValueType) -> Result<(), ValidationError> {
    let ok = match ty {
        ValueType::Bool => value == 0 || value == 1,
        ValueType::U32 => (0..=u32::MAX as i128).contains(&value),
        ValueType::U64 => (0..=u64::MAX as i128).contains(&value),
        ValueType::NonNegativeI128 => value >= 0,
    };
    if ok {
        Ok(())
    } else {
        Err(ValidationError::TypeMismatch)
    }
}

/// Copies `input` into `out`, returning the number of bytes written.
///
/// - Control characters (`< 0x20` and `0x7f`) are dropped, except that tab and
///   newline become a single space.
/// - `<`, `>`, `&`, `"` and `'` are replaced with `_` so the text cannot
///   introduce markup when rendered.
/// - Non-ASCII bytes are kept unchanged (UTF-8 sequences are not split because
///   every byte of a multi-byte sequence is `>= 0x80`).
pub fn sanitize_into(input: &[u8], out: &mut [u8]) -> Result<usize, ValidationError> {
    let mut n = 0usize;
    for &b in input {
        let mapped = match b {
            b'\t' | b'\n' | b'\r' => b' ',
            0x00..=0x1f | 0x7f => continue,
            b'<' | b'>' | b'&' | b'"' | b'\'' => b'_',
            other => other,
        };
        if n >= out.len() {
            return Err(ValidationError::BufferTooSmall);
        }
        out[n] = mapped;
        n += 1;
    }
    Ok(n)
}
