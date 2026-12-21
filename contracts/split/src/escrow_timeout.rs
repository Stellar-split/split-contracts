//! Timeout and automatic-release policy for escrow balances.

/// Lifecycle of an escrow timeout.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TimeoutStatus {
    Open,
    Released,
    Refunded,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TimeoutError {
    InvalidTimeout,
    NotExpired,
    AlreadyFinal,
}

/// A compact timeout record that callers can persist alongside an escrow.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EscrowTimeout {
    pub opened_at_ledger: u32,
    pub timeout_ledgers: u32,
    pub status: TimeoutStatus,
}

impl EscrowTimeout {
    pub fn new(opened_at_ledger: u32, timeout_ledgers: u32) -> Result<Self, TimeoutError> {
        if timeout_ledgers == 0 {
            return Err(TimeoutError::InvalidTimeout);
        }
        Ok(Self { opened_at_ledger, timeout_ledgers, status: TimeoutStatus::Open })
    }

    pub fn expires_at_ledger(&self) -> u32 {
        self.opened_at_ledger.saturating_add(self.timeout_ledgers)
    }

    pub fn is_expired(&self, current_ledger: u32) -> bool {
        self.status == TimeoutStatus::Open && current_ledger >= self.expires_at_ledger()
    }

    /// Mark the escrow released once its timeout has elapsed. This is
    /// permissionless and idempotence is enforced by the final-state check.
    pub fn auto_release(&mut self, current_ledger: u32) -> Result<(), TimeoutError> {
        if self.status != TimeoutStatus::Open {
            return Err(TimeoutError::AlreadyFinal);
        }
        if current_ledger < self.expires_at_ledger() {
            return Err(TimeoutError::NotExpired);
        }
        self.status = TimeoutStatus::Released;
        Ok(())
    }

    pub fn refund(&mut self) -> Result<(), TimeoutError> {
        if self.status != TimeoutStatus::Open {
            return Err(TimeoutError::AlreadyFinal);
        }
        self.status = TimeoutStatus::Refunded;
        Ok(())
    }
}
