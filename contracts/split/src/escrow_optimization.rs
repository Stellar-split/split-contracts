//! Single-pass escrow accounting helpers (issue #1342).
//!
//! These helpers keep validation and aggregation linear in the number of
//! entries and avoid intermediate allocations in callers that prepare releases.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EscrowError {
    InvalidAmount,
    Overflow,
    InsufficientBalance,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct EscrowTotals {
    pub deposited: i128,
    pub released: i128,
    pub refunded: i128,
}

impl EscrowTotals {
    pub fn available(self) -> Result<i128, EscrowError> {
        self.deposited
            .checked_sub(self.released)
            .and_then(|v| v.checked_sub(self.refunded))
            .ok_or(EscrowError::Overflow)
    }
    pub fn deposit(&mut self, amount: i128) -> Result<(), EscrowError> {
        if amount <= 0 {
            return Err(EscrowError::InvalidAmount);
        }
        self.deposited = self
            .deposited
            .checked_add(amount)
            .ok_or(EscrowError::Overflow)?;
        Ok(())
    }
    pub fn release(&mut self, amount: i128) -> Result<(), EscrowError> {
        self.consume(amount, false)
    }
    pub fn refund(&mut self, amount: i128) -> Result<(), EscrowError> {
        self.consume(amount, true)
    }
    fn consume(&mut self, amount: i128, refund: bool) -> Result<(), EscrowError> {
        if amount <= 0 {
            return Err(EscrowError::InvalidAmount);
        }
        if amount > self.available()? {
            return Err(EscrowError::InsufficientBalance);
        }
        let target = if refund {
            &mut self.refunded
        } else {
            &mut self.released
        };
        *target = target.checked_add(amount).ok_or(EscrowError::Overflow)?;
        Ok(())
    }
}

/// Aggregates positive amounts without allocating a second collection.
pub fn checked_total(amounts: &[i128]) -> Result<i128, EscrowError> {
    amounts.iter().try_fold(0i128, |sum, amount| {
        if *amount < 0 {
            return Err(EscrowError::InvalidAmount);
        }
        sum.checked_add(*amount).ok_or(EscrowError::Overflow)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn empty_total_is_zero() {
        assert_eq!(checked_total(&[]), Ok(0));
    }
    #[test]
    fn sums_large_batches_in_one_pass() {
        assert_eq!(checked_total(&[1; 10_000]), Ok(10_000));
    }
    #[test]
    fn rejects_negative_entries() {
        assert_eq!(checked_total(&[2, -1]), Err(EscrowError::InvalidAmount));
    }
    #[test]
    fn detects_aggregate_overflow() {
        assert_eq!(checked_total(&[i128::MAX, 1]), Err(EscrowError::Overflow));
    }
    #[test]
    fn deposits_then_releases_balance() {
        let mut x = EscrowTotals::default();
        x.deposit(40).unwrap();
        x.release(15).unwrap();
        assert_eq!(x.available(), Ok(25));
    }
    #[test]
    fn release_and_refund_share_one_available_balance() {
        let mut x = EscrowTotals::default();
        x.deposit(10).unwrap();
        x.release(6).unwrap();
        x.refund(4).unwrap();
        assert_eq!(x.available(), Ok(0));
    }
    #[test]
    fn rejects_over_release_without_mutating_state() {
        let mut x = EscrowTotals::default();
        x.deposit(8).unwrap();
        assert_eq!(x.release(9), Err(EscrowError::InsufficientBalance));
        assert_eq!(x.available(), Ok(8));
    }
    #[test]
    fn rejects_zero_deposit_and_release() {
        let mut x = EscrowTotals::default();
        assert_eq!(x.deposit(0), Err(EscrowError::InvalidAmount));
        assert_eq!(x.release(0), Err(EscrowError::InvalidAmount));
    }
}
