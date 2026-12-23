//! Appeal lifecycle for dispute decisions (issues #1259 and #1347).
//!
//! Supports creating an appeal inside a bounded window, starting a review,
//! issuing an initial decision, safely overriding that decision at most once,
//! and recording every transition in a bounded per-dispute history.

use soroban_sdk::{contracttype, Env, Vec};

pub const MAX_APPEAL_REASON_BYTES: usize = 512;
/// Maximum history entries retained across all appeals in one history buffer.
pub const MAX_APPEAL_HISTORY: u32 = 64;
/// Number of times a reviewed decision may be overridden.
pub const MAX_DECISION_OVERRIDES: u32 = 1;

#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AppealStatus {
    Submitted,
    UnderReview,
    Upheld,
    Overturned,
    Rejected,
}

#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AppealAction {
    Submitted,
    ReviewStarted,
    Upheld,
    Overturned,
    Rejected,
    Overridden,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AppealError {
    WindowExpired,
    EmptyReason,
    ReasonTooLong,
    AlreadyAppealed,
    InvalidStatus,
    ReviewDeadlinePassed,
    HistoryFull,
    OverrideNotAllowed,
    AlreadyFinal,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Appeal {
    pub dispute_id: u64,
    pub appellant: u64,
    pub submitted_at: u64,
    pub review_deadline: u64,
    pub status: AppealStatus,
    /// Number of times the initial decision has been overridden.
    pub override_count: u32,
}

/// One immutable transition in an appeal's lifecycle.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AppealHistoryEntry {
    pub dispute_id: u64,
    pub sequence: u32,
    pub action: AppealAction,
    pub from_status: AppealStatus,
    pub to_status: AppealStatus,
    pub actor: u64,
    pub timestamp: u64,
}

/// Bounded, append-only appeal history buffer.
#[derive(Clone, Debug)]
pub struct AppealHistory {
    entries: Vec<AppealHistoryEntry>,
    next_sequence: u32,
}

impl AppealHistory {
    pub fn new(env: &Env) -> Self {
        Self {
            entries: Vec::new(env),
            next_sequence: 1,
        }
    }

    /// Append a history entry. Returns `HistoryFull` when the buffer is full.
    #[allow(clippy::too_many_arguments)]
    pub fn record(
        &mut self,
        _env: &Env,
        dispute_id: u64,
        action: AppealAction,
        from_status: AppealStatus,
        to_status: AppealStatus,
        actor: u64,
        timestamp: u64,
    ) -> Result<(), AppealError> {
        if self.entries.len() >= MAX_APPEAL_HISTORY {
            return Err(AppealError::HistoryFull);
        }
        let sequence = self.next_sequence;
        self.next_sequence = self.next_sequence.saturating_add(1);
        self.entries.push_back(AppealHistoryEntry {
            dispute_id,
            sequence,
            action,
            from_status,
            to_status,
            actor,
            timestamp,
        });
        Ok(())
    }

    pub fn entries(&self) -> Vec<AppealHistoryEntry> {
        self.entries.clone()
    }

    /// Return the ordered history for a single dispute.
    pub fn for_dispute(&self, env: &Env, dispute_id: u64) -> Vec<AppealHistoryEntry> {
        let mut result = Vec::new(env);
        for entry in self.entries.iter() {
            if entry.dispute_id == dispute_id {
                result.push_back(entry);
            }
        }
        result
    }

    pub fn len(&self) -> u32 {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

pub fn validate_submission(
    decision_at: u64,
    now: u64,
    window: u64,
    reason_len: usize,
) -> Result<(), AppealError> {
    if now.saturating_sub(decision_at) > window {
        return Err(AppealError::WindowExpired);
    }
    if reason_len == 0 {
        return Err(AppealError::EmptyReason);
    }
    if reason_len > MAX_APPEAL_REASON_BYTES {
        return Err(AppealError::ReasonTooLong);
    }
    Ok(())
}

/// Create an appeal for a dispute decision.
pub fn submit(
    dispute_id: u64,
    appellant: u64,
    decision_at: u64,
    now: u64,
    window: u64,
    review_window: u64,
    reason_len: usize,
) -> Result<Appeal, AppealError> {
    validate_submission(decision_at, now, window, reason_len)?;
    Ok(Appeal {
        dispute_id,
        appellant,
        submitted_at: now,
        review_deadline: now.saturating_add(review_window),
        status: AppealStatus::Submitted,
        override_count: 0,
    })
}

/// Create an appeal and record its creation in `history`.
#[allow(clippy::too_many_arguments)]
pub fn submit_recorded(
    env: &Env,
    history: &mut AppealHistory,
    dispute_id: u64,
    appellant: u64,
    decision_at: u64,
    now: u64,
    window: u64,
    review_window: u64,
    reason_len: usize,
) -> Result<Appeal, AppealError> {
    let appeal = submit(
        dispute_id,
        appellant,
        decision_at,
        now,
        window,
        review_window,
        reason_len,
    )?;
    history.record(
        env,
        dispute_id,
        AppealAction::Submitted,
        AppealStatus::Submitted,
        AppealStatus::Submitted,
        appellant,
        now,
    )?;
    Ok(appeal)
}

pub fn begin_review(appeal: &mut Appeal) -> Result<(), AppealError> {
    if appeal.status != AppealStatus::Submitted {
        return Err(AppealError::InvalidStatus);
    }
    appeal.status = AppealStatus::UnderReview;
    Ok(())
}

/// Start a review, enforcing the review deadline and recording the transition.
pub fn begin_review_recorded(
    env: &Env,
    appeal: &mut Appeal,
    history: &mut AppealHistory,
    actor: u64,
    now: u64,
) -> Result<(), AppealError> {
    if now > appeal.review_deadline {
        return Err(AppealError::ReviewDeadlinePassed);
    }
    let from = appeal.status;
    begin_review(appeal)?;
    history.record(
        env,
        appeal.dispute_id,
        AppealAction::ReviewStarted,
        from,
        appeal.status,
        actor,
        now,
    )
}

/// Applies the review result. An overturned appeal replaces the prior ruling;
/// the caller supplies and persists the replacement resolution separately.
pub fn decide(appeal: &mut Appeal, overturn: bool) -> Result<(), AppealError> {
    if appeal.status != AppealStatus::UnderReview {
        return Err(AppealError::InvalidStatus);
    }
    appeal.status = if overturn {
        AppealStatus::Overturned
    } else {
        AppealStatus::Upheld
    };
    Ok(())
}

/// Apply the initial review decision and record it in `history`.
pub fn decide_recorded(
    env: &Env,
    appeal: &mut Appeal,
    history: &mut AppealHistory,
    overturn: bool,
    actor: u64,
    now: u64,
) -> Result<(), AppealError> {
    let from = appeal.status;
    decide(appeal, overturn)?;
    let action = if overturn {
        AppealAction::Overturned
    } else {
        AppealAction::Upheld
    };
    history.record(
        env,
        appeal.dispute_id,
        action,
        from,
        appeal.status,
        actor,
        now,
    )
}

/// Safely override a reviewed decision.
///
/// Only a decided appeal (`Upheld` or `Overturned`) may be overridden, the new
/// outcome must differ from the current outcome, and at most
/// [`MAX_DECISION_OVERRIDES`] override is permitted. The transition is recorded
/// as an [`AppealAction::Overridden`] history entry.
pub fn override_decision(
    env: &Env,
    appeal: &mut Appeal,
    history: &mut AppealHistory,
    new_overturn: bool,
    actor: u64,
    now: u64,
) -> Result<(), AppealError> {
    if !matches!(appeal.status, AppealStatus::Upheld | AppealStatus::Overturned) {
        return Err(AppealError::OverrideNotAllowed);
    }
    if appeal.override_count >= MAX_DECISION_OVERRIDES {
        return Err(AppealError::OverrideNotAllowed);
    }
    let from = appeal.status;
    let to = if new_overturn {
        AppealStatus::Overturned
    } else {
        AppealStatus::Upheld
    };
    if from == to {
        return Err(AppealError::OverrideNotAllowed);
    }
    appeal.status = to;
    appeal.override_count = appeal.override_count.saturating_add(1);
    history.record(
        env,
        appeal.dispute_id,
        AppealAction::Overridden,
        from,
        to,
        actor,
        now,
    )
}

/// Reject an appeal that did not pass review. Rejected appeals are final and
/// cannot subsequently be overridden.
pub fn reject(
    env: &Env,
    appeal: &mut Appeal,
    history: &mut AppealHistory,
    actor: u64,
    now: u64,
) -> Result<(), AppealError> {
    if matches!(
        appeal.status,
        AppealStatus::Upheld
            | AppealStatus::Overturned
            | AppealStatus::Rejected
    ) {
        return Err(AppealError::AlreadyFinal);
    }
    let from = appeal.status;
    appeal.status = AppealStatus::Rejected;
    history.record(
        env,
        appeal.dispute_id,
        AppealAction::Rejected,
        from,
        appeal.status,
        actor,
        now,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn submit_creates_appeal_with_deadline() {
        let appeal = submit(7, 42, 1_000, 1_500, 1_000, 2_000, 128).unwrap();
        assert_eq!(appeal.dispute_id, 7);
        assert_eq!(appeal.appellant, 42);
        assert_eq!(appeal.submitted_at, 1_500);
        assert_eq!(appeal.review_deadline, 3_500);
        assert_eq!(appeal.status, AppealStatus::Submitted);
        assert_eq!(appeal.override_count, 0);
    }

    #[test]
    fn submit_rejects_expired_window_and_bad_reason() {
        assert_eq!(
            validate_submission(1_000, 2_500, 1_000, 10),
            Err(AppealError::WindowExpired)
        );
        assert_eq!(
            validate_submission(1_000, 1_100, 1_000, 0),
            Err(AppealError::EmptyReason)
        );
        assert_eq!(
            validate_submission(1_000, 1_100, 1_000, MAX_APPEAL_REASON_BYTES + 1),
            Err(AppealError::ReasonTooLong)
        );
        // Boundary values are accepted: exactly at deadline and max length.
        assert!(validate_submission(1_000, 2_000, 1_000, MAX_APPEAL_REASON_BYTES).is_ok());
    }

    #[test]
    fn review_transitions_and_enforces_deadline() {
        let env = Env::default();
        let mut history = AppealHistory::new(&env);
        let mut appeal = submit(1, 10, 100, 150, 100, 50, 20).unwrap();
        // review_deadline = 200
        assert_eq!(
            begin_review_recorded(&env, &mut appeal, &mut history, 10, 201),
            Err(AppealError::ReviewDeadlinePassed)
        );
        assert_eq!(appeal.status, AppealStatus::Submitted);

        begin_review_recorded(&env, &mut appeal, &mut history, 10, 200).unwrap();
        assert_eq!(appeal.status, AppealStatus::UnderReview);
        assert_eq!(
            begin_review(&mut appeal),
            Err(AppealError::InvalidStatus)
        );
        assert_eq!(history.len(), 1);
    }

    #[test]
    fn decision_upholds_or_overturns_only_after_review() {
        let env = Env::default();
        let mut history = AppealHistory::new(&env);
        let mut appeal = submit(2, 11, 100, 150, 100, 50, 20).unwrap();
        assert_eq!(decide(&mut appeal, true), Err(AppealError::InvalidStatus));

        begin_review_recorded(&env, &mut appeal, &mut history, 11, 160).unwrap();
        decide_recorded(&env, &mut appeal, &mut history, false, 12, 170).unwrap();
        assert_eq!(appeal.status, AppealStatus::Upheld);

        let mut overturned = submit(3, 11, 100, 150, 100, 50, 20).unwrap();
        begin_review(&mut overturned).unwrap();
        decide(&mut overturned, true).unwrap();
        assert_eq!(overturned.status, AppealStatus::Overturned);
    }

    #[test]
    fn override_decision_flips_once_and_rejects_invalid() {
        let env = Env::default();
        let mut history = AppealHistory::new(&env);
        let mut appeal = submit(4, 20, 100, 120, 100, 50, 20).unwrap();

        // Cannot override before a decision exists.
        assert_eq!(
            override_decision(&env, &mut appeal, &mut history, false, 21, 130),
            Err(AppealError::OverrideNotAllowed)
        );

        begin_review_recorded(&env, &mut appeal, &mut history, 20, 125).unwrap();
        decide_recorded(&env, &mut appeal, &mut history, true, 21, 130).unwrap();
        assert_eq!(appeal.status, AppealStatus::Overturned);

        // No-op override is rejected without consuming the override budget.
        assert_eq!(
            override_decision(&env, &mut appeal, &mut history, true, 21, 131),
            Err(AppealError::OverrideNotAllowed)
        );
        override_decision(&env, &mut appeal, &mut history, false, 21, 132).unwrap();
        assert_eq!(appeal.status, AppealStatus::Upheld);
        assert_eq!(appeal.override_count, 1);

        // A second override is refused.
        assert_eq!(
            override_decision(&env, &mut appeal, &mut history, true, 21, 133),
            Err(AppealError::OverrideNotAllowed)
        );
    }

    #[test]
    fn history_tracks_full_lifecycle_in_order() {
        let env = Env::default();
        let mut history = AppealHistory::new(&env);
        let mut appeal =
            submit_recorded(&env, &mut history, 9, 30, 100, 120, 100, 50, 10).unwrap();
        begin_review_recorded(&env, &mut appeal, &mut history, 30, 125).unwrap();
        decide_recorded(&env, &mut appeal, &mut history, true, 31, 130).unwrap();
        override_decision(&env, &mut appeal, &mut history, false, 32, 140).unwrap();
        reject(&env, &mut appeal, &mut history, 32, 141).unwrap_err();

        let entries = history.for_dispute(&env, 9);
        assert_eq!(entries.len(), 4);
        let actions = [
            AppealAction::Submitted,
            AppealAction::ReviewStarted,
            AppealAction::Overturned,
            AppealAction::Overridden,
        ];
        for (i, action) in actions.iter().enumerate() {
            let entry = entries.get(i as u32).unwrap();
            assert_eq!(entry.sequence, (i + 1) as u32);
            assert_eq!(entry.action, *action);
        }
        assert_eq!(entries.get(0).unwrap().to_status, AppealStatus::Submitted);
        assert_eq!(entries.get(1).unwrap().to_status, AppealStatus::UnderReview);
        assert_eq!(entries.get(2).unwrap().to_status, AppealStatus::Overturned);
        assert_eq!(entries.get(3).unwrap().to_status, AppealStatus::Upheld);
        // History for an unrelated dispute is empty.
        assert!(history.for_dispute(&env, 99).is_empty());
    }
}
