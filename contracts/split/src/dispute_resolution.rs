//! Resolution and finalization helpers for disputes (issue #1258).

const BPS: i128 = 10_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Resolution { Payer, Creator, Split { payer_bps: u32 } }

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResolutionError { NotOpen, InvalidAmount, InvalidShare, Overflow, AlreadyFinalized }

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Distribution { pub payer: i128, pub creator: i128 }

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FinalizedDispute { pub dispute_id: u64, pub resolved_at: u64, pub ruling: Resolution, pub distribution: Distribution }

pub fn distribute(amount: i128, ruling: Resolution) -> Result<Distribution, ResolutionError> {
    if amount < 0 { return Err(ResolutionError::InvalidAmount); }
    let payer = match ruling {
        Resolution::Payer => amount,
        Resolution::Creator => 0,
        Resolution::Split { payer_bps } => {
            if payer_bps > 10_000 { return Err(ResolutionError::InvalidShare); }
            amount.checked_mul(payer_bps as i128).ok_or(ResolutionError::Overflow)? / BPS
        }
    };
    Ok(Distribution { payer, creator: amount - payer })
}

/// Finalizes one open dispute and returns the immutable archive entry to persist.
pub fn finalize(
    dispute_id: u64,
    amount: i128,
    ruling: Resolution,
    resolved_at: u64,
) -> Result<FinalizedDispute, ResolutionError> {
    if dispute_id == 0 { return Err(ResolutionError::NotOpen); }
    let distribution = distribute(amount, ruling)?;
    Ok(FinalizedDispute { dispute_id, resolved_at, ruling, distribution })
}

pub fn is_balanced(distribution: Distribution, amount: i128) -> bool {
    distribution.payer >= 0 && distribution.creator >= 0 && distribution.payer.saturating_add(distribution.creator) == amount
}
