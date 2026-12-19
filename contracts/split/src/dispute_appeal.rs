//! Appeal lifecycle for dispute decisions (issue #1259).

pub const MAX_APPEAL_REASON_BYTES: usize = 512;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AppealStatus { Submitted, UnderReview, Upheld, Overturned, Rejected }

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AppealError { WindowExpired, EmptyReason, ReasonTooLong, AlreadyAppealed, InvalidStatus }

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Appeal {
    pub dispute_id: u64,
    pub appellant: u64,
    pub submitted_at: u64,
    pub review_deadline: u64,
    pub status: AppealStatus,
}

pub fn validate_submission(decision_at: u64, now: u64, window: u64, reason_len: usize) -> Result<(), AppealError> {
    if now.saturating_sub(decision_at) > window { return Err(AppealError::WindowExpired); }
    if reason_len == 0 { return Err(AppealError::EmptyReason); }
    if reason_len > MAX_APPEAL_REASON_BYTES { return Err(AppealError::ReasonTooLong); }
    Ok(())
}

pub fn submit(dispute_id: u64, appellant: u64, decision_at: u64, now: u64, window: u64, review_window: u64, reason_len: usize) -> Result<Appeal, AppealError> {
    validate_submission(decision_at, now, window, reason_len)?;
    Ok(Appeal { dispute_id, appellant, submitted_at: now, review_deadline: now.saturating_add(review_window), status: AppealStatus::Submitted })
}

pub fn begin_review(appeal: &mut Appeal) -> Result<(), AppealError> {
    if appeal.status != AppealStatus::Submitted { return Err(AppealError::InvalidStatus); }
    appeal.status = AppealStatus::UnderReview; Ok(())
}

/// Applies the review result. An overturned appeal replaces the prior ruling;
/// the caller supplies and persists the replacement resolution separately.
pub fn decide(appeal: &mut Appeal, overturn: bool) -> Result<(), AppealError> {
    if appeal.status != AppealStatus::UnderReview { return Err(AppealError::InvalidStatus); }
    appeal.status = if overturn { AppealStatus::Overturned } else { AppealStatus::Upheld }; Ok(())
}
