//! Issue #1341: On-chain compliance verification system.
//!
//! Standalone Soroban contract implementing a complete compliance engine for
//! StellarSplit:
//!
//! - **Rule engine** — admin-managed, typed [`ComplianceRule`] definitions
//!   (amount bounds, recipient fan-out limits, KYC thresholds, co-signer
//!   thresholds, deadline horizon bounds, allowed-payer restrictions, funding
//!   token allowlisting, and sanctions screening) with update, enable/disable,
//!   and removal controls.
//! - **Automated compliance checks** — deterministic evaluation of all enabled
//!   rules against an [`InvoiceComplianceSubject`] (single, read-only preview,
//!   and bounded batch verification), plus `SplitContract`-compatible
//!   `check(address)` / `is_compliant(address)` hooks.
//! - **Clear reporting** — structured per-rule [`RuleCheckResult`] diagnostics
//!   inside persisted [`ComplianceReport`] records (bounded ring history plus
//!   per-invoice latest lookup) and contract-wide [`ComplianceSummaryReport`]
//!   aggregates.
//! - **Remediation** — tracked [`RemediationRecord`] lifecycle (`Pending` ->
//!   `Applied` -> `Verified` / `Waived`) with on-chain enforcement state
//!   (`FlagForReview`, `HoldInvoice`, `RequireKycVerification`,
//!   `BlockSubject`, `WaiveViolation`), auto-remediation, re-verification
//!   against updated subjects, and automatic hold release once all violations
//!   clear.

#![no_std]

use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, Address, Env, String, Symbol, Vec,
};

// ---------------------------------------------------------------------------
// Limits
// ---------------------------------------------------------------------------

/// Maximum number of compliance rules registered at one time.
pub const MAX_COMPLIANCE_RULES: u32 = 32;

/// Maximum number of addresses tracked on the sanctions list.
pub const MAX_SANCTIONED_ADDRESSES: u32 = 128;

/// Maximum number of historical compliance reports retained in persistent storage.
pub const MAX_REPORT_HISTORY: u64 = 100;

/// Maximum number of remediation records attached to a single invoice.
pub const MAX_REMEDIATIONS_PER_INVOICE: u32 = 32;

/// Maximum number of subjects evaluated in a single batch compliance check.
pub const MAX_BATCH_CHECK: u32 = 20;

const BPS_DENOMINATOR: u32 = 10_000;

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Typed error codes for the compliance verification contract.
#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum ComplianceError {
    /// Contract has already been initialized.
    AlreadyInitialized = 1,
    /// Contract has not been initialized with an admin yet.
    NotInitialized = 2,
    /// Referenced compliance rule ID does not exist.
    RuleNotFound = 3,
    /// Maximum number of compliance rules has been reached.
    RuleLimitReached = 4,
    /// Supplied rule configuration has invalid parameters.
    InvalidRuleConfig = 5,
    /// Sanctions list is at capacity.
    SanctionListFull = 6,
    /// Referenced compliance report does not exist or has been evicted.
    ReportNotFound = 7,
    /// Referenced remediation record does not exist.
    RemediationNotFound = 8,
    /// Remediation record is already finalized (`Verified` or `Waived`).
    RemediationAlreadyResolved = 9,
    /// Requested remediation action is invalid for the current state.
    InvalidRemediationAction = 10,
    /// Batch compliance check exceeds [`MAX_BATCH_CHECK`].
    BatchTooLarge = 11,
    /// Invoice has reached [`MAX_REMEDIATIONS_PER_INVOICE`].
    RemediationLimitReached = 12,
    /// Verification re-check confirmed the subject still violates the rule.
    RemediationCheckFailed = 13,
}

// ---------------------------------------------------------------------------
// Storage keys
// ---------------------------------------------------------------------------

/// Storage keys used by [`ComplianceCheckingContract`].
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StorageKey {
    Admin,
    NextRuleId,
    RuleIds,
    SanctionedList,
    NextReportId,
    NextRemediationId,
    Metrics,
    Rule(u32),
    Report(u64),
    LatestReport(u64),
    Remediation(u64),
    InvoiceRemediations(u64),
    InvoiceHeld(u64),
    KycRequiredOverride(u64),
    BlockedAddress(Address),
}

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

/// Severity assigned to a compliance rule violation.
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum ComplianceSeverity {
    Low = 1,
    Medium = 2,
    High = 3,
    Critical = 4,
}

impl ComplianceSeverity {
    /// Risk points contributed to a report's `risk_score` (capped at 100) on failure.
    pub fn risk_weight(self) -> u32 {
        match self {
            ComplianceSeverity::Low => 10,
            ComplianceSeverity::Medium => 25,
            ComplianceSeverity::High => 50,
            ComplianceSeverity::Critical => 100,
        }
    }
}

/// Overall compliance classification for an evaluated subject.
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum ComplianceStatus {
    /// All evaluated rules passed (or were waived).
    Compliant = 0,
    /// Only `Low` or `Medium` severity rules failed.
    Warning = 1,
    /// One or more `High` or `Critical` severity rules failed.
    NonCompliant = 2,
}

/// Corrective action associated with a compliance rule or remediation step.
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RemediationAction {
    /// Flag the violation for compliance officer review without placing a hold.
    FlagForReview,
    /// Place a compliance hold on the invoice until violations are resolved.
    HoldInvoice,
    /// Mark the invoice as requiring KYC verification before settlement.
    RequireKycVerification,
    /// Block the invoice creator address from passing compliance checks.
    BlockCreator,
    /// Grant an explicit admin compliance waiver for this invoice and rule.
    WaiveViolation,
}

/// Lifecycle state of a tracked remediation record.
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum RemediationStatus {
    /// Violation opened; no corrective action applied yet.
    Pending = 0,
    /// Corrective action has been executed; awaiting verification re-check.
    Applied = 1,
    /// Re-check confirmed the subject now satisfies the rule.
    Verified = 2,
    /// Admin explicitly waived this rule for the invoice.
    Waived = 3,
}

/// Typed predicate evaluated by the compliance rule engine.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ComplianceRuleKind {
    /// Total invoice amount must be `<= max_amount`.
    MaxInvoiceAmount(i128),
    /// Total invoice amount must be `>= min_amount`.
    MinInvoiceAmount(i128),
    /// Recipient count must be `<= max_recipients`.
    MaxRecipients(u32),
    /// Invoices with `total_amount >= threshold` must have KYC verified.
    RequireKycAbove(i128),
    /// Invoices with `total_amount >= threshold` must configure at least
    /// `min_signatures` required co-signers.
    RequireCosignersAbove(i128, u32),
    /// Invoice deadline must be within `now + max_horizon_secs`.
    MaxDeadlineHorizon(u64),
    /// Invoices with `total_amount >= threshold` must restrict allowed payers.
    RequireAllowedPayersAbove(i128),
    /// Creator and all recipients must not be sanctioned or compliance-blocked.
    NoSanctionedParties,
    /// Invoice `funding_token` must match the approved token address.
    RequireFundingToken(Address),
}

/// Parameters required to register or update a compliance rule.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ComplianceRuleInput {
    pub code: Symbol,
    pub kind: ComplianceRuleKind,
    pub severity: ComplianceSeverity,
    pub default_remediation: RemediationAction,
    pub auto_remediate: bool,
    pub enabled: bool,
}

/// Stored compliance rule definition.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ComplianceRule {
    pub id: u32,
    pub code: Symbol,
    pub kind: ComplianceRuleKind,
    pub severity: ComplianceSeverity,
    pub default_remediation: RemediationAction,
    pub auto_remediate: bool,
    pub enabled: bool,
    pub created_at: u64,
    pub updated_at: u64,
}

/// Invoice attributes evaluated by the compliance engine.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InvoiceComplianceSubject {
    pub invoice_id: u64,
    pub creator: Address,
    pub recipients: Vec<Address>,
    pub funding_token: Address,
    pub total_amount: i128,
    pub deadline: u64,
    pub kyc_verified: bool,
    pub required_cosigners: u32,
    pub has_allowed_payers: bool,
}

/// Outcome of evaluating a single compliance rule against a subject.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RuleCheckResult {
    pub rule_id: u32,
    pub code: Symbol,
    pub severity: ComplianceSeverity,
    pub passed: bool,
    pub observed_value: i128,
    pub threshold_value: i128,
    pub recommended_remediation: RemediationAction,
}

/// Structured compliance verification report for one invoice.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ComplianceReport {
    /// Unique persisted report ID (`0` for read-only previews).
    pub report_id: u64,
    pub invoice_id: u64,
    pub status: ComplianceStatus,
    pub total_rules_evaluated: u32,
    pub passed_rules: u32,
    pub failed_rules: u32,
    pub critical_violations: u32,
    pub high_violations: u32,
    /// Weighted risk score in `0..=100`.
    pub risk_score: u32,
    /// Share of evaluated rules that passed, in basis points (`0..=10_000`).
    pub compliance_score_bps: u32,
    /// Number of violations automatically remediated during this check.
    pub auto_remediations_applied: u32,
    /// Detailed per-rule evaluation outcomes.
    pub results: Vec<RuleCheckResult>,
    pub checked_at: u64,
    pub checked_ledger: u32,
}

/// Tracked remediation record for an invoice compliance violation.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RemediationRecord {
    pub remediation_id: u64,
    pub invoice_id: u64,
    pub creator: Address,
    pub rule_id: u32,
    pub rule_code: Symbol,
    pub action: RemediationAction,
    pub status: RemediationStatus,
    pub auto_applied: bool,
    pub actor: Option<Address>,
    pub note: String,
    pub created_at: u64,
    pub updated_at: u64,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
struct ComplianceMetrics {
    total_checks_run: u64,
    compliant_checks: u64,
    warning_checks: u64,
    non_compliant_checks: u64,
    total_violations_detected: u64,
    total_remediations_opened: u64,
    total_remediations_resolved: u64,
}

/// Contract-wide compliance summary report for dashboards and regulators.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ComplianceSummaryReport {
    pub total_rules: u32,
    pub enabled_rules: u32,
    pub sanctioned_count: u32,
    pub total_checks_run: u64,
    pub compliant_checks: u64,
    pub warning_checks: u64,
    pub non_compliant_checks: u64,
    pub total_violations_detected: u64,
    pub total_remediations_opened: u64,
    pub total_remediations_resolved: u64,
    pub open_remediations: u64,
    /// Share of compliant checks over total checks run, in basis points (`0..=10_000`).
    pub pass_rate_bps: u32,
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

fn require_admin(env: &Env) -> Result<Address, ComplianceError> {
    let admin: Address = env
        .storage()
        .instance()
        .get(&StorageKey::Admin)
        .ok_or(ComplianceError::NotInitialized)?;
    admin.require_auth();
    Ok(admin)
}

fn validate_rule_input(input: &ComplianceRuleInput) -> Result<(), ComplianceError> {
    match &input.kind {
        ComplianceRuleKind::MaxInvoiceAmount(max) => {
            if *max <= 0 {
                return Err(ComplianceError::InvalidRuleConfig);
            }
        }
        ComplianceRuleKind::MinInvoiceAmount(min) => {
            if *min <= 0 {
                return Err(ComplianceError::InvalidRuleConfig);
            }
        }
        ComplianceRuleKind::MaxRecipients(max) => {
            if *max == 0 {
                return Err(ComplianceError::InvalidRuleConfig);
            }
        }
        ComplianceRuleKind::RequireKycAbove(threshold) => {
            if *threshold <= 0 {
                return Err(ComplianceError::InvalidRuleConfig);
            }
        }
        ComplianceRuleKind::RequireCosignersAbove(threshold, min_sigs) => {
            if *threshold <= 0 || *min_sigs == 0 {
                return Err(ComplianceError::InvalidRuleConfig);
            }
        }
        ComplianceRuleKind::MaxDeadlineHorizon(secs) => {
            if *secs == 0 {
                return Err(ComplianceError::InvalidRuleConfig);
            }
        }
        ComplianceRuleKind::RequireAllowedPayersAbove(threshold) => {
            if *threshold <= 0 {
                return Err(ComplianceError::InvalidRuleConfig);
            }
        }
        ComplianceRuleKind::NoSanctionedParties | ComplianceRuleKind::RequireFundingToken(_) => {}
    }
    if input.auto_remediate && input.default_remediation == RemediationAction::WaiveViolation {
        return Err(ComplianceError::InvalidRuleConfig);
    }
    Ok(())
}

fn load_rule_ids(env: &Env) -> Vec<u32> {
    env.storage()
        .instance()
        .get(&StorageKey::RuleIds)
        .unwrap_or_else(|| Vec::new(env))
}

fn save_rule_ids(env: &Env, ids: &Vec<u32>) {
    env.storage().instance().set(&StorageKey::RuleIds, ids);
}

fn load_sanctioned_list(env: &Env) -> Vec<Address> {
    env.storage()
        .persistent()
        .get(&StorageKey::SanctionedList)
        .unwrap_or_else(|| Vec::new(env))
}

fn save_sanctioned_list(env: &Env, list: &Vec<Address>) {
    env.storage()
        .persistent()
        .set(&StorageKey::SanctionedList, list);
}

fn load_metrics(env: &Env) -> ComplianceMetrics {
    env.storage()
        .instance()
        .get(&StorageKey::Metrics)
        .unwrap_or(ComplianceMetrics {
            total_checks_run: 0,
            compliant_checks: 0,
            warning_checks: 0,
            non_compliant_checks: 0,
            total_violations_detected: 0,
            total_remediations_opened: 0,
            total_remediations_resolved: 0,
        })
}

fn save_metrics(env: &Env, metrics: &ComplianceMetrics) {
    env.storage().instance().set(&StorageKey::Metrics, metrics);
}

fn load_invoice_remediation_ids(env: &Env, invoice_id: u64) -> Vec<u64> {
    env.storage()
        .persistent()
        .get(&StorageKey::InvoiceRemediations(invoice_id))
        .unwrap_or_else(|| Vec::new(env))
}

fn save_invoice_remediation_ids(env: &Env, invoice_id: u64, ids: &Vec<u64>) {
    env.storage()
        .persistent()
        .set(&StorageKey::InvoiceRemediations(invoice_id), ids);
}

fn address_in_list(list: &Vec<Address>, addr: &Address) -> bool {
    list.iter().any(|a| &a == addr)
}

fn is_address_restricted(env: &Env, sanctioned: &Vec<Address>, addr: &Address) -> bool {
    address_in_list(sanctioned, addr)
        || env
            .storage()
            .persistent()
            .get(&StorageKey::BlockedAddress(addr.clone()))
            .unwrap_or(false)
}

fn count_restricted_parties(
    env: &Env,
    subject: &InvoiceComplianceSubject,
    sanctioned: &Vec<Address>,
) -> u32 {
    let mut hits: u32 = 0;
    if is_address_restricted(env, sanctioned, &subject.creator) {
        hits = hits.saturating_add(1);
    }
    for recipient in subject.recipients.iter() {
        if is_address_restricted(env, sanctioned, &recipient) {
            hits = hits.saturating_add(1);
        }
    }
    hits
}

fn is_rule_waived_for_invoice(env: &Env, invoice_id: u64, rule_id: u32) -> bool {
    let ids = load_invoice_remediation_ids(env, invoice_id);
    for rem_id in ids.iter() {
        if let Some(rec) = env
            .storage()
            .persistent()
            .get::<StorageKey, RemediationRecord>(&StorageKey::Remediation(rem_id))
        {
            if rec.rule_id == rule_id && rec.status == RemediationStatus::Waived {
                return true;
            }
        }
    }
    false
}

fn find_open_remediation(env: &Env, invoice_id: u64, rule_id: u32) -> Option<RemediationRecord> {
    let ids = load_invoice_remediation_ids(env, invoice_id);
    for rem_id in ids.iter() {
        if let Some(rec) = env
            .storage()
            .persistent()
            .get::<StorageKey, RemediationRecord>(&StorageKey::Remediation(rem_id))
        {
            if rec.rule_id == rule_id
                && (rec.status == RemediationStatus::Pending
                    || rec.status == RemediationStatus::Applied)
            {
                return Some(rec);
            }
        }
    }
    None
}

/// Evaluate one [`ComplianceRule`] against an [`InvoiceComplianceSubject`].
pub fn evaluate_rule(
    env: &Env,
    rule: &ComplianceRule,
    subject: &InvoiceComplianceSubject,
    sanctioned: &Vec<Address>,
    now: u64,
) -> RuleCheckResult {
    let (passed, observed_value, threshold_value) = match &rule.kind {
        ComplianceRuleKind::MaxInvoiceAmount(max) => {
            (subject.total_amount <= *max, subject.total_amount, *max)
        }
        ComplianceRuleKind::MinInvoiceAmount(min) => {
            (subject.total_amount >= *min, subject.total_amount, *min)
        }
        ComplianceRuleKind::MaxRecipients(max) => {
            let count = subject.recipients.len();
            (count <= *max, i128::from(count), i128::from(*max))
        }
        ComplianceRuleKind::RequireKycAbove(threshold) => {
            let ok = subject.total_amount < *threshold || subject.kyc_verified;
            (ok, i128::from(subject.kyc_verified), *threshold)
        }
        ComplianceRuleKind::RequireCosignersAbove(threshold, min_sigs) => {
            let ok = subject.total_amount < *threshold || subject.required_cosigners >= *min_sigs;
            (
                ok,
                i128::from(subject.required_cosigners),
                i128::from(*min_sigs),
            )
        }
        ComplianceRuleKind::MaxDeadlineHorizon(max_horizon) => {
            let horizon = subject.deadline.saturating_sub(now);
            (
                horizon <= *max_horizon,
                i128::from(horizon),
                i128::from(*max_horizon),
            )
        }
        ComplianceRuleKind::RequireAllowedPayersAbove(threshold) => {
            let ok = subject.total_amount < *threshold || subject.has_allowed_payers;
            (ok, i128::from(subject.has_allowed_payers), *threshold)
        }
        ComplianceRuleKind::NoSanctionedParties => {
            let hits = count_restricted_parties(env, subject, sanctioned);
            (hits == 0, i128::from(hits), 0)
        }
        ComplianceRuleKind::RequireFundingToken(expected) => {
            let ok = subject.funding_token == *expected;
            (ok, i128::from(ok), 1)
        }
    };

    RuleCheckResult {
        rule_id: rule.id,
        code: rule.code.clone(),
        severity: rule.severity,
        passed,
        observed_value,
        threshold_value,
        recommended_remediation: rule.default_remediation,
    }
}

fn execute_remediation_action(
    env: &Env,
    invoice_id: u64,
    creator: &Address,
    action: RemediationAction,
) {
    match action {
        RemediationAction::FlagForReview | RemediationAction::WaiveViolation => {}
        RemediationAction::HoldInvoice => {
            env.storage()
                .persistent()
                .set(&StorageKey::InvoiceHeld(invoice_id), &true);
        }
        RemediationAction::RequireKycVerification => {
            env.storage()
                .persistent()
                .set(&StorageKey::KycRequiredOverride(invoice_id), &true);
        }
        RemediationAction::BlockCreator => {
            env.storage()
                .persistent()
                .set(&StorageKey::BlockedAddress(creator.clone()), &true);
        }
    }
}

fn maybe_release_hold(env: &Env, invoice_id: u64) {
    let held: bool = env
        .storage()
        .persistent()
        .get(&StorageKey::InvoiceHeld(invoice_id))
        .unwrap_or(false);
    if !held {
        return;
    }

    let ids = load_invoice_remediation_ids(env, invoice_id);
    for rem_id in ids.iter() {
        if let Some(rec) = env
            .storage()
            .persistent()
            .get::<StorageKey, RemediationRecord>(&StorageKey::Remediation(rem_id))
        {
            if rec.status == RemediationStatus::Pending || rec.status == RemediationStatus::Applied
            {
                return;
            }
        }
    }

    env.storage()
        .persistent()
        .remove(&StorageKey::InvoiceHeld(invoice_id));
}

fn open_or_auto_remediate(
    env: &Env,
    subject: &InvoiceComplianceSubject,
    rule: &ComplianceRule,
    metrics: &mut ComplianceMetrics,
) -> Result<bool, ComplianceError> {
    let now = env.ledger().timestamp();

    if let Some(mut existing) = find_open_remediation(env, subject.invoice_id, rule.id) {
        if rule.auto_remediate && existing.status == RemediationStatus::Pending {
            execute_remediation_action(
                env,
                subject.invoice_id,
                &subject.creator,
                rule.default_remediation,
            );
            existing.action = rule.default_remediation;
            existing.status = RemediationStatus::Applied;
            existing.auto_applied = true;
            existing.note = String::from_str(env, "auto_remediated");
            existing.updated_at = now;
            env.storage()
                .persistent()
                .set(&StorageKey::Remediation(existing.remediation_id), &existing);
            return Ok(true);
        }
        return Ok(false);
    }

    let mut inv_rems = load_invoice_remediation_ids(env, subject.invoice_id);
    if inv_rems.len() >= MAX_REMEDIATIONS_PER_INVOICE {
        return Err(ComplianceError::RemediationLimitReached);
    }

    let rem_id: u64 = env
        .storage()
        .instance()
        .get(&StorageKey::NextRemediationId)
        .unwrap_or(1u64);
    env.storage()
        .instance()
        .set(&StorageKey::NextRemediationId, &(rem_id.saturating_add(1)));

    let (status, auto_applied, note) = if rule.auto_remediate {
        execute_remediation_action(
            env,
            subject.invoice_id,
            &subject.creator,
            rule.default_remediation,
        );
        (
            RemediationStatus::Applied,
            true,
            String::from_str(env, "auto_remediated"),
        )
    } else {
        (
            RemediationStatus::Pending,
            false,
            String::from_str(env, "violation_detected"),
        )
    };

    let record = RemediationRecord {
        remediation_id: rem_id,
        invoice_id: subject.invoice_id,
        creator: subject.creator.clone(),
        rule_id: rule.id,
        rule_code: rule.code.clone(),
        action: rule.default_remediation,
        status,
        auto_applied,
        actor: None,
        note,
        created_at: now,
        updated_at: now,
    };

    env.storage()
        .persistent()
        .set(&StorageKey::Remediation(rem_id), &record);
    inv_rems.push_back(rem_id);
    save_invoice_remediation_ids(env, subject.invoice_id, &inv_rems);

    metrics.total_remediations_opened = metrics.total_remediations_opened.saturating_add(1);
    Ok(auto_applied)
}

fn build_report(
    env: &Env,
    subject: &InvoiceComplianceSubject,
    persist: bool,
) -> Result<ComplianceReport, ComplianceError> {
    let rule_ids = load_rule_ids(env);
    let sanctioned = load_sanctioned_list(env);
    let now = env.ledger().timestamp();
    let ledger = env.ledger().sequence();

    let mut results: Vec<RuleCheckResult> = Vec::new(env);
    let mut passed_rules: u32 = 0;
    let mut failed_rules: u32 = 0;
    let mut critical_violations: u32 = 0;
    let mut high_violations: u32 = 0;
    let mut risk_score: u32 = 0;
    let mut auto_remediations_applied: u32 = 0;

    let mut metrics = if persist {
        load_metrics(env)
    } else {
        ComplianceMetrics {
            total_checks_run: 0,
            compliant_checks: 0,
            warning_checks: 0,
            non_compliant_checks: 0,
            total_violations_detected: 0,
            total_remediations_opened: 0,
            total_remediations_resolved: 0,
        }
    };

    for rule_id in rule_ids.iter() {
        let rule: ComplianceRule = match env.storage().persistent().get(&StorageKey::Rule(rule_id))
        {
            Some(r) => r,
            None => continue,
        };
        if !rule.enabled {
            continue;
        }

        let mut check = evaluate_rule(env, &rule, subject, &sanctioned, now);
        if !check.passed && is_rule_waived_for_invoice(env, subject.invoice_id, rule.id) {
            check.passed = true;
        }

        if check.passed {
            passed_rules = passed_rules.saturating_add(1);
        } else {
            failed_rules = failed_rules.saturating_add(1);
            match rule.severity {
                ComplianceSeverity::Critical => {
                    critical_violations = critical_violations.saturating_add(1);
                }
                ComplianceSeverity::High => {
                    high_violations = high_violations.saturating_add(1);
                }
                ComplianceSeverity::Medium | ComplianceSeverity::Low => {}
            }
            risk_score = risk_score
                .saturating_add(rule.severity.risk_weight())
                .min(100);

            if persist {
                metrics.total_violations_detected =
                    metrics.total_violations_detected.saturating_add(1);
                if open_or_auto_remediate(env, subject, &rule, &mut metrics)? {
                    auto_remediations_applied = auto_remediations_applied.saturating_add(1);
                }
            }
        }

        results.push_back(check);
    }

    let total_rules_evaluated = passed_rules.saturating_add(failed_rules);
    let compliance_score_bps = passed_rules
        .saturating_mul(BPS_DENOMINATOR)
        .checked_div(total_rules_evaluated)
        .unwrap_or(BPS_DENOMINATOR);

    let status = if failed_rules == 0 {
        ComplianceStatus::Compliant
    } else if critical_violations > 0 || high_violations > 0 {
        ComplianceStatus::NonCompliant
    } else {
        ComplianceStatus::Warning
    };

    let report_id = if persist {
        let next_id: u64 = env
            .storage()
            .instance()
            .get(&StorageKey::NextReportId)
            .unwrap_or(1u64);
        env.storage()
            .instance()
            .set(&StorageKey::NextReportId, &(next_id.saturating_add(1)));

        if next_id > MAX_REPORT_HISTORY {
            let evict_id = next_id - MAX_REPORT_HISTORY;
            env.storage()
                .persistent()
                .remove(&StorageKey::Report(evict_id));
        }

        metrics.total_checks_run = metrics.total_checks_run.saturating_add(1);
        match status {
            ComplianceStatus::Compliant => {
                metrics.compliant_checks = metrics.compliant_checks.saturating_add(1);
            }
            ComplianceStatus::Warning => {
                metrics.warning_checks = metrics.warning_checks.saturating_add(1);
            }
            ComplianceStatus::NonCompliant => {
                metrics.non_compliant_checks = metrics.non_compliant_checks.saturating_add(1);
            }
        }
        save_metrics(env, &metrics);
        next_id
    } else {
        0
    };

    let report = ComplianceReport {
        report_id,
        invoice_id: subject.invoice_id,
        status,
        total_rules_evaluated,
        passed_rules,
        failed_rules,
        critical_violations,
        high_violations,
        risk_score,
        compliance_score_bps,
        auto_remediations_applied,
        results,
        checked_at: now,
        checked_ledger: ledger,
    };

    if persist {
        env.storage()
            .persistent()
            .set(&StorageKey::Report(report_id), &report);
        env.storage()
            .persistent()
            .set(&StorageKey::LatestReport(subject.invoice_id), &report_id);
    }

    Ok(report)
}

// ---------------------------------------------------------------------------
// Contract
// ---------------------------------------------------------------------------

/// On-chain compliance verification contract.
#[contract]
pub struct ComplianceCheckingContract;

#[contractimpl]
impl ComplianceCheckingContract {
    /// Initialize the compliance contract with an administrator address.
    pub fn initialize(env: Env, admin: Address) -> Result<(), ComplianceError> {
        if env.storage().instance().has(&StorageKey::Admin) {
            return Err(ComplianceError::AlreadyInitialized);
        }
        env.storage().instance().set(&StorageKey::Admin, &admin);
        Ok(())
    }

    // --- SplitContract cross-contract compliance hooks ---

    /// Returns `true` when `address` is neither sanctioned nor compliance-blocked.
    pub fn check(env: Env, address: Address) -> bool {
        let sanctioned = load_sanctioned_list(&env);
        !is_address_restricted(&env, &sanctioned, &address)
    }

    /// Alias of [`Self::check`] matching `SplitContract`'s `is_compliant` hook.
    pub fn is_compliant(env: Env, address: Address) -> bool {
        Self::check(env, address)
    }

    // --- Rule engine ---

    /// Register a new compliance rule. Admin only.
    pub fn add_rule(env: Env, input: ComplianceRuleInput) -> Result<u32, ComplianceError> {
        require_admin(&env)?;
        validate_rule_input(&input)?;

        let mut ids = load_rule_ids(&env);
        if ids.len() >= MAX_COMPLIANCE_RULES {
            return Err(ComplianceError::RuleLimitReached);
        }

        let rule_id: u32 = env
            .storage()
            .instance()
            .get(&StorageKey::NextRuleId)
            .unwrap_or(1u32);
        env.storage()
            .instance()
            .set(&StorageKey::NextRuleId, &(rule_id.saturating_add(1)));

        let now = env.ledger().timestamp();
        let rule = ComplianceRule {
            id: rule_id,
            code: input.code,
            kind: input.kind,
            severity: input.severity,
            default_remediation: input.default_remediation,
            auto_remediate: input.auto_remediate,
            enabled: input.enabled,
            created_at: now,
            updated_at: now,
        };

        env.storage()
            .persistent()
            .set(&StorageKey::Rule(rule_id), &rule);
        ids.push_back(rule_id);
        save_rule_ids(&env, &ids);
        Ok(rule_id)
    }

    /// Update an existing compliance rule definition. Admin only.
    pub fn update_rule(
        env: Env,
        rule_id: u32,
        input: ComplianceRuleInput,
    ) -> Result<ComplianceRule, ComplianceError> {
        require_admin(&env)?;
        validate_rule_input(&input)?;

        let mut rule: ComplianceRule = env
            .storage()
            .persistent()
            .get(&StorageKey::Rule(rule_id))
            .ok_or(ComplianceError::RuleNotFound)?;

        rule.code = input.code;
        rule.kind = input.kind;
        rule.severity = input.severity;
        rule.default_remediation = input.default_remediation;
        rule.auto_remediate = input.auto_remediate;
        rule.enabled = input.enabled;
        rule.updated_at = env.ledger().timestamp();

        env.storage()
            .persistent()
            .set(&StorageKey::Rule(rule_id), &rule);
        Ok(rule)
    }

    /// Enable or disable an existing compliance rule. Admin only.
    pub fn set_rule_enabled(env: Env, rule_id: u32, enabled: bool) -> Result<(), ComplianceError> {
        require_admin(&env)?;

        let mut rule: ComplianceRule = env
            .storage()
            .persistent()
            .get(&StorageKey::Rule(rule_id))
            .ok_or(ComplianceError::RuleNotFound)?;

        rule.enabled = enabled;
        rule.updated_at = env.ledger().timestamp();
        env.storage()
            .persistent()
            .set(&StorageKey::Rule(rule_id), &rule);
        Ok(())
    }

    /// Permanently remove a compliance rule from the rule engine. Admin only.
    pub fn remove_rule(env: Env, rule_id: u32) -> Result<(), ComplianceError> {
        require_admin(&env)?;

        let ids = load_rule_ids(&env);
        let mut kept = Vec::new(&env);
        let mut found = false;
        for id in ids.iter() {
            if id == rule_id {
                found = true;
            } else {
                kept.push_back(id);
            }
        }
        if !found {
            return Err(ComplianceError::RuleNotFound);
        }

        save_rule_ids(&env, &kept);
        env.storage()
            .persistent()
            .remove(&StorageKey::Rule(rule_id));
        Ok(())
    }

    /// Fetch a single compliance rule by ID, or `None` if absent.
    pub fn get_rule(env: Env, rule_id: u32) -> Option<ComplianceRule> {
        env.storage().persistent().get(&StorageKey::Rule(rule_id))
    }

    /// Return all registered compliance rules in insertion order.
    pub fn list_rules(env: Env) -> Vec<ComplianceRule> {
        let ids = load_rule_ids(&env);
        let mut rules = Vec::new(&env);
        for id in ids.iter() {
            if let Some(rule) = env
                .storage()
                .persistent()
                .get::<StorageKey, ComplianceRule>(&StorageKey::Rule(id))
            {
                rules.push_back(rule);
            }
        }
        rules
    }

    /// Add an address to the compliance sanctions list (idempotent). Admin only.
    pub fn add_sanctioned(env: Env, target: Address) -> Result<(), ComplianceError> {
        require_admin(&env)?;
        let mut list = load_sanctioned_list(&env);
        if address_in_list(&list, &target) {
            return Ok(());
        }
        if list.len() >= MAX_SANCTIONED_ADDRESSES {
            return Err(ComplianceError::SanctionListFull);
        }
        list.push_back(target);
        save_sanctioned_list(&env, &list);
        Ok(())
    }

    /// Remove an address from the compliance sanctions list (idempotent). Admin only.
    pub fn remove_sanctioned(env: Env, target: Address) -> Result<(), ComplianceError> {
        require_admin(&env)?;
        let list = load_sanctioned_list(&env);
        let mut kept = Vec::new(&env);
        let mut removed = false;
        for addr in list.iter() {
            if addr == target {
                removed = true;
            } else {
                kept.push_back(addr);
            }
        }
        if removed {
            save_sanctioned_list(&env, &kept);
        }
        Ok(())
    }

    /// Clear a compliance block placed on an address via `BlockCreator`. Admin only.
    pub fn unblock_address(env: Env, target: Address) -> Result<(), ComplianceError> {
        require_admin(&env)?;
        env.storage()
            .persistent()
            .remove(&StorageKey::BlockedAddress(target));
        Ok(())
    }

    /// Returns `true` when `target` is currently on the sanctions list.
    pub fn is_sanctioned(env: Env, target: Address) -> bool {
        let list = load_sanctioned_list(&env);
        address_in_list(&list, &target)
    }

    /// Returns all currently sanctioned addresses.
    pub fn get_sanctioned(env: Env) -> Vec<Address> {
        load_sanctioned_list(&env)
    }

    // --- Automated compliance checks ---

    /// Run an automated compliance check on `subject`, persisting the report,
    /// opening remediation records for violations, and applying any enabled
    /// auto-remediations.
    pub fn check_compliance(
        env: Env,
        subject: InvoiceComplianceSubject,
    ) -> Result<ComplianceReport, ComplianceError> {
        build_report(&env, &subject, true)
    }

    /// Pure read-only dry-run compliance check without mutating storage.
    pub fn preview_compliance(
        env: Env,
        subject: InvoiceComplianceSubject,
    ) -> Result<ComplianceReport, ComplianceError> {
        build_report(&env, &subject, false)
    }

    /// Run automated compliance checks across a batch of subjects (up to
    /// [`MAX_BATCH_CHECK`]).
    pub fn batch_check_compliance(
        env: Env,
        subjects: Vec<InvoiceComplianceSubject>,
    ) -> Result<Vec<ComplianceReport>, ComplianceError> {
        if subjects.len() > MAX_BATCH_CHECK {
            return Err(ComplianceError::BatchTooLarge);
        }
        let mut reports = Vec::new(&env);
        for subject in subjects.iter() {
            let report = build_report(&env, &subject, true)?;
            reports.push_back(report);
        }
        Ok(reports)
    }

    // --- Reporting ---

    /// Fetch a persisted compliance report by report ID.
    pub fn get_report(env: Env, report_id: u64) -> Result<ComplianceReport, ComplianceError> {
        env.storage()
            .persistent()
            .get(&StorageKey::Report(report_id))
            .ok_or(ComplianceError::ReportNotFound)
    }

    /// Fetch the most recent compliance report recorded for `invoice_id`.
    pub fn get_latest_report(
        env: Env,
        invoice_id: u64,
    ) -> Result<ComplianceReport, ComplianceError> {
        let report_id: u64 = env
            .storage()
            .persistent()
            .get(&StorageKey::LatestReport(invoice_id))
            .ok_or(ComplianceError::ReportNotFound)?;
        env.storage()
            .persistent()
            .get(&StorageKey::Report(report_id))
            .ok_or(ComplianceError::ReportNotFound)
    }

    /// Return a contract-wide summary of rules, automated checks, violations,
    /// pass rate, and remediation progress.
    pub fn get_summary(env: Env) -> ComplianceSummaryReport {
        let ids = load_rule_ids(&env);
        let mut enabled_rules: u32 = 0;
        for id in ids.iter() {
            if let Some(rule) = env
                .storage()
                .persistent()
                .get::<StorageKey, ComplianceRule>(&StorageKey::Rule(id))
            {
                if rule.enabled {
                    enabled_rules = enabled_rules.saturating_add(1);
                }
            }
        }

        let sanctioned_count = load_sanctioned_list(&env).len();
        let metrics = load_metrics(&env);
        let open_remediations = metrics
            .total_remediations_opened
            .saturating_sub(metrics.total_remediations_resolved);
        let pass_rate_bps = metrics
            .compliant_checks
            .saturating_mul(u64::from(BPS_DENOMINATOR))
            .checked_div(metrics.total_checks_run)
            .map(|v| v as u32)
            .unwrap_or(BPS_DENOMINATOR);

        ComplianceSummaryReport {
            total_rules: ids.len(),
            enabled_rules,
            sanctioned_count,
            total_checks_run: metrics.total_checks_run,
            compliant_checks: metrics.compliant_checks,
            warning_checks: metrics.warning_checks,
            non_compliant_checks: metrics.non_compliant_checks,
            total_violations_detected: metrics.total_violations_detected,
            total_remediations_opened: metrics.total_remediations_opened,
            total_remediations_resolved: metrics.total_remediations_resolved,
            open_remediations,
            pass_rate_bps,
        }
    }

    // --- Remediation ---

    /// Apply a remediation action to an open compliance violation. Admin only.
    pub fn remediate_violation(
        env: Env,
        remediation_id: u64,
        action: RemediationAction,
        note: String,
    ) -> Result<RemediationRecord, ComplianceError> {
        let admin = require_admin(&env)?;

        let mut record: RemediationRecord = env
            .storage()
            .persistent()
            .get(&StorageKey::Remediation(remediation_id))
            .ok_or(ComplianceError::RemediationNotFound)?;

        if record.status == RemediationStatus::Verified
            || record.status == RemediationStatus::Waived
        {
            return Err(ComplianceError::RemediationAlreadyResolved);
        }

        execute_remediation_action(&env, record.invoice_id, &record.creator, action);

        let now = env.ledger().timestamp();
        record.action = action;
        record.actor = Some(admin);
        record.note = note;
        record.updated_at = now;

        if action == RemediationAction::WaiveViolation {
            record.status = RemediationStatus::Waived;
            let mut metrics = load_metrics(&env);
            metrics.total_remediations_resolved =
                metrics.total_remediations_resolved.saturating_add(1);
            save_metrics(&env, &metrics);
        } else {
            record.status = RemediationStatus::Applied;
        }

        env.storage()
            .persistent()
            .set(&StorageKey::Remediation(remediation_id), &record);

        if record.status == RemediationStatus::Waived {
            maybe_release_hold(&env, record.invoice_id);
        }
        Ok(record)
    }

    /// Re-verify a remediated violation against an updated subject snapshot.
    ///
    /// Transitions the record to [`RemediationStatus::Verified`] when the rule
    /// passes (or was disabled/removed), and releases any compliance hold on the
    /// invoice once all violations clear. Admin only.
    pub fn verify_remediation(
        env: Env,
        remediation_id: u64,
        updated_subject: InvoiceComplianceSubject,
    ) -> Result<RemediationRecord, ComplianceError> {
        let admin = require_admin(&env)?;

        let mut record: RemediationRecord = env
            .storage()
            .persistent()
            .get(&StorageKey::Remediation(remediation_id))
            .ok_or(ComplianceError::RemediationNotFound)?;

        if record.status == RemediationStatus::Verified
            || record.status == RemediationStatus::Waived
        {
            return Err(ComplianceError::RemediationAlreadyResolved);
        }
        if updated_subject.invoice_id != record.invoice_id {
            return Err(ComplianceError::InvalidRemediationAction);
        }

        let rule_still_fails = if let Some(rule) = env
            .storage()
            .persistent()
            .get::<StorageKey, ComplianceRule>(&StorageKey::Rule(record.rule_id))
        {
            if !rule.enabled {
                false
            } else {
                let sanctioned = load_sanctioned_list(&env);
                !evaluate_rule(
                    &env,
                    &rule,
                    &updated_subject,
                    &sanctioned,
                    env.ledger().timestamp(),
                )
                .passed
            }
        } else {
            false
        };

        if rule_still_fails {
            return Err(ComplianceError::RemediationCheckFailed);
        }

        record.status = RemediationStatus::Verified;
        record.actor = Some(admin);
        record.updated_at = env.ledger().timestamp();

        env.storage()
            .persistent()
            .set(&StorageKey::Remediation(remediation_id), &record);

        let mut metrics = load_metrics(&env);
        metrics.total_remediations_resolved = metrics.total_remediations_resolved.saturating_add(1);
        save_metrics(&env, &metrics);

        maybe_release_hold(&env, record.invoice_id);
        Ok(record)
    }

    /// Fetch a single remediation record by ID.
    pub fn get_remediation(
        env: Env,
        remediation_id: u64,
    ) -> Result<RemediationRecord, ComplianceError> {
        env.storage()
            .persistent()
            .get(&StorageKey::Remediation(remediation_id))
            .ok_or(ComplianceError::RemediationNotFound)
    }

    /// Return all remediation records associated with `invoice_id`.
    pub fn get_invoice_remediations(env: Env, invoice_id: u64) -> Vec<RemediationRecord> {
        let ids = load_invoice_remediation_ids(&env, invoice_id);
        let mut records = Vec::new(&env);
        for rem_id in ids.iter() {
            if let Some(rec) = env
                .storage()
                .persistent()
                .get::<StorageKey, RemediationRecord>(&StorageKey::Remediation(rem_id))
            {
                records.push_back(rec);
            }
        }
        records
    }

    /// Returns `true` when `invoice_id` currently has an active compliance hold.
    pub fn is_invoice_held(env: Env, invoice_id: u64) -> bool {
        env.storage()
            .persistent()
            .get(&StorageKey::InvoiceHeld(invoice_id))
            .unwrap_or(false)
    }

    /// Returns `true` when remediation escalated `invoice_id` to require KYC.
    pub fn is_kyc_required(env: Env, invoice_id: u64) -> bool {
        env.storage()
            .persistent()
            .get(&StorageKey::KycRequiredOverride(invoice_id))
            .unwrap_or(false)
    }
}

// ---------------------------------------------------------------------------
// Tests (7 acceptance tests)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::{
        symbol_short,
        testutils::{Address as _, Ledger},
        vec, Address, Env, String, Symbol, Vec,
    };

    struct Ctx<'a> {
        env: Env,
        c: ComplianceCheckingContractClient<'a>,
        token: Address,
    }

    fn setup<'a>() -> Ctx<'a> {
        let env = Env::default();
        env.mock_all_auths();
        env.ledger().set_timestamp(1_000);
        env.ledger().set_sequence_number(50);

        let contract_id = env.register(ComplianceCheckingContract, ());
        let c = ComplianceCheckingContractClient::new(&env, &contract_id);
        c.initialize(&Address::generate(&env));
        let token = Address::generate(&env);
        Ctx { env, c, token }
    }

    fn rule_input(
        code: Symbol,
        kind: ComplianceRuleKind,
        severity: ComplianceSeverity,
        default_remediation: RemediationAction,
        auto_remediate: bool,
    ) -> ComplianceRuleInput {
        ComplianceRuleInput {
            code,
            kind,
            severity,
            default_remediation,
            auto_remediate,
            enabled: true,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn subject(
        x: &Ctx,
        invoice_id: u64,
        creator: Address,
        recipients: Vec<Address>,
        total_amount: i128,
        deadline: u64,
        kyc_verified: bool,
        required_cosigners: u32,
        has_allowed_payers: bool,
    ) -> InvoiceComplianceSubject {
        InvoiceComplianceSubject {
            invoice_id,
            creator,
            recipients,
            funding_token: x.token.clone(),
            total_amount,
            deadline,
            kyc_verified,
            required_cosigners,
            has_allowed_payers,
        }
    }

    #[test]
    fn test_rule_engine_lifecycle_and_validation() {
        let x = setup();

        let r1 = x.c.add_rule(&rule_input(
            symbol_short!("aml_max"),
            ComplianceRuleKind::MaxInvoiceAmount(10_000),
            ComplianceSeverity::High,
            RemediationAction::HoldInvoice,
            false,
        ));
        let r2 = x.c.add_rule(&rule_input(
            symbol_short!("kyc_req"),
            ComplianceRuleKind::RequireKycAbove(5_000),
            ComplianceSeverity::Medium,
            RemediationAction::RequireKycVerification,
            false,
        ));
        let r3 = x.c.add_rule(&rule_input(
            symbol_short!("sanc_chk"),
            ComplianceRuleKind::NoSanctionedParties,
            ComplianceSeverity::Critical,
            RemediationAction::HoldInvoice,
            true,
        ));
        assert_eq!(r1, 1);
        assert_eq!(r2, 2);
        assert_eq!(r3, 3);
        assert_eq!(x.c.list_rules().len(), 3);

        let updated = x.c.update_rule(
            &r1,
            &rule_input(
                symbol_short!("aml_cap"),
                ComplianceRuleKind::MaxInvoiceAmount(25_000),
                ComplianceSeverity::Critical,
                RemediationAction::HoldInvoice,
                false,
            ),
        );
        assert_eq!(updated.code, symbol_short!("aml_cap"));
        assert_eq!(updated.kind, ComplianceRuleKind::MaxInvoiceAmount(25_000));
        assert_eq!(updated.severity, ComplianceSeverity::Critical);

        x.c.set_rule_enabled(&r2, &false);
        assert!(!x.c.get_rule(&r2).unwrap().enabled);
        x.c.remove_rule(&r2);
        assert!(x.c.get_rule(&r2).is_none());
        assert_eq!(x.c.list_rules().len(), 2);

        assert_eq!(
            x.c.try_add_rule(&rule_input(
                symbol_short!("bad_max"),
                ComplianceRuleKind::MaxInvoiceAmount(0),
                ComplianceSeverity::High,
                RemediationAction::FlagForReview,
                false,
            )),
            Err(Ok(ComplianceError::InvalidRuleConfig))
        );
        assert_eq!(
            x.c.try_add_rule(&rule_input(
                symbol_short!("bad_sig"),
                ComplianceRuleKind::RequireCosignersAbove(1_000, 0),
                ComplianceSeverity::High,
                RemediationAction::FlagForReview,
                false,
            )),
            Err(Ok(ComplianceError::InvalidRuleConfig))
        );
        assert_eq!(
            x.c.try_add_rule(&rule_input(
                symbol_short!("bad_auto"),
                ComplianceRuleKind::NoSanctionedParties,
                ComplianceSeverity::High,
                RemediationAction::WaiveViolation,
                true,
            )),
            Err(Ok(ComplianceError::InvalidRuleConfig))
        );
        assert_eq!(
            x.c.try_remove_rule(&999),
            Err(Ok(ComplianceError::RuleNotFound))
        );
    }

    #[test]
    fn test_automated_compliance_check_passes_compliant_subject() {
        let x = setup();

        x.c.add_rule(&rule_input(
            symbol_short!("aml_max"),
            ComplianceRuleKind::MaxInvoiceAmount(10_000),
            ComplianceSeverity::High,
            RemediationAction::HoldInvoice,
            false,
        ));
        x.c.add_rule(&rule_input(
            symbol_short!("min_amt"),
            ComplianceRuleKind::MinInvoiceAmount(100),
            ComplianceSeverity::Low,
            RemediationAction::FlagForReview,
            false,
        ));
        x.c.add_rule(&rule_input(
            symbol_short!("max_rec"),
            ComplianceRuleKind::MaxRecipients(5),
            ComplianceSeverity::Medium,
            RemediationAction::FlagForReview,
            false,
        ));
        x.c.add_rule(&rule_input(
            symbol_short!("kyc_req"),
            ComplianceRuleKind::RequireKycAbove(2_000),
            ComplianceSeverity::High,
            RemediationAction::RequireKycVerification,
            false,
        ));
        x.c.add_rule(&rule_input(
            symbol_short!("cosig"),
            ComplianceRuleKind::RequireCosignersAbove(2_000, 2),
            ComplianceSeverity::Medium,
            RemediationAction::FlagForReview,
            false,
        ));
        x.c.add_rule(&rule_input(
            symbol_short!("tok_ok"),
            ComplianceRuleKind::RequireFundingToken(x.token.clone()),
            ComplianceSeverity::High,
            RemediationAction::HoldInvoice,
            false,
        ));
        x.c.add_rule(&rule_input(
            symbol_short!("dl_max"),
            ComplianceRuleKind::MaxDeadlineHorizon(20_000),
            ComplianceSeverity::Low,
            RemediationAction::FlagForReview,
            false,
        ));
        x.c.add_rule(&rule_input(
            symbol_short!("sanc_chk"),
            ComplianceRuleKind::NoSanctionedParties,
            ComplianceSeverity::Critical,
            RemediationAction::HoldInvoice,
            false,
        ));

        let creator = Address::generate(&x.env);
        let recipient = Address::generate(&x.env);
        let subj = subject(
            &x,
            1,
            creator.clone(),
            vec![&x.env, recipient],
            3_000,
            10_000,
            true,
            2,
            true,
        );

        assert!(x.c.check(&creator));
        assert!(x.c.is_compliant(&creator));

        // Dry-run preview does not persist reports or increment metrics.
        let preview = x.c.preview_compliance(&subj);
        assert_eq!(preview.report_id, 0);
        assert_eq!(preview.status, ComplianceStatus::Compliant);
        assert_eq!(preview.total_rules_evaluated, 8);
        assert_eq!(preview.passed_rules, 8);
        assert_eq!(preview.failed_rules, 0);
        assert_eq!(preview.risk_score, 0);
        assert_eq!(preview.compliance_score_bps, 10_000);
        assert_eq!(x.c.get_summary().total_checks_run, 0);

        let report = x.c.check_compliance(&subj);
        assert_eq!(report.report_id, 1);
        assert_eq!(report.status, ComplianceStatus::Compliant);
        assert_eq!(report.passed_rules, 8);
        assert_eq!(report.failed_rules, 0);
        assert_eq!(report.results.len(), 8);
        assert_eq!(x.c.get_invoice_remediations(&1).len(), 0);
    }

    #[test]
    fn test_compliance_check_detects_violations_and_sanctions() {
        let x = setup();

        let r_amt = x.c.add_rule(&rule_input(
            symbol_short!("aml_max"),
            ComplianceRuleKind::MaxInvoiceAmount(5_000),
            ComplianceSeverity::High,
            RemediationAction::HoldInvoice,
            false,
        ));
        let r_kyc = x.c.add_rule(&rule_input(
            symbol_short!("kyc_req"),
            ComplianceRuleKind::RequireKycAbove(1_000),
            ComplianceSeverity::Medium,
            RemediationAction::RequireKycVerification,
            false,
        ));
        let r_allow = x.c.add_rule(&rule_input(
            symbol_short!("alw_pay"),
            ComplianceRuleKind::RequireAllowedPayersAbove(1_000),
            ComplianceSeverity::Medium,
            RemediationAction::FlagForReview,
            false,
        ));
        let r_sanc = x.c.add_rule(&rule_input(
            symbol_short!("sanc_chk"),
            ComplianceRuleKind::NoSanctionedParties,
            ComplianceSeverity::Critical,
            RemediationAction::HoldInvoice,
            false,
        ));

        let creator = Address::generate(&x.env);
        let sanctioned_recipient = Address::generate(&x.env);
        x.c.add_sanctioned(&sanctioned_recipient);
        assert!(x.c.is_sanctioned(&sanctioned_recipient));
        assert!(!x.c.check(&sanctioned_recipient));
        assert_eq!(x.c.get_sanctioned().len(), 1);

        let subj = subject(
            &x,
            42,
            creator,
            vec![&x.env, sanctioned_recipient],
            8_000,
            5_000,
            false,
            0,
            false,
        );

        let report = x.c.check_compliance(&subj);
        assert_eq!(report.status, ComplianceStatus::NonCompliant);
        assert_eq!(report.total_rules_evaluated, 4);
        assert_eq!(report.passed_rules, 0);
        assert_eq!(report.failed_rules, 4);
        assert_eq!(report.critical_violations, 1);
        assert_eq!(report.high_violations, 1);
        assert_eq!(report.risk_score, 100);
        assert_eq!(report.compliance_score_bps, 0);

        let amt_res = report.results.get(0).unwrap();
        assert_eq!(amt_res.rule_id, r_amt);
        assert!(!amt_res.passed);
        assert_eq!(amt_res.observed_value, 8_000);
        assert_eq!(amt_res.threshold_value, 5_000);

        let sanc_res = report.results.get(3).unwrap();
        assert_eq!(sanc_res.rule_id, r_sanc);
        assert!(!sanc_res.passed);
        assert_eq!(sanc_res.observed_value, 1);

        let rems = x.c.get_invoice_remediations(&42);
        assert_eq!(rems.len(), 4);
        assert_eq!(rems.get(1).unwrap().rule_id, r_kyc);
        assert_eq!(rems.get(2).unwrap().rule_id, r_allow);
        assert_eq!(rems.get(0).unwrap().status, RemediationStatus::Pending);

        // Re-running check deduplicates open remediation records.
        x.c.check_compliance(&subj);
        assert_eq!(x.c.get_invoice_remediations(&42).len(), 4);
    }

    #[test]
    fn test_auto_remediation_holds_invoice_and_escalates_kyc() {
        let x = setup();

        x.c.add_rule(&rule_input(
            symbol_short!("kyc_auto"),
            ComplianceRuleKind::RequireKycAbove(1_000),
            ComplianceSeverity::High,
            RemediationAction::RequireKycVerification,
            true,
        ));
        x.c.add_rule(&rule_input(
            symbol_short!("sanc_hld"),
            ComplianceRuleKind::NoSanctionedParties,
            ComplianceSeverity::Critical,
            RemediationAction::HoldInvoice,
            true,
        ));

        let creator = Address::generate(&x.env);
        let bad_recipient = Address::generate(&x.env);
        x.c.add_sanctioned(&bad_recipient);

        let subj = subject(
            &x,
            7,
            creator,
            vec![&x.env, bad_recipient],
            2_500,
            9_000,
            false,
            0,
            false,
        );

        let report = x.c.check_compliance(&subj);
        assert_eq!(report.status, ComplianceStatus::NonCompliant);
        assert_eq!(report.auto_remediations_applied, 2);
        assert!(x.c.is_kyc_required(&7));
        assert!(x.c.is_invoice_held(&7));

        let rems = x.c.get_invoice_remediations(&7);
        assert_eq!(rems.len(), 2);
        assert!(rems.get(0).unwrap().auto_applied);
        assert_eq!(rems.get(0).unwrap().status, RemediationStatus::Applied);
        assert!(rems.get(1).unwrap().auto_applied);
        assert_eq!(rems.get(1).unwrap().status, RemediationStatus::Applied);
    }

    #[test]
    fn test_manual_remediation_and_verification_lifecycle() {
        let x = setup();

        x.c.add_rule(&rule_input(
            symbol_short!("kyc_req"),
            ComplianceRuleKind::RequireKycAbove(1_000),
            ComplianceSeverity::High,
            RemediationAction::RequireKycVerification,
            false,
        ));
        x.c.add_rule(&rule_input(
            symbol_short!("sanc_chk"),
            ComplianceRuleKind::NoSanctionedParties,
            ComplianceSeverity::Critical,
            RemediationAction::HoldInvoice,
            false,
        ));

        let creator = Address::generate(&x.env);
        let recipient = Address::generate(&x.env);
        x.c.add_sanctioned(&recipient);

        let mut subj = subject(
            &x,
            10,
            creator,
            vec![&x.env, recipient.clone()],
            3_000,
            9_000,
            false,
            0,
            false,
        );

        x.c.check_compliance(&subj);
        let rems = x.c.get_invoice_remediations(&10);
        let kyc_rem_id = rems.get(0).unwrap().remediation_id;
        let sanc_rem_id = rems.get(1).unwrap().remediation_id;

        let hold_rec = x.c.remediate_violation(
            &sanc_rem_id,
            &RemediationAction::HoldInvoice,
            &String::from_str(&x.env, "held for sanctions review"),
        );
        assert_eq!(hold_rec.status, RemediationStatus::Applied);
        assert!(x.c.is_invoice_held(&10));

        let kyc_rec = x.c.remediate_violation(
            &kyc_rem_id,
            &RemediationAction::RequireKycVerification,
            &String::from_str(&x.env, "kyc requested"),
        );
        assert_eq!(kyc_rec.status, RemediationStatus::Applied);
        assert!(x.c.is_kyc_required(&10));

        // Verification fails while root causes remain unresolved.
        assert_eq!(
            x.c.try_verify_remediation(&sanc_rem_id, &subj),
            Err(Ok(ComplianceError::RemediationCheckFailed))
        );

        // Complete KYC -> KYC remediation verifies; invoice stays held for sanctions.
        subj.kyc_verified = true;
        assert_eq!(
            x.c.verify_remediation(&kyc_rem_id, &subj).status,
            RemediationStatus::Verified
        );
        assert!(x.c.is_invoice_held(&10));

        // Clear false-positive sanction -> verify -> compliance hold releases automatically.
        x.c.remove_sanctioned(&recipient);
        assert_eq!(
            x.c.verify_remediation(&sanc_rem_id, &subj).status,
            RemediationStatus::Verified
        );
        assert!(!x.c.is_invoice_held(&10));

        let final_report = x.c.check_compliance(&subj);
        assert_eq!(final_report.status, ComplianceStatus::Compliant);
        assert_eq!(final_report.failed_rules, 0);
        assert_eq!(final_report.compliance_score_bps, 10_000);
    }

    #[test]
    fn test_remediation_block_creator_and_waiver_exception() {
        let x = setup();

        x.c.add_rule(&rule_input(
            symbol_short!("aml_max"),
            ComplianceRuleKind::MaxInvoiceAmount(1_000),
            ComplianceSeverity::High,
            RemediationAction::BlockCreator,
            false,
        ));

        let bad_creator = Address::generate(&x.env);
        let enterprise_creator = Address::generate(&x.env);
        let recipient = Address::generate(&x.env);

        // Case 1: BlockCreator blocks the creator across cross-contract check() hooks.
        let subj1 = subject(
            &x,
            101,
            bad_creator.clone(),
            vec![&x.env, recipient.clone()],
            2_000,
            9_000,
            true,
            0,
            true,
        );
        x.c.check_compliance(&subj1);
        let rem1_id =
            x.c.get_invoice_remediations(&101)
                .get(0)
                .unwrap()
                .remediation_id;

        x.c.remediate_violation(
            &rem1_id,
            &RemediationAction::BlockCreator,
            &String::from_str(&x.env, "blocked after AML breach"),
        );
        assert!(!x.c.check(&bad_creator));
        x.c.unblock_address(&bad_creator);
        assert!(x.c.check(&bad_creator));

        // Case 2: WaiveViolation grants a documented exception and clears future checks.
        let subj2 = subject(
            &x,
            102,
            enterprise_creator,
            vec![&x.env, recipient],
            2_000,
            9_000,
            true,
            0,
            true,
        );
        x.c.check_compliance(&subj2);
        let rem2_id =
            x.c.get_invoice_remediations(&102)
                .get(0)
                .unwrap()
                .remediation_id;

        let waived = x.c.remediate_violation(
            &rem2_id,
            &RemediationAction::WaiveViolation,
            &String::from_str(&x.env, "approved enterprise limit waiver"),
        );
        assert_eq!(waived.status, RemediationStatus::Waived);

        let post_waiver = x.c.check_compliance(&subj2);
        assert_eq!(post_waiver.status, ComplianceStatus::Compliant);
        assert_eq!(post_waiver.passed_rules, 1);

        assert_eq!(
            x.c.try_verify_remediation(&rem2_id, &subj2),
            Err(Ok(ComplianceError::RemediationAlreadyResolved))
        );
    }

    #[test]
    fn test_batch_checks_clear_reporting_and_error_handling() {
        let x = setup();

        x.c.add_rule(&rule_input(
            symbol_short!("max_rec"),
            ComplianceRuleKind::MaxRecipients(1),
            ComplianceSeverity::Medium,
            RemediationAction::FlagForReview,
            false,
        ));
        x.c.add_rule(&rule_input(
            symbol_short!("aml_max"),
            ComplianceRuleKind::MaxInvoiceAmount(1_000),
            ComplianceSeverity::High,
            RemediationAction::HoldInvoice,
            false,
        ));

        let creator = Address::generate(&x.env);
        let r1 = Address::generate(&x.env);
        let r2 = Address::generate(&x.env);

        let s_ok = subject(
            &x,
            1,
            creator.clone(),
            vec![&x.env, r1.clone()],
            500,
            9_000,
            true,
            0,
            true,
        );
        let s_warn = subject(
            &x,
            2,
            creator.clone(),
            vec![&x.env, r1.clone(), r2],
            800,
            9_000,
            true,
            0,
            true,
        );
        let s_fail = subject(
            &x,
            3,
            creator,
            vec![&x.env, r1],
            2_500,
            9_000,
            true,
            0,
            true,
        );

        let batch =
            x.c.batch_check_compliance(&vec![&x.env, s_ok.clone(), s_warn, s_fail]);
        assert_eq!(batch.len(), 3);
        assert_eq!(batch.get(0).unwrap().status, ComplianceStatus::Compliant);
        assert_eq!(batch.get(1).unwrap().status, ComplianceStatus::Warning);
        assert_eq!(batch.get(1).unwrap().compliance_score_bps, 5_000);
        assert_eq!(batch.get(2).unwrap().status, ComplianceStatus::NonCompliant);

        assert_eq!(x.c.get_report(&2).invoice_id, 2);
        assert_eq!(x.c.get_latest_report(&3).report_id, 3);

        let summary = x.c.get_summary();
        assert_eq!(summary.total_rules, 2);
        assert_eq!(summary.enabled_rules, 2);
        assert_eq!(summary.total_checks_run, 3);
        assert_eq!(summary.compliant_checks, 1);
        assert_eq!(summary.warning_checks, 1);
        assert_eq!(summary.non_compliant_checks, 1);
        assert_eq!(summary.total_violations_detected, 2);
        assert_eq!(summary.total_remediations_opened, 2);
        assert_eq!(summary.open_remediations, 2);
        assert_eq!(summary.pass_rate_bps, 3_333);

        assert_eq!(
            x.c.try_get_report(&999),
            Err(Ok(ComplianceError::ReportNotFound))
        );
        assert_eq!(
            x.c.try_get_remediation(&999),
            Err(Ok(ComplianceError::RemediationNotFound))
        );

        let mut oversized = Vec::new(&x.env);
        for _ in 0..=MAX_BATCH_CHECK {
            oversized.push_back(s_ok.clone());
        }
        assert_eq!(
            x.c.try_batch_check_compliance(&oversized),
            Err(Ok(ComplianceError::BatchTooLarge))
        );
    }
}
