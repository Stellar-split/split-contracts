//! Issue #1261: a bounded audit trail for dispute operations and decisions.
//!
//! The trail is deliberately kept as a small, self-contained helper.  Callers
//! can append operation, decision, and access records, then query the records
//! for one dispute in ledger order.  A bounded buffer prevents an untrusted
//! dispute from growing storage without limit.

use soroban_sdk::{contracttype, Address, Env, String, Vec};

/// Maximum records retained by one trail instance.
pub const MAX_ENTRIES: u32 = 128;

#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AuditOperation {
    Opened,
    EvidenceSubmitted,
    DecisionRecorded,
    Resolved,
    Accessed,
}

#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DisputeDecision {
    Pending,
    Release,
    Refund,
    Split,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DisputeAuditEntry {
    pub dispute_id: u64,
    pub operation: AuditOperation,
    pub actor: Address,
    pub decision: DisputeDecision,
    pub authorized: bool,
    pub ledger: u32,
    pub timestamp: u64,
    pub detail: String,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DisputeAuditSummary {
    pub operations: u32,
    pub decisions: u32,
    pub accesses: u32,
    pub unauthorized_accesses: u32,
    pub last_ledger: u32,
}

/// In-memory representation suitable for persisting in a contract namespace.
#[derive(Clone, Debug)]
pub struct DisputeAuditTrail {
    entries: Vec<DisputeAuditEntry>,
}

impl DisputeAuditTrail {
    pub fn new(env: &Env) -> Self {
        Self {
            entries: Vec::new(env),
        }
    }

    /// Append a record. Returns `false` when the bounded trail is full.
    pub fn record(&mut self, entry: DisputeAuditEntry) -> bool {
        if self.entries.len() >= MAX_ENTRIES {
            return false;
        }
        self.entries.push_back(entry);
        true
    }

    pub fn record_operation(
        &mut self,
        env: &Env,
        dispute_id: u64,
        operation: AuditOperation,
        actor: Address,
        detail: String,
    ) -> bool {
        self.record(DisputeAuditEntry {
            dispute_id,
            operation,
            actor,
            decision: DisputeDecision::Pending,
            authorized: true,
            ledger: env.ledger().sequence(),
            timestamp: env.ledger().timestamp(),
            detail,
        })
    }

    pub fn record_decision(
        &mut self,
        env: &Env,
        dispute_id: u64,
        actor: Address,
        decision: DisputeDecision,
        detail: String,
    ) -> bool {
        self.record(DisputeAuditEntry {
            dispute_id,
            operation: AuditOperation::DecisionRecorded,
            actor,
            decision,
            authorized: true,
            ledger: env.ledger().sequence(),
            timestamp: env.ledger().timestamp(),
            detail,
        })
    }

    pub fn record_access(
        &mut self,
        env: &Env,
        dispute_id: u64,
        actor: Address,
        authorized: bool,
        detail: String,
    ) -> bool {
        self.record(DisputeAuditEntry {
            dispute_id,
            operation: AuditOperation::Accessed,
            actor,
            decision: DisputeDecision::Pending,
            authorized,
            ledger: env.ledger().sequence(),
            timestamp: env.ledger().timestamp(),
            detail,
        })
    }

    pub fn entries(&self) -> Vec<DisputeAuditEntry> {
        self.entries.clone()
    }

    /// Return the timeline for one dispute in append order.
    pub fn timeline(&self, env: &Env, dispute_id: u64) -> Vec<DisputeAuditEntry> {
        let mut result = Vec::new(env);
        for entry in self.entries.iter() {
            if entry.dispute_id == dispute_id {
                result.push_back(entry);
            }
        }
        result
    }

    pub fn summary(&self) -> DisputeAuditSummary {
        let mut summary = DisputeAuditSummary {
            operations: 0,
            decisions: 0,
            accesses: 0,
            unauthorized_accesses: 0,
            last_ledger: 0,
        };
        for entry in self.entries.iter() {
            match entry.operation {
                AuditOperation::DecisionRecorded => summary.decisions += 1,
                AuditOperation::Accessed => {
                    summary.accesses += 1;
                    if !entry.authorized {
                        summary.unauthorized_accesses += 1;
                    }
                }
                _ => summary.operations += 1,
            }
            summary.last_ledger = summary.last_ledger.max(entry.ledger);
        }
        summary
    }
}
