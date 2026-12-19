//! Escrow dispute lifecycle and arbitrator payout helpers.

use soroban_sdk::Address;

const BPS: i128 = 10_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DisputeStatus {
    Open,
    ArbitratorAssigned,
    Resolved,
    Appealed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DisputeError {
    InvalidAmount,
    InvalidRuling,
    Unauthorized,
    InvalidStatus,
    AlreadyAssigned,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EscrowDispute {
    pub creator: Address,
    pub payer: Address,
    pub arbiter: Option<Address>,
    pub amount: i128,
    pub status: DisputeStatus,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DisputePayout {
    pub to_payer: i128,
    pub to_creator: i128,
}

impl EscrowDispute {
    pub fn open(creator: Address, payer: Address, amount: i128) -> Result<Self, DisputeError> {
        if amount < 0 {
            return Err(DisputeError::InvalidAmount);
        }
        Ok(Self { creator, payer, arbiter: None, amount, status: DisputeStatus::Open })
    }

    pub fn assign_arbiter(&mut self, arbiter: Address) -> Result<(), DisputeError> {
        if self.status != DisputeStatus::Open {
            return Err(DisputeError::InvalidStatus);
        }
        if arbiter == self.creator || arbiter == self.payer {
            return Err(DisputeError::Unauthorized);
        }
        if self.arbiter.is_some() {
            return Err(DisputeError::AlreadyAssigned);
        }
        self.arbiter = Some(arbiter);
        self.status = DisputeStatus::ArbitratorAssigned;
        Ok(())
    }

    pub fn appeal(&mut self, caller: Address) -> Result<(), DisputeError> {
        if caller != self.creator && caller != self.payer {
            return Err(DisputeError::Unauthorized);
        }
        if self.status != DisputeStatus::Resolved {
            return Err(DisputeError::InvalidStatus);
        }
        self.status = DisputeStatus::Appealed;
        Ok(())
    }

    /// Resolve the dispute. `payer_bps` is the portion returned to the payer.
    pub fn resolve(&mut self, arbiter: Address, payer_bps: u32) -> Result<DisputePayout, DisputeError> {
        if self.status != DisputeStatus::ArbitratorAssigned || self.arbiter.as_ref() != Some(&arbiter) {
            return Err(DisputeError::Unauthorized);
        }
        if payer_bps > 10_000 {
            return Err(DisputeError::InvalidRuling);
        }
        let to_payer = self
            .amount
            .checked_mul(payer_bps as i128)
            .ok_or(DisputeError::InvalidAmount)?
            / BPS;
        self.status = DisputeStatus::Resolved;
        Ok(DisputePayout { to_payer, to_creator: self.amount - to_payer })
    }
}
