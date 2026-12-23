//! Resolution and finalization helpers for disputes (issue #1258).

use alloc::vec::Vec;

const BPS: i128 = 10_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Resolution {
    Payer,
    Creator,
    Split { payer_bps: u32 },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResolutionError {
    NotOpen,
    InvalidAmount,
    InvalidShare,
    Overflow,
    AlreadyFinalized,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Distribution {
    pub payer: i128,
    pub creator: i128,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FinalizedDispute {
    pub dispute_id: u64,
    pub resolved_at: u64,
    pub ruling: Resolution,
    pub distribution: Distribution,
}

pub fn distribute(amount: i128, ruling: Resolution) -> Result<Distribution, ResolutionError> {
    if amount < 0 {
        return Err(ResolutionError::InvalidAmount);
    }
    let payer = match ruling {
        Resolution::Payer => amount,
        Resolution::Creator => 0,
        Resolution::Split { payer_bps } => {
            if payer_bps > 10_000 {
                return Err(ResolutionError::InvalidShare);
            }
            amount
                .checked_mul(payer_bps as i128)
                .ok_or(ResolutionError::Overflow)?
                / BPS
        }
    };
    Ok(Distribution {
        payer,
        creator: amount - payer,
    })
}

/// Finalizes one open dispute and returns the immutable archive entry to persist.
pub fn finalize(
    dispute_id: u64,
    amount: i128,
    ruling: Resolution,
    resolved_at: u64,
) -> Result<FinalizedDispute, ResolutionError> {
    if dispute_id == 0 {
        return Err(ResolutionError::NotOpen);
    }
    let distribution = distribute(amount, ruling)?;
    Ok(FinalizedDispute {
        dispute_id,
        resolved_at,
        ruling,
        distribution,
    })
}

pub fn is_balanced(distribution: Distribution, amount: i128) -> bool {
    distribution.payer >= 0
        && distribution.creator >= 0
        && distribution.payer.saturating_add(distribution.creator) == amount
}

/// Maximum evidence references retained for either party.
pub const MAX_EVIDENCE: usize = 10;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CaseStage {
    Open,
    Evidence,
    Resolved,
    Appealed,
    Final,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CaseError {
    WrongStage,
    EvidenceClosed,
    EvidenceLimit,
    Unauthorized,
    AppealExpired,
    InvalidRuling,
}

/// Small deterministic dispute workflow. Evidence references are hashes/IDs,
/// leaving large evidence blobs off-chain while preserving bounded on-chain state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DisputeCase {
    pub id: u64,
    pub amount: i128,
    pub stage: CaseStage,
    pub evidence_deadline: u64,
    pub appeal_deadline: u64,
    pub creator_evidence: Vec<u64>,
    pub payer_evidence: Vec<u64>,
    pub ruling: Option<Resolution>,
}

impl DisputeCase {
    pub fn open(
        id: u64,
        amount: i128,
        evidence_deadline: u64,
        appeal_window: u64,
    ) -> Result<Self, ResolutionError> {
        if id == 0 {
            return Err(ResolutionError::NotOpen);
        }
        if amount < 0 {
            return Err(ResolutionError::InvalidAmount);
        }
        Ok(Self {
            id,
            amount,
            stage: CaseStage::Open,
            evidence_deadline,
            appeal_deadline: evidence_deadline.saturating_add(appeal_window),
            creator_evidence: Vec::new(),
            payer_evidence: Vec::new(),
            ruling: None,
        })
    }
    pub fn begin_evidence(&mut self) -> Result<(), CaseError> {
        if self.stage != CaseStage::Open {
            return Err(CaseError::WrongStage);
        }
        self.stage = CaseStage::Evidence;
        Ok(())
    }
    pub fn submit_evidence(
        &mut self,
        payer: bool,
        evidence_id: u64,
        now: u64,
    ) -> Result<(), CaseError> {
        if self.stage != CaseStage::Evidence {
            return Err(CaseError::WrongStage);
        }
        if now >= self.evidence_deadline {
            return Err(CaseError::EvidenceClosed);
        }
        let items = if payer {
            &mut self.payer_evidence
        } else {
            &mut self.creator_evidence
        };
        if items.contains(&evidence_id) {
            return Err(CaseError::InvalidRuling);
        }
        if items.len() >= MAX_EVIDENCE {
            return Err(CaseError::EvidenceLimit);
        }
        items.push(evidence_id);
        Ok(())
    }
    pub fn resolve(&mut self, ruling: Resolution, now: u64) -> Result<Distribution, CaseError> {
        if self.stage != CaseStage::Evidence {
            return Err(CaseError::WrongStage);
        }
        if now < self.evidence_deadline {
            return Err(CaseError::EvidenceClosed);
        }
        let distribution = distribute(self.amount, ruling).map_err(|_| CaseError::InvalidRuling)?;
        self.ruling = Some(ruling);
        self.stage = CaseStage::Resolved;
        Ok(distribution)
    }
    pub fn appeal(&mut self, now: u64) -> Result<(), CaseError> {
        if self.stage != CaseStage::Resolved {
            return Err(CaseError::WrongStage);
        }
        if now > self.appeal_deadline {
            return Err(CaseError::AppealExpired);
        }
        self.stage = CaseStage::Appealed;
        Ok(())
    }
    pub fn finalize_appeal(&mut self, ruling: Resolution) -> Result<Distribution, CaseError> {
        if self.stage != CaseStage::Appealed {
            return Err(CaseError::WrongStage);
        }
        let distribution = distribute(self.amount, ruling).map_err(|_| CaseError::InvalidRuling)?;
        self.ruling = Some(ruling);
        self.stage = CaseStage::Final;
        Ok(distribution)
    }
}

#[cfg(test)]
mod case_tests {
    use super::*;
    fn case() -> DisputeCase {
        DisputeCase::open(7, 100, 20, 10).unwrap()
    }
    #[test]
    fn opens_with_empty_evidence() {
        let c = case();
        assert_eq!(c.stage, CaseStage::Open);
        assert!(c.creator_evidence.is_empty());
    }
    #[test]
    fn rejects_zero_id_and_negative_amount() {
        assert_eq!(DisputeCase::open(0, 1, 2, 3), Err(ResolutionError::NotOpen));
        assert_eq!(
            DisputeCase::open(1, -1, 2, 3),
            Err(ResolutionError::InvalidAmount)
        );
    }
    #[test]
    fn evidence_requires_opened_stage() {
        let mut c = case();
        assert_eq!(c.submit_evidence(true, 1, 1), Err(CaseError::WrongStage));
    }
    #[test]
    fn stores_party_evidence_separately() {
        let mut c = case();
        c.begin_evidence().unwrap();
        c.submit_evidence(true, 1, 2).unwrap();
        c.submit_evidence(false, 2, 2).unwrap();
        assert_eq!(c.payer_evidence, alloc::vec![1]);
        assert_eq!(c.creator_evidence, alloc::vec![2]);
    }
    #[test]
    fn evidence_window_is_bounded_and_deduplicated() {
        let mut c = case();
        c.begin_evidence().unwrap();
        assert_eq!(
            c.submit_evidence(true, 1, 20),
            Err(CaseError::EvidenceClosed)
        );
        c.submit_evidence(true, 1, 2).unwrap();
        assert_eq!(c.submit_evidence(true, 1, 3), Err(CaseError::InvalidRuling));
    }
    #[test]
    fn evidence_cap_is_enforced_per_party() {
        let mut c = case();
        c.begin_evidence().unwrap();
        for id in 0..MAX_EVIDENCE as u64 {
            c.submit_evidence(true, id, 2).unwrap();
        }
        assert_eq!(
            c.submit_evidence(true, 99, 2),
            Err(CaseError::EvidenceLimit)
        );
        assert_eq!(c.submit_evidence(false, 99, 2), Ok(()));
    }
    #[test]
    fn resolution_waits_for_evidence_deadline() {
        let mut c = case();
        c.begin_evidence().unwrap();
        assert_eq!(
            c.resolve(Resolution::Payer, 19),
            Err(CaseError::EvidenceClosed)
        );
    }
    #[test]
    fn resolves_and_appeals_within_window() {
        let mut c = case();
        c.begin_evidence().unwrap();
        assert_eq!(
            c.resolve(Resolution::Payer, 20),
            Ok(Distribution {
                payer: 100,
                creator: 0
            })
        );
        assert_eq!(c.appeal(30), Ok(()));
    }
    #[test]
    fn appeal_can_finalize_with_new_ruling() {
        let mut c = case();
        c.begin_evidence().unwrap();
        c.resolve(Resolution::Payer, 20).unwrap();
        c.appeal(25).unwrap();
        assert_eq!(
            c.finalize_appeal(Resolution::Creator),
            Ok(Distribution {
                payer: 0,
                creator: 100
            })
        );
        assert_eq!(c.stage, CaseStage::Final);
    }
}
