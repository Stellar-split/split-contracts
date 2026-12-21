//! Issue #1263: explicit state and fund recovery procedures for disputes.

use soroban_sdk::{contracttype, Address, String};

#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecoveryStatus {
    Requested,
    Approved,
    Executed,
    Failed,
    Cancelled,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecoveryError {
    InvalidAmount,
    WrongState,
    Unauthorized,
    AlreadyFinal,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecoveryPlan {
    pub dispute_id: u64,
    pub requester: Address,
    pub approver: Option<Address>,
    pub amount: i128,
    pub requested_at: u64,
    pub status: RecoveryStatus,
    pub failure_reason: Option<String>,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecoveryOutcome {
    pub dispute_id: u64,
    pub amount: i128,
    pub executed_by: Address,
    pub executed_at: u64,
}

pub fn request(
    dispute_id: u64,
    requester: Address,
    amount: i128,
    now: u64,
) -> Result<RecoveryPlan, RecoveryError> {
    if amount < 0 {
        return Err(RecoveryError::InvalidAmount);
    }
    Ok(RecoveryPlan {
        dispute_id,
        requester,
        approver: None,
        amount,
        requested_at: now,
        status: RecoveryStatus::Requested,
        failure_reason: None,
    })
}

pub fn approve(plan: &mut RecoveryPlan, approver: Address) -> Result<(), RecoveryError> {
    if plan.status != RecoveryStatus::Requested {
        return Err(RecoveryError::WrongState);
    }
    if approver == plan.requester {
        return Err(RecoveryError::Unauthorized);
    }
    plan.approver = Some(approver);
    plan.status = RecoveryStatus::Approved;
    Ok(())
}

pub fn execute(
    plan: &mut RecoveryPlan,
    executor: Address,
    now: u64,
) -> Result<RecoveryOutcome, RecoveryError> {
    if plan.status != RecoveryStatus::Approved {
        return Err(RecoveryError::WrongState);
    }
    plan.status = RecoveryStatus::Executed;
    Ok(RecoveryOutcome {
        dispute_id: plan.dispute_id,
        amount: plan.amount,
        executed_by: executor,
        executed_at: now,
    })
}

pub fn fail(plan: &mut RecoveryPlan, reason: String) -> Result<(), RecoveryError> {
    if matches!(
        plan.status,
        RecoveryStatus::Executed | RecoveryStatus::Cancelled
    ) {
        return Err(RecoveryError::AlreadyFinal);
    }
    plan.failure_reason = Some(reason);
    plan.status = RecoveryStatus::Failed;
    Ok(())
}

pub fn cancel(plan: &mut RecoveryPlan) -> Result<(), RecoveryError> {
    if matches!(
        plan.status,
        RecoveryStatus::Executed | RecoveryStatus::Cancelled
    ) {
        return Err(RecoveryError::AlreadyFinal);
    }
    plan.status = RecoveryStatus::Cancelled;
    Ok(())
}

pub fn can_recover(status: RecoveryStatus) -> bool {
    status == RecoveryStatus::Approved
}
