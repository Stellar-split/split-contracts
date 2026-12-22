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
//! It is wired into transaction-level validation through the
//! [`validate_transaction_input`] and [`sanitize_transaction_output`] entry
//! points below, which combine these helpers with transaction-specific checks.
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
    /// A transaction field is empty or otherwise structurally invalid.
    InvalidTransaction,
    /// A transaction amount is zero or negative.
    NonPositiveAmount,
    /// A transaction amount exceeds the configured maximum.
    AmountTooLarge,
    /// The sender and recipient are the same account.
    SelfTransfer,
    /// The transaction memo exceeds the allowed length.
    MemoTooLong,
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

/// Maximum length of a transaction memo, in bytes.
pub const MAX_MEMO_LEN: usize = 128;

/// Maximum length of an account identifier, in bytes.
pub const MAX_ACCOUNT_ID_LEN: usize = 64;

/// A transaction as seen by the validation layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransactionInput<'a> {
    /// Sender account identifier.
    pub sender: &'a [u8],
    /// Recipient account identifier.
    pub recipient: &'a [u8],
    /// Transfer amount, in the smallest unit.
    pub amount: i128,
    /// Optional free-form memo.
    pub memo: &'a [u8],
}

/// Account identifiers must be non-empty ASCII alphanumerics plus `_` and `-`.
const ACCOUNT_EXTRA: &[u8] = b"_-";

/// Memos may contain printable ASCII plus spaces and common punctuation.
const MEMO_EXTRA: &[u8] = b" .,:;!?-_/@#()[]";

/// Validates a transaction's inputs, returning the first error found.
///
/// Checks, in order:
/// 1. Sender and recipient are non-empty, within [`MAX_ACCOUNT_ID_LEN`], and
///    contain only allowed characters.
/// 2. Sender and recipient differ (no self-transfers).
/// 3. The amount is positive and fits in `u64`.
/// 4. The memo is within [`MAX_MEMO_LEN`] and contains only allowed bytes.
pub fn validate_transaction_input(tx: &TransactionInput<'_>) -> Result<(), ValidationError> {
    let id_len = Constraint::Length { min: 1, max: MAX_ACCOUNT_ID_LEN };
    let id_chars = Constraint::AlphanumericPlus { extra: ACCOUNT_EXTRA };

    if tx.sender.is_empty() || tx.recipient.is_empty() {
        return Err(ValidationError::InvalidTransaction);
    }
    id_len.check_bytes(tx.sender)?;
    id_chars.check_bytes(tx.sender)?;
    id_len.check_bytes(tx.recipient)?;
    id_chars.check_bytes(tx.recipient)?;

    if tx.sender == tx.recipient {
        return Err(ValidationError::SelfTransfer);
    }

    if tx.amount <= 0 {
        return Err(ValidationError::NonPositiveAmount);
    }
    check_type(tx.amount, ValueType::U64)?;
    Constraint::Range { min: 1, max: u64::MAX as i128 }.check_number(tx.amount)?;

    if tx.memo.len() > MAX_MEMO_LEN {
        return Err(ValidationError::MemoTooLong);
    }
    Constraint::AlphanumericPlus { extra: MEMO_EXTRA }.check_bytes(tx.memo)?;

    Ok(())
}

/// Sanitizes a transaction memo into `out` after validating it.
///
/// Runs [`validate_transaction_input`] first so callers get a consistent error
/// for invalid transactions, then delegates to [`sanitize_into`].
pub fn sanitize_transaction_output(
    tx: &TransactionInput<'_>,
    out: &mut [u8],
) -> Result<usize, ValidationError> {
    validate_transaction_input(tx)?;
    sanitize_into(tx.memo, out)
}
