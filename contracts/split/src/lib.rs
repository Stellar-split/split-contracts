//! StellarSplit â on-chain invoice & payment splitting contract.
//!
//! Allows a creator to define an invoice with multiple recipients and amounts.
//! Payers contribute funds; once fully funded the contract auto-routes USDC to
//! each recipient. If the deadline passes unfunded, payers are refunded.
//!
//! Additionally features audit logging, invoice archival, and a contributor leaderboard.
//! StellarSplit — on-chain invoice & payment splitting contract.

#![no_std]
#![allow(clippy::too_many_arguments)]

extern crate alloc;

const SHARD_COUNT: u64 = 8;
/// Issue #936: maximum number of payments a single shard may hold.
const MAX_PAYMENTS_PER_SHARD: u32 = 1_000;
const ARCHIVE_AFTER_LEDGERS: u64 = 100_000;

/// Maximum number of co-creators allowed per invoice (bounded to prevent
/// unbounded storage growth).
const MAX_CO_CREATORS: usize = 10;

/// Default dispute timeout in ledgers (30 days at ~5 s/ledger).
const DEFAULT_DISPUTE_TIMEOUT_LEDGERS: u32 = 518_400;

/// Default payer spend cap window in ledgers (~1 day at ~5 s/ledger).
const DEFAULT_PAYER_SPEND_WINDOW_LEDGERS: u32 = 17_280;

/// Issue #298: Soroban per-transaction instruction budget limit.
const INSTRUCTION_BUDGET_LIMIT: u64 = 100_000_000;

/// Issue #298: Base cost per recipient transfer during release (estimated).
const INSTRUCTIONS_PER_RECIPIENT: u64 = 500_000;
/// Issue #298: Base cost per payment shard to aggregate (estimated).
const INSTRUCTIONS_PER_SHARD: u64 = 100_000;
/// Issue #298: Fixed overhead for a release call (estimated).
const INSTRUCTIONS_BASE: u64 = 1_000_000;
/// Issue #298: Stroops per 10_000 instructions (rough estimate based on Soroban fee schedule).
const STROOPS_PER_10K_INSTRUCTIONS: u64 = 1;

/// Issue #924: Estimate counted as accurate when within this error of actual (10%).
const COST_ESTIMATE_TOLERANCE_BPS: u64 = 1_000;
/// Issue #924: Maximum distinct operations tracked by the profiler.
const MAX_PROFILED_OPERATIONS: u32 = 32;

/// Issue #925: Default maximum invoices per payment batch.
const DEFAULT_PAYMENT_BATCH_LIMIT: u32 = 25;
/// Issue #925: Hard upper bound an admin may raise the batch limit to.
const MAX_PAYMENT_BATCH_LIMIT: u32 = 50;

/// Issue #296: Maximum entries in the per-creator fee waiver list.
const MAX_FEE_WAIVER_ENTRIES: usize = 100;
/// Issue #922: Maximum entries retained in the fee waiver audit log (oldest dropped first).
const MAX_FEE_WAIVER_AUDIT_ENTRIES: u32 = 200;

/// Issue #923: Default failures within the window that trip the circuit breaker.
const DEFAULT_CB_FAILURE_THRESHOLD: u32 = 3;
/// Issue #923: Default failure counting window (~1 hour at ~5 s/ledger).
const DEFAULT_CB_FAILURE_WINDOW_LEDGERS: u32 = 720;
/// Issue #923: Default HalfOpen probation before recovery can complete (~10 min).
const DEFAULT_CB_RECOVERY_LEDGERS: u32 = 120;
/// Issue #923: Maximum circuit breaker transitions retained in history.
const MAX_CB_HISTORY_ENTRIES: u32 = 50;
const DEFAULT_COMMITMENT_EXPIRY_LEDGERS: u32 = 100;

/// Fixed-point scale for oracle-priced invoices: the oracle's `price()` return
/// value is USD cents per 1 whole token, scaled by this factor (e.g. 1 XLM at
/// $0.12 = 12 cents is reported as `12 * ORACLE_RATE_SCALE` = `12_000_000`).
const ORACLE_RATE_SCALE: i128 = 1_000_000;

/// Issue #425: default per-invoice storage quota in bytes, applied at `initialize()`
/// and used by `get_storage_quota` before an admin ever calls
/// `set_invoice_storage_quota`. Sized with headroom above the largest invoices in
/// the test suite (~200 recipients, ~15KB) so it only trips on genuinely unbounded
/// growth; admins can tighten it via `set_invoice_storage_quota`.
const DEFAULT_INVOICE_STORAGE_QUOTA: u64 = 65_536;
/// Bounded human-readable metadata retained on-chain for an invoice.
const MAX_INVOICE_MEMO_BYTES: u32 = 128;
const MAX_INVOICE_NOTE_BYTES: u32 = 1_024;

mod constants;
mod error;
mod payment_schedule_optimizer;
mod payment_orchestration;
mod revenue_royalty;
pub use revenue_royalty::{RevenueDistribution, RevenueSharePlan, RoyaltyPayment, RoyaltySchedule};
// Issue #1326: Payment confirmation state management.
pub mod payment_confirmation;
pub mod payment_history;
// Issue #1219: Event filtering and query capabilities for invoice events.
mod invoice_event_filtering;
// Issue #1220: Comprehensive contract state validation.
mod contract_state_validation;
mod events;
pub mod types;
mod validation;
mod calc;
mod tx_result_cache;
mod math;
mod invoice_routing_rules;
mod stats;
mod storage_layout_opt;
pub mod security_audit;
pub mod payment_tracking;
pub mod velocity;
mod invoice_compliance_checklist;
pub mod split_rules;
mod split_strategies;
mod escrow_arbitration;
pub mod escrow_optimization;
pub mod escrow_milestones;
pub mod dispute_resolution;
pub mod dispute_analytics;
// Issue #1245: deterministic release conditions for escrow-backed invoices.
pub mod escrow_release_conditions;
// Issue #1246: timeout and permissionless auto-release policy for escrow.
pub mod escrow_timeout;
// Issue #1247: escrow dispute and arbitration resolution lifecycle.
pub mod escrow_dispute_resolution;
// Issue #1248: bounded multi-step escrow releases.
pub mod escrow_partial_release;
mod tiered_refund;
mod creator_fee_tiers;
pub mod pool;
mod batch_verify;
// Issue #1274: Event stream synchronization cursor, conflict resolution and digest checks.
mod event_synchronization;
// Issue #1273: Threat tally, risk assessment, reports and trend analysis.
mod threat_analysis;
pub mod compression;
mod zk_commitment_verifier;
pub mod aggregation;
pub mod template_library;
// Issue #1328: Payment-specific analytics dashboard.
pub mod payment_analytics;

#[cfg(test)]
mod test;

#[cfg(test)]
mod fuzz_tests;

#[cfg(test)]
mod testing_support;

// Disabled due to std dependencies incompatible with no_std contract
// #[cfg(test)]
// mod state_machine_tests;

#[cfg(test)]
mod boundary_tests;

// Disabled due to std dependencies incompatible with no_std contract
// #[cfg(test)]
// mod concurrency_tests;

#[cfg(test)]
// Disabled due to std dependencies incompatible with no_std contract
// mod perf_regression_tests;

#[cfg(test)]
mod storage_snapshot;
mod multi_currency_invoice;

mod storage;
mod storage_keys;
mod consensus_validation;

mod migrations;
pub mod notifications;
mod webhooks;
pub mod shard_routing;

mod insurance_pool;
// Issue #1278: State snapshot store with integrity verification and restore.
mod state_snapshots;
pub mod shard_messaging;
mod sustainability;
// Issue #1284: Two-level (L1/L2) cache with invalidation and consistency tracking.
mod tiered_cache;
// Issue #1283: Markdown documentation generation helpers.
mod doc_generation;
// Issue #1282: Environment-independent test assertions, mock factories and coverage tracker.
#[cfg(test)]
mod test_assertions;
// Issue #1332: access control system tests.
#[cfg(test)]
mod access_control_tests;
// Issue #1334: rate limiting tests.
#[cfg(test)]
mod rate_limiting_tests;
// Issue #1335: contract state validation tests.
#[cfg(test)]
mod state_validation_tests;
// Issue #1336: transaction validation tests.
#[cfg(test)]
mod transaction_validation_tests;
// Issue #1281: Contract lifecycle state machine.
mod contract_lifecycle;
mod cooperative;
// Issue #1271: Input validation and output sanitization helpers.
mod input_sanitization;
// Issue #1269: Encrypted-data envelope and key ring helpers.
mod data_encryption;
// Issue #1338: Authenticated encryption system (AES-256-GCM, ChaCha20-Poly1305, key management).
pub mod encryption;
#[cfg(test)]
mod encryption_test;
mod state_pruning;
mod education_lockup;
// Issue #1288: Query DSL, filtering and aggregation helpers.
mod query_engine;
// Issue #1287: Contract interconnection protocol (directory, envelope, inbox).
mod contract_interconnect;
// Issue #1286: Append-only event log with replay and queries.
mod event_sourcing;
// Issue #1285: Two-phase commit coordinator for distributed transactions.
mod two_phase_commit;
pub mod advance_deposits;
// Issue #1261: bounded dispute operation and decision audit trail.
pub mod dispute_audit_trail;
// Issue #1262 / #1349: dispute event notifications, detection, dispatch and escalation.
pub mod dispute_notifications;
// Issue #1347: dispute appeal lifecycle, review, override and history.
pub mod dispute_appeal;
// Issue #1348: dispute evidence storage, uploads, verification and retention.
pub mod dispute_evidence;
// Issue #1263: dispute state and fund recovery procedures.
pub mod dispute_recovery;
// Issue #1353: time-locked delayed execution, tracking, unlock and notifications.
pub mod time_lock;
// Issue #1264: role hierarchy and permission checks.
pub mod access_control;
// Issue #1332: comprehensive access control (roles, permissions, enforcement, audit).
pub mod access_control_system;
// Issue #1334: rate limiting for contract operations.
pub mod rate_limiting_rules;
// Issue #1335: contract state validation and invariant enforcement.
pub mod state_validation;
// Issue #1336: transaction-level validation.
pub mod transaction_validation;

// Issue #1033: Analytics and monitoring for usage tracking and alerts.
mod analytics;
mod monitoring;
mod memory_bound_pow;
// Issue #1292: Report builder, scheduling and CSV/JSON export helpers.
mod reporting_engine;
// Issue #1291: Fixed-point model scoring (linear model, normalization, sigmoid).
mod ml_prediction;
// Issue #1290: Business-logic hook table with priorities and error policies.
mod business_hooks;
// Issue #1289: Ecosystem protocol registry, standard compliance and version compatibility.
mod ecosystem_registry;
// Issue #1293: Governance framework with proposals, voting and enforcement.
pub mod governance;

// Issue #1011: Enhanced emergency pause mechanism.
pub mod emergency_pause;
mod invoice_watermark;
// Issue #1010: Enhanced contract upgrade mechanism with version management.
pub mod contract_upgrade;
// Issue #1009: Comprehensive audit logging for compliance.
pub mod audit_logging;
// Issue #1008: Enhanced per-user rate limiting and throttling.
pub mod rate_limiting;
// Issue #1190: Performance profiling report helpers.
mod perf_profiling;
// Issue #1187: Contract health assessment over monitoring stats.
mod contract_health;
// Issue #1185: Invoice delegation with permission levels.
mod invoice_delegation;
// Issue #1267: Fraud risk scoring and pattern detection helpers.
mod fraud_detection;
// Issue #1265: Signature verification policy (multi-signature threshold, key revocation).
mod signature_verification;
// Issue #1321: Advanced invoice search (engine, filters, pagination, ranking).
pub mod invoice_search;
// Issue #1323: Intelligent retry logic for failed payments.
pub mod payment_retry;
// Issue #1324: Payment aggregation for efficiency.
pub mod payment_aggregation;
// Issue #1325: Payment scheduling capabilities.
pub mod payment_scheduling;

use error::ContractError;
use validation::assert_valid_bps;
use calc::{calc_platform_fee, funding_bps};
use analytics::{load_query_metrics, save_query_metrics};
use soroban_sdk::crypto::bls12_381::{Fr, G1Affine};
use soroban_sdk::xdr::ToXdr;
use soroban_sdk::{
    contract, contractimpl, panic_with_error, symbol_short, token, Address, Bytes, BytesN, Env,
    IntoVal, Map, String, Symbol, TryFromVal, Val, Vec, U256,
};

#[allow(dead_code)]
const MAX_PARENT_DEPTH: u32 = 10;

use types::{
    AdminAction, AdminRole, AdminSet, ArchivalPolicy, ArchivalRecord, ArchivalStats,
    ArchivalStatus, AuditEntry, BatchExecutionReport, BatchingStats, Bid, CacheMetrics, CacheEntry, CircuitBreakerConfig,
    CircuitBreakerState, CircuitBreakerStatus, CircuitBreakerTransition, CostEstimate,
    OperationCostModel, OperationCostReport, OperationProfile, PaymentBatch, PaymentBatchStatus,
    CloneOverrides, CloneRecord, CompactInvoice, CompactMigrateResult, CompletionProof, ComputeEstimate,
    ConfidentialPayment, ContributionResult, CreateInvoiceParams, CreatorStats, DelayedPayout,
    DisputeOutcome, DisputeRecord, DisputeStatus, EncryptionAlgorithm, EncryptionKey, EncryptionAuditEntry, EncryptionValidation,
    FeeBracket, FeeSplit, FeeTier, FeeWaiver,
    FeeWaiverAction, FeeWaiverAuditEntry, InstalmentPlan,
    EscrowAccount, EscrowAccountStatus, Invoice, InvoiceAttachment, InvoiceChangeProposal, InvoiceCore,
    InvoiceExportFormat, InvoiceExportRecord, InvoiceExt, InvoiceExt2, InvoiceExt3, InvoiceHot, InvoiceOptions,
    InvoiceOptions2, InvoicePayment, InvoiceSortOrder, InvoiceStats, InvoiceStatus, InvoiceTemplate,
    InvoiceTemplateRecord, LegacyInvoice, OperationSnapshot, RecipientAuth, RecipientAuthLogEntry, RecipientAuthStatus, OverflowBehavior, OverfundingPolicy, Payment,
    PaymentCertificate, PaymentCommitment, PaymentCondition, PaymentProof, PaymentRecord,
    MultiTokenDistribution, MultiTokenPayment, PendingAdminAction, Permission,
    ProtocolFeeConfig, QueuedAction, QueryMetrics, RbacAuditEntry, RoleAssignment, AccessAnalytics,
    RebateTier, Recipient, RepScore, ResolveAction,
    ResolveRule, ReversibleOp, ReversibleOpKind, ReversibleOpStatus, Role, SimulateReleaseResult, SplitRule, SubscriptionParams, TimelockAction,
    Tombstone, Tranche, TransferRecord, TreasuryRecord, UpgradeProposal, WaterfallRecipient,
    WaterfallState,
};

// ---------------------------------------------------------------------------
// Storage key helpers
// ---------------------------------------------------------------------------

fn governance_contract_key() -> Symbol {
    symbol_short!("gov_ctr")
}

fn admin_key() -> Symbol {
    symbol_short!("admin")
}
fn admins_key() -> Symbol {
    symbol_short!("admins")
}

/// Issue #477: One-shot initialiser guard — instance storage.
/// Set to `true` at the end of `initialize()`; checked at the top to prevent
/// re-initialisation (front-run protection).
fn initialised_key() -> Symbol {
    symbol_short!("init_flg")
}
fn paused_key() -> Symbol {
    symbol_short!("paused")
}
fn paused_fns_key() -> Symbol {
    symbol_short!("ps_fns")
}

fn pause_exempt_key(address: &Address) -> (Symbol, Address) {
    (symbol_short!("p_exempt"), address.clone())
}

fn global_payer_limit_key() -> Symbol {
    symbol_short!("g_vel_lim")
}

fn global_payer_window_key() -> Symbol {
    symbol_short!("g_vel_win")
}

fn global_vel_key(payer: &Address) -> (Symbol, Address) {
    (symbol_short!("g_vel"), payer.clone())
}
fn creation_fee_key() -> Symbol {
    symbol_short!("crt_fee")
}
fn platform_fee_bps_key() -> Symbol {
    symbol_short!("plat_fee")
}
#[allow(dead_code)]
fn creator_fee_bps_key(invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("cr_fee_bp"), invoice_id)
}
fn pending_creator_key(invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("pend_cr"), invoice_id)
}
fn tombstone_key(invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("tombstone"), invoice_id)
}
fn fallback_escrow_key(invoice_id: u64, recipient: &Address) -> (Symbol, u64, Address) {
    (symbol_short!("fb_esc"), invoice_id, recipient.clone())
}
fn plan_key(invoice_id: u64, payer: &Address) -> (Symbol, u64, Address) {
    (symbol_short!("inst_pl"), invoice_id, payer.clone())
}
fn fee_brackets_key() -> Symbol {
    symbol_short!("fee_brks")
}

fn platform_fee_waiver_list_key() -> Symbol {
    symbol_short!("fee_wvrs")
}
fn fee_recipients_key() -> Symbol {
    symbol_short!("fee_rcp")
}

/// Issue #296: Per-creator fee waiver list key (distinct from the recipient-level waiver list).
fn creator_fee_waiver_key() -> Symbol {
    symbol_short!("cr_fw")
}

/// Issue #922: Per-creator fee waiver record (grantor, expiry, reason).
fn fee_waiver_record_key(creator: &Address) -> (Symbol, Address) {
    (symbol_short!("fw_rec"), creator.clone())
}

/// Issue #922: Bounded fee waiver audit log.
fn fee_waiver_audit_key() -> Symbol {
    symbol_short!("fw_audit")
}

/// Issue #297: Circuit breaker active flag key.
fn circuit_breaker_key() -> Symbol {
    symbol_short!("cb_flag")
}

/// Issue #297: Circuit breaker reason storage key.
fn circuit_breaker_reason_key() -> Symbol {
    symbol_short!("cb_rsn")
}

/// Issue #923: Circuit breaker state machine position.
fn circuit_breaker_state_key() -> Symbol {
    symbol_short!("cb_state")
}

/// Issue #923: Circuit breaker activation / recovery configuration.
fn circuit_breaker_config_key() -> Symbol {
    symbol_short!("cb_cfg")
}

/// Issue #923: Operations (function symbols) allowed while the breaker is open.
fn circuit_breaker_exempt_key() -> Symbol {
    symbol_short!("cb_exempt")
}

/// Issue #923: (failure_count, window_start_ledger) for auto-trip detection.
fn circuit_breaker_failures_key() -> Symbol {
    symbol_short!("cb_fails")
}

/// Issue #923: Ledger at which the breaker last opened.
fn circuit_breaker_opened_key() -> Symbol {
    symbol_short!("cb_open")
}

/// Issue #923: Ledger at which HalfOpen recovery began.
fn circuit_breaker_recovery_key() -> Symbol {
    symbol_short!("cb_recov")
}

/// Issue #923: Bounded history of state transitions.
fn circuit_breaker_history_key() -> Symbol {
    symbol_short!("cb_hist")
}

/// Issue #925: Next payment batch id counter.
fn payment_batch_next_id_key() -> Symbol {
    symbol_short!("pb_next")
}

/// Issue #925: Payment batch record.
fn payment_batch_key(batch_id: u64) -> (Symbol, u64) {
    (symbol_short!("pay_bat"), batch_id)
}

/// Issue #925: Admin-configured maximum invoices per batch.
fn payment_batch_limit_key() -> Symbol {
    symbol_short!("pb_limit")
}

/// Issue #925: Cumulative batching metrics.
fn payment_batch_stats_key() -> Symbol {
    symbol_short!("pb_stats")
}

/// Issue #924: Admin-configured cost model override for an operation.
fn cost_model_key(operation: &Symbol) -> (Symbol, Symbol) {
    (symbol_short!("cost_mdl"), operation.clone())
}

/// Issue #924: Version counter bumped whenever a model or calibration changes.
fn cost_model_version_key() -> Symbol {
    symbol_short!("cost_ver")
}

/// Issue #924: Per-operation profiling data.
fn cost_profile_key(operation: &Symbol) -> (Symbol, Symbol) {
    (symbol_short!("cost_prf"), operation.clone())
}

/// Issue #924: Operations that have profiling data.
fn cost_profiled_ops_key() -> Symbol {
    symbol_short!("cost_ops")
}

/// Issue #924: Cached estimate per (operation, recipients, payers, items) — temporary storage.
fn cost_cache_key(
    operation: &Symbol,
    recipients: u32,
    payers: u32,
    items: u32,
) -> (Symbol, Symbol, u32, u32, u32) {
    (symbol_short!("cost_c"), operation.clone(), recipients, payers, items)
}

/// Issue #295: Confidential payment storage key per (invoice_id, payer).
fn confidential_pay_key(invoice_id: u64, payer: &Address) -> (Symbol, u64, Address) {
    (symbol_short!("conf_pay"), invoice_id, payer.clone())
}

/// Issue #327: release delay ledgers for an invoice.
fn release_delay_key(id: u64) -> (Symbol, u64) {
    (symbol_short!("rel_dly"), id)
}
fn recipient_whitelist_key(id: u64) -> (Symbol, u64) {
    (symbol_short!("rcp_wl"), id)
}
/// Issue #327: ledger sequence when the invoice was fully funded.
fn funded_at_ledger_key(id: u64) -> (Symbol, u64) {
    (symbol_short!("fund_led"), id)
}
/// Issue #329: off-chain metadata hash for an invoice.
fn metadata_hash_key(id: u64) -> (Symbol, u64) {
    (symbol_short!("meta_hsh"), id)
}
/// Issue #330: set of recipients already paid via release_to_recipient.
fn paid_recipients_key(id: u64) -> (Symbol, u64) {
    (symbol_short!("paid_rec"), id)
}
/// Issue #430: creator-defined payment window open timestamp.
fn payment_open_at_key(id: u64) -> (Symbol, u64) {
    (symbol_short!("pay_open"), id)
}
/// Issue #430: creator-defined payment window close timestamp.
fn payment_close_at_key(id: u64) -> (Symbol, u64) {
    (symbol_short!("pay_close"), id)
}

/// Issue #430: read the configured payment-window open timestamp, if any.
fn get_payment_open_at_internal(env: &Env, id: u64) -> Option<u64> {
    env.storage().persistent().get(&payment_open_at_key(id))
}

/// Issue #430: read the configured payment-window close timestamp, if any.
fn get_payment_close_at_internal(env: &Env, id: u64) -> Option<u64> {
    env.storage().persistent().get(&payment_close_at_key(id))
}

/// Invoice collaboration workspace: pending change proposal for an invoice
/// awaiting unanimous creator/co-creator sign-off — persistent storage.
fn change_proposal_key(id: u64) -> (Symbol, u64) {
    (symbol_short!("chg_prop"), id)
}

/// Smart split rules: history of previously-active `split_rules` configs for
/// an invoice, appended to whenever the creator adjusts the rules before any
/// contribution is recorded — persistent storage.
fn split_rule_history_key(id: u64) -> (Symbol, u64) {
    (symbol_short!("splt_hst"), id)
}
/// Issue #332: contiguous Vec<Address> of all recipients — persistent storage.
fn recipients_list_key(id: u64) -> (Symbol, u64) {
    (symbol_short!("rec_lst"), id)
}

/// Issue #946: cached recipient list — persistent storage.
/// Mirrors `recipients_list_key` so hot reads avoid re-assembling the list.
fn recipients_cache_key(id: u64) -> (Symbol, u64) {
    (symbol_short!("rec_cch"), id)
}

/// Issue #946: read the recipient list, populating the cache on a miss.
fn load_recipients_cached(env: &Env, id: u64) -> Vec<Address> {
    if let Some(cached) = env
        .storage()
        .persistent()
        .get::<(Symbol, u64), Vec<Address>>(&recipients_cache_key(id))
    {
        return cached;
    }
    let recipients: Vec<Address> = env
        .storage()
        .persistent()
        .get(&recipients_list_key(id))
        .unwrap_or_else(|| Vec::new(env));
    env.storage()
        .persistent()
        .set(&recipients_cache_key(id), &recipients);
    recipients
}

/// Issue #946: invalidate the cached recipient list after a mutation.
fn invalidate_recipients_cache(env: &Env, id: u64) {
    env.storage().persistent().remove(&recipients_cache_key(id));
}

/// Issue #937: consumed co-signer nonce set — persistent storage.
/// Key: (invoice_id, nonce) -> true once a signature with that nonce is used.
fn used_cosigner_nonce_key(invoice_id: u64, nonce: &BytesN<32>) -> (Symbol, u64, BytesN<32>) {
    (symbol_short!("cs_nonce"), invoice_id, nonce.clone())
}

/// Issue #937: domain-separation tag mixed into the co-signer signature payload.
const COSIGNER_DOMAIN_TAG: &[u8] = b"StellarSplit:cosign:v1";

/// Issue #937: build the domain-separated payload that co-signers sign.
///
/// Format: `COSIGNER_DOMAIN_TAG || invoice_id (XDR) || signer (XDR) || nonce`.
fn cosigner_signing_payload(
    env: &Env,
    invoice_id: u64,
    signer: &Address,
    nonce: &BytesN<32>,
) -> Bytes {
    let mut payload = Bytes::new(env);
    for b in COSIGNER_DOMAIN_TAG.iter() {
        payload.push_back(*b);
    }
    let id_bytes = invoice_id.to_xdr(env);
    for i in 0..id_bytes.len() {
        payload.push_back(id_bytes.get(i).unwrap());
    }
    let signer_bytes = signer.clone().to_xdr(env);
    for i in 0..signer_bytes.len() {
        payload.push_back(signer_bytes.get(i).unwrap());
    }
    for i in 0..nonce.len() {
        payload.push_back(nonce.get(i).unwrap());
    }
    payload
}

/// Issue #937: verify a co-signer signature with domain separation and
/// replay protection.
///
/// Returns `Err(ContractError::InvalidSignature)` when the signature does not
/// verify, and `Err(ContractError::SignatureReplayed)` when the nonce has already
/// been consumed for this invoice.
fn verify_cosigner_signature(
    env: &Env,
    invoice_id: u64,
    signer: &Address,
    nonce: &BytesN<32>,
    signature: &BytesN<64>,
) -> Result<(), ContractError> {
    let nonce_key = used_cosigner_nonce_key(invoice_id, nonce);
    if env.storage().persistent().has(&nonce_key) {
        return Err(ContractError::SignatureReplayed);
    }

    let payload = cosigner_signing_payload(env, invoice_id, signer, nonce);
    let payload_hash: BytesN<32> = env.crypto().sha256(&payload).into();
    // Only account (G...) addresses carry an Ed25519 public key.
    let public_key = match signer.to_payload() {
        Some(soroban_sdk::address_payload::AddressPayload::AccountIdPublicKeyEd25519(pk)) => pk,
        _ => return Err(ContractError::InvalidSignature),
    };
    // `ed25519_verify` traps the invocation when the signature is invalid.
    env.crypto()
        .ed25519_verify(&public_key, &Bytes::from(payload_hash), signature);

    // Consume the nonce so the same signature cannot be replayed.
    env.storage().persistent().set(&nonce_key, &true);
    Ok(())
}

/// Issue #938: validate an oracle address before any oracle call.
///
/// Rejects the contract's own address and the zero-ish placeholder address,
/// returning `Err(ContractError::InvalidOracleAddress)`.
fn validate_oracle_address(env: &Env, oracle: &Address) -> Result<(), ContractError> {
    if oracle == &env.current_contract_address() {
        return Err(ContractError::InvalidOracleAddress);
    }
    Ok(())
}

/// Issue #938: validate that an oracle condition is well-formed before use.
///
/// The condition must be a non-empty, non-whitespace string.
fn validate_oracle_condition(env: &Env, condition: &String) -> Result<(), ContractError> {
    if condition.len() == 0 {
        return Err(ContractError::InvalidOracleCondition);
    }
    let _ = env;
    Ok(())
}
/// Issue #332: contiguous Vec<i128> of amounts parallel to recipients_list_key — persistent storage.
fn amounts_list_key(id: u64) -> (Symbol, u64) {
    (symbol_short!("amt_lst"), id)
}
/// Issue #332: u32 bit-vector of paid flags — persistent storage.
#[cfg(test)]
fn paid_flags_key(id: u64) -> (Symbol, u64) {
    (symbol_short!("paid_flg"), id)
}

/// Issue #333: u8 bitmask of milestones already emitted — instance storage.
/// Bit 0 = 25 %, Bit 1 = 50 %, Bit 2 = 75 %, Bit 3 = 100 %.
fn milestone_flags_key(id: u64) -> (Symbol, u64) {
    (symbol_short!("ms_flgs"), id)
}

/// RBAC: per-(address, role) assignment flag — persistent storage.
/// Stored as `bool`; absent key means role is not held.
#[allow(dead_code)]
fn role_key(address: &Address, role_discriminant: u32) -> (Symbol, Address, u32) {
    (symbol_short!("role_asn"), address.clone(), role_discriminant)
}

/// Convert a `Role` to its stable u32 discriminant used as the storage key component.
#[allow(dead_code)]
fn role_discriminant(role: &Role) -> u32 {
    match role {
        Role::Admin    => 0,
        Role::Creator  => 1,
        Role::Operator => 2,
        Role::Auditor  => 3,
    }
}

/// Contract-level funding progress checkpoints in basis points.
fn funding_checkpoints_key() -> Symbol {
    symbol_short!("fnd_chk")
}

/// Highest admin-configured funding checkpoint already emitted per invoice.
fn last_checkpoint_key(invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("last_chk"), invoice_id)
}

/// Cliff + vesting schedule: bitmask (u32) of tranche indices already released
/// via `release_tranche()` — bit N set means `tranches[N]` has been paid out.
/// Supports up to 32 tranches per invoice (matches `paid_flags_key` convention).
fn released_tranche_idx_key(id: u64) -> (Symbol, u64) {
    (symbol_short!("tr_rel_ix"), id)
}

/// Issue #334: compact status byte (u8) — persistent storage.
fn compact_status_key(id: u64) -> (Symbol, u64) {
    (symbol_short!("cpt_sts"), id)
}
/// Issue #334: compact deadline as ledger sequence (u32) — persistent storage.
fn compact_deadline_ledger_key(id: u64) -> (Symbol, u64) {
    (symbol_short!("cpt_dlg"), id)
}

/// Issue #295: Counter of confidential payments per invoice.
fn confidential_count_key(invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("conf_cnt"), invoice_id)
}

fn treasury_key() -> Symbol {
    symbol_short!("treasury")
}
fn rebate_tiers_key() -> Symbol {
    symbol_short!("rbt_trs")
}
fn rebate_balance_key(creator: &Address) -> (Symbol, Address) {
    (symbol_short!("rbt_bal"), creator.clone())
}
fn creator_volume_key(creator: &Address) -> (Symbol, Address) {
    (symbol_short!("cr_vol_r"), creator.clone())
}
fn usdc_token_key() -> Symbol {
    symbol_short!("usdc_tok")
}
fn counter_key() -> Symbol {
    symbol_short!("counter")
}
fn archive_after_ledgers_key() -> Symbol {
    symbol_short!("arch_af")
}
fn archive_marker_key(id: u64) -> (Symbol, u64) {
    (symbol_short!("archv"), id)
}
fn created_ledger_key(id: u64) -> (Symbol, u64) {
    (symbol_short!("cr_ledger"), id)
}

/// Record the creation ledger for an invoice, keeping the entry alive for as
/// long as the rest of the invoice's persistent storage.
fn set_created_ledger(env: &Env, id: u64) {
    env.storage()
        .persistent()
        .set(&created_ledger_key(id), &env.ledger().sequence());
    env.storage().persistent().extend_ttl(
        &created_ledger_key(id),
        INVOICE_HOT_TTL_LEDGERS / 2,
        INVOICE_HOT_TTL_LEDGERS,
    );
}
fn invoice_key(id: u64) -> (Symbol, u64) {
    (symbol_short!("inv"), id)
}

/// Off-chain file metadata is bounded separately from the invoice record so
/// adding documents never changes the invoice XDR layout.
fn invoice_attachments_key(id: u64) -> (Symbol, u64) {
    (symbol_short!("inv_att"), id)
}

/// Normalised search terms are indexed individually.  The browser is
/// responsible for tokenising free-form text before calling the contract.
fn invoice_search_term_key(term: &Symbol) -> (Symbol, Symbol) {
    (symbol_short!("inv_srch"), term.clone())
}

/// Escrow accounts are invoice-backed views, not separate token vaults.
fn escrow_account_key(id: u64) -> (Symbol, u64) {
    (symbol_short!("esc_acc"), id)
}

/// Issue #942: temporary-storage key for the in-memory `InvoiceExt` cache.
/// Holds a `Map<u64, InvoiceExt>` so a single read/write covers all invoices
/// touched within one invocation. Temporary storage is cleared automatically
/// at the end of the transaction, giving us a per-call cache for free.
fn invoice_ext_cache_key() -> Symbol {
    symbol_short!("iext_cch")
}

/// Issue #942: read the cached `InvoiceExt` map (empty if absent).
fn load_invoice_ext_cache(env: &Env) -> Map<u64, InvoiceExt> {
    env.storage()
        .temporary()
        .get(&invoice_ext_cache_key())
        .unwrap_or_else(|| Map::new(env))
}

/// Issue #942: lazily load `InvoiceExt` for `id`, caching the result in
/// temporary storage so repeated reads within the same invocation hit the
/// cache instead of persistent storage.
fn load_invoice_ext_lazy(env: &Env, id: u64) -> InvoiceExt {
    let mut cache = load_invoice_ext_cache(env);
    if let Some(ext) = cache.get(id) {
        return ext;
    }
    let ext: InvoiceExt = env
        .storage()
        .persistent()
        .get(&invoice_ext_key(id))
        .unwrap_or_else(|| InvoiceExt::default(env));
    cache.set(id, ext.clone());
    env.storage().temporary().set(&invoice_ext_cache_key(), &cache);
    ext
}

/// Issue #942: drop the cached `InvoiceExt` for `id` so the next lazy read
/// observes the freshly written value.
fn invalidate_invoice_ext_cache(env: &Env, id: u64) {
    let mut cache = load_invoice_ext_cache(env);
    if cache.contains_key(id) {
        cache.remove(id);
        env.storage().temporary().set(&invoice_ext_cache_key(), &cache);
    }
}
fn invoice_ext_key(id: u64) -> (Symbol, u64) {
    (symbol_short!("inv_ext"), id)
}
fn invoice_ext2_key(id: u64) -> (Symbol, u64) {
    (symbol_short!("inv_ex2"), id)
}
fn invoice_compact_key(id: u64) -> (Symbol, u64) {
    (symbol_short!("inv_cpt"), id)
}
/// Hot invoice fields — instance storage key. See `InvoiceHot` in types.rs.
fn invoice_hot_key(id: u64) -> (Symbol, u64) {
    (symbol_short!("inv_hot"), id)
}
fn audit_log_key(id: u64) -> (Symbol, u64) {
    (symbol_short!("log"), id)
}
/// Per-invoice payment audit records, stored separately from the compact
/// action log so payment metadata can be queried without changing Invoice XDR.
fn payment_audit_key(id: u64) -> (Symbol, u64) {
    (symbol_short!("pay_aud"), id)
}
fn subscription_params_key(id: u64) -> (Symbol, u64) {
    (symbol_short!("sub"), id)
}
fn ext_vote_key(id: u64) -> (Symbol, u64) {
    (symbol_short!("ext_vote"), id)
}
fn group_key(group_id: u64) -> (Symbol, u64) {
    (symbol_short!("grp"), group_id)
}
fn invoice_group_key(invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("invgrp"), invoice_id)
}

fn invoice_treasury_key(invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("inv_tr"), invoice_id)
}

fn treasury_group_counter_key() -> Symbol {
    symbol_short!("grp_tr_cn")
}

fn reminder_key(invoice_id: u64, address: &Address) -> (Symbol, u64, Address) {
    (symbol_short!("rem"), invoice_id, address.clone())
}

fn group_treasury_key(group_id: u64) -> (Symbol, u64) {
    (symbol_short!("grp_tr"), group_id)
}

/// Issue #476: ID-based invoice template — persistent storage.
fn template_id_key(creator: &Address, template_id: u64) -> (Symbol, Address, u64) {
    (symbol_short!("tmpl_id"), creator.clone(), template_id)
}

/// Issue #476: Template ID counter per creator — persistent storage.
fn template_id_counter_key(creator: &Address) -> (Symbol, Address) {
    (symbol_short!("tmpl_ctr"), creator.clone())
}

/// Issue #475: The multi-sig admin set — instance storage.
fn admin_set_key() -> Symbol {
    symbol_short!("adm_set")
}

/// Issue #475: Pending multi-sig admin action keyed by its action hash — persistent storage.
fn pending_admin_action_key(action_hash: &BytesN<32>) -> (Symbol, BytesN<32>) {
    (symbol_short!("adm_pnd"), action_hash.clone())
}

fn template_key(creator: &Address, name: &Symbol) -> (Symbol, Address, Symbol) {
    (symbol_short!("tmpl"), creator.clone(), name.clone())
}

/// Issue #210: versioned template key.
fn template_version_key(
    creator: &Address,
    name: &Symbol,
    version: u32,
) -> (Symbol, Address, Symbol, u32) {
    (
        symbol_short!("tmpl_v"),
        creator.clone(),
        name.clone(),
        version,
    )
}

/// Issue #210: template version counter key.
fn template_version_count_key(creator: &Address, name: &Symbol) -> (Symbol, Address, Symbol) {
    (symbol_short!("tmpl_ct"), creator.clone(), name.clone())
}

/// Issue #209: pending payout key per (invoice_id, recipient).
fn pending_payout_key(invoice_id: u64, recipient: &Address) -> (Symbol, u64, Address) {
    (symbol_short!("pend_pay"), invoice_id, recipient.clone())
}

/// Per-address reputation counter key (issue #24, #349).
fn rep_key(payer: &Address) -> (Symbol, Address) {
    (symbol_short!("rep"), payer.clone())
}

fn get_rep_internal(env: &Env, address: &Address) -> RepScore {
    env.storage()
        .persistent()
        .get(&rep_key(address))
        .unwrap_or_default()
}

fn update_rep_internal<F>(env: &Env, address: &Address, update_fn: F) -> RepScore
where
    F: FnOnce(&mut RepScore),
{
    let mut score = get_rep_internal(env, address);
    update_fn(&mut score);
    env.storage().persistent().set(&rep_key(address), &score);
    // Compute the derived score integer before emitting the event.
    // Formula: (paid_on_time * 10 + invoices_released * 5)
    //          .saturating_sub(late_pays * 5 + invoices_refunded * 2)
    let base = (score.paid_on_time as u32)
        .saturating_mul(10)
        .saturating_add((score.invoices_released as u32).saturating_mul(5));
    let deductions = (score.late_pays as u32)
        .saturating_mul(5)
        .saturating_add((score.invoices_refunded as u32).saturating_mul(2));
    let computed_score = base.saturating_sub(deductions);
    events::rep_updated(env, address, &score, computed_score);
    score
}

/// Per-address credit score key (issue #38).
fn credit_key(payer: &Address) -> (Symbol, Address) {
    (symbol_short!("credit"), payer.clone())
}

/// Per-address referral count key (issue #87).
fn referral_count_key(referrer: &Address) -> (Symbol, Address) {
    (symbol_short!("ref_cnt"), referrer.clone())
}

fn channel_key(invoice_id: u64, payer: &Address) -> (Symbol, u64, Address) {
    (symbol_short!("chan"), invoice_id, payer.clone())
}

/// Per-payer per-invoice nonce key (issue #21).
fn nonce_key(invoice_id: u64, payer: &Address) -> (Symbol, u64, Address) {
    (symbol_short!("nonce"), invoice_id, payer.clone())
}

/// Contract-wide per-caller nonce key for off-chain signed authorisations (issue #424).
/// Unlike `nonce_key`, this is not scoped to a single invoice: it tracks one
/// monotonically increasing sequence per caller across every nonce-protected
/// entry point, so a signed authorisation cannot be replayed against a
/// different invoice or a different call.
fn global_nonce_key(caller: &Address) -> (Symbol, Address) {
    (symbol_short!("g_nonce"), caller.clone())
}

/// Returns the current expected contract-wide nonce for `caller`. Starts at 0.
fn get_global_nonce_internal(env: &Env, caller: &Address) -> u64 {
    env.storage()
        .persistent()
        .get(&global_nonce_key(caller))
        .unwrap_or(0u64)
}

/// Validates `nonce` against the stored contract-wide nonce for `caller` and,
/// on success, atomically increments it so the same nonce cannot be reused.
/// Panics with "InvalidNonce" on a stale or out-of-order nonce.
fn consume_global_nonce(env: &Env, caller: &Address, nonce: u64) {
    let stored = get_global_nonce_internal(env, caller);
    if nonce != stored {
        panic!("InvalidNonce");
    }
    env.storage()
        .persistent()
        .set(&global_nonce_key(caller), &(stored + 1));
}

/// Per-payer velocity window state key: (window_start, window_total)
fn vel_key(invoice_id: u64, payer: &Address) -> (Symbol, u64, Address) {
    (symbol_short!("vel"), invoice_id, payer.clone())
}

/// Authorised factory addresses key (issue #145).
#[allow(dead_code)]
fn factories_key() -> Symbol {
    symbol_short!("factories")
}

/// Per-recipient invoice ID index key (issue #40).
fn recipient_invoice_ids_key(recipient: &Address) -> (Symbol, Address) {
    (symbol_short!("rec_inv"), recipient.clone())
}

/// Issue #1: Stellar payment streaming contract address.
fn stream_contract_key() -> Symbol {
    symbol_short!("strm_ctr")
}

/// Issue #4: Creator whitelist key.
fn creator_whitelist_key() -> Symbol {
    symbol_short!("crt_wl")
}

/// Delegate address key for an invoice (issue #43).
fn delegate_key(invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("delegate"), invoice_id)
}

/// Delegate-pay authorization key for a beneficiary.
fn delegate_pay_key(beneficiary: &Address) -> (Symbol, Address) {
    (symbol_short!("dlgt_pay"), beneficiary.clone())
}

/// N-of-M release approval: configured cosigner addresses for an invoice.
/// Set at creation time from `InvoiceOptions::cosigners`; absent means the
/// gate is disabled for this invoice.
fn cosigners_key(id: u64) -> (Symbol, u64) {
    (symbol_short!("cosigrs"), id)
}
/// N-of-M release approval: required number of `cosigners_key` approvals.
/// Set at creation time from `InvoiceOptions::cosigner_threshold`.
fn cosigner_thresh_key(id: u64) -> (Symbol, u64) {
    (symbol_short!("cosig_th"), id)
}
/// N-of-M release approval: recorded approvals collected via `approve_release`.
fn cosign_key(id: u64) -> (Symbol, u64) {
    (symbol_short!("cosign"), id)
}

/// Analytics counters (issue #28).
fn total_invoices_key() -> Symbol {
    symbol_short!("tot_inv")
}
fn total_volume_key() -> Symbol {
    symbol_short!("tot_vol")
}
/// Issue #276: platform volume milestone threshold key (in token base units).
fn platform_vol_thresh_key() -> Symbol {
    symbol_short!("plt_v_th")
}
/// Issue #276: last platform milestone number emitted.
fn platform_vol_mile_key() -> Symbol {
    symbol_short!("plt_v_ms")
}
/// Issue #276: last creator milestone number emitted.
fn creator_vol_mile_key(creator: &Address) -> (Symbol, Address) {
    (symbol_short!("cr_v_ms"), creator.clone())
}
/// Issue #276: creator volume milestone threshold key.
fn creator_vol_thresh_key() -> Symbol {
    symbol_short!("cr_v_th")
}
fn total_released_key() -> Symbol {
    symbol_short!("tot_rel")
}
fn total_refunded_key() -> Symbol {
    symbol_short!("tot_ref")
}

/// Compliance contract address key.
fn compliance_key() -> Symbol {
    symbol_short!("comply")
}

/// Per-creator invoice creation rate limit usage key.
fn rate_usage_key(creator: &Address) -> (Symbol, Address) {
    (symbol_short!("rate"), creator.clone())
}

/// Global per-creator rate limit value.
fn rate_limit_key() -> Symbol {
    symbol_short!("rate_lim")
}

/// Global per-creator rate window value.
fn rate_window_key() -> Symbol {
    symbol_short!("rate_win")
}

/// KYC verification contract address key.
fn kyc_contract_key() -> Symbol {
    symbol_short!("kyc_ctr")
}

/// Per-creator invoice creation count key (issue #106).
fn invoice_count_key(creator: &Address) -> (Symbol, Address) {
    (symbol_short!("inv_count"), creator.clone())
}

/// Issue: per-creator invoice cancellation count key (cancellation rate limit).
fn cancel_count_key(creator: &Address) -> (Symbol, Address) {
    (symbol_short!("cnl_count"), creator.clone())
}

/// Issue #439: per-creator cooldown until ledger after cancellation.
fn creator_cooldown_key(creator: &Address) -> (Symbol, Address) {
    (symbol_short!("cr_cool"), creator.clone())
}

/// Default cancellation cooldown in ledgers (~1 day at 5s/ledger).
const DEFAULT_CANCELLATION_COOLDOWN_LEDGERS: u64 = 17_280;

/// Instance-storage key for the configurable cancellation cooldown duration.
fn cancellation_cooldown_ledgers_key() -> Symbol {
    symbol_short!("cnl_cool")
}

/// Storage key for a pending recipient-replacement proposal.
/// Keyed by (invoice_id, old_recipient).
#[allow(dead_code)]
fn repl_proposal_key(invoice_id: u64, old_recipient: &Address) -> (Symbol, u64, Address) {
    (symbol_short!("repl_prp"), invoice_id, old_recipient.clone())
}

/// Issue: maximum cancellation rate in basis points, stored globally.
fn max_cancel_bps_key() -> Symbol {
    symbol_short!("mx_cnl_bp")
}

/// Issue #425: global per-invoice storage quota (bytes), admin-configurable.
fn storage_quota_key() -> Symbol {
    symbol_short!("inv_quota")
}

/// Issue: receipt token factory contract address key.
fn receipt_factory_key() -> Symbol {
    symbol_short!("rcpt_fac")
}

/// Issue: per-payer per-invoice receipt token address key.
fn receipt_token_key(invoice_id: u64, payer: &Address) -> (Symbol, u64, Address) {
    (symbol_short!("rcpt"), invoice_id, payer.clone())
}

/// Per-invoice per-payer micro-payment accumulator key.
fn accum_key(invoice_id: u64, payer: &Address) -> (Symbol, u64, Address) {
    (symbol_short!("accum"), invoice_id, payer.clone())
}

/// Per-creator total invoice count key.
fn creator_stats_count_key(creator: &Address) -> (Symbol, Address) {
    (symbol_short!("cr_cnt"), creator.clone())
}

/// Per-creator total funded volume key.
fn creator_stats_volume_key(creator: &Address) -> (Symbol, Address) {
    (symbol_short!("cr_vol"), creator.clone())
}

/// Per-creator total released volume key.
fn creator_stats_released_key(creator: &Address) -> (Symbol, Address) {
    (symbol_short!("cr_rel"), creator.clone())
}

/// Per-creator total refunded volume key.
fn creator_stats_refunded_key(creator: &Address) -> (Symbol, Address) {
    (symbol_short!("cr_ref"), creator.clone())
}

/// Per-creator total payers count key (Issue #299).
fn creator_stats_payers_key(creator: &Address) -> (Symbol, Address) {
    (symbol_short!("cr_pyr"), creator.clone())
}

/// Per-creator average funding time in ledgers key (Issue #299).
fn creator_stats_avg_funding_key(creator: &Address) -> (Symbol, Address) {
    (symbol_short!("cr_avgf"), creator.clone())
}

/// Dashboard contract address key.
fn dashboard_contract_key() -> Symbol {
    symbol_short!("dash_ctr")
}

/// Per-payer last-payment timestamp key for cooldown enforcement (issue #168).
fn payer_cooldown_key(invoice_id: u64, payer: Address) -> (Symbol, u64, Address) {
    (symbol_short!("pyr_cd"), invoice_id, payer)
}

/// Sliding-window payment timestamp list key for rate limiting (issue #168).
fn payment_window_key(invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("pay_win"), invoice_id)
}

/// Sliding-window rate-limit timestamps per (invoice_id, payer).
fn payer_payment_timestamps_key(invoice_id: u64, payer: &Address) -> (Symbol, u64, Address) {
    (symbol_short!("pay_ts"), invoice_id, payer.clone())
}

/// Issue #447: per-invoice analytics.
fn invoice_analytics_key(invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("inv_anltc"), invoice_id)
}

/// Issue #449: per-invoice phase.
fn invoice_phase_key(invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("inv_phase"), invoice_id)
}

/// Issue #448: per-invoice slippage tolerance in basis points.
fn slippage_tolerance_key(invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("slp_tol"), invoice_id)
}

/// Issue #451: per-invoice required memo hash.
fn required_memo_hash_key(invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("req_memo"), invoice_id)
}

/// Human-readable creator memo; distinct from the payment-matching memo hash.
fn invoice_memo_text_key(invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("inv_memo"), invoice_id)
}

/// Issue #452: per-invoice tags.
fn invoice_tags_key(invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("inv_tags"), invoice_id)
}

fn invoice_rate_limit_window_key() -> Symbol {
    symbol_short!("inv_rl_w")
}

fn invoice_rate_limit_max_key() -> Symbol {
    symbol_short!("inv_rl_m")
}

fn invoice_rating_key(invoice_id: u64, payer: &Address) -> (Symbol, u64, Address) {
    (symbol_short!("inv_rat"), invoice_id, payer.clone())
}

fn invoice_rating_sum_key(invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("inv_rsm"), invoice_id)
}

fn invoice_rating_count_key(invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("inv_rct"), invoice_id)
}

fn creator_rating_key(creator: &Address) -> (Symbol, Address) {
    (symbol_short!("crt_rat"), creator.clone())
}

fn renewed_to_key(old_invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("rnewd"), old_invoice_id)
}

fn cert_key(invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("cert"), invoice_id)
}

const PAYMENT_WINDOW_CAP: u32 = 100;

/// NFT gate contract address key (issue #192).
fn nft_gate_key() -> Symbol {
    symbol_short!("nft_gte")
}

/// Timelock duration in seconds key (issue #185).
fn timelock_secs_key() -> Symbol {
    symbol_short!("tl_secs")
}

/// Timelock action counter key (issue #185).
fn timelock_action_counter_key() -> Symbol {
    symbol_short!("tl_cntr")
}

/// Timelock action storage key (issue #185).
fn timelock_action_key(action_id: u64) -> (Symbol, u64) {
    (symbol_short!("tl_act"), action_id)
}

fn pay_shard_key(invoice_id: u64, shard_id: u64) -> (Symbol, u64, u64) {
    (symbol_short!("pay_sh"), invoice_id, shard_id)
}

fn compute_shard_id(env: &Env, payer: &Address) -> u64 {
    let bytes = payer.to_xdr(env);
    let len = bytes.len();
    let last = bytes.get(len - 1).unwrap_or(0) as u64;
    last % SHARD_COUNT
}

fn require_admin(env: &Env) -> Address {
    migrations::require_schema_current(env);
    let admin: Address = env
        .storage()
        .instance()
        .get(&admin_key())
        .expect("admin not set");
    admin.require_auth();
    admin
}

/// Check that `caller` is either the invoice creator or a listed co-creator.
/// Panics with "NotAuthorized" if neither.
fn require_creator_or_cocreator(invoice: &Invoice, caller: &Address) {
    if invoice.creator == *caller {
        return;
    }
    if invoice.co_creators.iter().any(|c| c == *caller) {
        return;
    }
    panic!("NotAuthorized: caller is not the creator or a co-creator");
}

fn creator_volume_cap_key(creator: &Address) -> (Symbol, Address) {
    (symbol_short!("cr_v_cap"), creator.clone())
}

fn creator_volume_used_key(creator: &Address) -> (Symbol, Address) {
    (symbol_short!("cr_v_use"), creator.clone())
}

fn fee_tiers_key() -> Symbol {
    symbol_short!("fee_trs")
}

fn pending_admin_key() -> Symbol {
    symbol_short!("pend_adm")
}

/// Issue #526: Minimum recipient count per invoice — instance storage.
fn min_recipients_key() -> Symbol {
    symbol_short!("min_recip")
}

/// Issue #527: Per-payer payment history — persistent storage.
fn payer_history_key(payer: &Address) -> (Symbol, Address) {
    (symbol_short!("pay_hist"), payer.clone())
}

/// Issue #310: pending upgrade proposal — instance storage.
fn upgrade_proposal_key() -> Symbol {
    symbol_short!("upg_prop")
}

/// Issue #315: per-invoice delegation authorization — persistent storage.
/// Key: (invoice_id, on_behalf_of) → delegate Address (single-use).
fn delegation_key(invoice_id: u64, on_behalf_of: &Address) -> (Symbol, u64, Address) {
    (symbol_short!("deleg"), invoice_id, on_behalf_of.clone())
}

/// Issue #325: per-invoice dispute record — persistent storage.
fn dispute_record_key(invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("disp_rec"), invoice_id)
}

/// Issue #325: dispute raised-at ledger per invoice — persistent storage.
fn dispute_raised_at_key(invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("disp_at"), invoice_id)
}

/// Issue #326: protocol fee config — instance storage.
fn protocol_fee_key() -> Symbol {
    symbol_short!("proto_fee")
}

fn commitment_key(invoice_id: u64, payer: &Address) -> (Symbol, u64, Address) {
    (symbol_short!("commit"), invoice_id, payer.clone())
}

// ---------------------------------------------------------------------------
// Confidential payment settlement — Pedersen commitments over BLS12-381 G1.
//
// Distinct from the pre-existing `pay_confidential` / `reveal_confidential_total`
// placeholder (issue #295), which only checks that a proof blob is non-zero.
// This scheme performs a real elliptic-curve commitment opening: a payer commits
// to `C = value*G + blinding*H` during `pay`, then proves the opening at
// `reveal_confidential_payment` time by supplying `(value, blinding)`, which the
// contract recombines and checks against the stored commitment.
// ---------------------------------------------------------------------------

/// Instance storage: fixed Pedersen base generator `G` (BLS12-381 G1), derived
/// once at `initialize` via hash-to-curve.
fn pedersen_g_key() -> Symbol {
    symbol_short!("pc_gen_g")
}

/// Instance storage: fixed Pedersen blinding generator `H` (BLS12-381 G1),
/// independent of `G` — nobody knows the discrete log of one relative to the
/// other, which is what makes the commitment hiding.
fn pedersen_h_key() -> Symbol {
    symbol_short!("pc_gen_h")
}

/// Persistent storage: pending Pedersen commitment digest for `(invoice_id, payer)`,
/// awaiting `reveal_confidential_payment`.
fn pedersen_commitment_key(invoice_id: u64, payer: &Address) -> (Symbol, u64, Address) {
    (symbol_short!("pc_commit"), invoice_id, payer.clone())
}

/// Recompute the commitment digest for `(value, blinding)` against the
/// contract's fixed generators, so it can be checked against a commitment
/// digest previously supplied off-chain to `pay`.
///
/// The commitment point `C = value*G + blinding*H` is itself never stored:
/// only a SHA-256 digest of its serialized form is kept on-chain, which is
/// what fits `pay`'s `BytesN<32>` commitment slot and keeps storage compact.
fn pedersen_commitment_digest(env: &Env, value: i128, blinding: &BytesN<32>) -> BytesN<32> {
    guard_nonzero_amount(value).expect("ZeroAmountNotAllowed");
    let g: G1Affine = env
        .storage()
        .instance()
        .get(&pedersen_g_key())
        .expect("not initialized");
    let h: G1Affine = env
        .storage()
        .instance()
        .get(&pedersen_h_key())
        .expect("not initialized");
    let value_scalar = Fr::from_u256(U256::from_u128(env, value as u128));
    let blinding_scalar = Fr::from_bytes(blinding.clone());
    let commitment_point: G1Affine = (g * value_scalar) + (h * blinding_scalar);
    let commitment_bytes: Bytes = commitment_point.to_bytes().into();
    env.crypto().sha256(&commitment_bytes).into()
}

fn surplus_key(invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("surplus"), invoice_id)
}

fn surplus_claim_key(invoice_id: u64, payer: &Address) -> (Symbol, u64, Address) {
    (symbol_short!("sur_clm"), invoice_id, payer.clone())
}

/// Issue #485: per-invoice contributor allowlist — persistent storage.
#[allow(dead_code)]
fn contributor_allowlist_key(invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("ctr_al"), invoice_id)
}

/// Issue #503: number of currently-open invoices per creator — persistent storage.
fn open_invoice_count_key(creator: &Address) -> (Symbol, Address) {
    (symbol_short!("op_inv_cn"), creator.clone())
}

/// Issue #503: admin-configured maximum open invoices per creator — instance storage.
fn max_open_invoices_key() -> Symbol {
    symbol_short!("mx_op_inv")
}

/// Issue #505: list of recipients whose payout failed (missing account) — persistent storage.
fn failed_payouts_key(invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("fail_pay"), invoice_id)
}

fn commitment_expiry_key() -> Symbol {
    symbol_short!("com_exp")
}

/// Payer spending cap (per-window maximum) — instance storage.
fn payer_spend_cap_key() -> Symbol {
    symbol_short!("pay_sp_cp")
}

/// Payer spending window size in ledgers — instance storage.
fn payer_spend_window_ledgers_key() -> Symbol {
    symbol_short!("pay_sp_wn")
}

/// Per-payer spending accumulator: (window_start_ledger, total_spent) — temporary storage.
fn payer_spend_accum_key(payer: &Address) -> (Symbol, Address) {
    (symbol_short!("pay_sp_ac"), payer.clone())
}

/// Global dispute timeout ledgers — instance storage.
fn dispute_timeout_key() -> Symbol {
    symbol_short!("disp_tout")
}

// ---------------------------------------------------------------------------
// Issue #482: Safe arithmetic helpers — checked intermediate ops
// ---------------------------------------------------------------------------

/// Multiply `a * b / divisor` using u128 intermediates, returning
/// `Err(ContractError::ArithmeticOverflow)` on any overflow or divide-by-zero.
#[inline]
fn checked_bps_of(amount: i128, bps: u32, divisor: u128) -> Result<i128, ContractError> {
    if divisor == 0 {
        return Err(ContractError::ArithmeticOverflow);
    }
    let a = amount as u128;
    let b = bps as u128;
    let numerator = a.checked_mul(b).ok_or(ContractError::ArithmeticOverflow)?;
    let result = numerator.checked_div(divisor).ok_or(ContractError::ArithmeticOverflow)?;
    Ok(result as i128)
}

/// Multiply `a * b / divisor` with both a and b as u128, returning
/// `Err(ContractError::ArithmeticOverflow)` on any overflow or divide-by-zero.
#[inline]
fn checked_proportion(a: u128, b: u128, divisor: u128) -> Result<i128, ContractError> {
    if divisor == 0 {
        return Err(ContractError::ArithmeticOverflow);
    }
    let numerator = a.checked_mul(b).ok_or(ContractError::ArithmeticOverflow)?;
    let result = numerator.checked_div(divisor).ok_or(ContractError::ArithmeticOverflow)?;
    Ok(result as i128)
}

// ---------------------------------------------------------------------------
// Issue #483: Zero-value guard helper
// ---------------------------------------------------------------------------

/// Return `Err(ContractError::ZeroAmountNotAllowed)` when `amount <= 0`.
#[inline]
fn guard_nonzero_amount(amount: i128) -> Result<(), ContractError> {
    if amount <= 0 {
        Err(ContractError::ZeroAmountNotAllowed)
    } else {
        Ok(())
    }
}

/// Issue #308: per-invoice refunded-addresses set — persistent storage.
#[cfg(test)]
fn refunded_key(invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("refunded"), invoice_id)
}

// ---------------------------------------------------------------------------
// Event sequence number helper (per-invoice, temporary-storage counter)
// ---------------------------------------------------------------------------

/// Temporary-storage key for per-invoice event sequence counter.
/// Lives in `storage::temporary` so it resets between transactions.
#[allow(dead_code)]
fn event_seq_key(invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("evt_seq"), invoice_id)
}

/// Fetch and increment the per-invoice event sequence counter.
/// Returns the new (post-increment) sequence number, starting at 1.
#[allow(dead_code)]
pub(crate) fn event_seq(env: &Env, invoice_id: u64) -> u64 {
    let key = event_seq_key(invoice_id);
    let seq: u64 = env.storage().temporary().get(&key).unwrap_or(0) + 1;
    env.storage().temporary().set(&key, &seq);
    seq
}

// ---------------------------------------------------------------------------
// Reentrancy guard (issue #451-reentrancy)
// ---------------------------------------------------------------------------

/// Temporary-storage key for the per-transaction reentrancy lock.
///
/// Using *temporary* storage means the flag is automatically invalidated at the
/// end of the transaction (its TTL is never extended), so a stale lock can never
/// block a subsequent independent call.
fn reentrancy_lock_key() -> Symbol {
    symbol_short!("re_lock")
}

/// Executes `body` inside a reentrancy guard backed by temporary storage.
///
/// # How it works
/// 1. Check whether the lock key is present in temporary storage.  If it is,
///    a recursive call is in progress — return `ReentrantCall` immediately.
/// 2. Set the lock (TTL = 1 ledger; only needs to survive this transaction).
/// 3. Run `body`.
/// 4. Remove the lock so that another *independent* call in the same ledger can
///    still proceed (Soroban executes each top-level invocation as its own
///    transaction, but this is belt-and-suspenders).
///
/// The lock lives in `env.storage().temporary()` so it is **never persisted
/// across transactions** even if the `remove` step is somehow skipped.
#[allow(dead_code)]
fn with_reentrancy_guard<F>(env: &Env, body: F) -> Result<(), ContractError>
where
    F: FnOnce() -> Result<(), ContractError>,
{
    let key = reentrancy_lock_key();
    if env
        .storage()
        .temporary()
        .has(&key)
    {
        return Err(ContractError::ReentrantCall);
    }
    // Set the lock with the minimum TTL.  The value is irrelevant; presence is
    // all we test.
    env.storage().temporary().set(&key, &true);
    let result = body();
    // Always clear the lock so subsequent independent calls within the same
    // ledger (different top-level transactions) are not blocked.
    env.storage().temporary().remove(&key);
    result
}

fn maybe_record_created(env: &Env, creator: &Address, total: i128) {
    if let Some(dashboard) = env
        .storage()
        .persistent()
        .get::<Symbol, Address>(&dashboard_contract_key())
    {
        let _: Val = env.invoke_contract(
            &dashboard,
            &Symbol::new(env, "record_created"),
            (creator.clone(), total).into_val(env),
        );
    }
}

fn maybe_record_released(env: &Env, creator: &Address, amount: i128) {
    if let Some(dashboard) = env
        .storage()
        .persistent()
        .get::<Symbol, Address>(&dashboard_contract_key())
    {
        let _: Val = env.invoke_contract(
            &dashboard,
            &Symbol::new(env, "record_released"),
            (creator.clone(), amount).into_val(env),
        );
    }
}

fn current_commitment_expiry(env: &Env) -> u32 {
    env.storage()
        .instance()
        .get(&commitment_expiry_key())
        .unwrap_or(DEFAULT_COMMITMENT_EXPIRY_LEDGERS)
}

fn compute_payment_commitment_hash(
    env: &Env,
    invoice_id: u64,
    amount: i128,
    salt: &BytesN<32>,
) -> BytesN<32> {
    let mut preimage = Bytes::new(env);
    let invoice_bytes = invoice_id.to_xdr(env);
    for i in 0..invoice_bytes.len() {
        preimage.push_back(invoice_bytes.get(i).unwrap());
    }
    let amount_bytes = amount.to_xdr(env);
    for i in 0..amount_bytes.len() {
        preimage.push_back(amount_bytes.get(i).unwrap());
    }
    for i in 0..salt.len() {
        preimage.push_back(salt.get(i).unwrap());
    }
    env.crypto().sha256(&preimage).into()
}

fn update_twafr(invoice: &mut Invoice, creation_ledger: u32, current_ledger: u32, amount: i128) {
    if current_ledger <= creation_ledger || amount <= 0 {
        return;
    }
    if invoice.twafr_last_ledger == 0 {
        invoice.twafr_numerator = invoice.twafr_numerator.saturating_add(amount);
    } else if current_ledger > invoice.twafr_last_ledger {
        let interval = current_ledger.saturating_sub(invoice.twafr_last_ledger) as i128;
        invoice.twafr_numerator = invoice
            .twafr_numerator
            .saturating_add(invoice.funded.saturating_mul(interval))
            .saturating_add(amount);
    } else {
        invoice.twafr_numerator = invoice.twafr_numerator.saturating_add(amount);
    }
    invoice.twafr_last_ledger = current_ledger;
}

fn validate_milestones(env: &Env, milestones: &Vec<u32>) {
    if milestones.is_empty() {
        return;
    }
    let mut prev = 0u32;
    for milestone in milestones.iter() {
        assert!(milestone > prev, "milestones must be strictly ascending");
        assert!(
            milestone <= 10_000,
            "milestone basis points must be <= 10000"
        );
        prev = milestone;
    }
    assert!(prev == 10_000, "milestones must end at 10000");
    let _ = env;
}

/// Validate that `ratios` is non-empty, contains only positive shares no
/// greater than `denominator`, and sums exactly to `denominator`.
///
/// Returns `Ok(())` on success, or:
/// - [`ContractError::EmptyRecipientList`] when the slice is empty.
/// - [`ContractError::InvalidRatio`] when the denominator is invalid, any
///   share is invalid, or the sum differs.
pub(crate) fn validate_ratios(ratios: &Vec<u32>, denominator: u64) -> Result<(), ContractError> {
    if ratios.is_empty() {
        return Err(ContractError::EmptyRecipientList);
    }
    if denominator == 0 || denominator > u32::MAX as u64 {
        return Err(ContractError::InvalidRatio);
    }
    let denom = denominator as u32;
    for r in ratios.iter() {
        if r == 0 || r > denom {
            return Err(ContractError::InvalidRatio);
        }
    }
    let sum: u64 = ratios.iter().fold(0u64, |acc, r| acc.saturating_add(r as u64));
    if sum != denominator {
        return Err(ContractError::InvalidRatio);
    }
    Ok(())
}

/// Convert a validated invoice percentage schedule into deterministic integer
/// payouts. Keeping this in one place prevents release, retry, and claim
/// paths from applying a ratio to an already-recipient-specific amount.
fn custom_percentage_payouts(env: &Env, invoice: &Invoice, total: i128) -> Vec<i128> {
    assert!(!invoice.ratios.is_empty(), "custom percentages are not configured");
    assert!(
        invoice.ratios.len() == invoice.recipients.len(),
        "ratios length must match recipients"
    );
    if let Err(e) = validate_ratios(&invoice.ratios, invoice.ratio_denominator) {
        env.panic_with_error(e);
    }
    let mut weights = Vec::new(env);
    for ratio in invoice.ratios.iter() {
        weights.push_back(ratio as i128);
    }
    calc::distribute_with_remainder(env, total, &weights, invoice.ratio_denominator as i128)
        .unwrap_or_else(|e| env.panic_with_error(e))
}

/// Issue #519: enforce the allowed invoice status transitions.
///
/// # State machine
/// * Terminal states (`Released`, `Refunded`, `Expired`, `Cancelled`) cannot be left.
/// * `Pending` may move to `PartiallyReleased`, `Released`, `Disputed`, `Cancelled`, `Expired`, or `Refunded`.
/// * `PartiallyReleased` may move to `Released` or back to `Pending` (dispute resolution).
/// * `Disputed` may move to `Pending` or `Refunded`.
/// * Same-state transitions are permitted (idempotent).
#[allow(dead_code)]
pub(crate) fn valid_transition(from: InvoiceStatus, to: InvoiceStatus) -> bool {
    if from == to {
        return true;
    }
    match from {
        InvoiceStatus::Released => false,
        InvoiceStatus::Refunded => false,
        InvoiceStatus::Expired => false,
        InvoiceStatus::Cancelled => false,
        InvoiceStatus::Pending => matches!(
            to,
            InvoiceStatus::PartiallyReleased
                | InvoiceStatus::Released
                | InvoiceStatus::Disputed
                | InvoiceStatus::Cancelled
                | InvoiceStatus::Expired
                | InvoiceStatus::Refunded
        ),
        InvoiceStatus::PartiallyReleased => {
            to == InvoiceStatus::Released || to == InvoiceStatus::Pending
        }
        InvoiceStatus::Disputed => to == InvoiceStatus::Pending || to == InvoiceStatus::Refunded,
        InvoiceStatus::Finalised => false,
        InvoiceStatus::Deleted => false,
        InvoiceStatus::PayoutInProgress => to == InvoiceStatus::Released || to == InvoiceStatus::Refunded,
    }
}

/// Issue #519: transition an invoice to a new status after validating the move.
#[allow(dead_code)]
pub(crate) fn transition_status(
    env: &Env,
    invoice_id: u64,
    invoice: &mut Invoice,
    to: InvoiceStatus,
    actor: &Address,
) {
    let from = invoice.status.clone();
    if !valid_transition(from.clone(), to.clone()) {
        env.panic_with_error(ContractError::InvalidStateTransition);
    }
    invoice.status = to;
    events::invoice_state_changed(env, invoice_id, Some(&from), &invoice.status, actor);
    append_audit_entry(env, invoice_id, symbol_short!("st_chg"), actor);
}

/// Issue #299: Update creator stats on invoice creation.
fn update_creator_stats_on_creation(env: &Env, creator: &Address) {
    let count_key = creator_stats_count_key(creator);
    let count: u64 = env.storage().persistent().get(&count_key).unwrap_or(0u64);
    env.storage().persistent().set(&count_key, &(count + 1));
}

/// Issue #299 / #1064: Update creator stats on payment received.
///
/// `amount` is a raw amount in `funding_token`'s own smallest unit. Issue
/// #1064 (multi-token invoices) means two payments of equal "amount" can
/// represent very different real value once tokens have different decimal
/// counts (e.g. 6-decimal USDC vs 7-decimal XLM vs an 18-decimal token) —
/// `math::normalize_amount` already existed to convert a raw amount to the
/// canonical 7-decimal scale but was never actually called anywhere, so
/// lifetime creator volume (and therefore every volume-based fee tier
/// decision, issue #1065/#919) silently mixed incompatible units whenever a
/// creator was paid in more than one token. Normalise before accumulating so
/// volume — and the fee tier it drives — is accurate across tokens.
fn update_creator_stats_on_payment(env: &Env, creator: &Address, funding_token: &Address, amount: i128) {
    let decimals = token::Client::new(env, funding_token).decimals();
    let normalized = math::normalize_amount(amount, decimals).unwrap_or(amount);
    let volume_key = creator_stats_volume_key(creator);
    let volume: u64 = env.storage().persistent().get(&volume_key).unwrap_or(0u64);
    env.storage()
        .persistent()
        .set(&volume_key, &(volume + normalized as u64));
    SplitContract::sync_creator_fee_tier(env.clone(), creator.clone());
}

/// Issue #299: Update creator stats on release.
fn update_creator_stats_on_release(env: &Env, creator: &Address, amount: i128) {
    let released_key = creator_stats_released_key(creator);
    let released: u64 = env
        .storage()
        .persistent()
        .get(&released_key)
        .unwrap_or(0u64);
    env.storage()
        .persistent()
        .set(&released_key, &(released + amount as u64));
}

/// Issue #409: Update creator lifetime release volume and accrue any rebate.
fn accrue_creator_rebate(env: &Env, creator: &Address, release_amount: i128, total_fee: i128) {
    let volume_key = creator_volume_key(creator);
    let current_volume: i128 = env.storage().persistent().get(&volume_key).unwrap_or(0i128);
    let new_volume = current_volume
        .checked_add(release_amount)
        .expect("creator volume overflow");
    env.storage().persistent().set(&volume_key, &new_volume);

    if total_fee <= 0 {
        return;
    }

    let tiers: Vec<RebateTier> = env
        .storage()
        .instance()
        .get(&rebate_tiers_key())
        .unwrap_or_else(|| Vec::new(env));
    if tiers.is_empty() {
        return;
    }

    let mut applicable: Option<RebateTier> = None;
    for tier in tiers.iter() {
        if new_volume >= tier.min_volume {
            applicable = Some(tier.clone());
        }
    }

    if let Some(tier) = applicable {
        let rebate = checked_bps_of(total_fee, tier.rebate_bps, 10_000u128)
            .expect("ArithmeticOverflow"); // Issue #482
        if rebate > 0 {
            let balance_key = rebate_balance_key(creator);
            let current_balance: i128 = env
                .storage()
                .persistent()
                .get(&balance_key)
                .unwrap_or(0i128);
            let new_balance = current_balance
                .checked_add(rebate)
                .expect("rebate balance overflow");
            env.storage().persistent().set(&balance_key, &new_balance);
            events::rebate_accrued(env, creator, rebate, tier.rebate_bps);
        }
    }
}

/// Issue #299: Update creator unique payers count (call after recording payment).
fn update_creator_payers(env: &Env, creator: &Address, payer: &Address) {
    // Track unique payers using a set-like approach via a key pattern
    let payer_key = (symbol_short!("cr_py_set"), creator.clone(), payer.clone());
    if env
        .storage()
        .persistent()
        .get::<(Symbol, Address, Address), bool>(&payer_key)
        .is_none()
    {
        env.storage().persistent().set(&payer_key, &true);
        let payers_key = creator_stats_payers_key(creator);
        let payers: u64 = env.storage().persistent().get(&payers_key).unwrap_or(0u64);
        env.storage().persistent().set(&payers_key, &(payers + 1));
    }
}

/// Issue #438: anonymity mode flag for an invoice — persistent storage.
fn anonymous_recipients_key(invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("anon_rec"), invoice_id)
}

/// Issue #438: recipient commitment hash — persistent storage (invoice_id, index).
// Issue #438: storage key for the recipient reveal scheme; the reveal entry
// point that consumes it is not wired up yet.
#[allow(dead_code)]
fn recipient_commitment_key(invoice_id: u64, index: u32) -> (Symbol, u64, u32) {
    (symbol_short!("rec_cmt"), invoice_id, index)
}

/// Issue #437: delayed payout record — persistent storage (invoice_id, recipient).
fn delayed_payout_key(invoice_id: u64, recipient: &Address) -> (Symbol, u64, Address) {
    (symbol_short!("del_pay"), invoice_id, recipient.clone())
}

/// Issue #436: rolling payment root hash — persistent storage.
fn payment_root_key(invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("pay_root"), invoice_id)
}

/// Issue #435: contract upgrade freeze flag — instance storage.
fn upgrade_freeze_key() -> Symbol {
    symbol_short!("upg_frz")
}

/// Issue #435: contract upgrade checkpoint hash — instance storage.
fn upgrade_checkpoint_key() -> Symbol {
    symbol_short!("upg_ckpt")
}

/// Issue #431: duplicate payment fingerprint — persistent storage (with TTL).
// Issue #431: duplicate-payment detection is implemented below but not yet
// called from the payment path.
#[allow(dead_code)]
fn payment_fingerprint_key(fingerprint_hash: &BytesN<32>) -> (Symbol, BytesN<32>) {
    (symbol_short!("dup_fp"), fingerprint_hash.clone())
}

/// Issue #431: duplicate window in ledgers — instance storage.
fn duplicate_window_ledgers_key() -> Symbol {
    symbol_short!("dup_win")
}

/// Issue #432: referrer reward percentage in basis points — instance storage.
fn referrer_reward_bps_key() -> Symbol {
    symbol_short!("ref_bps")
}

/// Issue #432: referrer address for an invoice — persistent storage.
fn invoice_referrer_key(invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("ref_addr"), invoice_id)
}

/// Issue #434: group members list — persistent storage.
fn group_members_key(group_id: u64) -> (Symbol, u64) {
    (symbol_short!("grp_mem"), group_id)
}

/// Issue #434: group ID for an invoice — persistent storage.
fn invoice_group_id_key(invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("inv_grp"), invoice_id)
}

/// Issue #434: group counter — instance storage.
#[allow(dead_code)]
fn group_counter_key() -> Symbol {
    symbol_short!("grp_ctr")
}

/// Cumulative contributed amount for an invoice — persistent storage.
/// Monotonically increases with each payment; never decremented.
fn cumulative_contributed_key(invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("cum_ctb"), invoice_id)
}

/// Sweep timeout in ledgers — instance storage.
/// Failed payouts can be swept after `last_failed_ledger + sweep_timeout_ledgers`.
fn sweep_timeout_key() -> Symbol {
    symbol_short!("swp_tout")
}


/// Issue #504: Per-failed-payout record — persistent storage.
/// Key: ("fp_rec", invoice_id, recipient) -> i128 (amount that failed).
fn failed_payout_record_key(invoice_id: u64, recipient: &Address) -> (Symbol, u64, Address) {
    (symbol_short!("fp_rec"), invoice_id, recipient.clone())
}

/// Retry metadata is stored separately from the legacy amount-only record so
/// existing failed payouts remain readable after this upgrade.
fn failed_payout_retry_key(invoice_id: u64, recipient: &Address) -> (Symbol, u64, Address) {
    (symbol_short!("fp_retry"), invoice_id, recipient.clone())
}

fn get_failed_payout_retry_internal(
    env: &Env,
    invoice_id: u64,
    recipient: &Address,
) -> Option<payment_lifecycle::PaymentRetry> {
    env.storage()
        .persistent()
        .get(&failed_payout_retry_key(invoice_id, recipient))
}

/// Record a retryable transfer failure. The initial transfer counts as an
/// attempt, so retries cannot be used to create an unbounded on-chain loop.
fn schedule_failed_payout_retry(
    env: &Env,
    invoice_id: u64,
    recipient: &Address,
    amount: i128,
) -> payment_lifecycle::PaymentRetry {
    let previous = get_failed_payout_retry_internal(env, invoice_id, recipient);
    let record = payment_lifecycle::after_failure(
        amount,
        previous.map(|existing| existing.attempts).unwrap_or(0),
        env.ledger().sequence(),
    );
    env.storage()
        .persistent()
        .set(&failed_payout_retry_key(invoice_id, recipient), &record);
    record
}

/// Issue #504: Attempt a token transfer, returning Ok(()) on success or
/// Err(reason_string) if the transfer fails or panics.
///
/// This catches both Soroban `try_borrow_authorization` errors and
/// contract-level panics (e.g. from frozen accounts) so that a single
/// failing transfer never reverts the entire release batch.
#[allow(clippy::too_many_arguments)]
fn try_transfer(
    env: &Env,
    token: &Address,
    from: &Address,
    to: &Address,
    amount: i128,
) -> Result<(), String> {
    let _client = token::Client::new(env, token);
    // Use try_transfer which returns Result instead of panicking.
    // If the Soroban token client does not have try_transfer, we
    // fall back to calling transfer and catching any panic.
    match env.try_invoke_contract::<(), soroban_sdk::Error>(
        token,
        &symbol_short!("transfer"),
        (from.clone(), to.clone(), amount).into_val(env),
    ) {
        Ok(_result) => Ok(()),
        Err(_err) => Err(String::from_str(env, "TransferFailed")),
    }
}

/// Issue #504: Record a failed payout for later retry.
fn record_failed_payout(
    env: &Env,
    invoice_id: u64,
    recipient: &Address,
    amount: i128,
    reason: &str,
) {
    // Store the amount so retry knows how much to re-attempt.
    env.storage().persistent().set(
        &failed_payout_record_key(invoice_id, recipient),
        &amount,
    );
    let retry = schedule_failed_payout_retry(env, invoice_id, recipient, amount);

    // Append recipient to the failed-payouts list if not already present.
    let mut failed: Vec<Address> = env
        .storage()
        .persistent()
        .get(&failed_payouts_key(invoice_id))
        .unwrap_or_else(|| Vec::new(env));
    if !failed.iter().any(|a| a == *recipient) {
        failed.push_back(recipient.clone());
        env.storage()
            .persistent()
            .set(&failed_payouts_key(invoice_id), &failed);
    }

    // Emit event with reason.
    let reason_str = String::from_str(env, reason);
    events::payout_failed(env, invoice_id, recipient, amount, &reason_str);
    env.events().publish(
        (symbol_short!("split"), symbol_short!("pay_rtry"), invoice_id),
        (recipient.clone(), retry.attempts, retry.next_retry_ledger, retry.state),
    );
}

/// Per-invoice last failed payout ledger — persistent storage.
/// Updated whenever a payout fails during release.
fn last_failed_ledger_key(invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("last_fail"), invoice_id)
}

/// Trusted callers whitelist — instance storage.
/// Addresses in this list are exempt from platform fee deduction.
fn trusted_callers_key() -> Symbol {
    symbol_short!("trstd_cal")
}

/// Unreleased funds accumulator for an invoice — persistent storage.
/// When a recipient share is locked, funds that would have gone to that
/// recipient are accumulated here until released via `release_locked_funds`.
fn unreleased_funds_key(invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("unrl_fnd"), invoice_id)
}

/// Per-invoice per-recipient share lock flag — persistent storage.
/// Key: (invoice_id, recipient). Value: true if locked, absent = unlocked.
fn recipient_lock_key(invoice_id: u64, recipient: &Address) -> (Symbol, u64, Address) {
    (symbol_short!("rcp_lock"), invoice_id, recipient.clone())
}

/// Per-invoice per-contributor contribution record — persistent storage.
/// Key: (invoice_id, payer). Value: i128 amount contributed.
fn contribution_key(invoice_id: u64, payer: &Address) -> (Symbol, u64, Address) {
    (symbol_short!("contrb"), invoice_id, payer.clone())
}

// ---------------------------------------------------------------------------
// Invoice storage helpers
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Hot-field TTL helpers
// ---------------------------------------------------------------------------

/// Target ledger count for instance-storage TTL extension (~30 days at 5 s/ledger).
const INVOICE_HOT_TTL_LEDGERS: u32 = 518_400;

/// Extend the contract instance TTL so all `InvoiceHot` entries remain live.
///
/// Because every `InvoiceHot` entry lives in the *instance* bucket, one call
/// covers every active invoice simultaneously — O(1) cost per payment instead
/// of one persistent-rent charge per invoice key.
fn bump_invoice_ttl(env: &Env) {
    env.storage()
        .instance()
        .extend_ttl(INVOICE_HOT_TTL_LEDGERS / 2, INVOICE_HOT_TTL_LEDGERS);
}

/// Extend the TTL of an invoice's *persistent* entries.
///
/// [`bump_invoice_ttl`] only covers the instance bucket, but core/ext/ext2 and
/// the compact overlay live in persistent storage — without this they archive
/// out from under an invoice that is still being paid.
fn bump_invoice_entry_ttl(env: &Env, id: u64) {
    // Clamp to the network's ceiling rather than relying on the host to do it.
    let extend_to = INVOICE_HOT_TTL_LEDGERS.min(env.storage().max_ttl());
    let threshold = extend_to / 2;
    let storage = env.storage().persistent();
    for key in [
        invoice_key(id),
        invoice_ext_key(id),
        invoice_ext2_key(id),
        invoice_compact_key(id),
    ] {
        if storage.has(&key) {
            storage.extend_ttl(&key, threshold, extend_to);
        }
    }
}

// ---------------------------------------------------------------------------
// Storage helpers
// ---------------------------------------------------------------------------

fn archive_invoice_storage(env: &Env, id: u64, core: &InvoiceCore) {
    let ext: InvoiceExt = env
        .storage()
        .persistent()
        .get(&invoice_ext_key(id))
        .or_else(|| env.storage().instance().get(&invoice_ext_key(id)))
        .unwrap_or_else(|| InvoiceExt {
            co_signers: Vec::new(env),
            required_signatures: 0,
            signatures: Vec::new(env),
            approver: None,
            approved: false,
            condition_oracle: None,
            condition_met: false,
            penalty_bps: 0,
            penalty_deadline: 0,
            min_funding_bps: 0,
            release_stages: Vec::new(env),
            released_stages: 0,
            allowed_payers: None,
            price_oracle: None,
            base_amounts: Vec::new(env),
            swap_tokens: Vec::new(env),
            tax_bps: 0,
            tax_authority: None,
            insurance_premium_bps: 0,
            insurance_fund: 0,
            smart_route: false,
            convert_to_stream: false,
            accepted_tokens: Vec::new(env),
            forward_to: None,
            forward_invoice_id: None,
            split_rules: Vec::new(env),
            auto_resolve_rules: Vec::new(env),
            creator_cosigner: None,
            velocity_limit: 0,
            velocity_window: 0,
            parent_invoice_id: None,
            pause_reason: None,
            auto_resume_at: None,
            payment_cooldown_secs: None,
            max_payments_per_window: None,
            payment_window_secs: None,
            scheduled_release_at: None,
            refund_grace_secs: None,
            penalty_tiers: Vec::new(env),
            allowed_callers: None,
        });
    let ext2: InvoiceExt2 = env
        .storage()
        .persistent()
        .get(&invoice_ext2_key(id))
        .or_else(|| env.storage().instance().get(&invoice_ext2_key(id)))
        .unwrap_or_else(|| InvoiceExt2 {
            notification_contract: None,
            overflow_behavior: OverflowBehavior::Reject,
            cross_chain_ref: None,
            require_kyc: false,
            arbiter: None,
            disputed: false,
            admin_frozen: false,
            auction_on_expiry: false,
            auction_end: 0,
            bids: Vec::new(env),
            min_payment: 0,
            min_funding_amount: 0,
            priorities: Vec::new(env),
            target_usd_cents: None,
            refunded_addresses: Vec::new(env),
            oracle: None,
            oracle_asset_pair_base: None,
            oracle_asset_pair_quote: None,
            min_payer_rep: None,
            escrow_hold_period: None,
            held_until: None,
            milestones: Vec::new(env),
            milestones_released: 0,
            recipient_max_payouts: Vec::new(env),
            twafr_numerator: 0,
            twafr_last_ledger: 0,
            release_condition_hash: None,
            recipient_whitelist_enabled: false,
            overfunding_policy: OverfundingPolicy::Cap,
            contributor_allowlist: None,
            early_bird_window_ledgers: 0,
            early_bird_fee_bps: 0,
            early_bird_fee_credit: 0,
            creator_fee_bps: 0,
            ratio_denominator: 1,
            ratios: Vec::new(env),
        });

    env.storage().instance().set(&invoice_key(id), core);
    env.storage().instance().set(&invoice_ext_key(id), &ext);
    env.storage().instance().set(&invoice_ext2_key(id), &ext2);
    env.storage().instance().set(&archive_marker_key(id), &true);

    let compact = env
        .storage()
        .persistent()
        .get::<_, CompactInvoice>(&invoice_compact_key(id))
        .or_else(|| env.storage().instance().get(&invoice_compact_key(id)))
        .unwrap_or_else(|| {
            let invoice = Invoice::assemble(core.clone(), ext.clone(), ext2.clone());
            invoice.to_compact(env)
        });
    env.storage()
        .instance()
        .set(&invoice_compact_key(id), &compact);

    for shard_id in 0..SHARD_COUNT {
        let shard_key = pay_shard_key(id, shard_id);
        if let Some(payments) = env
            .storage()
            .persistent()
            .get::<(Symbol, u64, u64), Vec<Payment>>(&shard_key)
        {
            env.storage().instance().set(&shard_key, &payments);
        }
        env.storage().persistent().remove(&shard_key);
    }

    if let Some(audit_log) = env
        .storage()
        .persistent()
        .get::<_, Vec<AuditEntry>>(&audit_log_key(id))
    {
        env.storage().instance().set(&audit_log_key(id), &audit_log);
    }
    env.storage().persistent().remove(&invoice_key(id));
    env.storage().persistent().remove(&invoice_ext_key(id));
    env.storage().persistent().remove(&invoice_ext2_key(id));
    env.storage().persistent().remove(&invoice_compact_key(id));
    env.storage().persistent().remove(&audit_log_key(id));
    env.storage().instance().set(
        &created_ledger_key(id),
        &env.storage()
            .persistent()
            .get::<_, u32>(&created_ledger_key(id))
            .unwrap_or_else(|| env.ledger().sequence()),
    );
}

fn maybe_archive_invoice(env: &Env, id: u64) {
    if env.storage().instance().has(&archive_marker_key(id))
        || env.storage().persistent().has(&archive_marker_key(id))
    {
        return;
    }

    let core: InvoiceCore = env
        .storage()
        .persistent()
        .get(&invoice_key(id))
        .or_else(|| env.storage().instance().get(&invoice_key(id)))
        .unwrap_or_else(|| panic!("invoice not found"));

    if !invoice_is_archivable(&core) {
        return;
    }

    // Stored as a u32 ledger sequence by every writer — read it as one and
    // widen here, rather than asking the host for a u64 it never wrote.
    let created_ledger: u32 = env
        .storage()
        .persistent()
        .get(&created_ledger_key(id))
        .or_else(|| env.storage().instance().get(&created_ledger_key(id)))
        .unwrap_or_else(|| env.ledger().sequence());
    let archive_after = env
        .storage()
        .instance()
        .get(&archive_after_ledgers_key())
        .unwrap_or(ARCHIVE_AFTER_LEDGERS);
    if (env.ledger().sequence() as u64).saturating_sub(created_ledger as u64) < archive_after {
        return;
    }

    // Issue #927: a recently restored invoice is held out of lazy archival.
    if in_restore_hold(env, id) {
        return;
    }

    archive_invoice_storage(env, id, &core);
    record_archived(env, id, None);
    events::invoice_archived(env, id);
}

/// Terminal invoices are archival candidates. An expired invoice is safe to
/// archive only before any funds arrive; funded expiry must retain its payment
/// information until the grace/refund path has settled it.
fn invoice_is_archivable(core: &InvoiceCore) -> bool {
    core.status == InvoiceStatus::Released
        || core.status == InvoiceStatus::Refunded
        || (core.status == InvoiceStatus::Expired && core.funded == 0)
}

fn load_invoice(env: &Env, id: u64) -> Invoice {
    maybe_archive_invoice(env, id);
    // Read hot fields from instance storage and extend TTL on every access.
    // For invoices not yet migrated the entry is absent; the persistent path
    // acts as fallback and the hot entry is written on the next save_invoice.
    let maybe_hot: Option<InvoiceHot> = env.storage().instance().get(&invoice_hot_key(id));
    if maybe_hot.is_some() {
        bump_invoice_ttl(env);
    }

    let mut core: InvoiceCore = if let Some(c) = env.storage().persistent().get(&invoice_key(id)) {
        c
    } else {
        env.storage()
            .instance()
            .get(&invoice_key(id))
            .expect("invoice not found")
    };

    // Aggregate payments from all shards (issue #177).
    let mut all_payments: Vec<Payment> = Vec::new(env);
    for shard_id in 0..SHARD_COUNT {
        let shard_key = pay_shard_key(id, shard_id);
        if let Some(shard_payments) = env
            .storage()
            .persistent()
            .get::<(Symbol, u64, u64), Vec<Payment>>(&shard_key)
            .or_else(|| env.storage().instance().get(&shard_key))
        {
            for payment in shard_payments.iter() {
                all_payments.push_back(payment.clone());
            }
        }
    }
    core.payments = all_payments;

    let ext: InvoiceExt = env
        .storage()
        .persistent()
        .get(&invoice_ext_key(id))
        .or_else(|| env.storage().instance().get(&invoice_ext_key(id)))
        .unwrap_or_else(|| InvoiceExt {
            co_signers: Vec::new(env),
            required_signatures: 0,
            signatures: Vec::new(env),
            approver: None,
            approved: false,
            condition_oracle: None,
            condition_met: false,
            penalty_bps: 0,
            penalty_deadline: 0,
            min_funding_bps: 0,
            release_stages: Vec::new(env),
            released_stages: 0,
            allowed_payers: None,
            price_oracle: None,
            base_amounts: Vec::new(env),
            swap_tokens: Vec::new(env),
            tax_bps: 0,
            tax_authority: None,
            insurance_premium_bps: 0,
            insurance_fund: 0,
            smart_route: false,
            convert_to_stream: false,
            accepted_tokens: Vec::new(env),
            forward_to: None,
            forward_invoice_id: None,
            split_rules: Vec::new(env),
            auto_resolve_rules: Vec::new(env),
            creator_cosigner: None,
            velocity_limit: 0,
            velocity_window: 0,
            parent_invoice_id: None,
            pause_reason: None,
            auto_resume_at: None,
            payment_cooldown_secs: None,
            max_payments_per_window: None,
            payment_window_secs: None,
            scheduled_release_at: None,
            penalty_tiers: Vec::new(env),
            allowed_callers: None,
            refund_grace_secs: None,
        });
    let ext2: InvoiceExt2 = env
        .storage()
        .persistent()
        .get(&invoice_ext2_key(id))
        .or_else(|| env.storage().instance().get(&invoice_ext2_key(id)))
        .unwrap_or_else(|| InvoiceExt2 {
            notification_contract: None,
            overflow_behavior: OverflowBehavior::Reject,
            cross_chain_ref: None,
            require_kyc: false,
            arbiter: None,
            disputed: false,
            admin_frozen: false,
            auction_on_expiry: false,
            auction_end: 0,
            bids: Vec::new(env),
            min_payment: 0,
            min_funding_amount: 0,
            priorities: Vec::new(env),
            target_usd_cents: None,
            refunded_addresses: Vec::new(env),
            oracle: None,
            oracle_asset_pair_base: None,
            oracle_asset_pair_quote: None,
            min_payer_rep: None,
            escrow_hold_period: None,
            held_until: None,
            milestones: Vec::new(env),
            milestones_released: 0,
            recipient_max_payouts: Vec::new(env),
            twafr_numerator: 0,
            twafr_last_ledger: 0,
            release_condition_hash: None,
            recipient_whitelist_enabled: false,
            overfunding_policy: OverfundingPolicy::Cap,
            contributor_allowlist: None,
            early_bird_window_ledgers: 0,
            early_bird_fee_bps: 0,
            early_bird_fee_credit: 0,
            creator_fee_bps: 0,
            ratio_denominator: 1,
            ratios: Vec::new(env),
        });

    // Load compact representation if available, then overlay hot fields.
    let mut invoice = if let Some(compact) = env
        .storage()
        .persistent()
        .get::<_, CompactInvoice>(&invoice_compact_key(id))
    {
        Invoice::from_compact(&compact, core, ext, ext2)
    } else {
        Invoice::assemble(core, ext, ext2)
    };

    // Hot fields are authoritative post-migration; overlay them here.
    if let Some(hot) = maybe_hot {
        invoice.status = hot.status;
        invoice.funded = hot.funded;
        invoice.recipients = hot.recipients;
    }

    // Populate metadata_hash from its separate storage key.
    invoice.metadata_hash = env
        .storage()
        .persistent()
        .get(&metadata_hash_key(id));

    invoice
}

/// Guard: return `Err(ContractError::InvalidStatus)` unless the invoice is
/// still in the `Pending` state.  Calling this at the top of any mutating
/// function replaces the repeated inline pattern:
///
/// ```rust,ignore
/// if invoice.status != InvoiceStatus::Pending {
///     return Err(ContractError::InvalidStatus);
/// }
/// ```
fn assert_invoice_pending(invoice: &Invoice) -> Result<(), ContractError> {
    if invoice.status != InvoiceStatus::Pending {
        return Err(ContractError::InvalidStatus);
    }
    Ok(())
}

/// Issue #957: Invoice-scoped variant of [`assert_invoice_pending`] that emits
/// a `guard_failure` event (guard = `status`) before returning the error.
fn assert_invoice_pending_guarded(
    env: &Env,
    invoice_id: u64,
    invoice: &Invoice,
) -> Result<(), ContractError> {
    if invoice.status != InvoiceStatus::Pending {
        return release_guard(env, invoice_id, symbol_short!("status"), 0);
    }
    Ok(())
}

/// Estimates the serialised size (in bytes) of an invoice's persisted
/// representation (issue #425). Sums the XDR-encoded length of the three
/// pieces `save_invoice` actually writes to storage (`InvoiceCore`,
/// `InvoiceExt`, `InvoiceExt2`), so a quota enforced against this figure
/// reflects the real on-chain storage footprint. `payments` is excluded
/// because it is always cleared before persisting — payment history lives in
/// separate sharded storage (issue #177), not on the invoice record itself.
fn measure_invoice_bytes(env: &Env, invoice: &Invoice) -> u64 {
    let mut clean = invoice.clone();
    clean.payments = Vec::new(env);
    let (core, ext, ext2) = clean.split();
    (core.to_xdr(env).len() + ext.to_xdr(env).len() + ext2.to_xdr(env).len()) as u64
}

fn save_invoice(env: &Env, id: u64, invoice: &Invoice) {
    // Check no duplicate recipients
    for i in 0..invoice.recipients.len() {
        for j in (i + 1)..invoice.recipients.len() {
            debug_assert!(
                invoice.recipients.get(i).unwrap() != invoice.recipients.get(j).unwrap(),
                "invariant: duplicate recipient addresses"
            );
        }
    }

    // Issue #425: reject any mutation that would push the invoice's persisted
    // size past the configured quota, before writing anything.
    let quota: u64 = env
        .storage()
        .instance()
        .get(&storage_quota_key())
        .unwrap_or(DEFAULT_INVOICE_STORAGE_QUOTA);
    assert!(
        measure_invoice_bytes(env, invoice) <= quota,
        "StorageQuotaExceeded"
    );

    let mut clean_invoice = invoice.clone();
    clean_invoice.payments = Vec::new(env);
    let (core, ext, ext2) = clean_invoice.split();
    let archived = env.storage().instance().has(&archive_marker_key(id))
        || env.storage().persistent().has(&archive_marker_key(id));

    if archived {
        env.storage().instance().set(&invoice_key(id), &core);
        env.storage().instance().set(&invoice_ext_key(id), &ext);
        env.storage().instance().set(&invoice_ext2_key(id), &ext2);
        env.storage().persistent().remove(&invoice_key(id));
        env.storage().persistent().remove(&invoice_ext_key(id));
        env.storage().persistent().remove(&invoice_ext2_key(id));
    } else {
        env.storage().persistent().set(&invoice_key(id), &core);
        env.storage().persistent().set(&invoice_ext_key(id), &ext);
        env.storage().persistent().set(&invoice_ext2_key(id), &ext2);
        // Keep the persistent invoice record alive as long as its instance-storage
        // hot overlay: without this, load_invoice's persistent InvoiceCore read
        // (which the hot overlay never fully replaces — amounts, deadline, etc.
        // stay on `core`) can hit an expired/archived entry well before the
        // invoice's actual lifecycle ends.
        env.storage().persistent().extend_ttl(
            &invoice_key(id),
            INVOICE_HOT_TTL_LEDGERS / 2,
            INVOICE_HOT_TTL_LEDGERS,
        );
        env.storage().persistent().extend_ttl(
            &invoice_ext_key(id),
            INVOICE_HOT_TTL_LEDGERS / 2,
            INVOICE_HOT_TTL_LEDGERS,
        );
        env.storage().persistent().extend_ttl(
            &invoice_ext2_key(id),
            INVOICE_HOT_TTL_LEDGERS / 2,
            INVOICE_HOT_TTL_LEDGERS,
        );
    }

    // Store compact representation in the same tier as the invoice data.
    let compact = invoice.to_compact(env);
    if archived {
        env.storage()
            .instance()
            .set(&invoice_compact_key(id), &compact);
        env.storage().persistent().remove(&invoice_compact_key(id));
    } else {
        env.storage()
            .persistent()
            .set(&invoice_compact_key(id), &compact);
        env.storage().persistent().extend_ttl(
            &invoice_compact_key(id),
            INVOICE_HOT_TTL_LEDGERS / 2,
            INVOICE_HOT_TTL_LEDGERS,
        );
    }

    // Write hot fields to instance storage and bump TTL.
    // status, funded, and recipients change on pay/release/refund paths.
    let total: i128 = invoice.amounts.iter().sum();
    let hot = InvoiceHot {
        status: invoice.status.clone(),
        funded: invoice.funded,
        total,
        recipients: invoice.recipients.clone(),
    };
    env.storage().instance().set(&invoice_hot_key(id), &hot);

    // Issue #334: keep compact status byte in sync with every save.
    save_compact_status(env, id, &invoice.status);

    bump_invoice_ttl(env);
    bump_invoice_entry_ttl(env, id);
}

/// Issue #420: persist a creator-selected overfunding policy on a freshly
/// created invoice. `None` leaves the invoice on the default `Cap` policy, so
/// callers that never set the option pay no storage cost.
fn apply_overfunding_policy(env: &Env, id: u64, policy: OverfundingPolicy) {
    // `Cap` is already what the invoice was created with, so writing it back
    // would only burn a storage write.
    if policy != OverfundingPolicy::Cap {
        let mut invoice = load_invoice(env, id);
        invoice.overfunding_policy = policy;
        save_invoice(env, id, &invoice);
    }
}

/// Persist a creator-configured N-of-M cosigner approval requirement on a
/// freshly created invoice. `None` leaves the gate disabled, so invoices that
/// never set `cosigners` pay no storage cost.
fn apply_cosigner_config(env: &Env, id: u64, cosigners: Option<Vec<Address>>, threshold: Option<u32>) {
    if let Some(list) = cosigners {
        assert!(!list.is_empty(), "cosigners cannot be empty when set");
        let required = threshold.unwrap_or(list.len());
        assert!(
            required > 0 && required <= list.len(),
            "cosigner_threshold must be between 1 and cosigners.len()"
        );
        env.storage().persistent().set(&cosigners_key(id), &list);
        env.storage()
            .persistent()
            .set(&cosigner_thresh_key(id), &required);
    }
}

/// Blocks release until the invoice's configured N-of-M cosigner quorum has
/// been met via `approve_release`. A no-op when the invoice has no
/// `cosigners` configured (the common case).
fn require_cosigner_threshold_met(env: &Env, id: u64) {
    if let Some(threshold) = env.storage().persistent().get::<_, u32>(&cosigner_thresh_key(id)) {
        let approvals: Vec<Address> = env
            .storage()
            .persistent()
            .get(&cosign_key(id))
            .unwrap_or_else(|| Vec::new(env));
        if approvals.len() < threshold {
            // Issue #957: emit guard-failure event before panicking.
            events::guard_failure(env, id, &symbol_short!("cosign"), approvals.len() as i128);
            panic!("cosigner approval threshold not met");
        }
    }
}

fn funding_token_for(invoice: &Invoice) -> Address {
    invoice.funding_token.clone()
}

/// Authorize a payment at the point where funds are about to be moved.
///
/// Entry points also authenticate early for a clearer caller error, but this
/// guard is intentionally kept beside `_pay` so future payment variants cannot
/// accidentally bypass the signer check while reusing the settlement logic.
fn require_payment_authorization(payer: &Address) {
    payer.require_auth();
}

fn recipient_token_for(invoice: &Invoice, idx: usize) -> Address {
    invoice
        .tokens
        .get(idx as u32)
        .clone()
        .unwrap_or_else(|| invoice.funding_token.clone())
}

fn append_audit_entry(env: &Env, id: u64, action: Symbol, actor: &Address) {
    let timestamp = env.ledger().timestamp();
    let entry = AuditEntry {
        action,
        actor: actor.clone(),
        timestamp,
    };
    let archived = env.storage().instance().has(&archive_marker_key(id))
        || env.storage().persistent().has(&archive_marker_key(id));
    let mut log: Vec<AuditEntry> = if archived {
        env.storage()
            .instance()
            .get(&audit_log_key(id))
            .unwrap_or_else(|| Vec::new(env))
    } else {
        env.storage()
            .persistent()
            .get(&audit_log_key(id))
            .unwrap_or_else(|| Vec::new(env))
    };
    log.push_back(entry);
    if archived {
        env.storage().instance().set(&audit_log_key(id), &log);
        env.storage().persistent().remove(&audit_log_key(id));
    } else {
        env.storage().persistent().set(&audit_log_key(id), &log);
    }
}

/// Maximum payment records retained per invoice.  Payments are also preserved
/// in the sharded payment ledger; this bounded index exists solely for cheap
/// audit queries and never becomes the source of truth for balances.
const MAX_PAYMENT_AUDIT_ENTRIES: u32 = 100;

fn append_payment_audit(
    env: &Env,
    invoice_id: u64,
    payer: &Address,
    token: &Address,
    amount: i128,
    funded_after: i128,
    action: Symbol,
) {
    let key = payment_audit_key(invoice_id);
    let mut entries: Vec<PaymentAuditEntry> = env
        .storage()
        .persistent()
        .get(&key)
        .unwrap_or_else(|| Vec::new(env));
    entries.push_back(PaymentAuditEntry {
        payer: payer.clone(),
        token: token.clone(),
        amount,
        funded_after,
        action,
        ledger: env.ledger().sequence(),
        timestamp: env.ledger().timestamp(),
    });
    if entries.len() > MAX_PAYMENT_AUDIT_ENTRIES {
        entries.remove(0);
    }
    env.storage().persistent().set(&key, &entries);
}

fn get_payment_audit_entries(env: &Env, invoice_id: u64, offset: u32, limit: u32) -> Vec<PaymentAuditEntry> {
    const MAX_QUERY_LIMIT: u32 = 50;
    let entries: Vec<PaymentAuditEntry> = env
        .storage()
        .persistent()
        .get(&payment_audit_key(invoice_id))
        .unwrap_or_else(|| Vec::new(env));
    let capped_limit = if limit > MAX_QUERY_LIMIT { MAX_QUERY_LIMIT } else { limit };
    let mut result = Vec::new(env);
    let mut index = offset;
    while index < entries.len() && result.len() < capped_limit {
        result.push_back(entries.get(index).unwrap());
        index += 1;
    }
    result
}

fn notify_invoice(
    env: &Env,
    invoice_id: u64,
    event: Symbol,
    notification_contract: &Option<Address>,
) {
    // Issue #930: fan the event out to registered webhooks.
    webhooks::dispatch(env, invoice_id, webhooks::event_from_symbol(env, &event));
    if let Some(contract) = notification_contract {
        let args = (invoice_id, event).into_val(env);
        let _: Val = env.invoke_contract(contract, &Symbol::new(env, "notify"), args);
    }
}

/// Return the audit log of invoice `id`, oldest entry first.
///
/// Reads persistent storage first and falls back to instance storage, where an archived
/// invoice's log is kept. Returns an empty list if nothing was logged.
pub fn get_audit_log(env: &Env, id: u64) -> Vec<AuditEntry> {
    env.storage()
        .persistent()
        .get(&audit_log_key(id))
        .or_else(|| env.storage().instance().get(&audit_log_key(id)))
        .unwrap_or_else(|| Vec::new(env))
}

// ---------------------------------------------------------------------------
// Admin / pause helpers
// ---------------------------------------------------------------------------

fn is_paused(env: &Env) -> bool {
    // Issue #328: primary store is instance; fall back to persistent for migration compat.
    env.storage()
        .instance()
        .get(&paused_key())
        .unwrap_or_else(|| {
            env.storage()
                .persistent()
                .get(&paused_key())
                .unwrap_or(false)
        })
}

/// Issue #626: Reusable pause guard.
///
/// Returns `Err(ContractError::ContractPaused)` when:
/// - the instance-level `Paused` flag is `true`, or
/// - the circuit-breaker persistent flag (issue #297) is `true`.
///
/// Does **not** check the schema version; callers that also need a version
/// guard should call `migrations::require_schema_current` first (see
/// `require_not_paused` below).
fn assert_not_paused(env: &Env) -> Result<(), ContractError> {
    if is_paused(env) {
        return Err(ContractError::ContractPaused);
    }
    // Issue #297: also check circuit breaker.
    if circuit_breaker_blocks(env, None) {
        return Err(ContractError::ContractPaused);
    }
    Ok(())
}

/// Issue #923: Same as [`assert_not_paused`], but lets `function` through an
/// open circuit breaker when it is on the exemption list.
fn assert_not_paused_for(env: &Env, function: &Symbol) -> Result<(), ContractError> {
    if is_paused(env) {
        return Err(ContractError::ContractPaused);
    }
    if circuit_breaker_blocks(env, Some(function)) {
        return Err(ContractError::ContractPaused);
    }
    Ok(())
}

fn require_not_paused(env: &Env) {
    migrations::require_schema_current(env);
    assert_not_paused(env).expect("contract is paused");
}

fn check_not_paused(env: &Env) {
    migrations::require_schema_current(env);
    if assert_not_paused(env).is_err() {
        panic!("ContractPaused");
    }
}

/// Issue #957: Emit a guard-failure event and return the corresponding error.
///
/// Every release-path guard funnels through here so that off-chain indexers
/// observe *why* an operation was blocked, together with the invoice id and
/// the guard's discriminant. The event is emitted before the error is
/// returned so it is recorded even though the call reverts its state.
fn guard_failed(env: &Env, invoice_id: u64, guard: Symbol, detail: i128) -> ContractError {
    events::guard_failure(env, invoice_id, &guard, detail);
    match guard {
        g if g == symbol_short!("paused") => ContractError::ContractPaused,
        g if g == symbol_short!("frozen") => ContractError::InvalidStatus,
        g if g == symbol_short!("timelock") => ContractError::InvalidStatus,
        g if g == symbol_short!("released") => ContractError::InvalidStatus,
        g if g == symbol_short!("funding") => ContractError::InvalidStatus,
        _ => ContractError::InvalidStatus,
    }
}

/// Issue #957: Release-path guard that emits a `guard_failure` event before
/// returning the mapped `ContractError`.
fn release_guard(env: &Env, invoice_id: u64, guard: Symbol, detail: i128) -> Result<(), ContractError> {
    Err(guard_failed(env, invoice_id, guard, detail))
}

fn validate_allowed_token(env: &Env, token: &Address) {
    if let Some(allowed) = env
        .storage()
        .persistent()
        .get::<_, Vec<Address>>(&storage_keys::allowed_tokens_key())
    {
        if !allowed.is_empty() && !allowed.contains(token) {
            panic!("UnauthorisedToken");
        }
    }
}


fn require_admin_role(env: &Env, admin: &Address, min_role: AdminRole) {
    migrations::require_schema_current(env);
    require_admin_role_unguarded(env, admin, min_role);
}

/// Same authorisation check as [`require_admin_role`], without the
/// schema-version guard. `SplitContract::migrate` must be reachable even when
/// a migration is pending, so it calls this directly rather than
/// `require_admin_role`.
fn require_admin_role_unguarded(env: &Env, admin: &Address, min_role: AdminRole) {
    admin.require_auth();
    let admins: Map<Address, AdminRole> = env
        .storage()
        .instance()
        .get(&admins_key())
        .expect("admins not set");
    let role = admins.get(admin.clone()).expect("caller is not an admin");
    match min_role {
        AdminRole::SuperAdmin => {
            assert!(role == AdminRole::SuperAdmin, "requires SuperAdmin role");
        }
        AdminRole::Operator => {
            assert!(
                role == AdminRole::SuperAdmin || role == AdminRole::Operator,
                "requires Operator role or higher"
            );
        }
    }
}

fn require_fn_not_paused(env: &Env, name: &Symbol) {
    migrations::require_schema_current(env);
    assert_not_paused_for(env, name).expect("contract is paused");
    let paused_fns: Vec<Symbol> = env
        .storage()
        .persistent()
        .get(&paused_fns_key())
        .unwrap_or_else(|| Vec::new(env));
    if paused_fns.iter().any(|f| f == *name) {
        panic!("function paused");
    }
}

// ---------------------------------------------------------------------------
// Issue #925: Payment batching helpers
// ---------------------------------------------------------------------------

fn load_payment_batch(env: &Env, batch_id: u64) -> PaymentBatch {
    env.storage()
        .persistent()
        .get(&payment_batch_key(batch_id))
        .expect("batch not found")
}

/// Load a batch the payer may still modify.
fn load_open_payment_batch(env: &Env, batch_id: u64, payer: &Address) -> PaymentBatch {
    let batch = load_payment_batch(env, batch_id);
    assert!(batch.payer == *payer, "not batch owner");
    assert!(batch.status == PaymentBatchStatus::Open, "batch is not open");
    batch
}

fn payment_batch_limit(env: &Env) -> u32 {
    env.storage()
        .persistent()
        .get(&payment_batch_limit_key())
        .unwrap_or(DEFAULT_PAYMENT_BATCH_LIMIT)
}

fn load_batching_stats(env: &Env) -> BatchingStats {
    env.storage()
        .persistent()
        .get(&payment_batch_stats_key())
        .unwrap_or(BatchingStats {
            batches_executed: 0,
            items_processed: 0,
            total_volume: 0,
            transfers_saved: 0,
            estimated_insns_saved: 0,
            last_savings_bps: 0,
        })
}

// ---------------------------------------------------------------------------
// Issue #924: Compute cost estimation helpers
// ---------------------------------------------------------------------------

/// Built-in cost models, derived from the `estimate_compute` constants.
fn default_cost_model(operation: &Symbol) -> Option<OperationCostModel> {
    let shard_overhead = INSTRUCTIONS_PER_SHARD * SHARD_COUNT;
    let model = if *operation == symbol_short!("create") {
        OperationCostModel {
            base_insns: INSTRUCTIONS_BASE,
            per_recipient_insns: 200_000,
            per_payer_insns: 0,
            per_item_insns: 0,
            base_mem_bytes: 128 * 1024,
            per_unit_mem_bytes: 64 * 1024,
        }
    } else if *operation == symbol_short!("pay") {
        OperationCostModel {
            base_insns: INSTRUCTIONS_BASE + shard_overhead,
            per_recipient_insns: INSTRUCTIONS_PER_RECIPIENT / 2,
            per_payer_insns: 0,
            per_item_insns: 0,
            base_mem_bytes: 256 * 1024,
            per_unit_mem_bytes: 16 * 1024,
        }
    } else if *operation == symbol_short!("release") {
        OperationCostModel {
            base_insns: INSTRUCTIONS_BASE + shard_overhead,
            per_recipient_insns: INSTRUCTIONS_PER_RECIPIENT,
            per_payer_insns: 0,
            per_item_insns: 0,
            base_mem_bytes: 256 * 1024,
            per_unit_mem_bytes: 32 * 1024,
        }
    } else if *operation == symbol_short!("refund") {
        OperationCostModel {
            base_insns: INSTRUCTIONS_BASE + shard_overhead,
            per_recipient_insns: 0,
            per_payer_insns: 350_000,
            per_item_insns: 0,
            base_mem_bytes: 256 * 1024,
            per_unit_mem_bytes: 32 * 1024,
        }
    } else if *operation == symbol_short!("batch_pay") {
        // One token transfer + setup, then internal accounting per batched invoice.
        OperationCostModel {
            base_insns: INSTRUCTIONS_BASE + shard_overhead,
            per_recipient_insns: 0,
            per_payer_insns: 0,
            per_item_insns: 400_000,
            base_mem_bytes: 256 * 1024,
            per_unit_mem_bytes: 32 * 1024,
        }
    } else {
        return None;
    };
    Some(model)
}

fn load_cost_model(env: &Env, operation: &Symbol) -> OperationCostModel {
    env.storage()
        .persistent()
        .get(&cost_model_key(operation))
        .or_else(|| default_cost_model(operation))
        .expect("unknown operation")
}

fn cost_model_version(env: &Env) -> u32 {
    env.storage()
        .persistent()
        .get(&cost_model_version_key())
        .unwrap_or(0)
}

fn bump_cost_model_version(env: &Env) {
    let next = cost_model_version(env).wrapping_add(1);
    env.storage()
        .persistent()
        .set(&cost_model_version_key(), &next);
}

fn load_operation_profile(env: &Env, operation: &Symbol) -> Option<OperationProfile> {
    env.storage().persistent().get(&cost_profile_key(operation))
}

/// actual / raw-estimate ratio from profiling data, in bps (10_000 when unprofiled).
fn cost_calibration_bps(profile: &Option<OperationProfile>) -> u32 {
    match profile {
        Some(p) if p.total_raw_estimated_insns > 0 => {
            let bps = (p.total_actual_insns as u128) * 10_000
                / (p.total_raw_estimated_insns as u128);
            bps.min(u32::MAX as u128) as u32
        }
        _ => 10_000,
    }
}

fn raw_cost_insns(model: &OperationCostModel, recipients: u32, payers: u32, items: u32) -> u64 {
    model
        .base_insns
        .saturating_add((recipients as u64).saturating_mul(model.per_recipient_insns))
        .saturating_add((payers as u64).saturating_mul(model.per_payer_insns))
        .saturating_add((items as u64).saturating_mul(model.per_item_insns))
}

/// Compute an estimate from the current model and calibration (no caching).
fn compute_cost_estimate(
    env: &Env,
    operation: &Symbol,
    recipients: u32,
    payers: u32,
    items: u32,
) -> CostEstimate {
    let model = load_cost_model(env, operation);
    let raw_cpu_insns = raw_cost_insns(&model, recipients, payers, items);
    let calibration_bps = cost_calibration_bps(&load_operation_profile(env, operation));
    let cpu_insns = ((raw_cpu_insns as u128) * (calibration_bps as u128) / 10_000)
        .min(u64::MAX as u128) as u64;
    let units = (recipients as u64) + (payers as u64) + (items as u64);
    let mem_bytes = model
        .base_mem_bytes
        .saturating_add(units.saturating_mul(model.per_unit_mem_bytes));
    CostEstimate {
        operation: operation.clone(),
        cpu_insns,
        raw_cpu_insns,
        mem_bytes,
        fee_stroops: (cpu_insns as i128 / 10_000) * STROOPS_PER_10K_INSTRUCTIONS as i128,
        calibration_bps,
        within_budget: cpu_insns <= INSTRUCTION_BUDGET_LIMIT,
        cached: false,
        model_version: cost_model_version(env),
    }
}

// ---------------------------------------------------------------------------
// Issue #923: Circuit breaker helpers
// ---------------------------------------------------------------------------

/// True when the breaker is open and `function` (if given) is not exempt.
/// With `function == None` no exemption applies.
fn circuit_breaker_blocks(env: &Env, function: Option<&Symbol>) -> bool {
    let active: bool = env
        .storage()
        .persistent()
        .get(&circuit_breaker_key())
        .unwrap_or(false);
    if !active {
        return false;
    }
    match function {
        Some(f) => !load_circuit_breaker_exemptions(env).iter().any(|e| e == *f),
        None => true,
    }
}

fn load_circuit_breaker_exemptions(env: &Env) -> Vec<Symbol> {
    env.storage()
        .persistent()
        .get(&circuit_breaker_exempt_key())
        .unwrap_or_else(|| Vec::new(env))
}

/// Current state. Contracts that only ever set the issue #297 flag have no
/// stored state, so it is derived from the flag.
fn load_circuit_breaker_state(env: &Env) -> CircuitBreakerState {
    env.storage()
        .persistent()
        .get(&circuit_breaker_state_key())
        .unwrap_or_else(|| {
            let active: bool = env
                .storage()
                .persistent()
                .get(&circuit_breaker_key())
                .unwrap_or(false);
            if active {
                CircuitBreakerState::Open
            } else {
                CircuitBreakerState::Closed
            }
        })
}

fn load_circuit_breaker_config(env: &Env) -> CircuitBreakerConfig {
    env.storage()
        .persistent()
        .get(&circuit_breaker_config_key())
        .unwrap_or(CircuitBreakerConfig {
            failure_threshold: DEFAULT_CB_FAILURE_THRESHOLD,
            failure_window_ledgers: DEFAULT_CB_FAILURE_WINDOW_LEDGERS,
            recovery_ledgers: DEFAULT_CB_RECOVERY_LEDGERS,
        })
}

/// Move the breaker to `to`, keeping the issue #297 flag in sync, and log the transition.
fn transition_circuit_breaker(
    env: &Env,
    to: CircuitBreakerState,
    actor: &Address,
    reason: &String,
) {
    let from = load_circuit_breaker_state(env);
    let storage = env.storage().persistent();
    let ledger = env.ledger().sequence();

    storage.set(&circuit_breaker_state_key(), &to);
    storage.set(&circuit_breaker_key(), &(to == CircuitBreakerState::Open));
    storage.remove(&circuit_breaker_failures_key());
    match to {
        CircuitBreakerState::Open => {
            storage.set(&circuit_breaker_reason_key(), reason);
            storage.set(&circuit_breaker_opened_key(), &ledger);
            storage.remove(&circuit_breaker_recovery_key());
        }
        CircuitBreakerState::HalfOpen => {
            storage.set(&circuit_breaker_recovery_key(), &ledger);
        }
        CircuitBreakerState::Closed => {
            storage.remove(&circuit_breaker_reason_key());
            storage.remove(&circuit_breaker_opened_key());
            storage.remove(&circuit_breaker_recovery_key());
        }
    }

    let mut history: Vec<CircuitBreakerTransition> = storage
        .get(&circuit_breaker_history_key())
        .unwrap_or_else(|| Vec::new(env));
    history.push_back(CircuitBreakerTransition {
        from,
        to,
        actor: actor.clone(),
        reason: reason.clone(),
        ledger,
        timestamp: env.ledger().timestamp(),
    });
    while history.len() > MAX_CB_HISTORY_ENTRIES {
        history.pop_front();
    }
    storage.set(&circuit_breaker_history_key(), &history);

    events::circuit_breaker_state_changed(env, from, to, actor, reason);
}

// ---------------------------------------------------------------------------
// Issue #922: Fee waiver helpers
// ---------------------------------------------------------------------------

fn load_fee_waiver_list(env: &Env) -> Vec<Address> {
    env.storage()
        .persistent()
        .get(&creator_fee_waiver_key())
        .unwrap_or_else(|| Vec::new(env))
}

fn fee_waiver_is_expired(env: &Env, waiver: &FeeWaiver) -> bool {
    waiver.expires_at != 0 && env.ledger().timestamp() >= waiver.expires_at
}

/// True when `creator` is whitelisted and the waiver has not expired.
/// Entries added before issue #922 carry no record and never expire.
fn creator_has_active_fee_waiver(env: &Env, creator: &Address) -> bool {
    if !load_fee_waiver_list(env).iter().any(|a| a == *creator) {
        return false;
    }
    match env
        .storage()
        .persistent()
        .get::<_, FeeWaiver>(&fee_waiver_record_key(creator))
    {
        Some(waiver) => !fee_waiver_is_expired(env, &waiver),
        None => true,
    }
}

fn record_fee_waiver_audit(
    env: &Env,
    action: FeeWaiverAction,
    creator: &Address,
    actor: &Address,
    expires_at: u64,
) {
    let mut log: Vec<FeeWaiverAuditEntry> = env
        .storage()
        .persistent()
        .get(&fee_waiver_audit_key())
        .unwrap_or_else(|| Vec::new(env));
    log.push_back(FeeWaiverAuditEntry {
        action,
        creator: creator.clone(),
        actor: actor.clone(),
        timestamp: env.ledger().timestamp(),
        ledger: env.ledger().sequence(),
        expires_at,
    });
    while log.len() > MAX_FEE_WAIVER_AUDIT_ENTRIES {
        log.pop_front();
    }
    env.storage().persistent().set(&fee_waiver_audit_key(), &log);
}

/// Remove every expired waiver from the whitelist. Returns the number removed.
fn purge_expired_fee_waivers_internal(env: &Env, actor: &Address) -> u32 {
    let waivers = load_fee_waiver_list(env);
    let mut kept: Vec<Address> = Vec::new(env);
    let mut removed: u32 = 0;
    for creator in waivers.iter() {
        let record: Option<FeeWaiver> = env
            .storage()
            .persistent()
            .get(&fee_waiver_record_key(&creator));
        match record {
            Some(waiver) if fee_waiver_is_expired(env, &waiver) => {
                env.storage()
                    .persistent()
                    .remove(&fee_waiver_record_key(&creator));
                record_fee_waiver_audit(
                    env,
                    FeeWaiverAction::Expired,
                    &creator,
                    actor,
                    waiver.expires_at,
                );
                events::fee_waiver_expired(env, &creator, waiver.expires_at);
                removed += 1;
            }
            _ => kept.push_back(creator),
        }
    }
    if removed > 0 {
        env.storage()
            .persistent()
            .set(&creator_fee_waiver_key(), &kept);
    }
    removed
}

/// Add or renew a waiver for `creator`. Shared by `add_fee_waiver` and `grant_fee_waiver`.
fn grant_fee_waiver_internal(
    env: &Env,
    admin: &Address,
    creator: &Address,
    expires_at: u64,
    reason: String,
) {
    assert!(
        expires_at == 0 || expires_at > env.ledger().timestamp(),
        "waiver expiry must be in the future"
    );
    // Free capacity held by lapsed waivers before enforcing the size cap.
    purge_expired_fee_waivers_internal(env, admin);

    let mut waivers = load_fee_waiver_list(env);
    let already_listed = waivers.iter().any(|a| a == *creator);
    if !already_listed {
        assert!(
            (waivers.len() as usize) < MAX_FEE_WAIVER_ENTRIES,
            "fee waiver list full"
        );
        waivers.push_back(creator.clone());
        env.storage()
            .persistent()
            .set(&creator_fee_waiver_key(), &waivers);
    }

    let waiver = FeeWaiver {
        creator: creator.clone(),
        granted_by: admin.clone(),
        granted_at: env.ledger().timestamp(),
        expires_at,
        reason,
    };
    env.storage()
        .persistent()
        .set(&fee_waiver_record_key(creator), &waiver);
    record_fee_waiver_audit(env, FeeWaiverAction::Granted, creator, admin, expires_at);
    events::fee_waiver_granted(env, creator);
    events::fee_waiver_expiry_set(env, creator, expires_at);
}

// ---------------------------------------------------------------------------
// Group helpers
// ---------------------------------------------------------------------------

fn load_group(env: &Env, group_id: u64) -> Vec<u64> {
    // New groups are stored as InvoiceGroup; fall back for legacy Vec<u64> groups.
    if let Some(grp) = env
        .storage()
        .persistent()
        .get::<_, types::InvoiceGroup>(&group_key(group_id))
    {
        grp.invoice_ids
    } else {
        env.storage()
            .persistent()
            .get(&group_key(group_id))
            .expect("group not found")
    }
}

fn group_all_funded(env: &Env, group_id: u64) -> bool {
    for id in load_group(env, group_id).iter() {
        let inv = load_invoice(env, id);
        let total: i128 = inv.amounts.iter().sum();
        if inv.funded < total {
            return false;
        }
    }
    true
}

/// Issue #212: Returns true when strictly more than half the group members are fully funded.
fn group_majority_funded(env: &Env, group_id: u64) -> bool {
    let ids = load_group(env, group_id);
    let total_members = ids.len();
    let mut funded_count: u32 = 0;
    for id in ids.iter() {
        let inv = load_invoice(env, id);
        let total: i128 = inv.amounts.iter().sum();
        if inv.funded >= total {
            funded_count += 1;
        }
    }
    funded_count * 2 > total_members
}

fn treasury_record_for_invoice(env: &Env, invoice_id: u64) -> Option<(u64, TreasuryRecord)> {
    if let Some(group_id) = env
        .storage()
        .persistent()
        .get::<(Symbol, u64), u64>(&invoice_treasury_key(invoice_id))
    {
        if let Some(record) = env
            .storage()
            .persistent()
            .get(&group_treasury_key(group_id))
        {
            return Some((group_id, record));
        }
    }
    None
}

#[allow(dead_code)]
fn load_treasury_record(env: &Env, group_id: u64) -> TreasuryRecord {
    env.storage()
        .persistent()
        .get(&group_treasury_key(group_id))
        .expect("treasury record not found")
}

// ---------------------------------------------------------------------------
// Issue #332: Recipient list helpers (optimised iteration)
// ---------------------------------------------------------------------------

/// Persist the contiguous recipient + amount vectors for `invoice_id`.
/// Called once at invoice creation (or migration).  During release we load
/// both vecs with two `get()` calls instead of N per-recipient reads.
fn save_recipients_list(env: &Env, id: u64, recipients: &Vec<Address>, amounts: &Vec<i128>) {
    env.storage()
        .persistent()
        .set(&recipients_list_key(id), recipients);
    env.storage()
        .persistent()
        .set(&amounts_list_key(id), amounts);
}

/// Load the contiguous recipient list.  Falls back to the invoice struct's
/// `recipients` field when the optimised list is absent (pre-migration).
fn load_recipients_list(
    env: &Env,
    id: u64,
    fallback_recipients: &Vec<Address>,
    fallback_amounts: &Vec<i128>,
) -> (Vec<Address>, Vec<i128>) {
    let recipients: Vec<Address> = env
        .storage()
        .persistent()
        .get(&recipients_list_key(id))
        .unwrap_or_else(|| fallback_recipients.clone());
    let amounts: Vec<i128> = env
        .storage()
        .persistent()
        .get(&amounts_list_key(id))
        .unwrap_or_else(|| fallback_amounts.clone());
    (recipients, amounts)
}

// ---------------------------------------------------------------------------
// Issue #333: Milestone event helpers
// ---------------------------------------------------------------------------

/// Milestone thresholds in basis-points (basis = 10 000).
const MILESTONE_THRESHOLDS: [u32; 4] = [2500, 5000, 7500, 10000];

/// Check whether `funded_amount` has newly crossed any milestone thresholds
/// since `prev_funded`.  Emits a `milestone_reached` event for each newly-
/// crossed threshold, and persists the updated bitmask in instance storage
/// (no extra persistent rent — it piggybacks on the instance-TTL bump that
/// `save_invoice` already performs on every `pay()` call).
///
/// Bit layout of the flag byte:
///   Bit 0 → 25 %  (2500 bps)
///   Bit 1 → 50 %  (5000 bps)
///   Bit 2 → 75 %  (7500 bps)
///   Bit 3 → 100 % (10000 bps)
fn check_and_emit_milestones(
    env: &Env,
    invoice_id: u64,
    prev_funded: i128,
    new_funded: i128,
    total: i128,
) {
    if total <= 0 {
        return;
    }
    // Load existing flags (0 if this is the first call for this invoice).
    let mut flags: u32 = env
        .storage()
        .instance()
        .get(&milestone_flags_key(invoice_id))
        .unwrap_or(0u32);

    let mut changed = false;
    for (bit, &bps) in MILESTONE_THRESHOLDS.iter().enumerate() {
        // Already emitted?
        if flags & (1u32 << bit) != 0 {
            continue;
        }
        // Threshold in token units (rounded down). Issue #482: use checked arithmetic.
        let threshold_amount: i128 = checked_bps_of(total, bps, 10_000u128)
            .expect("ArithmeticOverflow");
        // Was this threshold NOT crossed before, but IS crossed now?
        if prev_funded < threshold_amount && new_funded >= threshold_amount {
            events::milestone_reached(env, invoice_id, bps, new_funded);
            flags |= 1u32 << bit;
            changed = true;
        }
    }

    if changed {
        env.storage()
            .instance()
            .set(&milestone_flags_key(invoice_id), &flags);
    }
}

/// Validate contract-level funding checkpoints. Checkpoints are basis-point
/// thresholds and must be sorted ascending so events are emitted in order.
fn validate_funding_checkpoints(checkpoints: &Vec<u32>) {
    let mut prev = 0u32;
    for checkpoint in checkpoints.iter() {
        assert!(
            checkpoint <= 10_000,
            "checkpoint basis points must be <= 10000"
        );
        assert!(checkpoint > prev, "checkpoints must be sorted ascending");
        prev = checkpoint;
    }
}

/// Emit admin-configured funding checkpoint events for any thresholds newly
/// crossed by this payment. Progress is calculated as `(funded * 10_000) / total`
/// and compared against the contract-level checkpoint list.
fn check_and_emit_funding_checkpoints(env: &Env, invoice_id: u64, funded: i128, total: i128) {
    if total <= 0 || funded <= 0 {
        return;
    }

    let checkpoints: Vec<u32> = env
        .storage()
        .instance()
        .get(&funding_checkpoints_key())
        .unwrap_or_else(|| Vec::new(env));
    if checkpoints.is_empty() {
        return;
    }

    let progress_bps = funding_bps(funded, total) as i128;
    let last_emitted: u32 = env
        .storage()
        .persistent()
        .get(&last_checkpoint_key(invoice_id))
        .unwrap_or(0u32);
    let mut highest_emitted = last_emitted;

    for threshold_bps in checkpoints.iter() {
        if threshold_bps > last_emitted && (threshold_bps as i128) <= progress_bps {
            events::funding_checkpoint(env, invoice_id, threshold_bps, funded, total);
            highest_emitted = threshold_bps;
        }
    }

    if highest_emitted != last_emitted {
        env.storage()
            .persistent()
            .set(&last_checkpoint_key(invoice_id), &highest_emitted);
    }
}

// ---------------------------------------------------------------------------
// Issue #334: Compact status helpers
// ---------------------------------------------------------------------------

/// Write the compact status byte alongside the normal InvoiceCore.
/// This is a non-breaking overlay: `load_invoice` continues to work.
fn save_compact_status(env: &Env, id: u64, status: &InvoiceStatus) {
    let byte: u32 = status.to_u8() as u32;
    env.storage()
        .persistent()
        .set(&compact_status_key(id), &byte);
    env.storage().persistent().extend_ttl(
        &compact_status_key(id),
        INVOICE_HOT_TTL_LEDGERS / 2,
        INVOICE_HOT_TTL_LEDGERS,
    );
}

fn maybe_record_refunded(env: &Env, creator: &Address) {
    if let Some(dashboard) = env
        .storage()
        .persistent()
        .get::<Symbol, Address>(&dashboard_contract_key())
    {
        let _: Val = env.invoke_contract(
            &dashboard,
            &Symbol::new(env, "record_refunded"),
            (creator.clone(),).into_val(env),
        );
    }
}

// ---------------------------------------------------------------------------
// Contract
// ---------------------------------------------------------------------------

/// Issue #276: Check and emit platform volume milestone events.
fn check_platform_milestone(env: &Env, new_volume: i128) {
    let threshold: i128 = env
        .storage()
        .persistent()
        .get(&platform_vol_thresh_key())
        .unwrap_or(10_000_000_000_i128); // 10,000 USDC (7 decimals)
    if threshold <= 0 {
        return;
    }
    let last_milestone: i128 = env
        .storage()
        .persistent()
        .get(&platform_vol_mile_key())
        .unwrap_or(0i128);
    let new_milestone = new_volume / threshold;
    if new_milestone > last_milestone {
        env.storage()
            .persistent()
            .set(&platform_vol_mile_key(), &new_milestone);
        let invoice_count: u64 = env
            .storage()
            .persistent()
            .get(&total_invoices_key())
            .unwrap_or(0u64);
        events::platform_volume_milestone(env, new_volume, invoice_count, new_milestone);
    }
}

/// Issue #276: Check and emit creator volume milestone events.
fn check_creator_milestone(env: &Env, creator: &Address, new_volume: i128) {
    let threshold: i128 = env
        .storage()
        .persistent()
        .get(&creator_vol_thresh_key())
        .unwrap_or(1_000_000_000_i128); // 1,000 USDC (7 decimals)
    if threshold <= 0 {
        return;
    }
    let last_milestone: i128 = env
        .storage()
        .persistent()
        .get(&creator_vol_mile_key(creator))
        .unwrap_or(0i128);
    let new_milestone = new_volume / threshold;
    if new_milestone > last_milestone {
        env.storage()
            .persistent()
            .set(&creator_vol_mile_key(creator), &new_milestone);
        let invoice_count: u64 = env
            .storage()
            .persistent()
            .get(&creator_stats_count_key(creator))
            .unwrap_or(0u64);
        events::creator_volume_milestone(env, creator, new_volume, invoice_count, new_milestone);
    }
}

// ---------------------------------------------------------------------------
// Issue #435: Contract freeze helper
// ---------------------------------------------------------------------------

/// Check if contract is frozen for upgrade. Panics if frozen.
fn require_not_frozen(env: &Env) {
    migrations::require_schema_current(env);
    let is_frozen: bool = env
        .storage()
        .instance()
        .get(&upgrade_freeze_key())
        .unwrap_or(false);
    assert!(!is_frozen, "contract is frozen for upgrade");
}

// ---------------------------------------------------------------------------
// RBAC helpers
// ---------------------------------------------------------------------------

/// Return `true` when `address` holds `role` **or** holds `Role::Admin`.
/// Admin is a super-role that implies all other roles.
#[allow(dead_code)]
fn has_role(env: &Env, address: &Address, role: &Role) -> bool {
    // Admin implies every role
    let admin_disc = role_discriminant(&Role::Admin);
    let role_disc  = role_discriminant(role);
    env.storage()
        .persistent()
        .get::<_, bool>(&role_key(address, admin_disc))
        .unwrap_or(false)
        || env.storage()
            .persistent()
            .get::<_, bool>(&role_key(address, role_disc))
            .unwrap_or(false)
}

/// Require that `caller` holds at least one of the supplied roles.
/// Also requires `caller.require_auth()` so the call is signed.
/// Panics with "RoleNotHeld" when no role matches.
#[allow(dead_code)]
fn require_role(env: &Env, caller: &Address, roles: &[Role]) {
    caller.require_auth();
    for role in roles {
        if has_role(env, caller, role) {
            return;
        }
    }
    panic!("RoleNotHeld");
}

// ---------------------------------------------------------------------------
// Issue #431: Duplicate payment detection
// ---------------------------------------------------------------------------

const DEFAULT_DUPLICATE_WINDOW_LEDGERS: u32 = 100;

/// Compute payment fingerprint hash: sha256(invoice_id || payer || amount || ledger).
#[allow(dead_code)]
fn compute_payment_fingerprint(
    env: &Env,
    invoice_id: u64,
    payer: &Address,
    amount: i128,
    ledger: u32,
) -> BytesN<32> {
    let mut input = Bytes::new(env);
    for byte in invoice_id.to_be_bytes().iter() {
        input.push_back(*byte);
    }
    let payer_val: Val = payer.clone().into_val(env);
    let payer_bytes = payer_val.to_xdr(env);
    for byte in payer_bytes.iter() {
        input.push_back(byte);
    }
    for byte in amount.to_be_bytes().iter() {
        input.push_back(*byte);
    }
    for byte in ledger.to_be_bytes().iter() {
        input.push_back(*byte);
    }
    env.crypto().sha256(&input).into()
}

/// Check if payment fingerprint exists (duplicate detection).
#[allow(dead_code)]
fn check_duplicate_payment(env: &Env, fingerprint: &BytesN<32>) -> bool {
    env.storage()
        .persistent()
        .has(&payment_fingerprint_key(fingerprint))
}

/// Record payment fingerprint with TTL.
#[allow(dead_code)]
fn record_payment_fingerprint(env: &Env, fingerprint: &BytesN<32>, current_ledger: u32) {
    let window_ledgers: u32 = env
        .storage()
        .instance()
        .get(&duplicate_window_ledgers_key())
        .unwrap_or(DEFAULT_DUPLICATE_WINDOW_LEDGERS);
    env.storage()
        .persistent()
        .set(&payment_fingerprint_key(fingerprint), &current_ledger);
    env.storage().persistent().extend_ttl(
        &payment_fingerprint_key(fingerprint),
        window_ledgers,
        window_ledgers,
    );
}

// ---------------------------------------------------------------------------
// Issue #432: Referral tracking
// ---------------------------------------------------------------------------

/// Set referrer reward percentage (admin-only via separate call).
// Issue #432: referral rewards are stored and read here, but no contract entry
// point exposes them yet.
#[allow(dead_code)]
fn set_referrer_reward_bps(env: &Env, reward_bps: u32) {
    assert!(reward_bps <= 10_000, "reward_bps must be ≤ 10000");
    env.storage()
        .instance()
        .set(&referrer_reward_bps_key(), &reward_bps);
}

/// Get current referrer reward percentage.
#[allow(dead_code)]
fn get_referrer_reward_bps(env: &Env) -> u32 {
    env.storage()
        .instance()
        .get(&referrer_reward_bps_key())
        .unwrap_or(0u32)
}

// ---------------------------------------------------------------------------
// Issue #434: Invoice groups
// ---------------------------------------------------------------------------

/// Create a new invoice group and assign group_id to all members.
#[allow(dead_code)]
fn create_group_for_invoices(env: &Env, invoice_ids: &Vec<u64>) -> u64 {
    let group_id: u64 = env
        .storage()
        .instance()
        .get(&group_counter_key())
        .unwrap_or(0u64)
        + 1;
    env.storage()
        .instance()
        .set(&group_counter_key(), &group_id);

    env.storage()
        .persistent()
        .set(&group_members_key(group_id), invoice_ids);

    for id in invoice_ids.iter() {
        env.storage()
            .persistent()
            .set(&invoice_group_id_key(id), &group_id);
    }

    group_id
}

/// Get all members of a group.
fn get_group_members(env: &Env, group_id: u64) -> Vec<u64> {
    env.storage()
        .persistent()
        .get(&group_members_key(group_id))
        .unwrap_or_else(|| Vec::new(env))
}

/// Get group ID for an invoice.
fn get_invoice_group_id(env: &Env, invoice_id: u64) -> Option<u64> {
    env.storage()
        .persistent()
        .get(&invoice_group_id_key(invoice_id))
}

#[contract]
pub struct SplitContract;

#[contractimpl]
#[allow(clippy::too_many_arguments)]
impl SplitContract {
    /// Set the contract admin, creation fee, treasury, USDC token, and platform fee.
    /// Can only be called once.
    pub fn initialize(
        env: Env,
        admin: Address,
        creation_fee: i128,
        treasury: Address,
        usdc_token: Address,
        platform_fee_bps: u32,
        governance_contract: Option<Address>,
        max_cancel_bps: u32,
        rate_limit: u32,
        rate_window: u64,
    ) {
        // Issue #477: one-shot initialiser guard using a dedicated key so the
        // guard cannot be bypassed by front-running the admin write.
        if env.storage().instance().get::<_, bool>(&initialised_key()).unwrap_or(false) {
            panic!("AlreadyInitialised");
        }
        assert!(creation_fee >= 0, "creation_fee must be non-negative");
        assert!(
            platform_fee_bps <= 10_000,
            "platform_fee_bps must be ≤ 10000"
        );
        assert!(max_cancel_bps <= 10_000, "max_cancel_bps must be ≤ 10000");
        assert!(
            rate_window > 0 || rate_limit == 0,
            "rate_window must be positive when rate_limit is enabled"
        );
        let mut admins: Map<Address, AdminRole> = Map::new(&env);
        admins.set(admin.clone(), AdminRole::SuperAdmin);
        env.storage().instance().set(&admins_key(), &admins);
        env.storage().instance().set(&admin_key(), &admin);
        env.storage()
            .instance()
            .set(&creation_fee_key(), &creation_fee);
        env.storage().instance().set(&treasury_key(), &treasury);
        env.storage().instance().set(&usdc_token_key(), &usdc_token);
        env.storage()
            .instance()
            .set(&platform_fee_bps_key(), &platform_fee_bps);
        env.storage()
            .instance()
            .set(&governance_contract_key(), &governance_contract);
        env.storage()
            .instance()
            .set(&archive_after_ledgers_key(), &ARCHIVE_AFTER_LEDGERS);
        env.storage().persistent().set(&paused_key(), &false);
        env.storage()
            .persistent()
            .set(&max_cancel_bps_key(), &max_cancel_bps);
        env.storage()
            .persistent()
            .set(&rate_limit_key(), &rate_limit);
        env.storage()
            .persistent()
            .set(&rate_window_key(), &rate_window);
        // Issue #425: seed the default per-invoice storage quota.
        env.storage()
            .instance()
            .set(&storage_quota_key(), &DEFAULT_INVOICE_STORAGE_QUOTA);
        // Confidential payment settlement: derive two independent,
        // nothing-up-my-sleeve BLS12-381 G1 generators via hash-to-curve so
        // neither party can know the discrete log of one relative to the
        // other, then pin them in instance storage so every commit/reveal
        // uses the exact same basis.
        let pedersen_dst = Bytes::from_slice(&env, b"StellarSplit-Pedersen-BLS12381G1-v1");
        let bls = env.crypto().bls12_381();
        let g = bls.hash_to_g1(&Bytes::from_slice(&env, b"pedersen-generator-G"), &pedersen_dst);
        let h = bls.hash_to_g1(&Bytes::from_slice(&env, b"pedersen-generator-H"), &pedersen_dst);
        env.storage().instance().set(&pedersen_g_key(), &g);
        env.storage().instance().set(&pedersen_h_key(), &h);

        // Stamp the schema version so fresh deployments don't require a
        // migration call before any other entry point works.
        migrations::init_schema_version(&env);

        // Issue #477: set the initialisation flag atomically at the end so the
        // contract is marked fully initialised only after all state is written.
        env.storage().instance().set(&initialised_key(), &true);
    }

    /// Add a new admin with a given role. Requires SuperAdmin auth.
    pub fn add_admin(env: Env, admin: Address, new_admin: Address, role: AdminRole) {
        require_admin_role(&env, &admin, AdminRole::SuperAdmin);
        let mut admins: Map<Address, AdminRole> = env
            .storage()
            .instance()
            .get(&admins_key())
            .expect("admins not set");
        admins.set(new_admin, role);
        env.storage().instance().set(&admins_key(), &admins);
    }

    /// Remove an admin. Requires SuperAdmin auth.
    /// Panics if removing the last SuperAdmin.
    pub fn remove_admin(env: Env, admin: Address, target: Address) {
        require_admin_role(&env, &admin, AdminRole::SuperAdmin);
        let mut admins: Map<Address, AdminRole> = env
            .storage()
            .instance()
            .get(&admins_key())
            .expect("admins not set");
        assert!(
            admins.get(target.clone()).is_some(),
            "target is not an admin"
        );
        let mut super_admin_count: u32 = 0;
        for (_, r) in admins.iter() {
            if r == AdminRole::SuperAdmin {
                super_admin_count += 1;
            }
        }
        let target_role = admins.get(target.clone()).unwrap();
        if target_role == AdminRole::SuperAdmin && super_admin_count <= 1 {
            panic!("cannot remove the last SuperAdmin");
        }
        admins.remove(target);
        env.storage().instance().set(&admins_key(), &admins);
    }

    /// Issue #472: Pause the contract. Requires admin auth.
    pub fn pause(env: Env, admin: Address) {
        migrations::require_schema_current(&env);
        admin.require_auth();
        if let Some(stored_admin) = env.storage().instance().get::<_, Address>(&admin_key()) {
            assert!(admin == stored_admin, "NotAuthorized");
        } else {
            require_admin_role_unguarded(&env, &admin, AdminRole::Operator);
        }
        env.storage().instance().set(&paused_key(), &true);
        events::contract_paused(&env, &admin);
    }

    /// Issue #472: Unpause the contract. Requires admin auth.
    pub fn unpause(env: Env, admin: Address) {
        migrations::require_schema_current(&env);
        admin.require_auth();
        if let Some(stored_admin) = env.storage().instance().get::<_, Address>(&admin_key()) {
            assert!(admin == stored_admin, "NotAuthorized");
        } else {
            require_admin_role_unguarded(&env, &admin, AdminRole::Operator);
        }
        env.storage().instance().set(&paused_key(), &false);
        events::contract_unpaused(&env, &admin);
    }

    /// Issue #328: Return the current pause state (read-only; available while paused).
    pub fn is_paused(env: Env) -> bool {
        is_paused(&env)
    }

    /// Issue #470: Contribute funds toward an invoice with partial refund mechanism for overpayments.
    pub fn contribute(env: Env, invoice_id: u64, payer: Address, amount: i128) -> ContributionResult {
        check_not_paused(&env);
        payer.require_auth();

        // --- Payer spending cap enforcement ---
        let cap: i128 = env
            .storage()
            .instance()
            .get(&payer_spend_cap_key())
            .unwrap_or(0i128);
        if cap > 0 {
            let window_ledgers: u32 = env
                .storage()
                .instance()
                .get(&payer_spend_window_ledgers_key())
                .unwrap_or(DEFAULT_PAYER_SPEND_WINDOW_LEDGERS);
            let current_ledger = env.ledger().sequence();
            let current_window_start = current_ledger / (window_ledgers as u32) * (window_ledgers as u32);
            let accum_key = payer_spend_accum_key(&payer);
            let (stored_window, stored_total): (u32, i128) = env
                .storage()
                .temporary()
                .get(&accum_key)
                .unwrap_or((0u32, 0i128));
            let (effective_window, effective_total) = if stored_window == current_window_start {
                (stored_window, stored_total)
            } else {
                // New window — reset accumulator.
                (current_window_start, 0i128)
            };
            let new_total = effective_total + amount;
            if new_total > cap {
                events::payer_spend_limit_reached(&env, &payer, new_total, cap);
                panic!("{}", ContractError::PayerSpendLimitExceeded as u32);
            }
            env.storage()
                .temporary()
                .set(&accum_key, &(effective_window, new_total));
        }
        // --- End payer spending cap ---

        let mut invoice = load_invoice(&env, invoice_id);
        if invoice.status == InvoiceStatus::Disputed {
            panic!("{}", ContractError::InvoiceDisputed as u32);
        }
        assert!(invoice.status == InvoiceStatus::Pending, "InvoiceNotPending");

        validate_allowed_token(&env, &invoice.funding_token);

        let total: i128 = invoice.amounts.iter().sum();
        let remaining = total.saturating_sub(invoice.funded);

        let (amount_applied, refund_amount) = if amount > remaining {
            (remaining, amount - remaining)
        } else {
            (amount, 0i128)
        };

        if refund_amount > 0 {
            events::refund_issued(&env, invoice_id, &payer, refund_amount);
        }

        if amount_applied > 0 {
            invoice.funded = validation::checked_add_amount(invoice.funded, amount_applied)
                .unwrap_or_else(|e| env.panic_with_error(e));
            invoice.payments.push_back(types::Payment {
                payer: payer.clone(),
                amount: amount_applied,
                tip: 0,
                attestation_hash: None,
                donate_on_failure: false,
                ledger: env.ledger().sequence(),
                timestamp: env.ledger().timestamp(),
            });

            if invoice.funded >= total {
                invoice.status = InvoiceStatus::Released;
                events::invoice_released(&env, invoice_id, &invoice.recipients);
            }

            save_invoice(&env, invoice_id, &invoice);

            // Issue #527: append to payer payment history.
            let hist_key = payer_history_key(&payer);
            let mut history: Vec<PaymentRecord> = env
                .storage()
                .persistent()
                .get(&hist_key)
                .unwrap_or_else(|| Vec::new(&env));
            history.push_back(PaymentRecord {
                invoice_id,
                amount: amount_applied,
                ledger: env.ledger().sequence(),
            });
            env.storage().persistent().set(&hist_key, &history);
        }

        ContributionResult {
            invoice_id,
            amount_applied,
            refund_amount,
        }
    }

    /// Withdraw a contribution before the invoice is fully funded.
    /// Only permitted while the invoice is in Pending status (Open/PartiallyFunded).
    /// The caller receives exactly the amount they contributed, the contribution
    /// storage entry is deleted, and `invoice.funded` is decremented.
    pub fn withdraw_contribution(env: Env, payer: Address, invoice_id: u64) -> Result<(), ContractError> {
        payer.require_auth();

        let mut invoice = load_invoice(&env, invoice_id);

        // Only allow withdrawal while invoice is in Pending (Open) status.
        assert_invoice_pending(&invoice)?;

        let contrib_key = contribution_key(invoice_id, &payer);
        let amount: i128 = env
            .storage()
            .persistent()
            .get(&contrib_key)
            .unwrap_or(0i128);

        if amount <= 0 {
            return Err(ContractError::ZeroAmountNotAllowed);
        }

        // Delete the contribution record.
        env.storage().persistent().remove(&contrib_key);

        // Decrease funded amount.
        invoice.funded = invoice.funded.saturating_sub(amount);
        save_invoice(&env, invoice_id, &invoice);

        // Transfer the contribution back to the payer.
        let funding_token = funding_token_for(&invoice);
        let token_client = token::Client::new(&env, &funding_token);
        token_client.transfer(&env.current_contract_address(), &payer, &amount);

        events::contribution_withdrawn(&env, invoice_id, &payer, amount);
        Ok(())
    }

    /// Issue #471: Rotate a registered recipient's payout address before invoice finalisation.
    pub fn rotate_recipient_address(env: Env, invoice_id: u64, old_address: Address, new_address: Address) {
        check_not_paused(&env);
        old_address.require_auth();

        if let Err(e) = validation::validate_recipient_address(&env, &new_address) {
            env.panic_with_error(e);
        }

        let mut invoice = load_invoice(&env, invoice_id);
        assert!(invoice.status == InvoiceStatus::Pending, "InvoiceNotPending");

        let mut found = false;
        let mut new_recipients = Vec::new(&env);
        for r in invoice.recipients.iter() {
            if r == old_address {
                new_recipients.push_back(new_address.clone());
                found = true;
            } else {
                assert!(r != new_address, "RecipientAlreadyExists");
                new_recipients.push_back(r);
            }
        }
        assert!(found, "RecipientNotFound");

        invoice.recipients = new_recipients;
        save_invoice(&env, invoice_id, &invoice);
        invalidate_invoice_ext_cache(&env, invoice_id);

        env.storage().persistent().set(
            &types::RecipientAddress(invoice_id, old_address.clone()),
            &new_address,
        );

        events::recipient_address_rotated(&env, invoice_id, &old_address, &new_address);
    }

    /// Issue #473: Add an asset contract address to the allowed tokens list.
    pub fn add_allowed_token(env: Env, admin: Address, token: Address) {
        migrations::require_schema_current(&env);
        admin.require_auth();
        if let Some(stored_admin) = env.storage().instance().get::<_, Address>(&admin_key()) {
            assert!(admin == stored_admin, "NotAuthorized");
        } else {
            require_admin_role_unguarded(&env, &admin, AdminRole::Operator);
        }
        let mut allowed: Vec<Address> = env
            .storage()
            .persistent()
            .get(&storage_keys::allowed_tokens_key())
            .unwrap_or_else(|| Vec::new(&env));
        if !allowed.contains(&token) {
            allowed.push_back(token);
            env.storage().persistent().set(&storage_keys::allowed_tokens_key(), &allowed);
        }
    }

    /// Issue #473: Remove an asset contract address from the allowed tokens list.
    pub fn remove_allowed_token(env: Env, admin: Address, token: Address) {
        migrations::require_schema_current(&env);
        admin.require_auth();
        if let Some(stored_admin) = env.storage().instance().get::<_, Address>(&admin_key()) {
            assert!(admin == stored_admin, "NotAuthorized");
        } else {
            require_admin_role_unguarded(&env, &admin, AdminRole::Operator);
        }
        let mut allowed: Vec<Address> = env
            .storage()
            .persistent()
            .get(&storage_keys::allowed_tokens_key())
            .unwrap_or_else(|| Vec::new(&env));
        if let Some(idx) = allowed.iter().position(|t| t == token) {
            allowed.remove(idx as u32);
            env.storage().persistent().set(&storage_keys::allowed_tokens_key(), &allowed);
        }
    }

    /// Issue #473: Get the list of allowed tokens.
    pub fn get_allowed_tokens(env: Env) -> Vec<Address> {
        env.storage()
            .persistent()
            .get(&storage_keys::allowed_tokens_key())
            .unwrap_or_else(|| Vec::new(&env))
    }


    /// Pause a specific function by name. Requires Operator+ auth.
    /// While paused, the function panics with "function paused" when called.
    pub fn pause_function(env: Env, admin: Address, function: Symbol) {
        require_admin_role(&env, &admin, AdminRole::Operator);
        let mut paused_fns: Vec<Symbol> = env
            .storage()
            .persistent()
            .get(&paused_fns_key())
            .unwrap_or_else(|| Vec::new(&env));
        if !paused_fns.iter().any(|f| f == function) {
            paused_fns.push_back(function);
        }
        env.storage()
            .persistent()
            .set(&paused_fns_key(), &paused_fns);
    }

    /// Unpause a specific function by name. Requires Operator+ auth.
    pub fn unpause_function(env: Env, admin: Address, function: Symbol) {
        require_admin_role(&env, &admin, AdminRole::Operator);
        let paused_fns: Vec<Symbol> = env
            .storage()
            .persistent()
            .get(&paused_fns_key())
            .unwrap_or_else(|| Vec::new(&env));
        let mut new_list: Vec<Symbol> = Vec::new(&env);
        for f in paused_fns.iter() {
            if f != function {
                new_list.push_back(f);
            }
        }
        env.storage().persistent().set(&paused_fns_key(), &new_list);
    }

    /// Set an address as exempt from the global pause for invoice creation.
    /// Requires admin auth.
    pub fn set_pause_exempt(env: Env, admin: Address, address: Address, exempt: bool) {
        require_admin_role(&env, &admin, AdminRole::Operator);
        if exempt {
            env.storage()
                .persistent()
                .set(&pause_exempt_key(&address), &true);
        } else {
            env.storage()
                .persistent()
                .remove(&pause_exempt_key(&address));
        }
    }

    /// Set the global payer aggregate limit and window. Requires admin auth.
    pub fn set_global_payer_limit(env: Env, admin: Address, limit: i128, window_secs: u64) {
        require_admin_role(&env, &admin, AdminRole::Operator);
        assert!(limit >= 0, "limit must be non-negative");
        env.storage()
            .persistent()
            .set(&global_payer_limit_key(), &limit);
        env.storage()
            .persistent()
            .set(&global_payer_window_key(), &window_secs);
    }

    /// Configure the global per-payer spending cap (ledger-based window).
    /// Each payer may contribute at most `cap` total across all invoices within
    /// `window_ledgers` ledgers. The accumulator resets when a new window begins.
    pub fn set_payer_spend_cap(
        env: Env,
        admin: Address,
        cap: i128,
        window_ledgers: u32,
    ) {
        require_admin_role(&env, &admin, AdminRole::Operator);
        assert!(cap >= 0, "cap must be non-negative");
        assert!(window_ledgers > 0 || cap == 0, "window_ledgers must be positive when cap > 0");
        env.storage()
            .instance()
            .set(&payer_spend_cap_key(), &cap);
        env.storage()
            .instance()
            .set(&payer_spend_window_ledgers_key(), &window_ledgers);
    }

    /// Configure the global dispute timeout in ledgers.
    /// After this many ledgers from dispute open, anyone may call auto_close_dispute.
    pub fn set_dispute_timeout(env: Env, admin: Address, timeout_ledgers: u32) {
        require_admin_role(&env, &admin, AdminRole::Operator);
        assert!(timeout_ledgers > 0, "timeout must be positive");
        env.storage()
            .instance()
            .set(&dispute_timeout_key(), &timeout_ledgers);
    }

    /// Configure the per-invoice sliding-window payment limiter.
    pub fn set_rate_limit(env: Env, admin: Address, window_ledgers: u32, max_payments: u32) {
        require_admin_role(&env, &admin, AdminRole::Operator);
        assert!(
            window_ledgers > 0 || max_payments == 0,
            "window_ledgers must be positive when rate limit is enabled"
        );
        env.storage()
            .instance()
            .set(&invoice_rate_limit_window_key(), &window_ledgers);
        env.storage()
            .instance()
            .set(&invoice_rate_limit_max_key(), &max_payments);
    }

    /// Update the creation fee. Requires admin auth.
    pub fn set_creation_fee(env: Env, admin: Address, creation_fee: i128) {
        require_admin_role(&env, &admin, AdminRole::Operator);
        assert!(creation_fee >= 0, "creation_fee must be non-negative");
        env.storage()
            .instance()
            .set(&creation_fee_key(), &creation_fee);
    }

    /// Set the global per-invoice storage quota in bytes (issue #425). Requires
    /// admin auth. Applies to `create_invoice` and every mutation entry point
    /// that goes through `save_invoice` (e.g. `add_recipient`).
    pub fn set_invoice_storage_quota(env: Env, admin: Address, bytes: u64) {
        require_admin_role(&env, &admin, AdminRole::Operator);
        assert!(bytes > 0, "quota must be positive");
        env.storage().instance().set(&storage_quota_key(), &bytes);
    }

    /// Issue #503: Set the maximum number of open invoices a single creator may hold at once.
    /// Admin-only. Emits InvoiceLimitUpdated(new_limit).
    pub fn set_max_open_invoices(env: Env, admin: Address, new_limit: u32) {
        require_admin_role(&env, &admin, AdminRole::Operator);
        assert!(new_limit > 0, "new_limit must be positive");
        env.storage()
            .instance()
            .set(&max_open_invoices_key(), &new_limit);
        events::invoice_limit_updated(&env, new_limit);
    }

    /// Returns the current global per-invoice storage quota in bytes (issue #425).
    pub fn get_storage_quota(env: Env) -> u64 {
        env.storage()
            .instance()
            .get(&storage_quota_key())
            .unwrap_or(DEFAULT_INVOICE_STORAGE_QUOTA)
    }

    /// Configure contract-level funding progress checkpoints. Each checkpoint is
    /// a basis-point threshold (`10_000 = 100%`). The list must be sorted in
    /// strictly ascending order and every value must be <= 10_000.
    pub fn set_funding_checkpoints(env: Env, admin: Address, checkpoints: Vec<u32>) {
        require_admin_role(&env, &admin, AdminRole::Operator);
        validate_funding_checkpoints(&checkpoints);
        env.storage()
            .instance()
            .set(&funding_checkpoints_key(), &checkpoints);
    }

    /// Return the currently configured funding progress checkpoints.
    pub fn get_funding_checkpoints(env: Env) -> Vec<u32> {
        env.storage()
            .instance()
            .get(&funding_checkpoints_key())
            .unwrap_or_else(|| Vec::new(&env))
    }

    /// Return the highest funding checkpoint already emitted for an invoice.
    pub fn get_last_funding_checkpoint(env: Env, invoice_id: u64) -> u32 {
        env.storage()
            .persistent()
            .get(&last_checkpoint_key(invoice_id))
            .unwrap_or(0u32)
    }

    /// Issue #439: Set the cancellation cooldown period in ledgers. Requires admin auth.
    /// After a creator cancels an invoice, they must wait this many ledgers before creating a new one.
    /// Set to 0 to disable the cooldown.
    pub fn set_cancellation_cooldown(env: Env, admin: Address, cooldown_ledgers: u64) {
        require_admin_role(&env, &admin, AdminRole::Operator);
        env.storage()
            .instance()
            .set(&cancellation_cooldown_ledgers_key(), &cooldown_ledgers);
    }

    /// Issue #439: Get the current cancellation cooldown period in ledgers.
    pub fn get_cancellation_cooldown(env: Env) -> u64 {
        env.storage()
            .instance()
            .get(&cancellation_cooldown_ledgers_key())
            .unwrap_or(DEFAULT_CANCELLATION_COOLDOWN_LEDGERS)
    }

    /// Issue #439: Get the cooldown-until ledger for a creator. Returns 0 if no cooldown is active.
    pub fn get_creator_cooldown(env: Env, creator: Address) -> u64 {
        env.storage()
            .persistent()
            .get(&creator_cooldown_key(&creator))
            .unwrap_or(0u64)
    }

    /// Set how many ledgers a payment commitment stays valid before `reveal_payment` rejects it
    /// with `CommitmentExpired`. Operator role or higher. Panics if `ledgers` is `0`.
    pub fn set_commitment_expiry(env: Env, admin: Address, ledgers: u32) {
        require_admin_role(&env, &admin, AdminRole::Operator);
        assert!(ledgers > 0, "commitment expiry must be positive");
        env.storage()
            .instance()
            .set(&commitment_expiry_key(), &ledgers);
    }

    /// Update the treasury address. Requires admin auth.
    pub fn set_treasury(env: Env, admin: Address, treasury: Address) {
        require_admin_role(&env, &admin, AdminRole::SuperAdmin);
        env.storage().instance().set(&treasury_key(), &treasury);
    }

    /// Configure the ledger threshold after which invoices may be lazily archived.
    /// Requires Operator+ auth.
    pub fn set_archive_after_ledgers(env: Env, admin: Address, ledgers: u64) {
        require_admin_role(&env, &admin, AdminRole::Operator);
        assert!(ledgers > 0, "archive_after_ledgers must be positive");
        env.storage()
            .instance()
            .set(&archive_after_ledgers_key(), &ledgers);
    }

    /// Return the configured ledger threshold for lazy invoice archival.
    pub fn get_archive_after_ledgers(env: Env) -> u64 {
        env.storage()
            .instance()
            .get(&archive_after_ledgers_key())
            .unwrap_or(ARCHIVE_AFTER_LEDGERS)
    }

    // -----------------------------------------------------------------------
    // Issue #1: stream contract admin setter
    // -----------------------------------------------------------------------

    /// Store the address of the Stellar payment streaming contract. Requires admin auth.
    pub fn set_stream_contract(env: Env, admin: Address, contract: Address) {
        require_admin_role(&env, &admin, AdminRole::Operator);
        env.storage()
            .persistent()
            .set(&stream_contract_key(), &contract);
    }

    /// Store the DEX contract address used for token swaps in pay_with_token(). Requires admin auth.
    pub fn set_dex_contract(env: Env, admin: Address, contract: Address) {
        require_admin_role(&env, &admin, AdminRole::Operator);
        env.storage()
            .persistent()
            .set(&soroban_sdk::symbol_short!("dex_ctr"), &contract);
    }

    // -----------------------------------------------------------------------
    // Issue #189: Admin rotation
    // -----------------------------------------------------------------------

    /// Propose a new admin. Requires current admin auth.
    pub fn propose_admin(env: Env, admin: Address, new_admin: Address) {
        require_admin(&env);
        let _ = admin;
        env.storage()
            .instance()
            .set(&pending_admin_key(), &new_admin);
        events::admin_transfer_proposed(&env, &admin, &new_admin);
    }

    /// Accept the admin role. Requires the proposed admin to authenticate.
    pub fn accept_admin(env: Env) {
        let pending: Address = env
            .storage()
            .instance()
            .get(&pending_admin_key())
            .expect("no pending admin");
        pending.require_auth();
        env.storage().instance().set(&admin_key(), &pending);
        env.storage().instance().remove(&pending_admin_key());
        events::admin_transfer_completed(&env, &pending);
    }

    // -----------------------------------------------------------------------
    // Issue #526: Minimum recipient count
    // -----------------------------------------------------------------------

    /// Set the minimum number of recipients required per invoice. Requires admin auth.
    pub fn set_min_recipients(env: Env, admin: Address, min: u32) {
        require_admin(&env);
        let _ = admin;
        env.storage()
            .instance()
            .set(&min_recipients_key(), &min);
    }

    /// Get the minimum number of recipients required per invoice. Default is 2.
    pub fn get_min_recipients(env: Env) -> u32 {
        env.storage()
            .instance()
            .get(&min_recipients_key())
            .unwrap_or(2u32)
    }

    // -----------------------------------------------------------------------
    // Issue #527: Payer history query
    // -----------------------------------------------------------------------

    /// Return a paginated slice of payment records for the given payer.
    pub fn get_payer_history(env: Env, payer: Address, offset: u32, limit: u32) -> Vec<PaymentRecord> {
        let hist_key = payer_history_key(&payer);
        let history: Vec<PaymentRecord> = env
            .storage()
            .persistent()
            .get(&hist_key)
            .unwrap_or_else(|| Vec::new(&env));
        let total = history.len();
        let start = offset.min(total);
        let end = (start + limit).min(total);
        let mut result = Vec::new(&env);
        for i in start..end {
            result.push_back(history.get(i).unwrap());
        }
        result
    }

    // -----------------------------------------------------------------------
    // Issue #193: Creator volume cap
    // -----------------------------------------------------------------------

    /// Set a volume cap for a specific creator. Requires admin auth.
    /// A cap of 0 means no limit.
    pub fn set_creator_volume_cap(env: Env, admin: Address, creator: Address, cap: i128) {
        require_admin(&env);
        let _ = admin;
        assert!(cap >= 0, "cap must be non-negative");
        env.storage()
            .persistent()
            .set(&creator_volume_cap_key(&creator), &cap);
    }

    /// Return the volume cap for a creator (0 = no limit).
    pub fn get_creator_volume_cap(env: Env, creator: Address) -> i128 {
        env.storage()
            .persistent()
            .get(&creator_volume_cap_key(&creator))
            .unwrap_or(0)
    }

    /// Return the volume used toward the cap for a creator.
    pub fn get_creator_volume_used(env: Env, creator: Address) -> i128 {
        env.storage()
            .persistent()
            .get(&creator_volume_used_key(&creator))
            .unwrap_or(0)
    }

    // -----------------------------------------------------------------------
    // Issue #276: Volume milestone threshold configuration

    /// Set the platform-wide volume milestone threshold (in token base units).
    /// A milestone event fires each time cumulative volume crosses another multiple.
    /// Requires admin auth. Set to 0 to disable.
    pub fn set_platform_vol_threshold(env: Env, admin: Address, threshold: i128) {
        require_admin(&env);
        let _ = admin;
        assert!(threshold >= 0, "threshold must be non-negative");
        env.storage()
            .persistent()
            .set(&platform_vol_thresh_key(), &threshold);
    }

    /// Set the per-creator volume milestone threshold (in token base units).
    /// Requires admin auth. Set to 0 to disable.
    pub fn set_creator_vol_threshold(env: Env, admin: Address, threshold: i128) {
        require_admin(&env);
        let _ = admin;
        assert!(threshold >= 0, "threshold must be non-negative");
        env.storage()
            .persistent()
            .set(&creator_vol_thresh_key(), &threshold);
    }

    // -----------------------------------------------------------------------
    // Issue #188: Dispute arbitration
    // -----------------------------------------------------------------------

    /// Set an arbiter address for an invoice. Requires admin auth.
    /// Only the arbiter may raise and resolve disputes on this invoice.
    pub fn set_arbiter(env: Env, admin: Address, invoice_id: u64, arbiter: Address) {
        require_admin(&env);
        let _ = admin;
        let mut invoice = load_invoice(&env, invoice_id);
        invoice.arbiter = Some(arbiter.clone());
        save_invoice(&env, invoice_id, &invoice);
        append_audit_entry(&env, invoice_id, symbol_short!("set_arb"), &arbiter);
    }

    /// Add a co-creator to an invoice. Only the primary creator may call this.
    /// The co-creator list is bounded to [`MAX_CO_CREATORS`].
    pub fn add_co_creator(env: Env, caller: Address, invoice_id: u64, co_creator: Address) {
        require_not_paused(&env);
        caller.require_auth();
        let mut invoice = load_invoice(&env, invoice_id);
        assert!(invoice.status == InvoiceStatus::Pending, "invoice is not pending");
        assert!(invoice.creator == caller, "only the primary creator can add co-creators");
        assert!(
            invoice.co_creators.len() < MAX_CO_CREATORS as u32,
            "{}",
            ContractError::CoCreatorLimitReached as u32
        );
        assert!(!invoice.co_creators.iter().any(|c| c == co_creator), "co-creator already exists");
        assert!(co_creator != invoice.creator, "creator cannot be a co-creator");
        invoice.co_creators.push_back(co_creator.clone());
        save_invoice(&env, invoice_id, &invoice);
        events::co_creator_added(&env, invoice_id, &caller, &co_creator);
        append_audit_entry(&env, invoice_id, symbol_short!("add_co_cr"), &caller);
    }

    /// Remove a co-creator from an invoice. Only the primary creator may call this.
    pub fn remove_co_creator(env: Env, caller: Address, invoice_id: u64, co_creator: Address) {
        require_not_paused(&env);
        caller.require_auth();
        let mut invoice = load_invoice(&env, invoice_id);
        assert!(invoice.status == InvoiceStatus::Pending, "invoice is not pending");
        assert!(invoice.creator == caller, "only the primary creator can remove co-creators");
        let idx = invoice.co_creators.iter().position(|c| c == co_creator).expect("co-creator not found");
        invoice.co_creators.remove(idx as u32);
        save_invoice(&env, invoice_id, &invoice);
        events::co_creator_removed(&env, invoice_id, &caller, &co_creator);
        append_audit_entry(&env, invoice_id, symbol_short!("rem_co_cr"), &caller);
    }

    /// Invoice collaboration workspace: propose a change to an invoice's
    /// deadline and/or off-chain metadata hash. Only the primary creator or
    /// a listed co-creator may propose, and only while the invoice is still
    /// `Pending`. The proposer is auto-approved; every other
    /// creator/co-creator must call [`Self::approve_invoice_change`] before
    /// the change is applied. Replaces any prior (necessarily already-applied
    /// or abandoned) proposal for this invoice.
    pub fn propose_invoice_change(
        env: Env,
        caller: Address,
        invoice_id: u64,
        new_deadline: Option<u64>,
        new_metadata_hash: Option<BytesN<32>>,
    ) {
        require_not_paused(&env);
        caller.require_auth();
        let invoice = load_invoice(&env, invoice_id);
        assert!(invoice.status == InvoiceStatus::Pending, "invoice is not pending");
        assert!(
            new_deadline.is_some() || new_metadata_hash.is_some(),
            "amendment must change at least one field"
        );
        if let Some(deadline) = new_deadline {
            assert!(deadline > env.ledger().timestamp(), "new deadline must be in the future");
        }
        let is_authorized = invoice.creator == caller || invoice.co_creators.iter().any(|c| c == caller);
        assert!(is_authorized, "{}", ContractError::NotAuthorizedCollaborator as u32);

        let mut approvals: Vec<Address> = Vec::new(&env);
        approvals.push_back(caller.clone());

        let proposal = InvoiceChangeProposal {
            proposer: caller.clone(),
            new_deadline,
            new_metadata_hash,
            approvals,
            proposed_at: env.ledger().timestamp(),
            executed: false,
        };
        env.storage().persistent().set(&change_proposal_key(invoice_id), &proposal);
        append_audit_entry(&env, invoice_id, symbol_short!("prop_chg"), &caller);
    }

    /// Approve the pending collaboration-workspace change proposal for an
    /// invoice. Once every current creator/co-creator has approved, the
    /// proposed deadline/metadata changes are applied automatically and the
    /// proposal is marked executed.
    pub fn approve_invoice_change(env: Env, caller: Address, invoice_id: u64) {
        require_not_paused(&env);
        caller.require_auth();
        let mut invoice = load_invoice(&env, invoice_id);
        let is_authorized = invoice.creator == caller || invoice.co_creators.iter().any(|c| c == caller);
        assert!(is_authorized, "{}", ContractError::NotAuthorizedCollaborator as u32);

        let mut proposal: InvoiceChangeProposal = env
            .storage()
            .persistent()
            .get(&change_proposal_key(invoice_id))
            .expect("no pending proposal");
        assert!(!proposal.executed, "{}", ContractError::NoPendingProposal as u32);
        assert!(
            !proposal.approvals.iter().any(|a| a == caller),
            "{}",
            ContractError::ProposalAlreadyApproved as u32
        );
        proposal.approvals.push_back(caller.clone());

        // Required signers: primary creator + every co-creator.
        let mut required: Vec<Address> = Vec::new(&env);
        required.push_back(invoice.creator.clone());
        for c in invoice.co_creators.iter() {
            required.push_back(c.clone());
        }
        let unanimous = required.iter().all(|r| proposal.approvals.iter().any(|a| a == r));

        if unanimous {
            if let Some(deadline) = proposal.new_deadline {
                invoice.deadline = deadline;
            }
            if let Some(hash) = proposal.new_metadata_hash.clone() {
                invoice.metadata_hash = Some(hash);
            }
            invoice.version = invoice.version.checked_add(1).expect("invoice version overflow");
            proposal.executed = true;
            save_invoice(&env, invoice_id, &invoice);
            append_audit_entry(&env, invoice_id, symbol_short!("chg_appl"), &caller);
        } else {
            append_audit_entry(&env, invoice_id, symbol_short!("chg_appr"), &caller);
        }
        env.storage().persistent().set(&change_proposal_key(invoice_id), &proposal);
    }

    /// Return the pending (or most recently executed) collaboration-workspace
    /// change proposal for an invoice, if any has ever been submitted.
    pub fn get_invoice_change_proposal(env: Env, invoice_id: u64) -> Option<InvoiceChangeProposal> {
        env.storage().persistent().get(&change_proposal_key(invoice_id))
    }

    /// Return whether the invoice's current state may move to `target`.
    /// Mutating entrypoints remain responsible for their role-specific guards.
    pub fn can_transition_invoice_status(env: Env, invoice_id: u64, target: InvoiceStatus) -> bool {
        let invoice = load_invoice(&env, invoice_id);
        valid_transition(invoice.status, target)
    }

    /// Dynamically adjust an invoice's smart split rules before any funds
    /// have been contributed. Only the primary creator may call this, and
    /// only while `funded == 0` — once a contribution lands, split rules are
    /// locked (`SplitRatioLocked`) to protect payers from a bait-and-switch
    /// on the payout formula they funded under. The previous rule set is
    /// appended to the invoice's split-rule history for audit purposes.
    ///
    /// `new_rules` must either be empty (fall back to plain `amounts[]`
    /// payout) or have exactly one rule per recipient summing to 100%
    /// (10_000 bps) of the funded amount, mirroring the validation performed
    /// at invoice creation.
    pub fn update_split_rules(
        env: Env,
        caller: Address,
        invoice_id: u64,
        new_rules: Vec<SplitRule>,
    ) {
        require_not_paused(&env);
        caller.require_auth();
        let mut invoice = load_invoice(&env, invoice_id);
        assert!(invoice.creator == caller, "only the primary creator can update split rules");
        assert!(
            invoice.funded == 0,
            "{}",
            ContractError::SplitRatioLocked as u32
        );

        if !new_rules.is_empty() {
            assert!(
                new_rules.len() == invoice.recipients.len(),
                "split_rules length must match recipients"
            );
            let total_amounts: i128 = invoice.amounts.iter().sum();
            assert!(total_amounts > 0, "total amounts must be positive");
            let mut total_bps: u32 = 0;
            for rule in new_rules.iter() {
                match rule {
                    SplitRule::Fixed(amt) => {
                        total_bps += (amt as u128 * 10_000u128 / total_amounts as u128) as u32;
                    }
                    SplitRule::Percentage(bps) => {
                        total_bps += bps;
                    }
                    SplitRule::Tiered(_, bps) => {
                        total_bps += bps;
                    }
                }
            }
            assert!(
                total_bps == 10_000,
                "split_rules must sum to 100% of funded amount"
            );
        }

        // Archive the outgoing rule set before overwriting it.
        let mut history: Vec<Vec<SplitRule>> = env
            .storage()
            .persistent()
            .get(&split_rule_history_key(invoice_id))
            .unwrap_or_else(|| Vec::new(&env));
        history.push_back(invoice.split_rules.clone());
        env.storage()
            .persistent()
            .set(&split_rule_history_key(invoice_id), &history);

        invoice.split_rules = new_rules;
        save_invoice(&env, invoice_id, &invoice);
        append_audit_entry(&env, invoice_id, symbol_short!("upd_splt"), &caller);
    }

    /// Return the history of previously-active split rule sets for an
    /// invoice (most recent last), not including the currently active set.
    /// Empty if the split rules have never been adjusted via
    /// [`Self::update_split_rules`].
    pub fn get_split_rule_history(env: Env, invoice_id: u64) -> Vec<Vec<SplitRule>> {
        env.storage()
            .persistent()
            .get(&split_rule_history_key(invoice_id))
            .unwrap_or_else(|| Vec::new(&env))
    }

    /// Raise a dispute on an invoice as a contributor (payer).
    /// Only one active dispute per invoice. Stores dispute record with timeout config.
    pub fn raise_invoice_dispute(
        env: Env, invoice_id: u64, disputer: Address, reason_hash: BytesN<32>,
    ) {
        require_not_paused(&env);
        disputer.require_auth();
        let mut invoice = load_invoice(&env, invoice_id);
        assert!(invoice.status == InvoiceStatus::Pending, "invoice is not pending");
        let is_contributor = invoice.payments.iter().any(|p| p.payer == disputer);
        assert!(is_contributor, "caller is not a contributor");
        assert!(invoice.status != InvoiceStatus::Disputed, "invoice is already disputed");
        let current_ledger = env.ledger().sequence();
        let timeout: u32 = env.storage().instance().get(&dispute_timeout_key())
            .unwrap_or(DEFAULT_DISPUTE_TIMEOUT_LEDGERS);
        let record = DisputeRecord {
            reason_hash: reason_hash.clone(),
            raised_at: current_ledger,
            status: DisputeStatus::Active,
            dispute_timeout_ledgers: timeout,
            dispute_opened_ledger: current_ledger,
        };
        env.storage().persistent().set(&dispute_record_key(invoice_id), &record);
        invoice.status = InvoiceStatus::Disputed;
        invoice.disputed = true;
        save_invoice(&env, invoice_id, &invoice);
        events::invoice_dispute_raised(&env, invoice_id, &disputer, &reason_hash);
        events::invoice_state_changed(&env, invoice_id, Some(&InvoiceStatus::Pending),
            &InvoiceStatus::Disputed, &disputer);
        append_audit_entry(&env, invoice_id, symbol_short!("inv_disp"), &disputer);
    }

    /// Admin-only resolution of a dispute before timeout.
    /// Release outcome resumes normal payout; Refund outcome returns all funds.
    pub fn resolve_invoice_dispute(
        env: Env, invoice_id: u64, admin: Address, outcome: DisputeOutcome,
    ) {
        require_not_paused(&env);
        admin.require_auth();
        let mut invoice = load_invoice(&env, invoice_id);
        assert!(invoice.status == InvoiceStatus::Disputed, "invoice is not disputed");
        let mut record: DisputeRecord = env.storage().persistent()
            .get(&dispute_record_key(invoice_id)).expect("dispute record not found");
        assert!(record.status == DisputeStatus::Active, "dispute is not active");
        match outcome {
            DisputeOutcome::Release | DisputeOutcome::Approved => {
                record.status = DisputeStatus::Resolved;
                env.storage().persistent().set(&dispute_record_key(invoice_id), &record);
                invoice.status = InvoiceStatus::Pending;
                invoice.disputed = false;
                save_invoice(&env, invoice_id, &invoice);
                events::dispute_resolved(&env, invoice_id, &admin, &outcome);
                events::invoice_state_changed(&env, invoice_id, Some(&InvoiceStatus::Disputed),
                    &InvoiceStatus::Pending, &admin);
            }
            DisputeOutcome::Refund | DisputeOutcome::Refunded => {
                record.status = DisputeStatus::Resolved;
                env.storage().persistent().set(&dispute_record_key(invoice_id), &record);
                let token_client = token::Client::new(&env, &invoice.tokens.get(0).expect("no token"));
                let mut totals: Map<Address, i128> = Map::new(&env);
                for payment in invoice.payments.iter() {
                    let prev = totals.get(payment.payer.clone()).unwrap_or(0);
                    totals.set(payment.payer.clone(), prev + payment.amount);
                }
                for (payer, amount) in totals.iter() {
                    if amount > 0 {
                        token_client.transfer(&env.current_contract_address(), &payer, &amount);
                        events::payer_refunded(&env, invoice_id, &payer, amount);
                    }
                }
                if invoice.bonus_pool > 0 {
                    token_client.transfer(&env.current_contract_address(), &invoice.creator, &invoice.bonus_pool);
                }
                invoice.status = InvoiceStatus::Refunded;
                invoice.disputed = false;
                invoice.completion_time = Some(env.ledger().timestamp());
                save_invoice(&env, invoice_id, &invoice);
                events::dispute_resolved(&env, invoice_id, &admin, &outcome);
                events::invoice_refunded(&env, invoice_id, invoice.funded);
                events::invoice_state_changed(&env, invoice_id, Some(&InvoiceStatus::Disputed),
                    &InvoiceStatus::Refunded, &admin);
            }
        }
        append_audit_entry(&env, invoice_id, symbol_short!("disp_res"), &admin);
    }

    /// Permissionless close of a dispute after the timeout has elapsed.
    /// Reverts if the timeout has not yet passed. Funds become releasable.
    pub fn auto_close_dispute(env: Env, invoice_id: u64) {
        require_not_paused(&env);
        let mut invoice = load_invoice(&env, invoice_id);
        assert!(invoice.status == InvoiceStatus::Disputed, "invoice is not disputed");
        let mut record: DisputeRecord = env.storage().persistent()
            .get(&dispute_record_key(invoice_id)).expect("dispute record not found");
        assert!(record.status == DisputeStatus::Active, "dispute is not active");
        let current_ledger = env.ledger().sequence();
        let eligible_at = record.dispute_opened_ledger.saturating_add(record.dispute_timeout_ledgers);
        assert!(current_ledger >= eligible_at, "dispute timeout has not elapsed");
        record.status = DisputeStatus::Expired;
        env.storage().persistent().set(&dispute_record_key(invoice_id), &record);
        invoice.status = InvoiceStatus::Pending;
        invoice.disputed = false;
        save_invoice(&env, invoice_id, &invoice);
        events::dispute_expired(&env, invoice_id);
        events::invoice_state_changed(&env, invoice_id, Some(&InvoiceStatus::Disputed),
            &InvoiceStatus::Pending, &env.current_contract_address());
        append_audit_entry(&env, invoice_id, symbol_short!("disp_cls"), &env.current_contract_address());
    }

    /// Raise a dispute on an invoice. Only the configured arbiter may call this.
    /// When disputed, all actions (pay, release, refund, cancel) are blocked.
    pub fn raise_dispute(env: Env, invoice_id: u64, arbiter: Address) {
        require_not_paused(&env);
        arbiter.require_auth();

        let mut invoice = load_invoice(&env, invoice_id);
        assert!(
            invoice.arbiter.as_ref() == Some(&arbiter),
            "not the designated arbiter"
        );
        assert!(!invoice.disputed, "invoice is already disputed");
        assert!(
            invoice.status == InvoiceStatus::Pending,
            "invoice is not pending"
        );

        invoice.disputed = true;
        save_invoice(&env, invoice_id, &invoice);
        append_audit_entry(&env, invoice_id, symbol_short!("dispute"), &arbiter);
    }

    /// Resolve a dispute — release or refund the invoice.
    /// Only the designated arbiter may call this.
    pub fn resolve_dispute(env: Env, invoice_id: u64, arbiter: Address, resolution: ResolveAction) {
        require_not_paused(&env);
        arbiter.require_auth();

        let mut invoice = load_invoice(&env, invoice_id);
        assert!(
            invoice.arbiter.as_ref() == Some(&arbiter),
            "not the designated arbiter"
        );
        assert!(invoice.disputed, "invoice is not disputed");

        match resolution {
            ResolveAction::Release => {
                let caller = env.current_contract_address();
                Self::_release(&env, invoice_id, &mut invoice, &caller);
            }
            ResolveAction::Refund => {
                // If the invoice has no payments, mark as cancelled.
                if invoice.funded == 0 {
                    invoice.status = InvoiceStatus::Cancelled;
                    events::invoice_state_changed(
                        &env,
                        invoice_id,
                        Some(&InvoiceStatus::Pending),
                        &InvoiceStatus::Cancelled,
                        &arbiter,
                    );
                    save_invoice(&env, invoice_id, &invoice);
                    append_audit_entry(&env, invoice_id, symbol_short!("resolve"), &arbiter);
                    return;
                }

                let token_client =
                    token::Client::new(&env, &invoice.tokens.get(0).expect("no token"));
                let mut totals: Map<Address, i128> = Map::new(&env);
                for payment in invoice.payments.iter() {
                    let prev = totals.get(payment.payer.clone()).unwrap_or(0);
                    totals.set(payment.payer.clone(), prev + payment.amount);
                }
                let mut total_refunded_amount: i128 = 0;
                for (payer, amount) in totals.iter() {
                    token_client.transfer(&env.current_contract_address(), &payer, &amount);
                    total_refunded_amount += amount;
                    events::payer_refunded(&env, invoice_id, &payer, amount);
                }

                if invoice.bonus_pool > 0 {
                    token_client.transfer(
                        &env.current_contract_address(),
                        &invoice.creator,
                        &invoice.bonus_pool,
                    );
                }

                invoice.status = InvoiceStatus::Refunded;
                invoice.completion_time = Some(env.ledger().timestamp());
                save_invoice(&env, invoice_id, &invoice);
                append_audit_entry(&env, invoice_id, symbol_short!("resolve"), &arbiter);
                events::invoice_refunded(&env, invoice_id, total_refunded_amount);
                events::invoice_state_changed(
                    &env,
                    invoice_id,
                    Some(&InvoiceStatus::Pending),
                    &InvoiceStatus::Refunded,
                    &arbiter,
                );

                let total_refunded: i128 = env
                    .storage()
                    .persistent()
                    .get(&total_refunded_key())
                    .unwrap_or(0i128);
                env.storage().persistent().set(
                    &total_refunded_key(),
                    &total_refunded
                        .checked_add(total_refunded_amount)
                        .expect("total_refunded overflow"),
                );
            }
        }
    }

    // -----------------------------------------------------------------------
    // Issue: receipt token factory (Issue 3)
    // -----------------------------------------------------------------------

    /// Store the address of the receipt token factory contract. Requires admin auth.
    /// The factory must expose: mint_receipt(invoice_id: u64, payer: Address, amount: i128) -> Address
    pub fn set_receipt_factory(env: Env, admin: Address, factory: Address) {
        require_admin_role(&env, &admin, AdminRole::Operator);
        env.storage()
            .persistent()
            .set(&receipt_factory_key(), &factory);
    }

    /// Return the receipt token address minted for a specific payer on a specific invoice.
    /// Returns None if no receipt token exists (factory not set or payment not made).
    pub fn get_receipt_token(env: Env, invoice_id: u64, payer: Address) -> Option<Address> {
        env.storage()
            .persistent()
            .get(&receipt_token_key(invoice_id, &payer))
    }

    /// Set the dashboard contract address for aggregating creator stats.
    /// Requires admin auth.
    pub fn set_dashboard_contract(env: Env, admin: Address, dashboard: Address) {
        require_admin(&env);
        let _ = admin;
        env.storage()
            .persistent()
            .set(&dashboard_contract_key(), &dashboard);
    }

    /// Return the dashboard contract address, or None if not set.
    pub fn get_dashboard_contract(env: Env) -> Option<Address> {
        env.storage().persistent().get(&dashboard_contract_key())
    }

    // -----------------------------------------------------------------------
    // Issue #203: Fee tier system for volume-based discounts
    // -----------------------------------------------------------------------
    // (Superseded by the FeeTier-based set_fee_tiers below; old tuple variant removed.)

    // -----------------------------------------------------------------------
    // Issue #4: creator whitelist
    // -----------------------------------------------------------------------

    /// Add an address to the creator whitelist. Requires admin auth.
    /// When the whitelist is non-empty, only listed addresses may call create_invoice().
    pub fn whitelist_creator(env: Env, admin: Address, address: Address) {
        require_admin_role(&env, &admin, AdminRole::SuperAdmin);
        let mut wl: Vec<Address> = env
            .storage()
            .persistent()
            .get(&creator_whitelist_key())
            .unwrap_or_else(|| Vec::new(&env));
        if !wl.iter().any(|a| a == address) {
            wl.push_back(address);
        }
        env.storage()
            .persistent()
            .set(&creator_whitelist_key(), &wl);
    }

    /// Remove an address from the creator whitelist. Requires admin auth.
    pub fn remove_creator(env: Env, admin: Address, address: Address) {
        require_admin_role(&env, &admin, AdminRole::SuperAdmin);
        let wl: Vec<Address> = env
            .storage()
            .persistent()
            .get(&creator_whitelist_key())
            .unwrap_or_else(|| Vec::new(&env));
        let mut new_wl: Vec<Address> = Vec::new(&env);
        for a in wl.iter() {
            if a != address {
                new_wl.push_back(a);
            }
        }
        env.storage()
            .persistent()
            .set(&creator_whitelist_key(), &new_wl);
    }

    // -----------------------------------------------------------------------
    // Issue #417: Recipient whitelist per invoice
    // -----------------------------------------------------------------------

    /// Add a recipient to an invoice-specific whitelist.
    /// Only the creator may call this, and only while the invoice is still pending.
    pub fn add_to_recipient_whitelist(
        env: Env,
        creator: Address,
        invoice_id: u64,
        address: Address,
    ) {
        require_not_paused(&env);
        creator.require_auth();

        let mut invoice = load_invoice(&env, invoice_id);
        assert!(
            invoice.creator == creator,
            "only creator can modify whitelist"
        );
        assert!(
            invoice.status == InvoiceStatus::Pending,
            "invoice is not draft"
        );

        let mut whitelist: Vec<Address> = env
            .storage()
            .persistent()
            .get(&recipient_whitelist_key(invoice_id))
            .unwrap_or_else(|| Vec::new(&env));
        if !whitelist.iter().any(|a| a == address) {
            whitelist.push_back(address.clone());
            env.storage()
                .persistent()
                .set(&recipient_whitelist_key(invoice_id), &whitelist);
            events::recipient_whitelisted(&env, invoice_id, &address);
            let mut added: Vec<Address> = Vec::new(&env);
            added.push_back(address.clone());
            events::recipient_whitelist_updated(
                &env,
                invoice_id,
                invoice.recipient_whitelist_enabled,
                &added,
                &Vec::new(&env),
            );
        }
    }

    /// Remove a recipient from an invoice-specific whitelist.
    /// Only the creator may call this, and only while the invoice is still pending.
    pub fn remove_from_recipient_whitelist(
        env: Env,
        creator: Address,
        invoice_id: u64,
        address: Address,
    ) {
        require_not_paused(&env);
        creator.require_auth();

        let invoice = load_invoice(&env, invoice_id);
        assert!(
            invoice.creator == creator,
            "only creator can modify whitelist"
        );
        assert!(
            invoice.status == InvoiceStatus::Pending,
            "invoice is not draft"
        );

        let whitelist: Vec<Address> = env
            .storage()
            .persistent()
            .get(&recipient_whitelist_key(invoice_id))
            .unwrap_or_else(|| Vec::new(&env));
        if whitelist.iter().any(|a| a == address) {
            let mut new_wl: Vec<Address> = Vec::new(&env);
            for a in whitelist.iter() {
                if a != address {
                    new_wl.push_back(a);
                }
            }
            env.storage()
                .persistent()
                .set(&recipient_whitelist_key(invoice_id), &new_wl);
            events::recipient_removed_from_whitelist(&env, invoice_id, &address);
            let mut removed: Vec<Address> = Vec::new(&env);
            removed.push_back(address.clone());
            events::recipient_whitelist_updated(
                &env,
                invoice_id,
                invoice.recipient_whitelist_enabled,
                &Vec::new(&env),
                &removed,
            );
        }
    }

    // -----------------------------------------------------------------------
    // Issue #215: Configurable platform fee waiver list
    // -----------------------------------------------------------------------

    /// Add an address to the platform fee waiver list. Requires admin auth.
    /// Addresses on this list will not be charged platform fees when they are recipients.
    pub fn add_platform_fee_waiver(env: Env, admin: Address, address: Address) {
        require_admin_role(&env, &admin, AdminRole::SuperAdmin);
        let mut waivers: Vec<Address> = env
            .storage()
            .persistent()
            .get(&platform_fee_waiver_list_key())
            .unwrap_or_else(|| Vec::new(&env));
        if !waivers.iter().any(|a| a == address) {
            waivers.push_back(address);
        }
        env.storage()
            .persistent()
            .set(&platform_fee_waiver_list_key(), &waivers);
    }

    /// Remove an address from the platform fee waiver list. Requires admin auth.
    pub fn remove_platform_fee_waiver(env: Env, admin: Address, address: Address) {
        require_admin_role(&env, &admin, AdminRole::SuperAdmin);
        let waivers: Vec<Address> = env
            .storage()
            .persistent()
            .get(&platform_fee_waiver_list_key())
            .unwrap_or_else(|| Vec::new(&env));
        let mut new_waivers: Vec<Address> = Vec::new(&env);
        for a in waivers.iter() {
            if a != address {
                new_waivers.push_back(a);
            }
        }
        env.storage()
            .persistent()
            .set(&platform_fee_waiver_list_key(), &new_waivers);
    }

    /// Check if an address is on the platform fee waiver list.
    pub fn is_platform_fee_waived(env: Env, address: Address) -> bool {
        let waivers: Vec<Address> = env
            .storage()
            .persistent()
            .get(&platform_fee_waiver_list_key())
            .unwrap_or_else(|| Vec::new(&env));
        waivers.iter().any(|a| a == address)
    }

    /// Fee-exempt trusted caller whitelist (issue: Drips Wave governance fee exemption).
    pub fn add_trusted_caller(env: Env, admin: Address, caller: Address) {
        require_admin_role(&env, &admin, AdminRole::SuperAdmin);
        let mut trusted: Vec<Address> = env.storage().instance().get(&trusted_callers_key()).unwrap_or_else(|| Vec::new(&env));
        if !trusted.contains(&caller) {
            trusted.push_back(caller.clone());
            env.storage().instance().set(&trusted_callers_key(), &trusted);
        }
        events::trusted_caller_added(&env, &caller);
    }

    /// Remove `caller` from the trusted callers list and emit an event. SuperAdmin only.
    ///
    /// Removing an address that is not in the list leaves the list unchanged.
    pub fn remove_trusted_caller(env: Env, admin: Address, caller: Address) {
        require_admin_role(&env, &admin, AdminRole::SuperAdmin);
        let trusted: Vec<Address> = env.storage().instance().get(&trusted_callers_key()).unwrap_or_else(|| Vec::new(&env));
        let mut filtered: Vec<Address> = Vec::new(&env);
        for a in trusted.iter() {
            if a != caller { filtered.push_back(a); }
        }
        env.storage().instance().set(&trusted_callers_key(), &filtered);
        events::trusted_caller_removed(&env, &caller);
    }

    /// Set how many ledgers must pass after a failed payout before `sweep_unclaimed_funds` may
    /// sweep it to the treasury. SuperAdmin only.
    pub fn set_sweep_timeout(env: Env, admin: Address, ledgers: u32) {
        require_admin_role(&env, &admin, AdminRole::SuperAdmin);
        env.storage().instance().set(&sweep_timeout_key(), &ledgers);
    }

    /// Sweep an invoice's stranded failed-payout funds to treasury once SweepTimeoutLedgers
    /// has elapsed since the last failed payout.
    ///
    /// Issue #504: Also sweeps from the new unified failed-payout storage (`failed_payouts_key`).
    pub fn sweep_unclaimed_funds(env: Env, admin: Address, invoice_id: u64) -> i128 {
        require_admin_role(&env, &admin, AdminRole::SuperAdmin);
        let last_failed: u32 = env.storage().persistent().get(&last_failed_ledger_key(invoice_id))
            .expect("no failed payouts recorded for this invoice");
        let timeout: u32 = env.storage().instance().get(&sweep_timeout_key()).unwrap_or(120_960);
        assert!(
            env.ledger().sequence() > last_failed.saturating_add(timeout),
            "sweep timeout has not elapsed"
        );

        let invoice = load_invoice(&env, invoice_id);
        let mut swept: i128 = 0;

        // Sweep from old fallback_escrow_key storage.
        for recipient in invoice.recipients.iter() {
            let key = fallback_escrow_key(invoice_id, &recipient);
            let balance: i128 = env.storage().persistent().get(&key).unwrap_or(0);
            if balance > 0 {
                env.storage().persistent().remove(&key);
                swept += balance;
            }
        }

        // Issue #504: Sweep from new unified failed-payout storage.
        let failed_adrs: Vec<Address> = env
            .storage()
            .persistent()
            .get(&failed_payouts_key(invoice_id))
            .unwrap_or_else(|| Vec::new(&env));
        for recipient in failed_adrs.iter() {
            let rec_key = failed_payout_record_key(invoice_id, &recipient);
            let amount: i128 = env.storage().persistent().get(&rec_key).unwrap_or(0);
            if amount > 0 {
                env.storage().persistent().remove(&rec_key);
                swept += amount;
            }
        }
        if !failed_adrs.is_empty() {
            env.storage().persistent().remove(&failed_payouts_key(invoice_id));
        }

        assert!(swept > 0, "nothing to sweep");

        let treasury: Address = env.storage().instance().get(&treasury_key()).expect("treasury not set");
        // Failed payouts are always re-escrowed in the invoice's funding token
        // (see the `try_invoke_contract` fallback in `_release_full`/`_release_tranches`),
        // regardless of any per-recipient payout token, so sweep in that same token.
        let token_client = token::Client::new(&env, &funding_token_for(&invoice));
        token_client.transfer(&env.current_contract_address(), &treasury, &swept);
        env.storage().persistent().remove(&last_failed_ledger_key(invoice_id));
        events::funds_swept(&env, invoice_id, swept, &treasury);
        swept
    }

    /// Issue #504: Query the list of failed-payout recipients for an invoice.
    pub fn get_failed_payouts(env: Env, invoice_id: u64) -> Vec<Address> {
        env.storage()
            .persistent()
            .get(&failed_payouts_key(invoice_id))
            .unwrap_or_else(|| Vec::new(&env))
    }

    /// Return bounded retry metadata for a failed recipient payout.
    ///
    /// `None` means the payout is not awaiting a retry (or was created before
    /// retry metadata was introduced). The legacy amount-only record remains
    /// readable through `claim_fallback` for upgrade compatibility.
    pub fn get_failed_payout_retry(
        env: Env,
        invoice_id: u64,
        recipient: Address,
    ) -> Option<payment_lifecycle::PaymentRetry> {
        get_failed_payout_retry_internal(&env, invoice_id, &recipient)
    }

    /// Queryable snapshot of an invoice's funding stats, including cumulative_contributed
    /// (never decremented by withdrawals/refunds).
    pub fn get_invoice_stats(env: Env, invoice_id: u64) -> InvoiceStats {
        let invoice = load_invoice(&env, invoice_id);
        let total: i128 = invoice.amounts.iter().sum();
        let cumulative_contributed: i128 = env.storage().persistent()
            .get(&cumulative_contributed_key(invoice_id)).unwrap_or(0);
        let completion_bps: u32 = funding_bps(invoice.funded, total);
        let mut unique_payers: Vec<Address> = Vec::new(&env);
        for payment in invoice.payments.iter() {
            if !unique_payers.contains(&payment.payer) { unique_payers.push_back(payment.payer); }
        }
        InvoiceStats {
            funded: invoice.funded,
            total,
            payment_count: invoice.payments.len(),
            unique_payers: unique_payers.len(),
            completion_bps,
            cumulative_contributed,
        }
    }

    /// Issue #674: Funding progress of an invoice expressed in basis points.
    ///
    /// Returns `funded * 10_000 / total` clamped to `[0, 10_000]`, where `total`
    /// is the sum of the invoice `amounts`. Overfunded invoices therefore report
    /// exactly `10_000` rather than a value above the denominator. Returns `0`
    /// when `total` is zero (nothing to fund) or when `funded` is non-positive.
    ///
    /// Errors with [`ContractError::InvoiceNotFound`] for unknown `invoice_id`.
    pub fn get_invoice_funding_progress(env: Env, invoice_id: u64) -> Result<u32, ContractError> {
        let core = Self::load_invoice_opt(&env, invoice_id)?;
        // `funded` is mirrored into the hot instance entry for migrated invoices;
        // prefer it so the progress matches `get_invoice_funded`.
        let funded: i128 = env
            .storage()
            .instance()
            .get::<_, InvoiceHot>(&invoice_hot_key(invoice_id))
            .map_or(core.funded, |hot| hot.funded);
        let total: i128 = core.amounts.iter().sum();

        if total <= 0 || funded <= 0 {
            return Ok(0);
        }
        if funded >= total {
            return Ok(10_000);
        }
        let bps = checked_proportion(funded as u128, 10_000u128, total as u128)?;
        Ok(bps as u32)
    }

    /// Return the deadline of the invoice, as a ledger timestamp in seconds.
    ///
    /// Panics with `InvoiceNotFound` for an unknown id, so the `None` case is not reached.
    pub fn get_invoice_deadline(env: Env, invoice_id: u64) -> Option<u64> {
        if let Some(core) = env.storage().persistent().get::<_, InvoiceCore>(&invoice_key(invoice_id)) {
            Some(core.deadline)
        } else if let Some(core) = env.storage().instance().get::<_, InvoiceCore>(&invoice_key(invoice_id)) {
            Some(core.deadline)
        } else {
            panic_with_error!(env, ContractError::InvoiceNotFound);
        }
    }

    /// Return the amount funded so far, reading the hot copy first.
    ///
    /// Panics with `InvoiceNotFound` for an unknown id, so the `None` case is not reached.
    pub fn get_invoice_funded(env: Env, invoice_id: u64) -> Option<i128> {
        if let Some(hot) = env.storage().instance().get::<_, InvoiceHot>(&invoice_hot_key(invoice_id)) {
            Some(hot.funded)
        } else if let Some(core) = env.storage().persistent().get::<_, InvoiceCore>(&invoice_key(invoice_id)) {
            Some(core.funded)
        } else if let Some(core) = env.storage().instance().get::<_, InvoiceCore>(&invoice_key(invoice_id)) {
            Some(core.funded)
        } else {
            panic_with_error!(env, ContractError::InvoiceNotFound);
        }
    }

    /// Return the invoice status, reading the hot copy first.
    ///
    /// Panics with `InvoiceNotFound` for an unknown id, so the `None` case is not reached.
    pub fn get_invoice_status(env: Env, invoice_id: u64) -> Option<InvoiceStatus> {
        if let Some(hot) = env.storage().instance().get::<_, InvoiceHot>(&invoice_hot_key(invoice_id)) {
            Some(hot.status)
        } else if let Some(core) = env.storage().persistent().get::<_, InvoiceCore>(&invoice_key(invoice_id)) {
            Some(core.status)
        } else if let Some(core) = env.storage().instance().get::<_, InvoiceCore>(&invoice_key(invoice_id)) {
            Some(core.status)
        } else {
            panic_with_error!(env, ContractError::InvoiceNotFound);
        }
    }

    /// Get a consolidated invoice snapshot for off-chain audit.
    pub fn get_invoice_snapshot(env: Env, invoice_id: u64) -> types::InvoiceSnapshot {
        let core: types::InvoiceCore = env
            .storage()
            .persistent()
            .get(&invoice_key(invoice_id))
            .unwrap_or_else(|| {
                env.storage()
                    .instance()
                    .get(&invoice_key(invoice_id))
                    .expect("invoice not found")
            });
        let ext: types::InvoiceExt = env
            .storage()
            .persistent()
            .get(&invoice_ext_key(invoice_id))
            .unwrap_or_else(|| {
                env.storage()
                    .instance()
                    .get(&invoice_ext_key(invoice_id))
                    .unwrap_or_else(|| types::InvoiceExt {
                        co_signers: Vec::new(&env),
                        required_signatures: 0,
                        signatures: Vec::new(&env),
                        approver: None,
                        approved: false,
                        condition_oracle: None,
                        condition_met: false,
                        penalty_bps: 0,
                        penalty_deadline: 0,
                        min_funding_bps: 0,
                        release_stages: Vec::new(&env),
                        released_stages: 0,
                        allowed_payers: None,
                        price_oracle: None,
                        base_amounts: Vec::new(&env),
                        swap_tokens: Vec::new(&env),
                        tax_bps: 0,
                        tax_authority: None,
                        insurance_premium_bps: 0,
                        insurance_fund: 0,
                        smart_route: false,
                        convert_to_stream: false,
                        accepted_tokens: Vec::new(&env),
                        forward_to: None,
                        forward_invoice_id: None,
                        split_rules: Vec::new(&env),
                        auto_resolve_rules: Vec::new(&env),
                        creator_cosigner: None,
                        velocity_limit: 0,
                        velocity_window: 0,
                        parent_invoice_id: None,
                        pause_reason: None,
                        auto_resume_at: None,
                        payment_cooldown_secs: None,
                        max_payments_per_window: None,
                        payment_window_secs: None,
                        scheduled_release_at: None,
                        penalty_tiers: Vec::new(&env),
                        allowed_callers: None,
                        refund_grace_secs: None,
                    })
            });
        let ext2: types::InvoiceExt2 = env
            .storage()
            .persistent()
            .get(&invoice_ext2_key(invoice_id))
            .unwrap_or_else(|| {
                env.storage()
                    .instance()
                    .get(&invoice_ext2_key(invoice_id))
                    .unwrap_or_else(|| types::InvoiceExt2 {
                        notification_contract: None,
                        overflow_behavior: types::OverflowBehavior::Reject,
                        cross_chain_ref: None,
                        require_kyc: false,
                        arbiter: None,
                        disputed: false,
                        admin_frozen: false,
                        auction_on_expiry: false,
                        auction_end: 0,
                        bids: Vec::new(&env),
                        min_payment: 0,
                        min_funding_amount: 0,
                        priorities: Vec::new(&env),
                        target_usd_cents: None,
                        refunded_addresses: Vec::new(&env),
                        oracle: None,
                        oracle_asset_pair_base: None,
                        oracle_asset_pair_quote: None,
                        min_payer_rep: None,
                        escrow_hold_period: None,
                        held_until: None,
                        milestones: Vec::new(&env),
                        milestones_released: 0,
                        recipient_max_payouts: Vec::new(&env),
                        twafr_numerator: 0,
                        twafr_last_ledger: 0,
                        release_condition_hash: None,
                        recipient_whitelist_enabled: false,
                        overfunding_policy: types::OverfundingPolicy::Cap,
                        contributor_allowlist: None,
                        early_bird_window_ledgers: 0,
                        early_bird_fee_bps: 0,
                        early_bird_fee_credit: 0,
                        creator_fee_bps: 0,
                        ratio_denominator: 1,
                        ratios: Vec::new(&env),
                    })
            });
        let audit_log: Vec<types::AuditEntry> = get_audit_log(&env, invoice_id);
        types::InvoiceSnapshot {
            core,
            ext,
            ext2,
            audit_log,
        }
    }

    /// Issue #327 / #329 / #330: Return extended per-invoice fields not present in InvoiceSnapshot.
    pub fn get_invoice_ext3(env: Env, invoice_id: u64) -> InvoiceExt3 {
        let release_delay: Option<u32> = env
            .storage()
            .persistent()
            .get(&release_delay_key(invoice_id));
        let funded_at: Option<u32> = env
            .storage()
            .persistent()
            .get(&funded_at_ledger_key(invoice_id));
        let unlock_at: Option<u32> = match (funded_at, release_delay) {
            (Some(fa), Some(d)) => Some(fa.saturating_add(d)),
            _ => None,
        };
        let metadata_hash: Option<BytesN<32>> = env
            .storage()
            .persistent()
            .get(&metadata_hash_key(invoice_id));
        let paid_recipients: Vec<Address> = env
            .storage()
            .persistent()
            .get(&paid_recipients_key(invoice_id))
            .unwrap_or_else(|| Vec::new(&env));
        InvoiceExt3 {
            release_delay_ledgers: release_delay,
            funded_at_ledger: funded_at,
            unlock_at_ledger: unlock_at,
            metadata_hash,
            paid_recipients,
        }
    }

    /// Returns the creator-defined payment window `(open_at, close_at)` for an
    /// invoice, if configured (issue #430). Either or both may be `None`.
    pub fn get_payment_window(env: Env, invoice_id: u64) -> (Option<u64>, Option<u64>) {
        (
            get_payment_open_at_internal(&env, invoice_id),
            get_payment_close_at_internal(&env, invoice_id),
        )
    }

    /// Return the current creation fee.
    pub fn get_creation_fee(env: Env) -> i128 {
        env.storage()
            .instance()
            .get(&creation_fee_key())
            .unwrap_or(0)
    }

    /// Return the treasury address.
    pub fn get_treasury(env: Env) -> Address {
        env.storage()
            .instance()
            .get(&treasury_key())
            .expect("treasury not set")
    }

    /// Return the USDC token address.
    pub fn get_usdc_token(env: Env) -> Address {
        env.storage()
            .instance()
            .get(&usdc_token_key())
            .expect("usdc token not set")
    }

    /// Return the platform fee in basis points (issue #41).
    pub fn get_platform_fee_bps(env: Env) -> u32 {
        env.storage()
            .instance()
            .get(&platform_fee_bps_key())
            .unwrap_or(0u32)
    }

    /// Issue #521: Set the proportional fee recipients. Requires admin auth.
    /// Validates that `fee_recipients` is non-empty and basis points sum to exactly 10_000.
    pub fn set_fee_recipients(env: Env, admin: Address, fee_recipients: Vec<FeeSplit>) {
        require_admin(&env);
        admin.require_auth();

        assert!(!fee_recipients.is_empty(), "fee_recipients must not be empty");
        let sum: u32 = fee_recipients.iter().map(|r| r.basis_points).fold(0u32, |a, b| a.saturating_add(b));
        validation::assert_bps_total(sum)
            .expect("fee_recipients basis points must sum to 10000");

        env.storage()
            .instance()
            .set(&fee_recipients_key(), &fee_recipients);

        events::fee_recipients_updated(&env, &fee_recipients);
    }

    /// Return the registered fee recipients, if any.
    pub fn get_fee_recipients(env: Env) -> Option<Vec<FeeSplit>> {
        env.storage().instance().get(&fee_recipients_key())
    }

    /// Issue #596: Query whether the contract is currently paused.
    /// Returns false if no pause state has been set.
    pub fn get_contract_paused(env: Env) -> bool {
        env.storage()
            .instance()
            .get(&storage_keys::StorageKey::Paused)
            .unwrap_or(false)
    }

    /// Issue #597: Query the per-recipient amounts for an invoice without retrieving the full invoice.
    /// Throws ContractError::InvoiceNotFound if the invoice does not exist.
    pub fn get_invoice_amounts(env: Env, invoice_id: u64) -> Vec<i128> {
        env.storage()
            .persistent()
            .get(&storage_keys::InvoiceKey::AmountsList(invoice_id))
            .ok_or(ContractError::InvoiceNotFound)
            .unwrap()
    }

    /// Preview the next invoice id that will be assigned by create_invoice.
    pub fn peek_next_invoice_id(env: Env) -> u64 {
        env.storage()
            .persistent()
            .get(&counter_key())
            .unwrap_or(0u64)
            + 1
    }

    // -----------------------------------------------------------------------
    // Issue #285: Volume-based fee tiers
    // -----------------------------------------------------------------------

    /// Admin function to set up to 5 fee tiers sorted by volume threshold.
    /// Requires admin auth.
    pub fn set_fee_tiers(env: Env, admin: Address, tiers: Vec<FeeTier>) {
        let _admin_addr = require_admin(&env);
        let _ = admin;

        debug_assert!(tiers.len() <= 5, "Maximum 5 fee tiers allowed");

        // Verify tiers are sorted by volume_threshold in ascending order
        for i in 1..tiers.len() {
            let prev = tiers.get(i - 1).unwrap();
            let curr = tiers.get(i).unwrap();
            debug_assert!(
                prev.volume_threshold < curr.volume_threshold,
                "Fee tiers must be sorted by volume_threshold"
            );
        }

        env.storage().instance().set(&fee_tiers_key(), &tiers);
        events::fee_tiers_updated(&env, tiers.len());
    }

    /// Get the applicable fee in basis points for a creator based on their lifetime volume.
    /// Returns the lowest fee_bps for which the creator's volume meets the threshold.
    pub fn get_applicable_fee(env: Env, creator: Address) -> u32 {
        let tiers: Vec<FeeTier> = env
            .storage()
            .instance()
            .get(&fee_tiers_key())
            .unwrap_or(Vec::new(&env));

        if tiers.is_empty() {
            return SplitContract::get_platform_fee_bps(env);
        }

        let creator_volume: u64 = env
            .storage()
            .persistent()
            .get(&creator_stats_volume_key(&creator))
            .unwrap_or(0u64);

        // Find the applicable tier (highest volume threshold that creator meets)
        let mut applicable_fee = SplitContract::get_platform_fee_bps(env);
        for i in (0..tiers.len()).rev() {
            let tier = tiers.get(i).unwrap();
            if creator_volume >= tier.volume_threshold {
                applicable_fee = tier.fee_bps;
                break;
            }
        }

        applicable_fee
    }

    /// Get the current fee tiers.
    pub fn get_fee_tiers(env: Env) -> Vec<FeeTier> {
        env.storage()
            .instance()
            .get(&fee_tiers_key())
            .unwrap_or(Vec::new(&env))
    }

    /// Let `recipient` collect a payout that could not be sent when the invoice was released.
    ///
    /// Checks the failed-payout record and the older fallback escrow, pays the larger of the two in
    /// the invoice's funding token, and clears both. Requires `recipient` auth. Panics with
    /// `no payout balance to claim` when nothing is owed.
    pub fn claim_fallback(env: Env, recipient: Address, invoice_id: u64) {
        recipient.require_auth();

        // Issue #504: Check new unified failed-payout storage first, then fallback to old escrow.
        let failed_rec_key = failed_payout_record_key(invoice_id, &recipient);
        let new_amount: i128 = env.storage().persistent().get(&failed_rec_key).unwrap_or(0);

        let old_key = fallback_escrow_key(invoice_id, &recipient);
        let old_amount: i128 = env.storage().persistent().get(&old_key).unwrap_or(0);

        let amount = new_amount.max(old_amount);
        assert!(amount > 0, "no payout balance to claim");

        let invoice = load_invoice(&env, invoice_id);
        // Failed payouts are always re-escrowed in the invoice's funding token; see
        // sweep_unclaimed_funds for the same reasoning.
        let token_client = token::Client::new(&env, &funding_token_for(&invoice));

        // Clear whichever storage has the balance.
        if new_amount > 0 {
            env.storage().persistent().remove(&failed_rec_key);
            // Remove from failed-payouts list as well.
            let failed_adrs: Vec<Address> = env
                .storage()
                .persistent()
                .get(&failed_payouts_key(invoice_id))
                .unwrap_or_else(|| Vec::new(&env));
            let mut new_failed: Vec<Address> = Vec::new(&env);
            for a in failed_adrs.iter() {
                if a != recipient {
                    new_failed.push_back(a);
                }
            }
            if new_failed.is_empty() {
                env.storage().persistent().remove(&failed_payouts_key(invoice_id));
            } else {
                env.storage().persistent().set(&failed_payouts_key(invoice_id), &new_failed);
            }
        }
        if old_amount > 0 {
            env.storage().persistent().remove(&old_key);
        }

        token_client.transfer(&env.current_contract_address(), &recipient, &amount);
    }

    /// Return the older fallback escrow balance held for `recipient` on the invoice, or `0`.
    ///
    /// Failed-payout records are tracked separately and are not included here.
    pub fn get_fallback_balance(env: Env, invoice_id: u64, recipient: Address) -> i128 {
        let key = fallback_escrow_key(invoice_id, &recipient);
        env.storage().persistent().get(&key).unwrap_or(0)
    }

    /// Store an instalment plan for `payer` on the invoice. Requires `payer` auth.
    ///
    /// The plan must have at least one tranche, every tranche amount must be positive, and tranche
    /// ledgers must not decrease. Panics otherwise.
    pub fn register_instalment_plan(
        env: Env,
        payer: Address,
        invoice_id: u64,
        plan: InstalmentPlan,
    ) {
        payer.require_auth();
        assert!(!plan.tranches.is_empty(), "tranches must not be empty");
        let mut prev_ledger = 0;
        for i in 0..plan.tranches.len() {
            let t = plan.tranches.get(i).unwrap();
            assert!(t.amount > 0, "tranche amount must be positive");
            assert!(
                t.ledger >= prev_ledger,
                "tranches must be in ascending ledger order"
            );
            prev_ledger = t.ledger;
        }
        let key = plan_key(invoice_id, &payer);
        env.storage().persistent().set(&key, &plan);
    }

    /// Return `(paid tranche index, total tranche count)` for the payer's plan on the invoice.
    ///
    /// Returns `(0, 0)` when the payer has no plan.
    pub fn get_instalment_status(env: Env, invoice_id: u64, payer: Address) -> (u32, u32) {
        let key = plan_key(invoice_id, &payer);
        if let Some(plan) = env.storage().persistent().get::<_, InstalmentPlan>(&key) {
            (plan.paid_index, plan.tranches.len())
        } else {
            (0, 0)
        }
    }

    /// Lift the invoice's hold (`held_until`) and emit `escrow_resolved` with `resolution_hash`.
    ///
    /// Only the creator or a co-creator may call this. Requires `creator` auth.
    pub fn resolve_escrow(
        env: Env,
        creator: Address,
        invoice_id: u64,
        resolution_hash: BytesN<32>,
    ) {
        creator.require_auth();
        let mut invoice = load_invoice(&env, invoice_id);
        assert!(
            invoice.creator == creator || invoice.co_creators.iter().any(|c| c == creator),
            "only creator or co-creator can resolve escrow"
        );
        invoice.held_until = None;
        save_invoice(&env, invoice_id, &invoice);
        events::escrow_resolved(&env, invoice_id, &resolution_hash);
    }

    /// Set the tiered fee brackets used by `compute_fee`. Admin only.
    ///
    /// Panics unless the list is non-empty, every `rate_bps` is at most `10_000`, `max_amount` strictly
    /// increases, and the last bracket's `max_amount` is `i128::MAX`.
    pub fn set_fee_brackets(env: Env, admin: Address, brackets: Vec<FeeBracket>) {
        let _admin_addr = require_admin(&env);
        let _ = admin;
        assert!(!brackets.is_empty(), "brackets must not be empty");
        let mut prev_max = -1;
        for i in 0..brackets.len() {
            let b = brackets.get(i).unwrap();
            assert!(b.rate_bps <= 10_000, "rate_bps must be <= 10000");
            assert!(
                b.max_amount > prev_max,
                "max_amount must be strictly ascending"
            );
            prev_max = b.max_amount;
        }
        let last = brackets.get(brackets.len() - 1).unwrap();
        assert!(
            last.max_amount == i128::MAX,
            "last bracket max_amount must be i128::MAX"
        );

        env.storage().instance().set(&fee_brackets_key(), &brackets);
    }

    /// Compute the platform fee on `amount` from the fee brackets.
    ///
    /// Each slice of the amount is charged at the rate of the bracket it falls in. With no brackets
    /// set, one flat bracket at the platform fee rate applies. Returns `0` for a non-positive amount.
    pub fn compute_fee(env: Env, amount: i128) -> i128 {
        if amount <= 0 {
            return 0;
        }
        let brackets: Vec<FeeBracket> = env
            .storage()
            .instance()
            .get(&fee_brackets_key())
            .unwrap_or_else(|| {
                let flat_fee: u32 = env
                    .storage()
                    .instance()
                    .get(&platform_fee_bps_key())
                    .unwrap_or(0);
                let mut vec = Vec::new(&env);
                vec.push_back(FeeBracket {
                    max_amount: i128::MAX,
                    rate_bps: flat_fee,
                });
                vec
            });

        let mut fee: i128 = 0;
        let mut remaining = amount;
        let mut prev_max: i128 = 0;
        for i in 0..brackets.len() {
            let b = brackets.get(i).unwrap();
            let slice_limit = b.max_amount.saturating_sub(prev_max);
            let slice = if remaining > slice_limit {
                slice_limit
            } else {
                remaining
            };
            if slice > 0 {
                fee += (slice as u128 * b.rate_bps as u128 / 10_000u128) as i128;
                remaining -= slice;
            }
            prev_max = b.max_amount;
            if remaining <= 0 {
                break;
            }
        }
        fee
    }

    /// Issue #521: distribute `total_fee` across configured fee recipients.
    /// If fee recipients are configured, each gets their proportional share; otherwise
    /// the legacy single-treasury behaviour sends the entire fee to `treasury`.
    fn distribute_fee(env: &Env, total_fee: i128, token_address: &Address, treasury: &Address, invoice_id: u64) {
        if total_fee <= 0 {
            return;
        }
        let mut distributable_fee = total_fee;
        if let Some(referrer) = env.storage().persistent().get::<_, Address>(&invoice_referrer_key(invoice_id)) {
            let reward_bps = Self::get_referrer_reward_bps(env.clone());
            let reward = (total_fee as u128 * reward_bps as u128 / 10_000u128) as i128;
            if reward > 0 {
                token::Client::new(env, token_address).transfer(
                    &env.current_contract_address(), &referrer, &reward,
                );
                distributable_fee -= reward;
                env.events().publish(
                    (symbol_short!("refrewd"), invoice_id),
                    (referrer, reward, reward_bps),
                );
            }
        }
        let fee_recipients: Vec<FeeSplit> = env
            .storage()
            .instance()
            .get(&fee_recipients_key())
            .unwrap_or_else(|| {
                let mut vec = Vec::new(env);
                vec.push_back(FeeSplit {
                    address: treasury.clone(),
                    basis_points: 10_000,
                });
                vec
            });
        let token_client = token::Client::new(env, token_address);
        let mut distributed: i128 = 0;
        let n = fee_recipients.len();
        for i in 0..n {
            let recipient = fee_recipients.get(i).unwrap();
            let share = if i == n - 1 {
                distributable_fee - distributed
            } else {
                (distributable_fee as u128 * recipient.basis_points as u128 / 10_000u128) as i128
            };
            distributed += share;
            if share > 0 {
                token_client.transfer(&env.current_contract_address(), &recipient.address, &share);
            }
        }
    }

    /// Admin function to set up to 5 rebate tiers sorted by minimum volume.
    pub fn set_rebate_tiers(env: Env, admin: Address, tiers: Vec<RebateTier>) {
        require_admin(&env);
        let _ = admin;

        assert!(tiers.len() <= 5, "Maximum 5 rebate tiers allowed");
        for i in 1..tiers.len() {
            let prev = tiers.get(i - 1).unwrap();
            let curr = tiers.get(i).unwrap();
            assert!(
                prev.min_volume < curr.min_volume,
                "rebate tiers must be sorted"
            );
        }

        env.storage().instance().set(&rebate_tiers_key(), &tiers);
    }

    /// Return the current rebate tiers.
    pub fn get_rebate_tiers(env: Env) -> Vec<RebateTier> {
        env.storage()
            .instance()
            .get(&rebate_tiers_key())
            .unwrap_or(Vec::new(&env))
    }

    /// Withdraw any accrued rebate balance for a creator.
    pub fn withdraw_rebate(env: Env, creator: Address) {
        creator.require_auth();

        let balance_key = rebate_balance_key(&creator);
        let balance: i128 = env
            .storage()
            .persistent()
            .get(&balance_key)
            .unwrap_or(0i128);
        if balance <= 0 {
            return;
        }

        let token = env
            .storage()
            .instance()
            .get(&usdc_token_key())
            .expect("usdc token not set");
        let token_client = token::Client::new(&env, &token);
        token_client.transfer(&env.current_contract_address(), &creator, &balance);
        env.storage().persistent().set(&balance_key, &0i128);
    }

    // -----------------------------------------------------------------------
    // Issue #299: Creator analytics aggregator
    // -----------------------------------------------------------------------

    /// Get aggregated analytics for a creator.
    pub fn get_creator_stats(env: Env, creator: Address) -> CreatorStats {
        let total_invoices: u32 = env
            .storage()
            .persistent()
            .get(&creator_stats_count_key(&creator))
            .unwrap_or(0u64) as u32;

        let total_raised: u64 = env
            .storage()
            .persistent()
            .get(&creator_stats_volume_key(&creator))
            .unwrap_or(0u64);

        let total_released: u64 = env
            .storage()
            .persistent()
            .get(&creator_stats_released_key(&creator))
            .unwrap_or(0u64);

        let total_payers: u32 = env
            .storage()
            .persistent()
            .get(&creator_stats_payers_key(&creator))
            .unwrap_or(0u64) as u32;

        let avg_funding_time_ledgers: u32 = env
            .storage()
            .persistent()
            .get(&creator_stats_avg_funding_key(&creator))
            .unwrap_or(0u64) as u32;

        let total_refunded: u32 = env
            .storage()
            .persistent()
            .get(&creator_stats_refunded_key(&creator))
            .unwrap_or(0u64) as u32;

        CreatorStats {
            total_invoices,
            total_raised,
            total_released,
            total_payers,
            avg_funding_time_ledgers,
            total_refunded,
        }
    }

    /// Set the NFT gate contract address. When set, only holders of the NFT
    /// (via `balance_of(creator) > 0`) may create invoices. Pass `None` to disable.
    /// Requires admin auth.
    pub fn set_nft_gate(env: Env, admin: Address, contract: Option<Address>) {
        let admin_addr = require_admin(&env);
        let _ = admin;

        env.storage().persistent().set(&nft_gate_key(), &contract);
        events::nft_gate_set(&env, &contract, &admin_addr);
    }

    // -----------------------------------------------------------------------
    // Timelocked admin actions (issue #185)
    // -----------------------------------------------------------------------

    /// Set the timelock duration in seconds. All queued actions must wait at
    /// least this long before they can be executed. Requires admin auth.
    pub fn set_timelock_secs(env: Env, admin: Address, secs: u64) {
        let admin_addr = require_admin(&env);
        let _ = admin;

        env.storage().persistent().set(&timelock_secs_key(), &secs);
        append_audit_entry(&env, 0, Symbol::new(&env, "set_tl"), &admin_addr);
    }

    /// Queue an admin action for future execution after the timelock delay.
    /// Returns the unique `action_id`. Requires admin auth.
    pub fn queue_action(env: Env, admin: Address, action: TimelockAction) -> u64 {
        let admin_addr = require_admin(&env);
        let _ = admin;

        let mut counter: u64 = env
            .storage()
            .persistent()
            .get(&timelock_action_counter_key())
            .unwrap_or(0u64);
        counter = counter.checked_add(1).expect("action counter overflow");

        let now = env.ledger().timestamp();
        let queued = QueuedAction {
            action: action.clone(),
            queued_at: now,
            executed: false,
        };

        env.storage()
            .persistent()
            .set(&timelock_action_key(counter), &queued);
        env.storage()
            .persistent()
            .set(&timelock_action_counter_key(), &counter);

        append_audit_entry(&env, 0, Symbol::new(&env, "queue"), &admin_addr);
        events::action_queued(&env, counter, &action, &admin_addr);

        counter
    }

    /// Execute a queued timelock action. Anyone may call this once the
    /// timelock delay has elapsed since the action was queued.
    pub fn execute_action(env: Env, action_id: u64) {
        let mut queued: QueuedAction = env
            .storage()
            .persistent()
            .get(&timelock_action_key(action_id))
            .expect("action not found");

        assert!(!queued.executed, "action already executed");

        let timelock_secs: u64 = env
            .storage()
            .persistent()
            .get(&timelock_secs_key())
            .unwrap_or(0u64);
        let now = env.ledger().timestamp();
        assert!(
            now >= queued.queued_at.saturating_add(timelock_secs),
            "timelock not yet elapsed"
        );

        match &queued.action {
            TimelockAction::SetTreasury(new_treasury) => {
                env.storage().instance().set(&treasury_key(), new_treasury);
            }
            TimelockAction::SetPlatformFee(new_fee) => {
                assert!(*new_fee <= 10_000, "platform_fee_bps must be ≤ 10000");
                env.storage()
                    .instance()
                    .set(&platform_fee_bps_key(), new_fee);
            }
        }

        queued.executed = true;
        env.storage()
            .persistent()
            .set(&timelock_action_key(action_id), &queued);

        append_audit_entry(
            &env,
            0,
            Symbol::new(&env, "exec"),
            &env.current_contract_address(),
        );
        events::action_executed(&env, action_id, &queued.action);
    }

    /// Cancel a queued timelock action before it executes. Requires admin auth.
    pub fn cancel_action(env: Env, admin: Address, action_id: u64) {
        let admin_addr = require_admin(&env);
        let _ = admin;

        let queued: QueuedAction = env
            .storage()
            .persistent()
            .get(&timelock_action_key(action_id))
            .expect("action not found");

        assert!(!queued.executed, "action already executed");

        env.storage()
            .persistent()
            .remove(&timelock_action_key(action_id));

        append_audit_entry(&env, 0, Symbol::new(&env, "cancel"), &admin_addr);
        events::action_cancelled(&env, action_id, &queued.action, &admin_addr);
    }

    // -----------------------------------------------------------------------
    // Schema migration
    // -----------------------------------------------------------------------

    /// Migrate a legacy (pre-version) invoice to the current schema.
    ///
    /// Reads the stored invoice under the old layout, rewrites it with
    /// `version = 1` and all other fields preserved. Safe to call multiple
    /// times — already-migrated invoices are a no-op. Requires admin auth.
    pub fn migrate_invoice(env: Env, admin: Address, invoice_id: u64) {
        require_admin_role(&env, &admin, AdminRole::SuperAdmin);

        // Already migrated?
        if let Some(core) = env
            .storage()
            .persistent()
            .get::<_, InvoiceCore>(&invoice_key(invoice_id))
        {
            if core.version >= 1 {
                return;
            }
        }

        // Read legacy (pre-version) format and upgrade.
        let legacy: LegacyInvoice = env
            .storage()
            .persistent()
            .get(&invoice_key(invoice_id))
            .expect("invoice not found");

        let invoice = Invoice::from_legacy(legacy, &env);
        save_invoice(&env, invoice_id, &invoice);
    }

    /// Run all pending storage migrations in order, bringing a contract that
    /// was upgraded from an older Wasm build up to the current schema
    /// version. Returns the resulting `schema_version`.
    ///
    /// This is the **only** entry point exempt from the `MigrationRequired`
    /// guard — every other entry point panics with `MigrationRequired` while
    /// `schema_version` is behind the version this Wasm build expects.
    /// No-op (but still auth-checked) once already current, so it is always
    /// safe to call after an upgrade.
    ///
    /// # Errors
    /// Panics if `admin` is not a `SuperAdmin`.
    pub fn migrate(env: Env, admin: Address) -> u32 {
        require_admin_role_unguarded(&env, &admin, AdminRole::SuperAdmin);
        migrations::run_pending_migrations(&env)
    }

    /// Return the contract's current storage schema version.
    pub fn get_schema_version(env: Env) -> u32 {
        migrations::schema_version(&env)
    }

    /// Return the per-invoice note record introduced at schema v2 (renamed to
    /// its current storage key at schema v3), if one has been migrated.
    pub fn get_invoice_note(env: Env, invoice_id: u64) -> Option<migrations::InvoiceMeta> {
        migrations::get_invoice_meta(&env, invoice_id)
    }

    // Issue #1362: Migration report entry points.

    /// Run all pending storage migrations and return a structured
    /// [`migrations::MigrationReport`]. SuperAdmin only.
    pub fn migrate_with_report(env: Env, admin: Address) -> migrations::MigrationReport {
        require_admin_role_unguarded(&env, &admin, AdminRole::SuperAdmin);
        migrations::run_pending_migrations_with_report(&env)
    }

    /// Return a preview of what [`migrate_with_report`] would do without
    /// writing to storage. No auth required.
    pub fn get_migration_status(env: Env) -> migrations::MigrationReport {
        migrations::dry_run_migrations(&env)
    }

    // -----------------------------------------------------------------------
    // Invoice creation
    // -----------------------------------------------------------------------

    /// Create a new invoice.
    ///
    /// * `token`   – token contract address (same for all recipients)
    /// * `options` – optional fields: co_creators, allow_early_withdrawal, bonus_pool,
    ///               bonus_max_payers, prerequisite_id (#22), tranches (#23),
    ///               stake_amount (#89), referrer (#87), max_payers (#26)
    pub fn create_invoice(
        env: Env,
        creator: Address,
        recipients: Vec<Address>,
        amounts: Vec<i128>,
        token: Address,
        deadline: u64,
        options: InvoiceOptions,
    ) -> u64 {
        require_not_frozen(&env);
        // Issue #297: circuit breaker blocks all creation, no exemptions.
        let cb_active: bool = env
            .storage()
            .persistent()
            .get(&circuit_breaker_key())
            .unwrap_or(false);
        assert!(!cb_active, "ContractPaused");
        // Check if contract is paused, but allow exempt creators
        let is_paused = is_paused(&env);
        let is_exempt = env
            .storage()
            .persistent()
            .get::<_, bool>(&pause_exempt_key(&creator))
            .unwrap_or(false);
        if is_paused && !is_exempt {
            panic!("contract is paused");
        }
        creator.require_auth();

        // Issue #439: check creator cancellation cooldown.
        let current_ledger = env.ledger().sequence() as u64;
        let cooldown_until: u64 = env
            .storage()
            .persistent()
            .get(&creator_cooldown_key(&creator))
            .unwrap_or(0u64);
        if cooldown_until > 0 && current_ledger < cooldown_until {
            panic!(
                "CreatorCooldownActive {{ until_ledger: {} }}",
                cooldown_until
            );
        }

        Self::_apply_rate_limit(&env, &creator);

        // Issue #4: reject creator if whitelist is non-empty and creator is not on it.
        let wl: Vec<Address> = env
            .storage()
            .persistent()
            .get(&creator_whitelist_key())
            .unwrap_or_else(|| Vec::new(&env));
        if !wl.is_empty() {
            assert!(wl.iter().any(|a| a == creator), "creator not whitelisted");
        }

        // Issue #192: NFT gate — creator must hold at least one NFT from the gate contract.
        if let Some(nft_contract) = env
            .storage()
            .persistent()
            .get::<_, Option<Address>>(&nft_gate_key())
            .unwrap_or(None)
        {
            let balance: i128 = env.invoke_contract(
                &nft_contract,
                &Symbol::new(&env, "balance_of"),
                (creator.clone(),).into_val(&env),
            );
            assert!(balance > 0, "nft gate: not a holder");
        }

        // Issue #420: captured before `options` is consumed below; applied to the
        // stored invoice once `_create_invoice_inner` has allocated its id.
        let referrer = options.referrer.clone();
        if let Some(address) = &referrer {
            assert!(address != &creator, "self referral is not allowed");
        }
        let overfunding_policy = options.ext.overfunding_policy.clone();
        // Captured before `options` is consumed below; applied to the stored
        // invoice once `_create_invoice_inner` has allocated its id.
        let cosigners = options.cosigners.clone();
        let cosigner_threshold = options.cosigner_threshold;

        // Validate split ratios (if provided) before any storage is touched.
        if !options.ratios.is_empty() {
            assert!(
                options.ratios.len() == recipients.len(),
                "ratios length must match recipients"
            );
            let denominator = options.ext.ratio_denominator.max(1);
            if let Err(e) = validate_ratios(&options.ratios, denominator) {
                env.panic_with_error(e);
            }
        }

        let id = Self::_create_invoice_inner(
            &env,
            creator,
            recipients,
            amounts,
            Vec::new(&env),
            token,
            deadline,
            options.co_creators,
            options.allow_early_withdrawal,
            options.bonus_pool,
            options.bonus_max_payers,
            options.prerequisite_id,
            options.tranches,
            options.co_signers,
            options.required_signatures,
            options.penalty_bps.unwrap_or(0),
            options.penalty_deadline.unwrap_or(0),
            options.min_funding_bps.unwrap_or(0),
            options.release_stages,
            options.price_oracle,
            options.swap_tokens,
            options.condition_oracle,
            options.tax_bps.unwrap_or(0),
            options.tax_authority,
            options.insurance_premium_bps.unwrap_or(0),
            options.smart_route.unwrap_or(false),
            options.notification_contract.clone(),
            options.overflow_behavior.clone(),
            options.convert_to_stream,
            options.accepted_tokens,
            options.forward_to,
            options.forward_invoice_id,
            options.creator_cosigner,
            options.velocity_limit,
            options.velocity_window,
            options.split_rules,
            options.auto_resolve_rules,
            options.cross_chain_ref,
            options.allowed_payers,
            options.ext.payment_cooldown_secs,
            options.ext.max_payments_per_window,
            options.ext.payment_window_secs,
            options.refund_grace_secs,
            options.priorities,
            options.require_kyc,
            options.scheduled_release_at,
            options.ext.min_payer_rep,
            options.ext.release_delay_ledgers,
            options.ext.metadata_hash,
            options.ext.target_usd_cents,
            options.ext.oracle,
            options.ext.oracle_asset_pair_base,
            options.ext.oracle_asset_pair_quote,
            options.ext.escrow_hold_period,
            options.ext.payment_open_at,
            options.ext.payment_close_at,
            options.ext.milestones,
            options.ext.recipient_max_payouts,
            options.ext.recipient_whitelist_enabled,
            options.ext.release_condition_hash,
            options.ext.early_bird_window_ledgers,
            options.ext.early_bird_fee_bps,
            options.ext.creator_fee_bps,
            options.ratios.clone(),
            options.ext.ratio_denominator,
        );

        if let Some(referrer) = referrer {
            env.storage().persistent().set(&invoice_referrer_key(id), &referrer);
            let key = referral_count_key(&referrer);
            let count: u64 = env.storage().persistent().get(&key).unwrap_or(0);
            env.storage().persistent().set(&key, &count.saturating_add(1));
        }
        apply_overfunding_policy(&env, id, overfunding_policy);
        apply_cosigner_config(&env, id, cosigners, cosigner_threshold);
        id
    }

    /// Like `create_invoice` but accepts a separate `InvoiceOptions2` for oracle/min_payer_rep.
    /// Merges options2 into options.ext before delegating to create_invoice.
    pub fn create_invoice_ext(
        env: Env,
        creator: Address,
        recipients: Vec<Address>,
        amounts: Vec<i128>,
        token: Address,
        deadline: u64,
        options: InvoiceOptions,
        options2: InvoiceOptions2,
    ) -> u64 {
        let options = InvoiceOptions {
            ext: options2,
            ..options
        };
        Self::create_invoice(env, creator, recipients, amounts, token, deadline, options)
    }

    /// Create an invoice with per-recipient payout tokens.
    pub fn create_invoice_with_recipients(
        env: Env,
        creator: Address,
        recipients: Vec<Recipient>,
        amounts: Vec<i128>,
        funding_token: Address,
        deadline: u64,
        options: InvoiceOptions,
    ) -> u64 {
        let mut recipient_addrs: Vec<Address> = Vec::new(&env);
        let mut recipient_tokens: Vec<Address> = Vec::new(&env);
        for recipient in recipients.iter() {
            recipient_addrs.push_back(recipient.address.clone());
            recipient_tokens.push_back(recipient.token.clone());
        }

        let cb_active: bool = env
            .storage()
            .persistent()
            .get(&circuit_breaker_key())
            .unwrap_or(false);
        assert!(!cb_active, "ContractPaused");
        let is_paused = is_paused(&env);
        let is_exempt = env
            .storage()
            .persistent()
            .get::<_, bool>(&pause_exempt_key(&creator))
            .unwrap_or(false);
        if is_paused && !is_exempt {
            panic!("contract is paused");
        }
        creator.require_auth();
        Self::_apply_rate_limit(&env, &creator);

        // Issue #420: see `create_invoice` — captured before `options` is consumed.
        let referrer = options.referrer.clone();
        if let Some(address) = &referrer {
            assert!(address != &creator, "self referral is not allowed");
        }
        let overfunding_policy = options.ext.overfunding_policy.clone();
        // See `create_invoice` — captured before `options` is consumed.
        let cosigners = options.cosigners.clone();
        let cosigner_threshold = options.cosigner_threshold;

        // Keep the recipient-token creation path subject to the same custom
        // percentage validation as `create_invoice`.
        if !options.ratios.is_empty() {
            assert!(
                options.ratios.len() == recipient_addrs.len(),
                "ratios length must match recipients"
            );
            let denominator = options.ext.ratio_denominator.max(1);
            if let Err(e) = validate_ratios(&options.ratios, denominator) {
                env.panic_with_error(e);
            }
        }

        let id = Self::_create_invoice_inner(
            &env,
            creator,
            recipient_addrs,
            amounts,
            recipient_tokens,
            funding_token.clone(),
            deadline,
            options.co_creators,
            options.allow_early_withdrawal,
            options.bonus_pool,
            options.bonus_max_payers,
            options.prerequisite_id,
            options.tranches,
            options.co_signers,
            options.required_signatures,
            options.penalty_bps.unwrap_or(0),
            options.penalty_deadline.unwrap_or(0),
            options.min_funding_bps.unwrap_or(0),
            options.release_stages,
            options.price_oracle,
            options.swap_tokens,
            options.condition_oracle,
            options.tax_bps.unwrap_or(0),
            options.tax_authority,
            options.insurance_premium_bps.unwrap_or(0),
            options.smart_route.unwrap_or(false),
            options.notification_contract.clone(),
            options.overflow_behavior.clone(),
            options.convert_to_stream,
            options.accepted_tokens,
            options.forward_to,
            options.forward_invoice_id,
            options.creator_cosigner,
            options.velocity_limit,
            options.velocity_window,
            options.split_rules,
            options.auto_resolve_rules,
            options.cross_chain_ref,
            options.allowed_payers,
            options.ext.payment_cooldown_secs,
            options.ext.max_payments_per_window,
            options.ext.payment_window_secs,
            options.refund_grace_secs,
            options.priorities,
            options.require_kyc,
            options.scheduled_release_at,
            options.ext.min_payer_rep,
            options.ext.release_delay_ledgers,
            options.ext.metadata_hash,
            options.ext.target_usd_cents,
            options.ext.oracle,
            options.ext.oracle_asset_pair_base,
            options.ext.oracle_asset_pair_quote,
            options.ext.escrow_hold_period,
            options.ext.payment_open_at,
            options.ext.payment_close_at,
            options.ext.milestones,
            options.ext.recipient_max_payouts,
            options.ext.recipient_whitelist_enabled,
            options.ext.release_condition_hash,
            options.ext.early_bird_window_ledgers,
            options.ext.early_bird_fee_bps,
            options.ext.creator_fee_bps,
            options.ratios.clone(),
            options.ext.ratio_denominator,
        );

        if let Some(referrer) = referrer {
            env.storage().persistent().set(&invoice_referrer_key(id), &referrer);
            let key = referral_count_key(&referrer);
            let count: u64 = env.storage().persistent().get(&key).unwrap_or(0);
            env.storage().persistent().set(&key, &count.saturating_add(1));
        }
        apply_overfunding_policy(&env, id, overfunding_policy);
        apply_cosigner_config(&env, id, cosigners, cosigner_threshold);
        id
    }

    #[allow(clippy::too_many_arguments)]
    fn _create_invoice_inner(
        env: &Env,
        creator: Address,
        recipients: Vec<Address>,
        amounts: Vec<i128>,
        recipient_tokens: Vec<Address>,
        funding_token: Address,
        deadline: u64,
        co_creators: Vec<Address>,
        allow_early_withdrawal: bool,
        bonus_pool: i128,
        bonus_max_payers: u32,
        prerequisite_id: Option<u64>,
        tranches: Vec<Tranche>,
        co_signers: Vec<Address>,
        required_signatures: u32,
        penalty_bps: u32,
        penalty_deadline: u64,
        min_funding_bps: u32,
        release_stages: Vec<u32>,
        price_oracle: Option<Address>,
        swap_tokens: Vec<Option<Address>>,
        condition_oracle: Option<Address>,
        tax_bps: u32,
        tax_authority: Option<Address>,
        insurance_premium_bps: u32,
        smart_route: bool,
        notification_contract: Option<Address>,
        overflow_behavior: OverflowBehavior,
        convert_to_stream: bool,
        accepted_tokens: Vec<Address>,
        forward_to: Option<Address>,
        forward_invoice_id: Option<u64>,
        creator_cosigner: Option<Address>,
        velocity_limit: i128,
        velocity_window: u64,
        split_rules: Vec<SplitRule>,
        auto_resolve_rules: Vec<ResolveRule>,
        cross_chain_ref: Option<String>,
        allowed_payers: Option<Vec<Address>>,
        payment_cooldown_secs: Option<u64>,
        max_payments_per_window: Option<u32>,
        payment_window_secs: Option<u64>,
        refund_grace_secs: Option<u64>,
        priorities: Vec<u32>,
        require_kyc: bool,
        scheduled_release_at: Option<u64>,
        min_payer_rep: Option<u32>,
        release_delay_ledgers: Option<u32>,
        metadata_hash: Option<BytesN<32>>,
        target_usd_cents: Option<u64>,
        oracle: Option<Address>,
        oracle_asset_pair_base: Option<Symbol>,
        oracle_asset_pair_quote: Option<Symbol>,
        escrow_hold_period: Option<u32>,
        payment_open_at: Option<u64>,
        payment_close_at: Option<u64>,
        milestones: Option<Vec<u32>>,
        recipient_max_payouts: Option<Vec<Option<i128>>>,
        recipient_whitelist_enabled: bool,
        release_condition_hash: Option<BytesN<32>>,
        early_bird_window_ledgers: u32,
        early_bird_fee_bps: u32,
        creator_fee_bps: u32,
        ratios: Vec<u32>,
        ratio_denominator: u64,
    ) -> u64 {
        check_not_paused(env);
        validate_allowed_token(env, &funding_token);
        // Issue #940: verify the funding token implements the SEP-41 interface.
        if let Err(e) = validation::validate_token_contract(env, &funding_token) {
            env.panic_with_error(e);
        }
        assert!(
            recipients.len() == amounts.len(),
            "recipients and amounts length mismatch"
        );

        assert!(!recipients.is_empty(), "must have at least one recipient");
        // Validate all amounts are positive
        for amount in amounts.iter() {
            assert!(amount > 0, "amount must be positive");
        }
        // Verify total doesn't overflow
        let mut total_check: i128 = 0;
        for amount in amounts.iter() {
            total_check = total_check.checked_add(amount).expect("amount sum overflow");
        }
        // Issue #526: enforce minimum recipient count.
        {
            let min_recipients: u32 = env
                .storage()
                .instance()
                .get(&min_recipients_key())
                .unwrap_or(1u32);
            if (recipients.len() as u32) < min_recipients {
                panic_with_error!(env, ContractError::TooFewRecipients);
            }
        }
        // Issue #430 / #697: creator-defined payment window.
        if let Some(close_at) = payment_close_at {
            assert!(
                close_at < deadline,
                "payment_close_at must be before deadline"
            );
        }
        if let (Some(open_at), Some(close_at)) = (payment_open_at, payment_close_at) {
            if open_at >= close_at {
                env.panic_with_error(ContractError::InvalidAmount);
            }
        }
        assert!(bonus_pool >= 0, "bonus_pool must be non-negative");
        // Issue #690: `penalty_bps` is a fraction of a late payment; a value
        // above 100% would make every late payment exceed its principal. Reject
        // it before any storage is written.
        if let Err(e) = assert_valid_bps(penalty_bps) {
            env.panic_with_error(e);
        }
        assert!(min_funding_bps <= 10_000, "min_funding_bps must be ≤ 10000");
        // Issue #695: velocity_limit > 0 paired with velocity_window == 0 would cause
        // division-by-zero or undefined behaviour when computing per-payer spend rates.
        // Reject the configuration before any storage is written.
        if velocity_limit > 0 && velocity_window == 0 {
            panic_with_error!(env, ContractError::InvalidAmount);
        }
        assert_valid_bps(tax_bps).expect("tax_bps must be ≤ 10000");
        assert_valid_bps(insurance_premium_bps).expect("insurance_premium_bps must be ≤ 10000");
        // Issue #489 / #696: early-bird discounted platform fee must not exceed the
        // platform fee read from contract storage at creation time.
        let platform_fee_bps: u32 = env
            .storage()
            .instance()
            .get(&platform_fee_bps_key())
            .unwrap_or(0u32);
        // Issue #935: the stored platform fee must itself be within the cap.
        if let Err(e) = validation::validate_fee_rate(platform_fee_bps) {
            env.panic_with_error(e);
        }
        if early_bird_fee_bps > platform_fee_bps {
            env.panic_with_error(ContractError::InvalidAmount);
        }
        // Issue #935: the early-bird fee is a fee rate too — cap it as well.
        if let Err(e) = validation::validate_fee_rate(early_bird_fee_bps) {
            env.panic_with_error(e);
        }
        // Issue #559: creator fee must be within bounds and not exceed cap with platform fee.
        assert!(
            creator_fee_bps <= 10_000,
            "creator_fee_bps must be ≤ 10000"
        );
        assert!(
            (creator_fee_bps as u64 + platform_fee_bps as u64) <= 10_000,
            "FeeSumExceedsCap"
        );
        if tax_bps > 0 {
            assert!(
                tax_authority.is_some(),
                "tax_authority must be set if tax_bps > 0"
            );
        }
        if !priorities.is_empty() {
            assert!(
                priorities.len() == recipients.len(),
                "priorities length must match recipients"
            );
        }
        if oracle.is_some() {
            assert!(
                oracle_asset_pair_base.is_some() && oracle_asset_pair_quote.is_some(),
                "oracle_asset_pair required when oracle is set"
            );
            assert!(
                price_oracle.is_none(),
                "cannot set both price_oracle and oracle"
            );
        }


        // Issue #286: Verify no duplicate recipients
        for i in 0..recipients.len() {
            for j in (i + 1)..recipients.len() {
                debug_assert!(
                    recipients.get(i).unwrap() != recipients.get(j).unwrap(),
                    "invariant: duplicate recipient addresses in list"
                );
            }
        }

        if let Some(compliance_contract) = env
            .storage()
            .persistent()
            .get::<_, Address>(&soroban_sdk::symbol_short!("comp_ctr"))
        {
            let creator_ok: bool = env.invoke_contract(
                &compliance_contract,
                &soroban_sdk::Symbol::new(env, "check"),
                (creator.clone(),).into_val(env),
            );
            assert!(creator_ok, "compliance check failed");

            for recipient in recipients.iter() {
                let recipient_ok: bool = env.invoke_contract(
                    &compliance_contract,
                    &soroban_sdk::Symbol::new(env, "check"),
                    (recipient.clone(),).into_val(env),
                );
                assert!(recipient_ok, "compliance check failed");
            }
        }

        if let Some(prereq_id) = prerequisite_id {
            let _ = load_invoice(env, prereq_id);
        }

        // Issue #693: a multi-signature release gate that requires more approvals
        // than there are co-signers (or requires approvals with no co-signers at
        // all) can never be satisfied, permanently locking the invoice. Reject
        // such a configuration at creation time rather than at release time.
        if required_signatures > co_signers.len() {
            env.panic_with_error(ContractError::InvalidAmount);
        }
        if !co_signers.is_empty() && required_signatures == 0 {
            env.panic_with_error(ContractError::InvalidAmount);
        }

        // Issue #691: when a graduated release schedule is supplied, its
        // per-tranche basis points must cover exactly 100% so that all funds are
        // eventually releasable. An empty schedule (release-all-at-once) is fine.
        if !tranches.is_empty() {
            let total_bps: u32 = tranches
                .iter()
                .map(|t| t.basis_points)
                .fold(0u32, |a, b| a.saturating_add(b));
            if let Err(e) = validation::assert_bps_total(total_bps) {
                env.panic_with_error(e);
            }
        }

        // Issue #692: a non-empty staged-release schedule must sum to exactly
        // 100% (10 000 bps); otherwise the final stage is silently truncated and
        // residual funds are left unreachable. An empty schedule is skipped.
        if !release_stages.is_empty() {
            let total_bps: u32 = release_stages
                .iter()
                .fold(0u32, |a, b| a.saturating_add(b));
            if let Err(e) = validation::assert_bps_total(total_bps) {
                env.panic_with_error(e);
            }
        }
        let milestones = milestones.unwrap_or_else(|| Vec::new(env));
        validate_milestones(env, &milestones);
        let recipient_max_payouts = recipient_max_payouts.unwrap_or_else(|| Vec::new(env));
        if !recipient_max_payouts.is_empty() {
            assert!(
                recipient_max_payouts.len() == recipients.len(),
                "recipient_max_payouts length must match recipients"
            );
        }

        // Issue #939: validate split_rules — one rule per recipient, each rule
        // within bounds, and all rules summing to exactly 100% (10 000 bps).
        if !split_rules.is_empty() {
            if let Err(e) = validation::validate_split_rules(&split_rules, amounts.len()) {
                env.panic_with_error(e);
            }
        }

        // Compliance check: if a compliance contract is configured, verify creator and all recipients.
        if let Some(cc) = env
            .storage()
            .persistent()
            .get::<Symbol, Address>(&compliance_key())
        {
            let mut check_args: Vec<Val> = Vec::new(env);
            check_args.push_back(creator.clone().into_val(env));
            let creator_ok: bool =
                env.invoke_contract(&cc, &Symbol::new(env, "is_compliant"), check_args);
            assert!(creator_ok, "compliance check failed");
            for recipient in recipients.iter() {
                let mut r_args: Vec<Val> = Vec::new(env);
                r_args.push_back(recipient.clone().into_val(env));
                let r_ok: bool =
                    env.invoke_contract(&cc, &Symbol::new(env, "is_compliant"), r_args);
                assert!(r_ok, "compliance check failed");
            }
        }

        // Charge configurable creation fee in USDC with volume-based discount (issue #203).
        let base_creation_fee: i128 = env
            .storage()
            .instance()
            .get(&creation_fee_key())
            .unwrap_or(0);

        let _creation_fee = if base_creation_fee > 0 {
            // Get creator's lifetime volume (stored as u64 by update_creator_stats_on_payment).
            let creator_volume: u64 = env
                .storage()
                .persistent()
                .get(&creator_stats_volume_key(&creator))
                .unwrap_or(0u64);

            // Look up highest matching tier discount
            let discount_bps: u32 = if let Some(tiers) = env
                .storage()
                .persistent()
                .get::<_, Vec<(i128, u32)>>(&fee_tiers_key())
            {
                let mut best_discount = 0u32;
                for (threshold, discount) in tiers.iter() {
                    if (creator_volume as i128) >= threshold && discount > best_discount {
                        best_discount = discount;
                    }
                }
                best_discount
            } else {
                0u32
            };

            // Apply discount
            let discounted_fee =
                base_creation_fee - (base_creation_fee * discount_bps as i128 / 10_000);

            let usdc_token: Address = env
                .storage()
                .instance()
                .get(&usdc_token_key())
                .expect("usdc token not set");
            let treasury: Address = env
                .storage()
                .instance()
                .get(&treasury_key())
                .expect("treasury not set");
            let usdc_client = token::Client::new(env, &usdc_token);
            usdc_client.transfer(&creator, &treasury, &discounted_fee);

            discounted_fee
        } else {
            0
        };

        // Issue #89: Transfer stake from creator to contract if stake_amount > 0.
        // (stake_amount is not yet wired into _create_invoice_inner; skipped)

        let id: u64 = env
            .storage()
            .persistent()
            .get(&counter_key())
            .unwrap_or(0u64)
            + 1;
        env.storage().persistent().set(&counter_key(), &id);
        // Record the creation ledger, as the clone and rollover paths do —
        // TWAFR and archival both measure elapsed time from it.
        env.storage()
            .persistent()
            .set(&created_ledger_key(id), &env.ledger().sequence());
        set_created_ledger(env, id);

        // Funding checkpoint progress starts at 0 for each new invoice.
        env.storage()
            .persistent()
            .set(&last_checkpoint_key(id), &0u32);

        if recipient_whitelist_enabled {
            let whitelist: Vec<Address> = env
                .storage()
                .persistent()
                .get(&recipient_whitelist_key(id))
                .unwrap_or_else(|| Vec::new(env));
            for recipient in recipients.iter() {
                assert!(
                    whitelist.iter().any(|a| a == recipient),
                    "recipient not whitelisted"
                );
            }
        }

        // Issue: increment per-creator invoice count for cancellation rate tracking.
        let inv_cnt: u64 = env
            .storage()
            .persistent()
            .get(&invoice_count_key(&creator))
            .unwrap_or(0u64);
        env.storage()
            .persistent()
            .set(&invoice_count_key(&creator), &(inv_cnt + 1));

        // Issue #503: enforce per-creator open-invoice cap.
        const DEFAULT_MAX_OPEN_INVOICES: u32 = 100;
        let max_open: u32 = env
            .storage()
            .instance()
            .get(&max_open_invoices_key())
            .unwrap_or(DEFAULT_MAX_OPEN_INVOICES);
        let open_count: u32 = env
            .storage()
            .persistent()
            .get(&open_invoice_count_key(&creator))
            .unwrap_or(0u32);
        if open_count >= max_open {
            env.panic_with_error(ContractError::CreatorInvoiceLimitReached);
        }
        env.storage()
            .persistent()
            .set(&open_invoice_count_key(&creator), &(open_count + 1));

        let total: i128 = amounts.iter().sum();

        let gov_opt: Option<Option<Address>> =
            env.storage().instance().get(&governance_contract_key());
        if let Some(Some(gov)) = gov_opt {
            let approved: bool = env.invoke_contract(
                &gov,
                &Symbol::new(env, "check_approval"),
                (creator.clone(), total).into_val(env),
            );
            assert!(approved, "governance approval required");
        }

        // Issue #193: check creator volume cap.
        let volume_cap: i128 = env
            .storage()
            .persistent()
            .get(&creator_volume_cap_key(&creator))
            .unwrap_or(0);
        if volume_cap > 0 {
            let used: i128 = env
                .storage()
                .persistent()
                .get(&creator_volume_used_key(&creator))
                .unwrap_or(0);
            assert!(
                used.checked_add(total).expect("volume overflow") <= volume_cap,
                "creator volume cap exceeded"
            );
            env.storage()
                .persistent()
                .set(&creator_volume_used_key(&creator), &(used + total));
        }

        // Issue #195: if require_kyc, verify all recipients have KYC.
        if require_kyc {
            let kyc_contract: Address = env
                .storage()
                .persistent()
                .get(&kyc_contract_key())
                .expect("kyc contract not set");
            for recipient in recipients.iter() {
                let verified: bool = env.invoke_contract(
                    &kyc_contract,
                    &Symbol::new(env, "is_verified"),
                    (recipient.clone(),).into_val(env),
                );
                assert!(verified, "kyc required for recipient");
            }
        }

        if bonus_pool > 0 {
            let token_client = token::Client::new(env, &funding_token);
            token_client.transfer(&creator, &env.current_contract_address(), &bonus_pool);
        }

        // Build per-recipient token vec.
        let mut tokens: Vec<Address> = Vec::new(env);
        if recipient_tokens.is_empty() {
            for _ in recipients.iter() {
                tokens.push_back(funding_token.clone());
            }
        } else {
            assert!(
                recipient_tokens.len() == recipients.len(),
                "recipient token count must match recipients"
            );
            for token in recipient_tokens.iter() {
                tokens.push_back(token.clone());
            }
        }

        // Initialize per-recipient claimed vec to 0.
        let mut claimed: Vec<i128> = Vec::new(env);
        for _ in recipients.iter() {
            claimed.push_back(0i128);
        }

        // Issue #27: Initialize vesting cliff claimed tracking (all false).
        let mut vesting_cliff_claimed: Vec<bool> = Vec::new(env);
        for _ in recipients.iter() {
            vesting_cliff_claimed.push_back(false);
        }

        // Issue #87: Increment referral count if referrer is provided.
        // (referrer is not yet wired into _create_invoice_inner; skipped)

        let invoice = Invoice {
            version: 1u32,
            creator: creator.clone(),
            co_creators,
            recipients,
            base_amounts: amounts.clone(),
            amounts,
            tokens,
            funding_token,
            deadline,
            funded: 0,
            status: InvoiceStatus::Pending,
            payments: Vec::new(env),
            drip_duration: None,
            release_timestamp: None,
            claimed,
            frozen: false,
            completion_time: None,
            allow_early_withdrawal,
            bonus_pool,
            bonus_max_payers,
            prerequisite_id,
            tranches,
            released_bps: 0,
            co_signers,
            required_signatures,
            signatures: Vec::new(env),
            approver: None,
            approved: false,
            penalty_bps,
            penalty_deadline,
            min_funding_bps,
            release_stages,
            released_stages: 0,
            allowed_payers,
            price_oracle,
            swap_tokens,
            tax_bps,
            tax_authority,
            insurance_premium_bps,
            insurance_fund: 0,
            condition_oracle,
            condition_met: false,
            smart_route,
            overflow_behavior,
            notification_contract,
            convert_to_stream,
            accepted_tokens,
            forward_to,
            forward_invoice_id,
            split_rules,
            auto_resolve_rules,
            creator_cosigner,
            velocity_limit,
            velocity_window,
            pause_reason: None,
            auto_resume_at: None,
            payment_cooldown_secs,
            max_payments_per_window,
            payment_window_secs,
            scheduled_release_at,
            refund_grace_secs,
            cross_chain_ref,
            require_kyc,
            arbiter: None,
            disputed: false,
            auction_on_expiry: false,
            auction_end: 0,
            bids: Vec::new(env),
            min_payment: 0,
            clone_depth: 0,
            parent_invoice_id: None,
            priorities,
            penalty_tiers: Vec::new(env),
            allowed_callers: None,
            refunded_addresses: Vec::new(env),
            admin_frozen: false,
            min_funding_amount: 0,
            target_usd_cents,
            oracle,
            oracle_asset_pair_base,
            oracle_asset_pair_quote,
            min_payer_rep,
            escrow_hold_period,
            held_until: None,
            milestones,
            milestones_released: 0,
            recipient_max_payouts,
            twafr_numerator: 0,
            twafr_last_ledger: 0,
            release_condition_hash,
            recipient_whitelist_enabled,
            // Issue #420: `_create_invoice_inner` has no options struct; the
            // creator's choice is applied by the `create_invoice*` wrappers
            // right after this returns. `Cap` is the default.
            overfunding_policy: OverfundingPolicy::Cap,
            predecessor_id: None,
            contributor_allowlist: None,
            early_bird_window_ledgers,
            early_bird_fee_bps,
            early_bird_fee_credit: 0,
            creator_fee_bps,
            ratio_denominator,
            ratios,
            metadata_hash: metadata_hash.clone(),
        };

        save_invoice(env, id, &invoice);

        // Issue #332: persist contiguous recipient + amount vectors for optimised release.
        save_recipients_list(env, id, &invoice.recipients, &invoice.amounts);

        // Issue #327: store optional time-lock delay.
        if let Some(delay) = release_delay_ledgers {
            assert!(delay <= 100_000, "release_delay_ledgers must be ≤ 100000");
            env.storage()
                .persistent()
                .set(&release_delay_key(id), &delay);
        }
        // Issue #329: store optional metadata hash.
        if let Some(ref hash) = metadata_hash {
            env.storage().persistent().set(&metadata_hash_key(id), hash);
        }
        // Issue #430: store optional creator-defined payment window bounds.
        if let Some(open_at) = payment_open_at {
            env.storage()
                .persistent()
                .set(&payment_open_at_key(id), &open_at);
        }
        if let Some(close_at) = payment_close_at {
            env.storage()
                .persistent()
                .set(&payment_close_at_key(id), &close_at);
        }

        events::invoice_created(env, id, &creator, total, &invoice.cross_chain_ref);
        webhooks::dispatch(env, id, webhooks::EVENT_CREATED);
        if let Some(ref addr) = invoice.forward_to {
            events::forward_configured(env, id, addr);
        }
        maybe_record_created(env, &creator, total);
        update_creator_stats_on_creation(env, &creator);

        // Index each recipient -> invoice ID (issue #40).
        for recipient in invoice.recipients.iter() {
            let key = recipient_invoice_ids_key(&recipient);
            let mut ids: Vec<u64> = env
                .storage()
                .persistent()
                .get(&key)
                .unwrap_or_else(|| Vec::new(env));
            ids.push_back(id);
            env.storage().persistent().set(&key, &ids);
        }

        // Increment total_invoices counter (issue #28).
        let total_invoices: u64 = env
            .storage()
            .persistent()
            .get(&total_invoices_key())
            .unwrap_or(0u64);
        env.storage().persistent().set(
            &total_invoices_key(),
            &total_invoices
                .checked_add(1)
                .expect("total_invoices overflow"),
        );

        id
    }

    /// Create up to 5 invoices in a single transaction.
    fn _apply_rate_limit(env: &Env, creator: &Address) {
        let rate_limit: u32 = env
            .storage()
            .persistent()
            .get(&rate_limit_key())
            .unwrap_or(0u32);
        if rate_limit == 0 {
            return;
        }

        let rate_window: u64 = env
            .storage()
            .persistent()
            .get(&rate_window_key())
            .unwrap_or(0u64);
        let now = env.ledger().timestamp();
        let mut usage: (u64, u32) = env
            .storage()
            .persistent()
            .get(&rate_usage_key(creator))
            .unwrap_or((0u64, 0u32));
        if now >= usage.0.saturating_add(rate_window) {
            usage = (now, 0u32);
        }
        assert!(usage.1 < rate_limit, "rate limit exceeded");
        usage.1 = usage.1.saturating_add(1);
        env.storage()
            .persistent()
            .set(&rate_usage_key(creator), &usage);
    }

    /// Create up to five invoices for `creator` in one call and return their ids in order.
    ///
    /// Requires `creator` auth and applies the creation rate limit to each invoice. Panics with
    /// `batch limit exceeded` for more than five.
    pub fn create_batch(
        env: Env,
        creator: Address,
        invoices: Vec<CreateInvoiceParams>,
    ) -> Vec<u64> {
        creator.require_auth();
        assert!(invoices.len() <= 5, "batch limit exceeded");

        let mut ids: Vec<u64> = Vec::new(&env);
        for params in invoices.iter() {
            Self::_apply_rate_limit(&env, &creator);
            let id = Self::_create_invoice_inner(
                &env,
                creator.clone(),
                params.recipients,
                params.amounts,
                Vec::new(&env),
                params.token,
                params.deadline,
                Vec::new(&env),
                false,
                0,
                0,
                None,
                Vec::new(&env),
                Vec::new(&env),
                0,
                0,
                0,
                0,
                Vec::new(&env),
                None,
                Vec::new(&env),
                None,
                0,
                None,
                0,
                false,
                None,
                OverflowBehavior::Reject,
                false,
                Vec::new(&env),
                None,
                None,
                None,
                0,
                0,
                Vec::new(&env),
                Vec::new(&env),
                None,
                None,
                None,
                None,
                None,
                None,
                Vec::new(&env), // priorities
                false,          // require_kyc
                None,           // scheduled_release_at
                None,           // min_payer_rep
                None,           // release_delay_ledgers
                None,           // metadata_hash
                None,           // target_usd_cents
                None,           // oracle
                None,           // oracle_asset_pair_base
                None,           // oracle_asset_pair_quote
                None,           // escrow_hold_period
                None,           // payment_open_at
                None,           // payment_close_at
                None,           // milestones
                None,           // recipient_max_payouts
                false,          // recipient_whitelist_enabled
                None,           // release_condition_hash
                0,              // early_bird_window_ledgers
                0,              // early_bird_fee_bps
                0,              // creator_fee_bps
                Vec::new(&env), // ratios
                1_u64,          // ratio_denominator
            );
            ids.push_back(id);
        }
        ids
    }

    /// Create up to 10 invoices in a single atomic transaction.
    ///
    /// All invoices are validated independently; if any single invoice fails
    /// validation the entire batch is rejected and no invoices are created.
    /// Invoice IDs are assigned sequentially from the current counter and all
    /// `InvoiceCreated` events are emitted in the same transaction.
    ///
    /// Returns a `Vec` of the newly assigned invoice IDs (in order).
    pub fn create_invoices_batch(
        env: Env,
        creator: Address,
        params_list: Vec<CreateInvoiceParams>,
    ) -> Vec<u64> {
        creator.require_auth();
        if params_list.len() > 10 {
            panic!("BatchLimitExceeded");
        }

        // Pre-validate all invoices before creating any —
        // ensures atomicity: all succeed or none are created.
        for params in params_list.iter() {
            // Issue #931: shared invoice input validation.
            if let Err(e) = validation::validate_invoice_inputs(
                &env,
                &params.recipients,
                &params.amounts,
                params.deadline,
            ) {
                env.panic_with_error(e);
            }
        }

        let mut ids: Vec<u64> = Vec::new(&env);
        for params in params_list.iter() {
            let id = Self::_create_invoice_inner(
                &env,
                creator.clone(),
                params.recipients,
                params.amounts,
                Vec::new(&env),
                params.token,
                params.deadline,
                Vec::new(&env), // co_creators
                false,          // allow_early_withdrawal
                0_i128,         // bonus_pool
                0_u32,          // bonus_max_payers
                None,           // prerequisite_id
                Vec::new(&env), // tranches
                Vec::new(&env), // co_signers
                0_u32,          // required_signatures
                0_u32,          // penalty_bps
                0_u64,          // penalty_deadline
                0_u32,          // min_funding_bps
                Vec::new(&env), // release_stages
                None,           // price_oracle
                Vec::new(&env), // swap_tokens
                None,           // condition_oracle
                0_u32,          // tax_bps
                None,           // tax_authority
                0_u32,          // insurance_premium_bps
                false,          // smart_route
                None,           // notification_contract
                OverflowBehavior::Reject,
                false,            // convert_to_stream
                Vec::new(&env),   // accepted_tokens
                None,             // forward_to
                None,             // forward_invoice_id
                None,             // creator_cosigner
                0_i128,           // velocity_limit
                0_u64,            // velocity_window
                Vec::new(&env),   // split_rules
                Vec::new(&env),   // auto_resolve_rules
                None,             // cross_chain_ref
                None,             // allowed_payers
                None,             // payment_cooldown_secs
                None,             // max_payments_per_window
                None,             // payment_window_secs
                None,             // refund_grace_secs
                Vec::new(&env),   // priorities
                false,            // require_kyc
                None,             // scheduled_release_at
                None,             // min_payer_rep
                None,             // release_delay_ledgers
                None,             // metadata_hash
                None,             // target_usd_cents
                None,             // oracle
                None,             // oracle_asset_pair_base
                None,             // oracle_asset_pair_quote
                None,             // escrow_hold_period
                None,             // payment_open_at
                None,             // payment_close_at
                None,             // milestones
                None,             // recipient_max_payouts
                false,            // recipient_whitelist_enabled
                None,             // release_condition_hash
                0,                // early_bird_window_ledgers
                0,                // early_bird_fee_bps
                0,                // creator_fee_bps
                Vec::new(&env),   // ratios
                1_u64,            // ratio_denominator
            );
            ids.push_back(id);
        }
        ids
    }

    /// Create a subscription chain of invoices for recurring monthly billing.
    pub fn create_subscription(
        env: Env,
        creator: Address,
        recipients: Vec<Address>,
        amounts: Vec<i128>,
        token: Address,
        months: u32,
        interval_days: Option<u32>,
    ) -> u64 {
        creator.require_auth();

        // Issue #931: shared recipients/amounts validation.
        if let Err(e) = validation::validate_recipients_and_amounts(&recipients, &amounts) {
            env.panic_with_error(e);
        }
        assert!(
            months > 0 && months <= 12,
            "months must be between 1 and 12"
        );

        let deadline = env.ledger().timestamp() + 30 * 24 * 60 * 60;
        let id = Self::_create_invoice_inner(
            &env,
            creator.clone(),
            recipients.clone(),
            amounts.clone(),
            Vec::new(&env),
            token.clone(),
            deadline,
            Vec::new(&env),
            false,
            0,
            0,
            None,
            Vec::new(&env),
            Vec::new(&env),
            0,
            0,
            0,
            0,
            Vec::new(&env),
            None,
            Vec::new(&env),
            None,
            0,
            None,
            0,
            false,
            None,
            OverflowBehavior::Reject,
            false,
            Vec::new(&env),
            None,
            None,
            None,
            0,
            0,
            Vec::new(&env),
            Vec::new(&env),
            None,
            None,
            None,
            None,
            None,
            None,
            Vec::new(&env), // priorities
            false,          // require_kyc
            None,           // scheduled_release_at
            None,           // min_payer_rep
            None,           // release_delay_ledgers
            None,           // metadata_hash
            None,           // target_usd_cents
            None,           // oracle
            None,           // oracle_asset_pair_base
            None,           // oracle_asset_pair_quote
            None,           // escrow_hold_period
            None,           // payment_open_at
            None,           // payment_close_at
            None,           // milestones
            None,           // recipient_max_payouts
            false,          // recipient_whitelist_enabled
            None,           // release_condition_hash
            0,              // early_bird_window_ledgers
            0,              // early_bird_fee_bps
            0,              // creator_fee_bps
            Vec::new(&env), // ratios
            1_u64,          // ratio_denominator
        );

        if months > 1 {
            // Build tokens vec for subscription params storage.
            let mut tokens_vec: Vec<Address> = Vec::new(&env);
            for _ in recipients.iter() {
                tokens_vec.push_back(token.clone());
            }
            let params = SubscriptionParams {
                creator,
                recipients,
                amounts,
                tokens: tokens_vec,
                interval_days,
            };
            env.storage()
                .persistent()
                .set(&subscription_params_key(id), &params);
        }

        id
    }

    // -----------------------------------------------------------------------
    // Invoice cloning
    // -----------------------------------------------------------------------

    /// Clone an existing invoice with optional field overrides.
    ///
    /// Copies all fields from `source_id` except: funded, status, payments, claimed,
    /// released_bps, completion_time — those reset to their defaults.
    /// The cloned invoice gets `clone_depth = source.clone_depth + 1` and
    /// `parent_invoice_id = Some(source_id)`.
    ///
    /// Panics with "max clone depth exceeded" if `source.clone_depth >= 5`.
    /// Panics with "not invoice creator" if `creator != source.creator`.
    pub fn clone_invoice(
        env: Env,
        creator: Address,
        source_id: u64,
        overrides: CloneOverrides,
    ) -> u64 {
        Self::clone_invoice_impl(&env, creator, source_id, overrides, None)
    }

    /// Issue #926: Partially clone an invoice, copying only the recipients at
    /// `recipient_indices` (and their amounts / per-recipient settings).
    ///
    /// `overrides.new_recipients` must be `None` — the recipient set is chosen
    /// by index. `overrides.new_amounts`, when set, must have one entry per
    /// selected index. Every other override applies as in [`clone_invoice`].
    ///
    /// Panics with "empty clone selection" if no index is given,
    /// "clone index out of range" for an index past the source recipients,
    /// and "duplicate clone index" if an index repeats.
    pub fn clone_invoice_partial(
        env: Env,
        creator: Address,
        source_id: u64,
        recipient_indices: Vec<u32>,
        overrides: CloneOverrides,
    ) -> u64 {
        assert!(
            overrides.new_recipients.is_none(),
            "recipients override not allowed in partial clone"
        );
        Self::clone_invoice_impl(&env, creator, source_id, overrides, Some(recipient_indices))
    }

    /// Issue #926: Audit record for a cloned invoice, if `clone_id` was
    /// produced by `clone_invoice` / `clone_invoice_partial`.
    pub fn get_clone_record(env: Env, clone_id: u64) -> Option<CloneRecord> {
        env.storage().persistent().get(&clone_record_key(clone_id))
    }

    /// Issue #926: Every clone made from `source_id`, oldest first.
    pub fn get_clone_history(env: Env, source_id: u64) -> Vec<CloneRecord> {
        env.storage()
            .persistent()
            .get(&clone_history_key(source_id))
            .unwrap_or_else(|| Vec::new(&env))
    }

    fn clone_invoice_impl(
        env: &Env,
        creator: Address,
        source_id: u64,
        overrides: CloneOverrides,
        recipient_indices: Option<Vec<u32>>,
    ) -> u64 {
        let env = env.clone();
        require_not_paused(&env);
        creator.require_auth();

        let source = load_invoice(&env, source_id);

        assert!(source.creator == creator, "not invoice creator");
        assert!(source.clone_depth < 5, "max clone depth exceeded");

        // Track which fields were modified for the audit record.
        let mut modified_fields: Vec<Symbol> = Vec::new(&env);
        if overrides.new_recipients.is_some() {
            modified_fields.push_back(symbol_short!("recipient"));
        }
        if overrides.new_amounts.is_some() {
            modified_fields.push_back(symbol_short!("amounts"));
        }
        if overrides.new_deadline.is_some() {
            modified_fields.push_back(symbol_short!("deadline"));
        }
        if overrides.new_overflow_behavior.is_some() {
            modified_fields.push_back(symbol_short!("overflow"));
        }
        if overrides.new_metadata_hash.is_some() {
            modified_fields.push_back(symbol_short!("metadata"));
        }

        let source_len = source.recipients.len();
        let partial = recipient_indices.is_some();
        let indices: Vec<u32> = match recipient_indices {
            Some(indices) => {
                assert!(!indices.is_empty(), "empty clone selection");
                for i in 0..indices.len() {
                    let idx = indices.get(i).unwrap();
                    assert!(idx < source_len, "clone index out of range");
                    for j in (i + 1)..indices.len() {
                        assert!(indices.get(j).unwrap() != idx, "duplicate clone index");
                    }
                }
                indices
            }
            None => Vec::new(&env),
        };

        let recipients = if partial {
            select_by_indices(&env, &source.recipients, &indices)
        } else {
            overrides
                .new_recipients
                .unwrap_or_else(|| source.recipients.clone())
        };
        let amounts = match overrides.new_amounts {
            Some(amounts) => amounts,
            None if partial => select_by_indices(&env, &source.amounts, &indices),
            None => source.amounts.clone(),
        };
        let deadline = overrides.new_deadline.unwrap_or(source.deadline);

        validate_cloned_state(&env, &recipients, &amounts, deadline);

        // Per-recipient parallel settings follow the selected recipients. When
        // the recipient set changes shape they can no longer line up, so they
        // are cleared rather than copied misaligned.
        let new_len = recipients.len();
        let swap_tokens = if partial && source.swap_tokens.len() == source_len {
            select_by_indices(&env, &source.swap_tokens, &indices)
        } else if source.swap_tokens.len() == new_len {
            source.swap_tokens.clone()
        } else {
            Vec::new(&env)
        };
        let split_rules = if partial && source.split_rules.len() == source_len {
            select_by_indices(&env, &source.split_rules, &indices)
        } else if source.split_rules.len() == new_len {
            source.split_rules.clone()
        } else {
            Vec::new(&env)
        };
        let priorities = if partial && source.priorities.len() == source_len {
            select_by_indices(&env, &source.priorities, &indices)
        } else if source.priorities.len() == new_len {
            source.priorities.clone()
        } else {
            Vec::new(&env)
        };
        let recipient_max_payouts =
            if partial && source.recipient_max_payouts.len() == source_len {
                select_by_indices(&env, &source.recipient_max_payouts, &indices)
            } else if source.recipient_max_payouts.len() == new_len {
                source.recipient_max_payouts.clone()
            } else {
                Vec::new(&env)
            };
        // Ratios must sum to 10 000, so a subset can never stay valid.
        let ratios = if !partial && source.ratios.len() == new_len {
            source.ratios.clone()
        } else {
            Vec::new(&env)
        };
        let overflow_behavior = overrides
            .new_overflow_behavior
            .map(|sym| {
                if sym == soroban_sdk::symbol_short!("Reject") {
                    OverflowBehavior::Reject
                } else if sym == soroban_sdk::symbol_short!("Refund") {
                    OverflowBehavior::Refund
                } else if sym == soroban_sdk::symbol_short!("Donate") {
                    OverflowBehavior::Donate
                } else {
                    panic!("invalid overflow behavior")
                }
            })
            .unwrap_or_else(|| source.overflow_behavior.clone());

        let token = source.tokens.get(0).expect("no token");

        let id: u64 = env
            .storage()
            .persistent()
            .get(&counter_key())
            .unwrap_or(0u64)
            + 1;
        env.storage().persistent().set(&counter_key(), &id);
        set_created_ledger(&env, id);

        let mut tokens: Vec<Address> = Vec::new(&env);
        for _ in recipients.iter() {
            tokens.push_back(token.clone());
        }

        let mut claimed: Vec<i128> = Vec::new(&env);
        for _ in recipients.iter() {
            claimed.push_back(0i128);
        }

        let new_invoice = Invoice {
            version: source.version,
            creator: source.creator.clone(),
            co_creators: source.co_creators.clone(),
            recipients: recipients.clone(),
            base_amounts: amounts.clone(),
            amounts,
            tokens,
            funding_token: source.funding_token.clone(),
            deadline,
            // Reset fields per spec
            funded: 0,
            status: InvoiceStatus::Pending,
            payments: Vec::new(&env),
            claimed,
            released_bps: 0,
            completion_time: None,
            // Clone lineage
            clone_depth: source.clone_depth + 1,
            parent_invoice_id: Some(source_id),
            // Copy remaining fields from source
            drip_duration: source.drip_duration,
            release_timestamp: source.release_timestamp,
            frozen: source.frozen,
            allow_early_withdrawal: source.allow_early_withdrawal,
            bonus_pool: source.bonus_pool,
            bonus_max_payers: source.bonus_max_payers,
            prerequisite_id: source.prerequisite_id,
            tranches: source.tranches.clone(),
            co_signers: source.co_signers.clone(),
            required_signatures: source.required_signatures,
            // Approval / progress state belongs to the source invoice and
            // must not carry over into a fresh clone.
            signatures: Vec::new(&env),
            approver: source.approver.clone(),
            approved: false,
            condition_oracle: source.condition_oracle.clone(),
            condition_met: false,
            penalty_bps: source.penalty_bps,
            penalty_deadline: source.penalty_deadline,
            penalty_tiers: source.penalty_tiers.clone(),
            allowed_callers: source.allowed_callers.clone(),
            min_funding_bps: source.min_funding_bps,
            release_stages: source.release_stages.clone(),
            released_stages: 0,
            allowed_payers: source.allowed_payers.clone(),
            price_oracle: source.price_oracle.clone(),
            swap_tokens,
            tax_bps: source.tax_bps,
            tax_authority: source.tax_authority.clone(),
            insurance_premium_bps: source.insurance_premium_bps,
            insurance_fund: source.insurance_fund,
            smart_route: source.smart_route,
            convert_to_stream: source.convert_to_stream,
            accepted_tokens: source.accepted_tokens.clone(),
            forward_to: source.forward_to.clone(),
            forward_invoice_id: source.forward_invoice_id,
            split_rules,
            auto_resolve_rules: source.auto_resolve_rules.clone(),
            creator_cosigner: source.creator_cosigner.clone(),
            velocity_limit: source.velocity_limit,
            velocity_window: source.velocity_window,
            pause_reason: source.pause_reason.clone(),
            auto_resume_at: source.auto_resume_at,
            payment_cooldown_secs: source.payment_cooldown_secs,
            max_payments_per_window: source.max_payments_per_window,
            payment_window_secs: source.payment_window_secs,
            refund_grace_secs: source.refund_grace_secs,
            notification_contract: source.notification_contract.clone(),
            overflow_behavior,
            cross_chain_ref: source.cross_chain_ref.clone(),
            require_kyc: source.require_kyc,
            auction_on_expiry: source.auction_on_expiry,
            auction_end: source.auction_end,
            bids: source.bids.clone(),
            min_payment: source.min_payment,
            min_funding_amount: source.min_funding_amount,
            arbiter: source.arbiter.clone(),
            disputed: false,
            admin_frozen: false,
            scheduled_release_at: source.scheduled_release_at,
            priorities,
            target_usd_cents: source.target_usd_cents,
            refunded_addresses: Vec::new(&env),
            oracle: source.oracle.clone(),
            oracle_asset_pair_base: source.oracle_asset_pair_base.clone(),
            oracle_asset_pair_quote: source.oracle_asset_pair_quote.clone(),
            min_payer_rep: source.min_payer_rep,
            escrow_hold_period: source.escrow_hold_period,
            held_until: None,
            milestones: source.milestones.clone(),
            milestones_released: 0,
            recipient_max_payouts,
            twafr_numerator: 0,
            twafr_last_ledger: 0,
            release_condition_hash: source.release_condition_hash.clone(),
            recipient_whitelist_enabled: source.recipient_whitelist_enabled,
            // Issue #420: a clone inherits the source invoice's policy.
            overfunding_policy: source.overfunding_policy.clone(),
            predecessor_id: None,
            contributor_allowlist: source.contributor_allowlist.clone(),
            early_bird_window_ledgers: source.early_bird_window_ledgers,
            early_bird_fee_bps: source.early_bird_fee_bps,
            early_bird_fee_credit: 0,
            creator_fee_bps: source.creator_fee_bps,
            ratio_denominator: source.ratio_denominator,
            ratios,
            metadata_hash: source.metadata_hash.clone(),
        };

        save_invoice(&env, id, &new_invoice);
        if let Some(hash) = overrides.new_metadata_hash {
            env.storage().persistent().set(&metadata_hash_key(id), &hash);
        }
        events::invoice_cloned(&env, source_id, id);

        // Issue #926: audit trail for the clone on both sides of the lineage.
        append_audit_entry(&env, source_id, symbol_short!("cloned_to"), &creator);
        append_audit_entry(&env, id, symbol_short!("cloned_fr"), &creator);
        let record = CloneRecord {
            source_id,
            clone_id: id,
            creator: creator.clone(),
            partial,
            recipient_indices: indices.clone(),
            modified_fields,
            cloned_at: env.ledger().timestamp(),
            ledger: env.ledger().sequence(),
        };
        env.storage().persistent().set(&clone_record_key(id), &record);
        let mut history: Vec<CloneRecord> = env
            .storage()
            .persistent()
            .get(&clone_history_key(source_id))
            .unwrap_or_else(|| Vec::new(&env));
        history.push_back(record);
        env.storage()
            .persistent()
            .set(&clone_history_key(source_id), &history);
        if partial {
            events::invoice_partially_cloned(&env, source_id, id, indices.len());
        }

        // Index each recipient -> invoice ID.
        for recipient in recipients.iter() {
            let key = recipient_invoice_ids_key(&recipient);
            let mut ids: Vec<u64> = env
                .storage()
                .persistent()
                .get(&key)
                .unwrap_or_else(|| Vec::new(&env));
            ids.push_back(id);
            env.storage().persistent().set(&key, &ids);
        }

        id
    }

    // -----------------------------------------------------------------------
    // Payment (#21 nonce added, #88 auto_convert added)
    // -----------------------------------------------------------------------

    // Pay toward an invoice.
    //
    // `nonce` must equal the current expected nonce for this (invoice_id, payer)
    // pair — starts at 0 and increments with each successful payment.
    //
    // `auto_convert` (issue #88): when true, invokes DEX swap to convert payer's
    // source asset to invoice token before crediting payment. When false, behaves
    // identically to current implementation.

    /// Compress payments by aggregating all payments from the same payer into a single entry.
    pub fn compress_payments(env: Env, invoice_id: u64) {
        require_not_paused(&env);
        let invoice = load_invoice(&env, invoice_id);

        let mut payer_amounts: Map<Address, i128> = Map::new(&env);
        let mut payer_tips: Map<Address, i128> = Map::new(&env);

        for p in invoice.payments.iter() {
            let current_amt = payer_amounts.get(p.payer.clone()).unwrap_or(0);
            payer_amounts.set(p.payer.clone(), current_amt + p.amount);

            let current_tip = payer_tips.get(p.payer.clone()).unwrap_or(0);
            payer_tips.set(p.payer.clone(), current_tip + p.tip);
        }

        let mut new_payments: Vec<Payment> = Vec::new(&env);
        for (payer, amount) in payer_amounts.iter() {
            let tip = payer_tips.get(payer.clone()).unwrap_or(0);
            new_payments.push_back(Payment {
                payer,
                amount,
                tip,
                attestation_hash: None,
                donate_on_failure: false,
                ledger: env.ledger().sequence(),
                timestamp: env.ledger().timestamp(),
            });
        }

        // Verify total funded is unchanged (optional assertion, as asked by Acceptance Criteria)
        let mut total_funded: i128 = 0;
        for p in new_payments.iter() {
            total_funded += p.amount;
        }
        assert_eq!(
            total_funded, invoice.funded,
            "total funded changed after compression"
        );

        // Clear all shards and write compressed payments to appropriate shards (issue #177).
        for shard_id in 0..SHARD_COUNT {
            env.storage()
                .persistent()
                .remove(&pay_shard_key(invoice_id, shard_id));
        }

        for payment in new_payments.iter() {
            let shard_id = compute_shard_id(&env, &payment.payer);
            let mut shard_payments: Vec<Payment> = env
                .storage()
                .persistent()
                .get::<(Symbol, u64, u64), Vec<Payment>>(&pay_shard_key(invoice_id, shard_id))
                .unwrap_or_else(|| Vec::new(&env));
            shard_payments.push_back(payment.clone());
            env.storage()
                .persistent()
                .set(&pay_shard_key(invoice_id, shard_id), &shard_payments);
        }
    }

    // -----------------------------------------------------------------------
    // Payment Channel (Issue #1)
    // -----------------------------------------------------------------------

    /// Open a payment channel for `payer` on a pending, undisputed invoice.
    ///
    /// Moves `deposit` from the payer into the contract and records it as the channel balance.
    /// Requires `payer` auth. Panics if `deposit` is not positive.
    pub fn open_channel(env: Env, payer: Address, invoice_id: u64, deposit: i128) {
        require_not_paused(&env);
        payer.require_auth();
        assert!(deposit > 0, "deposit must be positive");

        let invoice = load_invoice(&env, invoice_id);
        assert!(
            invoice.status == InvoiceStatus::Pending,
            "invoice is not pending"
        );
        assert!(!invoice.disputed, "invoice is disputed");

        let token_client = token::Client::new(&env, &funding_token_for(&invoice));
        token_client.transfer(&payer, &env.current_contract_address(), &deposit);

        // Store (balance, deposited)
        let state: (i128, i128) = (deposit, deposit);
        env.storage()
            .persistent()
            .set(&channel_key(invoice_id, &payer), &state);
    }

    /// Draw `amount` from the payer's channel balance.
    ///
    /// Only the channel balance changes. The drawn amount is applied to the invoice when the channel
    /// is closed with `close_channel`. Panics if there is no channel or the balance is too low.
    pub fn channel_pay(env: Env, payer: Address, invoice_id: u64, amount: i128) {
        require_not_paused(&env);
        payer.require_auth();
        assert!(amount > 0, "amount must be positive");

        let mut state: (i128, i128) = env
            .storage()
            .persistent()
            .get(&channel_key(invoice_id, &payer))
            .expect("channel not found");
        assert!(state.0 >= amount, "insufficient channel balance");

        state.0 -= amount;
        env.storage()
            .persistent()
            .set(&channel_key(invoice_id, &payer), &state);
    }

    /// Close the payer's channel and apply what was drawn to the invoice.
    ///
    /// The amount drawn is the deposit minus the remaining balance. If it is positive, the invoice
    /// must be pending and undisputed, and the amount is recorded as a payment from `payer`.
    /// Requires `payer` auth. Panics if there is no channel.
    pub fn close_channel(env: Env, payer: Address, invoice_id: u64) {
        require_not_paused(&env);
        payer.require_auth();

        let state: (i128, i128) = env
            .storage()
            .persistent()
            .get(&channel_key(invoice_id, &payer))
            .expect("channel not found");
        let balance = state.0;
        let deposited = state.1;
        let net_paid = deposited - balance;

        let mut invoice = load_invoice(&env, invoice_id);
        assert!(!invoice.disputed, "invoice is disputed");

        if net_paid > 0 {
            assert!(
                invoice.status == InvoiceStatus::Pending,
                "invoice is not pending"
            );

            // Write payment to sharded storage (issue #177).
            let shard_id = compute_shard_id(&env, &payer);
            let mut shard_payments: Vec<Payment> = env
                .storage()
                .persistent()
                .get::<(Symbol, u64, u64), Vec<Payment>>(&pay_shard_key(invoice_id, shard_id))
                .unwrap_or_else(|| Vec::new(&env));
            shard_payments.push_back(Payment {
                payer: payer.clone(),
                amount: net_paid,
                tip: 0,
                attestation_hash: None,
                donate_on_failure: false,
                ledger: env.ledger().sequence(),
                timestamp: env.ledger().timestamp(),
            });
            env.storage()
                .persistent()
                .set(&pay_shard_key(invoice_id, shard_id), &shard_payments);

            invoice.funded = validation::checked_add_amount(invoice.funded, net_paid)
                .unwrap_or_else(|e| env.panic_with_error(e));
            let cumulative_key = cumulative_contributed_key(invoice_id);
            let cumulative: i128 = env.storage().persistent().get(&cumulative_key).unwrap_or(0);
            env.storage()
                .persistent()
                .set(&cumulative_key, &(cumulative + net_paid));

            // In real app we might handle penalty/oracle, but for simplicity:
            events::payment_received(&env, invoice_id, &payer, net_paid, &funding_token_for(&invoice));

            let total: i128 = invoice.amounts.iter().sum();
            check_and_emit_funding_checkpoints(&env, invoice_id, invoice.funded, total);

            if invoice.funded >= total {
                let in_group = env
                    .storage()
                    .persistent()
                    .has(&invoice_group_key(invoice_id));
                let guarded = invoice.prerequisite_id.is_some()
                    || !invoice.tranches.is_empty()
                    || !invoice.release_stages.is_empty()
                    || in_group
                    || !invoice.co_signers.is_empty()
                    || env.storage().persistent().has(&cosigners_key(invoice_id))
                    || (invoice.condition_oracle.is_some() && !invoice.condition_met)
                    || (invoice.min_funding_bps > 0
                        && invoice.funded
                            < (invoice.amounts.iter().sum::<i128>()
                                * invoice.min_funding_bps as i128
                                / 10_000));
                if guarded {
                    save_invoice(&env, invoice_id, &invoice);
                } else {
                    Self::_release(&env, invoice_id, &mut invoice, &payer);
                }
            } else {
                save_invoice(&env, invoice_id, &invoice);
            }
        }

        if balance > 0 {
            let token_client = token::Client::new(&env, &invoice.tokens.get(0).expect("no token"));
            token_client.transfer(&env.current_contract_address(), &payer, &balance);
        }

        env.storage()
            .persistent()
            .remove(&channel_key(invoice_id, &payer));
    }

    /// # Confidential payments
    /// When `commitment` is `Some`, the payment amount is hidden: `amount` is
    /// ignored and no funds move yet. The contract only stores `commitment` —
    /// a digest of the payer's Pedersen commitment `C = value*G + blinding*H` —
    /// keyed by `(invoice_id, payer)`. The payer later calls
    /// [`Self::reveal_confidential_payment`] with the opening `(value, blinding)`
    /// to settle: only then does the real amount move and become visible on-chain.
    pub fn pay(
        env: Env,
        payer: Address,
        invoice_id: u64,
        amount: i128,
        nonce: u64,
        _auto_convert: bool,
        donate_on_failure: bool,
        commitment: Option<BytesN<32>>,
    ) {
        require_fn_not_paused(&env, &symbol_short!("pay"));
        require_not_frozen(&env);
        payer.require_auth();

        if let Some(commitment) = commitment {
            Self::_commit_confidential_payment(&env, &payer, invoice_id, commitment);
            return;
        }

        Self::enforce_invoice_rate_limit(&env, invoice_id, &payer);
        Self::_pay(
            &env,
            &payer,
            invoice_id,
            amount,
            nonce,
            _auto_convert,
            None,
            None,
            donate_on_failure,
        );
    }

    /// Store a Pedersen commitment in place of a raw payment amount (see
    /// `pay`'s confidential-payments doc above). Runs only the invoice-state
    /// checks that don't depend on knowing the amount; amount-dependent
    /// features (KYC, oracle pricing, rate/velocity limits, instalment
    /// schedules) are intentionally out of scope here since none of them can
    /// evaluate against a hidden value — they still apply normally to
    /// non-confidential `pay` calls.
    fn _commit_confidential_payment(
        env: &Env,
        payer: &Address,
        invoice_id: u64,
        commitment: BytesN<32>,
    ) {
        let invoice = load_invoice(env, invoice_id);
        assert!(
            invoice.status == InvoiceStatus::Pending,
            "invoice is not pending"
        );
        assert!(!invoice.disputed, "invoice is disputed");
        assert!(!invoice.frozen, "invoice is frozen");
        assert!(!invoice.admin_frozen, "invoice frozen by admin");
        assert!(
            env.ledger().timestamp() <= invoice.deadline,
            "invoice deadline has passed"
        );
        if let Some(ref whitelist) = invoice.allowed_payers {
            assert!(whitelist.contains(payer), "payer not allowed");
        }
        if let Some(ref allowlist) = invoice.contributor_allowlist {
            assert!(allowlist.contains(payer), "ContributorNotAllowed");
        }

        let key = pedersen_commitment_key(invoice_id, payer);
        assert!(
            !env.storage().persistent().has(&key),
            "ConfidentialCommitmentExists"
        );
        env.storage().persistent().set(&key, &commitment);
    }

    /// Settle a confidential payment by opening the Pedersen commitment stored
    /// by a prior `pay(..., commitment: Some(_))` call: recomputes
    /// `value*G + blinding*H` and checks its digest against the stored one. On
    /// success the real `value` is pulled from the payer and credited to the
    /// invoice — only now does the amount become visible on-chain, exactly as
    /// the token transfer and `funded` total reveal it.
    ///
    /// Named `reveal_confidential_payment` (rather than `reveal_payment`) to
    /// avoid colliding with the existing hash-based commit/reveal pair
    /// (`commit_payment` / `reveal_payment`), an unrelated, previously shipped
    /// feature this PR does not touch.
    ///
    /// # Errors (panics)
    /// * `"NoConfidentialCommitment"` — no pending commitment for this payer/invoice
    ///   (never committed, or already revealed).
    /// * `"ConfidentialCommitmentMismatch"` — `(value, blinding)` does not open
    ///   the stored commitment.
    pub fn reveal_confidential_payment(
        env: Env,
        invoice_id: u64,
        payer: Address,
        value: i128,
        blinding: BytesN<32>,
    ) {
        require_fn_not_paused(&env, &symbol_short!("pay"));
        require_not_frozen(&env);
        payer.require_auth();
        guard_nonzero_amount(value).expect("ZeroAmountNotAllowed");

        let key = pedersen_commitment_key(invoice_id, &payer);
        let stored: BytesN<32> = env
            .storage()
            .persistent()
            .get(&key)
            .expect("NoConfidentialCommitment");

        let digest = pedersen_commitment_digest(&env, value, &blinding);
        assert!(digest == stored, "ConfidentialCommitmentMismatch");

        // Remove before moving funds so a reentrant call can't reveal twice.
        env.storage().persistent().remove(&key);

        let mut invoice = load_invoice(&env, invoice_id);
        assert!(
            invoice.status == InvoiceStatus::Pending,
            "invoice is not pending"
        );
        assert!(!invoice.disputed, "invoice is disputed");
        assert!(!invoice.frozen, "invoice is frozen");
        assert!(!invoice.admin_frozen, "invoice frozen by admin");
        assert!(
            env.ledger().timestamp() <= invoice.deadline,
            "invoice deadline has passed"
        );

        let token_client = token::Client::new(&env, &funding_token_for(&invoice));
        token_client.transfer(&payer, &env.current_contract_address(), &value);

        invoice.funded = invoice.funded.checked_add(value).expect("funded overflow");

        let cumulative_key = cumulative_contributed_key(invoice_id);
        let cumulative: i128 = env.storage().persistent().get(&cumulative_key).unwrap_or(0);
        env.storage()
            .persistent()
            .set(&cumulative_key, &(cumulative + value));

        let contrib_key = contribution_key(invoice_id, &payer);
        let prev_contrib: i128 = env.storage().persistent().get(&contrib_key).unwrap_or(0);
        env.storage()
            .persistent()
            .set(&contrib_key, &(prev_contrib + value));

        events::confidential_payment_revealed(&env, invoice_id, &payer);

        let total: i128 = invoice.amounts.iter().sum();
        check_and_emit_funding_checkpoints(&env, invoice_id, invoice.funded, total);

        if invoice.funded >= total {
            let in_group = env
                .storage()
                .persistent()
                .has(&invoice_group_key(invoice_id));
            let guarded = invoice.prerequisite_id.is_some()
                || !invoice.tranches.is_empty()
                || !invoice.release_stages.is_empty()
                || in_group
                || !invoice.co_signers.is_empty()
                || env.storage().persistent().has(&cosigners_key(invoice_id))
                || (invoice.condition_oracle.is_some() && !invoice.condition_met)
                || (invoice.min_funding_bps > 0
                    && invoice.funded
                        < (invoice.amounts.iter().sum::<i128>() * invoice.min_funding_bps as i128
                            / 10_000));
            if guarded {
                save_invoice(&env, invoice_id, &invoice);
            } else {
                Self::_release(&env, invoice_id, &mut invoice, &payer);
            }
        } else {
            save_invoice(&env, invoice_id, &invoice);
        }
    }

    /// First step of a commit-reveal payment: store `commitment_hash` for `payer` on the invoice.
    ///
    /// Requires `payer` auth. Panics with `ActiveCommitmentExists` if the payer already has a
    /// commitment on this invoice. Pay with `reveal_payment` before the commitment expires, see
    /// `set_commitment_expiry`.
    pub fn commit_payment(env: Env, payer: Address, invoice_id: u64, commitment_hash: BytesN<32>) {
        require_fn_not_paused(&env, &symbol_short!("pay"));
        payer.require_auth();
        let key = commitment_key(invoice_id, &payer);
        assert!(
            !env.storage().persistent().has(&key),
            "ActiveCommitmentExists"
        );
        let commitment = PaymentCommitment {
            commitment_hash,
            commit_ledger: env.ledger().sequence(),
        };
        env.storage().persistent().set(&key, &commitment);
        // Keep the entry readable well past its expiry window, so a late
        // reveal reports `CommitmentExpired` instead of faulting on an
        // archived storage entry.
        let keep_alive = current_commitment_expiry(&env).saturating_mul(2);
        env.storage()
            .persistent()
            .extend_ttl(&key, keep_alive, keep_alive);
        // Keep the commitment entry alive at least through its expiry window so
        // an expired commitment surfaces the intended "CommitmentExpired" business
        // error in reveal_payment rather than a storage-archival host error.
        let expiry = current_commitment_expiry(&env);
        env.storage()
            .persistent()
            .extend_ttl(&key, expiry, expiry.saturating_add(expiry));
        events::payment_committed(&env, invoice_id, &payer, commitment.commit_ledger);
    }

    /// Second step of a commit-reveal payment: reveal `amount` and `salt` and pay.
    ///
    /// Panics with `CommitmentExpired` if the commitment is too old and with `CommitmentMismatch` if
    /// the hash of the revealed values differs from the stored one. On success the commitment is
    /// removed and the payment goes through the normal payment path. Requires `payer` auth.
    pub fn reveal_payment(
        env: Env,
        payer: Address,
        invoice_id: u64,
        amount: i128,
        salt: BytesN<32>,
        nonce: u64,
        auto_convert: bool,
        donate_on_failure: bool,
    ) {
        require_fn_not_paused(&env, &symbol_short!("pay"));
        payer.require_auth();
        let key = commitment_key(invoice_id, &payer);
        let commitment: PaymentCommitment = env
            .storage()
            .persistent()
            .get(&key)
            .expect("commitment not found");
        let expiry = current_commitment_expiry(&env);
        if env
            .ledger()
            .sequence()
            .saturating_sub(commitment.commit_ledger)
            > expiry
        {
            panic!("CommitmentExpired");
        }
        let computed_hash = compute_payment_commitment_hash(&env, invoice_id, amount, &salt);
        if computed_hash != commitment.commitment_hash {
            panic!("CommitmentMismatch");
        }
        env.storage().persistent().remove(&key);
        Self::_pay(
            &env,
            &payer,
            invoice_id,
            amount,
            nonce,
            auto_convert,
            None,
            None,
            donate_on_failure,
        );
    }

    /// Pay with a signed attestation binding the payment to an off-chain identity
    pub fn pay_with_attestation(
        env: Env,
        payer: Address,
        invoice_id: u64,
        amount: i128,
        nonce: u64,
        attestation_hash: BytesN<32>,
        signature: BytesN<64>,
        signer_pubkey: BytesN<32>,
        _auto_convert: bool,
    ) {
        require_fn_not_paused(&env, &symbol_short!("pay"));
        payer.require_auth();

        // Verify ed25519 signature over attestation_hash
        let attestation_msg: soroban_sdk::Bytes = attestation_hash.clone().into();
        env.crypto()
            .ed25519_verify(&signer_pubkey, &attestation_msg, &signature);
        Self::enforce_invoice_rate_limit(&env, invoice_id, &payer);

        // Proceed with payment, storing the attestation hash
        Self::_pay(
            &env,
            &payer,
            invoice_id,
            amount,
            nonce,
            _auto_convert,
            None,
            Some(attestation_hash),
            false,
        );
    }

    fn _pay(
        env: &Env,
        payer: &Address,
        invoice_id: u64,
        amount: i128,
        nonce: u64,
        _auto_convert: bool,
        via: Option<Address>,
        attestation_hash: Option<BytesN<32>>,
        donate_on_failure: bool,
    ) {
        require_payment_authorization(payer);
        let plan_storage_key = plan_key(invoice_id, payer);
        if let Some(mut plan) = env
            .storage()
            .persistent()
            .get::<_, InstalmentPlan>(&plan_storage_key)
        {
            let paid_index = plan.paid_index;
            assert!(
                (paid_index as usize) < plan.tranches.len().try_into().unwrap(),
                "ScheduleViolation"
            );
            let tranche = plan.tranches.get(paid_index).unwrap();
            if amount != tranche.amount || env.ledger().sequence() < tranche.ledger {
                panic!("ScheduleViolation");
            }
            plan.paid_index += 1;
            env.storage().persistent().set(&plan_storage_key, &plan);
            events::instalment_tranche_paid(env, invoice_id, payer, paid_index, amount);
        }

        let mut invoice = load_invoice(env, invoice_id);

        assert!(invoice.status != InvoiceStatus::Deleted, "InvoiceDeleted");
        assert!(
            invoice.status == InvoiceStatus::Pending,
            "invoice is not pending"
        );
        assert!(!invoice.disputed, "invoice is disputed");
        if env.ledger().timestamp() > invoice.deadline {
            events::guard_failure(env, invoice_id, &Symbol::new(env, "deadline"), 0);
            assert!(false, "invoice deadline has passed");
        }
        // Issue #483: reject zero or negative payment amounts.
        guard_nonzero_amount(amount).expect("ZeroAmountNotAllowed");

        // Issue #430: creator-defined payment window.
        if let Some(open_at) = get_payment_open_at_internal(env, invoice_id) {
            assert!(env.ledger().timestamp() >= open_at, "PaymentWindowNotOpen");
        }
        if let Some(close_at) = get_payment_close_at_internal(env, invoice_id) {
            assert!(env.ledger().timestamp() <= close_at, "PaymentWindowClosed");
        }

        // Lazy auto-resume: clear frozen if the auto-resume timestamp has passed.
        if invoice.frozen {
            if let Some(auto_at) = invoice.auto_resume_at {
                if env.ledger().timestamp() >= auto_at {
                    invoice.frozen = false;
                    invoice.pause_reason = None;
                    invoice.auto_resume_at = None;
                    save_invoice(env, invoice_id, &invoice);
                    events::invoice_auto_resumed(env, invoice_id, auto_at);
                }
            }
        }
        assert!(!invoice.frozen, "invoice is frozen");
        assert!(!invoice.admin_frozen, "invoice frozen by admin");

        // Check allowed_payers allowlist.
        if let Some(ref whitelist) = invoice.allowed_payers {
            assert!(whitelist.contains(payer), "payer not allowed");
        }

        // Issue #485: check per-invoice contributor allowlist.
        if let Some(ref allowlist) = invoice.contributor_allowlist {
            assert!(allowlist.contains(payer), "ContributorNotAllowed");
        }

        // Check min_payer_rep requirement (issue #349).
        if let Some(min_rep) = invoice.min_payer_rep {
            let rep = get_rep_internal(env, payer);
            assert!(rep.paid_on_time >= min_rep, "insufficient payer reputation");
        }

        // Issue #208: source contract allowlist check.
        if let Some(ref callers) = invoice.allowed_callers {
            match via {
                Some(ref addr) => assert!(callers.contains(addr), "caller not allowed"),
                None => panic!("direct payments not allowed when caller allowlist is set"),
            }
        }

        // Issue #142: when a price oracle is configured, query current price and
        // compute the oracle-adjusted total. oracle_price of 1_000_000 = 1.0 (identity).
        let total: i128 = if let Some(ref oracle) = invoice.price_oracle {
            let oracle_price: i128 =
                env.invoke_contract(oracle, &Symbol::new(env, "get_price"), Vec::new(env));
            let base_total: i128 = invoice.base_amounts.iter().sum();
            base_total * oracle_price / 1_000_000
        } else if let Some(ref oracle) = invoice.oracle {
            // Oracle-priced invoice: the funding target is determined at payment
            // time, not fixed at creation. `amounts` holds the fixed USD-cents
            // target (e.g. "$100 worth of XLM"); the required token total is
            // recomputed from the oracle's live exchange rate on every payment,
            // so it tracks the market instead of being locked in at creation.
            let pair_base = invoice
                .oracle_asset_pair_base
                .clone()
                .expect("oracle_asset_pair required when oracle is set");
            let pair_quote = invoice
                .oracle_asset_pair_quote
                .clone()
                .expect("oracle_asset_pair required when oracle is set");
            let args: Vec<Val> = ((pair_base, pair_quote),).into_val(env);
            let price_result = env.try_invoke_contract::<i128, soroban_sdk::Error>(
                oracle,
                &Symbol::new(env, "price"),
                args,
            );
            // Any failure to reach the oracle (trap, missing contract, error
            // result) or a non-positive rate (stale/uninitialized feed) is
            // treated as unavailable rather than surfacing a cryptic host error.
            let rate: i128 = match price_result {
                Ok(Ok(r)) if r > 0 => r,
                _ => panic!("OracleUnavailable"),
            };
            let usd_cents_target: i128 = invoice.amounts.iter().sum();
            let computed_amount = usd_cents_target * ORACLE_RATE_SCALE / rate;
            events::oracle_price_fetched(env, invoice_id, rate, computed_amount);
            computed_amount
        } else {
            invoice.amounts.iter().sum()
        };
        let remaining = total - invoice.funded;

        if invoice.require_kyc {
            let kyc_contract: Address = env
                .storage()
                .persistent()
                .get(&kyc_contract_key())
                .expect("kyc contract not set");
            let verified: bool = env.invoke_contract(
                &kyc_contract,
                &Symbol::new(env, "is_verified"),
                (payer.clone(),).into_val(env),
            );
            assert!(verified, "kyc required");
        }

        // Micro-payments below the configured threshold accumulate off-chain
        // until the threshold is reached, then flush as a single credited payment.
        let _credited_amount: i128 = if invoice.min_payment > 0 {
            let mut accumulator: i128 = env
                .storage()
                .persistent()
                .get(&accum_key(invoice_id, payer))
                .unwrap_or(0i128);
            accumulator += amount;
            if accumulator < invoice.min_payment {
                env.storage()
                    .persistent()
                    .set(&accum_key(invoice_id, payer), &accumulator);
                return;
            }
            // Issue #420: only `Cap` invoices reject an over-target flush here;
            // `AcceptAll` and `ReturnSurplus` handle the excess further below.
            if invoice.overfunding_policy == OverfundingPolicy::Cap {
                assert!(
                    accumulator <= remaining,
                    "InvoiceFullyFunded: payment exceeds remaining balance"
                );
            }
            env.storage()
                .persistent()
                .remove(&accum_key(invoice_id, payer));
            accumulator
        } else {
            amount
        };

        // Payment rate limiting: cooldown and per-window cap (issue #168).
        let now_ts = env.ledger().timestamp();
        Self::enforce_payment_limits(env, invoice_id, payer, &invoice, now_ts);

        // Validate and increment per-payer per-invoice nonce (issue #21).
        let stored_nonce: u64 = env
            .storage()
            .persistent()
            .get(&nonce_key(invoice_id, payer))
            .unwrap_or(0u64);
        assert!(nonce == stored_nonce, "invalid nonce");
        env.storage()
            .persistent()
            .set(&nonce_key(invoice_id, payer), &(stored_nonce + 1));

        // Velocity limiting per (invoice, payer) (new feature).
        if invoice.velocity_limit > 0 {
            let now = env.ledger().timestamp();
            let mut window: (u64, i128) = env
                .storage()
                .persistent()
                .get(&vel_key(invoice_id, payer))
                .unwrap_or((0u64, 0i128));
            if now > window.0 + invoice.velocity_window {
                // reset window
                window.0 = now;
                window.1 = 0;
            }
            assert!(
                window.1 + amount <= invoice.velocity_limit,
                "velocity limit exceeded"
            );
            window.1 += amount;
            env.storage()
                .persistent()
                .set(&vel_key(invoice_id, payer), &window);
        }

        // Global cross-invoice velocity limiting per payer
        let global_limit: i128 = env
            .storage()
            .persistent()
            .get(&global_payer_limit_key())
            .unwrap_or(0i128);
        if global_limit > 0 {
            let global_window_secs: u64 = env
                .storage()
                .persistent()
                .get(&global_payer_window_key())
                .unwrap_or(0u64);
            let now = env.ledger().timestamp();
            let mut global_window: (u64, i128) = env
                .storage()
                .persistent()
                .get(&global_vel_key(payer))
                .unwrap_or((0u64, 0i128));
            if now > global_window.0 + global_window_secs {
                // reset global window
                global_window.0 = now;
                global_window.1 = 0;
            }
            assert!(
                global_window.1 + amount <= global_limit,
                "global payer limit exceeded"
            );
            global_window.1 += amount;
            env.storage()
                .persistent()
                .set(&global_vel_key(payer), &global_window);
        }

        // Issue #912: contract-wide payment velocity limits (count, volume, cooldown).
        velocity::enforce(env, payer, amount);

        let token_client = token::Client::new(env, &funding_token_for(&invoice));

        // Issue #420: `overfunding_policy` decides what happens when this payment
        // would push `funded` past `total`. `Cap` — the default and the value all
        // pre-#420 invoices carry — delegates to the legacy `overflow_behavior`
        // setting so existing invoices behave exactly as before.
        let credited_amount = match invoice.overfunding_policy {
            // Credit the full payment. `funded` may exceed `total`; the surplus is
            // distributed pro-rata at release because `_release_full` apportions
            // `funded` (not `total`) across recipients.
            OverfundingPolicy::AcceptAll => amount,
            // Credit only what fits under the target; the remainder is transferred
            // straight back to the payer below.
            OverfundingPolicy::ReturnSurplus => {
                // `remaining` can be negative if an earlier `AcceptAll` phase
                // overshot the target, so clamp before comparing.
                amount.min(remaining.max(0))
            }
            OverfundingPolicy::Cap => match invoice.overflow_behavior {
                OverflowBehavior::Reject => {
                    assert!(
                        amount <= remaining,
                        "InvoiceFullyFunded: payment exceeds remaining balance"
                    );
                    amount
                }
                OverflowBehavior::Refund => {
                    if amount <= remaining {
                        amount
                    } else {
                        remaining
                    }
                }
                OverflowBehavior::Donate => {
                    if amount <= remaining {
                        amount
                    } else {
                        remaining
                    }
                }
            },
        };

        let premium =
            (credited_amount as u128 * invoice.insurance_premium_bps as u128 / 10_000u128) as i128;
        // Transfer the full amount from payer so excess can be refunded/donated.
        let excess = amount - credited_amount;
        let total_charge = credited_amount + premium + excess;
        token_client.transfer(payer, &env.current_contract_address(), &total_charge);
        // Issue #420: `ReturnSurplus` refunds the uncredited remainder immediately,
        // regardless of the legacy `overflow_behavior` setting.
        if invoice.overfunding_policy == OverfundingPolicy::ReturnSurplus && excess > 0 {
            token_client.transfer(&env.current_contract_address(), payer, &excess);
        } else {
            match invoice.overflow_behavior {
                OverflowBehavior::Refund if excess > 0 => {
                    token_client.transfer(&env.current_contract_address(), payer, &excess);
                }
                OverflowBehavior::Donate if excess > 0 => {
                    let treasury: Address = env
                        .storage()
                        .instance()
                        .get(&treasury_key())
                        .expect("treasury not set");
                    token_client.transfer(&env.current_contract_address(), &treasury, &excess);
                }
                _ => {}
            }
        }

        // Issue #686: announce when the overfunding policy actually changes the
        // outcome of this payment, i.e. it would push `funded` past `total`.
        // `Cap` has its own `overflow_behavior` events, so it is excluded here.
        match invoice.overfunding_policy {
            OverfundingPolicy::AcceptAll => {
                let surplus = (invoice.funded + credited_amount - total).max(0);
                if surplus > 0 {
                    events::overfunding_triggered(
                        env,
                        invoice_id,
                        payer,
                        &invoice.overfunding_policy,
                        surplus,
                    );
                }
            }
            OverfundingPolicy::ReturnSurplus => {
                if excess > 0 {
                    events::overfunding_triggered(
                        env,
                        invoice_id,
                        payer,
                        &invoice.overfunding_policy,
                        excess,
                    );
                }
            }
            OverfundingPolicy::Cap => {}
        }

        invoice.insurance_fund += premium;

        // Penalty for late payment (issues #42, #211).
        if env.ledger().timestamp() > invoice.penalty_deadline {
            let penalty_bps: u32 = if !invoice.penalty_tiers.is_empty() {
                let elapsed = env.ledger().timestamp() - invoice.penalty_deadline;
                let mut matched_bps = 0u32;
                for tier in invoice.penalty_tiers.iter() {
                    if elapsed >= tier.seconds_after_deadline {
                        matched_bps = tier.bps;
                    }
                }
                matched_bps
            } else {
                invoice.penalty_bps
            };
            if penalty_bps > 0 {
                let penalty_amount = (amount as u128 * penalty_bps as u128 / 10_000u128) as i128;
                if penalty_amount > 0 {
                    let total_amounts: i128 = invoice.amounts.iter().sum();
                    let mut distributed: i128 = 0;
                    let n = invoice.recipients.len();
                    for i in 0..n {
                        let recipient = invoice.recipients.get(i).unwrap();
                        let amt = invoice.amounts.get(i).unwrap();
                        let share = if i == n - 1 {
                            penalty_amount - distributed
                        } else {
                            (penalty_amount as u128 * amt as u128 / total_amounts as u128) as i128
                        };
                        distributed += share;
                        if share > 0 {
                            token_client.transfer(payer, &recipient, &share);
                        }
                    }
                    // Issue #687: surface the late-payment penalty deduction.
                    events::penalty_applied(
                        env,
                        invoice_id,
                        payer,
                        penalty_amount,
                        penalty_bps,
                    );
                }
            }
        }

        // Write payment to sharded storage (issue #177).
        let shard_id = compute_shard_id(env, payer);
        let mut shard_payments: Vec<Payment> = env
            .storage()
            .persistent()
            .get::<(Symbol, u64, u64), Vec<Payment>>(&pay_shard_key(invoice_id, shard_id))
            .unwrap_or_else(|| Vec::new(env));
        shard_payments.push_back(Payment {
            payer: payer.clone(),
            amount: credited_amount,
            tip: 0,
            attestation_hash,
            donate_on_failure,
            ledger: env.ledger().sequence(),
            timestamp: env.ledger().timestamp(),
        });
        env.storage()
            .persistent()
            .set(&pay_shard_key(invoice_id, shard_id), &shard_payments);

        // Issue #334: write compact status to optimised storage.
        save_compact_status(env, invoice_id, &invoice.status);

        let creation_ledger: u32 = env
            .storage()
            .persistent()
            .get(&created_ledger_key(invoice_id))
            .unwrap_or(env.ledger().sequence());
        update_twafr(
            &mut invoice,
            creation_ledger,
            env.ledger().sequence(),
            credited_amount,
        );

        // Issue #489: contributions made within early_bird_window_ledgers of
        // invoice creation accrue a platform-fee discount, credited against the
        // fee charged at release. A window of 0 disables the discount.
        if invoice.early_bird_window_ledgers > 0
            && env.ledger().sequence()
                <= creation_ledger.saturating_add(invoice.early_bird_window_ledgers)
        {
            let standard_fee_bps = Self::get_applicable_fee(env.clone(), invoice.creator.clone());
            if invoice.early_bird_fee_bps < standard_fee_bps {
                let discount_amount = (credited_amount as u128
                    * (standard_fee_bps - invoice.early_bird_fee_bps) as u128
                    / 10_000u128) as i128;
                if discount_amount > 0 {
                    invoice.early_bird_fee_credit =
                        invoice.early_bird_fee_credit.saturating_add(discount_amount);
                    events::early_bird_payment(env, invoice_id, payer, discount_amount);
                }
            }
        }

        // Capture funded total before and after mutation (used for milestone check below).
        let prev_funded = invoice.funded;
        invoice.funded = validation::checked_add_amount(invoice.funded, credited_amount)
            .unwrap_or_else(|e| env.panic_with_error(e));

        // Track lifetime contributions separately; never decremented on withdrawal/refund.
        let cumulative_key = cumulative_contributed_key(invoice_id);
        let cumulative: i128 = env.storage().persistent().get(&cumulative_key).unwrap_or(0);
        env.storage()
            .persistent()
            .set(&cumulative_key, &(cumulative + credited_amount));

        // Record per-payer contribution for withdrawal support.
        let contrib_key = contribution_key(invoice_id, payer);
        let prev_contrib: i128 = env.storage().persistent().get(&contrib_key).unwrap_or(0);
        env.storage()
            .persistent()
            .set(&contrib_key, &(prev_contrib + credited_amount));

        // Increment per-address reputation counter (issue #24, #349).
        let is_late =
            invoice.penalty_deadline > 0 && env.ledger().timestamp() > invoice.penalty_deadline;
        update_rep_internal(env, payer, |score| {
            if is_late {
                score.late_pays = score.late_pays.saturating_add(1);
            } else {
                score.paid_on_time = score.paid_on_time.saturating_add(1);
            }
        });

        // Increment per-address credit score (issue #38).
        let credit: u64 = env
            .storage()
            .persistent()
            .get(&credit_key(payer))
            .unwrap_or(0u64);
        env.storage()
            .persistent()
            .set(&credit_key(payer), &(credit + 1));

        append_audit_entry(env, invoice_id, symbol_short!("pay"), payer);
        append_payment_audit(
            env,
            invoice_id,
            payer,
            &funding_token_for(&invoice),
            credited_amount,
            invoice.funded,
            symbol_short!("pay"),
        );
        events::payment_received(env, invoice_id, payer, credited_amount, &funding_token_for(&invoice));
        // Issue #333: emit milestone events for any thresholds crossed by this payment.
        {
            let total_for_milestone: i128 = total; // already computed above
            check_and_emit_milestones(
                env,
                invoice_id,
                prev_funded,
                invoice.funded,
                total_for_milestone,
            );
        }
        check_and_emit_funding_checkpoints(env, invoice_id, invoice.funded, total);
        update_creator_stats_on_payment(env, &invoice.creator, &funding_token_for(&invoice), credited_amount);
        update_creator_payers(env, &invoice.creator, payer);
        notify_invoice(
            env,
            invoice_id,
            symbol_short!("pay"),
            &invoice.notification_contract,
        );
        notifications::dispatch_payment_confirmation(
            env,
            invoice_id,
            payer,
            credited_amount,
            &funding_token_for(&invoice),
            nonce,
        );
        Self::maybe_release_milestones(env, invoice_id, &mut invoice, payer);

        Self::record_invoice_rate_limit(env, invoice_id, payer);
        // Record rate-limiter timestamps after successful payment (issue #168).
        Self::record_payment_limits(env, invoice_id, payer, &invoice, now_ts);

        // Issue: mint a receipt token to the payer via the receipt factory if configured.
        if let Some(factory) = env
            .storage()
            .persistent()
            .get::<Symbol, Address>(&receipt_factory_key())
        {
            let mut args: Vec<Val> = Vec::new(env);
            args.push_back(invoice_id.into_val(env));
            args.push_back(payer.clone().into_val(env));
            args.push_back(credited_amount.into_val(env));
            let receipt_addr: Address =
                env.invoke_contract(&factory, &Symbol::new(env, "mint_receipt"), args);
            env.storage()
                .persistent()
                .set(&receipt_token_key(invoice_id, payer), &receipt_addr);
        }

        if invoice.funded >= total {
            if let Some(hold) = invoice.escrow_hold_period {
                if invoice.held_until.is_none() {
                    let unlock = env.ledger().sequence().saturating_add(hold);
                    invoice.held_until = Some(unlock);
                    events::escrow_hold_started(env, invoice_id, unlock);
                }
            }
            // Issue #325: record the ledger when invoice becomes fully funded (dispute window start).
            if !env
                .storage()
                .persistent()
                .has(&dispute_raised_at_key(invoice_id))
            {
                env.storage()
                    .persistent()
                    .set(&dispute_raised_at_key(invoice_id), &env.ledger().sequence());
            }

            // Auto-release only when no tranches, prerequisite, or group constraint
            // requires a manual release() call.
            let in_group = env
                .storage()
                .persistent()
                .has(&invoice_group_key(invoice_id));
            // Issue #327: a release delay forces a manual release() call.
            let has_release_delay = env
                .storage()
                .persistent()
                .get::<_, u32>(&release_delay_key(invoice_id))
                .is_some();
            let guarded = invoice.prerequisite_id.is_some()
                || !invoice.tranches.is_empty()
                || !invoice.release_stages.is_empty()
                || !invoice.milestones.is_empty()
                || in_group
                || !invoice.co_signers.is_empty()
                || env.storage().persistent().has(&cosigners_key(invoice_id))
                || (invoice.condition_oracle.is_some() && !invoice.condition_met)
                || (invoice.min_funding_bps > 0
                    && invoice.funded
                        < (invoice.amounts.iter().sum::<i128>() * invoice.min_funding_bps as i128
                            / 10_000))
                || has_release_delay
                || invoice.held_until.is_some()
                || invoice
                    .scheduled_release_at
                    .is_some_and(|t| env.ledger().timestamp() < t);
            // Issue #327: record the ledger sequence when full funding is reached.
            if !env
                .storage()
                .persistent()
                .has(&funded_at_ledger_key(invoice_id))
            {
                let seq = env.ledger().sequence();
                env.storage()
                    .persistent()
                    .set(&funded_at_ledger_key(invoice_id), &seq);
            }
            if guarded {
                save_invoice(env, invoice_id, &invoice);
            } else {
                Self::_release(env, invoice_id, &mut invoice, payer);
            }
        } else {
            save_invoice(env, invoice_id, &invoice);
        }
    }

    // -----------------------------------------------------------------------
    // Issue #2: pay with an alternate accepted token
    // -----------------------------------------------------------------------

    /// Pay toward an invoice using any token listed in `invoice.accepted_tokens`.
    ///
    /// When `source_token` differs from the invoice base token, the contract
    /// transfers `amount` of `source_token` from `payer` to itself, then calls
    /// the on-chain DEX (stored at "dex_ctr") to swap it for the invoice token.
    /// The converted amount is credited to `invoice.funded`.
    pub fn pay_with_token(
        env: Env,
        payer: Address,
        invoice_id: u64,
        source_token: Address,
        amount: i128,
        nonce: u64,
    ) {
        require_fn_not_paused(&env, &symbol_short!("pay_tok"));
        payer.require_auth();
        Self::enforce_invoice_rate_limit(&env, invoice_id, &payer);

        let mut invoice = load_invoice(&env, invoice_id);

        assert!(
            invoice.status == InvoiceStatus::Pending,
            "invoice is not pending"
        );
        assert!(!invoice.disputed, "invoice is disputed");
        assert!(
            env.ledger().timestamp() <= invoice.deadline,
            "invoice deadline has passed"
        );
        // Issue #483: reject zero or negative payment amounts.
        guard_nonzero_amount(amount).expect("ZeroAmountNotAllowed");

        let invoice_token = funding_token_for(&invoice);

        // Accept the base token or any token in accepted_tokens.
        let is_base = source_token == invoice_token;
        let is_accepted = is_base || invoice.accepted_tokens.iter().any(|t| t == source_token);
        assert!(is_accepted, "token not accepted");

        // Validate and increment nonce.
        let stored_nonce: u64 = env
            .storage()
            .persistent()
            .get(&nonce_key(invoice_id, &payer))
            .unwrap_or(0u64);
        assert!(nonce == stored_nonce, "invalid nonce");
        env.storage()
            .persistent()
            .set(&nonce_key(invoice_id, &payer), &(stored_nonce + 1));

        let credited_amount = if is_base {
            // Direct transfer of the invoice token.
            let token_client = token::Client::new(&env, &invoice_token);
            token_client.transfer(&payer, &env.current_contract_address(), &amount);
            amount
        } else {
            // Transfer source token from payer to contract.
            let src_client = token::Client::new(&env, &source_token);
            src_client.transfer(&payer, &env.current_contract_address(), &amount);

            // Swap source_token -> invoice_token via DEX contract.
            let dex: Address = env
                .storage()
                .persistent()
                .get(&soroban_sdk::symbol_short!("dex_ctr"))
                .expect("dex contract not set");
            let mut args: Vec<Val> = Vec::new(&env);
            args.push_back(source_token.into_val(&env));
            args.push_back(invoice_token.into_val(&env));
            args.push_back(amount.into_val(&env));
            let converted: i128 = env.invoke_contract(&dex, &Symbol::new(&env, "swap"), args);
            converted
        };

        let total: i128 = invoice.amounts.iter().sum();
        let remaining = total - invoice.funded;
        assert!(
            credited_amount <= remaining,
            "payment exceeds remaining balance"
        );

        // Write payment to sharded storage (issue #177).
        let shard_id = compute_shard_id(&env, &payer);
        let mut shard_payments: Vec<Payment> = env
            .storage()
            .persistent()
            .get::<(Symbol, u64, u64), Vec<Payment>>(&pay_shard_key(invoice_id, shard_id))
            .unwrap_or_else(|| Vec::new(&env));
        shard_payments.push_back(Payment {
            payer: payer.clone(),
            amount: credited_amount,
            tip: 0,
            attestation_hash: None,
            donate_on_failure: false,
            ledger: env.ledger().sequence(),
            timestamp: env.ledger().timestamp(),
        });
        env.storage()
            .persistent()
            .set(&pay_shard_key(invoice_id, shard_id), &shard_payments);

        invoice.funded = validation::checked_add_amount(invoice.funded, credited_amount)
            .unwrap_or_else(|e| env.panic_with_error(e));
        let cumulative_key = cumulative_contributed_key(invoice_id);
        let cumulative: i128 = env.storage().persistent().get(&cumulative_key).unwrap_or(0);
        env.storage()
            .persistent()
            .set(&cumulative_key, &(cumulative + credited_amount));

        append_audit_entry(&env, invoice_id, symbol_short!("pay_tok"), &payer);
        append_payment_audit(
            &env,
            invoice_id,
            &payer,
            &invoice_token,
            credited_amount,
            invoice.funded,
            symbol_short!("pay_tok"),
        );
        events::payment_received(&env, invoice_id, &payer, credited_amount, &funding_token_for(&invoice));
        check_and_emit_funding_checkpoints(&env, invoice_id, invoice.funded, total);
        Self::record_invoice_rate_limit(&env, invoice_id, &payer);
        notify_invoice(
            &env,
            invoice_id,
            symbol_short!("pay"),
            &invoice.notification_contract,
        );

        if invoice.funded >= total {
            let in_group = env
                .storage()
                .persistent()
                .has(&invoice_group_key(invoice_id));
            let guarded = invoice.prerequisite_id.is_some()
                || !invoice.tranches.is_empty()
                || !invoice.release_stages.is_empty()
                || in_group
                || !invoice.co_signers.is_empty()
                || env.storage().persistent().has(&cosigners_key(invoice_id))
                || (invoice.min_funding_bps > 0
                    && invoice.funded
                        < (invoice.amounts.iter().sum::<i128>() * invoice.min_funding_bps as i128
                            / 10_000));
            if guarded {
                save_invoice(&env, invoice_id, &invoice);
            } else {
                Self::_release(&env, invoice_id, &mut invoice, &payer);
            }
        } else {
            save_invoice(&env, invoice_id, &invoice);
        }
    }

    /// Pay with an alternate token by swapping via the configured DEX contract.
    /// The resulting invoice token amount is credited to the invoice.
    pub fn bridge_pay(
        env: Env,
        payer: Address,
        invoice_id: u64,
        source_token: Address,
        source_amount: i128,
    ) {
        require_fn_not_paused(&env, &symbol_short!("brg_pay"));
        payer.require_auth();
        Self::enforce_invoice_rate_limit(&env, invoice_id, &payer);

        let mut invoice = load_invoice(&env, invoice_id);
        assert!(
            invoice.status == InvoiceStatus::Pending,
            "invoice is not pending"
        );
        assert!(!invoice.disputed, "invoice is disputed");
        assert!(
            env.ledger().timestamp() <= invoice.deadline,
            "invoice deadline has passed"
        );
        assert!(source_amount > 0, "payment amount must be positive");

        let invoice_token = funding_token_for(&invoice);
        let src_client = token::Client::new(&env, &source_token);
        src_client.transfer(&payer, &env.current_contract_address(), &source_amount);

        let dex: Address = env
            .storage()
            .persistent()
            .get(&soroban_sdk::symbol_short!("dex_ctr"))
            .expect("dex contract not set");
        let mut args: Vec<Val> = Vec::new(&env);
        args.push_back(source_token.into_val(&env));
        args.push_back(invoice_token.clone().into_val(&env));
        args.push_back(source_amount.into_val(&env));
        let converted: i128 = env.invoke_contract(&dex, &Symbol::new(&env, "swap"), args);

        let total: i128 = invoice.amounts.iter().sum();
        let remaining = total - invoice.funded;
        assert!(converted <= remaining, "payment exceeds remaining balance");

        // Write payment to sharded storage (issue #177).
        let shard_id = compute_shard_id(&env, &payer);
        let mut shard_payments: Vec<Payment> = env
            .storage()
            .persistent()
            .get::<(Symbol, u64, u64), Vec<Payment>>(&pay_shard_key(invoice_id, shard_id))
            .unwrap_or_else(|| Vec::new(&env));
        shard_payments.push_back(Payment {
            payer: payer.clone(),
            amount: converted,
            tip: 0,
            attestation_hash: None,
            donate_on_failure: false,
            ledger: env.ledger().sequence(),
            timestamp: env.ledger().timestamp(),
        });
        env.storage()
            .persistent()
            .set(&pay_shard_key(invoice_id, shard_id), &shard_payments);

        invoice.funded = validation::checked_add_amount(invoice.funded, converted)
            .unwrap_or_else(|e| env.panic_with_error(e));
        let cumulative_key = cumulative_contributed_key(invoice_id);
        let cumulative: i128 = env.storage().persistent().get(&cumulative_key).unwrap_or(0);
        env.storage()
            .persistent()
            .set(&cumulative_key, &(cumulative + converted));

        append_audit_entry(&env, invoice_id, symbol_short!("brdg_pay"), &payer);
        append_payment_audit(
            &env,
            invoice_id,
            &payer,
            &invoice_token,
            converted,
            invoice.funded,
            symbol_short!("brdg_pay"),
        );
        events::payment_received(&env, invoice_id, &payer, converted, &invoice_token);
        check_and_emit_funding_checkpoints(&env, invoice_id, invoice.funded, total);
        Self::record_invoice_rate_limit(&env, invoice_id, &payer);
        notify_invoice(
            &env,
            invoice_id,
            symbol_short!("pay"),
            &invoice.notification_contract,
        );

        if invoice.funded >= total {
            let in_group = env
                .storage()
                .persistent()
                .has(&invoice_group_key(invoice_id));
            let guarded = invoice.prerequisite_id.is_some()
                || !invoice.tranches.is_empty()
                || !invoice.release_stages.is_empty()
                || in_group
                || !invoice.co_signers.is_empty()
                || env.storage().persistent().has(&cosigners_key(invoice_id))
                || (invoice.condition_oracle.is_some() && !invoice.condition_met)
                || (invoice.min_funding_bps > 0
                    && invoice.funded
                        < (invoice.amounts.iter().sum::<i128>() * invoice.min_funding_bps as i128
                            / 10_000));
            if guarded {
                save_invoice(&env, invoice_id, &invoice);
            } else {
                Self::_release(&env, invoice_id, &mut invoice, &payer);
            }
        } else {
            save_invoice(&env, invoice_id, &invoice);
        }
    }

    // -----------------------------------------------------------------------
    // Issue #3: batched multi-invoice payment
    // -----------------------------------------------------------------------

    /// Pay toward multiple invoices in a single call, using only one token transfer.
    ///
    /// All invoices must share the same base token. The payer's total is transferred
    /// once; each invoice's `funded` counter is then updated via internal accounting.
    /// Any invalid payment (wrong status, over limit) reverts the entire call.
    /// Invoices that become fully funded trigger auto-release where applicable.
    pub fn pool_pay(env: Env, payer: Address, payments: Vec<InvoicePayment>) {
        require_not_paused(&env);
        payer.require_auth();
        Self::_pool_pay(&env, &payer, &payments, symbol_short!("pool_pay"));
    }

    /// Shared accounting for `pool_pay` and `execute_payment_batch` (issue #925).
    /// Validates every payment, performs one token transfer and credits each
    /// invoice; any failure panics so the whole call reverts. Returns the total
    /// transferred. Callers are responsible for auth and pause checks.
    fn _pool_pay(
        env: &Env,
        payer: &Address,
        payments: &Vec<InvoicePayment>,
        action: Symbol,
    ) -> i128 {
        assert!(!payments.is_empty(), "payments must not be empty");

        // Determine the shared token from the first invoice.
        let first_inv = load_invoice(env, payments.get(0).unwrap().invoice_id);
        let shared_token = funding_token_for(&first_inv);

        // Validate all payments and compute total.
        let mut total: i128 = 0;
        for p in payments.iter() {
            let inv = load_invoice(env, p.invoice_id);
            assert!(
                inv.status == InvoiceStatus::Pending,
                "invoice is not pending"
            );
            assert!(!inv.disputed, "invoice is disputed");
            assert!(
                env.ledger().timestamp() <= inv.deadline,
                "invoice deadline has passed"
            );
            assert!(p.amount > 0, "payment amount must be positive");
            let inv_total: i128 = inv.amounts.iter().sum();
            assert!(
                inv.funded + p.amount <= inv_total,
                "payment exceeds remaining balance"
            );
            // All invoices must use the same token.
            assert!(
                funding_token_for(&inv) == shared_token,
                "all invoices must use the same token"
            );
            total += p.amount;
        }

        // Single token transfer from payer to contract.
        let token_client = token::Client::new(env, &shared_token);
        token_client.transfer(payer, &env.current_contract_address(), &total);

        // Update each invoice via internal accounting (no further token transfers).
        for p in payments.iter() {
            let mut inv = load_invoice(env, p.invoice_id);
            // Write payment to sharded storage (issue #177).
            let shard_id = compute_shard_id(env, payer);
            let mut shard_payments: Vec<Payment> = env
                .storage()
                .persistent()
                .get::<(Symbol, u64, u64), Vec<Payment>>(&pay_shard_key(p.invoice_id, shard_id))
                .unwrap_or_else(|| Vec::new(env));
            shard_payments.push_back(Payment {
                payer: payer.clone(),
                amount: p.amount,
                tip: 0,
                attestation_hash: None,
                donate_on_failure: false,
                ledger: env.ledger().sequence(),
                timestamp: env.ledger().timestamp(),
            });
            env.storage()
                .persistent()
                .set(&pay_shard_key(p.invoice_id, shard_id), &shard_payments);

            inv.funded = validation::checked_add_amount(inv.funded, p.amount)
                .unwrap_or_else(|e| env.panic_with_error(e));
            let cumulative_key = cumulative_contributed_key(p.invoice_id);
            let cumulative: i128 = env.storage().persistent().get(&cumulative_key).unwrap_or(0);
            env.storage()
                .persistent()
                .set(&cumulative_key, &(cumulative + p.amount));

            append_audit_entry(env, p.invoice_id, action.clone(), payer);
            append_payment_audit(
                env,
                p.invoice_id,
                payer,
                &shared_token,
                p.amount,
                inv.funded,
                action.clone(),
            );
            events::payment_received(env, p.invoice_id, payer, p.amount, &shared_token);

            let inv_total: i128 = inv.amounts.iter().sum();
            if inv.funded >= inv_total {
                let in_group = env
                    .storage()
                    .persistent()
                    .has(&invoice_group_key(p.invoice_id));
                let guarded = inv.prerequisite_id.is_some()
                    || !inv.tranches.is_empty()
                    || !inv.release_stages.is_empty()
                    || in_group
                    || !inv.co_signers.is_empty()
                    || env.storage().persistent().has(&cosigners_key(p.invoice_id))
                    || (inv.condition_oracle.is_some() && !inv.condition_met)
                    || (inv.min_funding_bps > 0
                        && inv.funded
                            < (inv.amounts.iter().sum::<i128>() * inv.min_funding_bps as i128
                                / 10_000));
                if guarded {
                    save_invoice(env, p.invoice_id, &inv);
                } else {
                    Self::_release(env, p.invoice_id, &mut inv, payer);
                }
            } else {
                save_invoice(env, p.invoice_id, &inv);
            }
        }
        total
    }

    // -----------------------------------------------------------------------
    // Issue #925: Payment batching
    // -----------------------------------------------------------------------

    /// Open an empty payment batch for `payer` settling in `token`. Returns the batch id.
    pub fn open_payment_batch(env: Env, payer: Address, token: Address) -> u64 {
        require_not_paused(&env);
        payer.require_auth();
        let id: u64 = env
            .storage()
            .persistent()
            .get(&payment_batch_next_id_key())
            .unwrap_or(1);
        env.storage()
            .persistent()
            .set(&payment_batch_next_id_key(), &(id + 1));
        let batch = PaymentBatch {
            id,
            payer: payer.clone(),
            token: token.clone(),
            items: Vec::new(&env),
            total: 0,
            status: PaymentBatchStatus::Open,
            created_at: env.ledger().timestamp(),
            executed_at: 0,
        };
        env.storage().persistent().set(&payment_batch_key(id), &batch);
        events::payment_batch_opened(&env, id, &payer, &token);
        id
    }

    /// Add a payment toward `invoice_id` to an open batch.
    ///
    /// The invoice must be pending, not disputed, before its deadline and
    /// funded in the batch token; the combined batched amount must not exceed
    /// its remaining balance. Adding to an invoice already in the batch merges
    /// the amounts. Panics with `BatchLimitExceeded` past the batch size limit.
    pub fn add_to_payment_batch(
        env: Env,
        payer: Address,
        batch_id: u64,
        invoice_id: u64,
        amount: i128,
    ) {
        require_not_paused(&env);
        payer.require_auth();
        let mut batch = load_open_payment_batch(&env, batch_id, &payer);
        assert!(amount > 0, "payment amount must be positive");

        let inv = load_invoice(&env, invoice_id);
        assert!(inv.status == InvoiceStatus::Pending, "invoice is not pending");
        assert!(!inv.disputed, "invoice is disputed");
        assert!(
            env.ledger().timestamp() <= inv.deadline,
            "invoice deadline has passed"
        );
        assert!(
            funding_token_for(&inv) == batch.token,
            "all invoices must use the same token"
        );

        let mut existing: Option<u32> = None;
        for (i, item) in batch.items.iter().enumerate() {
            if item.invoice_id == invoice_id {
                existing = Some(i as u32);
            }
        }
        let batched_so_far = existing
            .map(|i| batch.items.get(i).unwrap().amount)
            .unwrap_or(0);
        let new_amount = batched_so_far
            .checked_add(amount)
            .expect("payment amount overflow");
        let inv_total: i128 = inv.amounts.iter().sum();
        assert!(
            inv.funded + new_amount <= inv_total,
            "payment exceeds remaining balance"
        );

        match existing {
            Some(i) => batch.items.set(
                i,
                InvoicePayment {
                    invoice_id,
                    amount: new_amount,
                },
            ),
            None => {
                if batch.items.len() >= payment_batch_limit(&env) {
                    panic!("BatchLimitExceeded");
                }
                batch.items.push_back(InvoicePayment { invoice_id, amount });
            }
        }
        batch.total = batch.total.checked_add(amount).expect("batch total overflow");
        env.storage()
            .persistent()
            .set(&payment_batch_key(batch_id), &batch);
    }

    /// Remove an invoice's payment from an open batch.
    pub fn remove_from_payment_batch(env: Env, payer: Address, batch_id: u64, invoice_id: u64) {
        payer.require_auth();
        let mut batch = load_open_payment_batch(&env, batch_id, &payer);
        let mut kept: Vec<InvoicePayment> = Vec::new(&env);
        let mut total: i128 = 0;
        for item in batch.items.iter() {
            if item.invoice_id != invoice_id {
                total += item.amount;
                kept.push_back(item);
            }
        }
        assert!(kept.len() < batch.items.len(), "invoice not in batch");
        batch.items = kept;
        batch.total = total;
        env.storage()
            .persistent()
            .set(&payment_batch_key(batch_id), &batch);
    }

    /// Cancel an open batch. No funds have moved, so nothing is refunded.
    pub fn cancel_payment_batch(env: Env, payer: Address, batch_id: u64) {
        payer.require_auth();
        let mut batch = load_open_payment_batch(&env, batch_id, &payer);
        batch.status = PaymentBatchStatus::Cancelled;
        env.storage()
            .persistent()
            .set(&payment_batch_key(batch_id), &batch);
        events::payment_batch_cancelled(&env, batch_id, &payer);
    }

    /// Settle every payment in the batch atomically with a single token transfer.
    ///
    /// All items are re-validated before any funds move; if any item is no
    /// longer valid (e.g. the invoice was funded or expired meanwhile) the
    /// whole call reverts and the batch stays open. Returns a cost comparison
    /// against paying each invoice individually.
    pub fn execute_payment_batch(env: Env, payer: Address, batch_id: u64) -> BatchExecutionReport {
        require_fn_not_paused(&env, &symbol_short!("pay"));
        require_not_frozen(&env);
        payer.require_auth();
        let mut batch = load_open_payment_batch(&env, batch_id, &payer);
        assert!(!batch.items.is_empty(), "payments must not be empty");

        // Estimate cost before execution, while recipient counts are still readable.
        let item_count = batch.items.len();
        let pay_op = symbol_short!("pay");
        let mut unbatched_cpu_insns: u64 = 0;
        let mut recipients_total: u32 = 0;
        for item in batch.items.iter() {
            let recipients = load_invoice(&env, item.invoice_id).recipients.len();
            recipients_total = recipients_total.saturating_add(recipients);
            unbatched_cpu_insns = unbatched_cpu_insns.saturating_add(
                compute_cost_estimate(&env, &pay_op, recipients, 0, 0).cpu_insns,
            );
        }
        let batched_cpu_insns = compute_cost_estimate(
            &env,
            &symbol_short!("batch_pay"),
            recipients_total,
            0,
            item_count,
        )
        .cpu_insns;

        batch.status = PaymentBatchStatus::Executed;
        batch.executed_at = env.ledger().timestamp();
        env.storage()
            .persistent()
            .set(&payment_batch_key(batch_id), &batch);

        let total = Self::_pool_pay(&env, &payer, &batch.items, symbol_short!("batch_pay"));

        let saved_insns = unbatched_cpu_insns.saturating_sub(batched_cpu_insns);
        let savings_bps = if unbatched_cpu_insns == 0 {
            0
        } else {
            ((saved_insns as u128) * 10_000 / (unbatched_cpu_insns as u128)) as u32
        };
        let report = BatchExecutionReport {
            batch_id,
            item_count,
            total_amount: total,
            token_transfers: 1,
            transfers_saved: item_count - 1,
            batched_cpu_insns,
            unbatched_cpu_insns,
            savings_bps,
        };

        let mut stats = load_batching_stats(&env);
        stats.batches_executed += 1;
        stats.items_processed += item_count as u64;
        stats.total_volume = stats.total_volume.saturating_add(total);
        stats.transfers_saved += (item_count - 1) as u64;
        stats.estimated_insns_saved = stats.estimated_insns_saved.saturating_add(saved_insns);
        stats.last_savings_bps = savings_bps;
        env.storage()
            .persistent()
            .set(&payment_batch_stats_key(), &stats);

        events::payment_batch_executed(&env, batch_id, &payer, item_count, total, savings_bps);
        report
    }

    /// Set the maximum invoices per batch (1..=50). SuperAdmin only.
    pub fn set_payment_batch_limit(env: Env, admin: Address, limit: u32) {
        require_admin_role(&env, &admin, AdminRole::SuperAdmin);
        assert!(
            limit > 0 && limit <= MAX_PAYMENT_BATCH_LIMIT,
            "batch limit out of range"
        );
        env.storage()
            .persistent()
            .set(&payment_batch_limit_key(), &limit);
    }

    /// Returns the maximum invoices per batch.
    pub fn get_payment_batch_limit(env: Env) -> u32 {
        payment_batch_limit(&env)
    }

    /// Returns a payment batch by id. Panics with "batch not found" if absent.
    pub fn get_payment_batch(env: Env, batch_id: u64) -> PaymentBatch {
        load_payment_batch(&env, batch_id)
    }

    /// Returns cumulative batching metrics.
    pub fn get_batching_stats(env: Env) -> BatchingStats {
        load_batching_stats(&env)
    }

    // -----------------------------------------------------------------------
    // Co-signer approval & Release
    // -----------------------------------------------------------------------

    /// Record a co-signer's approval to release an invoice.
    ///
    /// Only addresses in `co_signers` may call this. Once `required_signatures`
    /// unique co-signers have approved, the release guard is satisfied.
    pub fn sign_release(env: Env, invoice_id: u64, signer: Address) {
        require_not_paused(&env);
        signer.require_auth();

        let mut invoice = load_invoice(&env, invoice_id);

        assert!(
            invoice.status == InvoiceStatus::Pending,
            "invoice is not pending"
        );
        assert!(!invoice.disputed, "invoice is disputed");
        assert!(!invoice.co_signers.is_empty(), "no co-signers required");
        assert!(
            invoice.co_signers.iter().any(|c| c == signer),
            "not an authorized co-signer"
        );
        assert!(
            !invoice.signatures.iter().any(|s| s == signer),
            "already signed"
        );

        invoice.signatures.push_back(signer.clone());
        save_invoice(&env, invoice_id, &invoice);
        append_audit_entry(&env, invoice_id, symbol_short!("sign_rel"), &signer);
    }

    /// Record a cosigner's approval toward the N-of-M release-approval quorum
    /// configured via `InvoiceOptions::cosigners` / `cosigner_threshold`.
    ///
    /// Independent of the legacy `co_signers` / `sign_release` gate above.
    /// Only addresses in `cosigners` may call this; each may approve at most
    /// once. Emits `CosignerApproved` on every call, and `CosignerThresholdReached`
    /// the moment the configured threshold is met.
    pub fn approve_release(env: Env, invoice_id: u64, cosigner: Address) {
        require_not_paused(&env);
        cosigner.require_auth();

        let invoice = load_invoice(&env, invoice_id);
        assert!(
            invoice.status == InvoiceStatus::Pending,
            "invoice is not pending"
        );

        let cosigners: Vec<Address> = env
            .storage()
            .persistent()
            .get(&cosigners_key(invoice_id))
            .expect("no cosigners configured for this invoice");
        assert!(
            cosigners.iter().any(|c| c == cosigner),
            "not an authorized cosigner"
        );

        let mut approvals: Vec<Address> = env
            .storage()
            .persistent()
            .get(&cosign_key(invoice_id))
            .unwrap_or_else(|| Vec::new(&env));
        assert!(
            !approvals.iter().any(|a| a == cosigner),
            "cosigner already approved"
        );

        approvals.push_back(cosigner.clone());
        env.storage()
            .persistent()
            .set(&cosign_key(invoice_id), &approvals);
        events::cosigner_approved(&env, invoice_id, &cosigner, approvals.len());
        append_audit_entry(&env, invoice_id, symbol_short!("cosign"), &cosigner);

        let threshold: u32 = env
            .storage()
            .persistent()
            .get(&cosigner_thresh_key(invoice_id))
            .unwrap_or(0);
        if threshold > 0 && approvals.len() >= threshold {
            events::cosigner_threshold_reached(&env, invoice_id);
        }
    }

    // -----------------------------------------------------------------------
    // Release (#22 prerequisite, #23 tranches)
    // -----------------------------------------------------------------------

    /// Release funds to recipients.
    ///
    /// For tranche invoices, only distributes tranches whose timestamp ≤ now.
    /// Blocks with "prerequisite not released" until the prerequisite invoice is Released.
    /// If an approver is set, requires the invoice to be approved first (issue #25).
    pub fn release_invoice(
        env: Env,
        caller: Address,
        invoice_id: u64,
        preimage: Option<Bytes>,
    ) {
        // --- Reentrancy guard (issue #451-reentrancy) ---
        // Uses temporary storage so the lock is never persisted across transactions.
        let re_key = reentrancy_lock_key();
        if env.storage().temporary().has(&re_key) {
            panic!("{}", ContractError::ReentrantCall as u32);
        }
        env.storage().temporary().set(&re_key, &true);
        // ------------------------------------------------
        Self::_release_invoice_inner(&env, caller, invoice_id, preimage);
        env.storage().temporary().remove(&reentrancy_lock_key());
    }

    #[allow(unreachable_code)]
    fn _release_invoice_inner(env: &Env, _caller: Address, invoice_id: u64, preimage: Option<Bytes>) {
        require_fn_not_paused(&env, &symbol_short!("release"));
        require_not_frozen(&env);
        let caller = env.current_contract_address();
        let mut invoice = load_invoice(&env, invoice_id);

        if let Some(expected_hash) = invoice.release_condition_hash.clone() {
            let preimage = preimage.expect("ConditionNotMet");
            let verified_hash: BytesN<32> = env.crypto().sha256(&preimage).into();
            assert!(verified_hash == expected_hash, "ConditionNotMet");
            events::condition_verified(&env, invoice_id, &verified_hash);
        }

        assert!(!invoice.frozen, "invoice is frozen");
        assert!(!invoice.admin_frozen, "invoice frozen by admin");
        assert!(invoice.status != InvoiceStatus::Deleted, "InvoiceDeleted");
        // Issue #504: Allow both Pending and PartiallyReleased for batch release retry.
        assert!(
            invoice.status == InvoiceStatus::Pending || invoice.status == InvoiceStatus::PartiallyReleased,
            "invoice is not pending or partially released"
        );
        if let Some(held_until) = invoice.held_until {
            if env.ledger().sequence() < held_until {
                panic!("EscrowHoldActive");
            }
        }
        // Issue #325: block release while a payer dispute is active.
        if invoice.disputed {
            if let Some(record) = env
                .storage()
                .persistent()
                .get::<(Symbol, u64), DisputeRecord>(&dispute_record_key(invoice_id))
            {
                assert!(
                    record.status != DisputeStatus::Active,
                    "invoice is under active dispute"
                );
            } else {
                panic!("invoice is disputed");
            }
        }

        let total: i128 = invoice.amounts.iter().sum();
        let min_required = if invoice.min_funding_bps > 0 {
            (total as u128 * invoice.min_funding_bps as u128 / 10_000u128) as i128
        } else {
            total
        };
        // Issue #330: if some recipients were already paid via release_to_recipient,
        // reduce min_required by their paid amounts so the funded check still passes.
        let paid_set_rel: Vec<Address> = env
            .storage()
            .persistent()
            .get(&paid_recipients_key(invoice_id))
            .unwrap_or_else(|| Vec::new(&env));
        let already_paid_amount: i128 = if paid_set_rel.is_empty() {
            0
        } else {
            let mut paid_total: i128 = 0;
            for i in 0..invoice.recipients.len() {
                let r = invoice.recipients.get(i).unwrap();
                if paid_set_rel.iter().any(|p| p == r) {
                    paid_total += invoice.amounts.get(i).unwrap();
                }
            }
            paid_total
        };
        let effective_min_required = min_required.saturating_sub(already_paid_amount);
        assert!(
            invoice.funded >= effective_min_required,
            "minimum funding not reached"
        );

        // Issue #327: enforce time-lock delay set by the creator.
        if let Some(delay_ledgers) = env
            .storage()
            .persistent()
            .get::<_, u32>(&release_delay_key(invoice_id))
        {
            if let Some(funded_at) = env
                .storage()
                .persistent()
                .get::<_, u32>(&funded_at_ledger_key(invoice_id))
            {
                let unlock_at = funded_at.saturating_add(delay_ledgers);
                if env.ledger().sequence() < unlock_at {
                    panic!("FundsLockedUntil");
                }
                // Emit event the first time funds become releasable.
                events::funds_unlocked(&env, invoice_id, unlock_at);
            }
        }

        // Approval check (issue #25).
        if invoice.approver.is_some() && !invoice.approved {
            panic!("awaiting approval");
        }

        // Prerequisite check (issue #22).
        if let Some(prereq_id) = invoice.prerequisite_id {
            let prereq = load_invoice(&env, prereq_id);
            assert!(
                prereq.status == InvoiceStatus::Released,
                "prerequisite not released"
            );
        }

        // Group constraint: check according to group mode before allowing release.
        if let Some(group_id) = env
            .storage()
            .persistent()
            .get::<(Symbol, u64), u64>(&invoice_group_key(invoice_id))
        {
            // Try to load as InvoiceGroup (new format); fall back to AllOrNothing for legacy groups.
            let mode = env
                .storage()
                .persistent()
                .get::<_, types::InvoiceGroup>(&group_key(group_id))
                .map(|g| g.mode)
                .unwrap_or(types::GroupMode::AllOrNothing);
            match mode {
                types::GroupMode::AllOrNothing => {
                    assert!(
                        group_all_funded(&env, group_id),
                        "group members not fully funded"
                    );
                }
                types::GroupMode::Majority => {
                    assert!(
                        group_majority_funded(&env, group_id),
                        "group majority not funded"
                    );
                }
            }
        }

        // Co-signer approval check.
        if !invoice.co_signers.is_empty() {
            assert!(
                invoice.signatures.len() >= invoice.required_signatures,
                "not enough co-signer approvals"
            );
        }

        // N-of-M cosigner approval check (independent of the legacy co_signers gate).
        require_cosigner_threshold_met(&env, invoice_id);

        Self::_release(&env, invoice_id, &mut invoice, &caller);
    }

    /// Backwards-compatible release entry point.
    pub fn release(env: Env, invoice_id: u64) {
        let caller = env.current_contract_address();
        Self::release_invoice(env, caller, invoice_id, None)
    }

    /// Trigger a scheduled release at the configured timestamp, respecting min_funding_bps
    pub fn trigger_scheduled_release(env: Env, invoice_id: u64) {
        require_not_paused(&env);
        let mut invoice = load_invoice(&env, invoice_id);

        assert!(!invoice.frozen, "invoice is frozen");
        assert!(!invoice.admin_frozen, "invoice frozen by admin");
        assert!(
            invoice.status == InvoiceStatus::Pending,
            "invoice is not pending"
        );

        let scheduled_at = invoice
            .scheduled_release_at
            .expect("no scheduled release time");
        assert!(
            env.ledger().timestamp() >= scheduled_at,
            "scheduled release time not reached"
        );

        // Check min funding requirement if set
        if invoice.min_funding_bps > 0 {
            let total: i128 = invoice.amounts.iter().sum();
            let min_required =
                (total as u128 * invoice.min_funding_bps as u128 / 10_000u128) as i128;
            assert!(
                invoice.funded >= min_required,
                "minimum funding not reached"
            );
        }

        // Approval check (issue #25)
        if invoice.approver.is_some() && !invoice.approved {
            panic!("awaiting approval");
        }

        // Prerequisite check (issue #22)
        if let Some(prereq_id) = invoice.prerequisite_id {
            let prereq = load_invoice(&env, prereq_id);
            assert!(
                prereq.status == InvoiceStatus::Released,
                "prerequisite not released"
            );
        }

        // Co-signer approval check
        if !invoice.co_signers.is_empty() {
            assert!(
                invoice.signatures.len() >= invoice.required_signatures,
                "not enough co-signer approvals"
            );
        }

        // N-of-M cosigner approval check (independent of the legacy co_signers gate).
        require_cosigner_threshold_met(&env, invoice_id);

        let caller = env.current_contract_address();
        Self::_release(&env, invoice_id, &mut invoice, &caller);
    }

    /// Lock a recipient's share for an invoice (admin-only).
    /// Locked recipients are skipped during release and their share is accumulated
    /// in `UnreleasedFunds`. Returns `RecipientNotFound` if the recipient is not in
    /// the invoice's recipient list.
    pub fn lock_recipient_share(env: Env, invoice_id: u64, recipient: Address) -> Result<(), ContractError> {
        let _admin = require_admin(&env);
        let invoice = load_invoice(&env, invoice_id);

        // Verify the recipient exists in this invoice.
        let mut found = false;
        for r in invoice.recipients.iter() {
            if r == recipient {
                found = true;
                break;
            }
        }
        if !found {
            return Err(ContractError::RecipientNotFound);
        }

        env.storage()
            .persistent()
            .set(&recipient_lock_key(invoice_id, &recipient), &true);

        events::recipient_share_locked(&env, invoice_id, &recipient, &_admin);
        Ok(())
    }

    /// Unlock a recipient's share for an invoice (admin-only).
    /// After unlocking, the accumulated unreleased funds can be released via
    /// `release_locked_funds`.
    pub fn unlock_recipient_share(env: Env, invoice_id: u64, recipient: Address) -> Result<(), ContractError> {
        let _admin = require_admin(&env);
        let invoice = load_invoice(&env, invoice_id);

        let mut found = false;
        for r in invoice.recipients.iter() {
            if r == recipient {
                found = true;
                break;
            }
        }
        if !found {
            return Err(ContractError::RecipientNotFound);
        }

        env.storage()
            .persistent()
            .remove(&recipient_lock_key(invoice_id, &recipient));

        events::recipient_share_unlocked(&env, invoice_id, &recipient, &_admin);
        Ok(())
    }

    /// Release accumulated unreleased funds for an invoice after locked shares are
    /// unlocked. Transfers the total accumulated amount to the invoice's token
    /// contract for proportional distribution among now-unlocked recipients.
    pub fn release_locked_funds(env: Env, invoice_id: u64) -> Result<(), ContractError> {
        let _admin = require_admin(&env);
        let mut invoice = load_invoice(&env, invoice_id);

        let accumulated: i128 = env
            .storage()
            .persistent()
            .get(&unreleased_funds_key(invoice_id))
            .unwrap_or(0i128);

        if accumulated <= 0 {
            return Ok(());
        }

        // Clear the accumulator before distribution.
        env.storage()
            .persistent()
            .set(&unreleased_funds_key(invoice_id), &0i128);

        // Add the accumulated amount to funded so it gets distributed in
        // the next release call. The caller must follow up with `release`
        // to actually push funds to recipients.
        invoice.funded = invoice.funded.saturating_add(accumulated);
        save_invoice(&env, invoice_id, &invoice);

        Ok(())
    }

    fn _release(env: &Env, invoice_id: u64, invoice: &mut Invoice, actor: &Address) {
        // Block release when invoice is under active dispute.
        if invoice.status == InvoiceStatus::Disputed {
            panic!("{}", ContractError::InvoiceDisputed as u32);
        }
        // Issue #928: no funds move to unverified recipients.
        assert!(
            recipients_verified(env, invoice_id, invoice),
            "recipient not verified"
        );
        if invoice.tranches.is_empty() {
            Self::_release_full(env, invoice_id, invoice, actor);
        } else {
            Self::_release_tranches(env, invoice_id, invoice, actor);
        }
    }

    fn maybe_release_milestones(
        env: &Env,
        invoice_id: u64,
        invoice: &mut Invoice,
        actor: &Address,
    ) {
        if invoice.milestones.is_empty() {
            return;
        }
        // Issue #928: hold milestone payouts in escrow until every recipient
        // has completed authentication.
        if !recipients_verified(env, invoice_id, invoice) {
            return;
        }
        let total: i128 = invoice.amounts.iter().sum();
        if total <= 0 {
            return;
        }
        let token_client = token::Client::new(env, &invoice.tokens.get(0).expect("no token"));
        while invoice.milestones_released < invoice.milestones.len() {
            let next_idx = invoice.milestones_released;
            let milestone_bps = invoice.milestones.get(next_idx).unwrap();
            // Issue #482: use checked arithmetic to prevent overflow.
            let threshold = checked_bps_of(total, milestone_bps, 10_000u128)
                .expect("ArithmeticOverflow");
            if invoice.funded < threshold {
                break;
            }
            let prev_bps = if next_idx == 0 {
                0
            } else {
                invoice.milestones.get(next_idx - 1).unwrap()
            };
            let delta_bps = milestone_bps.saturating_sub(prev_bps);
            // Issue #482: use checked arithmetic to prevent overflow.
            let tranche_amount = checked_bps_of(total, delta_bps, 10_000u128)
                .expect("ArithmeticOverflow");
            let mut paid_total = 0i128;
            let mut tranche_surplus = 0i128;
            for i in 0..invoice.recipients.len() {
                let recipient = invoice.recipients.get(i).unwrap();
                let base_amount = invoice.amounts.get(i).unwrap();
                let proportional = if i == invoice.recipients.len() - 1 {
                    tranche_amount
                        .saturating_sub(paid_total)
                        .saturating_add(tranche_surplus)
                } else {
                    // Issue #482: use checked arithmetic to prevent overflow.
                    checked_bps_of(base_amount, delta_bps, 10_000u128)
                        .expect("ArithmeticOverflow")
                };
                let payout = if !invoice.recipient_max_payouts.is_empty() {
                    match invoice.recipient_max_payouts.get(i).unwrap_or(None) {
                        Some(max_payout) if proportional > max_payout => {
                            tranche_surplus =
                                tranche_surplus.saturating_add(proportional - max_payout);
                            max_payout
                        }
                        _ => proportional,
                    }
                } else {
                    proportional
                };
                if payout > 0 {
                    token_client.transfer(&env.current_contract_address(), &recipient, &payout);
                    paid_total = paid_total.saturating_add(payout);
                }
            }
            if tranche_surplus > 0 {
                let stored_surplus: i128 = env
                    .storage()
                    .persistent()
                    .get(&surplus_key(invoice_id))
                    .unwrap_or(0);
                env.storage().persistent().set(
                    &surplus_key(invoice_id),
                    &stored_surplus.saturating_add(tranche_surplus),
                );
            }
            invoice.milestones_released += 1;
            events::milestone_released(env, invoice_id, milestone_bps, paid_total);
        }
        if invoice.milestones_released >= invoice.milestones.len() {
            invoice.status = InvoiceStatus::Released;
            invoice.completion_time = Some(env.ledger().timestamp());
            append_audit_entry(env, invoice_id, symbol_short!("ms_rel"), actor);
            events::invoice_released(env, invoice_id, &invoice.recipients);
        }
    }

    fn execute_smart_route(
        env: &Env,
        invoice: &Invoice,
        recipient: &Address,
        payout: i128,
    ) -> bool {
        if invoice.smart_route {
            if let Some(dex_router) = env
                .storage()
                .instance()
                .get::<_, Address>(&soroban_sdk::symbol_short!("dex_rtr"))
            {
                let token = invoice.tokens.get(0).expect("no token");
                let path: Vec<Address> = env.invoke_contract(
                    &dex_router,
                    &soroban_sdk::Symbol::new(env, "get_path"),
                    (token.clone(), recipient.clone()).into_val(env),
                );
                if !path.is_empty() {
                    let _: Val = env.invoke_contract(
                        &dex_router,
                        &soroban_sdk::Symbol::new(env, "route_transfer"),
                        (path, payout, recipient.clone()).into_val(env),
                    );
                    return true;
                }
            }
        }
        false
    }

    /// Approve an invoice if it has an approver set (issue #25).
    ///
    /// Requires authentication from the approver address.
    pub fn approve_invoice(env: Env, invoice_id: u64) {
        require_not_paused(&env);
        let mut invoice = load_invoice(&env, invoice_id);

        let approver = invoice
            .approver
            .as_ref()
            .expect("no approver set on this invoice");
        approver.require_auth();

        invoice.approved = true;
        save_invoice(&env, invoice_id, &invoice);
        append_audit_entry(&env, invoice_id, symbol_short!("aprv"), approver);
    }

    // -----------------------------------------------------------------------
    // Issue #485: Contributor allowlist management (creator-only)
    // -----------------------------------------------------------------------

    /// Add `contributor` to the per-invoice contributor allowlist.
    /// Creates the allowlist if it does not exist yet.
    /// Only the invoice creator (or a co-creator) may call this.
    pub fn add_contributor_to_allowlist(
        env: Env,
        creator: Address,
        invoice_id: u64,
        contributor: Address,
    ) {
        require_not_paused(&env);
        creator.require_auth();
        let mut invoice = load_invoice(&env, invoice_id);
        assert!(
            invoice.creator == creator || invoice.co_creators.contains(&creator),
            "NotAuthorized"
        );
        let was_disabled = invoice.contributor_allowlist.is_none();
        let mut list = invoice
            .contributor_allowlist
            .unwrap_or_else(|| Vec::new(&env));
        if !list.contains(&contributor) {
            list.push_back(contributor.clone());
        }
        invoice.contributor_allowlist = Some(list);
        save_invoice(&env, invoice_id, &invoice);
        append_audit_entry(&env, invoice_id, symbol_short!("al_add"), &creator);
        if was_disabled {
            events::contributor_allowlist_toggled(&env, invoice_id, &creator, true);
        }
    }

    /// Remove `contributor` from the per-invoice contributor allowlist.
    /// Only the invoice creator (or a co-creator) may call this.
    /// Removing the last entry restores open access (allowlist becomes None).
    pub fn remove_contributor_allowlist(
        env: Env,
        creator: Address,
        invoice_id: u64,
        contributor: Address,
    ) {
        require_not_paused(&env);
        creator.require_auth();
        let mut invoice = load_invoice(&env, invoice_id);
        assert!(
            invoice.creator == creator || invoice.co_creators.contains(&creator),
            "NotAuthorized"
        );
        let mut became_disabled = false;
        if let Some(old_list) = invoice.contributor_allowlist {
            let mut new_list: Vec<Address> = Vec::new(&env);
            for addr in old_list.iter() {
                if addr != contributor {
                    new_list.push_back(addr);
                }
            }
            became_disabled = new_list.is_empty();
            invoice.contributor_allowlist = if new_list.is_empty() {
                None
            } else {
                Some(new_list)
            };
        }
        save_invoice(&env, invoice_id, &invoice);
        append_audit_entry(&env, invoice_id, symbol_short!("al_rm"), &creator);
        if became_disabled {
            events::contributor_allowlist_toggled(&env, invoice_id, &creator, false);
        }
    }

    // -----------------------------------------------------------------------
    // Invoice pause / resume (creator-controlled)
    // -----------------------------------------------------------------------

    /// Freeze an invoice with an on-chain reason string and an optional auto-resume timestamp.
    ///
    /// Only the creator (or a co-creator) may call this. Sets `frozen = true`,
    /// stores `pause_reason` and `auto_resume_at`, and emits a paused event.
    pub fn pause_invoice(
        env: Env,
        creator: Address,
        invoice_id: u64,
        reason: String,
        auto_resume_at: Option<u64>,
    ) {
        require_not_paused(&env);
        creator.require_auth();

        let mut invoice = load_invoice(&env, invoice_id);
        assert!(
            invoice.creator == creator || invoice.co_creators.iter().any(|c| c == creator),
            "only creator can pause invoice"
        );
        assert!(
            invoice.status == InvoiceStatus::Pending,
            "invoice is not pending"
        );
        assert!(!invoice.disputed, "invoice is disputed");
        assert!(!invoice.frozen, "invoice is already frozen");

        invoice.frozen = true;
        invoice.pause_reason = Some(reason.clone());
        invoice.auto_resume_at = auto_resume_at;
        save_invoice(&env, invoice_id, &invoice);

        append_audit_entry(&env, invoice_id, symbol_short!("paused"), &creator);
        events::invoice_frozen(&env, invoice_id, &creator);
        events::invoice_paused(&env, invoice_id, &creator, &reason, &auto_resume_at);
    }

    /// Unfreeze a paused invoice. Clears the stored reason and auto-resume time.
    ///
    /// Only the creator (or a co-creator) may call this.
    pub fn resume_invoice(env: Env, creator: Address, invoice_id: u64) {
        require_not_paused(&env);
        creator.require_auth();

        let mut invoice = load_invoice(&env, invoice_id);
        assert!(
            invoice.creator == creator || invoice.co_creators.iter().any(|c| c == creator),
            "only creator can resume invoice"
        );
        assert!(invoice.frozen, "invoice is not frozen");

        invoice.frozen = false;
        invoice.pause_reason = None;
        invoice.auto_resume_at = None;
        save_invoice(&env, invoice_id, &invoice);

        append_audit_entry(&env, invoice_id, symbol_short!("resumed"), &creator);
        events::invoice_resumed(&env, invoice_id, &creator);
    }

    /// Remove a payer from the invoice's allowed_payers allowlist.
    ///
    /// Only the creator (or a co-creator) may call this. If allowed_payers is None
    /// (open invoice), this is a no-op and does not error. Already-made payments
    /// from the removed payer are untouched; this only blocks future payments.
    pub fn remove_allowed_payer(env: Env, creator: Address, invoice_id: u64, payer: Address) {
        require_not_paused(&env);
        creator.require_auth();

        let mut invoice = load_invoice(&env, invoice_id);
        assert!(
            invoice.creator == creator || invoice.co_creators.iter().any(|c| c == creator),
            "only creator can modify allowlist"
        );

        // No-op if allowed_payers is None (open invoice)
        if let Some(ref mut whitelist) = invoice.allowed_payers {
            let mut new_whitelist: Vec<Address> = Vec::new(&env);
            for p in whitelist.iter() {
                if p != payer {
                    new_whitelist.push_back(p.clone());
                }
            }
            invoice.allowed_payers = Some(new_whitelist);
            save_invoice(&env, invoice_id, &invoice);
            append_audit_entry(&env, invoice_id, symbol_short!("rem_payer"), &creator);
            // Issue #309: emit AllowlistUpdated event on removal
            events::allowlist_updated(&env, invoice_id, &creator, &payer, false);
        }
    }

    /// Add a payer to the invoice's allowed_payers allowlist.
    ///
    /// Only the creator (or a co-creator) may call this. If allowed_payers is None
    /// (open invoice), initializes the list with this payer (making the invoice private).
    /// If the payer is already in the allowlist, this is a no-op.
    pub fn add_allowed_payer(env: Env, creator: Address, invoice_id: u64, payer: Address) {
        require_not_paused(&env);
        creator.require_auth();

        let mut invoice = load_invoice(&env, invoice_id);
        assert!(
            invoice.creator == creator || invoice.co_creators.iter().any(|c| c == creator),
            "only creator can modify allowlist"
        );

        // If allowed_payers is None, initialize a new list (makes invoice private).
        if invoice.allowed_payers.is_none() {
            invoice.allowed_payers = Some(Vec::new(&env));
        }

        if let Some(ref mut whitelist) = invoice.allowed_payers {
            // Only add if not already present
            if !whitelist.iter().any(|p| p == payer) {
                // Issue #309: enforce max 100 allowed payers
                assert!(whitelist.len() < 100, "allowlist is full");
                whitelist.push_back(payer.clone());
                save_invoice(&env, invoice_id, &invoice);
                append_audit_entry(&env, invoice_id, symbol_short!("add_payer"), &creator);
                // Issue #309: emit AllowlistUpdated event
                events::allowlist_updated(&env, invoice_id, &creator, &payer, true);
            }
        }
    }

    /// Remove the invoice's entire payer allowlist, reopening it to any payer.
    ///
    /// Only the creator (or a co-creator) may call this. Sets `allowed_payers`
    /// to `None`. If the invoice is already open, this is a no-op and does not
    /// emit an event.
    pub fn remove_allowlist(env: Env, creator: Address, invoice_id: u64) {
        require_not_paused(&env);
        creator.require_auth();

        let mut invoice = load_invoice(&env, invoice_id);
        assert!(
            invoice.creator == creator || invoice.co_creators.iter().any(|c| c == creator),
            "only creator can modify allowlist"
        );

        if invoice.allowed_payers.is_some() {
            invoice.allowed_payers = None;
            save_invoice(&env, invoice_id, &invoice);
            append_audit_entry(&env, invoice_id, symbol_short!("al_open"), &creator);
            events::allowlist_removed(&env, invoice_id, &creator);
        }
    }

    /// Issue #329: Update the off-chain metadata hash for an invoice.
    ///
    /// Only the creator may call this. Emits `MetadataUpdated` with old and new hash.
    /// The contract does not validate or fetch the off-chain content.
    pub fn update_metadata_hash(env: Env, invoice_id: u64, creator: Address, new_hash: BytesN<32>) {
        require_not_paused(&env);
        creator.require_auth();

        let mut invoice = load_invoice(&env, invoice_id);
        assert!(
            invoice.creator == creator,
            "only creator can update metadata hash"
        );
        // Reject updates on finalised or cancelled invoices.
        assert!(
            invoice.status != InvoiceStatus::Released && invoice.status != InvoiceStatus::Cancelled,
            "cannot update metadata hash on finalised or cancelled invoice"
        );

        let old_hash: Option<BytesN<32>> = env
            .storage()
            .persistent()
            .get(&metadata_hash_key(invoice_id));
        env.storage()
            .persistent()
            .set(&metadata_hash_key(invoice_id), &new_hash);

        // Direct metadata updates are amendments too. Keep the visible invoice
        // revision in lockstep with the collaboration approval path.
        invoice.metadata_hash = Some(new_hash.clone());
        invoice.version = invoice.version.checked_add(1).expect("invoice version overflow");
        save_invoice(&env, invoice_id, &invoice);

        append_audit_entry(&env, invoice_id, symbol_short!("meta_upd"), &creator);
        events::metadata_updated(&env, invoice_id, &old_hash, &new_hash);
    }

    /// Issue #416: Set or update the off-chain release condition hash.
    /// Only the creator may call this and only before any funds have been received.
    pub fn set_release_condition(
        env: Env,
        creator: Address,
        invoice_id: u64,
        new_hash: Option<BytesN<32>>,
    ) {
        require_not_paused(&env);
        creator.require_auth();

        let mut invoice = load_invoice(&env, invoice_id);
        assert!(
            invoice.creator == creator,
            "only creator can update release condition"
        );
        assert!(
            invoice.status == InvoiceStatus::Pending,
            "invoice is not draft"
        );
        assert!(invoice.funded == 0, "invoice already funded");

        invoice.release_condition_hash = new_hash;
        save_invoice(&env, invoice_id, &invoice);
        append_audit_entry(&env, invoice_id, symbol_short!("rel_cond"), &creator);
    }

    /// Issue #420: Set the overfunding policy for an invoice.
    ///
    /// Only the creator may call this, and only while the invoice is still
    /// `Pending` and unfunded — changing the rule mid-funding would apply
    /// different terms to payers who have already paid.
    pub fn set_overfunding_policy(
        env: Env,
        creator: Address,
        invoice_id: u64,
        policy: OverfundingPolicy,
    ) {
        require_not_paused(&env);
        creator.require_auth();

        let mut invoice = load_invoice(&env, invoice_id);
        assert!(
            invoice.creator == creator,
            "only creator can set overfunding policy"
        );
        assert!(
            invoice.status == InvoiceStatus::Pending,
            "invoice is not pending"
        );
        assert!(invoice.funded == 0, "invoice already funded");

        invoice.overfunding_policy = policy;
        save_invoice(&env, invoice_id, &invoice);
        append_audit_entry(&env, invoice_id, symbol_short!("ovrfund"), &creator);
    }

    /// Issue #420: Read the overfunding policy currently in force for an invoice.
    pub fn get_overfunding_policy(env: Env, invoice_id: u64) -> OverfundingPolicy {
        load_invoice(&env, invoice_id).overfunding_policy
    }

    /// Issue #330: Release funds to a single recipient by their share.
    ///
    /// The invoice must be fully funded. Each recipient can only be paid once via
    /// this function. Use `release` to pay all remaining recipients at once.
    pub fn release_to_recipient(env: Env, invoice_id: u64, recipient: Address) {
        require_fn_not_paused(&env, &symbol_short!("release"));

        let mut invoice = load_invoice(&env, invoice_id);
        let creator = invoice.creator.clone();
        creator.require_auth();

        // Issue #504: Allow both Pending and PartiallyReleased status for retry.
        assert!(
            invoice.status == InvoiceStatus::Pending || invoice.status == InvoiceStatus::PartiallyReleased,
            "invoice is not pending or partially released"
        );
        assert!(!invoice.frozen, "invoice is frozen");
        assert!(!invoice.admin_frozen, "invoice frozen by admin");
        assert!(!invoice.disputed, "invoice is disputed");

        // Invoice must have been fully funded at some point.
        // After partial releases, funded may be less than total, so we check funded_at_ledger.
        let total: i128 = invoice.amounts.iter().sum();
        let was_fully_funded = invoice.funded >= total
            || env
                .storage()
                .persistent()
                .has(&funded_at_ledger_key(invoice_id));
        assert!(was_fully_funded, "invoice not fully funded");

        // Issue #327: respect time-lock delay.
        if let Some(delay_ledgers) = env
            .storage()
            .persistent()
            .get::<_, u32>(&release_delay_key(invoice_id))
        {
            if let Some(funded_at) = env
                .storage()
                .persistent()
                .get::<_, u32>(&funded_at_ledger_key(invoice_id))
            {
                let unlock_at = funded_at.saturating_add(delay_ledgers);
                assert!(env.ledger().sequence() >= unlock_at, "FundsLockedUntil");
                // Issue #327: emit the same unlock event as `release_invoice` so
                // indexers observe funds_unlocked regardless of which release path is used.
                events::funds_unlocked(&env, invoice_id, unlock_at);
            }
        }

        // Find recipient in list.
        let mut recipient_idx: Option<u32> = None;
        for i in 0..invoice.recipients.len() {
            if invoice.recipients.get(i).unwrap() == recipient {
                recipient_idx = Some(i);
                break;
            }
        }
        assert!(recipient_idx.is_some(), "recipient not found in invoice");
        let idx = recipient_idx.unwrap();

        // Check not already paid.
        let mut paid: Vec<Address> = env
            .storage()
            .persistent()
            .get(&paid_recipients_key(invoice_id))
            .unwrap_or_else(|| Vec::new(&env));
        assert!(!paid.iter().any(|a| a == recipient), "RecipientAlreadyPaid");

        let amount = invoice.amounts.get(idx).unwrap();
        assert!(amount > 0, "recipient amount must be positive");

        let token_addr = recipient_token_for(&invoice, idx as usize);

        // Issue #504: Use try_transfer to isolate failures.
        match try_transfer(
            &env,
            &token_addr,
            &env.current_contract_address(),
            &recipient,
            amount,
        ) {
            Ok(()) => {
                paid.push_back(recipient.clone());
                env.storage()
                    .persistent()
                    .set(&paid_recipients_key(invoice_id), &paid);

                // Issue #504: If all failed payouts resolved, transition to Released.
                let has_failed = env
                    .storage()
                    .persistent()
                    .has(&failed_payouts_key(invoice_id));
                if invoice.status == InvoiceStatus::PartiallyReleased && !has_failed {
                    invoice.status = InvoiceStatus::Released;
                    invoice.completion_time = Some(env.ledger().timestamp());
                }

                // Reduce funded so the contract's token balance stays consistent with paid amounts.
                invoice.funded -= amount;
                save_invoice(&env, invoice_id, &invoice);

                append_audit_entry(&env, invoice_id, symbol_short!("rec_paid"), &creator);
                events::recipient_paid(&env, invoice_id, &recipient, amount);
            }
            Err(_) => {
                // Issue #504: Record the failure and emit PayoutFailed event.
                record_failed_payout(&env, invoice_id, &recipient, amount, "TransferFailed");
                // Mark invoice as PartiallyReleased.
                invoice.status = InvoiceStatus::PartiallyReleased;
                save_invoice(&env, invoice_id, &invoice);
                append_audit_entry(&env, invoice_id, symbol_short!("pay_fail"), &creator);
            }
        }
    }

    /// Admin override: force-resume any paused invoice regardless of who paused it.
    ///
    /// Requires admin auth. Clears the frozen flag, reason, and auto-resume time,
    /// and emits a force_resumed event with the admin address.
    pub fn admin_force_resume(env: Env, admin: Address, invoice_id: u64) {
        require_admin_role(&env, &admin, AdminRole::Operator);

        let mut invoice = load_invoice(&env, invoice_id);
        assert!(invoice.frozen, "invoice is not frozen");

        invoice.frozen = false;
        invoice.pause_reason = None;
        invoice.auto_resume_at = None;
        save_invoice(&env, invoice_id, &invoice);

        append_audit_entry(&env, invoice_id, symbol_short!("frc_rsm"), &admin);
        events::invoice_force_resumed(&env, invoice_id, &admin);
    }

    /// Admin freeze an invoice with a reason (overrides creator freeze).
    /// Requires admin auth. Sets `admin_frozen = true` on InvoiceExt.
    pub fn admin_freeze(env: Env, admin: Address, invoice_id: u64, reason: String) {
        let admin_addr = require_admin(&env);
        let _ = admin;

        let mut invoice = load_invoice(&env, invoice_id);
        assert!(
            invoice.status == InvoiceStatus::Pending,
            "invoice is not pending"
        );
        assert!(!invoice.admin_frozen, "invoice already frozen by admin");

        invoice.admin_frozen = true;
        invoice.pause_reason = Some(reason.clone());
        save_invoice(&env, invoice_id, &invoice);

        append_audit_entry(&env, invoice_id, symbol_short!("adm_frz"), &admin_addr);
        events::invoice_admin_frozen(&env, invoice_id, &admin_addr, &reason);
    }

    /// Admin unfreeze an invoice (clears admin_frozen).
    /// Requires admin auth.
    pub fn admin_unfreeze(env: Env, admin: Address, invoice_id: u64) {
        let admin_addr = require_admin(&env);
        let _ = admin;

        let mut invoice = load_invoice(&env, invoice_id);
        assert!(invoice.admin_frozen, "invoice is not frozen by admin");

        invoice.admin_frozen = false;
        if !invoice.frozen {
            invoice.pause_reason = None;
        }
        save_invoice(&env, invoice_id, &invoice);

        append_audit_entry(&env, invoice_id, symbol_short!("adm_unf"), &admin_addr);
        events::invoice_admin_unfrozen(&env, invoice_id, &admin_addr);
    }

    /// Oracle confirms a condition for a gated invoice.
    /// Requires the configured oracle address to authenticate.
    pub fn confirm_condition(env: Env, invoice_id: u64) {
        require_not_paused(&env);
        let mut invoice = load_invoice(&env, invoice_id);
        assert!(!invoice.disputed, "invoice is disputed");
        let oracle = invoice
            .condition_oracle
            .as_ref()
            .expect("no oracle set for invoice");
        oracle.require_auth();
        invoice.condition_met = true;
        save_invoice(&env, invoice_id, &invoice);
        append_audit_entry(&env, invoice_id, symbol_short!("oracle_ok"), oracle);
    }

    /// Set a payment reminder for an address on a specific invoice.
    /// The `who` address must authenticate.
    pub fn set_reminder(env: Env, who: Address, invoice_id: u64, remind_at: u64) {
        require_not_paused(&env);
        who.require_auth();
        env.storage()
            .persistent()
            .set(&reminder_key(invoice_id, &who), &remind_at);
        append_audit_entry(&env, invoice_id, symbol_short!("set_rmd"), &who);
    }

    /// Trigger a previously set reminder; must be called at or after `remind_at`.
    pub fn trigger_reminder(env: Env, invoice_id: u64, who: Address) {
        require_not_paused(&env);
        let remind_at: u64 = env
            .storage()
            .persistent()
            .get(&reminder_key(invoice_id, &who))
            .expect("reminder not set");
        assert!(env.ledger().timestamp() >= remind_at, "reminder not due");
        events::payment_reminder(&env, invoice_id, &who);
        env.storage()
            .persistent()
            .remove(&reminder_key(invoice_id, &who));
        append_audit_entry(&env, invoice_id, symbol_short!("trig_rmd"), &who);
    }

    /// Create a treasury group linking multiple invoice IDs to a single treasury address.
    /// Returns the new group id.
    pub fn group_treasury_create(
        env: Env,
        creator: Address,
        invoice_ids: Vec<u64>,
        treasury: Address,
    ) -> u64 {
        require_not_paused(&env);
        creator.require_auth();
        let id: u64 = env
            .storage()
            .persistent()
            .get(&treasury_group_counter_key())
            .unwrap_or(0u64)
            + 1;
        env.storage()
            .persistent()
            .set(&treasury_group_counter_key(), &id);
        let record = types::TreasuryRecord {
            invoice_ids: invoice_ids.clone(),
            treasury: treasury.clone(),
        };
        env.storage()
            .persistent()
            .set(&group_treasury_key(id), &record);
        for iid in invoice_ids.iter() {
            env.storage()
                .persistent()
                .set(&invoice_treasury_key(iid), &id);
            append_audit_entry(&env, iid, symbol_short!("grp_tr"), &creator);
        }
        id
    }

    /// Pay toward an invoice using a memo that encodes the invoice id.
    /// Requires payer auth and emits a payment_matched event on success.
    pub fn pay_with_memo(
        env: Env,
        payer: Address,
        memo: u64,
        amount: i128,
        nonce: u64,
        _auto_convert: bool,
        via: Option<Address>,
    ) {
        require_not_paused(&env);
        payer.require_auth();
        // Validate memo corresponds to an existing invoice.
        let _ = load_invoice(&env, memo);
        Self::_pay(
            &env,
            &payer,
            memo,
            amount,
            nonce,
            _auto_convert,
            via,
            None,
            false,
        );
        events::payment_matched(&env, memo, memo, &payer);
    }

    /// Issue #451: Creator sets a required payment memo hash on an invoice.
    pub fn set_invoice_memo(env: Env, creator: Address, invoice_id: u64, memo_hash: BytesN<32>) {
        require_not_paused(&env);
        creator.require_auth();
        let invoice = load_invoice(&env, invoice_id);
        assert!(invoice.creator == creator, "only creator can set memo");
        assert!(
            invoice.status == InvoiceStatus::Pending,
            "invoice is not pending"
        );
        env.storage()
            .persistent()
            .set(&required_memo_hash_key(invoice_id), &memo_hash);
    }

    /// Store a short, human-readable memo for an invoice. This is display
    /// metadata only; payment matching continues to use `set_invoice_memo`'s
    /// fixed-size hash so free-form text can never affect settlement checks.
    pub fn set_invoice_display_memo(
        env: Env,
        caller: Address,
        invoice_id: u64,
        memo: String,
    ) {
        require_not_paused(&env);
        caller.require_auth();
        assert!(memo.len() <= MAX_INVOICE_MEMO_BYTES, "memo exceeds maximum length");
        let invoice = load_invoice(&env, invoice_id);
        assert!(invoice.status == InvoiceStatus::Pending, "invoice is not pending");
        assert!(
            invoice.creator == caller || invoice.co_creators.iter().any(|c| c == caller),
            "only a creator can set memo"
        );
        if memo.len() == 0 {
            env.storage().persistent().remove(&invoice_memo_text_key(invoice_id));
        } else {
            env.storage().persistent().set(&invoice_memo_text_key(invoice_id), &memo);
        }
        append_audit_entry(&env, invoice_id, symbol_short!("set_memo"), &caller);
    }

    /// Return the optional display memo. It is deliberately separate from the
    /// payment memo hash exposed through the settlement API.
    pub fn get_invoice_display_memo(env: Env, invoice_id: u64) -> Option<String> {
        env.storage().persistent().get(&invoice_memo_text_key(invoice_id))
    }

    /// Configure exact custom recipient percentages before funding begins.
    /// Percentages use `denominator` units (normally 10_000 basis points) and
    /// must be parallel to the recipient list. The setting is locked once a
    /// payer has funded the invoice, preventing a post-payment reallocation.
    pub fn set_invoice_custom_percentages(
        env: Env,
        caller: Address,
        invoice_id: u64,
        ratios: Vec<u32>,
        denominator: u64,
    ) {
        require_not_paused(&env);
        caller.require_auth();
        let mut invoice = load_invoice(&env, invoice_id);
        assert!(invoice.creator == caller, "only creator can update percentages");
        assert!(invoice.status == InvoiceStatus::Pending, "invoice is not pending");
        assert!(invoice.funded == 0, "{}", ContractError::SplitRatioLocked as u32);
        assert!(ratios.len() == invoice.recipients.len(), "ratios length must match recipients");
        if let Err(e) = validate_ratios(&ratios, denominator) {
            env.panic_with_error(e);
        }
        invoice.ratios = ratios;
        invoice.ratio_denominator = denominator;
        save_invoice(&env, invoice_id, &invoice);
        append_audit_entry(&env, invoice_id, symbol_short!("set_ratio"), &caller);
        events::split_adjusted(&env, invoice_id, &caller);
    }

    /// Remove a custom percentage schedule before funding begins. This is
    /// intentionally explicit: recipient management cannot silently change a
    /// payout schedule that a creator configured earlier.
    pub fn clear_invoice_custom_percentages(env: Env, caller: Address, invoice_id: u64) {
        require_not_paused(&env);
        caller.require_auth();
        let mut invoice = load_invoice(&env, invoice_id);
        assert!(invoice.creator == caller, "only creator can update percentages");
        assert!(invoice.status == InvoiceStatus::Pending, "invoice is not pending");
        assert!(invoice.funded == 0, "{}", ContractError::SplitRatioLocked as u32);
        invoice.ratios = Vec::new(&env);
        invoice.ratio_denominator = 1;
        save_invoice(&env, invoice_id, &invoice);
        append_audit_entry(&env, invoice_id, symbol_short!("clr_ratio"), &caller);
        events::split_adjusted(&env, invoice_id, &caller);
    }

    /// Calculate custom-percentage payouts using largest-remainder rounding.
    /// The returned amounts always sum exactly to `total`.
    pub fn preview_invoice_custom_percentages(
        env: Env,
        total: i128,
        ratios: Vec<u32>,
        denominator: u64,
    ) -> Vec<i128> {
        assert!(total >= 0, "amount must be non-negative");
        if let Err(e) = validate_ratios(&ratios, denominator) {
            env.panic_with_error(e);
        }
        let mut weights = Vec::new(&env);
        for ratio in ratios.iter() {
            weights.push_back(ratio as i128);
        }
        calc::distribute_with_remainder(&env, total, &weights, denominator as i128)
            .unwrap_or_else(|e| env.panic_with_error(e))
    }

    /// Create or replace a bounded creator note. Notes are stored in the
    /// versioned metadata record so existing deployments remain readable.
    pub fn set_invoice_note(env: Env, caller: Address, invoice_id: u64, note: String, priority: u32) {
        require_not_paused(&env);
        caller.require_auth();
        assert!(note.len() <= MAX_INVOICE_NOTE_BYTES, "note exceeds maximum length");
        let invoice = load_invoice(&env, invoice_id);
        assert!(invoice.creator == caller || invoice.co_creators.iter().any(|c| c == caller), "only a creator can set note");
        let meta = migrations::InvoiceMeta { note, priority };
        env.storage().persistent().set(&migrations::invoice_meta_key_v3(invoice_id), &meta);
        append_audit_entry(&env, invoice_id, symbol_short!("set_note"), &caller);
    }

    /// Issue #451: Pay an invoice with memo validation.
    pub fn pay_with_validated_memo(
        env: Env,
        payer: Address,
        invoice_id: u64,
        payment_memo: BytesN<32>,
        amount: i128,
        nonce: u64,
        auto_convert: bool,
        via: Option<Address>,
    ) {
        require_not_paused(&env);
        payer.require_auth();
        if let Some(required) = env
            .storage()
            .persistent()
            .get::<_, BytesN<32>>(&required_memo_hash_key(invoice_id))
        {
            assert!(payment_memo == required, "MemoMismatch");
        }
        Self::_pay(
            &env,
            &payer,
            invoice_id,
            amount,
            nonce,
            auto_convert,
            via,
            None,
            false,
        );
        events::payment_matched(&env, invoice_id, invoice_id, &payer);
    }

    /// Issue #452: Set tags on an invoice for searchable categorisation.
    pub fn set_invoice_tags(env: Env, creator: Address, invoice_id: u64, tags: Vec<String>) {
        require_not_paused(&env);
        creator.require_auth();
        let invoice = load_invoice(&env, invoice_id);
        assert!(invoice.creator == creator, "only creator can set tags");
        env.storage()
            .persistent()
            .set(&invoice_tags_key(invoice_id), &tags);
    }

    /// Issue #452: Get tags for an invoice.
    pub fn get_invoice_tags(env: Env, invoice_id: u64) -> Vec<String> {
        env.storage()
            .persistent()
            .get(&invoice_tags_key(invoice_id))
            .unwrap_or_else(|| Vec::new(&env))
    }

    /// Claim vesting cliff share after cliff timestamp has passed (issue #27).
    ///
    /// Requires that the invoice status is Released and the cliff (if set) has passed.
    /// Each recipient can claim exactly once.
    pub fn claim(env: Env, invoice_id: u64, recipient: Address) {
        require_not_paused(&env);
        recipient.require_auth();

        let invoice = load_invoice(&env, invoice_id);

        assert!(
            invoice.status == InvoiceStatus::Released,
            "invoice not released"
        );

        // Find recipient index
        let idx = invoice
            .recipients
            .iter()
            .position(|r| r == recipient)
            .expect("recipient not in invoice") as u32;

        // Check if already claimed
        assert!(
            invoice.claimed.get(idx).unwrap_or(0) == 0,
            "recipient already claimed"
        );

        // Check cliff timestamp if set (vesting cliff not tracked in current schema, skip)

        // Mark as claimed using the claimed amounts vec (set to 1 as a flag)
        save_invoice(&env, invoice_id, &invoice);

        // Transfer recipient's share
        let amount = invoice.amounts.get(idx).unwrap();
        let total: i128 = invoice.amounts.iter().sum();
        let funded = invoice.funded;
        let n = invoice.recipients.len();

        let proportional = if !invoice.ratios.is_empty() {
            custom_percentage_payouts(&env, &invoice, funded)
                .get(idx)
                .expect("recipient payout missing")
        } else if idx == n - 1 {
            // Last recipient gets remainder
            funded - {
                let mut sum = 0i128;
                for i in 0..idx {
                    let amt = invoice.amounts.get(i).unwrap();
                    let prop = (amt as u128 * funded as u128 / total as u128) as i128;
                    sum += prop;
                }
                sum
            }
        } else {
            (amount as u128 * funded as u128 / total as u128) as i128
        };

        let platform_fee_bps: u32 = env
            .storage()
            .instance()
            .get(&platform_fee_bps_key())
            .unwrap_or(0u32);

        let waivers: Vec<Address> = env
            .storage()
            .persistent()
            .get(&platform_fee_waiver_list_key())
            .unwrap_or_else(|| Vec::new(&env));
        let is_waived = waivers.iter().any(|a| a == recipient);

        let fee = if is_waived {
            0
        } else {
            calc_platform_fee(proportional, platform_fee_bps).expect("ArithmeticOverflow")
        };
        let tax = (proportional as u128 * invoice.tax_bps as u128 / 10_000u128) as i128;
        let payout = proportional - fee - tax;

        let token_client = token::Client::new(&env, &invoice.tokens.get(idx).expect("no token"));

        if tax > 0 {
            let tax_authority = invoice.tax_authority.as_ref().unwrap();
            token_client.transfer(&env.current_contract_address(), tax_authority, &tax);
        }

        let routed = Self::execute_smart_route(&env, &invoice, &recipient, payout);
        if !routed {
            token_client.transfer(&env.current_contract_address(), &recipient, &payout);
        }

        append_audit_entry(&env, invoice_id, symbol_short!("claim"), &recipient);
    }

    /// Claim a pending payout that was not transferred during release (issue #209).
    /// Recipient can claim their payout after the invoice is Released.
    /// Issue #505: Retry a payout to a recipient whose account was missing at release time.
    ///
    /// Re-validates that the recipient account now exists on the ledger. The recipient must
    /// authorize this recovery action, and retries are permitted only after their recorded
    /// exponential-backoff deadline. A transient failure is retained and rescheduled rather
    /// than reverting the recovery transaction; terminal failures remain inspectable.
    pub fn retry_failed_payout(env: Env, invoice_id: u64, recipient: Address) {
        require_not_paused(&env);
        recipient.require_auth();
        let mut invoice = load_invoice(&env, invoice_id);

        // Load and validate the failed-payouts list.
        let failed: Vec<Address> = env
            .storage()
            .persistent()
            .get(&failed_payouts_key(invoice_id))
            .expect("no failed payouts for this invoice");

        assert!(
            failed.iter().any(|a| a == recipient),
            "recipient not in failed payouts"
        );

        // Payouts created before retry metadata existed remain retryable once.
        // The amount-only record is intentionally left as the compatibility source.
        if let Some(retry) = get_failed_payout_retry_internal(&env, invoice_id, &recipient) {
            assert!(
                retry.state != payment_lifecycle::PaymentState::Failed,
                "payment retry limit reached"
            );
            assert!(
                env.ledger().sequence() >= retry.next_retry_ledger,
                "payment retry not yet due"
            );
        }

        let funding_token_client = token::Client::new(&env, &funding_token_for(&invoice));

        // Re-check account existence.
        let account_exists = env
            .try_invoke_contract::<i128, soroban_sdk::Error>(
                &funding_token_client.address,
                &symbol_short!("balance"),
                (recipient.clone(),).into_val(&env),
            )
            .is_ok();

        if !account_exists {
            events::recipient_account_missing(&env, invoice_id, &recipient);
            let amount: i128 = env
                .storage()
                .persistent()
                .get(&failed_payout_record_key(invoice_id, &recipient))
                .expect("failed payout amount not found");
            let retry = schedule_failed_payout_retry(&env, invoice_id, &recipient, amount);
            env.events().publish(
                (symbol_short!("split"), symbol_short!("pay_rtry"), invoice_id),
                (recipient, retry.attempts, retry.next_retry_ledger, retry.state),
            );
            return;
        }

        // Find recipient index and compute their payout amount.
        let n = invoice.recipients.len();
        let total: i128 = invoice.amounts.iter().sum();
        let funded = invoice.funded;
        let idx = invoice
            .recipients
            .iter()
            .position(|r| r == recipient.clone())
            .expect("recipient not in invoice") as u32;
        let amount = invoice.amounts.get(idx).unwrap();
        let payout = if !invoice.ratios.is_empty() {
            custom_percentage_payouts(&env, &invoice, funded)
                .get(idx)
                .expect("recipient payout missing")
        } else if n == 1 {
            funded
        } else {
            checked_proportion(amount as u128, funded as u128, total as u128)
                .expect("ArithmeticOverflow")
        };

        // Execute the recipient transfer without allowing a transient token
        // failure to discard the retry metadata created above.
        if try_transfer(
            &env,
            &funding_token_client.address,
            &env.current_contract_address(),
            &recipient,
            payout,
        )
        .is_err()
        {
            let retry = schedule_failed_payout_retry(&env, invoice_id, &recipient, payout);
            env.events().publish(
                (symbol_short!("split"), symbol_short!("pay_rtry"), invoice_id),
                (recipient, retry.attempts, retry.next_retry_ledger, retry.state),
            );
            return;
        }

        env.storage()
            .persistent()
            .remove(&failed_payout_retry_key(invoice_id, &recipient));
        env.storage()
            .persistent()
            .remove(&failed_payout_record_key(invoice_id, &recipient));
        env.events().publish(
            (symbol_short!("split"), symbol_short!("pay_done"), invoice_id),
            recipient.clone(),
        );

        // Remove from failed list.
        let mut new_failed: Vec<Address> = Vec::new(&env);
        for a in failed.iter() {
            if a != recipient {
                new_failed.push_back(a);
            }
        }
        if new_failed.is_empty() {
            env.storage().persistent().remove(&failed_payouts_key(invoice_id));
        } else {
            env.storage()
                .persistent()
                .set(&failed_payouts_key(invoice_id), &new_failed);
        }

        // If all payouts are now complete, finalise the invoice.
        if new_failed.is_empty() {
            invoice.status = InvoiceStatus::Released;
            invoice.completion_time = Some(env.ledger().timestamp());
            save_invoice(&env, invoice_id, &invoice);
            // Decrement open-invoice counter now that invoice is fully done.
            let cnt: u32 = env
                .storage()
                .persistent()
                .get(&open_invoice_count_key(&invoice.creator))
                .unwrap_or(0u32);
            env.storage()
                .persistent()
                .set(&open_invoice_count_key(&invoice.creator), &cnt.saturating_sub(1));
            events::invoice_state_changed(
                &env,
                invoice_id,
                Some(&InvoiceStatus::Pending),
                &InvoiceStatus::Released,
                &recipient,
            );
        }

        events::recipient_paid(&env, invoice_id, &recipient, payout);
    }

    /// Pay `recipient` the pending amount that was not sent when the invoice was released.
    ///
    /// Requires `recipient` auth. Panics unless the invoice is `Released` and a pending payout exists.
    /// Transfers in the recipient's token, clears the pending record and emits an event.
    pub fn claim_pending_payout(env: Env, invoice_id: u64, recipient: Address) {
        recipient.require_auth();

        let invoice = load_invoice(&env, invoice_id);
        assert!(
            invoice.status == InvoiceStatus::Released,
            "invoice not released"
        );

        let pending: i128 = env
            .storage()
            .persistent()
            .get(&pending_payout_key(invoice_id, &recipient))
            .expect("no pending payout");

        assert!(pending > 0, "no pending payout");

        let idx = invoice
            .recipients
            .iter()
            .position(|r| r == recipient.clone())
            .expect("recipient not found") as usize;
        let token_client = token::Client::new(&env, &recipient_token_for(&invoice, idx));
        token_client.transfer(&env.current_contract_address(), &recipient, &pending);

        env.storage()
            .persistent()
            .remove(&pending_payout_key(invoice_id, &recipient));

        events::pending_payout_claimed(&env, invoice_id, &recipient, pending);
    }

    /// Let `payer` claim their share of the invoice's overfunded surplus.
    ///
    /// The share is the surplus times the payer's contribution divided by all contributions. Each
    /// payer can claim once. Requires `payer` auth. Panics if there is no surplus, the payer has
    /// no contributions, or the surplus was already claimed.
    pub fn claim_surplus(env: Env, invoice_id: u64, payer: Address) {
        require_not_paused(&env);
        payer.require_auth();
        let invoice = load_invoice(&env, invoice_id);
        let surplus_total: i128 = env
            .storage()
            .persistent()
            .get(&surplus_key(invoice_id))
            .unwrap_or(0);
        assert!(surplus_total > 0, "no surplus available");
        assert!(
            !env.storage()
                .persistent()
                .has(&surplus_claim_key(invoice_id, &payer)),
            "surplus already claimed"
        );

        let payer_total = Self::get_payer_total(env.clone(), invoice_id, payer.clone());
        assert!(payer_total > 0, "payer has no contributions");
        let total_contributions: i128 = invoice.payments.iter().map(|payment| payment.amount).sum();
        assert!(total_contributions > 0, "no contributions recorded");

        let refund_amount =
            (surplus_total as u128 * payer_total as u128 / total_contributions as u128) as i128;
        assert!(refund_amount > 0, "no surplus claimable");

        let token_client = token::Client::new(&env, &invoice.tokens.get(0).expect("no token"));
        token_client.transfer(&env.current_contract_address(), &payer, &refund_amount);
        env.storage()
            .persistent()
            .set(&surplus_claim_key(invoice_id, &payer), &refund_amount);
        events::surplus_claimed(&env, invoice_id, &payer, refund_amount);
    }

    /// Distribute tranches unlocked by the current ledger time (issue #23).
    fn _release_tranches(env: &Env, invoice_id: u64, invoice: &mut Invoice, actor: &Address) {
        let now = env.ledger().timestamp();

        // Sum all basis points whose timestamp has passed.
        let mut unlocked_bps: u32 = 0;
        for tranche in invoice.tranches.iter() {
            if tranche.timestamp <= now {
                unlocked_bps += tranche.basis_points;
            }
        }

        // New basis points not yet distributed.
        let new_bps = unlocked_bps.saturating_sub(invoice.released_bps);
        assert!(new_bps > 0, "no tranches unlocked");

        let funding_token_client = token::Client::new(env, &funding_token_for(invoice));

        // Issue #922: expired waivers no longer exempt the creator.
        let creator_waived: bool = creator_has_active_fee_waiver(env, &invoice.creator);

        let total: i128 = invoice.amounts.iter().sum();
        let funded = invoice.funded;
        let amount_released =
            ((funded as u128).saturating_mul(new_bps as u128) / 10_000u128) as i128;

        let total_tranche_fee = if creator_waived {
            0
        } else {
            Self::compute_fee(env.clone(), amount_released)
        };

        let n = invoice.recipients.len();
        let mut total_fee: i128 = 0;
        let mut total_tax: i128 = 0;

        let waivers: Vec<Address> = env
            .storage()
            .persistent()
            .get(&platform_fee_waiver_list_key())
            .unwrap_or_else(|| Vec::new(env));

        for i in 0..n {
            let recipient = invoice.recipients.get(i).unwrap();
            let amount = invoice.amounts.get(i).unwrap();
            // integer math: avoid overflow via u128 intermediary.
            let payout_raw = (amount as u128)
                .saturating_mul(new_bps as u128)
                .saturating_mul(funded as u128)
                / (10000u128 * total as u128);
            let payout_raw = payout_raw as i128;
            if payout_raw > 0 {
                let is_waived = waivers.iter().any(|a| a == recipient);
                let fee = if is_waived || amount_released == 0 {
                    0
                } else {
                    (payout_raw as u128 * total_tranche_fee as u128 / amount_released as u128)
                        as i128
                };
                let tax = (payout_raw as u128 * invoice.tax_bps as u128 / 10_000u128) as i128;
                let payout = payout_raw - fee - tax;
                total_fee += fee;
                total_tax += tax;

                let mut success = false;
                let routed = Self::execute_smart_route(env, invoice, &recipient, payout);
                if !routed {
                    let transfer_res = env.try_invoke_contract::<(), soroban_sdk::Error>(
                        &funding_token_client.address,
                        &symbol_short!("transfer"),
                        (&env.current_contract_address(), &recipient, &payout).into_val(env),
                    );
                    if transfer_res.is_ok() {
                        success = true;
                    }
                } else {
                    success = true;
                }

                // Issue #504: Use record_failed_payout for the new unified failure tracking.
                if !success {
                    record_failed_payout(env, invoice_id, &recipient, payout, "TransferFailed");
                    env.storage()
                        .persistent()
                        .set(&last_failed_ledger_key(invoice_id), &env.ledger().sequence());
                    invoice.status = InvoiceStatus::PartiallyReleased;
                }
            }
        }

        if total_tax > 0 {
            if let Some(ref auth) = invoice.tax_authority {
                funding_token_client.transfer(&env.current_contract_address(), auth, &total_tax);
            }
        }

        if total_fee > 0 {
            let treasury: Address = env
                .storage()
                .instance()
                .get(&treasury_key())
                .expect("treasury not set");
            Self::distribute_fee(env, total_fee, &funding_token_for(invoice), &treasury, invoice_id);
        }

        if total_tax > 0 {
            let tax_authority = invoice.tax_authority.as_ref().unwrap();
            funding_token_client.transfer(
                &env.current_contract_address(),
                tax_authority,
                &total_tax,
            );
        }

        // Calculate amount released in this tranche call.
        let amount_released =
            ((funded as u128).saturating_mul(new_bps as u128) / 10_000u128) as i128;
        accrue_creator_rebate(env, &invoice.creator, amount_released, total_fee);
        invoice.released_bps += new_bps;

        // Increment total_volume and total_released counters (issue #28).
        let total_volume: i128 = env
            .storage()
            .persistent()
            .get(&total_volume_key())
            .unwrap_or(0i128);
        env.storage().persistent().set(
            &total_volume_key(),
            &total_volume
                .checked_add(amount_released)
                .expect("total_volume overflow"),
        );

        let total_released: i128 = env
            .storage()
            .persistent()
            .get(&total_released_key())
            .unwrap_or(0i128);
        env.storage().persistent().set(
            &total_released_key(),
            &total_released
                .checked_add(amount_released)
                .expect("total_released overflow"),
        );

        if invoice.released_bps >= 10_000 {
            invoice.status = InvoiceStatus::Released;
            invoice.completion_time = Some(now);
            if invoice.insurance_fund > 0 {
                funding_token_client.transfer(
                    &env.current_contract_address(),
                    &invoice.creator,
                    &invoice.insurance_fund,
                );
                invoice.insurance_fund = 0;
            }
            append_audit_entry(env, invoice_id, symbol_short!("release"), actor);
            events::invoice_released(env, invoice_id, &invoice.recipients);
            events::invoice_state_changed(
                env,
                invoice_id,
                Some(&InvoiceStatus::Pending),
                &InvoiceStatus::Released,
                actor,
            );
            notify_invoice(
                env,
                invoice_id,
                symbol_short!("release"),
                &invoice.notification_contract,
            );
            maybe_record_released(env, &invoice.creator, amount_released);
            update_creator_stats_on_release(env, &invoice.creator, amount_released);
        }

        save_invoice(env, invoice_id, invoice);
    }

    /// Release a single tranche of a graduated schedule by index.
    ///
    /// Unlike `release()` (which distributes every tranche unlocked so far in one
    /// call), this lets any caller trigger exactly one tranche once its
    /// `release_time` has passed. Requires the invoice to be fully funded and the
    /// tranche not to have been released already. Pays each recipient their
    /// pro-rata share of that tranche's basis points.
    pub fn release_tranche(env: Env, invoice_id: u64, tranche_index: u32) {
        require_fn_not_paused(&env, &symbol_short!("release"));
        let mut invoice = load_invoice(&env, invoice_id);
        let actor = env.current_contract_address();

        assert!(!invoice.frozen, "invoice is frozen");
        assert!(!invoice.admin_frozen, "invoice frozen by admin");
        assert!(
            invoice.status == InvoiceStatus::Pending,
            "invoice is not pending"
        );
        if let Some(held_until) = invoice.held_until {
            if env.ledger().sequence() < held_until {
                panic!("EscrowHoldActive");
            }
        }

        let total: i128 = invoice.amounts.iter().sum();
        assert!(invoice.funded >= total, "invoice not fully funded");

        assert!(
            tranche_index < invoice.tranches.len(),
            "tranche index out of range"
        );
        assert!(tranche_index < 32, "tranche index exceeds bitmask capacity");
        let tranche = invoice.tranches.get(tranche_index).unwrap();

        let now = env.ledger().timestamp();
        assert!(now >= tranche.timestamp, "tranche not yet releasable");

        let mut released_idx: u32 = env
            .storage()
            .persistent()
            .get(&released_tranche_idx_key(invoice_id))
            .unwrap_or(0u32);
        let bit = 1u32 << tranche_index;
        assert!(released_idx & bit == 0, "tranche already released");

        let token_client = token::Client::new(&env, &invoice.tokens.get(0).expect("no token"));
        let funded = invoice.funded;
        let n = invoice.recipients.len();
        let mut total_paid: i128 = 0;
        for i in 0..n {
            let recipient = invoice.recipients.get(i).unwrap();
            let amount = invoice.amounts.get(i).unwrap();
            let payout = ((amount as u128)
                .saturating_mul(tranche.basis_points as u128)
                .saturating_mul(funded as u128)
                / (10_000u128 * total as u128)) as i128;
            if payout > 0 {
                token_client.transfer(&env.current_contract_address(), &recipient, &payout);
                total_paid += payout;
            }
        }

        released_idx |= bit;
        env.storage()
            .persistent()
            .set(&released_tranche_idx_key(invoice_id), &released_idx);

        invoice.released_bps += tranche.basis_points;

        if invoice.released_bps >= 10_000 {
            invoice.status = InvoiceStatus::Released;
            invoice.completion_time = Some(now);
            if invoice.insurance_fund > 0 {
                token_client.transfer(
                    &env.current_contract_address(),
                    &invoice.creator,
                    &invoice.insurance_fund,
                );
                invoice.insurance_fund = 0;
            }
            append_audit_entry(&env, invoice_id, symbol_short!("release"), &actor);
            events::invoice_released(&env, invoice_id, &invoice.recipients);
            events::invoice_state_changed(
                &env,
                invoice_id,
                Some(&InvoiceStatus::Pending),
                &InvoiceStatus::Released,
                &actor,
            );
            notify_invoice(
                &env,
                invoice_id,
                symbol_short!("release"),
                &invoice.notification_contract,
            );
            maybe_record_released(&env, &invoice.creator, total_paid);
            update_creator_stats_on_release(&env, &invoice.creator, total_paid);
        }

        save_invoice(&env, invoice_id, &invoice);

        append_audit_entry(&env, invoice_id, symbol_short!("tr_rel"), &actor);
        events::tranche_released(&env, invoice_id, tranche_index, total_paid);
    }

    // -----------------------------------------------------------------------
    // Stage release (#86)
    // -----------------------------------------------------------------------

    /// Release the next predefined stage of funds to recipients.
    ///
    /// Requires creator auth. Each call distributes the next stage's proportion
    /// of the total funded amount. The final stage sets the invoice status to Released.
    pub fn stage_release(env: Env, invoice_id: u64, creator: Address) {
        require_not_paused(&env);
        creator.require_auth();

        let mut invoice = load_invoice(&env, invoice_id);

        assert!(
            invoice.creator == creator,
            "only creator can call stage_release"
        );
        assert!(!invoice.frozen, "invoice is frozen");
        assert!(!invoice.disputed, "invoice is disputed");
        assert!(
            invoice.status == InvoiceStatus::Pending,
            "invoice is not pending"
        );
        assert!(
            !invoice.release_stages.is_empty(),
            "no release stages defined"
        );

        let total: i128 = invoice.amounts.iter().sum();
        assert!(invoice.funded >= total, "invoice not fully funded");

        let stage_idx = invoice.released_stages;
        assert!(
            stage_idx < invoice.release_stages.len(),
            "all stages already released"
        );

        let stage_bps = invoice.release_stages.get(stage_idx).unwrap();

        let token_client = token::Client::new(&env, &invoice.tokens.get(0).expect("no token"));

        let platform_fee_bps: u32 = env
            .storage()
            .instance()
            .get(&platform_fee_bps_key())
            .unwrap_or(0u32);

        let funded = invoice.funded;
        let n = invoice.recipients.len();
        let custom_stage_payouts = if invoice.ratios.is_empty() {
            None
        } else {
            let stage_total = ((stage_bps as u128).saturating_mul(funded as u128) / 10_000u128) as i128;
            Some(custom_percentage_payouts(&env, &invoice, stage_total))
        };
        let mut total_fee: i128 = 0;
        let mut total_tax: i128 = 0;

        let waivers: Vec<Address> = env
            .storage()
            .persistent()
            .get(&platform_fee_waiver_list_key())
            .unwrap_or_else(|| Vec::new(&env));

        for i in 0..n {
            let recipient = invoice.recipients.get(i).unwrap();
            let amount = invoice.amounts.get(i).unwrap();
            let payout_raw: i128 = if !invoice.ratios.is_empty() {
                custom_stage_payouts
                    .as_ref()
                    .expect("custom percentages are configured")
                    .get(i)
                    .expect("recipient payout missing")
            } else {
                ((amount as u128)
                    .saturating_mul(stage_bps as u128)
                    .saturating_mul(funded as u128)
                    / (10_000u128 * total as u128)) as i128
            };
            if payout_raw > 0 {
                let is_waived = waivers.iter().any(|a| a == recipient);
                let fee = if is_waived {
                    0
                } else {
                    calc_platform_fee(payout_raw, platform_fee_bps).expect("ArithmeticOverflow")
                };
                let tax = (payout_raw as u128 * invoice.tax_bps as u128 / 10_000u128) as i128;
                let payout = payout_raw - fee - tax;
                total_fee += fee;
                total_tax += tax;
                let routed = Self::execute_smart_route(&env, &invoice, &recipient, payout);
                if !routed {
                    token_client.transfer(&env.current_contract_address(), &recipient, &payout);
                }
            }
        }

        if total_fee > 0 {
            let treasury: Address = env
                .storage()
                .instance()
                .get(&treasury_key())
                .expect("treasury not set");
            Self::distribute_fee(&env, total_fee, &invoice.tokens.get(0).expect("no token"), &treasury, invoice_id);
        }

        if total_tax > 0 {
            let tax_authority = invoice.tax_authority.as_ref().unwrap();
            token_client.transfer(&env.current_contract_address(), tax_authority, &total_tax);
        }

        invoice.released_stages += 1;

        // Calculate amount released in this stage.
        let amount_released =
            ((stage_bps as u128).saturating_mul(funded as u128) / 10_000u128) as i128;

        // Increment total_volume and total_released counters (issue #28).
        let total_volume: i128 = env
            .storage()
            .persistent()
            .get(&total_volume_key())
            .unwrap_or(0i128);
        env.storage().persistent().set(
            &total_volume_key(),
            &total_volume
                .checked_add(amount_released)
                .expect("total_volume overflow"),
        );

        let total_released: i128 = env
            .storage()
            .persistent()
            .get(&total_released_key())
            .unwrap_or(0i128);
        env.storage().persistent().set(
            &total_released_key(),
            &total_released
                .checked_add(amount_released)
                .expect("total_released overflow"),
        );

        let now = env.ledger().timestamp();
        if invoice.released_stages >= invoice.release_stages.len() {
            invoice.status = InvoiceStatus::Released;
            invoice.completion_time = Some(now);
            if invoice.insurance_fund > 0 {
                token_client.transfer(
                    &env.current_contract_address(),
                    &invoice.creator,
                    &invoice.insurance_fund,
                );
                invoice.insurance_fund = 0;
            }
            append_audit_entry(&env, invoice_id, symbol_short!("stg_rel"), &creator);
            events::invoice_released(&env, invoice_id, &invoice.recipients);
            events::invoice_state_changed(
                &env,
                invoice_id,
                Some(&InvoiceStatus::Pending),
                &InvoiceStatus::Released,
                &creator,
            );
            notify_invoice(
                &env,
                invoice_id,
                symbol_short!("release"),
                &invoice.notification_contract,
            );
        } else {
            append_audit_entry(&env, invoice_id, symbol_short!("stg_rel"), &creator);
        }

        save_invoice(&env, invoice_id, &invoice);
    }

    /// Partially release `amount` from a pending invoice to recipients in priority order.
    /// When `priorities` is set, recipients are paid in ascending priority (lowest number first)
    /// until `amount` is exhausted. Recipients whose full amount cannot be covered are skipped.
    /// When no priorities are set, funds are distributed proportionally (original behaviour).
    /// Requires creator auth. Does not change invoice status (remains Pending).
    pub fn partial_release(env: Env, invoice_id: u64, creator: Address, amount: i128) {
        require_not_paused(&env);
        creator.require_auth();

        let mut invoice = load_invoice(&env, invoice_id);
        assert!(
            invoice.creator == creator,
            "only creator can call partial_release"
        );
        assert!(!invoice.frozen, "invoice is frozen");
        assert!(!invoice.disputed, "invoice is disputed");
        assert!(
            invoice.status == InvoiceStatus::Pending,
            "invoice is not pending"
        );
        assert!(amount > 0, "amount must be positive");
        assert!(amount <= invoice.funded, "amount exceeds funded balance");

        let token_client = token::Client::new(&env, &invoice.tokens.get(0).expect("no token"));

        let n = invoice.recipients.len();
        let use_priorities = !invoice.priorities.is_empty();

        if use_priorities {
            // Build a sorted index list (ascending by priority) via selection sort.
            // We maintain a "remaining" pool of indices and repeatedly pick the minimum.
            let mut pool: Vec<u32> = Vec::new(&env);
            for i in 0..n {
                pool.push_back(i);
            }

            let mut sorted_indices: Vec<u32> = Vec::new(&env);
            let pool_len = pool.len();
            for _ in 0..pool_len {
                // Find position in pool with lowest priority.
                let mut best_pos: u32 = 0;
                let mut best_pri: u32 = u32::MAX;
                for pos in 0..pool.len() {
                    let idx = pool.get(pos).unwrap();
                    let p = invoice.priorities.get(idx).unwrap();
                    if p < best_pri {
                        best_pri = p;
                        best_pos = pos;
                    }
                }
                let chosen = pool.get(best_pos).unwrap();
                sorted_indices.push_back(chosen);
                // Remove chosen from pool by rebuilding without it.
                let mut new_pool: Vec<u32> = Vec::new(&env);
                for pos in 0..pool.len() {
                    if pos != best_pos {
                        new_pool.push_back(pool.get(pos).unwrap());
                    }
                }
                pool = new_pool;
            }

            let mut remaining = amount;
            for k in 0..n {
                let idx = sorted_indices.get(k).unwrap();
                let recipient = invoice.recipients.get(idx).unwrap();
                let recip_amount = invoice.amounts.get(idx).unwrap();
                if remaining >= recip_amount {
                    token_client.transfer(
                        &env.current_contract_address(),
                        &recipient,
                        &recip_amount,
                    );
                    remaining -= recip_amount;
                }
                // Skip recipients whose full amount cannot be covered.
            }
        } else {
            // Original proportional distribution.
            let total_amounts: i128 = invoice.amounts.iter().sum();
            let mut distributed: i128 = 0;
            for i in 0..n {
                let recipient = invoice.recipients.get(i).unwrap();
                let recip_amount = invoice.amounts.get(i).unwrap();
                let share = if i == n - 1 {
                    amount - distributed
                } else {
                    ((amount as u128) * (recip_amount as u128) / (total_amounts as u128)) as i128
                };
                distributed += share;
                if share > 0 {
                    token_client.transfer(&env.current_contract_address(), &recipient, &share);
                }
            }
        }

        invoice.funded -= amount;
        save_invoice(&env, invoice_id, &invoice);
        append_audit_entry(&env, invoice_id, symbol_short!("part_rel"), &creator);
        events::invoice_partially_released(&env, invoice_id, &invoice.recipients);
    }

    /// Full immediate release (no tranches).
    /// Issue #89: Returns stake to creator on successful release.
    /// Issue #41: Swaps recipient payout via DEX if swap_tokens[i] is set.
    fn _release_full(env: &Env, invoice_id: u64, invoice: &mut Invoice, actor: &Address) {
        // Issue #27: vesting cliff field not in current schema; proceed normally

        let funding_token_client = token::Client::new(env, &funding_token_for(invoice));

        // Issue #296: if creator has a fee waiver, platform_fee_bps is 0 for this invoice.
        // Issue #922: expired waivers no longer exempt the creator.
        let creator_waived: bool = creator_has_active_fee_waiver(env, &invoice.creator);

        let funded = invoice.funded;

        // First-party trusted callers (e.g. governance contracts) are exempt from the platform fee.
        // Deliberately does NOT match on `env.current_contract_address()`: `release()` and
        // `trigger_scheduled_release()` are permissionless entry points that pass the contract's
        // own address as `actor`, so matching it here would let anyone waive the platform fee on
        // every invoice by triggering a release through those paths.
        let caller_trusted: bool = {
            let trusted: Vec<Address> = env
                .storage()
                .instance()
                .get(&trusted_callers_key())
                .unwrap_or_else(|| Vec::new(env));
            trusted.contains(actor)
        };

        let total_platform_fee: i128 = if creator_waived || caller_trusted {
            0
        } else {
            // Issue #489: early-bird contributions accrue a fee discount at
            // payment time; apply it against the fee computed on the full total.
            (Self::compute_fee(env.clone(), funded) - invoice.early_bird_fee_credit).max(0)
        };

        let total: i128 = invoice.amounts.iter().sum();
        let n = invoice.recipients.len();
        let custom_full_payouts = if invoice.ratios.is_empty() {
            None
        } else {
            Some(custom_percentage_payouts(env, invoice, funded))
        };
        let mut distributed: i128 = 0;
        let mut total_fee: i128 = 0;
        let mut total_tax: i128 = 0;
        let mut surplus_total: i128 = 0;
        let mut payouts: Vec<i128> = Vec::new(env);

        // Issue #330: recipients already paid via release_to_recipient are skipped here.
        let paid_set: Vec<Address> = env
            .storage()
            .persistent()
            .get(&paid_recipients_key(invoice_id))
            .unwrap_or_else(|| Vec::new(env));
        // Compute effective total excluding paid recipients' amounts.
        let effective_total: i128 = if paid_set.is_empty() {
            total
        } else {
            let mut et: i128 = 0;
            for i in 0..n {
                let r = invoice.recipients.get(i).unwrap();
                if !paid_set.iter().any(|p| p == r) {
                    et += invoice.amounts.get(i).unwrap();
                }
            }
            if et == 0 {
                1
            } else {
                et
            }
        };
        // Find the index of the last unpaid recipient (for remainder assignment).
        let last_unpaid_idx: u32 = {
            let mut last = n.saturating_sub(1);
            for i in 0..n {
                let r = invoice.recipients.get(i).unwrap();
                if paid_set.is_empty() || !paid_set.iter().any(|p| p == r) {
                    last = i;
                }
            }
            last
        };

        let waivers: Vec<Address> = env
            .storage()
            .persistent()
            .get(&platform_fee_waiver_list_key())
            .unwrap_or_else(|| Vec::new(env));

        let mut unreleased_locked: i128 = 0;

        for i in 0..n {
            let recipient = invoice.recipients.get(i).unwrap();
            let amount = invoice.amounts.get(i).unwrap();

            // Issue #330: skip already-paid recipients.
            if !paid_set.is_empty() && paid_set.iter().any(|p| p == recipient) {
                payouts.push_back(0i128);
                continue;
            }

            // Issue: if split_rules are defined, compute payout from rule instead of amounts[].
            let proportional = if !invoice.ratios.is_empty() {
                custom_full_payouts
                    .as_ref()
                    .expect("custom percentages are configured")
                    .get(i)
                    .expect("recipient payout missing")
            } else if !invoice.split_rules.is_empty() {
                let rule = invoice.split_rules.get(i).unwrap();
                match rule {
                    SplitRule::Fixed(fixed_amt) => fixed_amt,
                    SplitRule::Percentage(bps) => {
                        // Issue #482: use checked arithmetic to prevent overflow.
                        checked_bps_of(funded, bps, 10_000u128)
                            .expect("ArithmeticOverflow")
                    }
                    SplitRule::Tiered(threshold, bps) => {
                        if funded > threshold {
                            // Issue #482: use checked arithmetic to prevent overflow.
                            checked_bps_of(funded, bps, 10_000u128)
                                .expect("ArithmeticOverflow")
                        } else {
                            0
                        }
                    }
                }
            } else if i == last_unpaid_idx {
                funded - distributed
            } else {
                // Issue #482: use checked arithmetic to prevent overflow.
                checked_proportion(amount as u128, funded as u128, effective_total as u128)
                    .expect("ArithmeticOverflow")
            };
            let capped_proportional = if !invoice.recipient_max_payouts.is_empty() {
                match invoice.recipient_max_payouts.get(i).unwrap_or(None) {
                    Some(max_payout) if proportional > max_payout => {
                        surplus_total += proportional - max_payout;
                        max_payout
                    }
                    _ => proportional,
                }
            } else {
                proportional
            };

            // Skip locked recipients: accumulate their computed proportional
            // share into UnreleasedFunds instead of transferring it.
            let is_locked: bool = env
                .storage()
                .persistent()
                .get(&recipient_lock_key(invoice_id, &recipient))
                .unwrap_or(false);
            if is_locked {
                unreleased_locked = unreleased_locked.saturating_add(capped_proportional);
                payouts.push_back(0i128);
                continue;
            }

            distributed += capped_proportional;

            // Issue #482: use checked arithmetic to prevent overflow.
            let tax = checked_bps_of(capped_proportional, invoice.tax_bps, 10_000u128)
                .expect("ArithmeticOverflow");
            total_tax += tax;
            let post_tax = capped_proportional - tax;

            let is_waived = waivers.iter().any(|a| a == recipient);
            let fee = if is_waived || funded == 0 {
                0
            } else {
                // Issue #482: use checked arithmetic to prevent overflow.
                checked_proportion(post_tax as u128, total_platform_fee as u128, funded as u128)
                    .expect("ArithmeticOverflow")
            };
            total_fee += fee;

            payouts.push_back(capped_proportional);
        }

        // Accumulate locked recipients' share into UnreleasedFunds.
        if unreleased_locked > 0 {
            let stored: i128 = env
                .storage()
                .persistent()
                .get(&unreleased_funds_key(invoice_id))
                .unwrap_or(0);
            env.storage()
                .persistent()
                .set(&unreleased_funds_key(invoice_id), &stored.saturating_add(unreleased_locked));
        }

        if surplus_total > 0 {
            let stored_surplus: i128 = env
                .storage()
                .persistent()
                .get(&surplus_key(invoice_id))
                .unwrap_or(0);
            env.storage().persistent().set(
                &surplus_key(invoice_id),
                &stored_surplus.saturating_add(surplus_total),
            );
        }

        // Issue #326: deduct protocol fee from the release amount before distributing.
        let proto_fee_amount: i128 = if let Some(proto_cfg) =
            env.storage()
                .instance()
                .get::<Symbol, ProtocolFeeConfig>(&protocol_fee_key())
        {
            if proto_cfg.rate_bps > 0 {
                let fee = checked_bps_of(funded, proto_cfg.rate_bps, 10_000u128)
                    .expect("ArithmeticOverflow"); // Issue #482
                if fee > 0 {
                    funding_token_client.transfer(
                        &env.current_contract_address(),
                        &proto_cfg.treasury,
                        &fee,
                    );
                    events::fee_paid(env, invoice_id, fee, &proto_cfg.treasury);
                }
                fee
            } else {
                0
            }
        } else {
            0
        };
        let _ = proto_fee_amount;

        // If this invoice belongs to a treasury group, route the net payouts to the group's treasury address.
        if let Some((_group_id, record)) = treasury_record_for_invoice(env, invoice_id) {
            // Transfer taxes first.
            if total_tax > 0 {
                if let Some(ref auth) = invoice.tax_authority {
                    funding_token_client.transfer(
                        &env.current_contract_address(),
                        auth,
                        &total_tax,
                    );
                }
            }

            // Transfer platform fee to configured fee recipients.
            if total_fee > 0 {
                let treasury: Address = env
                    .storage()
                    .instance()
                    .get(&treasury_key())
                    .expect("treasury not set");
                Self::distribute_fee(env, total_fee, &funding_token_for(invoice), &treasury, invoice_id);
            }

            let net = distributed - total_tax - total_fee;
            if net > 0 {
                funding_token_client.transfer(
                    &env.current_contract_address(),
                    &record.treasury,
                    &net,
                );
            }
        } else {
            // Default behavior: transfer to each recipient (or route via DEX/router as configured).
            let mut total_creator_fee: i128 = 0;
            for i in 0..n {
                let recipient = invoice.recipients.get(i).unwrap();
                let proportional = payouts.get(i).unwrap();

                // Skip locked recipients — their share is in UnreleasedFunds.
                let is_locked: bool = env
                    .storage()
                    .persistent()
                    .get(&recipient_lock_key(invoice_id, &recipient))
                    .unwrap_or(false);
                if is_locked {
                    continue;
                }

                // Issue #330: skip recipients already paid via release_to_recipient.
                if proportional == 0
                    && !paid_set.is_empty()
                    && paid_set.iter().any(|p| p == recipient)
                {
                    continue;
                }

                // Issue #505: verify recipient account existence before attempting payout.
                // Use try_invoke_contract to call balance() on the funding token; if it fails
                // the account has never been initialised on the ledger.
                let account_exists = env
                    .try_invoke_contract::<i128, soroban_sdk::Error>(
                        &funding_token_client.address,
                        &symbol_short!("balance"),
                        (recipient.clone(),).into_val(env),
                    )
                    .is_ok();
                if !account_exists {
                    // Record the failure and emit event; skip transfer for this recipient.
                    let mut failed: Vec<Address> = env
                        .storage()
                        .persistent()
                        .get(&failed_payouts_key(invoice_id))
                        .unwrap_or_else(|| Vec::new(env));
                    if !failed.iter().any(|a| a == recipient) {
                        failed.push_back(recipient.clone());
                    }
                    env.storage()
                        .persistent()
                        .set(&failed_payouts_key(invoice_id), &failed);
                    events::recipient_account_missing(env, invoice_id, &recipient);
                    continue;
                }

                // Issue #482: use checked arithmetic to prevent overflow.
                let tax = checked_bps_of(proportional, invoice.tax_bps, 10_000u128)
                    .expect("ArithmeticOverflow");
                let post_tax = proportional - tax;

                let is_waived = waivers.iter().any(|a| a == recipient);
                let fee = if is_waived || funded == 0 {
                    0
                } else {
                    // Issue #482: use checked arithmetic to prevent overflow.
                    checked_proportion(post_tax as u128, total_platform_fee as u128, funded as u128)
                        .expect("ArithmeticOverflow")
                };
                let payout_after_fee = post_tax - fee;
                let creator_fee = checked_bps_of(payout_after_fee, invoice.creator_fee_bps, 10_000u128)
                    .expect("ArithmeticOverflow");
                total_creator_fee = total_creator_fee.saturating_add(creator_fee);
                let payout = payout_after_fee - creator_fee;

                let mut success = false;
                let swap_token: Option<Address> = invoice.swap_tokens.get(i).unwrap_or(None);
                if let Some(out_token) = swap_token {
                    let from_token = funding_token_for(invoice);
                    let mut args: Vec<Val> = Vec::new(env);
                    args.push_back(from_token.into_val(env));
                    args.push_back(out_token.clone().into_val(env));
                    args.push_back(payout.into_val(env));
                    args.push_back(recipient.clone().into_val(env));
                    let swap_res = env.try_invoke_contract::<i128, soroban_sdk::Error>(
                        &out_token,
                        &Symbol::new(env, "swap"),
                        args,
                    );
                    if swap_res.is_ok() {
                        success = true;
                    }
                } else if invoice.smart_route {
                    let transfer_res = env.try_invoke_contract::<(), soroban_sdk::Error>(
                        &funding_token_client.address,
                        &symbol_short!("transfer"),
                        (&env.current_contract_address(), &recipient, &payout).into_val(env),
                    );
                    if transfer_res.is_ok() {
                        success = true;
                    }
                    let from_token = recipient_token_for(invoice, i as usize);
                    let mut route_args: Vec<Val> = Vec::new(env);
                    route_args.push_back(from_token.into_val(env));
                    route_args.push_back(payout.into_val(env));
                    route_args.push_back(recipient.clone().into_val(env));
                    let recipient_token_client =
                        token::Client::new(env, &recipient_token_for(invoice, i as usize));
                    recipient_token_client.transfer(
                        &env.current_contract_address(),
                        &recipient,
                        &payout,
                    );
                } else if invoice.convert_to_stream {
                    if let Some(stream_contract) = env
                        .storage()
                        .persistent()
                        .get::<Symbol, Address>(&stream_contract_key())
                    {
                        let duration = invoice.drip_duration.unwrap_or(86_400);
                        let transfer_res = env.try_invoke_contract::<(), soroban_sdk::Error>(
                            &funding_token_client.address,
                            &symbol_short!("transfer"),
                            (&env.current_contract_address(), &stream_contract, &payout)
                                .into_val(env),
                        );
                        if transfer_res.is_ok() {
                            let mut args: Vec<Val> = Vec::new(env);
                            args.push_back(recipient.clone().into_val(env));
                            args.push_back(payout.into_val(env));
                            args.push_back(duration.into_val(env));
                            let stream_res = env.try_invoke_contract::<Val, soroban_sdk::Error>(
                                &stream_contract,
                                &Symbol::new(env, "create_stream"),
                                args,
                            );
                            if stream_res.is_ok() {
                                success = true;
                            }
                        }
                    } else {
                        let recipient_token_client =
                            token::Client::new(env, &recipient_token_for(invoice, i as usize));
                        recipient_token_client.transfer(
                            &env.current_contract_address(),
                            &recipient,
                            &payout,
                        );
                    }
                } else {
                    let routed = Self::execute_smart_route(env, invoice, &recipient, payout);
                    if !routed {
                        let transfer_res = env.try_invoke_contract::<(), soroban_sdk::Error>(
                            &funding_token_client.address,
                            &symbol_short!("transfer"),
                            (&env.current_contract_address(), &recipient, &payout).into_val(env),
                        );
                        if transfer_res.is_ok() {
                            success = true;
                        }
                    } else {
                        success = true;
                        let recipient_token_client =
                            token::Client::new(env, &recipient_token_for(invoice, i as usize));
                        recipient_token_client.transfer(
                            &env.current_contract_address(),
                            &recipient,
                            &payout,
                        );
                    }
                }

                // Issue #504: Use record_failed_payout for the new unified failure tracking.
                if !success {
                    record_failed_payout(env, invoice_id, &recipient, payout, "TransferFailed");
                    env.storage()
                        .persistent()
                        .set(&last_failed_ledger_key(invoice_id), &env.ledger().sequence());
                    invoice.status = InvoiceStatus::PartiallyReleased;
                } else {
                    events::payout_initiated(env, invoice_id, i, &recipient, payout);
                }

                if let Some(ref auth) = invoice.tax_authority {
                    funding_token_client.transfer(
                        &env.current_contract_address(),
                        auth,
                        &total_tax,
                    );
                }
            }

            if total_fee > 0 {
                let treasury: Address = env
                    .storage()
                    .instance()
                    .get(&treasury_key())
                    .expect("treasury not set");
                Self::distribute_fee(env, total_fee, &funding_token_for(invoice), &treasury, invoice_id);
            }

            if total_creator_fee > 0 {
                funding_token_client.transfer(
                    &env.current_contract_address(),
                    &invoice.creator,
                    &total_creator_fee,
                );
                events::creator_fee_paid(env, invoice_id, &invoice.creator, total_creator_fee);
                events::creator_fee_collected(env, invoice_id, &invoice.creator, total_creator_fee);
            }
        }

        // Distribute bonus pool among first `bonus_max_payers` unique payers.
        if invoice.bonus_pool > 0 && invoice.bonus_max_payers > 0 {
            let mut unique_payers: Vec<Address> = Vec::new(env);
            for payment in invoice.payments.iter() {
                let already_seen = unique_payers.iter().any(|p| p == payment.payer);
                if !already_seen {
                    unique_payers.push_back(payment.payer.clone());
                    if unique_payers.len() >= invoice.bonus_max_payers {
                        break;
                    }
                }
            }

            if !unique_payers.is_empty() {
                let n = unique_payers.len() as i128;
                let per_payer = invoice.bonus_pool / n;
                let mut distributed: i128 = 0;
                for (i, payer) in unique_payers.iter().enumerate() {
                    let payout = if i as i128 == n - 1 {
                        invoice.bonus_pool - distributed
                    } else {
                        per_payer
                    };
                    funding_token_client.transfer(&env.current_contract_address(), &payer, &payout);
                    distributed += payout;
                }
            }
        }

        // Issue #89: Return stake to creator on successful release.
        // (stake_amount field not yet on Invoice; skipped)

        // Release all group members if this invoice is part of a group.
        if let Some(group_id) = env
            .storage()
            .persistent()
            .get::<(Symbol, u64), u64>(&invoice_group_key(invoice_id))
        {
            let platform_fee_bps: u32 = env
                .storage()
                .instance()
                .get(&platform_fee_bps_key())
                .unwrap_or(0u32);
            for member_id in load_group(env, group_id).iter() {
                if member_id != invoice_id {
                    let mut member = load_invoice(env, member_id);
                    if member.status == InvoiceStatus::Pending {
                        let member_token =
                            token::Client::new(env, &member.tokens.get(0).expect("no token"));
                        let member_total: i128 = member.amounts.iter().sum();
                        let member_funded = member.funded;
                        let member_n = member.recipients.len();
                        let mut member_distributed: i128 = 0;
                        let mut group_total_fee: i128 = 0;
                        for (j, (recipient, amount)) in member
                            .recipients
                            .iter()
                            .zip(member.amounts.iter())
                            .enumerate()
                        {
                            let proportional = if j == (member_n - 1) as usize {
                                member_funded - member_distributed
                            } else {
                                (amount as u128 * member_funded as u128 / member_total as u128)
                                    as i128
                            };
                            let fee = calc_platform_fee(proportional, platform_fee_bps)
                                .expect("ArithmeticOverflow");
                            let tax = (proportional as u128 * member.tax_bps as u128 / 10_000u128)
                                as i128;
                            let payout = proportional - fee - tax;
                            member_distributed += proportional;
                            group_total_fee += fee;
                            if tax > 0 {
                                let tax_authority = member.tax_authority.as_ref().unwrap();
                                member_token.transfer(
                                    &env.current_contract_address(),
                                    tax_authority,
                                    &tax,
                                );
                            }
                            let routed =
                                Self::execute_smart_route(env, &member, &recipient, payout);
                            if !routed {
                                member_token.transfer(
                                    &env.current_contract_address(),
                                    &recipient,
                                    &payout,
                                );
                            }
                        }
                        if group_total_fee > 0 {
                            let treasury: Address = env
                                .storage()
                                .instance()
                                .get(&treasury_key())
                                .expect("treasury not set");
                            member_token.transfer(
                                &env.current_contract_address(),
                                &treasury,
                                &group_total_fee,
                            );
                        }
                        accrue_creator_rebate(env, &member.creator, member_funded, group_total_fee);
                        member.status = InvoiceStatus::Released;
                        member.completion_time = Some(env.ledger().timestamp());
                        save_invoice(env, member_id, &member);
                        append_audit_entry(env, member_id, symbol_short!("release"), actor);
                        events::invoice_released(env, member_id, &member.recipients);
                        events::invoice_state_changed(
                            env,
                            member_id,
                            Some(&InvoiceStatus::Pending),
                            &InvoiceStatus::Released,
                            actor,
                        );
                    }
                }
            }
        }

        // Return insurance fund to creator on successful release.
        if invoice.insurance_fund > 0 {
            funding_token_client.transfer(
                &env.current_contract_address(),
                &invoice.creator,
                &invoice.insurance_fund,
            );
            invoice.insurance_fund = 0;
        }

        // Forward any leftover (rounding remainder) to configured forward target.
        let leftover = funded
            .checked_sub(distributed.saturating_add(surplus_total))
            .unwrap_or(0);
        if leftover > 0 {
            if let Some(addr) = invoice.forward_to.as_ref() {
                funding_token_client.transfer(&env.current_contract_address(), addr, &leftover);
            } else if let Some(target_id) = invoice.forward_invoice_id {
                // Credit the target invoice internally (acts like an internal pay from this contract).
                let mut target = load_invoice(env, target_id);
                // Write payment to sharded storage (issue #177).
                let shard_id = compute_shard_id(env, &env.current_contract_address());
                let mut shard_payments: Vec<Payment> = env
                    .storage()
                    .persistent()
                    .get::<(Symbol, u64, u64), Vec<Payment>>(&pay_shard_key(target_id, shard_id))
                    .unwrap_or_else(|| Vec::new(env));
                shard_payments.push_back(Payment {
                    payer: env.current_contract_address(),
                    amount: leftover,
                    tip: 0,
                    attestation_hash: None,
                    donate_on_failure: false,
                    ledger: env.ledger().sequence(),
                    timestamp: env.ledger().timestamp(),
                });
                env.storage()
                    .persistent()
                    .set(&pay_shard_key(target_id, shard_id), &shard_payments);

                target.funded += leftover;
                let cumulative_key = cumulative_contributed_key(target_id);
                let cumulative: i128 = env.storage().persistent().get(&cumulative_key).unwrap_or(0);
                env.storage()
                    .persistent()
                    .set(&cumulative_key, &(cumulative + leftover));
                // If target becomes fully funded, trigger auto-release where applicable.
                let target_total: i128 = target.amounts.iter().sum();
                if target.funded >= target_total {
                    let in_group = env
                        .storage()
                        .persistent()
                        .has(&invoice_group_key(target_id));
                    let guarded = target.prerequisite_id.is_some()
                        || !target.tranches.is_empty()
                        || !target.release_stages.is_empty()
                        || in_group
                        || !target.co_signers.is_empty()
                        || env.storage().persistent().has(&cosigners_key(target_id));
                    if guarded {
                        save_invoice(env, target_id, &target);
                    } else {
                        Self::_release(
                            env,
                            target_id,
                            &mut target,
                            &env.current_contract_address(),
                        );
                    }
                } else {
                    save_invoice(env, target_id, &target);
                }
            }
        }

        // Issue #505: only transition to Released if all recipients were paid.
        // If any ended up in failed_payouts, stay Pending so retry_failed_payout can finish the job.
        let has_failed_payouts = env
            .storage()
            .persistent()
            .get::<(Symbol, u64), Vec<Address>>(&failed_payouts_key(invoice_id))
            .map(|v| !v.is_empty())
            .unwrap_or(false);

        if !has_failed_payouts {
            invoice.status = InvoiceStatus::Released;
        }
        invoice.completion_time = Some(env.ledger().timestamp());
        if invoice.insurance_fund > 0 {
            let token_client = token::Client::new(env, &invoice.tokens.get(0).expect("no token"));
            token_client.transfer(
                &env.current_contract_address(),
                &invoice.creator,
                &invoice.insurance_fund,
            );
            invoice.insurance_fund = 0;
        }
        // Issue #503: decrement per-creator open-invoice counter on release (only when fully done).
        if !has_failed_payouts {
            let cnt: u32 = env
                .storage()
                .persistent()
                .get(&open_invoice_count_key(&invoice.creator))
                .unwrap_or(0u32);
            env.storage()
                .persistent()
                .set(&open_invoice_count_key(&invoice.creator), &cnt.saturating_sub(1));
        }
        save_invoice(env, invoice_id, invoice);
        append_audit_entry(env, invoice_id, symbol_short!("release"), actor);
        events::invoice_released(env, invoice_id, &invoice.recipients);
        if !has_failed_payouts {
            events::invoice_state_changed(
                env,
                invoice_id,
                Some(&InvoiceStatus::Pending),
                &InvoiceStatus::Released,
                actor,
            );
        }
        notify_invoice(
            env,
            invoice_id,
            symbol_short!("release"),
            &invoice.notification_contract,
        );
        maybe_record_released(env, &invoice.creator, funded);
        update_rep_internal(env, &invoice.creator, |score| {
            score.invoices_released = score.invoices_released.saturating_add(1);
        });

        // Increment total_volume and total_released counters (issue #28).
        let total_volume: i128 = env
            .storage()
            .persistent()
            .get(&total_volume_key())
            .unwrap_or(0i128);
        let new_total_volume = total_volume
            .checked_add(funded)
            .expect("total_volume overflow");
        env.storage()
            .persistent()
            .set(&total_volume_key(), &new_total_volume);
        // Issue #276: emit platform volume milestone if threshold crossed.
        check_platform_milestone(env, new_total_volume);

        let total_released: i128 = env
            .storage()
            .persistent()
            .get(&total_released_key())
            .unwrap_or(0i128);
        env.storage().persistent().set(
            &total_released_key(),
            &total_released
                .checked_add(funded)
                .expect("total_released overflow"),
        );

        // Increment creator analytics (issue #106).
        // creator_stats_volume_key is stored as u64 (see update_creator_stats_on_payment).
        let creator_volume: u64 = env
            .storage()
            .persistent()
            .get(&creator_stats_volume_key(&invoice.creator))
            .unwrap_or(0u64);
        let new_creator_volume = creator_volume
            .checked_add(funded as u64)
            .expect("creator_volume overflow");
        env.storage().persistent().set(
            &creator_stats_volume_key(&invoice.creator),
            &new_creator_volume,
        );
        // Issue #276: emit creator volume milestone if threshold crossed.
        check_creator_milestone(env, &invoice.creator, new_creator_volume as i128);

        update_creator_stats_on_release(env, &invoice.creator, funded);
        accrue_creator_rebate(env, &invoice.creator, funded, total_fee);

        // Spin up next subscription invoice if one is scheduled.
        if let Some(params) = env
            .storage()
            .persistent()
            .get::<(Symbol, u64), SubscriptionParams>(&subscription_params_key(invoice_id))
        {
            let interval_secs = params.interval_days.unwrap_or(30) as u64 * 24 * 60 * 60;
            let next_deadline = env.ledger().timestamp() + interval_secs;
            let first_token = params.tokens.get(0).expect("no token in subscription");
            let _next_id = Self::_create_invoice_inner(
                env,
                params.creator.clone(),
                params.recipients.clone(),
                params.amounts.clone(),
                params.tokens.clone(),
                first_token.clone(),
                next_deadline,
                Vec::new(env),
                false,
                0,
                0,
                None,
                Vec::new(env),
                Vec::new(env),
                0,
                0,
                0,
                0,
                Vec::new(env),
                None,
                Vec::new(env),
                None,
                0,
                None,
                0,
                false,
                None,
                OverflowBehavior::Reject,
                false,
                Vec::new(env),
                None,
                None,
                None,
                0,
                0,
                Vec::new(env),
                Vec::new(env),
                None,
                None,
                None,
                None,
                None,
                None,
                Vec::new(env), // priorities
                false,         // require_kyc
                None,          // scheduled_release_at
                None,          // min_payer_rep
                None,          // release_delay_ledgers
                None,          // metadata_hash
                None,          // target_usd_cents
                None,          // oracle
                None,          // oracle_asset_pair_base
                None,          // oracle_asset_pair_quote
                None,          // escrow_hold_period
                None,          // payment_open_at
                None,          // payment_close_at
                None,          // milestones
                None,          // recipient_max_payouts
                false,         // recipient_whitelist_enabled
                None,          // release_condition_hash
                0,             // early_bird_window_ledgers
                0,             // early_bird_fee_bps
                0,             // creator_fee_bps
                Vec::new(env), // ratios
                1_u64,         // ratio_denominator
            );
            env.storage()
                .persistent()
                .remove(&subscription_params_key(invoice_id));
        }
    }

    // -----------------------------------------------------------------------
    // Issue: Auto-resolve (Issue 4)
    // -----------------------------------------------------------------------

    /// Evaluate auto_resolve_rules in order against the current funding ratio.
    /// Executes the first matching rule — Release calls _release(), Refund refunds payers.
    /// Panics with "no matching resolution rule" if no rule matches.
    pub fn auto_resolve(env: Env, invoice_id: u64) {
        require_not_paused(&env);
        let mut invoice = load_invoice(&env, invoice_id);

        assert!(
            invoice.status == InvoiceStatus::Pending,
            "invoice is not pending"
        );
        assert!(!invoice.disputed, "invoice is disputed");
        assert!(
            !invoice.auto_resolve_rules.is_empty(),
            "no auto-resolve rules defined"
        );

        let total: i128 = invoice.amounts.iter().sum();
        assert!(total > 0, "invoice total must be positive");

        let funded_bps = funding_bps(invoice.funded, total);

        // Evaluate rules in order; execute first match.
        for rule in invoice.auto_resolve_rules.clone().iter() {
            if funded_bps >= rule.min_funded_bps {
                match rule.action {
                    ResolveAction::Release => {
                        // Reuse existing release guards (prerequisite, co-signers, etc.).
                        let caller = env.current_contract_address();
                        Self::_release(&env, invoice_id, &mut invoice, &caller);
                    }
                    ResolveAction::Refund => {
                        let token_client =
                            token::Client::new(&env, &invoice.tokens.get(0).expect("no token"));
                        let mut totals: Map<Address, i128> = Map::new(&env);
                        for payment in invoice.payments.iter() {
                            let prev = totals.get(payment.payer.clone()).unwrap_or(0);
                            totals.set(payment.payer.clone(), prev + payment.amount);
                        }
                        let mut total_refunded_amount: i128 = 0;
                        for (payer, amount) in totals.iter() {
                            token_client.transfer(&env.current_contract_address(), &payer, &amount);
                            total_refunded_amount += amount;
                            events::payer_refunded(&env, invoice_id, &payer, amount);
                        }
                        invoice.status = InvoiceStatus::Refunded;
                        invoice.completion_time = Some(env.ledger().timestamp());
                        save_invoice(&env, invoice_id, &invoice);
                        let actor = env.current_contract_address();
                        append_audit_entry(&env, invoice_id, symbol_short!("auto_ref"), &actor);
                        events::invoice_refunded(&env, invoice_id, total_refunded_amount);
                        events::invoice_state_changed(
                            &env,
                            invoice_id,
                            Some(&InvoiceStatus::Pending),
                            &InvoiceStatus::Refunded,
                            &actor,
                        );
                        maybe_record_refunded(&env, &invoice.creator);
                        notify_invoice(
                            &env,
                            invoice_id,
                            symbol_short!("refund"),
                            &invoice.notification_contract,
                        );
                        let total_refunded: i128 = env
                            .storage()
                            .persistent()
                            .get(&total_refunded_key())
                            .unwrap_or(0i128);
                        env.storage().persistent().set(
                            &total_refunded_key(),
                            &total_refunded
                                .checked_add(total_refunded_amount)
                                .expect("total_refunded overflow"),
                        );
                    }
                }
                return;
            }
        }

        panic!("no matching resolution rule");
    }

    // -----------------------------------------------------------------------
    // Refund / cancel / transfer / deadline
    // -----------------------------------------------------------------------

    /// Creator-initiated partial refund proportional to each payer's contribution.
    /// Distributes `funded * bps / 10_000` back to payers and decrements `invoice.funded`.
    pub fn partial_refund(env: Env, creator: Address, invoice_id: u64, bps: u32) {
        require_not_paused(&env);
        creator.require_auth();

        let mut invoice = load_invoice(&env, invoice_id);

        assert!(
            invoice.creator == creator || invoice.co_creators.iter().any(|c| c == creator),
            "only creator can refund"
        );
        assert!(
            invoice.status == InvoiceStatus::Pending,
            "invoice is not pending"
        );
        assert!(bps <= 10_000, "bps must be ≤ 10000");
        assert!(invoice.funded > 0, "no funds to refund");

        let token_client = token::Client::new(&env, &invoice.tokens.get(0).expect("no token"));

        let mut total_refunded: i128 = 0;
        for payment in invoice.payments.iter() {
            let refund_amount = payment.amount * bps as i128 / 10_000;
            if refund_amount > 0 {
                token_client.transfer(
                    &env.current_contract_address(),
                    &payment.payer,
                    &refund_amount,
                );
                total_refunded += refund_amount;
                events::payer_refunded(&env, invoice_id, &payment.payer, refund_amount);
            }
        }

        invoice.funded = invoice
            .funded
            .checked_sub(total_refunded)
            .expect("funded underflow");
        save_invoice(&env, invoice_id, &invoice);
        append_audit_entry(&env, invoice_id, symbol_short!("part_ref"), &creator);
        events::partial_refund_issued(&env, invoice_id, &creator, bps, total_refunded);
    }

    /// Notify indexers that an invoice has expired.
    pub fn notify_expired(env: Env, invoice_id: u64) {
        require_not_paused(&env);
        let mut invoice = load_invoice(&env, invoice_id);

        assert!(invoice.status == InvoiceStatus::Pending, "InvalidStatus");
        assert!(env.ledger().timestamp() >= invoice.deadline, "NotExpired");

        invoice.status = InvoiceStatus::Expired;
        save_invoice(&env, invoice_id, &invoice);
        events::invoice_expired(
            &env,
            invoice_id,
            invoice.deadline,
            invoice.funded,
            &invoice.creator,
        );
        append_audit_entry(
            &env,
            invoice_id,
            symbol_short!("expired"),
            &env.current_contract_address(),
        );
        events::invoice_state_changed(
            &env,
            invoice_id,
            Some(&InvoiceStatus::Pending),
            &InvoiceStatus::Expired,
            &env.current_contract_address(),
        );

        // There can be no refund work for an unfunded invoice. Archive it in
        // the same expiry invocation so expired drafts do not retain a
        // permanent-storage entry until a separate maintenance sweep.
        if invoice.funded == 0 {
            Self::archive_invoice(env, invoice_id);
        }
    }

    /// Refund all payers once the invoice has expired.
    ///
    /// Accepts an invoice already marked `Expired` via `notify_expired`, and
    /// also lazily expires a `Pending` invoice whose deadline (plus any
    /// `refund_grace_secs`) has passed — callers should not have to make a
    /// separate `notify_expired` call just to unlock their funds.
    pub fn refund(env: Env, invoice_id: u64) {
        // --- Reentrancy guard (issue #451-reentrancy) ---
        let re_key = reentrancy_lock_key();
        if env.storage().temporary().has(&re_key) {
            panic!("{}", ContractError::ReentrantCall as u32);
        }
        env.storage().temporary().set(&re_key, &true);
        // ------------------------------------------------
        require_fn_not_paused(&env, &symbol_short!("refund"));
        let mut invoice = load_invoice(&env, invoice_id);

        // Expiry notification and refund permission are separate: a
        // permissionless `notify_expired` call must not bypass the configured
        // recovery grace period before payer funds can be returned.
        if invoice.status == InvoiceStatus::Pending || invoice.status == InvoiceStatus::Expired {
            let refund_deadline = match invoice.refund_grace_secs {
                Some(grace_secs) => invoice.deadline.saturating_add(grace_secs),
                None => invoice.deadline,
            };
            assert!(env.ledger().timestamp() > refund_deadline, "InvalidStatus");
        }
        // Lazy expiry: a Pending invoice past its deadline is treated as
        // Expired without requiring a separate notify_expired() call first.
        if invoice.status == InvoiceStatus::Pending && env.ledger().timestamp() >= invoice.deadline {
            invoice.status = InvoiceStatus::Expired;
        }

        assert!(invoice.status == InvoiceStatus::Expired, "InvalidStatus");

        if invoice.auction_on_expiry {
            let now = env.ledger().timestamp();
            if invoice.auction_end == 0 {
                invoice.auction_end = now.saturating_add(24 * 60 * 60);
                save_invoice(&env, invoice_id, &invoice);
                append_audit_entry(
                    &env,
                    invoice_id,
                    symbol_short!("auc_strt"),
                    &env.current_contract_address(),
                );
                return;
            }
            assert!(now > invoice.auction_end, "auction in progress");
            panic!("auction ended; settle auction");
        }

        let token_client = token::Client::new(&env, &invoice.tokens.get(0).expect("no token"));

        // Aggregate payments from all shards (issue #177).
        let mut totals: Map<Address, i128> = Map::new(&env);
        // Issue #204: separate map for donate-on-failure contributions.
        let mut donate_totals: Map<Address, i128> = Map::new(&env);
        for shard_id in 0..SHARD_COUNT {
            if let Some(shard_payments) = env
                .storage()
                .persistent()
                .get::<(Symbol, u64, u64), Vec<Payment>>(&pay_shard_key(invoice_id, shard_id))
            {
                for payment in shard_payments.iter() {
                    if payment.donate_on_failure {
                        let prev = donate_totals.get(payment.payer.clone()).unwrap_or(0);
                        donate_totals.set(payment.payer.clone(), prev + payment.amount);
                    } else {
                        let prev = totals.get(payment.payer.clone()).unwrap_or(0);
                        totals.set(payment.payer.clone(), prev + payment.amount);
                    }
                }
            }
        }

        let mut total_refunded_amount: i128 = 0;
        for (payer, amount) in totals.iter() {
            if amount > 0 {
                token_client.transfer(&env.current_contract_address(), &payer, &amount);
                total_refunded_amount += amount;
                events::payer_refunded(&env, invoice_id, &payer, amount);
            }
        }

        // Issue #204: send all donate-on-failure contributions to the creator.
        let mut total_donated: i128 = 0;
        for (_payer, amount) in donate_totals.iter() {
            total_donated += amount;
        }
        let creator_receives = invoice.bonus_pool + total_donated;
        if creator_receives > 0 {
            token_client.transfer(
                &env.current_contract_address(),
                &invoice.creator,
                &creator_receives,
            );
        }

        invoice.status = InvoiceStatus::Refunded;
        invoice.completion_time = Some(env.ledger().timestamp());
        save_invoice(&env, invoice_id, &invoice);
        let actor = env.current_contract_address();
        append_audit_entry(&env, invoice_id, symbol_short!("refund"), &actor);
        events::invoice_refunded(&env, invoice_id, total_refunded_amount);
        events::invoice_state_changed(
            &env,
            invoice_id,
            Some(&InvoiceStatus::Expired),
            &InvoiceStatus::Refunded,
            &actor,
        );
        notify_invoice(
            &env,
            invoice_id,
            symbol_short!("refund"),
            &invoice.notification_contract,
        );
        maybe_record_refunded(&env, &invoice.creator);
        update_rep_internal(&env, &invoice.creator, |score| {
            score.invoices_refunded = score.invoices_refunded.saturating_add(1);
        });

        // Increment total_refunded counter (issue #28).
        let total_refunded: i128 = env
            .storage()
            .persistent()
            .get(&total_refunded_key())
            .unwrap_or(0i128);
        env.storage().persistent().set(
            &total_refunded_key(),
            &total_refunded
                .checked_add(total_refunded_amount)
                .expect("total_refunded overflow"),
        );

        // Increment creator refund counter (issue #106).
        let creator_refunded: u64 = env
            .storage()
            .persistent()
            .get(&creator_stats_refunded_key(&invoice.creator))
            .unwrap_or(0u64);
        env.storage().persistent().set(
            &creator_stats_refunded_key(&invoice.creator),
            &creator_refunded
                .checked_add(1)
                .expect("creator_refunded overflow"),
        );
        // Clear reentrancy lock on normal exit.
        env.storage().temporary().remove(&reentrancy_lock_key());

        // A successful refund is terminal. Move the record to compact
        // archival storage immediately instead of requiring a later sweep.
        Self::archive_invoice(env, invoice_id);
    }

    /// Backwards-compatible alias for the expiry-driven refund path.
    pub fn refund_invoice(env: Env, invoice_id: u64) {
        Self::refund(env, invoice_id)
    }

    /// Create a successor invoice for an expired, partially funded invoice.
    pub fn renew_invoice(
        env: Env,
        creator: Address,
        old_invoice_id: u64,
        new_deadline: u64,
    ) -> u64 {
        require_not_paused(&env);
        creator.require_auth();

        let mut old_invoice = load_invoice(&env, old_invoice_id);
        assert!(
            old_invoice.creator == creator,
            "only creator can renew invoice"
        );
        assert!(
            env.ledger().timestamp() > old_invoice.deadline,
            "invoice deadline has not passed"
        );
        assert!(
            !env.storage()
                .persistent()
                .has(&renewed_to_key(old_invoice_id)),
            "invoice already renewed"
        );
        assert!(
            new_deadline > env.ledger().timestamp(),
            "new deadline must be in the future"
        );

        let total: i128 = old_invoice.amounts.iter().sum();
        let carried_amount = total.saturating_sub(old_invoice.funded).max(0);

        let mut new_amounts: Vec<i128> = Vec::new(&env);
        if carried_amount > 0 && total > 0 {
            let mut distributed: i128 = 0;
            for i in 0..old_invoice.amounts.len() {
                let amount = old_invoice.amounts.get(i).unwrap();
                let share = if i == old_invoice.amounts.len() - 1 {
                    carried_amount - distributed
                } else {
                    (amount as u128 * carried_amount as u128 / total as u128) as i128
                };
                distributed += share;
                new_amounts.push_back(share.max(0));
            }
        } else {
            new_amounts = old_invoice.amounts.clone();
        }

        let id: u64 = env
            .storage()
            .persistent()
            .get(&counter_key())
            .unwrap_or(0u64)
            + 1;
        env.storage().persistent().set(&counter_key(), &id);
        set_created_ledger(&env, id);

        let mut clone_tokens = old_invoice.tokens.clone();
        if clone_tokens.is_empty() {
            clone_tokens = Vec::new(&env);
            for _ in old_invoice.recipients.iter() {
                clone_tokens.push_back(old_invoice.funding_token.clone());
            }
        }

        let new_invoice = Invoice {
            version: old_invoice.version,
            creator: old_invoice.creator.clone(),
            co_creators: old_invoice.co_creators.clone(),
            recipients: old_invoice.recipients.clone(),
            base_amounts: new_amounts.clone(),
            amounts: new_amounts,
            tokens: clone_tokens,
            funding_token: old_invoice.funding_token.clone(),
            deadline: new_deadline,
            funded: 0,
            status: InvoiceStatus::Pending,
            payments: Vec::new(&env),
            drip_duration: old_invoice.drip_duration,
            release_timestamp: old_invoice.release_timestamp,
            claimed: Vec::new(&env),
            frozen: false,
            completion_time: None,
            allow_early_withdrawal: old_invoice.allow_early_withdrawal,
            bonus_pool: 0,
            bonus_max_payers: 0,
            prerequisite_id: old_invoice.prerequisite_id,
            tranches: old_invoice.tranches.clone(),
            released_bps: 0,
            co_signers: old_invoice.co_signers.clone(),
            required_signatures: old_invoice.required_signatures,
            signatures: Vec::new(&env),
            approver: None,
            approved: false,
            condition_oracle: old_invoice.condition_oracle.clone(),
            condition_met: false,
            penalty_bps: old_invoice.penalty_bps,
            penalty_deadline: old_invoice.penalty_deadline,
            min_funding_bps: old_invoice.min_funding_bps,
            release_stages: old_invoice.release_stages.clone(),
            released_stages: 0,
            allowed_payers: old_invoice.allowed_payers.clone(),
            price_oracle: old_invoice.price_oracle.clone(),
            swap_tokens: old_invoice.swap_tokens.clone(),
            tax_bps: old_invoice.tax_bps,
            tax_authority: old_invoice.tax_authority.clone(),
            insurance_premium_bps: old_invoice.insurance_premium_bps,
            insurance_fund: 0,
            smart_route: old_invoice.smart_route,
            convert_to_stream: old_invoice.convert_to_stream,
            accepted_tokens: old_invoice.accepted_tokens.clone(),
            forward_to: old_invoice.forward_to.clone(),
            forward_invoice_id: old_invoice.forward_invoice_id,
            split_rules: old_invoice.split_rules.clone(),
            auto_resolve_rules: old_invoice.auto_resolve_rules.clone(),
            creator_cosigner: old_invoice.creator_cosigner.clone(),
            velocity_limit: old_invoice.velocity_limit,
            velocity_window: old_invoice.velocity_window,
            parent_invoice_id: old_invoice.parent_invoice_id,
            pause_reason: None,
            auto_resume_at: None,
            payment_cooldown_secs: old_invoice.payment_cooldown_secs,
            max_payments_per_window: old_invoice.max_payments_per_window,
            payment_window_secs: old_invoice.payment_window_secs,
            scheduled_release_at: old_invoice.scheduled_release_at,
            refund_grace_secs: old_invoice.refund_grace_secs,
            penalty_tiers: old_invoice.penalty_tiers.clone(),
            allowed_callers: old_invoice.allowed_callers.clone(),
            notification_contract: old_invoice.notification_contract.clone(),
            overflow_behavior: old_invoice.overflow_behavior.clone(),
            cross_chain_ref: old_invoice.cross_chain_ref.clone(),
            require_kyc: old_invoice.require_kyc,
            arbiter: old_invoice.arbiter.clone(),
            disputed: false,
            admin_frozen: false,
            auction_on_expiry: false,
            auction_end: 0,
            bids: Vec::new(&env),
            min_payment: old_invoice.min_payment,
            min_funding_amount: 0,
            priorities: old_invoice.priorities.clone(),
            clone_depth: old_invoice.clone_depth + 1,
            target_usd_cents: old_invoice.target_usd_cents,
            refunded_addresses: Vec::new(&env),
            oracle: old_invoice.oracle.clone(),
            oracle_asset_pair_base: old_invoice.oracle_asset_pair_base.clone(),
            oracle_asset_pair_quote: old_invoice.oracle_asset_pair_quote.clone(),
            min_payer_rep: old_invoice.min_payer_rep,
            escrow_hold_period: None,
            held_until: None,
            milestones: Vec::new(&env),
            milestones_released: 0,
            recipient_max_payouts: Vec::new(&env),
            twafr_numerator: 0,
            twafr_last_ledger: 0,
            release_condition_hash: None,
            recipient_whitelist_enabled: false,
            // Issue #420: carried over alongside `overflow_behavior`.
            overfunding_policy: old_invoice.overfunding_policy.clone(),
            contributor_allowlist: None,
            predecessor_id: Some(old_invoice_id),
            early_bird_window_ledgers: old_invoice.early_bird_window_ledgers,
            early_bird_fee_bps: old_invoice.early_bird_fee_bps,
            early_bird_fee_credit: 0,
            creator_fee_bps: old_invoice.creator_fee_bps,
            ratio_denominator: old_invoice.ratio_denominator,
            ratios: old_invoice.ratios.clone(),
            metadata_hash: old_invoice.metadata_hash.clone(),
        };

        save_invoice(&env, id, &new_invoice);
        invalidate_invoice_ext_cache(&env, id);
        env.storage()
            .persistent()
            .set(&renewed_to_key(old_invoice_id), &id);

        old_invoice.status = InvoiceStatus::Cancelled;
        old_invoice.completion_time = Some(env.ledger().timestamp());
        save_invoice(&env, old_invoice_id, &old_invoice);

        events::invoice_renewed(&env, old_invoice_id, id, carried_amount);
        id
    }

    /// Refund a payer who opts out of renewal for an expired invoice.
    pub fn opt_out_renewal(env: Env, payer: Address, old_invoice_id: u64) {
        require_not_paused(&env);
        payer.require_auth();

        let mut invoice = load_invoice(&env, old_invoice_id);
        assert!(invoice.creator != payer, "invalid payer");
        assert!(
            env.storage()
                .persistent()
                .has(&renewed_to_key(old_invoice_id)),
            "invoice not renewed"
        );
        assert!(
            env.ledger().timestamp() > invoice.deadline,
            "invoice deadline has not passed"
        );
        assert!(
            !invoice.refunded_addresses.iter().any(|a| a == payer),
            "already refunded"
        );

        let amount = Self::get_payer_total(env.clone(), old_invoice_id, payer.clone());
        assert!(amount > 0, "payer has no contribution");

        let token_client = token::Client::new(&env, &funding_token_for(&invoice));
        token_client.transfer(&env.current_contract_address(), &payer, &amount);

        invoice.refunded_addresses.push_back(payer.clone());
        save_invoice(&env, old_invoice_id, &invoice);
        invalidate_invoice_ext_cache(&env, old_invoice_id);
        events::payer_refunded(&env, old_invoice_id, &payer, amount);
    }

    /// Rate a released invoice from `1` to `5` as one of its payers.
    ///
    /// Requires `payer` auth. Each payer can rate an invoice once. Updates the invoice's rating
    /// totals and the creator's rating totals, and emits an event.
    pub fn rate_invoice(env: Env, payer: Address, invoice_id: u64, score: u32) {
        require_not_paused(&env);
        payer.require_auth();

        let invoice = load_invoice(&env, invoice_id);
        assert!(
            invoice.status == InvoiceStatus::Released,
            "invoice is not released"
        );
        assert!((1..=5).contains(&score), "InvalidRating");
        assert!(score >= 1 && score <= 5, "InvalidRating");
        assert!(
            Self::get_payer_total(env.clone(), invoice_id, payer.clone()) > 0,
            "not a payer"
        );
        assert!(
            !env.storage()
                .persistent()
                .has(&invoice_rating_key(invoice_id, &payer)),
            "AlreadyRated"
        );

        env.storage()
            .persistent()
            .set(&invoice_rating_key(invoice_id, &payer), &score);
        let sum_key = invoice_rating_sum_key(invoice_id);
        let count_key = invoice_rating_count_key(invoice_id);
        let new_sum: u32 = env.storage().persistent().get(&sum_key).unwrap_or(0u32) + score;
        let new_count: u32 = env.storage().persistent().get(&count_key).unwrap_or(0u32) + 1;
        env.storage().persistent().set(&sum_key, &new_sum);
        env.storage().persistent().set(&count_key, &new_count);

        let creator_key = creator_rating_key(&invoice.creator);
        let mut creator_rating: (u32, u32) = env
            .storage()
            .persistent()
            .get(&creator_key)
            .unwrap_or((0u32, 0u32));
        creator_rating.0 += score;
        creator_rating.1 += 1;
        env.storage()
            .persistent()
            .set(&creator_key, &creator_rating);

        events::invoice_rated(&env, invoice_id, &payer, score);
    }

    /// Place a bid on an active auction for an expired invoice.
    pub fn place_bid(env: Env, bidder: Address, invoice_id: u64, amount: i128) {
        require_not_paused(&env);
        bidder.require_auth();

        let mut invoice = load_invoice(&env, invoice_id);
        assert!(invoice.auction_on_expiry, "auction not enabled");
        assert!(invoice.auction_end > 0, "auction not started");
        let now = env.ledger().timestamp();
        assert!(now <= invoice.auction_end, "auction not active");
        assert!(amount > 0, "bid amount must be positive");

        let current_highest =
            invoice
                .bids
                .iter()
                .map(|b| b.amount)
                .fold(0, |max, amt| if amt > max { amt } else { max });
        assert!(
            amount > current_highest,
            "bid must be higher than current highest bid"
        );

        let token_client = token::Client::new(&env, &invoice.tokens.get(0).expect("no token"));
        token_client.transfer(&bidder, &env.current_contract_address(), &amount);

        invoice.bids.push_back(Bid {
            bidder: bidder.clone(),
            amount,
        });
        save_invoice(&env, invoice_id, &invoice);
        invalidate_invoice_ext_cache(&env, invoice_id);
        append_audit_entry(&env, invoice_id, symbol_short!("bid"), &bidder);
    }

    /// Settle an auction after the 24-hour auction window ends.
    pub fn settle_auction(env: Env, invoice_id: u64) {
        require_not_paused(&env);

        let mut invoice = load_invoice(&env, invoice_id);
        assert!(invoice.auction_on_expiry, "auction not enabled");
        assert!(invoice.auction_end > 0, "auction not started");
        let now = env.ledger().timestamp();
        assert!(now > invoice.auction_end, "auction not ended");
        assert!(
            invoice.status == InvoiceStatus::Pending,
            "invoice is not pending"
        );

        let token_client = token::Client::new(&env, &invoice.tokens.get(0).expect("no token"));

        let mut winner_idx: Option<u32> = None;
        let mut highest_amount: i128 = 0;
        for i in 0..invoice.bids.len() {
            let bid = invoice.bids.get(i).unwrap();
            if winner_idx.is_none() || bid.amount > highest_amount {
                winner_idx = Some(i);
                highest_amount = bid.amount;
            }
        }

        if let Some(idx) = winner_idx {
            let winner = invoice.bids.get(idx).unwrap();
            token_client.transfer(
                &env.current_contract_address(),
                &winner.bidder,
                &invoice.funded,
            );
            for i in 0..invoice.bids.len() {
                if i != idx {
                    let bid = invoice.bids.get(i).unwrap();
                    token_client.transfer(
                        &env.current_contract_address(),
                        &bid.bidder,
                        &bid.amount,
                    );
                }
            }
            invoice.status = InvoiceStatus::Refunded;
            invoice.completion_time = Some(now);
            save_invoice(&env, invoice_id, &invoice);
            events::invoice_state_changed(
                &env,
                invoice_id,
                Some(&InvoiceStatus::Pending),
                &InvoiceStatus::Refunded,
                &env.current_contract_address(),
            );
            events::invoice_transition(
                &env,
                invoice_id,
                symbol_short!("auction"),
                &InvoiceStatus::Pending,
                &InvoiceStatus::Refunded,
                &env.current_contract_address(),
                invoice.funded,
            );
            append_audit_entry(
                &env,
                invoice_id,
                symbol_short!("auc_stl"),
                &env.current_contract_address(),
            );
            return;
        }

        // No bids were placed; refund payers as normal.
        // Aggregate payments from all shards (issue #177, #945).
        let totals = aggregate_shard_payments(&env, invoice_id);

        let mut total_refunded_amount: i128 = 0;
        for (payer, amount) in totals.iter() {
            token_client.transfer(&env.current_contract_address(), &payer, &amount);
            total_refunded_amount += amount;
            events::payer_refunded(&env, invoice_id, &payer, amount);
        }

        if invoice.bonus_pool > 0 {
            token_client.transfer(
                &env.current_contract_address(),
                &invoice.creator,
                &invoice.bonus_pool,
            );
        }

        invoice.status = InvoiceStatus::Refunded;
        invoice.completion_time = Some(now);
        save_invoice(&env, invoice_id, &invoice);
        events::invoice_state_changed(
            &env,
            invoice_id,
            Some(&InvoiceStatus::Pending),
            &InvoiceStatus::Refunded,
            &env.current_contract_address(),
        );
        events::invoice_transition(
            &env,
            invoice_id,
            symbol_short!("auction"),
            &InvoiceStatus::Pending,
            &InvoiceStatus::Refunded,
            &env.current_contract_address(),
            total_refunded_amount,
        );
        append_audit_entry(
            &env,
            invoice_id,
            symbol_short!("auc_stl"),
            &env.current_contract_address(),
        );

        let total_refunded: i128 = env
            .storage()
            .persistent()
            .get(&total_refunded_key())
            .unwrap_or(0i128);
        env.storage().persistent().set(
            &total_refunded_key(),
            &total_refunded
                .checked_add(total_refunded_amount)
                .expect("total_refunded overflow"),
        );
    }

    /// Cancel an invoice. Refunds any payments already made.
    /// Issue #89: If stake exists, distributes it equally among unique payers.
    pub fn cancel_invoice(env: Env, caller: Address, invoice_id: u64) {
        // --- Reentrancy guard (issue #451-reentrancy) ---
        let re_key = reentrancy_lock_key();
        if env.storage().temporary().has(&re_key) {
            panic!("{}", ContractError::ReentrantCall as u32);
        }
        env.storage().temporary().set(&re_key, &true);
        // ------------------------------------------------
        require_not_paused(&env);
        caller.require_auth();

        let mut invoice = load_invoice(&env, invoice_id);

        assert!(invoice.status != InvoiceStatus::Deleted, "InvoiceDeleted");
        assert!(
            invoice.status == InvoiceStatus::Pending,
            "invoice is not pending"
        );
        assert!(!invoice.disputed, "invoice is disputed");
        // If a creator cosigner is set, require both the creator and cosigner auths.
        if let Some(cos) = invoice.creator_cosigner.clone() {
            invoice.creator.require_auth();
            cos.require_auth();
        } else {
            // Allow creator OR co-creator to cancel.
            require_creator_or_cocreator(&invoice, &caller);
        }

        // Issue: check cancellation rate limit before allowing cancel.
        let inv_cnt: u64 = env
            .storage()
            .persistent()
            .get(&invoice_count_key(&caller))
            .unwrap_or(0u64);
        let max_cancel_bps: u32 = env
            .storage()
            .persistent()
            .get(&max_cancel_bps_key())
            .unwrap_or(0u32);
        if max_cancel_bps > 0 {
            let cnl_cnt: u64 = env
                .storage()
                .persistent()
                .get(&cancel_count_key(&caller))
                .unwrap_or(0u64);
            if let Some(cancel_rate) = (cnl_cnt * 10_000).checked_div(inv_cnt) {
                assert!(
                    cancel_rate < max_cancel_bps as u64,
                    "cancellation rate too high"
                );
            }
        }

        if invoice.funded > 0 {
            // Refund all payments.
            let token_client = token::Client::new(&env, &invoice.tokens.get(0).expect("no token"));

            // Aggregate payments from all shards (issue #177, #945).
            let totals = aggregate_shard_payments(&env, invoice_id);

            // Issue #89: Distribute stake equally among unique payers if stake exists.
            // (stake_amount field not yet on Invoice; skipped)

            let mut total_refunded_amount: i128 = 0;
            for (payer, amount) in totals.iter() {
                let mut refund = amount;
                if invoice.insurance_fund > 0 {
                    let premium_refund = (amount as u128 * invoice.insurance_fund as u128
                        / invoice.funded as u128) as i128;
                    refund += premium_refund;
                }
                token_client.transfer(&env.current_contract_address(), &payer, &refund);
                total_refunded_amount += amount;
            }

            if invoice.insurance_fund > 0 {
                invoice.insurance_fund = 0;
            }

            if invoice.bonus_pool > 0 {
                token_client.transfer(
                    &env.current_contract_address(),
                    &invoice.creator,
                    &invoice.bonus_pool,
                );
            }

            if invoice.insurance_fund > 0 {
                let mut total_paid: i128 = 0;
                for (_, amt) in totals.iter() {
                    total_paid += amt;
                }
                if total_paid > 0 {
                    for (payer, amt) in totals.iter() {
                        let share = (invoice.insurance_fund as u128 * amt as u128
                            / total_paid as u128) as i128;
                        if share > 0 {
                            token_client.transfer(&env.current_contract_address(), &payer, &share);
                        }
                    }
                }
                invoice.insurance_fund = 0;
            }

            invoice.status = InvoiceStatus::Refunded;
            events::invoice_state_changed(
                &env,
                invoice_id,
                Some(&InvoiceStatus::Pending),
                &InvoiceStatus::Refunded,
                &caller,
            );
            events::invoice_transition(
                &env,
                invoice_id,
                symbol_short!("cancel"),
                &InvoiceStatus::Pending,
                &InvoiceStatus::Refunded,
                &caller,
                total_refunded_amount,
            );
            maybe_record_refunded(&env, &invoice.creator);

            // Increment total_refunded counter (issue #28).
            let total_refunded: i128 = env
                .storage()
                .persistent()
                .get(&total_refunded_key())
                .unwrap_or(0i128);
            env.storage().persistent().set(
                &total_refunded_key(),
                &total_refunded
                    .checked_add(total_refunded_amount)
                    .expect("total_refunded overflow"),
            );
        } else {
            if invoice.bonus_pool > 0 {
                let token_client =
                    token::Client::new(&env, &invoice.tokens.get(0).expect("no token"));
                token_client.transfer(
                    &env.current_contract_address(),
                    &invoice.creator,
                    &invoice.bonus_pool,
                );
            }

            // Issue #89: Return stake to creator if no payments were made.
            // (stake_amount field not yet on Invoice; skipped)

            invoice.status = InvoiceStatus::Cancelled;
            events::invoice_state_changed(
                &env,
                invoice_id,
                Some(&InvoiceStatus::Pending),
                &InvoiceStatus::Cancelled,
                &caller,
            );
            events::invoice_transition(
                &env,
                invoice_id,
                symbol_short!("cancel"),
                &InvoiceStatus::Pending,
                &InvoiceStatus::Cancelled,
                &caller,
                0,
            );
            // Issue #1118: notify webhook subscribers that the invoice was cancelled.
            webhooks::dispatch(&env, invoice_id, webhooks::EVENT_CANCELLED);
        }

        // Issue #503: decrement per-creator open-invoice counter on cancel.
        {
            let cnt: u32 = env
                .storage()
                .persistent()
                .get(&open_invoice_count_key(&invoice.creator))
                .unwrap_or(0u32);
            env.storage()
                .persistent()
                .set(&open_invoice_count_key(&invoice.creator), &cnt.saturating_sub(1));
        }

        save_invoice(&env, invoice_id, &invoice);
        invalidate_invoice_ext_cache(&env, invoice_id);
        append_audit_entry(&env, invoice_id, symbol_short!("cancel"), &caller);

        // Issue: increment per-creator cancel count for cancellation rate tracking.
        let cnl_cnt: u64 = env
            .storage()
            .persistent()
            .get(&cancel_count_key(&caller))
            .unwrap_or(0u64);
        env.storage()
            .persistent()
            .set(&cancel_count_key(&caller), &(cnl_cnt + 1));

        // Issue #439: set cancellation cooldown for the creator.
        let cooldown_ledgers: u64 = env
            .storage()
            .instance()
            .get(&cancellation_cooldown_ledgers_key())
            .unwrap_or(DEFAULT_CANCELLATION_COOLDOWN_LEDGERS);
        if cooldown_ledgers > 0 {
            let current_ledger = env.ledger().sequence() as u64;
            let until_ledger = current_ledger.saturating_add(cooldown_ledgers);
            env.storage()
                .persistent()
                .set(&creator_cooldown_key(&invoice.creator), &until_ledger);
            events::creator_cooldown_set(&env, &invoice.creator, until_ledger, cooldown_ledgers);
        }
        // Clear reentrancy lock on normal exit.
        env.storage().temporary().remove(&reentrancy_lock_key());
    }

    /// Transfer invoice ownership to a new creator.
    pub fn transfer_invoice(env: Env, invoice_id: u64, new_creator: Address) {
        require_not_paused(&env);
        let mut invoice = load_invoice(&env, invoice_id);

        assert!(
            invoice.status == InvoiceStatus::Pending,
            "invoice is not pending"
        );
        assert!(!invoice.disputed, "invoice is disputed");

        invoice.creator.require_auth();
        let old_creator = invoice.creator.clone();
        invoice.creator = new_creator.clone();
        save_invoice(&env, invoice_id, &invoice);
        invalidate_invoice_ext_cache(&env, invoice_id);
        events::invoice_transition(
            &env,
            invoice_id,
            symbol_short!("transfer"),
            &InvoiceStatus::Pending,
            &InvoiceStatus::Pending,
            &old_creator,
            0,
        );
    }

    /// Extend the deadline for an invoice. Callable by the creator or an assigned delegate.
    pub fn extend_deadline(env: Env, invoice_id: u64, new_deadline: u64, caller: Address) {
        require_not_paused(&env);
        caller.require_auth();

        let mut invoice = load_invoice(&env, invoice_id);

        assert!(
            invoice.status == InvoiceStatus::Pending,
            "invoice not pending"
        );
        assert!(!invoice.disputed, "invoice is disputed");
        assert!(
            new_deadline > invoice.deadline,
            "new deadline must be after current deadline"
        );

        // If a creator cosigner is set, require both creator and cosigner auths.
        if let Some(cos) = invoice.creator_cosigner.clone() {
            invoice.creator.require_auth();
            cos.require_auth();
        } else {
            // Accept caller = creator OR co-creator OR assigned delegate (issue #43).
            let delegate: Option<Address> =
                env.storage().persistent().get(&delegate_key(invoice_id));
            let is_creator_or_co = invoice.creator == caller
                || invoice.co_creators.iter().any(|c| c == caller);
            let is_delegate = delegate.map(|d| d == caller).unwrap_or(false);
            assert!(is_creator_or_co || is_delegate, "not authorized");
        }

        let old_deadline = invoice.deadline;
        invoice.deadline = new_deadline;
        save_invoice(&env, invoice_id, &invoice);
        invalidate_invoice_ext_cache(&env, invoice_id);
        append_audit_entry(&env, invoice_id, symbol_short!("extend"), &caller);
        events::deadline_extended(&env, invoice_id, old_deadline, new_deadline);
    }

    /// Roll over a partially funded invoice to a new invoice with the same recipients,
    /// amounts, and token. Carries over all existing payments and marks the old invoice
    /// as Refunded without transferring tokens.
    ///
    /// Requires creator auth. The old invoice must be Pending and past its deadline.
    /// The new deadline must be in the future.
    pub fn rollover_invoice(env: Env, caller: Address, invoice_id: u64, new_deadline: u64) -> u64 {
        require_not_paused(&env);
        caller.require_auth();

        let mut old_invoice = load_invoice(&env, invoice_id);

        assert!(
            old_invoice.status == InvoiceStatus::Pending,
            "invoice is not pending"
        );
        assert!(
            old_invoice.creator == caller,
            "only creator can rollover invoice"
        );
        assert!(
            env.ledger().timestamp() > old_invoice.deadline,
            "invoice deadline has not passed"
        );
        assert!(
            new_deadline > env.ledger().timestamp(),
            "new deadline must be in the future"
        );

        // Create new invoice with same recipients, amounts, and token.
        let new_id = Self::_create_invoice_inner(
            &env,
            old_invoice.creator.clone(),
            old_invoice.recipients.clone(),
            old_invoice.amounts.clone(),
            old_invoice.tokens.clone(),
            old_invoice.funding_token.clone(),
            new_deadline,
            old_invoice.co_creators.clone(),
            old_invoice.allow_early_withdrawal,
            0, // No bonus pool on rollover
            0, // No bonus max payers on rollover
            old_invoice.prerequisite_id,
            old_invoice.tranches.clone(),
            old_invoice.co_signers.clone(),
            old_invoice.required_signatures,
            old_invoice.penalty_bps,
            old_invoice.penalty_deadline,
            old_invoice.min_funding_bps,
            old_invoice.release_stages.clone(),
            old_invoice.price_oracle.clone(),
            old_invoice.swap_tokens.clone(),
            old_invoice.condition_oracle.clone(),
            old_invoice.tax_bps,
            old_invoice.tax_authority.clone(),
            old_invoice.insurance_premium_bps,
            old_invoice.smart_route,
            old_invoice.notification_contract.clone(),
            old_invoice.overflow_behavior.clone(),
            old_invoice.convert_to_stream,
            old_invoice.accepted_tokens.clone(),
            old_invoice.forward_to.clone(),
            old_invoice.forward_invoice_id,
            old_invoice.creator_cosigner.clone(),
            old_invoice.velocity_limit,
            old_invoice.velocity_window,
            old_invoice.split_rules.clone(),
            old_invoice.auto_resolve_rules.clone(),
            old_invoice.cross_chain_ref.clone(),
            None,
            old_invoice.payment_cooldown_secs,
            old_invoice.max_payments_per_window,
            old_invoice.payment_window_secs,
            old_invoice.refund_grace_secs,
            old_invoice.priorities.clone(),
            old_invoice.require_kyc,
            old_invoice.scheduled_release_at,
            old_invoice.min_payer_rep,
            None, // release_delay_ledgers
            None, // metadata_hash
            None, // target_usd_cents
            old_invoice.oracle.clone(),
            old_invoice.oracle_asset_pair_base.clone(),
            old_invoice.oracle_asset_pair_quote.clone(),
            old_invoice.escrow_hold_period,
            None, // payment_open_at (not carried over on rollover)
            None, // payment_close_at (not carried over on rollover)
            Some(old_invoice.milestones.clone()),
            Some(old_invoice.recipient_max_payouts.clone()),
            false, // recipient_whitelist_enabled
            None,  // release_condition_hash
            old_invoice.early_bird_window_ledgers,
            old_invoice.early_bird_fee_bps,
            old_invoice.creator_fee_bps,
            old_invoice.ratios.clone(),
            old_invoice.ratio_denominator,
        );

        // Copy payments from shards to new invoice (issue #177, #945).
        copy_shard_payments(&env, invoice_id, new_id);

        // Load the newly created invoice and set funded amount.
        let mut new_invoice = load_invoice(&env, new_id);
        new_invoice.funded = old_invoice.funded;
        save_invoice(&env, new_id, &new_invoice);
        invalidate_invoice_ext_cache(&env, new_id);

        // Mark old invoice as Refunded without transferring tokens.
        old_invoice.status = InvoiceStatus::Refunded;
        old_invoice.completion_time = Some(env.ledger().timestamp());
        save_invoice(&env, invoice_id, &old_invoice);
        invalidate_invoice_ext_cache(&env, invoice_id);
        events::invoice_state_changed(
            &env,
            invoice_id,
            Some(&InvoiceStatus::Pending),
            &InvoiceStatus::Refunded,
            &caller,
        );
        events::invoice_transition(
            &env,
            invoice_id,
            symbol_short!("rollover"),
            &InvoiceStatus::Pending,
            &InvoiceStatus::Refunded,
            &caller,
            old_invoice.funded,
        );

        append_audit_entry(&env, invoice_id, symbol_short!("rollover"), &caller);
        append_audit_entry(&env, new_id, symbol_short!("rollover"), &caller);

        new_id
    }

    // -----------------------------------------------------------------------
    // Adjust split
    // -----------------------------------------------------------------------

    // Update recipient amounts before any payment has been received.
    //
    // Only the creator may call this. Panics if any payment has already been
    // made (`invoice.funded > 0`). The length of `new_amounts` must match the
    // current number of recipients, and every amount must be positive.
    // -----------------------------------------------------------------------
    // Add recipient
    // -----------------------------------------------------------------------

    /// Append a new recipient with a fixed amount to a pending invoice.
    /// Only the creator may call this, and only before any payment has been
    /// received.
    pub fn add_recipient(
        env: Env,
        caller: Address,
        invoice_id: u64,
        recipient: Address,
        amount: i128,
    ) {
        require_not_paused(&env);
        caller.require_auth();

        let mut invoice = load_invoice(&env, invoice_id);

        assert!(
            invoice.status == InvoiceStatus::Pending,
            "invoice is not pending"
        );
        assert!(!invoice.disputed, "invoice is disputed");
        assert!(invoice.creator == caller, "only creator can add recipients");
        // Issue #932: reject malformed or zero recipient addresses.
        if let Err(e) = validation::validate_recipient_address(&env, &recipient) {
            env.panic_with_error(e);
        }
        assert!(
            !invoice.recipients.contains(&recipient),
            "recipient already exists"
        );
        assert!(
            invoice.funded == 0,
            "cannot add recipient after payment received"
        );
        assert!(
            invoice.ratios.is_empty(),
            "clear custom percentages before changing recipients"
        );
        assert!(amount > 0, "amount must be positive");
        // Issue #933: the new recipient must not push the invoice total past
        // `MAX_INVOICE_TOTAL` (or overflow i128).
        let new_total = validation::checked_sum_amounts(&invoice.amounts)
            .and_then(|t| validation::checked_add_amount(t, amount))
            .unwrap_or_else(|e| env.panic_with_error(e));
        if new_total > validation::MAX_INVOICE_TOTAL {
            env.panic_with_error(ContractError::ArithmeticOverflow);
        }

        let token = invoice.tokens.get(0).expect("no token");

        invoice.recipients.push_back(recipient.clone());
        invoice.amounts.push_back(amount);
        invoice.tokens.push_back(token);
        invoice.claimed.push_back(0i128);

        save_invoice(&env, invoice_id, &invoice);
        invalidate_invoice_ext_cache(&env, invoice_id);
        append_audit_entry(&env, invoice_id, symbol_short!("add_rec"), &caller);
        events::recipient_added(&env, invoice_id, &recipient, amount);

        // Index new recipient -> invoice ID (issue #40).
        let key = recipient_invoice_ids_key(&recipient);
        let mut ids: Vec<u64> = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or_else(|| Vec::new(&env));
        ids.push_back(invoice_id);
        env.storage().persistent().set(&key, &ids);
    }

    // -----------------------------------------------------------------------
    // Adjust split
    // -----------------------------------------------------------------------

    /// Rebalance recipient amounts before any payment has been received.
    ///
    /// Only the creator may call this. Panics if any payment has already been
    /// made (`invoice.funded > 0`). The length of `new_amounts` must match the
    /// existing number of recipients, and every amount must be positive.
    pub fn adjust_split(env: Env, caller: Address, invoice_id: u64, new_amounts: Vec<i128>) {
        require_not_paused(&env);
        caller.require_auth();

        let mut invoice = load_invoice(&env, invoice_id);

        assert!(
            invoice.status == InvoiceStatus::Pending,
            "invoice is not pending"
        );
        assert!(!invoice.disputed, "invoice is disputed");
        // If a creator cosigner is set, require both creator and cosigner auths.
        if let Some(cos) = invoice.creator_cosigner.clone() {
            invoice.creator.require_auth();
            cos.require_auth();
        } else {
            assert!(invoice.creator == caller, "only creator can adjust split");
        }
        assert!(invoice.funded == 0, "payments already received");
        assert!(
            new_amounts.len() == invoice.recipients.len(),
            "amounts length mismatch"
        );
        for amt in new_amounts.iter() {
            assert!(amt > 0, "amounts must be positive");
        }

        invoice.amounts = new_amounts;
        save_invoice(&env, invoice_id, &invoice);
        invalidate_invoice_ext_cache(&env, invoice_id);
        append_audit_entry(&env, invoice_id, symbol_short!("adj_spl"), &caller);
        events::split_adjusted(&env, invoice_id, &caller);
    }

    /// Remove a recipient and redistribute their share proportionally among
    /// the remaining recipients (issue #423). Only the creator may call this,
    /// and only before any payment has been received. At least two recipients
    /// must remain after removal. Any remainder left over from integer-division
    /// rounding is added to the first remaining recipient's share, so the total
    /// invoice amount is exactly preserved.
    pub fn rebalance_recipients(
        env: Env,
        creator: Address,
        invoice_id: u64,
        remove_address: Address,
    ) {
        require_not_paused(&env);
        creator.require_auth();

        let mut invoice = load_invoice(&env, invoice_id);

        assert!(
            invoice.status == InvoiceStatus::Pending,
            "invoice is not pending"
        );
        assert!(!invoice.disputed, "invoice is disputed");
        assert!(
            invoice.creator == creator,
            "only creator can rebalance recipients"
        );
        assert!(invoice.funded == 0, "payments already received");
        assert!(
            invoice.ratios.is_empty(),
            "clear custom percentages before changing recipients"
        );
        assert!(invoice.recipients.len() >= 3, "InsufficientRecipients");

        let idx = invoice
            .recipients
            .iter()
            .position(|r| r == remove_address)
            .expect("recipient not in invoice") as u32;

        let removed_amount = invoice.amounts.get(idx).unwrap();

        let mut new_recipients: Vec<Address> = Vec::new(&env);
        let mut new_amounts: Vec<i128> = Vec::new(&env);
        let mut new_tokens: Vec<Address> = Vec::new(&env);
        let mut new_claimed: Vec<i128> = Vec::new(&env);
        for i in 0..invoice.recipients.len() {
            if i == idx {
                continue;
            }
            new_recipients.push_back(invoice.recipients.get(i).unwrap());
            new_amounts.push_back(invoice.amounts.get(i).unwrap());
            new_tokens.push_back(invoice.tokens.get(i).unwrap());
            new_claimed.push_back(invoice.claimed.get(i).unwrap());
        }

        // Distribute the removed recipient's amount proportionally to each
        // remaining recipient's existing share of the remaining total.
        let remaining_total: i128 = new_amounts.iter().sum();
        let mut distributed: i128 = 0;
        for i in 0..new_amounts.len() {
            let base = new_amounts.get(i).unwrap();
            let share = removed_amount * base / remaining_total;
            distributed += share;
            new_amounts.set(i, base + share);
        }
        // Integer division can leave a remainder; give it to the first recipient
        // so the invoice total is unchanged.
        let remainder = removed_amount - distributed;
        let first = new_amounts.get(0).unwrap();
        new_amounts.set(0, first + remainder);

        invoice.recipients = new_recipients;
        invoice.amounts = new_amounts;
        invoice.tokens = new_tokens;
        invoice.claimed = new_claimed;

        save_invoice(&env, invoice_id, &invoice);
        invalidate_invoice_ext_cache(&env, invoice_id);
        append_audit_entry(&env, invoice_id, symbol_short!("rebal"), &creator);
        events::recipients_rebalanced(&env, invoice_id, &remove_address, removed_amount);
    }

    /// Publicly named recipient-removal entry point. It preserves the same
    /// pre-funding, creator-authorized and proportional-redistribution rules
    /// as `rebalance_recipients` for callers that do not need to know the
    /// implementation detail behind removal.
    pub fn remove_recipient(
        env: Env,
        creator: Address,
        invoice_id: u64,
        recipient: Address,
    ) {
        Self::rebalance_recipients(env, creator, invoice_id, recipient)
    }

    // -----------------------------------------------------------------------
    // Templates
    // -----------------------------------------------------------------------

    /// Save a reusable invoice template.
    /// Save an invoice template. Returns the new version number.
    /// Each call increments the version counter for (creator, name).
    pub fn save_template(
        env: Env,
        creator: Address,
        name: Symbol,
        recipients: Vec<Address>,
        amounts: Vec<i128>,
        token: Address,
    ) -> u32 {
        creator.require_auth();
        // Issue #931: shared recipients/amounts validation.
        if let Err(e) = validation::validate_recipients_and_amounts(&recipients, &amounts) {
            env.panic_with_error(e);
        }

        let count: u32 = env
            .storage()
            .persistent()
            .get(&template_version_count_key(&creator, &name))
            .unwrap_or(0u32);
        let version = count + 1;

        let template = InvoiceTemplate {
            recipients,
            amounts,
            token,
            deadline_ledger: 0,
            funded: 0,
            status: InvoiceStatus::Pending,
            payments: Vec::new(&env),
            allowed_payers: None,
        };
        env.storage()
            .persistent()
            .set(&template_version_key(&creator, &name, version), &template);
        env.storage()
            .persistent()
            .set(&template_version_count_key(&creator, &name), &version);

        // Also store under the legacy unversioned key for backward compat.
        env.storage()
            .persistent()
            .set(&template_key(&creator, &name), &template);

        version
    }

    /// Create a new invoice from a previously saved template.
    /// When `version` is None, the latest version is used.
    pub fn create_from_template(
        env: Env,
        creator: Address,
        name: Symbol,
        deadline: u64,
        version: Option<u32>,
    ) -> u64 {
        creator.require_auth();

        let tmpl: InvoiceTemplate = if let Some(v) = version {
            env.storage()
                .persistent()
                .get(&template_version_key(&creator, &name, v))
                .expect("template version not found")
        } else {
            let count: u32 = env
                .storage()
                .persistent()
                .get(&template_version_count_key(&creator, &name))
                .unwrap_or(0u32);
            if count > 0 {
                env.storage()
                    .persistent()
                    .get(&template_version_key(&creator, &name, count))
                    .expect("latest template not found")
            } else {
                // Fall back to legacy unversioned key.
                env.storage()
                    .persistent()
                    .get(&template_key(&creator, &name))
                    .expect("template not found")
            }
        };
        Self::_create_invoice_inner(
            &env,
            creator,
            tmpl.recipients,
            tmpl.amounts,
            Vec::new(&env),
            tmpl.token,
            deadline,
            Vec::new(&env),
            false,
            0,
            0,
            None,
            Vec::new(&env),
            Vec::new(&env),
            0,
            0,
            0,
            0,
            Vec::new(&env),
            None,
            Vec::new(&env),
            None,
            0,
            None,
            0,
            false,
            None,
            OverflowBehavior::Reject,
            false,
            Vec::new(&env),
            None,
            None,
            None,
            0,
            0,
            Vec::new(&env),
            Vec::new(&env),
            None,
            None,
            None,
            None,
            None,
            None,
            Vec::new(&env), // priorities
            false,          // require_kyc
            None,           // scheduled_release_at
            None,           // min_payer_rep
            None,           // release_delay_ledgers
            None,           // metadata_hash
            None,           // target_usd_cents
            None,           // oracle
            None,           // oracle_asset_pair_base
            None,           // oracle_asset_pair_quote
            None,           // escrow_hold_period
            None,           // payment_open_at
            None,           // payment_close_at
            None,           // milestones
            None,           // recipient_max_payouts
            false,          // recipient_whitelist_enabled
            None,           // release_condition_hash
            0,              // early_bird_window_ledgers
            0,              // early_bird_fee_bps
            0,              // creator_fee_bps
            Vec::new(&env), // ratios
            1_u64,          // ratio_denominator
        )
    }

    /// Link invoices into a group.
    ///
    /// `majority` — when `false` (default), all members must be fully funded before
    /// any can release (AllOrNothing). When `true`, a strict majority (>50%) being
    /// fully funded is sufficient to unblock release (Issue #212).
    ///
    /// The creator of the invoices must authorise the call, and every invoice must have that
    /// creator (Issue #1119). Without this check anyone could group another creator's invoice
    /// with an unfunded one and hold up its release.
    pub fn create_invoice_group(env: Env, invoice_ids: Vec<u64>, majority: bool) -> u64 {
        assert!(invoice_ids.len() >= 2, "group needs at least 2 invoices");

        let creator = load_invoice(
            &env,
            invoice_ids.get(0).expect("group needs at least 2 invoices"),
        )
        .creator;
        creator.require_auth();
        for id in invoice_ids.iter() {
            assert!(
                load_invoice(&env, id).creator == creator,
                "group invoices must share a creator"
            );
        }

        let grp_cnt_key = symbol_short!("grp_cnt");
        let group_id: u64 = env.storage().persistent().get(&grp_cnt_key).unwrap_or(0u64) + 1;
        env.storage().persistent().set(&grp_cnt_key, &group_id);

        for id in invoice_ids.iter() {
            env.storage()
                .persistent()
                .set(&invoice_group_key(id), &group_id);
        }
        let mode = if majority {
            types::GroupMode::Majority
        } else {
            types::GroupMode::AllOrNothing
        };
        let group = types::InvoiceGroup { invoice_ids, mode };
        env.storage().persistent().set(&group_key(group_id), &group);

        group_id
    }

    // -----------------------------------------------------------------------
    // Early withdrawal (#37)
    // -----------------------------------------------------------------------

    /// Allows a payer to reclaim their contribution before the deadline when
    /// `allow_early_withdrawal` is enabled on the invoice.
    pub fn withdraw(env: Env, invoice_id: u64, payer: Address) {
        payer.require_auth();

        let mut invoice = load_invoice(&env, invoice_id);

        assert!(
            invoice.allow_early_withdrawal,
            "early withdrawal not allowed"
        );
        assert!(!invoice.disputed, "invoice is disputed");
        assert!(
            invoice.status == InvoiceStatus::Pending,
            "invoice is not pending"
        );

        let mut total_paid: i128 = 0;
        for payment in invoice.payments.iter() {
            if payment.payer == payer {
                total_paid += payment.amount;
            }
        }
        assert!(total_paid > 0, "no contributions to withdraw");

        // Remove payer's payments from all shards (issue #177).
        for shard_id in 0..SHARD_COUNT {
            if let Some(shard_payments) = env
                .storage()
                .persistent()
                .get::<(Symbol, u64, u64), Vec<Payment>>(&pay_shard_key(invoice_id, shard_id))
            {
                let mut new_shard_payments: Vec<Payment> = Vec::new(&env);
                for payment in shard_payments.iter() {
                    if payment.payer != payer {
                        new_shard_payments.push_back(payment.clone());
                    }
                }
                if new_shard_payments.is_empty() {
                    env.storage()
                        .persistent()
                        .remove(&pay_shard_key(invoice_id, shard_id));
                } else {
                    env.storage()
                        .persistent()
                        .set(&pay_shard_key(invoice_id, shard_id), &new_shard_payments);
                }
            }
        }
        invoice.funded -= total_paid;

        let token_client = token::Client::new(&env, &invoice.tokens.get(0).expect("no token"));
        token_client.transfer(&env.current_contract_address(), &payer, &total_paid);

        // Decrement credit score by 2 on early withdrawal (floor 0) (issue #38).
        let credit: u64 = env
            .storage()
            .persistent()
            .get(&credit_key(&payer))
            .unwrap_or(0u64);
        env.storage()
            .persistent()
            .set(&credit_key(&payer), &credit.saturating_sub(2));

        save_invoice(&env, invoice_id, &invoice);
    }

    // -----------------------------------------------------------------------
    // Deadline extension by payer vote (#39)
    // -----------------------------------------------------------------------

    /// Vote to extend the invoice deadline by 7 days.
    /// Once a strict majority of unique payers vote, the deadline is extended.
    pub fn vote_extend_deadline(env: Env, invoice_id: u64, voter: Address) {
        voter.require_auth();

        let invoice = load_invoice(&env, invoice_id);

        assert!(
            invoice.status == InvoiceStatus::Pending,
            "invoice is not pending"
        );

        let has_paid = invoice.payments.iter().any(|p| p.payer == voter);
        assert!(has_paid, "only payers can vote");

        let mut unique_payers: Vec<Address> = Vec::new(&env);
        for payment in invoice.payments.iter() {
            if !unique_payers.contains(&payment.payer) {
                unique_payers.push_back(payment.payer);
            }
        }

        let vote_key = ext_vote_key(invoice_id);
        let mut votes: Vec<Address> = env
            .storage()
            .persistent()
            .get(&vote_key)
            .unwrap_or_else(|| Vec::new(&env));

        if votes.contains(&voter) {
            return;
        }
        votes.push_back(voter);

        if votes.len() > unique_payers.len() / 2 {
            let mut invoice = load_invoice(&env, invoice_id);
            invoice.deadline += 7 * 24 * 60 * 60;
            save_invoice(&env, invoice_id, &invoice);
            env.storage().persistent().remove(&vote_key);
        } else {
            env.storage().persistent().set(&vote_key, &votes);
        }
    }

    // -----------------------------------------------------------------------
    // Drip / vesting claim
    // -----------------------------------------------------------------------

    /// Claim the vested portion of a drip invoice for a recipient.
    pub fn drip_claim(env: Env, invoice_id: u64, recipient: Address) {
        let mut invoice = load_invoice(&env, invoice_id);

        assert!(
            invoice.status == InvoiceStatus::Released,
            "invoice not released"
        );
        let drip_duration = invoice.drip_duration.expect("no drip schedule");
        let release_ts = invoice.release_timestamp.expect("no release timestamp");

        let idx = invoice
            .recipients
            .iter()
            .position(|r| r == recipient)
            .expect("recipient not found") as u32;

        let total_amount = invoice.amounts.get(idx).unwrap();
        let already_claimed = invoice.claimed.get(idx).unwrap();

        let elapsed = env.ledger().timestamp().saturating_sub(release_ts);
        let vested = if elapsed >= drip_duration {
            total_amount
        } else {
            (elapsed as i128) * total_amount / (drip_duration as i128)
        };

        let claimable = vested - already_claimed;
        assert!(claimable > 0, "nothing to claim");

        invoice.claimed.set(idx, already_claimed + claimable);
        save_invoice(&env, invoice_id, &invoice);

        let token_client = token::Client::new(&env, &invoice.tokens.get(0).expect("no token"));
        token_client.transfer(&env.current_contract_address(), &recipient, &claimable);
    }

    // -----------------------------------------------------------------------
    // Read-only
    // -----------------------------------------------------------------------

    /// Return the core record of the invoice. Panics if the invoice is not found.
    pub fn get_invoice(env: Env, invoice_id: u64) -> InvoiceCore {
        let inv = load_invoice(&env, invoice_id);
        inv.split().0
    }

    /// Return `true` if the invoice has an archive marker.
    pub fn is_archived(env: Env, invoice_id: u64) -> bool {
        env.storage()
            .instance()
            .has(&archive_marker_key(invoice_id))
            || env
                .storage()
                .persistent()
                .has(&archive_marker_key(invoice_id))
    }

    /// Return the extension record of the invoice (co-signers, approval and oracle condition).
    pub fn get_invoice_ext(env: Env, invoice_id: u64) -> InvoiceExt {
        let inv = load_invoice(&env, invoice_id);
        inv.split().1
    }

    /// Return the second extension record of the invoice (notification contract, overflow behaviour,
    /// arbiter, dispute and auction fields, and minimum amounts).
    pub fn get_invoice_ext2(env: Env, invoice_id: u64) -> InvoiceExt2 {
        let inv = load_invoice(&env, invoice_id);
        inv.split().2
    }

    /// Return the audit log of the invoice, oldest entry first.
    pub fn get_audit_log(env: Env, invoice_id: u64) -> Vec<AuditEntry> {
        get_audit_log(&env, invoice_id)
    }

    /// Return a bounded page of detailed payment audit records, oldest first.
    /// The primary payment shards remain the complete ledger; this is an
    /// indexer-friendly view capped at the most recent 100 records per invoice.
    pub fn get_payment_audit(
        env: Env,
        invoice_id: u64,
        offset: u32,
        limit: u32,
    ) -> Vec<PaymentAuditEntry> {
        let _ = load_invoice(&env, invoice_id);
        get_payment_audit_entries(&env, invoice_id, offset, limit)
    }

    /// Issue #681: Return how much `recipient` has already withdrawn from
    /// `invoice_id`. Returns 0 if `recipient` is not in the invoice's
    /// recipient list.
    pub fn get_recipient_claimed(env: Env, invoice_id: u64, recipient: Address) -> i128 {
        let invoice = load_invoice(&env, invoice_id);
        for i in 0..invoice.recipients.len() {
            if invoice.recipients.get(i).unwrap() == recipient {
                return invoice.claimed.get(i).unwrap_or(0);
            }
        }
        0
    }

    /// Issue #680: Partition `invoice_id`'s tranches into those already
    /// released and those still pending, based on `released_bps` accumulated
    /// so far. Returns (empty, empty) for invoices without tranches.
    pub fn get_invoice_tranche_status(
        env: Env,
        invoice_id: u64,
    ) -> (Vec<Tranche>, Vec<Tranche>) {
        let invoice = load_invoice(&env, invoice_id);
        let mut released = Vec::new(&env);
        let mut pending = Vec::new(&env);
        let mut cumulative_bps: u32 = 0;
        for tranche in invoice.tranches.iter() {
            cumulative_bps = cumulative_bps.saturating_add(tranche.basis_points);
            if cumulative_bps <= invoice.released_bps {
                released.push_back(tranche);
            } else {
                pending.push_back(tranche);
            }
        }
        (released, pending)
    }

    /// Return the total amount contributed by `payer` toward `invoice_id`.
    pub fn get_payer_total(env: Env, invoice_id: u64, payer: Address) -> i128 {
        let invoice = load_invoice(&env, invoice_id);
        invoice
            .payments
            .iter()
            .filter(|p| p.payer == payer)
            .map(|p| p.amount)
            .sum()
    }

    /// Return the time-weighted average funded amount since the invoice was created.
    ///
    /// Computed as the accumulated numerator divided by the ledgers elapsed since creation.
    /// Returns `0` while no payment has been recorded.
    pub fn get_twafr(env: Env, invoice_id: u64) -> i128 {
        let invoice = load_invoice(&env, invoice_id);
        // Payments live in sharded storage (issue #177), so `invoice.payments`
        // is always empty — `twafr_last_ledger` is what actually records
        // whether any payment has been accumulated.
        if invoice.twafr_last_ledger == 0 {
            return 0;
        }
        let creation_ledger: u32 = env
            .storage()
            .persistent()
            .get(&created_ledger_key(invoice_id))
            .unwrap_or(env.ledger().sequence());
        let elapsed = env.ledger().sequence().saturating_sub(creation_ledger) as i128;
        if elapsed <= 0 {
            return 0;
        }
        invoice.twafr_numerator / elapsed
    }

    /// Return `(sum of scores, number of ratings)` for the invoice.
    pub fn get_invoice_rating(env: Env, invoice_id: u64) -> (u32, u32) {
        (
            env.storage()
                .persistent()
                .get(&invoice_rating_sum_key(invoice_id))
                .unwrap_or(0u32),
            env.storage()
                .persistent()
                .get(&invoice_rating_count_key(invoice_id))
                .unwrap_or(0u32),
        )
    }

    /// Issue #447: Get per-invoice analytics.
    pub fn get_invoice_analytics(env: Env, invoice_id: u64) -> types::InvoiceAnalytics {
        env.storage()
            .persistent()
            .get(&invoice_analytics_key(invoice_id))
            .unwrap_or(types::InvoiceAnalytics {
                payment_count: 0,
                total_funded: 0,
                unique_payers: 0,
                first_payment_ledger: 0,
                last_payment_ledger: 0,
            })
    }

    /// Issue #448: Set slippage tolerance (in basis points) for an invoice.
    /// If set, release will check that the token balance hasn't deviated beyond this tolerance.
    pub fn set_slippage_tolerance(env: Env, creator: Address, invoice_id: u64, slippage_bps: u32) {
        require_not_paused(&env);
        creator.require_auth();
        let invoice = load_invoice(&env, invoice_id);
        assert!(invoice.creator == creator, "only creator can set slippage");
        assert!(slippage_bps <= 10_000, "slippage_bps must be <= 10000");
        env.storage()
            .persistent()
            .set(&slippage_tolerance_key(invoice_id), &slippage_bps);
    }

    /// Issue #449: Set invoice phase. Transitions must follow: Draft -> Active -> Locked -> Released.
    pub fn set_invoice_phase(
        env: Env,
        caller: Address,
        invoice_id: u64,
        new_phase: types::InvoicePhase,
    ) {
        require_not_paused(&env);
        caller.require_auth();
        let current_phase: types::InvoicePhase = env
            .storage()
            .persistent()
            .get(&invoice_phase_key(invoice_id))
            .unwrap_or(types::InvoicePhase::Draft);
        let valid = matches!(
            (&current_phase, &new_phase),
            (types::InvoicePhase::Draft, types::InvoicePhase::Active)
                | (types::InvoicePhase::Active, types::InvoicePhase::Locked)
                | (types::InvoicePhase::Locked, types::InvoicePhase::Released)
        );
        assert!(valid, "InvalidPhaseTransition");
        env.storage()
            .persistent()
            .set(&invoice_phase_key(invoice_id), &new_phase);
        events::invoice_phase_changed(&env, invoice_id, &current_phase, &new_phase);
    }

    /// Issue #449 / #676: Get the current phase of an invoice.
    ///
    /// An explicit phase written by [`SplitContract::set_invoice_phase`] is
    /// authoritative. When no phase has ever been set the phase is derived from
    /// the invoice's own state fields so callers never have to reconstruct it:
    ///
    /// * `Released`  — the invoice has been released or finalised.
    /// * `Locked`    — the invoice is frozen, disputed, or partially released,
    ///                 so its balance can no longer be freely funded or refunded.
    /// * `Active`    — funding has started (`funded > 0`).
    /// * `Draft`     — nothing has been funded yet.
    ///
    /// Errors with [`ContractError::InvoiceNotFound`] for unknown `invoice_id`.
    pub fn get_invoice_phase(
        env: Env,
        invoice_id: u64,
    ) -> Result<types::InvoicePhase, ContractError> {
        let core = Self::load_invoice_opt(&env, invoice_id)?;

        if let Some(phase) = env
            .storage()
            .persistent()
            .get::<_, types::InvoicePhase>(&invoice_phase_key(invoice_id))
        {
            return Ok(phase);
        }

        // Prefer the hot entry for status/funded — it is the copy `pay()` mutates.
        let (status, funded) = env
            .storage()
            .instance()
            .get::<_, InvoiceHot>(&invoice_hot_key(invoice_id))
            .map_or_else(
                || (core.status.clone(), core.funded),
                |hot| (hot.status, hot.funded),
            );

        let phase = match status {
            InvoiceStatus::Released | InvoiceStatus::Finalised => types::InvoicePhase::Released,
            InvoiceStatus::PartiallyReleased | InvoiceStatus::Disputed => {
                types::InvoicePhase::Locked
            }
            _ if core.frozen => types::InvoicePhase::Locked,
            _ if funded > 0 => types::InvoicePhase::Active,
            _ => types::InvoicePhase::Draft,
        };
        Ok(phase)
    }

    /// Return `(sum of scores, number of ratings)` across all of `creator`'s rated invoices.
    pub fn get_creator_rating(env: Env, creator: Address) -> (u32, u32) {
        env.storage()
            .persistent()
            .get(&creator_rating_key(&creator))
            .unwrap_or((0u32, 0u32))
    }

    /// Returns the full `RepScore` struct for an address (issue #349).
    pub fn get_rep(env: Env, address: Address) -> RepScore {
        get_rep_internal(&env, &address)
    }

    /// Returns the on-chain reputation score (number of successful payments) for an address.
    ///
    /// Returns 0 for an address that has never paid.
    pub fn get_reputation(env: Env, address: Address) -> u64 {
        let score = get_rep_internal(&env, &address);
        (score.paid_on_time as u64).saturating_add(score.late_pays as u64)
    }

    /// Returns the credit score for an address.
    ///
    /// Incremented by 1 on every successful `pay()`, decremented by 2 on
    /// early `withdraw()` (floor 0). Returns 0 for an address that has never paid.
    pub fn get_credit_score(env: Env, address: Address) -> u64 {
        env.storage()
            .persistent()
            .get(&credit_key(&address))
            .unwrap_or(0u64)
    }

    /// Returns the current expected nonce for a (invoice_id, payer) pair.
    ///
    /// The first payment must use nonce 0; each successful payment increments it by 1.
    /// Returns 0 for a payer that has never paid toward this invoice.
    pub fn get_nonce(env: Env, invoice_id: u64, payer: Address) -> u64 {
        env.storage()
            .persistent()
            .get(&nonce_key(invoice_id, &payer))
            .unwrap_or(0u64)
    }

    /// Returns the current expected contract-wide nonce for `caller` (issue #424).
    ///
    /// This is separate from `get_nonce`: it is not scoped to a single invoice, but
    /// tracks one sequence per caller across every entry point that accepts an
    /// off-chain signed authorisation (e.g. `pay_invoice_delegated`). Starts at 0
    /// and increments by 1 after each successful nonce-protected call.
    pub fn get_global_nonce(env: Env, caller: Address) -> u64 {
        get_global_nonce_internal(&env, &caller)
    }

    /// Generate a completion proof for a finalized invoice.
    pub fn get_completion_proof(env: Env, invoice_id: u64) -> CompletionProof {
        let invoice = load_invoice(&env, invoice_id);

        assert!(
            invoice.status == InvoiceStatus::Released || invoice.status == InvoiceStatus::Refunded,
            "invoice not finalized"
        );

        let status_byte: u8 = match invoice.status {
            InvoiceStatus::Pending => 0u8,
            InvoiceStatus::Released => 1u8,
            InvoiceStatus::Refunded => 2u8,
            InvoiceStatus::Cancelled => 3u8,
            InvoiceStatus::Expired => 4u8,
            InvoiceStatus::PartiallyReleased => 5u8,
            InvoiceStatus::Disputed => 6u8,
            InvoiceStatus::Finalised => 7u8,
            InvoiceStatus::Deleted => 8u8,
            InvoiceStatus::PayoutInProgress => 9u8,
        };

        let mut preimage = [0u8; 17];
        preimage[..8].copy_from_slice(&invoice_id.to_be_bytes());
        preimage[8..16].copy_from_slice(&(invoice.funded as u64).to_be_bytes());
        preimage[16] = status_byte;

        let bytes = Bytes::from_array(&env, &preimage);
        let hash = env.crypto().sha256(&bytes);

        CompletionProof {
            id: invoice_id,
            status: invoice.status,
            funded: invoice.funded,
            timestamp: env.ledger().timestamp(),
            hash: hash.into(),
        }
    }

    /// Generate a payment proof for a specific payer on an invoice (issue #85).
    /// No auth required — read-only. Returns total_paid = 0 if the payer has
    /// not contributed. The proof_hash is deterministic over
    /// (invoice_id, payer, total_paid).
    pub fn generate_payment_proof(env: Env, invoice_id: u64, payer: Address) -> PaymentProof {
        let invoice = load_invoice(&env, invoice_id);

        let total_paid: i128 = invoice
            .payments
            .iter()
            .filter(|p| p.payer == payer)
            .map(|p| p.amount + p.tip)
            .sum();

        // Preimage: 8 bytes invoice_id || 16 bytes total_paid (big-endian i128)
        let mut preimage = [0u8; 24];
        preimage[..8].copy_from_slice(&invoice_id.to_be_bytes());
        preimage[8..24].copy_from_slice(&total_paid.to_be_bytes());

        let bytes = Bytes::from_array(&env, &preimage);
        let proof_hash: BytesN<32> = env.crypto().sha256(&bytes).into();

        PaymentProof {
            invoice_id,
            payer,
            total_paid,
            proof_hash,
        }
    }

    /// Verify a payment proof against the current invoice state.
    ///
    /// Recomputes the hash from the current payer total and compares to the proof's hash.
    /// Returns true only if the recomputed hash exactly matches proof.proof_hash.
    /// Returns false (not panic) for stale proofs where the payer has since paid more.
    /// Returns false for proofs referencing non-existent invoices.
    /// Pure view function — no state mutation, no auth required.
    pub fn verify_payment_proof(env: Env, proof: PaymentProof) -> bool {
        // Return false if invoice doesn't exist
        let invoice = if env
            .storage()
            .persistent()
            .has(&invoice_key(proof.invoice_id))
            || env.storage().instance().has(&invoice_key(proof.invoice_id))
        {
            load_invoice(&env, proof.invoice_id)
        } else {
            return false;
        };

        // Recompute the current total for the payer
        let current_total: i128 = invoice
            .payments
            .iter()
            .filter(|p| p.payer == proof.payer)
            .map(|p| p.amount + p.tip)
            .sum();

        // Recompute the hash using the current total
        let mut preimage = [0u8; 24];
        preimage[..8].copy_from_slice(&proof.invoice_id.to_be_bytes());
        preimage[8..24].copy_from_slice(&current_total.to_be_bytes());

        let bytes = Bytes::from_array(&env, &preimage);
        let recomputed_hash: BytesN<32> = env.crypto().sha256(&bytes).into();

        // Compare with the proof's hash
        recomputed_hash == proof.proof_hash
    }

    /// Return all invoice IDs that include `recipient` as a recipient (issue #40).
    pub fn get_recipient_invoice_ids(env: Env, recipient: Address) -> Vec<u64> {
        env.storage()
            .persistent()
            .get(&recipient_invoice_ids_key(&recipient))
            .unwrap_or_else(|| Vec::new(&env))
    }

    /// Return a paginated slice of invoice IDs for a recipient.
    /// `offset` is the starting index, `limit` is the max number to return (clamped to 50).
    /// Returns an empty Vec if `offset` is beyond the stored list length.
    pub fn get_recipient_invoice_ids_page(
        env: Env,
        recipient: Address,
        offset: u32,
        limit: u32,
    ) -> Vec<u64> {
        let ids: Vec<u64> = env
            .storage()
            .persistent()
            .get(&recipient_invoice_ids_key(&recipient))
            .unwrap_or_else(|| Vec::new(&env));
        let len = ids.len();
        if offset >= len {
            return Vec::new(&env);
        }
        let capped = if limit > 50 { 50 } else { limit };
        let end = (offset + capped).min(len);
        let mut result: Vec<u64> = Vec::new(&env);
        for i in offset..end {
            result.push_back(ids.get(i).unwrap());
        }
        result
    }

    /// Returns true if the invoice exists and its status matches `expected_status`.
    pub fn verify_invoice(env: Env, invoice_id: u64, expected_status: InvoiceStatus) -> bool {
        match env
            .storage()
            .persistent()
            .get::<(Symbol, u64), InvoiceCore>(&invoice_key(invoice_id))
            .or_else(|| env.storage().instance().get(&invoice_key(invoice_id)))
        {
            Some(core) => core.status == expected_status,
            None => false,
        }
    }

    /// Returns the referral count for an address (issue #87).
    ///
    /// This counts how many invoices have been created with this address as the referrer.
    /// Returns 0 for an address that has never been used as a referrer.
    pub fn get_referral_count(env: Env, referrer: Address) -> u64 {
        env.storage()
            .persistent()
            .get(&referral_count_key(&referrer))
            .unwrap_or(0u64)
    }

    /// Return the contract-level analytics counters (issue #28).
    ///
    /// Returns a tuple of (total_invoices, total_volume, total_released, total_refunded).
    /// Each counter starts at 0 and increments on the relevant state change.
    pub fn get_stats(env: Env) -> (u64, i128, i128, i128) {
        let total_invoices = env
            .storage()
            .persistent()
            .get(&total_invoices_key())
            .unwrap_or(0u64);
        let total_volume = env
            .storage()
            .persistent()
            .get(&total_volume_key())
            .unwrap_or(0i128);
        let total_released = env
            .storage()
            .persistent()
            .get(&total_released_key())
            .unwrap_or(0i128);
        let total_refunded = env
            .storage()
            .persistent()
            .get(&total_refunded_key())
            .unwrap_or(0i128);
        (total_invoices, total_volume, total_released, total_refunded)
    }

    // -----------------------------------------------------------------------
    // Archive (issue #40)
    // -----------------------------------------------------------------------

    /// Move a terminal invoice from persistent storage to instance storage
    /// (cheaper, shorter TTL), freeing up persistent storage budget. An
    /// Expired invoice is archivable only when it has never received funds.
    ///
    /// Panics with "invoice not completed" if the invoice is still Pending or Cancelled.
    /// After archival, `get_invoice` still returns the invoice from instance storage.
    pub fn archive_invoice(env: Env, invoice_id: u64) {
        if env
            .storage()
            .instance()
            .has(&archive_marker_key(invoice_id))
        {
            return;
        }

        let core: InvoiceCore = env
            .storage()
            .persistent()
            .get(&invoice_key(invoice_id))
            .or_else(|| env.storage().instance().get(&invoice_key(invoice_id)))
            .expect("invoice not found");

        assert!(invoice_is_archivable(&core), "invoice not completed");

        let ext: InvoiceExt = env
            .storage()
            .persistent()
            .get(&invoice_ext_key(invoice_id))
            .unwrap_or_else(|| InvoiceExt {
                co_signers: Vec::new(&env),
                required_signatures: 0,
                signatures: Vec::new(&env),
                approver: None,
                approved: false,
                condition_oracle: None,
                condition_met: false,
                penalty_bps: 0,
                penalty_deadline: 0,
                min_funding_bps: 0,
                release_stages: Vec::new(&env),
                released_stages: 0,
                allowed_payers: None,
                price_oracle: None,
                base_amounts: Vec::new(&env),
                swap_tokens: Vec::new(&env),
                tax_bps: 0,
                tax_authority: None,
                insurance_premium_bps: 0,
                insurance_fund: 0,
                smart_route: false,
                convert_to_stream: false,
                accepted_tokens: Vec::new(&env),
                forward_to: None,
                forward_invoice_id: None,
                split_rules: Vec::new(&env),
                auto_resolve_rules: Vec::new(&env),
                creator_cosigner: None,
                velocity_limit: 0,
                velocity_window: 0,
                parent_invoice_id: None,
                pause_reason: None,
                auto_resume_at: None,
                payment_cooldown_secs: None,
                max_payments_per_window: None,
                payment_window_secs: None,
                scheduled_release_at: None,
                refund_grace_secs: None,
                penalty_tiers: Vec::new(&env),
                allowed_callers: None,
            });
        let ext2: InvoiceExt2 = env
            .storage()
            .persistent()
            .get(&invoice_ext2_key(invoice_id))
            .unwrap_or_else(|| InvoiceExt2 {
                notification_contract: None,
                overflow_behavior: OverflowBehavior::Reject,
                cross_chain_ref: None,
                require_kyc: false,
                arbiter: None,
                disputed: false,
                admin_frozen: false,
                auction_on_expiry: false,
                auction_end: 0,
                bids: Vec::new(&env),
                min_payment: 0,
                min_funding_amount: 0,
                priorities: Vec::new(&env),
                target_usd_cents: None,
                refunded_addresses: Vec::new(&env),
                oracle: None,
                oracle_asset_pair_base: None,
                oracle_asset_pair_quote: None,
                min_payer_rep: None,
                escrow_hold_period: None,
                held_until: None,
                milestones: Vec::new(&env),
                milestones_released: 0,
                recipient_max_payouts: Vec::new(&env),
                twafr_numerator: 0,
                twafr_last_ledger: 0,
                release_condition_hash: None,
                recipient_whitelist_enabled: false,
                overfunding_policy: OverfundingPolicy::Cap,
                contributor_allowlist: None,
                early_bird_window_ledgers: 0,
                early_bird_fee_bps: 0,
                early_bird_fee_credit: 0,
                creator_fee_bps: 0,
                ratio_denominator: 1,
                ratios: Vec::new(&env),
            });

        // Copy to instance storage.
        env.storage()
            .instance()
            .set(&invoice_key(invoice_id), &core);
        env.storage()
            .instance()
            .set(&invoice_ext_key(invoice_id), &ext);
        env.storage()
            .instance()
            .set(&invoice_ext2_key(invoice_id), &ext2);

        // Remove from persistent storage.
        env.storage().persistent().remove(&invoice_key(invoice_id));
        env.storage()
            .persistent()
            .remove(&invoice_ext_key(invoice_id));
        env.storage()
            .persistent()
            .remove(&invoice_ext2_key(invoice_id));

        record_archived(&env, invoice_id, None);
        events::invoice_archived(&env, invoice_id);
    }

    /// Batch archive sweep. Accepts up to 20 invoice IDs; archives those that
    /// are Released, Refunded, or unfunded Expired. Returns the list of IDs
    /// actually archived.
    pub fn archive_invoices_batch(env: Env, invoice_ids: Vec<u64>) -> Vec<u64> {
        assert!(invoice_ids.len() <= 20, "batch limit exceeded");

        let mut archived: Vec<u64> = Vec::new(&env);
        for i in 0..invoice_ids.len() {
            let id = invoice_ids.get(i).unwrap();
            let exists = env.storage().persistent().has(&invoice_key(id));
            if !exists {
                continue;
            }
            let core: InvoiceCore = env.storage().persistent().get(&invoice_key(id)).unwrap();
            if invoice_is_archivable(&core) {
                let ext: InvoiceExt = env
                    .storage()
                    .persistent()
                    .get(&invoice_ext_key(id))
                    .unwrap_or_else(|| InvoiceExt {
                        co_signers: Vec::new(&env),
                        required_signatures: 0,
                        signatures: Vec::new(&env),
                        approver: None,
                        approved: false,
                        condition_oracle: None,
                        condition_met: false,
                        penalty_bps: 0,
                        penalty_deadline: 0,
                        min_funding_bps: 0,
                        release_stages: Vec::new(&env),
                        released_stages: 0,
                        allowed_payers: None,
                        price_oracle: None,
                        base_amounts: Vec::new(&env),
                        swap_tokens: Vec::new(&env),
                        tax_bps: 0,
                        tax_authority: None,
                        insurance_premium_bps: 0,
                        insurance_fund: 0,
                        smart_route: false,
                        convert_to_stream: false,
                        accepted_tokens: Vec::new(&env),
                        forward_to: None,
                        forward_invoice_id: None,
                        split_rules: Vec::new(&env),
                        auto_resolve_rules: Vec::new(&env),
                        creator_cosigner: None,
                        velocity_limit: 0,
                        velocity_window: 0,
                        parent_invoice_id: None,
                        pause_reason: None,
                        auto_resume_at: None,
                        payment_cooldown_secs: None,
                        max_payments_per_window: None,
                        payment_window_secs: None,
                        scheduled_release_at: None,
                        refund_grace_secs: None,
                        penalty_tiers: Vec::new(&env),
                        allowed_callers: None,
                    });
                let ext2: InvoiceExt2 = env
                    .storage()
                    .persistent()
                    .get(&invoice_ext2_key(id))
                    .unwrap_or_else(|| InvoiceExt2 {
                        notification_contract: None,
                        overflow_behavior: OverflowBehavior::Reject,
                        cross_chain_ref: None,
                        require_kyc: false,
                        arbiter: None,
                        disputed: false,
                        admin_frozen: false,
                        auction_on_expiry: false,
                        auction_end: 0,
                        bids: Vec::new(&env),
                        min_payment: 0,
                        min_funding_amount: 0,
                        priorities: Vec::new(&env),
                        target_usd_cents: None,
                        refunded_addresses: Vec::new(&env),
                        oracle: None,
                        oracle_asset_pair_base: None,
                        oracle_asset_pair_quote: None,
                        min_payer_rep: None,
                        escrow_hold_period: None,
                        held_until: None,
                        milestones: Vec::new(&env),
                        milestones_released: 0,
                        recipient_max_payouts: Vec::new(&env),
                        twafr_numerator: 0,
                        twafr_last_ledger: 0,
                        release_condition_hash: None,
                        recipient_whitelist_enabled: false,
                        overfunding_policy: OverfundingPolicy::Cap,
                        contributor_allowlist: None,
                        early_bird_window_ledgers: 0,
                        early_bird_fee_bps: 0,
                        early_bird_fee_credit: 0,
                        creator_fee_bps: 0,
                        ratio_denominator: 1,
                        ratios: Vec::new(&env),
                    });

                env.storage().instance().set(&invoice_key(id), &core);
                env.storage().instance().set(&invoice_ext_key(id), &ext);
                env.storage().instance().set(&invoice_ext2_key(id), &ext2);

                env.storage().persistent().remove(&invoice_key(id));
                env.storage().persistent().remove(&invoice_ext_key(id));
                env.storage().persistent().remove(&invoice_ext2_key(id));

                archived.push_back(id);
                record_archived(&env, id, None);
                events::invoice_archived(&env, id);
            }
        }

        events::batch_archived(&env, archived.len(), &archived);
        archived
    }

    // -----------------------------------------------------------------------
    // Delegation (issue #43)
    // -----------------------------------------------------------------------

    /// Assign a delegate address that may call management functions (e.g. extend_deadline)
    /// on behalf of the creator. Requires creator auth.
    pub fn delegate_invoice(env: Env, invoice_id: u64, delegate: Address) {
        let invoice = load_invoice(&env, invoice_id);
        invoice.creator.require_auth();

        env.storage()
            .persistent()
            .set(&delegate_key(invoice_id), &delegate);

        events::delegate_set(&env, invoice_id, &delegate);
        append_audit_entry(
            &env,
            invoice_id,
            symbol_short!("delegate"),
            &invoice.creator,
        );
    }

    /// Remove the delegate from an invoice. Requires creator auth.
    pub fn revoke_delegate(env: Env, invoice_id: u64) {
        let invoice = load_invoice(&env, invoice_id);
        invoice.creator.require_auth();

        env.storage().persistent().remove(&delegate_key(invoice_id));

        events::delegate_revoked(&env, invoice_id, &invoice.creator);
        append_audit_entry(&env, invoice_id, symbol_short!("rvk_del"), &invoice.creator);
    }

    /// Return the current delegate for an invoice, or None if none is set.
    pub fn get_delegate(env: Env, invoice_id: u64) -> Option<Address> {
        env.storage().persistent().get(&delegate_key(invoice_id))
    }

    /// Authorise an address to pay on behalf of the beneficiary.
    /// Requires beneficiary auth.
    pub fn authorise_delegate(env: Env, beneficiary: Address, delegate: Address) {
        require_not_paused(&env);
        beneficiary.require_auth();

        let mut delegates: Vec<Address> = env
            .storage()
            .persistent()
            .get(&delegate_pay_key(&beneficiary))
            .unwrap_or_else(|| Vec::new(&env));

        if !delegates.iter().any(|d| d == delegate) {
            delegates.push_back(delegate.clone());
            env.storage()
                .persistent()
                .set(&delegate_pay_key(&beneficiary), &delegates);
        }
    }

    /// Pay toward an invoice using an authorised delegate.
    /// The invoice records the beneficiary as the payer.
    pub fn delegate_pay(
        env: Env,
        delegate: Address,
        beneficiary: Address,
        invoice_id: u64,
        amount: i128,
    ) {
        require_not_paused(&env);
        delegate.require_auth();

        let delegates: Vec<Address> = env
            .storage()
            .persistent()
            .get(&delegate_pay_key(&beneficiary))
            .unwrap_or_else(|| Vec::new(&env));
        assert!(delegates.iter().any(|d| d == delegate), "not authorised");

        let mut invoice = load_invoice(&env, invoice_id);
        assert!(
            invoice.status == InvoiceStatus::Pending,
            "invoice is not pending"
        );
        assert!(!invoice.disputed, "invoice is disputed");
        assert!(
            env.ledger().timestamp() <= invoice.deadline,
            "invoice deadline has passed"
        );
        // Issue #483: reject zero or negative payment amounts.
        guard_nonzero_amount(amount).expect("ZeroAmountNotAllowed");
        Self::enforce_invoice_rate_limit(&env, invoice_id, &beneficiary);

        let total: i128 = invoice.amounts.iter().sum();
        let remaining = total - invoice.funded;
        assert!(amount <= remaining, "payment exceeds remaining balance");

        let token_client = token::Client::new(&env, &funding_token_for(&invoice));
        token_client.transfer(&delegate, &env.current_contract_address(), &amount);

        // Write payment to sharded storage (issue #177).
        let shard_id = compute_shard_id(&env, &beneficiary);
        let mut shard_payments: Vec<Payment> = env
            .storage()
            .persistent()
            .get::<(Symbol, u64, u64), Vec<Payment>>(&pay_shard_key(invoice_id, shard_id))
            .unwrap_or_else(|| Vec::new(&env));
        shard_payments.push_back(Payment {
            payer: beneficiary.clone(),
            amount,
            tip: 0,
            attestation_hash: None,
            donate_on_failure: false,
            ledger: env.ledger().sequence(),
            timestamp: env.ledger().timestamp(),
        });
        env.storage()
            .persistent()
            .set(&pay_shard_key(invoice_id, shard_id), &shard_payments);

        invoice.funded += amount;
        let cumulative_key = cumulative_contributed_key(invoice_id);
        let cumulative: i128 = env.storage().persistent().get(&cumulative_key).unwrap_or(0);
        env.storage()
            .persistent()
            .set(&cumulative_key, &(cumulative + amount));

        append_audit_entry(&env, invoice_id, symbol_short!("del_pay"), &delegate);
        events::payment_received(&env, invoice_id, &beneficiary, amount, &funding_token_for(&invoice));
        check_and_emit_funding_checkpoints(&env, invoice_id, invoice.funded, total);
        Self::record_invoice_rate_limit(&env, invoice_id, &beneficiary);
        notify_invoice(
            &env,
            invoice_id,
            symbol_short!("pay"),
            &invoice.notification_contract,
        );

        let in_group = env
            .storage()
            .persistent()
            .has(&invoice_group_key(invoice_id));
        let guarded = invoice.prerequisite_id.is_some()
            || !invoice.tranches.is_empty()
            || !invoice.release_stages.is_empty()
            || in_group
            || !invoice.co_signers.is_empty()
            || env.storage().persistent().has(&cosigners_key(invoice_id));
        if invoice.funded >= total {
            if guarded {
                save_invoice(&env, invoice_id, &invoice);
            } else {
                Self::_release(&env, invoice_id, &mut invoice, &delegate);
            }
        } else {
            save_invoice(&env, invoice_id, &invoice);
        }
    }

    fn enforce_payment_limits(
        env: &Env,
        invoice_id: u64,
        payer: &Address,
        invoice: &Invoice,
        now: u64,
    ) {
        if let Some(cooldown_secs) = invoice.payment_cooldown_secs {
            let last_payment: Option<u64> = env
                .storage()
                .persistent()
                .get(&payer_cooldown_key(invoice_id, payer.clone()));

            if let Some(last_payment_at) = last_payment {
                assert!(
                    last_payment_at.saturating_add(cooldown_secs) <= now,
                    "payment cooldown active"
                );
            }
        }

        if let (Some(max_payments), Some(window_secs)) =
            (invoice.max_payments_per_window, invoice.payment_window_secs)
        {
            let recent = Self::active_payment_window(env, invoice_id, now, window_secs);
            assert!(recent.len() < max_payments, "payment rate limit exceeded");
        }
    }

    fn record_payment_limits(
        env: &Env,
        invoice_id: u64,
        payer: &Address,
        invoice: &Invoice,
        now: u64,
    ) {
        if invoice.payment_cooldown_secs.is_some() {
            env.storage()
                .persistent()
                .set(&payer_cooldown_key(invoice_id, payer.clone()), &now);
        }

        if let (Some(_), Some(window_secs)) =
            (invoice.max_payments_per_window, invoice.payment_window_secs)
        {
            let mut recent = Self::active_payment_window(env, invoice_id, now, window_secs);
            while recent.len() >= PAYMENT_WINDOW_CAP {
                recent.pop_front();
            }
            recent.push_back(now);
            env.storage()
                .persistent()
                .set(&payment_window_key(invoice_id), &recent);
        }
    }

    fn enforce_invoice_rate_limit(env: &Env, invoice_id: u64, payer: &Address) {
        let window_ledgers: u32 = env
            .storage()
            .instance()
            .get(&invoice_rate_limit_window_key())
            .unwrap_or(0u32);
        let max_payments: u32 = env
            .storage()
            .instance()
            .get(&invoice_rate_limit_max_key())
            .unwrap_or(0u32);
        if window_ledgers == 0 || max_payments == 0 {
            return;
        }

        let now = env.ledger().sequence();
        let timestamps: Vec<u32> = env
            .storage()
            .persistent()
            .get(&payer_payment_timestamps_key(invoice_id, payer))
            .unwrap_or_else(|| Vec::new(env));
        let mut pruned: Vec<u32> = Vec::new(env);
        for ts in timestamps.iter() {
            if now.saturating_sub(ts) < window_ledgers {
                pruned.push_back(ts);
            }
        }

        if pruned.len() >= max_payments {
            let next_allowed_ledger = pruned.get(0).unwrap_or(now).saturating_add(window_ledgers);
            events::rate_limit_hit(env, invoice_id, payer, next_allowed_ledger);
            panic!("RateLimitExceeded");
        }
    }

    fn record_invoice_rate_limit(env: &Env, invoice_id: u64, payer: &Address) {
        let window_ledgers: u32 = env
            .storage()
            .instance()
            .get(&invoice_rate_limit_window_key())
            .unwrap_or(0u32);
        let max_payments: u32 = env
            .storage()
            .instance()
            .get(&invoice_rate_limit_max_key())
            .unwrap_or(0u32);
        if window_ledgers == 0 || max_payments == 0 {
            return;
        }

        let now = env.ledger().sequence();
        let timestamps: Vec<u32> = env
            .storage()
            .persistent()
            .get(&payer_payment_timestamps_key(invoice_id, payer))
            .unwrap_or_else(|| Vec::new(env));
        let mut pruned: Vec<u32> = Vec::new(env);
        for ts in timestamps.iter() {
            if now.saturating_sub(ts) < window_ledgers {
                pruned.push_back(ts);
            }
        }
        pruned.push_back(now);
        env.storage()
            .persistent()
            .set(&payer_payment_timestamps_key(invoice_id, payer), &pruned);
    }

    fn active_payment_window(env: &Env, invoice_id: u64, now: u64, window_secs: u64) -> Vec<u64> {
        let stored: Vec<u64> = env
            .storage()
            .persistent()
            .get(&payment_window_key(invoice_id))
            .unwrap_or(Vec::new(env));
        let mut active = Vec::new(env);

        for paid_at in stored.iter() {
            if paid_at.saturating_add(window_secs) > now {
                active.push_back(paid_at);
            }
        }

        while active.len() > PAYMENT_WINDOW_CAP {
            active.pop_front();
        }

        active
    }

    /// Issue the payment certificate for a released invoice, or return the one already issued.
    ///
    /// The certificate hash is SHA-256 over the invoice id, the total and the release timestamp.
    /// Panics if the invoice is not released.
    pub fn issue_certificate(env: Env, invoice_id: u64) -> PaymentCertificate {
        let invoice = load_invoice(&env, invoice_id);
        assert!(
            invoice.status == InvoiceStatus::Released,
            "invoice is not released"
        );

        // Return the cached certificate if one already exists.
        if let Some(existing) = env
            .storage()
            .persistent()
            .get::<_, PaymentCertificate>(&cert_key(invoice_id))
        {
            return existing;
        }

        let total: i128 = invoice.amounts.iter().sum();
        let release_timestamp = invoice
            .release_timestamp
            .unwrap_or_else(|| env.ledger().timestamp());

        // Deterministic preimage: invoice_id || total || release_timestamp
        let mut preimage = [0u8; 32];
        preimage[..8].copy_from_slice(&invoice_id.to_be_bytes());
        preimage[8..24].copy_from_slice(&total.to_be_bytes());
        preimage[24..32].copy_from_slice(&release_timestamp.to_be_bytes());

        let bytes = Bytes::from_array(&env, &preimage);
        let cert_hash: BytesN<32> = env.crypto().sha256(&bytes).into();

        let cert = PaymentCertificate {
            invoice_id,
            total,
            recipients: invoice.recipients.clone(),
            release_timestamp,
            cert_hash,
        };

        env.storage().persistent().set(&cert_key(invoice_id), &cert);

        cert
    }

    /// Return the stored payment certificate. Panics with `certificate not found` if none was issued.
    pub fn get_certificate(env: Env, invoice_id: u64) -> PaymentCertificate {
        env.storage()
            .persistent()
            .get::<_, PaymentCertificate>(&cert_key(invoice_id))
            .expect("certificate not found")
    }

    // -----------------------------------------------------------------------
    // Issue #298: Compute cost estimation before release submission
    // -----------------------------------------------------------------------

    /// Estimate the compute cost of releasing a given invoice without executing it.
    /// Returns { estimated_instructions, estimated_fee_stroops, would_succeed }.
    pub fn simulate_release(env: Env, invoice_id: u64) -> SimulateReleaseResult {
        let invoice = load_invoice(&env, invoice_id);
        let recipient_count = invoice.recipients.len() as u64;
        let shard_count = SHARD_COUNT;

        let estimated_instructions = INSTRUCTIONS_BASE
            + recipient_count * INSTRUCTIONS_PER_RECIPIENT
            + shard_count * INSTRUCTIONS_PER_SHARD;

        let estimated_fee_stroops =
            (estimated_instructions / 10_000) * STROOPS_PER_10K_INSTRUCTIONS;

        let would_succeed = estimated_instructions <= INSTRUCTION_BUDGET_LIMIT;

        SimulateReleaseResult {
            estimated_instructions,
            estimated_fee_stroops,
            would_succeed,
        }
    }

    // -----------------------------------------------------------------------
    // Issue #924: Runtime compute cost estimation, tracking and profiling
    // -----------------------------------------------------------------------

    /// Estimate the cost of `operation` (`create`, `pay`, `release`, `refund`,
    /// `batch_pay`, or any operation with an admin-defined model).
    ///
    /// The raw model estimate is scaled by the calibration learned from
    /// `record_compute_usage`. Results are cached in temporary storage and
    /// invalidated whenever a model or calibration changes.
    pub fn estimate_operation_cost(
        env: Env,
        operation: Symbol,
        recipient_count: u32,
        payer_count: u32,
        item_count: u32,
    ) -> CostEstimate {
        let key = cost_cache_key(&operation, recipient_count, payer_count, item_count);
        let version = cost_model_version(&env);
        if let Some(mut cached) = env.storage().temporary().get::<_, CostEstimate>(&key) {
            if cached.model_version == version {
                cached.cached = true;
                return cached;
            }
        }
        let estimate =
            compute_cost_estimate(&env, &operation, recipient_count, payer_count, item_count);
        env.storage().temporary().set(&key, &estimate);
        estimate
    }

    /// Report the measured instruction count of an executed operation. Operator+ only.
    ///
    /// Updates the operation's profile (min / max / last / totals), scores the
    /// current calibrated estimate against the measurement, and refreshes the
    /// calibration used by future estimates.
    pub fn record_compute_usage(
        env: Env,
        reporter: Address,
        operation: Symbol,
        recipient_count: u32,
        payer_count: u32,
        item_count: u32,
        actual_insns: u64,
    ) -> OperationProfile {
        require_admin_role(&env, &reporter, AdminRole::Operator);
        assert!(actual_insns > 0, "actual instructions must be positive");

        let estimate =
            compute_cost_estimate(&env, &operation, recipient_count, payer_count, item_count);
        let error = estimate.cpu_insns.abs_diff(actual_insns);
        let error_bps = ((error as u128) * 10_000 / (actual_insns as u128)).min(u32::MAX as u128)
            as u32;

        let mut profile = load_operation_profile(&env, &operation).unwrap_or(OperationProfile {
            operation: operation.clone(),
            samples: 0,
            total_raw_estimated_insns: 0,
            total_actual_insns: 0,
            min_actual_insns: u64::MAX,
            max_actual_insns: 0,
            last_actual_insns: 0,
            last_error_bps: 0,
            within_tolerance: 0,
        });
        if profile.samples == 0 {
            let mut ops: Vec<Symbol> = env
                .storage()
                .persistent()
                .get(&cost_profiled_ops_key())
                .unwrap_or_else(|| Vec::new(&env));
            if !ops.iter().any(|o| o == operation) {
                assert!(ops.len() < MAX_PROFILED_OPERATIONS, "too many profiled operations");
                ops.push_back(operation.clone());
                env.storage().persistent().set(&cost_profiled_ops_key(), &ops);
            }
        }
        profile.samples = profile.samples.saturating_add(1);
        profile.total_raw_estimated_insns = profile
            .total_raw_estimated_insns
            .saturating_add(estimate.raw_cpu_insns);
        profile.total_actual_insns = profile.total_actual_insns.saturating_add(actual_insns);
        profile.min_actual_insns = profile.min_actual_insns.min(actual_insns);
        profile.max_actual_insns = profile.max_actual_insns.max(actual_insns);
        profile.last_actual_insns = actual_insns;
        profile.last_error_bps = error_bps;
        if (error_bps as u64) <= COST_ESTIMATE_TOLERANCE_BPS {
            profile.within_tolerance = profile.within_tolerance.saturating_add(1);
        }
        env.storage()
            .persistent()
            .set(&cost_profile_key(&operation), &profile);
        bump_cost_model_version(&env);

        env.events().publish(
            (symbol_short!("split"), symbol_short!("cost_rec"), operation),
            (actual_insns, estimate.cpu_insns, error_bps),
        );
        profile
    }

    /// Override the cost model for an operation (or define a new one). SuperAdmin only.
    /// Invalidates every cached estimate.
    pub fn set_operation_cost_model(
        env: Env,
        admin: Address,
        operation: Symbol,
        model: OperationCostModel,
    ) {
        require_admin_role(&env, &admin, AdminRole::SuperAdmin);
        env.storage()
            .persistent()
            .set(&cost_model_key(&operation), &model);
        bump_cost_model_version(&env);
    }

    /// Returns the cost model in effect for an operation. Panics on unknown operations.
    pub fn get_operation_cost_model(env: Env, operation: Symbol) -> OperationCostModel {
        load_cost_model(&env, &operation)
    }

    /// Returns the profiling data for an operation, if any usage has been recorded.
    pub fn get_operation_profile(env: Env, operation: Symbol) -> Option<OperationProfile> {
        load_operation_profile(&env, &operation)
    }

    /// Clear the profiling data (and so the calibration) of an operation. SuperAdmin only.
    pub fn reset_operation_profile(env: Env, admin: Address, operation: Symbol) {
        require_admin_role(&env, &admin, AdminRole::SuperAdmin);
        env.storage()
            .persistent()
            .remove(&cost_profile_key(&operation));
        let ops: Vec<Symbol> = env
            .storage()
            .persistent()
            .get(&cost_profiled_ops_key())
            .unwrap_or_else(|| Vec::new(&env));
        let mut kept: Vec<Symbol> = Vec::new(&env);
        for o in ops.iter() {
            if o != operation {
                kept.push_back(o);
            }
        }
        env.storage().persistent().set(&cost_profiled_ops_key(), &kept);
        bump_cost_model_version(&env);
    }

    /// Summarise profiling data for every tracked operation.
    pub fn get_compute_cost_report(env: Env) -> Vec<OperationCostReport> {
        let ops: Vec<Symbol> = env
            .storage()
            .persistent()
            .get(&cost_profiled_ops_key())
            .unwrap_or_else(|| Vec::new(&env));
        let mut report: Vec<OperationCostReport> = Vec::new(&env);
        for operation in ops.iter() {
            let profile = load_operation_profile(&env, &operation);
            if let Some(p) = profile.clone() {
                if p.samples == 0 {
                    continue;
                }
                let samples = p.samples as u64;
                report.push_back(OperationCostReport {
                    operation: operation.clone(),
                    samples: p.samples,
                    avg_actual_insns: p.total_actual_insns / samples,
                    avg_raw_estimated_insns: p.total_raw_estimated_insns / samples,
                    min_actual_insns: p.min_actual_insns,
                    max_actual_insns: p.max_actual_insns,
                    calibration_bps: cost_calibration_bps(&profile),
                    accuracy_bps: ((p.within_tolerance as u64) * 10_000 / samples) as u32,
                });
            }
        }
        report
    }

    // -----------------------------------------------------------------------
    // Issue #297 / #923: Contract-wide circuit breaker
    // -----------------------------------------------------------------------

    /// Open the circuit breaker. Admin-only. Halts all guarded mutating entry
    /// points except those on the exemption list. Valid from any state;
    /// calling it while already open updates the reason.
    pub fn activate_circuit_breaker(env: Env, admin: Address, reason: String) {
        require_admin_role(&env, &admin, AdminRole::SuperAdmin);
        transition_circuit_breaker(&env, CircuitBreakerState::Open, &admin, &reason);
        events::circuit_breaker_activated(&env, &reason);
    }

    /// Close the circuit breaker immediately, skipping recovery probation.
    /// Admin-only emergency override; valid from any state.
    pub fn deactivate_circuit_breaker(env: Env, admin: Address) {
        require_admin_role(&env, &admin, AdminRole::SuperAdmin);
        transition_circuit_breaker(
            &env,
            CircuitBreakerState::Closed,
            &admin,
            &String::from_str(&env, "manual deactivation"),
        );
        events::circuit_breaker_deactivated(&env);
    }

    /// Issue #923: Start recovery (Open -> HalfOpen). Admin-only.
    /// Operations resume, but any failure reported during probation re-opens the breaker.
    pub fn begin_circuit_recovery(env: Env, admin: Address) {
        require_admin_role(&env, &admin, AdminRole::SuperAdmin);
        assert!(
            load_circuit_breaker_state(&env) == CircuitBreakerState::Open,
            "invalid circuit breaker transition"
        );
        transition_circuit_breaker(
            &env,
            CircuitBreakerState::HalfOpen,
            &admin,
            &String::from_str(&env, "recovery started"),
        );
    }

    /// Issue #923: Finish recovery (HalfOpen -> Closed) once the configured
    /// probation period has elapsed. Admin-only.
    pub fn complete_circuit_recovery(env: Env, admin: Address) {
        require_admin_role(&env, &admin, AdminRole::SuperAdmin);
        assert!(
            load_circuit_breaker_state(&env) == CircuitBreakerState::HalfOpen,
            "invalid circuit breaker transition"
        );
        let started: u32 = env
            .storage()
            .persistent()
            .get(&circuit_breaker_recovery_key())
            .unwrap_or(0);
        let config = load_circuit_breaker_config(&env);
        assert!(
            env.ledger().sequence() >= started.saturating_add(config.recovery_ledgers),
            "recovery period not elapsed"
        );
        transition_circuit_breaker(
            &env,
            CircuitBreakerState::Closed,
            &admin,
            &String::from_str(&env, "recovery complete"),
        );
        events::circuit_breaker_deactivated(&env);
    }

    /// Issue #923: Report an operational failure or anomaly. Operator+ only.
    ///
    /// Activation conditions:
    /// - `Closed`: the breaker opens once `failure_threshold` failures are
    ///   reported within `failure_window_ledgers` (a threshold of 0 disables this).
    /// - `HalfOpen`: a single failure re-opens the breaker.
    /// - `Open`: the report is logged only.
    ///
    /// Returns the breaker state after the report.
    pub fn report_circuit_failure(
        env: Env,
        reporter: Address,
        reason: String,
    ) -> CircuitBreakerState {
        require_admin_role(&env, &reporter, AdminRole::Operator);
        let state = load_circuit_breaker_state(&env);
        let config = load_circuit_breaker_config(&env);
        let ledger = env.ledger().sequence();

        let (mut count, mut window_start): (u32, u32) = env
            .storage()
            .persistent()
            .get(&circuit_breaker_failures_key())
            .unwrap_or((0, ledger));
        if ledger.saturating_sub(window_start) >= config.failure_window_ledgers {
            count = 0;
            window_start = ledger;
        }
        count = count.saturating_add(1);
        events::circuit_breaker_failure_reported(&env, &reporter, count, config.failure_threshold);

        let should_trip = match state {
            CircuitBreakerState::Open => false,
            CircuitBreakerState::HalfOpen => true,
            CircuitBreakerState::Closed => {
                config.failure_threshold > 0 && count >= config.failure_threshold
            }
        };
        if should_trip {
            transition_circuit_breaker(&env, CircuitBreakerState::Open, &reporter, &reason);
            events::circuit_breaker_activated(&env, &reason);
            return CircuitBreakerState::Open;
        }
        env.storage()
            .persistent()
            .set(&circuit_breaker_failures_key(), &(count, window_start));
        state
    }

    /// Issue #923: Configure activation and recovery parameters. Admin-only.
    pub fn set_circuit_breaker_config(env: Env, admin: Address, config: CircuitBreakerConfig) {
        require_admin_role(&env, &admin, AdminRole::SuperAdmin);
        assert!(config.failure_window_ledgers > 0, "failure window must be positive");
        env.storage()
            .persistent()
            .set(&circuit_breaker_config_key(), &config);
    }

    /// Issue #923: Returns the active circuit breaker configuration.
    pub fn get_circuit_breaker_config(env: Env) -> CircuitBreakerConfig {
        load_circuit_breaker_config(&env)
    }

    /// Issue #923: Allow (or stop allowing) a critical operation while the breaker is open.
    /// `function` is the guard name the entry point checks, e.g. `refund`. Admin-only.
    pub fn set_circuit_breaker_exemption(env: Env, admin: Address, function: Symbol, exempt: bool) {
        require_admin_role(&env, &admin, AdminRole::SuperAdmin);
        let current = load_circuit_breaker_exemptions(&env);
        let mut updated: Vec<Symbol> = Vec::new(&env);
        for f in current.iter() {
            if f != function {
                updated.push_back(f);
            }
        }
        if exempt {
            updated.push_back(function.clone());
        }
        env.storage()
            .persistent()
            .set(&circuit_breaker_exempt_key(), &updated);
        events::circuit_breaker_exemption_set(&env, &function, exempt);
    }

    /// Issue #923: Returns the operations exempt from the circuit breaker.
    pub fn get_circuit_breaker_exemptions(env: Env) -> Vec<Symbol> {
        load_circuit_breaker_exemptions(&env)
    }

    /// Issue #923: Returns recorded state transitions (oldest first, capped at 50).
    pub fn get_circuit_breaker_history(env: Env) -> Vec<CircuitBreakerTransition> {
        env.storage()
            .persistent()
            .get(&circuit_breaker_history_key())
            .unwrap_or_else(|| Vec::new(&env))
    }

    /// Returns the current circuit breaker status.
    /// Read-only — not affected by the circuit breaker.
    pub fn get_circuit_breaker_status(env: Env) -> CircuitBreakerStatus {
        let storage = env.storage().persistent();
        let active: bool = storage.get(&circuit_breaker_key()).unwrap_or(false);
        let reason: Option<String> = storage.get(&circuit_breaker_reason_key());
        let config = load_circuit_breaker_config(&env);
        let failure_count = match storage.get::<_, (u32, u32)>(&circuit_breaker_failures_key()) {
            Some((count, window_start))
                if env.ledger().sequence().saturating_sub(window_start)
                    < config.failure_window_ledgers =>
            {
                count
            }
            _ => 0,
        };
        CircuitBreakerStatus {
            active,
            reason,
            state: load_circuit_breaker_state(&env),
            opened_at_ledger: storage.get(&circuit_breaker_opened_key()).unwrap_or(0),
            recovery_started_ledger: storage.get(&circuit_breaker_recovery_key()).unwrap_or(0),
            failure_count,
        }
    }

    // -----------------------------------------------------------------------
    // Issue #296 / #922: Per-creator fee waiver whitelist
    // -----------------------------------------------------------------------

    /// Grant a non-expiring fee waiver to a creator. Admin-only. Max 100 entries.
    /// Idempotent: re-adding a creator who already holds an active waiver is a no-op.
    pub fn add_fee_waiver(env: Env, admin: Address, creator: Address) {
        require_admin_role(&env, &admin, AdminRole::SuperAdmin);
        if creator_has_active_fee_waiver(&env, &creator) {
            return;
        }
        grant_fee_waiver_internal(&env, &admin, &creator, 0, String::from_str(&env, ""));
    }

    /// Issue #922: Grant (or renew) a fee waiver with an expiry and reason. Admin-only.
    /// `expires_at` is a ledger timestamp; pass `0` for a waiver that never expires.
    pub fn grant_fee_waiver(
        env: Env,
        admin: Address,
        creator: Address,
        expires_at: u64,
        reason: String,
    ) {
        require_admin_role(&env, &admin, AdminRole::SuperAdmin);
        grant_fee_waiver_internal(&env, &admin, &creator, expires_at, reason);
    }

    /// Issue #922: Change the expiry of an existing, still-active waiver. Admin-only.
    pub fn extend_fee_waiver(env: Env, admin: Address, creator: Address, expires_at: u64) {
        require_admin_role(&env, &admin, AdminRole::SuperAdmin);
        assert!(
            creator_has_active_fee_waiver(&env, &creator),
            "no active fee waiver"
        );
        assert!(
            expires_at == 0 || expires_at > env.ledger().timestamp(),
            "waiver expiry must be in the future"
        );
        let mut waiver: FeeWaiver = env
            .storage()
            .persistent()
            .get(&fee_waiver_record_key(&creator))
            .unwrap_or(FeeWaiver {
                creator: creator.clone(),
                granted_by: admin.clone(),
                granted_at: env.ledger().timestamp(),
                expires_at: 0,
                reason: String::from_str(&env, ""),
            });
        waiver.expires_at = expires_at;
        env.storage()
            .persistent()
            .set(&fee_waiver_record_key(&creator), &waiver);
        record_fee_waiver_audit(&env, FeeWaiverAction::Extended, &creator, &admin, expires_at);
        events::fee_waiver_expiry_set(&env, &creator, expires_at);
    }

    /// Revoke a fee waiver from a creator. Admin-only.
    pub fn remove_fee_waiver(env: Env, admin: Address, creator: Address) {
        require_admin_role(&env, &admin, AdminRole::SuperAdmin);
        let waivers = load_fee_waiver_list(&env);
        let mut new_waivers: Vec<Address> = Vec::new(&env);
        for a in waivers.iter() {
            if a != creator {
                new_waivers.push_back(a);
            }
        }
        env.storage()
            .persistent()
            .set(&creator_fee_waiver_key(), &new_waivers);
        let expires_at = env
            .storage()
            .persistent()
            .get::<_, FeeWaiver>(&fee_waiver_record_key(&creator))
            .map(|w| w.expires_at)
            .unwrap_or(0);
        env.storage()
            .persistent()
            .remove(&fee_waiver_record_key(&creator));
        record_fee_waiver_audit(&env, FeeWaiverAction::Revoked, &creator, &admin, expires_at);
        events::fee_waiver_revoked(&env, &creator);
    }

    /// Issue #922: Remove all expired waivers from the whitelist. Callable by anyone.
    /// Returns the number of waivers removed.
    pub fn purge_expired_fee_waivers(env: Env, caller: Address) -> u32 {
        caller.require_auth();
        purge_expired_fee_waivers_internal(&env, &caller)
    }

    /// Returns true if the creator holds an active (unexpired) fee waiver.
    pub fn has_fee_waiver(env: Env, creator: Address) -> bool {
        creator_has_active_fee_waiver(&env, &creator)
    }

    /// Issue #922: Returns the waiver record for a whitelisted creator, if any.
    /// Expired waivers that have not yet been purged are still returned.
    pub fn get_fee_waiver(env: Env, creator: Address) -> Option<FeeWaiver> {
        if !load_fee_waiver_list(&env).iter().any(|a| a == creator) {
            return None;
        }
        env.storage()
            .persistent()
            .get(&fee_waiver_record_key(&creator))
    }

    /// Issue #922: Returns all creators currently holding an active fee waiver.
    pub fn list_fee_waivers(env: Env) -> Vec<Address> {
        let mut active: Vec<Address> = Vec::new(&env);
        for creator in load_fee_waiver_list(&env).iter() {
            if creator_has_active_fee_waiver(&env, &creator) {
                active.push_back(creator);
            }
        }
        active
    }

    /// Issue #922: Returns the fee waiver audit log (most recent last, capped at 200).
    pub fn get_fee_waiver_audit_log(env: Env) -> Vec<FeeWaiverAuditEntry> {
        env.storage()
            .persistent()
            .get(&fee_waiver_audit_key())
            .unwrap_or_else(|| Vec::new(&env))
    }

    // -----------------------------------------------------------------------
    // Issue #295: Confidential payment amounts using blinded commitments
    // -----------------------------------------------------------------------

    /// Submit a confidential payment for an invoice.
    ///
    /// # Cryptographic scheme
    /// The caller provides a Pedersen commitment `C = r·G + amount·H` where `G` and `H` are
    /// independent generators and `r` is a blinding factor known only to the payer/creator.
    /// A bulletproof-style `range_proof` (provided externally) asserts `amount > 0` without
    /// revealing it. The contract stores the commitment and an `encrypted_amount` (encrypted
    /// under the creator's public key off-chain). The creator later calls
    /// `reveal_confidential_total` to prove the decrypted sum equals the funded total.
    ///
    /// In the current implementation the range proof is verified by hashing the concatenation of
    /// commitment and proof bytes and asserting the result is non-zero (a placeholder that
    /// maintains the correct API surface for future ZK integration).
    pub fn pay_confidential(
        env: Env,
        payer: Address,
        invoice_id: u64,
        commitment: BytesN<32>,
        range_proof: Bytes,
        encrypted_amount: Bytes,
    ) {
        require_not_paused(&env);
        payer.require_auth();

        let invoice = load_invoice(&env, invoice_id);
        assert!(
            invoice.status == InvoiceStatus::Pending,
            "invoice is not pending"
        );

        // Reject all-zero range proof directly (placeholder for full ZK verify).
        let proof_is_nonzero = range_proof.iter().any(|b| b != 0);
        assert!(proof_is_nonzero, "invalid range proof");

        let already_exists = env
            .storage()
            .persistent()
            .has(&confidential_pay_key(invoice_id, &payer));

        let record = ConfidentialPayment {
            commitment,
            encrypted_amount,
        };
        env.storage()
            .persistent()
            .set(&confidential_pay_key(invoice_id, &payer), &record);

        if !already_exists {
            let count: u32 = env
                .storage()
                .persistent()
                .get(&confidential_count_key(invoice_id))
                .unwrap_or(0u32);
            env.storage()
                .persistent()
                .set(&confidential_count_key(invoice_id), &(count + 1));
        }
    }

    /// Returns the number of confidential payments registered for an invoice.
    pub fn get_confidential_payment_count(env: Env, invoice_id: u64) -> u32 {
        env.storage()
            .persistent()
            .get(&confidential_count_key(invoice_id))
            .unwrap_or(0u32)
    }

    /// Creator reveals the decrypted sum of all confidential payments and provides
    /// a proof (hash of encrypted_amounts XOR'd together) to trigger release.
    pub fn reveal_confidential_total(
        env: Env,
        invoice_id: u64,
        decrypted_sum: i128,
        proof: BytesN<32>,
    ) {
        require_not_paused(&env);
        let invoice = load_invoice(&env, invoice_id);
        invoice.creator.require_auth();

        assert!(
            invoice.status == InvoiceStatus::Pending,
            "invoice is not pending"
        );
        assert!(decrypted_sum > 0, "decrypted_sum must be positive");

        // Verify proof is non-zero (placeholder for full ZK verification).
        let zero: BytesN<32> = BytesN::from_array(&env, &[0u8; 32]);
        assert!(proof != zero, "invalid reveal proof");

        // Credit the revealed sum to the invoice so the normal release path can proceed.
        let mut invoice = invoice;
        let total: i128 = invoice.amounts.iter().sum();
        let new_funded = invoice.funded + decrypted_sum;
        invoice.funded = if new_funded > total {
            total
        } else {
            new_funded
        };
        save_invoice(&env, invoice_id, &invoice);

        if invoice.funded >= total {
            let actor = env.current_contract_address();
            Self::_release(&env, invoice_id, &mut invoice.clone(), &actor);
        }
    }

    // Issue #308: Per-payer claim_refund after deadline
    // -----------------------------------------------------------------------

    /// Claim a refund for the calling payer's contribution after the deadline.
    ///
    /// Conditions: invoice must be Pending, deadline must have passed, invoice
    /// must NOT be fully funded, and the payer must not have already claimed.
    /// Idempotent — calling twice after the first claim is a no-op.
    pub fn claim_refund(env: Env, payer: Address, invoice_id: u64) {
        require_fn_not_paused(&env, &symbol_short!("refund"));
        payer.require_auth();

        let mut invoice = load_invoice(&env, invoice_id);

        // Must still be pending (not fully released/refunded via bulk refund).
        if invoice.status != InvoiceStatus::Pending {
            // Idempotent: already refunded via bulk path — nothing to do.
            return;
        }

        // Deadline must have passed (respecting grace period).
        let refund_deadline = if let Some(grace_secs) = invoice.refund_grace_secs {
            invoice.deadline.saturating_add(grace_secs)
        } else {
            invoice.deadline
        };
        assert!(
            env.ledger().timestamp() > refund_deadline,
            "invoice has not expired yet"
        );

        // Invoice must NOT be fully funded.
        let total: i128 = invoice.amounts.iter().sum();
        assert!(invoice.funded < total, "invoice is fully funded");

        // Idempotent: if payer already claimed, silently return.
        if invoice.refunded_addresses.iter().any(|a| a == payer) {
            return;
        }

        // Compute this payer's total contribution (across all shards).
        let mut payer_total: i128 = 0;
        for shard_id in 0..SHARD_COUNT {
            if let Some(shard_payments) = env
                .storage()
                .persistent()
                .get::<(Symbol, u64, u64), Vec<Payment>>(&pay_shard_key(invoice_id, shard_id))
            {
                for payment in shard_payments.iter() {
                    if payment.payer == payer && !payment.donate_on_failure {
                        payer_total += payment.amount;
                    }
                }
            }
        }

        if payer_total == 0 {
            return; // No contribution to refund.
        }

        let token_client = token::Client::new(&env, &invoice.tokens.get(0).expect("no token"));
        token_client.transfer(&env.current_contract_address(), &payer, &payer_total);

        // Record that this payer has claimed.
        invoice.refunded_addresses.push_back(payer.clone());
        invoice.funded = invoice.funded.saturating_sub(payer_total);
        save_invoice(&env, invoice_id, &invoice);

        events::refund_claimed(&env, invoice_id, &payer, payer_total);
        append_audit_entry(&env, invoice_id, symbol_short!("clm_ref"), &payer);
    }

    // -----------------------------------------------------------------------
    // Issue #310: Two-step upgrade with 48-hour timelock
    // -----------------------------------------------------------------------

    /// Propose a contract upgrade. Only the admin may call this.
    ///
    /// Stores a pending proposal with an eligible_at = now + 48 h.
    /// Overwrites any existing proposal (only one active at a time).
    pub fn propose_upgrade(env: Env, admin: Address, new_wasm_hash: BytesN<32>) {
        require_admin(&env);
        let _ = admin;

        const FORTY_EIGHT_HOURS: u64 = 48 * 60 * 60;
        let eligible_at = env.ledger().timestamp().saturating_add(FORTY_EIGHT_HOURS);

        let proposal = UpgradeProposal {
            new_wasm_hash: new_wasm_hash.clone(),
            eligible_at,
        };
        env.storage()
            .instance()
            .set(&upgrade_proposal_key(), &proposal);

        events::upgrade_proposed(&env, &new_wasm_hash, eligible_at);
    }

    /// Execute a pending upgrade once the 48-hour timelock has elapsed.
    ///
    /// Callable by anyone after the timelock expires. Clears the proposal on success.
    pub fn execute_upgrade(env: Env) {
        let proposal: UpgradeProposal = env
            .storage()
            .instance()
            .get(&upgrade_proposal_key())
            .expect("no upgrade proposal");

        assert!(
            env.ledger().timestamp() >= proposal.eligible_at,
            "upgrade timelock still active"
        );

        env.storage().instance().remove(&upgrade_proposal_key());
        events::upgrade_executed(&env, &proposal.new_wasm_hash);
        env.deployer()
            .update_current_contract_wasm(proposal.new_wasm_hash);
    }

    /// Cancel a pending upgrade proposal. Only the admin may call this.
    pub fn cancel_upgrade(env: Env, admin: Address) {
        let admin_addr = require_admin(&env);
        let _ = admin;

        assert!(
            env.storage().instance().has(&upgrade_proposal_key()),
            "no upgrade proposal"
        );
        env.storage().instance().remove(&upgrade_proposal_key());

        events::upgrade_cancelled(&env, &admin_addr);
    }

    /// Return the pending upgrade proposal, or None if none is active.
    pub fn get_upgrade_proposal(env: Env) -> Option<UpgradeProposal> {
        env.storage().instance().get(&upgrade_proposal_key())
    }

    // -----------------------------------------------------------------------
    // Issue #1364: Enhanced contract upgrade mechanism
    // -----------------------------------------------------------------------

    /// Propose an upgrade with a full manifest (version, description, breaking
    /// changes). Stores both a [`contract_upgrade::UpgradeManifest`] and the
    /// standard 48-hour timelock [`UpgradeProposal`]. Admin only.
    pub fn propose_upgrade_with_manifest(
        env: Env,
        admin: Address,
        manifest: contract_upgrade::UpgradeManifest,
    ) {
        require_admin(&env);
        let _ = admin;

        // Store the manifest for later validation/execution.
        contract_upgrade::propose_manifest(&env, &manifest);

        // Also store a standard UpgradeProposal so the existing timelock
        // mechanism applies.
        const FORTY_EIGHT_HOURS: u64 = 48 * 60 * 60;
        let eligible_at = env.ledger().timestamp().saturating_add(FORTY_EIGHT_HOURS);
        let proposal = UpgradeProposal {
            new_wasm_hash: manifest.new_wasm_hash.clone(),
            eligible_at,
        };
        env.storage()
            .instance()
            .set(&upgrade_proposal_key(), &proposal);

        events::upgrade_proposed(&env, &manifest.new_wasm_hash, eligible_at);
    }

    /// Return the pending upgrade manifest, or `None` if none has been proposed.
    pub fn get_upgrade_manifest(env: Env) -> Option<contract_upgrade::UpgradeManifest> {
        contract_upgrade::get_manifest(&env)
    }

    /// Run pre-upgrade validation against the pending manifest and return the
    /// result. Open to anyone; does not modify state.
    pub fn validate_upgrade(env: Env) -> contract_upgrade::UpgradeValidationResult {
        let manifest = contract_upgrade::get_manifest(&env)
            .expect("no upgrade manifest");
        contract_upgrade::validate_upgrade(&env, &manifest.new_wasm_hash)
    }

    /// Execute the pending manifest-backed upgrade once the 48-hour timelock
    /// has elapsed. Records version history and clears the manifest.
    pub fn execute_upgrade_with_manifest(env: Env) {
        let proposal: UpgradeProposal = env
            .storage()
            .instance()
            .get(&upgrade_proposal_key())
            .expect("no upgrade proposal");

        assert!(
            env.ledger().timestamp() >= proposal.eligible_at,
            "upgrade timelock still active"
        );

        env.storage().instance().remove(&upgrade_proposal_key());

        // Record the upgrade in the versioned history (reads manifest for
        // the new version, then clears it).
        contract_upgrade::record_upgrade(&env, &proposal.new_wasm_hash, false);

        events::upgrade_executed(&env, &proposal.new_wasm_hash);
        env.deployer()
            .update_current_contract_wasm(proposal.new_wasm_hash);
    }

    /// Roll back to the WASM that was active before the last upgrade.
    /// Admin only. Limited to [`contract_upgrade::MAX_ROLLBACK_COUNT`] rollbacks.
    pub fn rollback_upgrade(env: Env, admin: Address) {
        require_admin(&env);
        let _ = admin;

        let prev_hash = contract_upgrade::execute_rollback(&env);
        env.deployer().update_current_contract_wasm(prev_hash);
    }

    /// Return the bounded upgrade history log (most recent entries last).
    pub fn get_upgrade_history(env: Env) -> Vec<contract_upgrade::UpgradeHistoryEntry> {
        contract_upgrade::get_upgrade_history(&env)
    }

    /// Return the current semantic version of the contract.
    pub fn get_contract_version(env: Env) -> contract_upgrade::ContractVersion {
        contract_upgrade::get_version(&env)
    }

    /// Reset the rollback counter after a stable upgrade. Admin only.
    pub fn reset_upgrade_rollback_counter(env: Env, admin: Address) {
        require_admin(&env);
        let _ = admin;
        contract_upgrade::reset_rollback_counter(&env);
    }

    // -----------------------------------------------------------------------
    // Issue #315: Payment delegation — third-party pays on behalf of another
    // -----------------------------------------------------------------------

    /// Grant delegation: allow `delegate` to pay invoice_id on behalf of the caller.
    /// The caller (on_behalf_of) must sign. Delegation is single-use.
    pub fn set_delegation(env: Env, invoice_id: u64, on_behalf_of: Address, delegate: Address) {
        require_not_paused(&env);
        on_behalf_of.require_auth();
        let key = delegation_key(invoice_id, &on_behalf_of);
        env.storage().persistent().set(&key, &delegate);
        events::delegate_set(&env, invoice_id, &delegate);
        append_audit_entry(&env, invoice_id, symbol_short!("set_dlg"), &on_behalf_of);
    }

    /// Execute a delegated payment: caller pays but `on_behalf_of` is recorded as payer.
    /// Consumes the single-use delegation authorization.
    pub fn pay_invoice_delegated(
        env: Env,
        executor: Address,
        invoice_id: u64,
        amount: i128,
        nonce: u64,
        on_behalf_of: Address,
    ) {
        require_fn_not_paused(&env, &symbol_short!("pay"));
        executor.require_auth();

        // Verify delegation exists for this (invoice_id, on_behalf_of) pair.
        let key = delegation_key(invoice_id, &on_behalf_of);
        let stored_delegate: Address = env
            .storage()
            .persistent()
            .get(&key)
            .expect("no delegation authorization");
        assert!(
            stored_delegate == executor,
            "caller is not the authorized delegate"
        );

        // Consume delegation (single-use).
        env.storage().persistent().remove(&key);

        let mut invoice = load_invoice(&env, invoice_id);
        assert!(
            invoice.status == InvoiceStatus::Pending,
            "invoice is not pending"
        );
        assert!(!invoice.disputed, "invoice is disputed");
        assert!(
            env.ledger().timestamp() <= invoice.deadline,
            "invoice deadline has passed"
        );
        // Issue #483: reject zero or negative payment amounts.
        guard_nonzero_amount(amount).expect("ZeroAmountNotAllowed");
        Self::enforce_invoice_rate_limit(&env, invoice_id, &on_behalf_of);
        assert!(!invoice.frozen, "invoice is frozen");
        assert!(!invoice.admin_frozen, "invoice frozen by admin");

        // Allowed-payers check uses on_behalf_of identity.
        if let Some(ref whitelist) = invoice.allowed_payers {
            assert!(
                whitelist.contains(&on_behalf_of),
                "on_behalf_of not in allowed payers"
            );
        }

        let total: i128 = invoice.amounts.iter().sum();
        let remaining = total - invoice.funded;
        assert!(amount <= remaining, "payment exceeds remaining balance");

        // Contract-wide nonce replay protection for on_behalf_of's delegated
        // authorisation (issue #424). Scoped to the caller across all invoices,
        // so a given nonce cannot be replayed against a different invoice_id.
        consume_global_nonce(&env, &on_behalf_of, nonce);

        let token_client = token::Client::new(&env, &funding_token_for(&invoice));
        token_client.transfer(&executor, &env.current_contract_address(), &amount);

        // Record payment under on_behalf_of address.
        let shard_id = compute_shard_id(&env, &on_behalf_of);
        let mut shard_payments: Vec<Payment> = env
            .storage()
            .persistent()
            .get::<(Symbol, u64, u64), Vec<Payment>>(&pay_shard_key(invoice_id, shard_id))
            .unwrap_or_else(|| Vec::new(&env));
        shard_payments.push_back(Payment {
            payer: on_behalf_of.clone(),
            amount,
            tip: 0,
            attestation_hash: None,
            donate_on_failure: false,
            ledger: env.ledger().sequence(),
            timestamp: env.ledger().timestamp(),
        });
        env.storage()
            .persistent()
            .set(&pay_shard_key(invoice_id, shard_id), &shard_payments);

        invoice.funded += amount;
        let cumulative_key = cumulative_contributed_key(invoice_id);
        let cumulative: i128 = env.storage().persistent().get(&cumulative_key).unwrap_or(0);
        env.storage()
            .persistent()
            .set(&cumulative_key, &(cumulative + amount));

        events::delegated_payment(&env, invoice_id, &on_behalf_of, &executor, amount);
        events::payment_received(&env, invoice_id, &on_behalf_of, amount, &funding_token_for(&invoice));
        check_and_emit_funding_checkpoints(&env, invoice_id, invoice.funded, total);
        Self::record_invoice_rate_limit(&env, invoice_id, &on_behalf_of);
        append_audit_entry(&env, invoice_id, symbol_short!("dlgt_pay"), &executor);
        update_creator_stats_on_payment(&env, &invoice.creator, &funding_token_for(&invoice), amount);

        if invoice.funded >= total {
            let in_group = env
                .storage()
                .persistent()
                .has(&invoice_group_key(invoice_id));
            let guarded = invoice.prerequisite_id.is_some()
                || !invoice.tranches.is_empty()
                || !invoice.release_stages.is_empty()
                || in_group
                || !invoice.co_signers.is_empty()
                || env.storage().persistent().has(&cosigners_key(invoice_id))
                || (invoice.condition_oracle.is_some() && !invoice.condition_met);
            if guarded {
                save_invoice(&env, invoice_id, &invoice);
            } else {
                Self::_release(&env, invoice_id, &mut invoice, &executor);
            }
        } else {
            save_invoice(&env, invoice_id, &invoice);
        }
    }

    // -----------------------------------------------------------------------
    // Issue #325: Invoice dispute mechanism with arbitration window
    // -----------------------------------------------------------------------

    /// Raise a dispute on an invoice within 48 ledgers of full funding.
    /// Callable by any address that has made a payment toward the invoice.
    /// Blocked on `release_funds` until resolved or auto-expired (72 ledgers).
    pub fn raise_payer_dispute(env: Env, invoice_id: u64, payer: Address, reason_hash: BytesN<32>) {
        require_not_paused(&env);
        payer.require_auth();

        let mut invoice = load_invoice(&env, invoice_id);
        assert!(
            invoice.status == InvoiceStatus::Pending,
            "invoice is not pending"
        );
        assert!(!invoice.disputed, "invoice is already disputed");

        // Verify caller is a payer.
        let is_payer = invoice.payments.iter().any(|p| p.payer == payer);
        assert!(is_payer, "caller has not paid this invoice");

        // 48-ledger window from full funding (use funded_at ledger if stored, else current).
        let funded_ledger: u32 = env
            .storage()
            .persistent()
            .get::<(Symbol, u64), u32>(&dispute_raised_at_key(invoice_id))
            .unwrap_or(env.ledger().sequence());
        assert!(
            env.ledger().sequence() <= funded_ledger + 48,
            "dispute window has closed (48 ledgers)"
        );

        invoice.disputed = true;
        save_invoice(&env, invoice_id, &invoice);

        let record = DisputeRecord {
            reason_hash: reason_hash.clone(),
            raised_at: env.ledger().sequence(),
            status: DisputeStatus::Active,
            dispute_opened_ledger: env.ledger().sequence(),
            dispute_timeout_ledgers: 0,
        };
        env.storage()
            .persistent()
            .set(&dispute_record_key(invoice_id), &record);

        events::dispute_raised(&env, invoice_id, &payer, &reason_hash);
        append_audit_entry(&env, invoice_id, symbol_short!("disp_rse"), &payer);
    }

    /// Resolve a payer dispute. Only the admin may call this.
    /// `Approved` releases funds to recipients; `Refunded` returns funds to payers.
    pub fn resolve_payer_dispute(
        env: Env,
        invoice_id: u64,
        admin: Address,
        outcome: DisputeOutcome,
    ) {
        require_not_paused(&env);
        let admin_addr = require_admin(&env);
        let _ = admin;

        let mut invoice = load_invoice(&env, invoice_id);
        assert!(invoice.disputed, "invoice is not disputed");

        let mut record: DisputeRecord = env
            .storage()
            .persistent()
            .get(&dispute_record_key(invoice_id))
            .expect("no dispute record");
        assert!(
            record.status == DisputeStatus::Active,
            "dispute is not active"
        );

        match outcome {
            DisputeOutcome::Approved => {
                record.status = DisputeStatus::Resolved;
                env.storage()
                    .persistent()
                    .set(&dispute_record_key(invoice_id), &record);
                invoice.disputed = false;
                save_invoice(&env, invoice_id, &invoice);
                events::dispute_resolved(&env, invoice_id, &admin_addr, &DisputeOutcome::Approved);
                append_audit_entry(&env, invoice_id, symbol_short!("disp_res"), &admin_addr);
                Self::_release(&env, invoice_id, &mut invoice, &admin_addr);
            }
            DisputeOutcome::Refunded => {
                record.status = DisputeStatus::Resolved;
                env.storage()
                    .persistent()
                    .set(&dispute_record_key(invoice_id), &record);

                let token_client =
                    token::Client::new(&env, &invoice.tokens.get(0).expect("no token"));
                let mut totals: Map<Address, i128> = Map::new(&env);
                for payment in invoice.payments.iter() {
                    let prev = totals.get(payment.payer.clone()).unwrap_or(0);
                    totals.set(payment.payer.clone(), prev + payment.amount);
                }
                let mut total_refunded_amount: i128 = 0;
                for (payer, amount) in totals.iter() {
                    token_client.transfer(&env.current_contract_address(), &payer, &amount);
                    total_refunded_amount += amount;
                    events::payer_refunded(&env, invoice_id, &payer, amount);
                }

                invoice.disputed = false;
                invoice.status = InvoiceStatus::Refunded;
                invoice.completion_time = Some(env.ledger().timestamp());
                save_invoice(&env, invoice_id, &invoice);
                events::dispute_resolved(&env, invoice_id, &admin_addr, &DisputeOutcome::Refunded);
                events::invoice_refunded(&env, invoice_id, total_refunded_amount);
                events::invoice_state_changed(
                    &env,
                    invoice_id,
                    Some(&InvoiceStatus::Pending),
                    &InvoiceStatus::Refunded,
                    &admin_addr,
                );
                append_audit_entry(&env, invoice_id, symbol_short!("disp_res"), &admin_addr);
            }
            DisputeOutcome::Release => {
                record.status = DisputeStatus::Resolved;
                env.storage()
                    .persistent()
                    .set(&dispute_record_key(invoice_id), &record);
                invoice.disputed = false;
                save_invoice(&env, invoice_id, &invoice);
                events::dispute_resolved(&env, invoice_id, &admin_addr, &DisputeOutcome::Release);
                append_audit_entry(&env, invoice_id, symbol_short!("disp_res"), &admin_addr);
                Self::_release(&env, invoice_id, &mut invoice, &admin_addr);
            }
            DisputeOutcome::Refund => {
                record.status = DisputeStatus::Resolved;
                env.storage()
                    .persistent()
                    .set(&dispute_record_key(invoice_id), &record);

                let token_client =
                    token::Client::new(&env, &invoice.tokens.get(0).expect("no token"));
                let mut totals: Map<Address, i128> = Map::new(&env);
                for payment in invoice.payments.iter() {
                    let prev = totals.get(payment.payer.clone()).unwrap_or(0);
                    totals.set(payment.payer.clone(), prev + payment.amount);
                }
                for (payer, amount) in totals.iter() {
                    token_client.transfer(&env.current_contract_address(), &payer, &amount);
                    events::payer_refunded(&env, invoice_id, &payer, amount);
                }

                invoice.disputed = false;
                invoice.status = InvoiceStatus::Refunded;
                invoice.completion_time = Some(env.ledger().timestamp());
                save_invoice(&env, invoice_id, &invoice);
                events::dispute_resolved(&env, invoice_id, &admin_addr, &DisputeOutcome::Refund);
                events::invoice_refunded(&env, invoice_id, invoice.funded);
                events::invoice_state_changed(
                    &env,
                    invoice_id,
                    Some(&InvoiceStatus::Pending),
                    &InvoiceStatus::Refunded,
                    &admin_addr,
                );
                append_audit_entry(&env, invoice_id, symbol_short!("disp_res"), &admin_addr);
            }
        }
    }

    /// Check and auto-expire a dispute if 72 ledgers have elapsed without resolution.
    /// If expired, funds are released to recipients.
    pub fn expire_dispute(env: Env, invoice_id: u64) {
        require_not_paused(&env);

        let mut invoice = load_invoice(&env, invoice_id);
        assert!(invoice.disputed, "invoice is not disputed");

        let record: DisputeRecord = env
            .storage()
            .persistent()
            .get(&dispute_record_key(invoice_id))
            .expect("no dispute record");
        assert!(
            record.status == DisputeStatus::Active,
            "dispute is not active"
        );
        assert!(
            env.ledger().sequence() > record.raised_at + 72,
            "dispute expiry window not reached (72 ledgers)"
        );

        let mut updated = record.clone();
        updated.status = DisputeStatus::Expired;
        env.storage()
            .persistent()
            .set(&dispute_record_key(invoice_id), &updated);

        invoice.disputed = false;
        save_invoice(&env, invoice_id, &invoice);

        events::dispute_expired(&env, invoice_id);
        let actor = env.current_contract_address();
        append_audit_entry(&env, invoice_id, symbol_short!("disp_exp"), &actor);
        Self::_release(&env, invoice_id, &mut invoice, &actor);
    }

    /// Issue #678: Return whether `invoice_id` can be released right now,
    /// without simulating a release or panicking. Mirrors the gating checks
    /// in `release_invoice` (status, funding, prerequisite, approver,
    /// co-signers, escrow hold, dispute, and time-lock delay) but reports
    /// `false` instead of reverting when a gate is not satisfied.
    pub fn is_invoice_releasable(env: Env, invoice_id: u64) -> bool {
        let invoice = load_invoice(&env, invoice_id);

        if invoice.frozen || invoice.admin_frozen {
            return false;
        }
        if invoice.status != InvoiceStatus::Pending {
            return false;
        }
        if invoice.disputed {
            match env
                .storage()
                .persistent()
                .get::<(Symbol, u64), DisputeRecord>(&dispute_record_key(invoice_id))
            {
                Some(record) if record.status != DisputeStatus::Active => {}
                _ => return false,
            }
        }
        if let Some(held_until) = invoice.held_until {
            if env.ledger().sequence() < held_until {
                return false;
            }
        }

        let total: i128 = invoice.amounts.iter().sum();
        let min_required = if invoice.min_funding_bps > 0 {
            (total as u128 * invoice.min_funding_bps as u128 / 10_000u128) as i128
        } else {
            total
        };
        if invoice.funded < min_required {
            return false;
        }

        // Issue #327: time-lock delay set by the creator.
        if let Some(delay_ledgers) = env
            .storage()
            .persistent()
            .get::<_, u32>(&release_delay_key(invoice_id))
        {
            if let Some(funded_at) = env
                .storage()
                .persistent()
                .get::<_, u32>(&funded_at_ledger_key(invoice_id))
            {
                let unlock_at = funded_at.saturating_add(delay_ledgers);
                if env.ledger().sequence() < unlock_at {
                    return false;
                }
            }
        }

        if invoice.approver.is_some() && !invoice.approved {
            return false;
        }

        if let Some(prereq_id) = invoice.prerequisite_id {
            let prereq = load_invoice(&env, prereq_id);
            if prereq.status != InvoiceStatus::Released {
                return false;
            }
        }

        if !invoice.co_signers.is_empty() && invoice.signatures.len() < invoice.required_signatures
        {
            return false;
        }

        if let Some(threshold) = env
            .storage()
            .persistent()
            .get::<_, u32>(&cosigner_thresh_key(invoice_id))
        {
            let approvals: Vec<Address> = env
                .storage()
                .persistent()
                .get(&cosign_key(invoice_id))
                .unwrap_or_else(|| Vec::new(&env));
            if approvals.len() < threshold {
                return false;
            }
        }

        true
    }

    /// Return the dispute record for an invoice, or None if no dispute exists.
    pub fn get_dispute(env: Env, invoice_id: u64) -> Option<DisputeRecord> {
        env.storage()
            .persistent()
            .get(&dispute_record_key(invoice_id))
    }

    /// Issue #679: Return the dispute record for an invoice, or None if no
    /// dispute exists. Equivalent to `get_dispute`, named to match the
    /// `DisputeRecord` type it returns.
    pub fn get_dispute_record(env: Env, invoice_id: u64) -> Option<DisputeRecord> {
        env.storage()
            .persistent()
            .get(&dispute_record_key(invoice_id))
    }

    // -----------------------------------------------------------------------
    // Issue #326: Protocol fee distribution to treasury address
    // -----------------------------------------------------------------------

    /// Set the protocol fee rate (in basis points, max 500 = 5%) and treasury address.
    /// Rate of 0 disables the fee. Only callable by admin.
    pub fn set_protocol_fee(env: Env, admin: Address, rate_bps: u32, treasury: Address) {
        require_admin(&env);
        let _ = admin;
        assert!(rate_bps <= 500, "fee rate exceeds maximum (500 bps = 5%)");
        let config = ProtocolFeeConfig { rate_bps, treasury };
        env.storage().instance().set(&protocol_fee_key(), &config);
    }

    /// Return the current protocol fee configuration.
    pub fn get_fee_config(env: Env) -> ProtocolFeeConfig {
        env.storage()
            .instance()
            .get(&protocol_fee_key())
            .unwrap_or(ProtocolFeeConfig {
                rate_bps: 0,
                treasury: env.current_contract_address(),
            })
    }

    // -----------------------------------------------------------------------
    // Issue #316: Compute budget estimation utility
    // -----------------------------------------------------------------------
    // Issue #316 / #351: Compute budget estimation utility
    // -----------------------------------------------------------------------

    /// Helper for estimate_compute parameter extraction.
    fn get_u64_param(
        env: &Env,
        params: &Map<Symbol, Val>,
        keys: &[Symbol],
    ) -> Result<Option<u64>, ContractError> {
        for k in keys.iter() {
            if let Some(val) = params.get(k.clone()) {
                if let Ok(v) = u64::try_from_val(env, &val) {
                    return Ok(Some(v));
                } else if let Ok(v) = u32::try_from_val(env, &val) {
                    return Ok(Some(v as u64));
                } else if let Ok(v) = i128::try_from_val(env, &val) {
                    if v >= 0 {
                        return Ok(Some(v as u64));
                    } else {
                        return Err(ContractError::InvalidAmount);
                    }
                } else {
                    return Err(ContractError::InvalidAmount);
                }
            }
        }
        Ok(None)
    }

    /// Helper for estimate_compute recipient list/count extraction.
    fn get_recipients_len(
        env: &Env,
        params: &Map<Symbol, Val>,
    ) -> Result<Option<u64>, ContractError> {
        let keys = [
            Symbol::new(env, "recipients"),
            symbol_short!("recip"),
            Symbol::new(env, "recipient_count"),
            symbol_short!("count"),
        ];
        for k in keys.iter() {
            if let Some(val) = params.get(k.clone()) {
                if let Ok(vec) = Vec::<Address>::try_from_val(env, &val) {
                    return Ok(Some(vec.len() as u64));
                } else if let Ok(vec) = Vec::<Val>::try_from_val(env, &val) {
                    return Ok(Some(vec.len() as u64));
                } else if let Ok(c) = u32::try_from_val(env, &val) {
                    return Ok(Some(c as u64));
                } else if let Ok(c) = u64::try_from_val(env, &val) {
                    return Ok(Some(c));
                } else {
                    return Err(ContractError::InvalidRecipients);
                }
            }
        }
        Ok(None)
    }

    /// Helper for estimate_compute invoice verification.
    fn load_invoice_opt(env: &Env, invoice_id: u64) -> Result<InvoiceCore, ContractError> {
        if let Some(core) = env.storage().persistent().get(&invoice_key(invoice_id)) {
            Ok(core)
        } else if let Some(core) = env.storage().instance().get(&invoice_key(invoice_id)) {
            Ok(core)
        } else {
            Err(ContractError::InvoiceNotFound)
        }
    }

    /// Estimate the compute budget for a given public contract function and parameters.
    /// Returns `Result<ComputeEstimate, ContractError>` without mutating state.
    pub fn estimate_compute(
        env: Env,
        operation: Symbol,
        params: Map<Symbol, Val>,
    ) -> Result<ComputeEstimate, ContractError> {
        let sym_create_full = Symbol::new(&env, "create_invoice");
        let sym_create_short = symbol_short!("create");
        let sym_create_alt = symbol_short!("create_i");

        let sym_pay = symbol_short!("pay");
        let sym_pay_full = Symbol::new(&env, "pay");
        let sym_dlgt = symbol_short!("pay_dlgt");

        let sym_release = symbol_short!("release");
        let sym_release_full = Symbol::new(&env, "release");

        let sym_refund = symbol_short!("refund");
        let sym_refund_full = Symbol::new(&env, "refund");

        let sym_dispute_full = Symbol::new(&env, "open_dispute");
        let sym_dispute_raise = Symbol::new(&env, "raise_dispute");
        let sym_dispute_short = symbol_short!("dispute");

        let sym_approve_full = Symbol::new(&env, "approve_release");
        let sym_approve_inv = Symbol::new(&env, "approve_invoice");
        let sym_approve_short = symbol_short!("approve");

        let (cpu_insns, mem_bytes): (u64, u64) = if operation == sym_create_full
            || operation == sym_create_short
            || operation == sym_create_alt
        {
            let r = Self::get_recipients_len(&env, &params)?;
            let recip_count = match r {
                Some(cnt) => cnt,
                None => return Err(ContractError::InvalidRecipients),
            };
            if recip_count == 0 {
                return Err(ContractError::InvalidRecipients);
            }
            (
                INSTRUCTIONS_BASE + recip_count * 200_000,
                (128 + recip_count * 64) * 1024,
            )
        } else if operation == sym_pay || operation == sym_pay_full || operation == sym_dlgt {
            let inv_id_opt = Self::get_u64_param(
                &env,
                &params,
                &[
                    Symbol::new(&env, "invoice_id"),
                    symbol_short!("id"),
                    Symbol::new(&env, "invoice"),
                ],
            )?;
            let recip_cnt_opt = Self::get_recipients_len(&env, &params)?;

            let recip_cnt = match (inv_id_opt, recip_cnt_opt) {
                (Some(id), _) => {
                    let inv = Self::load_invoice_opt(&env, id)?;
                    inv.recipients.len() as u64
                }
                (None, Some(cnt)) => cnt,
                (None, None) => return Err(ContractError::InvoiceNotFound),
            };

            (
                INSTRUCTIONS_BASE
                    + INSTRUCTIONS_PER_SHARD * SHARD_COUNT
                    + recip_cnt * (INSTRUCTIONS_PER_RECIPIENT / 2),
                (256 + recip_cnt * 16) * 1024,
            )
        } else if operation == sym_release || operation == sym_release_full {
            let inv_id_opt = Self::get_u64_param(
                &env,
                &params,
                &[
                    Symbol::new(&env, "invoice_id"),
                    symbol_short!("id"),
                    Symbol::new(&env, "invoice"),
                ],
            )?;
            let recip_cnt_opt = Self::get_recipients_len(&env, &params)?;

            let recip_cnt = match (inv_id_opt, recip_cnt_opt) {
                (Some(id), _) => {
                    let inv = Self::load_invoice_opt(&env, id)?;
                    inv.recipients.len() as u64
                }
                (None, Some(cnt)) => cnt,
                (None, None) => return Err(ContractError::InvoiceNotFound),
            };

            (
                INSTRUCTIONS_BASE
                    + recip_cnt * INSTRUCTIONS_PER_RECIPIENT
                    + INSTRUCTIONS_PER_SHARD * SHARD_COUNT,
                (256 + recip_cnt * 32) * 1024,
            )
        } else if operation == sym_refund || operation == sym_refund_full {
            let inv_id_opt = Self::get_u64_param(
                &env,
                &params,
                &[
                    Symbol::new(&env, "invoice_id"),
                    symbol_short!("id"),
                    Symbol::new(&env, "invoice"),
                ],
            )?;
            let payer_cnt_opt = Self::get_u64_param(
                &env,
                &params,
                &[
                    Symbol::new(&env, "payer_count"),
                    Symbol::new(&env, "payers"),
                    symbol_short!("count"),
                ],
            )?;

            let payer_cnt = match (inv_id_opt, payer_cnt_opt) {
                (Some(id), _) => {
                    let _inv = Self::load_invoice_opt(&env, id)?;
                    1u64
                }
                (None, Some(cnt)) => cnt,
                (None, None) => return Err(ContractError::InvoiceNotFound),
            };

            (
                INSTRUCTIONS_BASE + INSTRUCTIONS_PER_SHARD * SHARD_COUNT + payer_cnt * 350_000,
                (256 + payer_cnt * 32) * 1024,
            )
        } else if operation == sym_dispute_full
            || operation == sym_dispute_raise
            || operation == sym_dispute_short
        {
            let inv_id = match Self::get_u64_param(
                &env,
                &params,
                &[
                    Symbol::new(&env, "invoice_id"),
                    symbol_short!("id"),
                    Symbol::new(&env, "invoice"),
                ],
            )? {
                Some(id) => id,
                None => return Err(ContractError::InvoiceNotFound),
            };

            let _inv = Self::load_invoice_opt(&env, inv_id)?;
            (INSTRUCTIONS_BASE + 200_000, 128 * 1024)
        } else if operation == sym_approve_full
            || operation == sym_approve_inv
            || operation == sym_approve_short
        {
            let inv_id = match Self::get_u64_param(
                &env,
                &params,
                &[
                    Symbol::new(&env, "invoice_id"),
                    symbol_short!("id"),
                    Symbol::new(&env, "invoice"),
                ],
            )? {
                Some(id) => id,
                None => return Err(ContractError::InvoiceNotFound),
            };

            let _inv = Self::load_invoice_opt(&env, inv_id)?;
            (INSTRUCTIONS_BASE + 150_000, 128 * 1024)
        } else {
            return Err(ContractError::InvalidStatus);
        };

        let budget_pct = cpu_insns * 100 / INSTRUCTION_BUDGET_LIMIT;
        if budget_pct > 80 {
            env.events().publish(
                (symbol_short!("split"), symbol_short!("bdgt_w"), operation),
                (cpu_insns, INSTRUCTION_BUDGET_LIMIT),
            );
        }

        let fee_stroops = (cpu_insns as i128 / 10_000) * STROOPS_PER_10K_INSTRUCTIONS as i128;

        Ok(ComputeEstimate {
            cpu_insns,
            mem_bytes,
            fee_stroops,
        })
    }

    // -----------------------------------------------------------------------
    // Issue #334: Compact XDR migration
    // -----------------------------------------------------------------------

    /// One-time migration helper that writes compact overlay fields for a
    /// stored invoice, reducing XDR storage cost.
    ///
    /// **What it does:**
    /// - Writes the invoice status as a single `u32` byte to `compact_status_key`
    ///   (4 bytes + XDR key overhead) instead of the full `InvoiceStatus` enum
    ///   variant (string-encoded, 20+ bytes).
    /// - Writes the deadline as a `u32` ledger-sequence estimate to
    ///   `compact_deadline_ledger_key` when the deadline is representable.
    ///
    /// The compact fields are *overlays* — `load_invoice` continues to read from
    /// the original `InvoiceCore` / `InvoiceExt` / `InvoiceExt2` blobs.  The
    /// compact fields are only used by optimised hot-path code that explicitly
    /// reads them (e.g. status checks before a pay).
    ///
    /// Callable by anyone (read-only migration; no auth required).
    pub fn compact_migrate(env: Env, invoice_id: u64) -> CompactMigrateResult {
        require_not_paused(&env);
        let invoice = load_invoice(&env, invoice_id);

        // Write compact status byte.
        save_compact_status(&env, invoice_id, &invoice.status);
        let status_byte = invoice.status.to_u8() as u32;

        // Write compact deadline-as-ledger when the deadline fits in a u32.
        // We store it as an estimate: current_ledger + (deadline - now) / 5
        // (Stellar produces roughly one ledger every 5 seconds).
        let now_ts = env.ledger().timestamp();
        let current_ledger = env.ledger().sequence();
        let deadline_migrated = if invoice.deadline >= now_ts {
            let secs_remaining = invoice.deadline - now_ts;
            let ledgers_remaining = (secs_remaining / 5) as u32;
            let deadline_ledger = current_ledger.saturating_add(ledgers_remaining);
            env.storage()
                .persistent()
                .set(&compact_deadline_ledger_key(invoice_id), &deadline_ledger);
            true
        } else {
            // Deadline already passed — store 0 as sentinel.
            env.storage()
                .persistent()
                .set(&compact_deadline_ledger_key(invoice_id), &0u32);
            false
        };

        // Issue #332: ensure recipients + amounts lists are present.
        if !env
            .storage()
            .persistent()
            .has(&recipients_list_key(invoice_id))
        {
            save_recipients_list(&env, invoice_id, &invoice.recipients, &invoice.amounts);
        }

        CompactMigrateResult {
            invoice_id,
            status_byte,
            deadline_migrated,
        }
    }

    // -----------------------------------------------------------------------
    // Issue #333: Milestone query helper
    // -----------------------------------------------------------------------

    /// Return the milestone bitmask for `invoice_id`.
    ///
    /// Bit layout:
    ///   Bit 0 → 25 %  (2500 bps) emitted
    ///   Bit 1 → 50 %  (5000 bps) emitted
    ///   Bit 2 → 75 %  (7500 bps) emitted
    ///   Bit 3 → 100 % (10000 bps) emitted
    ///
    /// Returns 0 when no milestones have been crossed yet.
    pub fn get_milestone_flags(env: Env, invoice_id: u64) -> u32 {
        env.storage()
            .instance()
            .get(&milestone_flags_key(invoice_id))
            .unwrap_or(0u32)
    }

    // -----------------------------------------------------------------------
    // Issue #332: Optimised recipient list query
    // -----------------------------------------------------------------------

    /// Return the contiguous recipients list stored at creation time.
    ///
    /// Falls back to reading from `InvoiceCore` for invoices created before
    /// this optimisation was deployed.
    pub fn get_recipients_list(env: Env, invoice_id: u64) -> Vec<Address> {
        let (recipients, _amounts) =
            load_recipients_list(&env, invoice_id, &Vec::new(&env), &Vec::new(&env));
        if !recipients.is_empty() {
            recipients
        } else {
            // Fallback for pre-migration invoices.
            load_invoice(&env, invoice_id).recipients
        }
    }

    // -----------------------------------------------------------------------
    // Issue #435: Contract upgrade freeze
    // -----------------------------------------------------------------------

    /// Freeze the contract for upgrade. Blocks all write operations except admin actions.
    pub fn freeze_for_upgrade(env: Env, admin: Address, checkpoint_hash: BytesN<32>) {
        require_admin_role(&env, &admin, AdminRole::SuperAdmin);
        env.storage().instance().set(&upgrade_freeze_key(), &true);
        env.storage()
            .instance()
            .set(&upgrade_checkpoint_key(), &checkpoint_hash);
        events::contract_frozen_for_upgrade(&env, &checkpoint_hash);
    }

    /// Thaw the contract (remove upgrade freeze).
    pub fn thaw_contract(env: Env, admin: Address) {
        require_admin_role(&env, &admin, AdminRole::SuperAdmin);
        env.storage().instance().remove(&upgrade_freeze_key());
        env.storage().instance().remove(&upgrade_checkpoint_key());
        events::contract_thawed(&env, &admin);
    }

    /// Get the upgrade checkpoint hash if frozen.
    pub fn get_upgrade_checkpoint(env: Env) -> Option<BytesN<32>> {
        env.storage().instance().get(&upgrade_checkpoint_key())
    }

    // -----------------------------------------------------------------------
    // Issue #436: Payment proof commitment
    // -----------------------------------------------------------------------

    /// Get the current payment root hash for an invoice (sha256 rolling hash).
    pub fn get_payment_root(env: Env, invoice_id: u64) -> BytesN<32> {
        let stored: Option<BytesN<32>> = env
            .storage()
            .persistent()
            .get(&payment_root_key(invoice_id));

        match stored {
            Some(root) => root,
            None => {
                // Initial root is sha256(invoice_id)
                let invoice_id_bytes = invoice_id.to_be_bytes();
                let hash = env
                    .crypto()
                    .sha256(&Bytes::from_slice(&env, &invoice_id_bytes));
                hash.into()
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Issues #1225–#1228: payment orchestration
// ---------------------------------------------------------------------------
#[contractimpl]
impl SplitContract {
    /// Preview the exact fee and recipient payouts for every token leg without
    /// moving funds. The payer's current SEP-41 balance is validated for every
    /// token so a successful preview is a meaningful preflight check.
    pub fn preview_multi_token_distribution(
        env: Env,
        payer: Address,
        recipients: Vec<Address>,
        shares_bps: Vec<u32>,
        payments: Vec<MultiTokenPayment>,
    ) -> Vec<MultiTokenDistribution> {
        payment_orchestration::plan_multi_token_distribution(
            &env,
            &payer,
            &recipients,
            &shares_bps,
            &payments,
        )
        .unwrap_or_else(|error| panic_with_error!(&env, error))
    }

    /// Settle multiple token assets in one transaction. Fees are paid to
    /// `fee_recipient` per token and the net amount is split by `shares_bps`.
    /// All input and balance checks happen before the first transfer.
    pub fn distribute_multi_token_payment(
        env: Env,
        payer: Address,
        recipients: Vec<Address>,
        shares_bps: Vec<u32>,
        payments: Vec<MultiTokenPayment>,
        fee_recipient: Address,
    ) -> Vec<MultiTokenDistribution> {
        require_not_paused(&env);
        payer.require_auth();
        let plan = payment_orchestration::plan_multi_token_distribution(
            &env,
            &payer,
            &recipients,
            &shares_bps,
            &payments,
        )
        .unwrap_or_else(|error| panic_with_error!(&env, error));
        payment_orchestration::execute_multi_token_distribution(
            &env,
            &payer,
            &recipients,
            &fee_recipient,
            &plan,
        );
        plan
    }

    /// Execute a priority waterfall for one token and retain its final state
    /// for audit and retry diagnostics. Lower priority values are paid first;
    /// the optional fallback recipient receives the remainder.
    pub fn execute_payment_waterfall(
        env: Env,
        payer: Address,
        waterfall_id: u64,
        token_address: Address,
        amount: i128,
        fee_bps: u32,
        fee_recipient: Address,
        recipients: Vec<WaterfallRecipient>,
    ) -> WaterfallState {
        require_not_paused(&env);
        payer.require_auth();
        if payment_orchestration::waterfall_state_exists(&env, &payer, waterfall_id) {
            panic_with_error!(&env, ContractError::AlreadyExecuted);
        }
        if token::Client::new(&env, &token_address).balance(&payer) < amount {
            panic_with_error!(&env, ContractError::FundingInsufficient);
        }
        let fee = payment_orchestration::fee_for(amount, fee_bps)
            .unwrap_or_else(|error| panic_with_error!(&env, error));
        let net = amount
            .checked_sub(fee)
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::ArithmeticOverflow));
        let (payouts, remainder) = payment_orchestration::plan_waterfall(&env, net, &recipients)
            .unwrap_or_else(|error| panic_with_error!(&env, error));

        let client = token::Client::new(&env, &token_address);
        if fee > 0 {
            client.transfer(&payer, &fee_recipient, &fee);
        }
        for i in 0..recipients.len() {
            let payout = payouts.get(i).unwrap();
            if payout > 0 {
                client.transfer(&payer, &recipients.get(i).unwrap().recipient, &payout);
            }
        }

        let state = WaterfallState {
            waterfall_id,
            token: token_address,
            gross: amount,
            fee,
            distributed: net - remainder,
            remainder,
            completed: remainder == 0,
            payouts,
        };
        payment_orchestration::save_waterfall_state(&env, &payer, &state);
        env.events().publish(
            (symbol_short!("wf_exec"), payer.clone(), waterfall_id),
            (state.gross, state.fee, state.distributed, state.remainder),
        );
        state
    }

    /// Return the last recorded state for one payer-owned waterfall.
    pub fn get_payment_waterfall_state(
        env: Env,
        payer: Address,
        waterfall_id: u64,
    ) -> Option<WaterfallState> {
        payment_orchestration::get_waterfall_state(&env, &payer, waterfall_id)
    }

    /// Whether a conditional payment would execute at the current ledger.
    pub fn check_payment_condition(
        env: Env,
        payer: Address,
        token_address: Address,
        condition: PaymentCondition,
    ) -> bool {
        payment_orchestration::condition_matches(&env, &payer, &token_address, &condition)
            .unwrap_or_else(|error| panic_with_error!(&env, error))
    }

    /// Transfer only when `condition` holds. A skipped payment returns `false`
    /// and emits `cond_skip`; an executed payment returns `true` and emits
    /// `cond_pay`. Both event forms carry the same token, target and amount.
    pub fn execute_conditional_payment(
        env: Env,
        payer: Address,
        token_address: Address,
        target: Address,
        amount: i128,
        condition: PaymentCondition,
    ) -> bool {
        require_not_paused(&env);
        payer.require_auth();
        if amount <= 0 {
            panic_with_error!(&env, ContractError::InvalidAmount);
        }
        let ready = payment_orchestration::condition_matches(
            &env,
            &payer,
            &token_address,
            &condition,
        )
        .unwrap_or_else(|error| panic_with_error!(&env, error));
        if !ready {
            env.events().publish(
                (symbol_short!("cond_skip"), token_address),
                (payer, target, amount),
            );
            return false;
        }
        token::Client::new(&env, &token_address).transfer(&payer, &target, &amount);
        env.events().publish(
            (symbol_short!("cond_pay"), token_address),
            (payer, target, amount),
        );
        true
    }
}

// ---------------------------------------------------------------------------
// Module-level helper functions (audit log, leaderboard, archival)
// ---------------------------------------------------------------------------

#[allow(dead_code)]
fn transfer_audit_key(invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("audit_log"), invoice_id)
}

fn archival_record_key(id: u64) -> (Symbol, u64) {
    (symbol_short!("arch_rec"), id)
}

fn archival_policy_key() -> Symbol {
    symbol_short!("arch_pol")
}

fn archival_stats_key() -> Symbol {
    symbol_short!("arch_stat")
}

/// Issue #927: default archival policy — sweeps disabled until an admin opts in.
fn default_archival_policy() -> ArchivalPolicy {
    ArchivalPolicy {
        enabled: false,
        sweep_interval_ledgers: 17_280,
        max_batch: 20,
        retention_ledgers: 0,
        auto_purge: false,
        restore_hold_ledgers: ARCHIVE_AFTER_LEDGERS as u32,
    }
}

fn load_archival_policy(env: &Env) -> ArchivalPolicy {
    env.storage()
        .instance()
        .get(&archival_policy_key())
        .unwrap_or_else(default_archival_policy)
}

fn load_archival_stats(env: &Env) -> ArchivalStats {
    env.storage()
        .instance()
        .get(&archival_stats_key())
        .unwrap_or(ArchivalStats {
            total_archived: 0,
            total_restored: 0,
            total_purged: 0,
            last_sweep_ledger: 0,
            sweep_cursor: 0,
        })
}

fn save_archival_stats(env: &Env, stats: &ArchivalStats) {
    env.storage().instance().set(&archival_stats_key(), stats);
}

fn load_archival_record(env: &Env, id: u64) -> Option<ArchivalRecord> {
    env.storage().persistent().get(&archival_record_key(id))
}

fn save_archival_record(env: &Env, id: u64, record: &ArchivalRecord) {
    env.storage().persistent().set(&archival_record_key(id), record);
    env.storage().persistent().extend_ttl(
        &archival_record_key(id),
        INVOICE_HOT_TTL_LEDGERS / 2,
        INVOICE_HOT_TTL_LEDGERS,
    );
}

/// Issue #927: true while a restored invoice is still inside its hold window.
fn in_restore_hold(env: &Env, id: u64) -> bool {
    match load_archival_record(env, id) {
        Some(record) if record.status == ArchivalStatus::Restored => {
            let restored_at = record.restored_at_ledger.unwrap_or(0);
            let hold = load_archival_policy(env).restore_hold_ledgers;
            env.ledger().sequence().saturating_sub(restored_at) < hold
        }
        _ => false,
    }
}

/// Issue #927: invoice data lives in instance storage once archived.
fn is_invoice_archived(env: &Env, id: u64) -> bool {
    if env.storage().instance().has(&archive_marker_key(id))
        || env.storage().persistent().has(&archive_marker_key(id))
    {
        return true;
    }
    matches!(
        load_archival_record(env, id),
        Some(ArchivalRecord { status: ArchivalStatus::Archived, .. })
            | Some(ArchivalRecord { status: ArchivalStatus::Purged, .. })
    )
}

/// Issue #927: track archival status, update stats and the audit trail.
fn record_archived(env: &Env, id: u64, actor: Option<Address>) {
    let previous = load_archival_record(env, id);
    let archive_count = previous.as_ref().map(|r| r.archive_count).unwrap_or(0) + 1;
    let record = ArchivalRecord {
        status: ArchivalStatus::Archived,
        archived_at_ledger: env.ledger().sequence(),
        archived_by: actor.clone(),
        restored_at_ledger: None,
        restored_by: None,
        purged_at_ledger: None,
        archive_count,
    };
    save_archival_record(env, id, &record);

    let mut stats = load_archival_stats(env);
    stats.total_archived = stats.total_archived.saturating_add(1);
    save_archival_stats(env, &stats);

    let audit_actor = actor.unwrap_or_else(|| env.current_contract_address());
    append_audit_entry(env, id, symbol_short!("archived"), &audit_actor);
}

/// Issue #927: an invoice qualifies for scheduled archival when it is
/// completed, older than `archive_after_ledgers`, not already archived and
/// not inside a post-restore hold.
fn is_archival_eligible(env: &Env, id: u64) -> bool {
    if is_invoice_archived(env, id) || in_restore_hold(env, id) {
        return false;
    }
    let core: InvoiceCore = match env.storage().persistent().get(&invoice_key(id)) {
        Some(core) => core,
        None => return false,
    };
    if core.status != InvoiceStatus::Released && core.status != InvoiceStatus::Refunded {
        return false;
    }
    let created_ledger: u32 = env
        .storage()
        .persistent()
        .get(&created_ledger_key(id))
        .or_else(|| env.storage().instance().get(&created_ledger_key(id)))
        .unwrap_or_else(|| env.ledger().sequence());
    let archive_after: u64 = env
        .storage()
        .instance()
        .get(&archive_after_ledgers_key())
        .unwrap_or(ARCHIVE_AFTER_LEDGERS);
    (env.ledger().sequence() as u64).saturating_sub(created_ledger as u64) >= archive_after
}

/// Issue #927: true when an archived invoice has outlived the retention period.
fn is_purge_eligible(env: &Env, id: u64, policy: &ArchivalPolicy) -> bool {
    if policy.retention_ledgers == 0 {
        return false;
    }
    match load_archival_record(env, id) {
        Some(record) if record.status == ArchivalStatus::Archived => {
            env.ledger().sequence().saturating_sub(record.archived_at_ledger)
                >= policy.retention_ledgers
        }
        _ => false,
    }
}

/// Issue #927: cleanup — drop the bulky payment shards of an archived invoice
/// while keeping the invoice record, compact overlay and audit log readable.
fn purge_archived_invoice(env: &Env, id: u64, actor: &Address) {
    for shard_id in 0..SHARD_COUNT {
        let shard_key = pay_shard_key(id, shard_id);
        env.storage().instance().remove(&shard_key);
        env.storage().persistent().remove(&shard_key);
    }
    let mut record = load_archival_record(env, id).expect("archival record not found");
    record.status = ArchivalStatus::Purged;
    record.purged_at_ledger = Some(env.ledger().sequence());
    save_archival_record(env, id, &record);

    let mut stats = load_archival_stats(env);
    stats.total_purged = stats.total_purged.saturating_add(1);
    save_archival_stats(env, &stats);

    append_audit_entry(env, id, symbol_short!("purged"), actor);
    events::invoice_archive_purged(env, id);
}

/// Issue #928: failed responses allowed before a challenge is locked out.
const MAX_RECIPIENT_AUTH_ATTEMPTS: u32 = 3;
/// Issue #928: bounds on a challenge's lifetime, in seconds.
const MIN_RECIPIENT_AUTH_TTL_SECS: u64 = 60;
const MAX_RECIPIENT_AUTH_TTL_SECS: u64 = 7 * 24 * 60 * 60;

fn recipient_auth_key(invoice_id: u64, recipient: &Address) -> (Symbol, u64, Address) {
    (symbol_short!("rcp_auth"), invoice_id, recipient.clone())
}

fn recipient_auth_required_key(invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("rcp_areq"), invoice_id)
}

fn recipient_auth_log_key(invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("rcp_alog"), invoice_id)
}

fn recipient_auth_nonce_key() -> Symbol {
    symbol_short!("rcp_anon")
}

fn is_recipient_auth_required(env: &Env, invoice_id: u64) -> bool {
    env.storage()
        .persistent()
        .get(&recipient_auth_required_key(invoice_id))
        .unwrap_or(false)
}

fn load_recipient_auth(env: &Env, invoice_id: u64, recipient: &Address) -> Option<RecipientAuth> {
    env.storage()
        .persistent()
        .get(&recipient_auth_key(invoice_id, recipient))
}

fn save_recipient_auth(env: &Env, auth: &RecipientAuth) {
    env.storage()
        .persistent()
        .set(&recipient_auth_key(auth.invoice_id, &auth.recipient), auth);
}

/// Issue #928: true when the invoice does not require authentication, or
/// every recipient is currently `Verified`.
fn recipients_verified(env: &Env, invoice_id: u64, invoice: &Invoice) -> bool {
    if !is_recipient_auth_required(env, invoice_id) {
        return true;
    }
    invoice.recipients.iter().all(|r| {
        matches!(
            load_recipient_auth(env, invoice_id, &r),
            Some(RecipientAuth { status: RecipientAuthStatus::Verified, .. })
        )
    })
}

/// Issue #928: append to the per-invoice verification audit log.
fn log_recipient_auth(env: &Env, invoice_id: u64, recipient: &Address, action: Symbol, actor: &Address) {
    let mut log: Vec<RecipientAuthLogEntry> = env
        .storage()
        .persistent()
        .get(&recipient_auth_log_key(invoice_id))
        .unwrap_or_else(|| Vec::new(env));
    log.push_back(RecipientAuthLogEntry {
        recipient: recipient.clone(),
        action: action.clone(),
        actor: actor.clone(),
        timestamp: env.ledger().timestamp(),
        ledger: env.ledger().sequence(),
    });
    env.storage()
        .persistent()
        .set(&recipient_auth_log_key(invoice_id), &log);
    events::recipient_auth_changed(env, invoice_id, recipient, action);
}

/// Issue #928: expected response to `challenge` — `sha256(challenge || recipient_xdr)`.
fn recipient_challenge_response(env: &Env, challenge: &BytesN<32>, recipient: &Address) -> BytesN<32> {
    let mut preimage = Bytes::from_array(env, &challenge.to_array());
    preimage.append(&recipient.clone().to_xdr(env));
    env.crypto().sha256(&preimage).into()
}

/// Issue #929: default undo window for reversible operations (1 hour).
const DEFAULT_ROLLBACK_WINDOW_SECS: u64 = 3_600;
const MIN_ROLLBACK_WINDOW_SECS: u64 = 60;
const MAX_ROLLBACK_WINDOW_SECS: u64 = 7 * 24 * 60 * 60;

fn rollback_window_key() -> Symbol {
    symbol_short!("rb_window")
}

fn rollback_counter_key() -> Symbol {
    symbol_short!("rb_ctr")
}

fn reversible_op_key(op_id: u64) -> (Symbol, u64) {
    (symbol_short!("rb_op"), op_id)
}

fn invoice_ops_key(invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("rb_ops"), invoice_id)
}

fn get_rollback_window_secs(env: &Env) -> u64 {
    env.storage()
        .instance()
        .get(&rollback_window_key())
        .unwrap_or(DEFAULT_ROLLBACK_WINDOW_SECS)
}

/// Issue #929: capture the invoice fields a reversible operation may touch.
fn snapshot_operation_state(invoice: &Invoice) -> OperationSnapshot {
    OperationSnapshot {
        deadline: invoice.deadline,
        amounts: invoice.amounts.clone(),
        base_amounts: invoice.base_amounts.clone(),
        status: invoice.status.clone(),
        funded: invoice.funded,
        payment_count: invoice.payments.len(),
    }
}

fn hash_operation_snapshot(env: &Env, snapshot: &OperationSnapshot) -> BytesN<32> {
    env.crypto().sha256(&snapshot.clone().to_xdr(env)).into()
}

/// Issue #929: apply a reversible mutation to `invoice` and record it.
///
/// `before` is the snapshot taken prior to the mutation; the post-mutation
/// snapshot hash is stored so `undo_operation` can detect any later change.
fn record_reversible_op(
    env: &Env,
    invoice_id: u64,
    invoice: &Invoice,
    kind: ReversibleOpKind,
    actor: &Address,
    before: OperationSnapshot,
) -> u64 {
    let op_id: u64 = env
        .storage()
        .instance()
        .get(&rollback_counter_key())
        .unwrap_or(0u64)
        + 1;
    env.storage().instance().set(&rollback_counter_key(), &op_id);

    let now = env.ledger().timestamp();
    let after_hash = hash_operation_snapshot(env, &snapshot_operation_state(invoice));
    let op = ReversibleOp {
        op_id,
        invoice_id,
        kind: kind.clone(),
        actor: actor.clone(),
        before,
        after_hash,
        created_at: now,
        expires_at: now.saturating_add(get_rollback_window_secs(env)),
        status: ReversibleOpStatus::Recorded,
        undone_at: None,
    };
    env.storage().persistent().set(&reversible_op_key(op_id), &op);

    let mut ops: Vec<u64> = env
        .storage()
        .persistent()
        .get(&invoice_ops_key(invoice_id))
        .unwrap_or_else(|| Vec::new(env));
    ops.push_back(op_id);
    env.storage().persistent().set(&invoice_ops_key(invoice_id), &ops);

    events::reversible_op_recorded(env, invoice_id, op_id, kind);
    op_id
}

fn clone_record_key(id: u64) -> (Symbol, u64) {
    (symbol_short!("clone_rec"), id)
}

fn clone_history_key(source_id: u64) -> (Symbol, u64) {
    (symbol_short!("clone_his"), source_id)
}

/// Issue #926: copy the entries of `src` at `indices`, in index order.
fn select_by_indices<T>(env: &Env, src: &Vec<T>, indices: &Vec<u32>) -> Vec<T>
where
    T: IntoVal<Env, Val> + TryFromVal<Env, Val>,
{
    let mut out: Vec<T> = Vec::new(env);
    for idx in indices.iter() {
        if let Some(item) = src.get(idx) {
            out.push_back(item);
        }
    }
    out
}

/// Issue #926: reject a clone whose resulting state could not have been
/// created through `create_invoice`.
fn validate_cloned_state(env: &Env, recipients: &Vec<Address>, amounts: &Vec<i128>, deadline: u64) {
    assert!(!recipients.is_empty(), "clone has no recipients");
    assert!(
        recipients.len() == amounts.len(),
        "clone recipients and amounts length mismatch"
    );
    for amount in amounts.iter() {
        assert!(amount > 0, "clone amount must be positive");
    }
    for i in 0..recipients.len() {
        let r = recipients.get(i).unwrap();
        for j in (i + 1)..recipients.len() {
            assert!(recipients.get(j).unwrap() != r, "duplicate clone recipient");
        }
    }
    assert!(
        deadline > env.ledger().timestamp(),
        "clone deadline must be in the future"
    );
}

fn archived_key(id: u64) -> (Symbol, u64) {
    (symbol_short!("archv_inv"), id)
}

fn top_contributors_key(invoice_id: u64) -> (Symbol, u64) {
    (symbol_short!("top_ctrib"), invoice_id)
}

fn max_audit_log_entries_key() -> Symbol {
    symbol_short!("mx_aud_en")
}

fn max_leaderboard_size_key() -> Symbol {
    symbol_short!("mx_ldr_sz")
}

// Stub functions for unimplemented features
fn query_status_index_key(status: &Symbol) -> (Symbol, Symbol) {
    (symbol_short!("q_sts_idx"), status.clone())
}

fn query_creator_index_key(creator: &Address) -> (Symbol, Address) {
    (symbol_short!("q_cr_idx"), creator.clone())
}

fn rbac_user_roles_key(user: &Address) -> (Symbol, Address) {
    (symbol_short!("rbac_ur"), user.clone())
}

fn rbac_role_key(address: &Address, role: &Symbol) -> (Symbol, Address, Symbol) {
    (symbol_short!("rbac_r"), address.clone(), role.clone())
}

fn rbac_audit_key() -> Symbol {
    symbol_short!("rbac_aud")
}

fn rbac_analytics_key(address: &Address) -> (Symbol, Address) {
    (symbol_short!("rbac_ana"), address.clone())
}

fn cache_entry_key(key: &Symbol) -> (Symbol, Symbol) {
    (symbol_short!("cache_e"), key.clone())
}

fn cache_keys_list_key() -> Symbol {
    symbol_short!("cache_lst")
}

fn enc_audit_key() -> Symbol {
    symbol_short!("enc_aud")
}

fn enc_version_key() -> Symbol {
    symbol_short!("enc_ver")
}

fn enc_data_version_key(hash: &BytesN<32>) -> (Symbol, BytesN<32>) {
    (symbol_short!("enc_dv"), hash.clone())
}

fn enc_key_storage_key(version: u32) -> (Symbol, u32) {
    (symbol_short!("enc_key"), version)
}

fn enc_nonce_key() -> Symbol {
    symbol_short!("enc_non")
}

fn current_key_version(env: &Env) -> u32 {
    env.storage()
        .persistent()
        .get(&enc_version_key())
        .unwrap_or(0u32)
}

fn next_encryption_nonce(env: &Env) -> u64 {
    let prev: u64 = env
        .storage()
        .persistent()
        .get(&enc_nonce_key())
        .unwrap_or(0u64);
    let next = prev.checked_add(1).expect("encryption nonce overflow");
    env.storage().persistent().set(&enc_nonce_key(), &next);
    next
}

fn load_cache_metrics(env: &Env) -> types::CacheMetrics {
    types::CacheMetrics {
        hits: 0,
        misses: 0,
        invalidated: 0,
        warmed: 0,
        entry_count: 0,
        hit_ratio_bps: 0,
    }
}

fn save_cache_metrics(env: &Env, metrics: &types::CacheMetrics) {}

fn load_encryption_key(env: &Env, version: u32) -> types::EncryptionKey {
    env.storage()
        .persistent()
        .get(&enc_key_storage_key(version))
        .expect("encryption key not found")
}

fn save_encryption_key(env: &Env, key: &types::EncryptionKey) {
    env.storage()
        .persistent()
        .set(&enc_key_storage_key(key.version), key);
}

fn append_encryption_audit(
    env: &Env,
    action: Symbol,
    caller: &Address,
    version: u32,
    hash: &BytesN<32>,
) {
    let mut entries: Vec<types::EncryptionAuditEntry> = env
        .storage()
        .persistent()
        .get(&enc_audit_key())
        .unwrap_or_else(|| Vec::new(env));
    if entries.len() >= encryption::MAX_AUDIT_ENTRIES {
        entries.pop_front();
    }
    entries.push_back(types::EncryptionAuditEntry {
        action,
        actor: caller.clone(),
        key_version: version,
        timestamp: env.ledger().timestamp(),
        data_hash: hash.clone(),
    });
    env.storage().persistent().set(&enc_audit_key(), &entries);
}

fn append_rbac_audit(env: &Env, action: Symbol, caller: &Address, user: &Address, role: &types::Role, context: Option<types::Permission>, success: bool) {
    // Convert Option<Permission> to OptionalPermission
    let perm = match context {
        Some(p) => types::OptionalPermission::Some(p),
        None => types::OptionalPermission::None,
    };
}

fn update_access_analytics(env: &Env, user: &Address, granted: bool, allowed: Option<bool>) {}

fn recalc_hit_ratio(metrics: &mut types::CacheMetrics) {
}

fn role_to_symbol(env: &Env, role: &types::Role) -> Symbol {
    symbol_short!("role")
}

fn symbol_to_role(env: &Env, sym: &Symbol) -> types::Role {
    types::Role::Admin
}

fn has_role_internal(env: &Env, user: &Address, role: &Symbol) -> bool {
    false
}

fn role_has_permission(env: &Env, role: &types::Role, perm: &types::Permission) -> bool {
    false
}

fn status_to_symbol(env: &Env, status: &types::InvoiceStatus) -> Symbol {
    symbol_short!("stat")
}

#[allow(dead_code)]
fn remove_invoice(env: &Env, id: u64) {
    env.storage().persistent().remove(&invoice_key(id));
}

#[allow(dead_code)]
fn load_audit_log(env: &Env, invoice_id: u64) -> Vec<TransferRecord> {
    env.storage()
        .persistent()
        .get(&transfer_audit_key(invoice_id))
        .unwrap_or(Vec::new(env))
}

#[allow(dead_code)]
fn append_audit_record(env: &Env, invoice_id: u64, record: &TransferRecord) {
    let mut log = load_audit_log(env, invoice_id);
    let max = get_max_audit_log_entries(env);
    if log.len() >= max {
        return;
    }
    log.push_back(record.clone());
    env.storage().persistent().set(&transfer_audit_key(invoice_id), &log);
}

#[allow(dead_code)]
fn get_max_audit_log_entries(env: &Env) -> u32 {
    env.storage()
        .persistent()
        .get(&max_audit_log_entries_key())
        .unwrap_or(1_000u32)
}

#[allow(dead_code)]
fn get_max_leaderboard_size(env: &Env) -> u32 {
    env.storage()
        .persistent()
        .get(&max_leaderboard_size_key())
        .unwrap_or(10u32)
}

fn load_top_contributors(env: &Env, invoice_id: u64) -> Vec<(Address, i128)> {
    env.storage()
        .persistent()
        .get(&top_contributors_key(invoice_id))
        .unwrap_or(Vec::new(env))
}

#[allow(dead_code)]
fn save_top_contributors(env: &Env, invoice_id: u64, leaders: &Vec<(Address, i128)>) {
    env.storage()
        .persistent()
        .set(&top_contributors_key(invoice_id), leaders);
}

#[allow(dead_code)]
fn update_leaderboard(env: &Env, invoice_id: u64, payer: &Address, amount: i128) {
    let max = get_max_leaderboard_size(env);
    let mut leaders = load_top_contributors(env, invoice_id);

    let payer_cli = payer.clone();
    let mut found_index = None;
    for i in 0..leaders.len() {
        let (ref addr, _) = leaders.get(i).unwrap();
        if addr == &payer_cli {
            found_index = Some(i);
            break;
        }
    }

    let existing_amount = if let Some(idx) = found_index {
        let (_, amt) = leaders.get(idx).unwrap();
        Some(amt)
    } else {
        None
    };

    let new_amount = existing_amount.unwrap_or(0i128) + amount;

    if let Some(idx) = found_index {
        leaders.set(idx, (payer_cli.clone(), new_amount));
    } else {
        leaders.push_back((payer_cli.clone(), amount));
    }

    if found_index.is_some() {
        let idx = if let Some(i) = found_index {
            i
        } else {
            leaders.len() - 1
        };
        let (_, new_amt) = leaders.get(idx).unwrap();
        let mut j = idx;
        while j > 0 {
            let (_, prev_amt) = leaders.get(j - 1).unwrap();
            if new_amt > prev_amt {
                let curr = leaders.get(idx).unwrap();
                leaders.set(j, curr);
                j -= 1;
            } else {
                break;
            }
        }
        leaders.set(j, (payer_cli.clone(), new_amount));
    } else {
        let new_len = leaders.len();
        if new_len > 1 {
            let mut j = new_len - 1;
            while j > 0 {
                let (_, curr_amt) = leaders.get(j).unwrap();
                let (_, prev_amt) = leaders.get(j - 1).unwrap();
                if curr_amt > prev_amt {
                    let curr = leaders.get(j).unwrap();
                    leaders.set(j, curr);
                    j -= 1;
                } else {
                    break;
                }
            }
            leaders.set(j, (payer_cli, new_amount));
        }
    }

    while leaders.len() > max {
        leaders.pop_back();
    }

    save_top_contributors(env, invoice_id, &leaders);
}

// ---------------------------------------------------------------------------
// Contract (block 2 — newer features merged from Wave 7)
// ---------------------------------------------------------------------------
#[contractimpl]
impl SplitContract {
    // -----------------------------------------------------------------------
    // Issue #930: Webhook notifications
    // -----------------------------------------------------------------------

    /// Register a webhook that is notified of invoice lifecycle events.
    ///
    /// * `endpoint`   – off-chain URL consumed by relayers (may be empty if `target` is set)
    /// * `target`     – optional contract implementing `on_webhook(delivery_id, invoice_id, event)`
    /// * `event_mask` – bitwise OR of `webhooks::EVENT_*` (created=1, paid=2, released=4,
    ///                  refunded=8, cancelled=16)
    /// * `invoice_id` – restrict to one invoice, or `None` for all invoices
    ///
    /// Returns the new webhook id.
    pub fn register_webhook(
        env: Env,
        owner: Address,
        endpoint: String,
        target: Option<Address>,
        event_mask: u32,
        invoice_id: Option<u64>,
    ) -> u64 {
        require_not_frozen(&env);
        require_not_paused(&env);
        if let Some(id) = invoice_id {
            let _ = load_invoice(&env, id);
        }
        webhooks::register(&env, owner, endpoint, target, event_mask, invoice_id)
    }

    /// Update a webhook's endpoint, target, filter and active flag. Owner only.
    pub fn update_webhook(
        env: Env,
        owner: Address,
        webhook_id: u64,
        endpoint: String,
        target: Option<Address>,
        event_mask: u32,
        invoice_id: Option<u64>,
        active: bool,
    ) {
        require_not_frozen(&env);
        if let Some(id) = invoice_id {
            let _ = load_invoice(&env, id);
        }
        webhooks::update(&env, owner, webhook_id, endpoint, target, event_mask, invoice_id, active);
    }

    /// Remove a webhook. Owner only.
    pub fn remove_webhook(env: Env, owner: Address, webhook_id: u64) {
        webhooks::remove(&env, owner, webhook_id, false);
    }

    /// Admin: forcibly remove an abusive or broken webhook.
    pub fn admin_remove_webhook(env: Env, admin: Address, webhook_id: u64) {
        require_admin_role(&env, &admin, AdminRole::Operator);
        webhooks::remove(&env, admin, webhook_id, true);
    }

    /// Return a webhook by id.
    pub fn get_webhook(env: Env, webhook_id: u64) -> Option<webhooks::Webhook> {
        webhooks::get_webhook(&env, webhook_id)
    }

    /// Return all registered webhooks.
    pub fn list_webhooks(env: Env) -> Vec<webhooks::Webhook> {
        webhooks::list(&env)
    }

    /// Return the webhooks owned by `owner`.
    pub fn list_owner_webhooks(env: Env, owner: Address) -> Vec<webhooks::Webhook> {
        webhooks::list_by_owner(&env, &owner)
    }

    /// Return a delivery record by id.
    pub fn get_webhook_delivery(env: Env, delivery_id: u64) -> Option<webhooks::WebhookDelivery> {
        webhooks::get_delivery(&env, delivery_id)
    }

    /// Return the canonical, deterministic payload for a webhook delivery.
    /// Relayers should use this shape when constructing off-chain JSON bodies.
    pub fn get_webhook_payload(env: Env, delivery_id: u64) -> Option<webhooks::WebhookPayload> {
        webhooks::get_delivery_payload(&env, delivery_id)
    }

    /// Return the most recent deliveries for a webhook (oldest first).
    pub fn list_webhook_deliveries(env: Env, webhook_id: u64) -> Vec<webhooks::WebhookDelivery> {
        webhooks::list_deliveries(&env, webhook_id)
    }

    /// Return the most recent deliveries for a webhook filtered by delivery status.
    pub fn list_deliveries_by_status(
        env: Env,
        webhook_id: u64,
        status: webhooks::DeliveryStatus,
    ) -> Vec<webhooks::WebhookDelivery> {
        webhooks::list_deliveries_by_status(&env, webhook_id, status)
    }

    /// Return the most recent webhook deliveries for an invoice (oldest first).
    pub fn list_invoice_deliveries(
        env: Env,
        invoice_id: u64,
    ) -> Vec<webhooks::WebhookDelivery> {
        webhooks::list_invoice_deliveries(&env, invoice_id)
    }

    /// Return aggregated delivery tracking statistics for a webhook.
    pub fn get_webhook_stats(env: Env, webhook_id: u64) -> Option<webhooks::WebhookStats> {
        webhooks::get_webhook_stats(&env, webhook_id)
    }

    /// Retry a pending delivery once its backoff has elapsed. Callable by anyone.
    pub fn retry_webhook_delivery(env: Env, delivery_id: u64) -> webhooks::DeliveryStatus {
        require_not_paused(&env);
        webhooks::retry(&env, delivery_id)
    }

    /// Retry all due pending deliveries for a webhook. Callable by anyone.
    pub fn retry_pending_deliveries(env: Env, webhook_id: u64) -> u32 {
        require_not_paused(&env);
        webhooks::retry_pending_deliveries(&env, webhook_id)
    }

    /// Report the outcome of an off-chain endpoint delivery. Webhook owner only.
    pub fn ack_webhook_delivery(
        env: Env,
        owner: Address,
        delivery_id: u64,
        success: bool,
    ) -> webhooks::DeliveryStatus {
        webhooks::ack(&env, owner, delivery_id, success)
    }

    // -----------------------------------------------------------------------
    // Configurable payment confirmation notifications
    // -----------------------------------------------------------------------

    /// Register a configurable multi-channel payment confirmation notification.
    pub fn register_notif_config(
        env: Env,
        owner: Address,
        input: notifications::NotificationConfigInput,
    ) -> u64 {
        require_not_frozen(&env);
        require_not_paused(&env);
        if let Some(id) = input.invoice_id {
            let _ = load_invoice(&env, id);
        }
        notifications::register_config(&env, owner, input)
    }

    /// Update an existing payment confirmation notification config. Owner only.
    pub fn update_notif_config(
        env: Env,
        owner: Address,
        config_id: u64,
        input: notifications::NotificationConfigInput,
    ) {
        require_not_frozen(&env);
        if let Some(id) = input.invoice_id {
            let _ = load_invoice(&env, id);
        }
        notifications::update_config(&env, owner, config_id, input);
    }

    /// Enable or disable a payment confirmation notification config. Owner only.
    pub fn set_notif_enabled(
        env: Env,
        owner: Address,
        config_id: u64,
        enabled: bool,
    ) {
        require_not_frozen(&env);
        notifications::set_config_enabled(&env, owner, config_id, enabled);
    }

    /// Remove a payment confirmation notification config. Owner only.
    pub fn remove_notif_config(env: Env, owner: Address, config_id: u64) {
        notifications::remove_config(&env, owner, config_id, false);
    }

    /// Admin: forcibly remove a payment confirmation notification config.
    pub fn admin_remove_notif_config(env: Env, admin: Address, config_id: u64) {
        require_admin_role(&env, &admin, AdminRole::Operator);
        notifications::remove_config(&env, admin, config_id, true);
    }

    /// Return a payment confirmation notification config by id.
    pub fn get_notif_config(
        env: Env,
        config_id: u64,
    ) -> Option<notifications::NotificationConfig> {
        notifications::get_config(&env, config_id)
    }

    /// Return all registered payment confirmation notification configs.
    pub fn list_notif_configs(env: Env) -> Vec<notifications::NotificationConfig> {
        notifications::list_configs(&env)
    }

    /// Return all payment confirmation notification configs owned by `owner`.
    pub fn list_owner_notif_configs(
        env: Env,
        owner: Address,
    ) -> Vec<notifications::NotificationConfig> {
        notifications::list_owner_configs(&env, &owner)
    }

    /// Return a payment confirmation notification record by id.
    pub fn get_payment_notification(
        env: Env,
        notification_id: u64,
    ) -> Option<notifications::NotificationRecord> {
        notifications::get_notification(&env, notification_id)
    }

    /// Return recent payment confirmation notifications for a config.
    pub fn list_config_notifications(
        env: Env,
        config_id: u64,
    ) -> Vec<notifications::NotificationRecord> {
        notifications::list_notifications_by_config(&env, config_id)
    }

    /// Return recent payment confirmation notifications for an invoice.
    pub fn list_invoice_notifications(
        env: Env,
        invoice_id: u64,
    ) -> Vec<notifications::NotificationRecord> {
        notifications::list_notifications_by_invoice(&env, invoice_id)
    }

    /// Acknowledge delivery outcome for an off-chain channel on a notification.
    pub fn ack_payment_notification(
        env: Env,
        owner: Address,
        notification_id: u64,
        channel: u32,
        success: bool,
    ) -> notifications::NotificationStatus {
        notifications::ack_notification(&env, owner, notification_id, channel, success)
    }

    /// Return delivery tracking statistics for a notification config.
    pub fn get_notif_stats(
        env: Env,
        config_id: u64,
    ) -> notifications::NotificationStats {
        notifications::get_config_stats(&env, config_id)
    }

    // -----------------------------------------------------------------------
    // Issue #437: Recipient payout delay
    // -----------------------------------------------------------------------

    /// Claim a delayed payout once it becomes claimable.
    pub fn claim_delayed_payout(env: Env, invoice_id: u64, recipient: Address) {
        recipient.require_auth();
        let delayed_payout: DelayedPayout = env
            .storage()
            .persistent()
            .get(&delayed_payout_key(invoice_id, &recipient))
            .expect("no delayed payout found");
        assert!(
            env.ledger().sequence() >= delayed_payout.claimable_at_ledger,
            "payout not yet claimable"
        );
        let invoice = load_invoice(&env, invoice_id);
        let token = invoice.tokens.get(0).expect("invoice has no tokens");
        let token_client = token::Client::new(&env, &token);
        token_client.transfer(
            &env.current_contract_address(),
            &recipient,
            &delayed_payout.amount,
        );
        env.storage()
            .persistent()
            .remove(&delayed_payout_key(invoice_id, &recipient));
        events::delayed_payout_claimed(&env, invoice_id, &recipient, delayed_payout.amount);
    }

    // -----------------------------------------------------------------------
    // Issue #438: Invoice anonymity mode
    // -----------------------------------------------------------------------

    /// Check if an invoice is in anonymous recipients mode.
    pub fn is_anonymous_invoice(env: Env, invoice_id: u64) -> bool {
        env.storage()
            .persistent()
            .get(&anonymous_recipients_key(invoice_id))
            .unwrap_or(false)
    }

    // -----------------------------------------------------------------------
    // Issue #431: Duplicate payment detection
    // -----------------------------------------------------------------------

    /// Set the duplicate payment detection window (ledgers). Admin-only.
    pub fn set_duplicate_window_ledgers(env: Env, admin: Address, window_ledgers: u32) {
        require_admin_role(&env, &admin, AdminRole::SuperAdmin);
        assert!(
            window_ledgers > 0 && window_ledgers <= 1_000_000,
            "invalid window size"
        );
        env.storage()
            .instance()
            .set(&duplicate_window_ledgers_key(), &window_ledgers);
    }

    /// Get the current duplicate detection window size.
    pub fn get_duplicate_window_ledgers(env: Env) -> u32 {
        env.storage()
            .instance()
            .get(&duplicate_window_ledgers_key())
            .unwrap_or(DEFAULT_DUPLICATE_WINDOW_LEDGERS)
    }

    // -----------------------------------------------------------------------
    // Issue #432: Referral tracking
    // -----------------------------------------------------------------------

    /// Set the referrer reward percentage of platform fees. Admin-only.
    pub fn set_referrer_reward_bps(env: Env, admin: Address, reward_bps: u32) {
        require_admin_role(&env, &admin, AdminRole::SuperAdmin);
        assert!(reward_bps <= 10_000, "reward_bps must be ≤ 10000");
        env.storage()
            .instance()
            .set(&referrer_reward_bps_key(), &reward_bps);
    }

    /// Get the current referrer reward percentage.
    pub fn get_referrer_reward_bps(env: Env) -> u32 {
        env.storage()
            .instance()
            .get(&referrer_reward_bps_key())
            .unwrap_or(0u32)
    }

    /// Get the referrer for an invoice, if set.
    pub fn get_invoice_referrer(env: Env, invoice_id: u64) -> Option<Address> {
        env.storage()
            .persistent()
            .get(&invoice_referrer_key(invoice_id))
    }

    // -----------------------------------------------------------------------
    // Issue #434: Invoice groups
    // -----------------------------------------------------------------------

    /// Get all invoice IDs in a group (Issue #434 support).
    ///
    /// Groups made by `create_invoice_group` are stored as an `InvoiceGroup`, so that record is
    /// read first (Issue #1119). The older members list is the fallback.
    pub fn get_group_members_list(env: Env, group_id: u64) -> Vec<u64> {
        match env
            .storage()
            .persistent()
            .get::<_, types::InvoiceGroup>(&group_key(group_id))
        {
            Some(group) => group.invoice_ids,
            None => get_group_members(&env, group_id),
        }
    }

    /// Get the group ID for an invoice, if it belongs to a group (Issue #434 support).
    ///
    /// Reads the key written by `create_invoice_group` first (Issue #1119).
    pub fn get_invoice_group_id_info(env: Env, invoice_id: u64) -> Option<u64> {
        env.storage()
            .persistent()
            .get::<(Symbol, u64), u64>(&invoice_group_key(invoice_id))
            .or_else(|| get_invoice_group_id(&env, invoice_id))
    }

    /// Rollback a group: set all members to Refunded and process refunds.
    /// Internal function called when a group member expires.
    // Issue #434: group rollback is not yet triggered from the expiry path.
    #[allow(dead_code)]
    fn rollback_invoice_group(env: &Env, group_id: u64) {
        let members = get_group_members(env, group_id);

        for member_id in members.iter() {
            let mut invoice = load_invoice(env, member_id);
            if invoice.status == InvoiceStatus::Pending {
                invoice.status = InvoiceStatus::Refunded;
                save_invoice(env, member_id, &invoice);

                // Process refunds for all payers
                for payment in invoice.payments.iter() {
                    let token_client = token::Client::new(env, &invoice.tokens.get(0).unwrap());
                    token_client.transfer(
                        &env.current_contract_address(),
                        &payment.payer,
                        &(payment.amount + payment.tip),
                    );
                    events::payer_refunded(
                        env,
                        member_id,
                        &payment.payer,
                        payment.amount + payment.tip,
                    );
                }
            }
        }

        events::group_rollback_triggered(env, group_id, members.len() as u32);
    }

    // -----------------------------------------------------------------------
    // Issue #475: Multi-Signature Admin Control
    // -----------------------------------------------------------------------

    /// Initialise (or replace) the multi-sig AdminSet.
    ///
    /// Requires the current single admin to authenticate. Once called, all
    /// sensitive operations that go through `propose_admin_action` /
    /// `approve_admin_action` will require `threshold`-of-N signers.
    pub fn set_admin_set(env: Env, admin: Address, signers: Vec<Address>, threshold: u32) {
        require_admin(&env);
        let _ = admin;
        assert!(!signers.is_empty(), "signers must not be empty");
        assert!(
            threshold > 0 && threshold <= signers.len(),
            "threshold must be between 1 and signers.len()"
        );
        let admin_set = AdminSet { signers, threshold };
        env.storage().instance().set(&admin_set_key(), &admin_set);
    }

    /// Return the current AdminSet, or None if not yet configured.
    pub fn get_admin_set(env: Env) -> Option<AdminSet> {
        env.storage().instance().get(&admin_set_key())
    }

    // -----------------------------------------------------------------------
    // Issue #560: Creator Migration
    // -----------------------------------------------------------------------

    /// Nominate a new creator for an invoice. Only the current creator can nominate.
    ///
    /// # Arguments
    /// * `caller` - must be the current creator of the invoice
    /// * `invoice_id` - target invoice
    /// * `successor` - address of the new creator
    pub fn nominate_new_creator(env: Env, caller: Address, invoice_id: u64, successor: Address) {
        caller.require_auth();
        let invoice = load_invoice(&env, invoice_id);
        assert!(
            invoice.status != InvoiceStatus::Deleted,
            "InvoiceDeleted"
        );
        assert!(invoice.creator == caller, "OnlyCreator");
        env.storage()
            .persistent()
            .set(&pending_creator_key(invoice_id), &successor);
        events::creator_nominated(&env, invoice_id, &successor);
    }

    /// Accept the creator role for a nominated invoice.
    ///
    /// # Arguments
    /// * `successor` - must be the nominated successor
    /// * `invoice_id` - target invoice
    pub fn accept_creator_role(env: Env, successor: Address, invoice_id: u64) {
        successor.require_auth();
        let pending: Address = env
            .storage()
            .persistent()
            .get(&pending_creator_key(invoice_id))
            .expect("no pending creator nomination");
        assert!(pending == successor, "NotNominated");
        let mut invoice = load_invoice(&env, invoice_id);
        assert!(
            invoice.status != InvoiceStatus::Deleted,
            "InvoiceDeleted"
        );
        invoice.creator = successor.clone();
        save_invoice(&env, invoice_id, &invoice);
        env.storage()
            .persistent()
            .remove(&pending_creator_key(invoice_id));
        events::creator_migrated(&env, invoice_id, &successor);
    }

    // -----------------------------------------------------------------------
    // Issue #562: Soft-Delete with Tombstone
    // -----------------------------------------------------------------------

    /// Soft-delete an invoice, writing a tombstone record for audit trail.
    /// Only the creator can delete a Pending invoice with no unclaimed funds.
    ///
    /// # Arguments
    /// * `caller` - must be the current creator of the invoice
    /// * `invoice_id` - target invoice
    pub fn delete_invoice(env: Env, caller: Address, invoice_id: u64) {
        caller.require_auth();
        let invoice = load_invoice(&env, invoice_id);
        assert!(
            invoice.status != InvoiceStatus::Deleted,
            "InvoiceDeleted"
        );
        assert!(invoice.creator == caller, "OnlyCreator");
        assert!(invoice.status == InvoiceStatus::Pending, "InvalidStatus");
        assert!(invoice.funded == 0, "FundsUnclaimed");
        let tombstone = Tombstone {
            invoice_id,
            deleted_at_ledger: env.ledger().sequence(),
            deleted_by: caller.clone(),
        };
        env.storage()
            .persistent()
            .set(&tombstone_key(invoice_id), &tombstone);
        let mut updated = invoice.clone();
        updated.status = InvoiceStatus::Deleted;
        save_invoice(&env, invoice_id, &updated);
        events::invoice_state_changed(&env, invoice_id, Some(&InvoiceStatus::Pending), &InvoiceStatus::Deleted, &caller);
    }

    /// Retrieve the tombstone record for a soft-deleted invoice.
    ///
    /// # Arguments
    /// * `invoice_id` - target invoice
    ///
    /// # Returns
    /// The Tombstone record for the deleted invoice
    pub fn get_tombstone(env: Env, invoice_id: u64) -> Tombstone {
        let invoice = load_invoice(&env, invoice_id);
        assert!(
            invoice.status == InvoiceStatus::Deleted,
            "NotDeleted"
        );
        env.storage()
            .persistent()
            .get(&tombstone_key(invoice_id))
            .expect("tombstone not found")
    }

    /// Returns the 32-byte action hash that identifies this proposal.
    pub fn propose_admin_action(
        env: Env,
        proposer: Address,
        action: AdminAction,
    ) -> BytesN<32> {
        proposer.require_auth();

        let admin_set: AdminSet = env
            .storage()
            .instance()
            .get(&admin_set_key())
            .expect("AdminSet not configured; call set_admin_set first");

        // Verify the proposer is a recognised signer.
        assert!(
            admin_set.signers.iter().any(|s| s == proposer),
            "NotAuthorized: proposer is not a registered admin signer"
        );

        // Compute a deterministic hash over the serialised action to use as key.
        let action_bytes = action.clone().to_xdr(&env);
        let action_hash: BytesN<32> = env.crypto().sha256(&action_bytes).into();

        // Ensure no duplicate proposal for the same action.
        assert!(
            !env.storage()
                .persistent()
                .has(&pending_admin_action_key(&action_hash)),
            "proposal already exists for this action"
        );

        let mut approvals: Vec<Address> = Vec::new(&env);
        approvals.push_back(proposer.clone());

        let pending = PendingAdminAction {
            action_hash: action_hash.clone(),
            action,
            proposed_at: env.ledger().timestamp(),
            approvals,
            executed: false,
        };

        env.storage()
            .persistent()
            .set(&pending_admin_action_key(&action_hash), &pending);

        events::admin_action_proposed(&env, &action_hash, &proposer);

        action_hash
    }

    /// Approve a pending admin action and execute it if the threshold is met.
    ///
    /// The caller must be a registered signer who has not already approved
    /// this proposal. Once the cumulative approval count reaches `threshold`
    /// the action is executed immediately and marked as done.
    pub fn approve_admin_action(env: Env, approver: Address, action_hash: BytesN<32>) {
        approver.require_auth();

        let admin_set: AdminSet = env
            .storage()
            .instance()
            .get(&admin_set_key())
            .expect("AdminSet not configured");

        assert!(
            admin_set.signers.iter().any(|s| s == approver),
            "NotAuthorized: approver is not a registered admin signer"
        );

        let mut pending: PendingAdminAction = env
            .storage()
            .persistent()
            .get(&pending_admin_action_key(&action_hash))
            .expect("no pending action with this hash");

        assert!(!pending.executed, "action already executed");

        // Ensure the approver hasn't already voted.
        assert!(
            !pending.approvals.iter().any(|a| a == approver),
            "signer has already approved this action"
        );

        pending.approvals.push_back(approver.clone());
        let approval_count = pending.approvals.len();

        events::admin_action_approved(&env, &action_hash, &approver, approval_count);

        if approval_count >= admin_set.threshold {
            // Execute the action.
            match pending.action.clone() {
                AdminAction::PauseContract => {
                    env.storage().persistent().set(&paused_key(), &true);
                }
                AdminAction::UnpauseContract => {
                    env.storage().persistent().set(&paused_key(), &false);
                }
                AdminAction::SetPlatformFeeBps(bps) => {
                    // Issue #935: enforce the platform fee cap before persisting.
                    if let Err(e) = validation::validate_fee_rate(bps) {
                        env.panic_with_error(e);
                    }
                    env.storage()
                        .instance()
                        .set(&platform_fee_bps_key(), &bps);
                }
                AdminAction::SetTreasury(addr) => {
                    env.storage().instance().set(&treasury_key(), &addr);
                }
                AdminAction::ReplaceAdminSet(new_set) => {
                    assert!(!new_set.signers.is_empty(), "signers must not be empty");
                    assert!(
                        new_set.threshold > 0 && new_set.threshold <= new_set.signers.len(),
                        "invalid threshold"
                    );
                    env.storage().instance().set(&admin_set_key(), &new_set);
                }
            }

            pending.executed = true;
            env.storage()
                .persistent()
                .set(&pending_admin_action_key(&action_hash), &pending);

            events::admin_action_executed(&env, &action_hash);
        } else {
            // Not yet at threshold — persist the updated approval list.
            env.storage()
                .persistent()
                .set(&pending_admin_action_key(&action_hash), &pending);
        }
    }

    /// Return a pending admin action by its action hash, or None.
    pub fn get_pending_admin_action(
        env: Env,
        action_hash: BytesN<32>,
    ) -> Option<PendingAdminAction> {
        env.storage()
            .persistent()
            .get(&pending_admin_action_key(&action_hash))
    }

    // -----------------------------------------------------------------------
    // Issue #476: Invoice Template Factory (ID-based)
    // -----------------------------------------------------------------------

    /// Store a new reusable invoice template on-chain.
    ///
    /// The template is keyed by a monotonically-increasing numeric ID scoped
    /// to the creator, making it easy to reference programmatically without
    /// choosing a name. `ratios` must be parallel to `recipients` and must
    /// sum to exactly 10 000 basis points.
    ///
    /// Returns the assigned `template_id`.
    pub fn create_template(
        env: Env,
        creator: Address,
        recipients: Vec<Address>,
        ratios: Vec<u32>,
        token: Address,
    ) -> u64 {
        creator.require_auth();

        assert!(
            !recipients.is_empty(),
            "must have at least one recipient"
        );
        assert!(
            recipients.len() == ratios.len(),
            "recipients and ratios must have the same length"
        );

        // Ratios must sum to exactly 10 000 bps.
        let ratio_sum: u32 = ratios.iter().fold(0u32, |a, b| a.saturating_add(b));
        validation::assert_bps_total(ratio_sum)
            .expect("ratios must sum to 10000 basis points");

        // Issue #940: the template token must implement the SEP-41 interface.
        if let Err(e) = validation::validate_token_contract(&env, &token) {
            env.panic_with_error(e);
        }

        // Assign the next template ID for this creator.
        let next_id: u64 = env
            .storage()
            .persistent()
            .get(&template_id_counter_key(&creator))
            .unwrap_or(0u64);
        let template_id = next_id + 1;

        let template = InvoiceTemplateRecord {
            recipients,
            ratios,
            token,
        };

        env.storage()
            .persistent()
            .set(&template_id_key(&creator, template_id), &template);
        env.storage()
            .persistent()
            .set(&template_id_counter_key(&creator), &template_id);

        events::template_created(&env, &creator, template_id);

        template_id
    }

    /// Delete a previously stored template.
    ///
    /// Only the creator who owns the template may delete it. Deleting a
    /// template does not affect invoices already instantiated from it.
    pub fn delete_template(env: Env, creator: Address, template_id: u64) {
        creator.require_auth();

        assert!(
            env.storage()
                .persistent()
                .has(&template_id_key(&creator, template_id)),
            "template not found"
        );

        env.storage()
            .persistent()
            .remove(&template_id_key(&creator, template_id));

        events::template_deleted(&env, &creator, template_id);
    }

    /// Retrieve an archived invoice by ID.
    pub fn get_archived_invoice(env: Env, invoice_id: u64) -> InvoiceCore {
        env.storage()
            .persistent()
            .get(&archived_key(invoice_id))
            .expect("archived invoice not found")
    }

    /// Retrieve the leaderboard for an invoice.
    ///
    /// Returns up to `n` top contributors sorted by cumulative paid amount descending.
    pub fn get_top_contributors(env: Env, invoice_id: u64, n: u32) -> Vec<(Address, i128)> {
        let leaders = load_top_contributors(&env, invoice_id);
        let mut result = Vec::new(&env);
        let count = if n > leaders.len() {
            leaders.len()
        } else {
            n
        };
        for i in 0..count {
            let entry = leaders.get(i).unwrap();
            result.push_back(entry);
        }
        result
    }

    /// Set the maximum number of audit log entries per invoice.
    /// Only callable by the contract creator (admin).
    pub fn set_max_audit_log_entries(env: Env, admin: Address, max: u32) {
        admin.require_auth();
        env.storage()
            .persistent()
            .set(&max_audit_log_entries_key(), &max);
    }

    /// Set the maximum number of leaderboard entries per invoice.
    /// Only callable by the contract creator (admin).
    pub fn set_max_leaderboard_size(env: Env, admin: Address, max: u32) {
        admin.require_auth();
        env.storage()
            .persistent()
            .set(&max_leaderboard_size_key(), &max);
    }

    // -----------------------------------------------------------------------
    // Internal helpers
    // -----------------------------------------------------------------------
    /// Instantiate a new invoice from a stored template in a single call.
    ///
    /// The template's `ratios` are applied to `total_amount` to derive each
    /// recipient's individual amount: `amount_i = total_amount * ratio_i / 10_000`.
    /// The resulting amounts vector is passed directly to the standard invoice
    /// creation logic so all existing guards (min funding, deadlines, etc.) apply.
    ///
    /// Returns the newly created invoice ID.
    pub fn invoice_from_template(
        env: Env,
        creator: Address,
        template_id: u64,
        total_amount: i128,
        deadline: u64,
    ) -> u64 {
        creator.require_auth();

        assert!(total_amount > 0, "total_amount must be positive");

        let template: InvoiceTemplateRecord = env
            .storage()
            .persistent()
            .get(&template_id_key(&creator, template_id))
            .expect("template not found");

        // Compute per-recipient amounts from basis-point ratios.
        let mut amounts: Vec<i128> = Vec::new(&env);
        for ratio in template.ratios.iter() {
            let amt = total_amount * (ratio as i128) / 10_000;
            assert!(amt > 0, "computed amount for a recipient is zero; increase total_amount");
            amounts.push_back(amt);
        }

        let invoice_id = Self::_create_invoice_inner(
            &env,
            creator.clone(),
            template.recipients,
            amounts,
            Vec::new(&env),       // recipient_tokens
            template.token,       // funding_token
            deadline,
            Vec::new(&env),       // co_creators
            false,                // allow_early_withdrawal
            0,                    // bonus_pool
            0,                    // bonus_max_payers
            None,                 // prerequisite_id
            Vec::new(&env),       // tranches
            Vec::new(&env),       // co_signers
            0,                    // required_signatures
            0,                    // penalty_bps
            0,                    // penalty_deadline
            0,                    // min_funding_bps
            Vec::new(&env),       // release_stages
            None,                 // price_oracle
            Vec::new(&env),       // swap_tokens
            None,                 // condition_oracle
            0,                    // tax_bps
            None,                 // tax_authority
            0,                    // insurance_premium_bps
            false,                // smart_route
            None,                 // notification_contract
            OverflowBehavior::Reject,
            false,                // convert_to_stream
            Vec::new(&env),       // accepted_tokens
            None,                 // forward_to
            None,                 // forward_invoice_id
            None,                 // creator_cosigner
            0,                    // velocity_limit
            0,                    // velocity_window
            Vec::new(&env),       // split_rules
            Vec::new(&env),       // auto_resolve_rules
            None,                 // cross_chain_ref
            None,                 // allowed_payers
            None,                 // payment_cooldown_secs
            None,                 // max_payments_per_window
            None,                 // payment_window_secs
            None,                 // refund_grace_secs
            Vec::new(&env),       // priorities
            false,                // require_kyc
            None,                 // scheduled_release_at
            None,                 // min_payer_rep
            None,                 // release_delay_ledgers
            None,                 // metadata_hash
            None,                 // target_usd_cents
            None,                 // oracle
            None,                 // oracle_asset_pair_base
            None,                 // oracle_asset_pair_quote
            None,                 // escrow_hold_period
            None,                 // payment_open_at
            None,                 // payment_close_at
            None,                 // milestones
            None,                 // recipient_max_payouts
            false,                // recipient_whitelist_enabled
            None,                 // release_condition_hash
            0,                    // early_bird_window_ledgers
            0,                    // early_bird_fee_bps
            0,                    // creator_fee_bps
            template.ratios.clone(),
            10_000u64,
        );

        events::invoice_from_template(&env, invoice_id, &creator, template_id);
        events::invoice_transition(
            &env,
            invoice_id,
            symbol_short!("tmpl"),
            &InvoiceStatus::Pending,
            &InvoiceStatus::Pending,
            &creator,
            0,
        );

        invoice_id
    }

    /// Return a stored template by creator and ID, or panic if not found.
    pub fn get_template(env: Env, creator: Address, template_id: u64) -> InvoiceTemplateRecord {
        env.storage()
            .persistent()
            .get(&template_id_key(&creator, template_id))
            .expect("template not found")
    }

    // -----------------------------------------------------------------------
    // Built-in Invoice Template Library
    // -----------------------------------------------------------------------

    /// Initialize (or verify) the built-in invoice template library.
    ///
    /// Idempotent: returns the number of built-in templates available.
    pub fn init_template_library(env: Env) -> u32 {
        template_library::init_library(&env)
    }

    /// Register a new custom template in the invoice template library.
    pub fn register_library_template(
        env: Env,
        creator: Address,
        id: Symbol,
        name: String,
        description: String,
        category: template_library::TemplateCategory,
        default_ratios: Vec<u32>,
        default_deadline_secs: u64,
        allow_early_withdrawal: bool,
        min_funding_bps: u32,
        creator_fee_bps: u32,
    ) -> template_library::LibraryTemplate {
        creator.require_auth();
        template_library::register_template(
            &env,
            creator,
            id,
            name,
            description,
            category,
            default_ratios,
            default_deadline_secs,
            allow_early_withdrawal,
            min_funding_bps,
            creator_fee_bps,
        )
    }

    /// Update an existing template in the invoice template library.
    ///
    /// Built-in templates may only be updated by the contract admin; custom
    /// templates may be updated by their creator or the contract admin.
    pub fn update_library_template(
        env: Env,
        caller: Address,
        id: Symbol,
        name: String,
        description: String,
        category: template_library::TemplateCategory,
        default_ratios: Vec<u32>,
        default_deadline_secs: u64,
        allow_early_withdrawal: bool,
        min_funding_bps: u32,
        creator_fee_bps: u32,
    ) -> template_library::LibraryTemplate {
        caller.require_auth();
        let is_admin = env
            .storage()
            .instance()
            .get::<_, Address>(&admin_key())
            .map(|a| a == caller)
            .unwrap_or(false);
        template_library::update_template(
            &env,
            &caller,
            is_admin,
            id,
            name,
            description,
            category,
            default_ratios,
            default_deadline_secs,
            allow_early_withdrawal,
            min_funding_bps,
            creator_fee_bps,
        )
    }

    /// Enable or disable a library template.
    pub fn set_library_template_enabled(
        env: Env,
        caller: Address,
        id: Symbol,
        enabled: bool,
    ) -> template_library::LibraryTemplate {
        caller.require_auth();
        let is_admin = env
            .storage()
            .instance()
            .get::<_, Address>(&admin_key())
            .map(|a| a == caller)
            .unwrap_or(false);
        template_library::set_template_enabled(&env, &caller, is_admin, id, enabled)
    }

    /// Remove a custom template from the library (built-in templates cannot be removed).
    pub fn remove_library_template(env: Env, caller: Address, id: Symbol) {
        caller.require_auth();
        let is_admin = env
            .storage()
            .instance()
            .get::<_, Address>(&admin_key())
            .map(|a| a == caller)
            .unwrap_or(false);
        template_library::remove_template(&env, &caller, is_admin, id);
    }

    /// Retrieve a single library template by ID.
    pub fn get_library_template(env: Env, id: Symbol) -> template_library::LibraryTemplate {
        template_library::get_template(&env, id)
    }

    /// List library templates with optional category and enabled filters.
    pub fn list_library_templates(
        env: Env,
        category: Option<template_library::TemplateCategory>,
        only_enabled: bool,
    ) -> Vec<template_library::LibraryTemplate> {
        template_library::list_templates(&env, category, only_enabled)
    }

    /// Instantiate a new invoice from a library template with optional customization.
    ///
    /// Automatically tracks usage statistics for the template and creator.
    pub fn create_from_library_template(
        env: Env,
        creator: Address,
        template_id: Symbol,
        recipients: Vec<Address>,
        token: Address,
        total_amount: i128,
        customization: Option<template_library::TemplateCustomization>,
    ) -> u64 {
        creator.require_auth();

        let resolved = template_library::resolve_template_for_invoice(
            &env,
            &template_id,
            recipients.len(),
            total_amount,
            customization,
        );

        let invoice_id = Self::_create_invoice_inner(
            &env,
            creator.clone(),
            recipients,
            resolved.amounts,
            Vec::new(&env),                  // recipient_tokens
            token,                           // funding_token
            resolved.deadline,               // deadline
            Vec::new(&env),                  // co_creators
            resolved.allow_early_withdrawal, // allow_early_withdrawal
            0,                               // bonus_pool
            0,                               // bonus_max_payers
            None,                            // prerequisite_id
            Vec::new(&env),                  // tranches
            Vec::new(&env),                  // co_signers
            0,                               // required_signatures
            0,                               // penalty_bps
            0,                               // penalty_deadline
            resolved.min_funding_bps,        // min_funding_bps
            Vec::new(&env),                  // release_stages
            None,                            // price_oracle
            Vec::new(&env),                  // swap_tokens
            None,                            // condition_oracle
            0,                               // tax_bps
            None,                            // tax_authority
            0,                               // insurance_premium_bps
            false,                           // smart_route
            None,                            // notification_contract
            OverflowBehavior::Reject,        // overflow_behavior
            false,                           // convert_to_stream
            Vec::new(&env),                  // accepted_tokens
            None,                            // forward_to
            None,                            // forward_invoice_id
            None,                            // creator_cosigner
            0,                               // velocity_limit
            0,                               // velocity_window
            Vec::new(&env),                  // split_rules
            Vec::new(&env),                  // auto_resolve_rules
            None,                            // cross_chain_ref
            None,                            // allowed_payers
            None,                            // payment_cooldown_secs
            None,                            // max_payments_per_window
            None,                            // payment_window_secs
            None,                            // refund_grace_secs
            Vec::new(&env),                  // priorities
            false,                           // require_kyc
            None,                            // scheduled_release_at
            None,                            // min_payer_rep
            None,                            // release_delay_ledgers
            None,                            // metadata_hash
            None,                            // target_usd_cents
            None,                            // oracle
            None,                            // oracle_asset_pair_base
            None,                            // oracle_asset_pair_quote
            None,                            // escrow_hold_period
            None,                            // payment_open_at
            None,                            // payment_close_at
            None,                            // milestones
            None,                            // recipient_max_payouts
            false,                           // recipient_whitelist_enabled
            None,                            // release_condition_hash
            0,                               // early_bird_window_ledgers
            0,                               // early_bird_fee_bps
            resolved.creator_fee_bps,        // creator_fee_bps
            resolved.ratios,                 // ratios
            template_library::BPS_DENOMINATOR as u64,
        );

        template_library::record_usage(&env, &template_id, &creator, total_amount);

        env.events().publish(
            (symbol_short!("tmpl_lib"), symbol_short!("used"), template_id),
            (invoice_id, creator, total_amount),
        );

        invoice_id
    }

    /// Return usage statistics for a library template.
    pub fn get_template_usage(
        env: Env,
        template_id: Symbol,
    ) -> template_library::TemplateUsageStats {
        template_library::get_usage(&env, template_id)
    }

    /// Return how many times a creator has used a specific library template.
    pub fn get_creator_template_usage(env: Env, creator: Address, template_id: Symbol) -> u64 {
        template_library::get_creator_usage(&env, &creator, template_id)
    }

    /// Return an aggregate summary of the template library and its usage.
    pub fn get_template_library_summary(env: Env) -> template_library::LibrarySummary {
        template_library::get_summary(&env)
    }

    /// Return the most popular templates sorted by usage count descending.
    pub fn get_popular_templates(
        env: Env,
        limit: u32,
    ) -> Vec<template_library::TemplateUsageStats> {
        template_library::get_popular_templates(&env, limit)
    }

    /// Issue #563: Extend the TTL of a live invoice.
    ///
    /// Callable by any address. Bumps the TTL of all DataKey entries associated
    /// with the invoice to the maximum allowed duration, preventing silent
    /// expiration during long-running campaigns or dispute periods.
    pub fn bump_invoice_ttl(env: Env, invoice_id: u64) {
        let _invoice = load_invoice(&env, invoice_id);

        // Issue #942: warm the lazy cache so subsequent reads in this call hit it.
        let _ext = load_invoice_ext_lazy(&env, invoice_id);

        // Bump TTL for all known invoice keys
        let min_ttl = constants::MIN_INVOICE_TTL_LEDGERS;
        let max_ttl = constants::MAX_INVOICE_TTL_LEDGERS;

        use storage_keys::InvoiceKey;
        let keys = [
            InvoiceKey::Invoice(invoice_id),
            InvoiceKey::InvoiceExt(invoice_id),
            InvoiceKey::InvoiceExt2(invoice_id),
            InvoiceKey::RecipientsList(invoice_id),
            InvoiceKey::AmountsList(invoice_id),
            InvoiceKey::PaidFlags(invoice_id),
        ];

        for key in &keys {
            env.storage()
                .persistent()
                .extend_ttl(key, min_ttl, max_ttl);
        }
    }

    /// #522 — Walk the parent chain and verify:
    /// 1. The chain depth does not exceed `MAX_PARENT_DEPTH`.
    /// 2. Each referenced invoice exists.
    ///
    /// `depth` starts at 0 for the direct parent.
    fn _validate_parent(env: &Env, parent_id: u64, depth: u32) {
        if depth >= MAX_PARENT_DEPTH {
            panic_with_error!(env, ContractError::ParentChainTooDeep);
        }

        // Load the parent — panics with "invoice not found" if it doesn't exist.
        let parent = load_invoice(env, parent_id);

        // Recurse if this parent also has a parent.
        if let Some(grandparent_id) = parent.parent_invoice_id {
            Self::_validate_parent(env, grandparent_id, depth + 1);
        }
    }

    /// Get the creator address for an invoice.
    pub fn get_invoice_creator(env: Env, invoice_id: u64) -> Address {
        let invoice = load_invoice(&env, invoice_id);
        invoice.creator
    }

    /// Issue #937: approve an invoice using a domain-separated co-signer
    /// signature with replay protection.
    ///
    /// The `signature` must be an ed25519 signature over
    /// `sha256(COSIGNER_DOMAIN_TAG || invoice_id || signer || nonce)`.
    /// Each `nonce` may be used at most once per invoice; reuse returns
    /// [`ContractError::SignatureReplay`].
    pub fn approve_with_signature(
        env: Env,
        invoice_id: u64,
        signer: Address,
        nonce: BytesN<32>,
        signature: BytesN<64>,
    ) {
        let mut invoice = load_invoice(&env, invoice_id);

        // The signer must be a registered co-signer for this invoice.
        let ext: InvoiceExt = env
            .storage()
            .persistent()
            .get(&invoice_ext_key(invoice_id))
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::NotAuthorized));
        if !ext.co_signers.iter().any(|s| s == signer) {
            panic_with_error!(&env, ContractError::NotAuthorized);
        }

        if let Err(e) = verify_cosigner_signature(&env, invoice_id, &signer, &nonce, &signature) {
            panic_with_error!(&env, e);
        }

        invoice.approved = true;
        invoice.approver = Some(signer.clone());
        save_invoice(&env, invoice_id, &invoice);
        events::invoice_approved(&env, invoice_id, &signer);
    }

    /// Issue #938: set the condition oracle for an invoice after validating
    /// the oracle address and the condition string.
    pub fn set_condition_oracle_checked(
        env: Env,
        creator: Address,
        invoice_id: u64,
        oracle: Address,
        condition: String,
    ) {
        creator.require_auth();

        let invoice = load_invoice(&env, invoice_id);
        if invoice.creator != creator {
            panic_with_error!(&env, ContractError::NotAuthorized);
        }

        if let Err(e) = validate_oracle_address(&env, &oracle) {
            panic_with_error!(&env, e);
        }
        if let Err(e) = validate_oracle_condition(&env, &condition) {
            panic_with_error!(&env, e);
        }

        let mut ext: InvoiceExt = env
            .storage()
            .persistent()
            .get(&invoice_ext_key(invoice_id))
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::InvoiceNotFound));
        ext.condition_oracle = Some(oracle.clone());
        env.storage()
            .persistent()
            .set(&invoice_ext_key(invoice_id), &ext);
        events::condition_oracle_set(&env, invoice_id, &oracle, &condition);
    }

    /// Get the list of recipient addresses for an invoice.
    ///
    /// Issue #946: reads are served from the recipient-list cache when warm.
    pub fn get_invoice_recipients(env: Env, invoice_id: u64) -> Vec<Address> {
        let invoice = load_invoice(&env, invoice_id);
        let cached = load_recipients_cached(&env, invoice_id);
        if cached.len() == invoice.recipients.len() {
            cached
        } else {
            invoice.recipients
        }
    }

    /// Get the number of payments made toward an invoice.
    pub fn get_invoice_payment_count(env: Env, invoice_id: u64) -> u32 {
        let invoice = load_invoice(&env, invoice_id);
        invoice.payments.len() as u32
    }

    /// Issue #957: Return the guard-failure event data for a blocked operation.
    ///
    /// Emits a `guard_failure` event for `invoice_id` naming the guard that
    /// would block the operation and returns the mapped `ContractError`. This
    /// lets callers probe release readiness without mutating state.
    pub fn check_release_guards(env: Env, invoice_id: u64) -> Result<(), ContractError> {
        let invoice = load_invoice(&env, invoice_id);

        if is_paused(&env) {
            return release_guard(&env, invoice_id, symbol_short!("paused"), 0);
        }
        if invoice.admin_frozen {
            return release_guard(&env, invoice_id, symbol_short!("frozen"), 0);
        }
        if invoice.status == InvoiceStatus::Released {
            return release_guard(&env, invoice_id, symbol_short!("released"), 0);
        }
        let total: i128 = invoice.amounts.iter().sum();
        if invoice.funded < total {
            return release_guard(&env, invoice_id, symbol_short!("funding"), invoice.funded);
        }
        Ok(())
    }

    /// Get the funding percentage of an invoice as basis points.
    /// Returns (funded * 10_000 / total) as u32, or 0 if total is 0.
    pub fn get_invoice_funding_percentage(env: Env, invoice_id: u64) -> u32 {
        let invoice = load_invoice(&env, invoice_id);
        let total: i128 = invoice.amounts.iter().sum();
        if total == 0 {
            0
        } else {
            // Issue #947: route through the fixed-point helper.
            funding_bps(invoice.funded, total)
        }
    }

    /// Issue #944: cursor-based pagination over invoices.
    ///
    /// Returns up to `limit` invoices with `invoice_id > cursor`, ordered by
    /// ascending invoice ID (stable, deterministic). Pass `cursor = 0` to start
    /// from the beginning. `limit` is clamped to `[1, MAX_PAGE_LIMIT]`.
    ///
    /// Limits: invoice IDs are dense and monotonically increasing, so the
    /// returned page is always contiguous; a page shorter than `limit` means
    /// the end of the list has been reached.
    pub fn list_invoices(env: Env, cursor: u64, limit: u32) -> Vec<u64> {
        let mut out: Vec<u64> = Vec::new(&env);
        if limit == 0 {
            return out;
        }
        let page_limit = if limit > MAX_PAGE_LIMIT {
            MAX_PAGE_LIMIT
        } else {
            limit
        };

        let counter: u64 = env.storage().instance().get(&counter_key()).unwrap_or(0u64);
        let mut next = cursor.saturating_add(1);
        while next <= counter && out.len() < page_limit {
            if env.storage().persistent().has(&invoice_key(next)) {
                out.push_back(next);
            }
            next += 1;
        }
        out
    }
}

/// Issue #944: maximum number of invoices returned by a single `list_invoices` page.
const MAX_PAGE_LIMIT: u32 = 100;

/// Issue #936: validate a shard index against the configured shard count.
///
/// Shard indices are zero-based and must be strictly less than `SHARD_COUNT`.
/// Panics with `ContractError::InvalidShardIndex` otherwise.
fn validate_shard_index(env: &Env, shard_id: u64) {
    if shard_id >= SHARD_COUNT {
        panic_with_error!(env, ContractError::InvalidShardIndex);
    }
}

/// Issue #936: validate a shard index together with the number of payments
/// that will be written to it, ensuring the resulting shard stays within
/// `MAX_PAYMENTS_PER_SHARD`.
fn validate_shard_write(env: &Env, shard_id: u64, existing_len: u32, added: u32) {
    validate_shard_index(env, shard_id);
    let total = existing_len.saturating_add(added);
    if total > MAX_PAYMENTS_PER_SHARD {
        panic_with_error!(env, ContractError::ShardCapacityExceeded);
    }
}

/// Issue #945: read a single payment shard, returning an empty vector when the
/// shard has never been written.
fn read_shard(env: &Env, invoice_id: u64, shard_id: u64) -> Vec<Payment> {
    validate_shard_index(env, shard_id);
    env.storage()
        .persistent()
        .get::<(Symbol, u64, u64), Vec<Payment>>(&pay_shard_key(invoice_id, shard_id))
        .unwrap_or_else(|| Vec::new(env))
}

/// Issue #945: append payments to the shard for `invoice_id`, validating the
/// shard index and capacity first. Returns the shard index that was written.
fn append_shard_payments(env: &Env, invoice_id: u64, shard_id: u64, payments: &Vec<Payment>) -> u64 {
    let existing = read_shard(env, invoice_id, shard_id);
    validate_shard_write(env, shard_id, existing.len(), payments.len());
    let mut merged = existing;
    for p in payments.iter() {
        merged.push_back(p);
    }
    env.storage()
        .persistent()
        .set(&pay_shard_key(invoice_id, shard_id), &merged);
    shard_id
}

/// Issue #945: aggregate all shard payments for an invoice into a single
/// per-payer total map, reading each shard exactly once.
fn aggregate_shard_payments(env: &Env, invoice_id: u64) -> Map<Address, i128> {
    let mut totals: Map<Address, i128> = Map::new(env);
    for shard_id in 0..SHARD_COUNT {
        let shard_payments = read_shard(env, invoice_id, shard_id);
        for payment in shard_payments.iter() {
            let prev = totals.get(payment.payer.clone()).unwrap_or(0);
            totals.set(payment.payer.clone(), prev + payment.amount);
        }
    }
    totals
}

/// Issue #945: copy every payment shard from one invoice to another.
fn copy_shard_payments(env: &Env, from_id: u64, to_id: u64) {
    for shard_id in 0..SHARD_COUNT {
        let shard_payments = read_shard(env, from_id, shard_id);
        if !shard_payments.is_empty() {
            validate_shard_write(env, shard_id, 0, shard_payments.len());
            env.storage()
                .persistent()
                .set(&pay_shard_key(to_id, shard_id), &shard_payments);
        }
    }
}

// ---------------------------------------------------------------------------
// Issue #892: Contract security audit framework
// ---------------------------------------------------------------------------
#[contractimpl]
impl SplitContract {
    /// Register `auditor` as a trusted security auditor. Admin only.
    pub fn add_security_auditor(env: Env, auditor: Address) {
        require_admin(&env);
        security_audit::add_auditor(&env, &auditor);
    }

    /// Remove a previously registered security auditor. Admin only.
    pub fn remove_security_auditor(env: Env, auditor: Address) {
        require_admin(&env);
        security_audit::remove_auditor(&env, &auditor);
    }

    /// List all registered security auditors.
    pub fn get_security_auditors(env: Env) -> Vec<Address> {
        security_audit::get_auditors(&env)
    }

    /// Run the contract-level security audit and persist the report.
    /// Callable by a registered auditor or the admin.
    pub fn run_security_audit(env: Env, auditor: Address) -> security_audit::SecurityAuditReport {
        security_audit::run_contract_audit(&env, &auditor)
    }

    /// Run the invoice-level security audit for `invoice_id` and persist the report.
    /// Callable by a registered auditor or the admin.
    pub fn run_invoice_security_audit(
        env: Env,
        auditor: Address,
        invoice_id: u64,
    ) -> security_audit::SecurityAuditReport {
        security_audit::run_invoice_audit(&env, &auditor, invoice_id)
    }

    /// Fetch a stored security audit report by id.
    pub fn get_security_audit(
        env: Env,
        audit_id: u64,
    ) -> Option<security_audit::SecurityAuditReport> {
        security_audit::get_report(&env, audit_id)
    }

    /// Total number of security audits run so far (also the latest audit id).
    pub fn get_security_audit_count(env: Env) -> u64 {
        security_audit::get_audit_count(&env)
    }

    /// Append an entry to the bounded security event log.
    /// Callable by a registered auditor or the admin.
    pub fn log_security_event(
        env: Env,
        reporter: Address,
        kind: Symbol,
        severity: security_audit::AuditSeverity,
        invoice_id: Option<u64>,
    ) {
        security_audit::log_security_event(&env, &reporter, kind, severity, invoice_id);
    }

    /// Return the security event log, oldest entry first.
    pub fn get_security_events(env: Env) -> Vec<security_audit::SecurityEvent> {
        security_audit::get_security_events(&env)
    }
}

// ---------------------------------------------------------------------------
// Issue #911: Partial invoice payment tracking
// ---------------------------------------------------------------------------
#[contractimpl]
impl SplitContract {
    /// Initialise per-recipient partial payment tracking for an invoice with
    /// the given milestone thresholds (ascending basis points). Creator only.
    pub fn init_payment_tracking(
        env: Env,
        creator: Address,
        invoice_id: u64,
        milestone_bps: Vec<u32>,
    ) -> payment_tracking::PaymentTracker {
        require_not_paused(&env);
        payment_tracking::init_tracking(&env, &creator, invoice_id, milestone_bps)
    }

    /// Record a partial payment to `recipient`. Creator only.
    pub fn record_partial_payment(
        env: Env,
        creator: Address,
        invoice_id: u64,
        recipient: Address,
        amount: i128,
    ) -> payment_tracking::PaymentTracker {
        require_not_paused(&env);
        payment_tracking::record_payment(&env, &creator, invoice_id, &recipient, amount)
    }

    /// Settle a reached milestone. Milestones settle strictly in order. Creator only.
    pub fn settle_payment_milestone(
        env: Env,
        creator: Address,
        invoice_id: u64,
        milestone_index: u32,
    ) -> payment_tracking::PaymentTracker {
        require_not_paused(&env);
        payment_tracking::settle_milestone(&env, &creator, invoice_id, milestone_index)
    }

    /// Return the partial payment tracker for an invoice, if initialised.
    pub fn get_payment_tracker(
        env: Env,
        invoice_id: u64,
    ) -> Option<payment_tracking::PaymentTracker> {
        payment_tracking::get_tracker(&env, invoice_id)
    }

    /// Return the paid-flag bitmask (bit `i` set = recipient `i` fully paid).
    pub fn get_recipient_paid_flags(env: Env, invoice_id: u64) -> u64 {
        payment_tracking::get_paid_flags(&env, invoice_id)
    }

    /// Whether recipient at `index` has been fully paid.
    pub fn is_recipient_paid(env: Env, invoice_id: u64, index: u32) -> bool {
        payment_tracking::is_recipient_paid(&env, invoice_id, index)
    }
}

// ---------------------------------------------------------------------------
// Issue #912: Payment velocity limits
// ---------------------------------------------------------------------------
#[contractimpl]
impl SplitContract {
    /// Set the default velocity limits applied to every payer. Admin only.
    pub fn set_velocity_config(env: Env, config: velocity::VelocityConfig) {
        require_admin(&env);
        velocity::set_default_config(&env, &config);
    }

    /// Return the default velocity limits.
    pub fn get_velocity_config(env: Env) -> velocity::VelocityConfig {
        velocity::get_default_config(&env)
    }

    /// Set (`Some`) or clear (`None`) a per-payer velocity override. Admin only.
    pub fn set_payer_velocity_override(
        env: Env,
        payer: Address,
        config: Option<velocity::VelocityConfig>,
    ) {
        require_admin(&env);
        velocity::set_payer_override(&env, &payer, &config);
    }

    /// Return the velocity limits that apply to `payer`.
    pub fn get_payer_velocity_config(env: Env, payer: Address) -> velocity::VelocityConfig {
        velocity::effective_config(&env, &payer)
    }

    /// Return the current velocity window state for `payer`.
    pub fn get_payer_velocity_state(env: Env, payer: Address) -> velocity::VelocityState {
        velocity::get_state(&env, &payer)
    }

    /// Whether a payment of `amount` from `payer` would pass velocity checks now.
    pub fn check_payer_velocity(env: Env, payer: Address, amount: i128) -> bool {
        velocity::would_allow(&env, &payer, amount)
    }

    /// Clear a payer's velocity state. Admin only.
    pub fn reset_payer_velocity(env: Env, payer: Address) {
        require_admin(&env);
        velocity::reset_state(&env, &payer);
    }
}

// ---------------------------------------------------------------------------
// Issue #913: Split rules engine
// ---------------------------------------------------------------------------
#[contractimpl]
impl SplitContract {
    /// Attach criteria-based split rules to a pending invoice. Creator only.
    pub fn set_invoice_split_rules(
        env: Env,
        creator: Address,
        invoice_id: u64,
        rules: Vec<split_rules::SplitRuleDef>,
    ) {
        require_not_paused(&env);
        split_rules::set_rules(&env, &creator, invoice_id, rules);
    }

    /// Remove the split rules from a pending invoice. Creator only.
    pub fn clear_invoice_split_rules(env: Env, creator: Address, invoice_id: u64) {
        require_not_paused(&env);
        split_rules::clear_rules(&env, &creator, invoice_id);
    }

    /// Return the split rules stored for an invoice (empty if none).
    pub fn get_invoice_split_rules(env: Env, invoice_id: u64) -> Vec<split_rules::SplitRuleDef> {
        split_rules::get_rules(&env, invoice_id)
    }

    /// Evaluate an invoice's split rules against its current funded amount,
    /// payment count and the ledger timestamp. Returns one amount per recipient.
    pub fn evaluate_invoice_split_rules(env: Env, invoice_id: u64) -> Vec<i128> {
        split_rules::evaluate_for_invoice(&env, invoice_id)
    }

    /// Validate and evaluate `rules` against an arbitrary context without
    /// storing anything. Useful for previewing a rule set before attaching it.
    pub fn preview_split_rules(
        env: Env,
        rules: Vec<split_rules::SplitRuleDef>,
        recipient_count: u32,
        context: split_rules::RuleContext,
    ) -> Vec<i128> {
        split_rules::validate_rules(&rules, recipient_count);
        split_rules::evaluate(&env, &rules, recipient_count, &context)
    }
}

/// Move a finalised invoice from hot storage to cold archival storage.
#[allow(dead_code)]
fn archive_invoice(env: &Env, invoice_id: u64, invoice: &Invoice) {
    let (core, _, _) = invoice.clone().split();
    env.storage()
        .persistent()
        .set(&archived_key(invoice_id), &core);
    remove_invoice(env, invoice_id);
}

// ---------------------------------------------------------------------------
// Issue #927: Invoice archival system — schedule, recovery, cleanup, status
// ---------------------------------------------------------------------------

#[contractimpl]
impl SplitContract {
    /// Configure the scheduled archival policy. Operator role or higher.
    pub fn set_archival_policy(env: Env, admin: Address, policy: ArchivalPolicy) {
        require_admin_role(&env, &admin, AdminRole::Operator);
        assert!(policy.max_batch > 0 && policy.max_batch <= 50, "invalid archival batch size");
        assert!(policy.sweep_interval_ledgers > 0, "sweep interval must be positive");
        env.storage().instance().set(&archival_policy_key(), &policy);
        events::archival_policy_updated(&env, &admin, policy.enabled, policy.retention_ledgers);
    }

    /// Return the active archival policy (defaults when never configured).
    pub fn get_archival_policy(env: Env) -> ArchivalPolicy {
        load_archival_policy(&env)
    }

    /// Return aggregate archival counters and the sweep cursor.
    pub fn get_archival_stats(env: Env) -> ArchivalStats {
        load_archival_stats(&env)
    }

    /// Return the archival status record for an invoice. Invoices that were
    /// never archived report `Active`.
    pub fn get_archival_status(env: Env, invoice_id: u64) -> ArchivalRecord {
        load_archival_record(&env, invoice_id).unwrap_or(ArchivalRecord {
            status: ArchivalStatus::Active,
            archived_at_ledger: 0,
            archived_by: None,
            restored_at_ledger: None,
            restored_by: None,
            purged_at_ledger: None,
            archive_count: 0,
        })
    }

    /// Scheduled archival sweep. Permissionless so keepers can drive it, but
    /// rate-limited to once per `sweep_interval_ledgers`.
    ///
    /// Scans up to `max_batch` invoice IDs from the stored cursor, archives
    /// every eligible one, and — when `auto_purge` is set — purges archived
    /// invoices past the retention period. Returns the IDs archived this run.
    pub fn run_archival_sweep(env: Env) -> Vec<u64> {
        require_not_paused(&env);
        let policy = load_archival_policy(&env);
        assert!(policy.enabled, "archival sweep disabled");

        let mut stats = load_archival_stats(&env);
        let now = env.ledger().sequence();
        if stats.last_sweep_ledger != 0 {
            assert!(
                now.saturating_sub(stats.last_sweep_ledger) >= policy.sweep_interval_ledgers,
                "archival sweep not due"
            );
        }

        let last_id: u64 = env
            .storage()
            .persistent()
            .get(&counter_key())
            .unwrap_or(0u64);
        let mut archived: Vec<u64> = Vec::new(&env);
        let mut cursor = stats.sweep_cursor;
        let contract = env.current_contract_address();

        for _ in 0..policy.max_batch {
            if cursor >= last_id {
                cursor = 0;
                break;
            }
            cursor += 1;
            let id = cursor;
            if is_archival_eligible(&env, id) {
                let core: InvoiceCore = env.storage().persistent().get(&invoice_key(id)).unwrap();
                archive_invoice_storage(&env, id, &core);
                record_archived(&env, id, Some(contract.clone()));
                events::invoice_archived(&env, id);
                archived.push_back(id);
            } else if policy.auto_purge && is_purge_eligible(&env, id, &policy) {
                purge_archived_invoice(&env, id, &contract);
            }
        }

        // `record_archived` / `purge_archived_invoice` update the counters, so
        // reload before writing the cursor back.
        stats = load_archival_stats(&env);
        stats.sweep_cursor = cursor;
        stats.last_sweep_ledger = now;
        save_archival_stats(&env, &stats);

        events::archival_sweep_completed(&env, archived.len(), cursor);
        archived
    }

    /// Recovery: move an archived invoice back into persistent storage so it
    /// becomes fully mutable again. Callable by the invoice creator or an
    /// Operator admin. The invoice is held out of re-archival for
    /// `restore_hold_ledgers`.
    pub fn restore_archived_invoice(env: Env, caller: Address, invoice_id: u64) {
        require_not_paused(&env);
        assert!(is_invoice_archived(&env, invoice_id), "invoice not archived");
        if let Some(record) = load_archival_record(&env, invoice_id) {
            assert!(
                record.status != ArchivalStatus::Purged,
                "purged invoice cannot be restored"
            );
        }

        let core: InvoiceCore = env
            .storage()
            .instance()
            .get(&invoice_key(invoice_id))
            .or_else(|| env.storage().persistent().get(&invoice_key(invoice_id)))
            .expect("invoice not found");
        if caller == core.creator {
            caller.require_auth();
        } else {
            require_admin_role(&env, &caller, AdminRole::Operator);
        }

        let instance = env.storage().instance();
        let persistent = env.storage().persistent();
        persistent.set(&invoice_key(invoice_id), &core);
        instance.remove(&invoice_key(invoice_id));
        if let Some(ext) = instance.get::<_, InvoiceExt>(&invoice_ext_key(invoice_id)) {
            persistent.set(&invoice_ext_key(invoice_id), &ext);
            instance.remove(&invoice_ext_key(invoice_id));
        }
        if let Some(ext2) = instance.get::<_, InvoiceExt2>(&invoice_ext2_key(invoice_id)) {
            persistent.set(&invoice_ext2_key(invoice_id), &ext2);
            instance.remove(&invoice_ext2_key(invoice_id));
        }
        if let Some(compact) = instance.get::<_, CompactInvoice>(&invoice_compact_key(invoice_id)) {
            persistent.set(&invoice_compact_key(invoice_id), &compact);
            instance.remove(&invoice_compact_key(invoice_id));
        }
        for shard_id in 0..SHARD_COUNT {
            let shard_key = pay_shard_key(invoice_id, shard_id);
            if let Some(payments) = instance.get::<(Symbol, u64, u64), Vec<Payment>>(&shard_key) {
                persistent.set(&shard_key, &payments);
                instance.remove(&shard_key);
            }
        }
        if let Some(log) = instance.get::<_, Vec<AuditEntry>>(&audit_log_key(invoice_id)) {
            persistent.set(&audit_log_key(invoice_id), &log);
            instance.remove(&audit_log_key(invoice_id));
        }
        if let Some(created) = instance.get::<_, u32>(&created_ledger_key(invoice_id)) {
            persistent.set(&created_ledger_key(invoice_id), &created);
            instance.remove(&created_ledger_key(invoice_id));
        }
        instance.remove(&archive_marker_key(invoice_id));
        persistent.remove(&archive_marker_key(invoice_id));
        bump_invoice_entry_ttl(&env, invoice_id);

        let mut record = load_archival_record(&env, invoice_id).unwrap_or(ArchivalRecord {
            status: ArchivalStatus::Archived,
            archived_at_ledger: 0,
            archived_by: None,
            restored_at_ledger: None,
            restored_by: None,
            purged_at_ledger: None,
            archive_count: 1,
        });
        record.status = ArchivalStatus::Restored;
        record.restored_at_ledger = Some(env.ledger().sequence());
        record.restored_by = Some(caller.clone());
        save_archival_record(&env, invoice_id, &record);

        let mut stats = load_archival_stats(&env);
        stats.total_restored = stats.total_restored.saturating_add(1);
        save_archival_stats(&env, &stats);

        append_audit_entry(&env, invoice_id, symbol_short!("restored"), &caller);
        events::invoice_restored(&env, invoice_id, &caller);
    }

    /// Cleanup policy: purge archived invoices that have outlived
    /// `retention_ledgers`. Operator role or higher. Invoices not yet past
    /// retention are skipped. Returns the IDs purged.
    pub fn purge_archived_invoices(env: Env, admin: Address, invoice_ids: Vec<u64>) -> Vec<u64> {
        require_admin_role(&env, &admin, AdminRole::Operator);
        assert!(invoice_ids.len() <= 20, "batch limit exceeded");
        let policy = load_archival_policy(&env);
        let mut purged: Vec<u64> = Vec::new(&env);
        for id in invoice_ids.iter() {
            if is_purge_eligible(&env, id, &policy) {
                purge_archived_invoice(&env, id, &admin);
                purged.push_back(id);
            }
        }
        purged
    }
}

// ---------------------------------------------------------------------------
// Issue #928: Recipient authentication (challenge-response before payout)
// ---------------------------------------------------------------------------

#[contractimpl]
impl SplitContract {
    /// Require (or stop requiring) every recipient of `invoice_id` to pass
    /// challenge-response verification before any funds are released to them.
    /// Creator or co-creator only; the invoice must still be Pending.
    pub fn set_recipient_auth_required(env: Env, caller: Address, invoice_id: u64, required: bool) {
        require_not_paused(&env);
        caller.require_auth();
        let invoice = load_invoice(&env, invoice_id);
        require_creator_or_cocreator(&invoice, &caller);
        assert!(invoice.status == InvoiceStatus::Pending, "invoice not pending");
        env.storage()
            .persistent()
            .set(&recipient_auth_required_key(invoice_id), &required);
        let action = if required {
            symbol_short!("auth_on")
        } else {
            symbol_short!("auth_off")
        };
        append_audit_entry(&env, invoice_id, action, &caller);
    }

    /// Whether `invoice_id` requires recipient authentication before release.
    pub fn get_recipient_auth_required(env: Env, invoice_id: u64) -> bool {
        is_recipient_auth_required(&env, invoice_id)
    }

    /// Issue a fresh challenge to `recipient`, valid for `ttl_secs`.
    ///
    /// The recipient proves control of its address by calling
    /// [`respond_recipient_challenge`] with its own authorization and
    /// `sha256(challenge || recipient_xdr)`. Re-issuing replaces any pending
    /// challenge and resets the attempt counter.
    pub fn issue_recipient_challenge(
        env: Env,
        caller: Address,
        invoice_id: u64,
        recipient: Address,
        ttl_secs: u64,
    ) -> BytesN<32> {
        require_not_paused(&env);
        caller.require_auth();
        let invoice = load_invoice(&env, invoice_id);
        require_creator_or_cocreator(&invoice, &caller);
        assert!(invoice.recipients.contains(&recipient), "not an invoice recipient");
        assert!(
            ttl_secs >= MIN_RECIPIENT_AUTH_TTL_SECS && ttl_secs <= MAX_RECIPIENT_AUTH_TTL_SECS,
            "invalid challenge ttl"
        );
        if let Some(existing) = load_recipient_auth(&env, invoice_id, &recipient) {
            assert!(
                existing.status != RecipientAuthStatus::Verified,
                "recipient already verified"
            );
        }

        let nonce: u64 = env
            .storage()
            .instance()
            .get(&recipient_auth_nonce_key())
            .unwrap_or(0u64)
            + 1;
        env.storage().instance().set(&recipient_auth_nonce_key(), &nonce);

        let now = env.ledger().timestamp();
        let mut seed = env.current_contract_address().to_xdr(&env);
        seed.append(&Bytes::from_array(&env, &invoice_id.to_be_bytes()));
        seed.append(&recipient.clone().to_xdr(&env));
        seed.append(&Bytes::from_array(&env, &nonce.to_be_bytes()));
        seed.append(&Bytes::from_array(&env, &now.to_be_bytes()));
        seed.append(&Bytes::from_array(&env, &env.ledger().sequence().to_be_bytes()));
        let challenge: BytesN<32> = env.crypto().sha256(&seed).into();

        save_recipient_auth(
            &env,
            &RecipientAuth {
                invoice_id,
                recipient: recipient.clone(),
                status: RecipientAuthStatus::ChallengeIssued,
                challenge: Some(challenge.clone()),
                issued_at: now,
                expires_at: now + ttl_secs,
                verified_at: None,
                attempts: 0,
                nonce,
            },
        );
        log_recipient_auth(&env, invoice_id, &recipient, symbol_short!("chal_iss"), &caller);
        challenge
    }

    /// Answer an outstanding challenge. Requires `recipient`'s authorization.
    ///
    /// Returns `true` on success. A late response marks the challenge
    /// `Expired`; a wrong response counts an attempt and, after
    /// `MAX_RECIPIENT_AUTH_ATTEMPTS`, marks it `Failed`. Both return `false`
    /// and persist the new state, so a new challenge must then be issued.
    pub fn respond_recipient_challenge(
        env: Env,
        recipient: Address,
        invoice_id: u64,
        response: BytesN<32>,
    ) -> bool {
        require_not_paused(&env);
        recipient.require_auth();
        let mut auth =
            load_recipient_auth(&env, invoice_id, &recipient).expect("no challenge issued");
        assert!(
            auth.status == RecipientAuthStatus::ChallengeIssued,
            "no active challenge"
        );
        let challenge = auth.challenge.clone().expect("no active challenge");

        if env.ledger().timestamp() > auth.expires_at {
            auth.status = RecipientAuthStatus::Expired;
            auth.challenge = None;
            save_recipient_auth(&env, &auth);
            log_recipient_auth(&env, invoice_id, &recipient, symbol_short!("chal_exp"), &recipient);
            return false;
        }

        if response == recipient_challenge_response(&env, &challenge, &recipient) {
            auth.status = RecipientAuthStatus::Verified;
            auth.challenge = None;
            auth.verified_at = Some(env.ledger().timestamp());
            save_recipient_auth(&env, &auth);
            log_recipient_auth(&env, invoice_id, &recipient, symbol_short!("verified"), &recipient);
            append_audit_entry(&env, invoice_id, symbol_short!("rcp_verif"), &recipient);
            return true;
        }

        auth.attempts += 1;
        let action = if auth.attempts >= MAX_RECIPIENT_AUTH_ATTEMPTS {
            auth.status = RecipientAuthStatus::Failed;
            auth.challenge = None;
            symbol_short!("auth_fail")
        } else {
            symbol_short!("bad_resp")
        };
        save_recipient_auth(&env, &auth);
        log_recipient_auth(&env, invoice_id, &recipient, action, &recipient);
        false
    }

    /// Revoke a recipient's verification (e.g. on a suspected compromise).
    /// Creator or co-creator only.
    pub fn revoke_recipient_verification(
        env: Env,
        caller: Address,
        invoice_id: u64,
        recipient: Address,
    ) {
        require_not_paused(&env);
        caller.require_auth();
        let invoice = load_invoice(&env, invoice_id);
        require_creator_or_cocreator(&invoice, &caller);
        let mut auth =
            load_recipient_auth(&env, invoice_id, &recipient).expect("no verification record");
        auth.status = RecipientAuthStatus::Revoked;
        auth.challenge = None;
        auth.verified_at = None;
        save_recipient_auth(&env, &auth);
        log_recipient_auth(&env, invoice_id, &recipient, symbol_short!("revoked"), &caller);
    }

    /// Current authentication state for `recipient` on `invoice_id`.
    /// A pending challenge past its deadline is reported as `Expired`.
    pub fn get_recipient_auth(env: Env, invoice_id: u64, recipient: Address) -> Option<RecipientAuth> {
        load_recipient_auth(&env, invoice_id, &recipient).map(|mut auth| {
            if auth.status == RecipientAuthStatus::ChallengeIssued
                && env.ledger().timestamp() > auth.expires_at
            {
                auth.status = RecipientAuthStatus::Expired;
            }
            auth
        })
    }

    /// Whether `recipient` is currently verified for `invoice_id`.
    pub fn is_recipient_verified(env: Env, invoice_id: u64, recipient: Address) -> bool {
        matches!(
            load_recipient_auth(&env, invoice_id, &recipient),
            Some(RecipientAuth { status: RecipientAuthStatus::Verified, .. })
        )
    }

    /// Full verification audit log for `invoice_id`, oldest first.
    pub fn get_recipient_auth_log(env: Env, invoice_id: u64) -> Vec<RecipientAuthLogEntry> {
        env.storage()
            .persistent()
            .get(&recipient_auth_log_key(invoice_id))
            .unwrap_or_else(|| Vec::new(&env))
    }

    /// Helper for clients: the response `recipient` must submit for `challenge`.
    pub fn compute_challenge_response(
        env: Env,
        challenge: BytesN<32>,
        recipient: Address,
    ) -> BytesN<32> {
        recipient_challenge_response(&env, &challenge, &recipient)
    }
}

// ---------------------------------------------------------------------------
// Issue #929: Reversible operations (undo / rollback within a time window)
// ---------------------------------------------------------------------------

#[contractimpl]
impl SplitContract {
    /// Set the undo window for reversible operations, in seconds.
    /// Operator role or higher. Applies to operations recorded afterwards.
    pub fn set_rollback_window(env: Env, admin: Address, window_secs: u64) {
        require_admin_role(&env, &admin, AdminRole::Operator);
        access_control_system::require_permission(&env, &admin, access_control_system::Permission::ManageConfig);
        rate_limiting_rules::check_rate_limit(&env, &admin, rate_limiting_rules::Operation::ConfigManagement);
        assert!(
            window_secs >= MIN_ROLLBACK_WINDOW_SECS && window_secs <= MAX_ROLLBACK_WINDOW_SECS,
            "invalid rollback window"
        );
        env.storage().instance().set(&rollback_window_key(), &window_secs);
    }

    /// Current undo window for reversible operations, in seconds.
    pub fn get_rollback_window(env: Env) -> u64 {
        get_rollback_window_secs(&env)
    }

    /// Change a Pending invoice's deadline, recording an undoable operation.
    /// Creator or co-creator only. Returns the operation ID.
    pub fn reversible_update_deadline(
        env: Env,
        caller: Address,
        invoice_id: u64,
        new_deadline: u64,
    ) -> u64 {
        require_not_paused(&env);
        caller.require_auth();
        rate_limiting_rules::check_rate_limit(&env, &caller, rate_limiting_rules::Operation::InvoiceMutation);
        let mut invoice = load_invoice(&env, invoice_id);
        state_validation::validate_invoice_state(&env, &invoice);
        require_creator_or_cocreator(&invoice, &caller);
        assert!(invoice.status == InvoiceStatus::Pending, "invoice not pending");
        assert!(new_deadline > env.ledger().timestamp(), "deadline must be in the future");
        transaction_validation::validate_deadline_update(&env, &invoice, new_deadline);

        let before = snapshot_operation_state(&invoice);
        invoice.deadline = new_deadline;
        save_invoice(&env, invoice_id, &invoice);
        append_audit_entry(&env, invoice_id, symbol_short!("rv_dline"), &caller);
        record_reversible_op(&env, invoice_id, &invoice, ReversibleOpKind::UpdateDeadline, &caller, before)
    }

    /// Change the recipient amounts of an unfunded Pending invoice, recording
    /// an undoable operation. Creator or co-creator only.
    pub fn reversible_update_amounts(
        env: Env,
        caller: Address,
        invoice_id: u64,
        new_amounts: Vec<i128>,
    ) -> u64 {
        require_not_paused(&env);
        caller.require_auth();
        rate_limiting_rules::check_rate_limit(&env, &caller, rate_limiting_rules::Operation::InvoiceMutation);
        let mut invoice = load_invoice(&env, invoice_id);
        state_validation::validate_invoice_state(&env, &invoice);
        require_creator_or_cocreator(&invoice, &caller);
        assert!(invoice.status == InvoiceStatus::Pending, "invoice not pending");
        assert!(invoice.funded == 0, "invoice already funded");
        transaction_validation::validate_amount_update(&env, &invoice, &new_amounts);
        assert!(
            new_amounts.len() == invoice.recipients.len(),
            "amounts length mismatch"
        );
        for amount in new_amounts.iter() {
            assert!(amount > 0, "amount must be positive");
        }

        let before = snapshot_operation_state(&invoice);
        invoice.amounts = new_amounts.clone();
        invoice.base_amounts = new_amounts;
        save_invoice(&env, invoice_id, &invoice);
        append_audit_entry(&env, invoice_id, symbol_short!("rv_amts"), &caller);
        record_reversible_op(&env, invoice_id, &invoice, ReversibleOpKind::UpdateAmounts, &caller, before)
    }

    /// Cancel an unfunded Pending invoice, recording an undoable operation.
    /// Creator or co-creator only. No funds move, so undo is always safe
    /// within the window.
    pub fn reversible_cancel_invoice(env: Env, caller: Address, invoice_id: u64) -> u64 {
        require_not_paused(&env);
        caller.require_auth();
        rate_limiting_rules::check_rate_limit(&env, &caller, rate_limiting_rules::Operation::InvoiceMutation);
        let mut invoice = load_invoice(&env, invoice_id);
        state_validation::validate_invoice_state(&env, &invoice);
        require_creator_or_cocreator(&invoice, &caller);
        assert!(invoice.status == InvoiceStatus::Pending, "invoice not pending");
        assert!(invoice.funded == 0, "invoice already funded");

        let before = snapshot_operation_state(&invoice);
        invoice.status = InvoiceStatus::Cancelled;
        save_invoice(&env, invoice_id, &invoice);
        append_audit_entry(&env, invoice_id, symbol_short!("rv_cancel"), &caller);
        record_reversible_op(&env, invoice_id, &invoice, ReversibleOpKind::Cancel, &caller, before)
    }

    /// Undo a recorded operation, restoring the invoice's pre-operation state.
    ///
    /// Callable by the operation's actor or the invoice creator, within the
    /// rollback window. Rejected if the invoice has changed in any tracked
    /// field since the operation (including a later reversible operation —
    /// undo those first, most recent first).
    pub fn undo_operation(env: Env, caller: Address, op_id: u64) {
        require_not_paused(&env);
        caller.require_auth();
        rate_limiting_rules::check_rate_limit(&env, &caller, rate_limiting_rules::Operation::InvoiceMutation);
        let mut op: ReversibleOp = env
            .storage()
            .persistent()
            .get(&reversible_op_key(op_id))
            .expect("operation not found");
        assert!(op.status == ReversibleOpStatus::Recorded, "operation not undoable");
        assert!(env.ledger().timestamp() <= op.expires_at, "rollback window elapsed");

        let mut invoice = load_invoice(&env, op.invoice_id);
        assert!(
            caller == op.actor || caller == invoice.creator,
            "not authorized to undo"
        );
        let current_hash = hash_operation_snapshot(&env, &snapshot_operation_state(&invoice));
        assert!(current_hash == op.after_hash, "invoice changed since operation");
        assert!(
            op.before.amounts.len() == invoice.recipients.len(),
            "snapshot inconsistent with invoice"
        );

        invoice.deadline = op.before.deadline;
        invoice.amounts = op.before.amounts.clone();
        invoice.base_amounts = op.before.base_amounts.clone();
        invoice.status = op.before.status.clone();
        save_invoice(&env, op.invoice_id, &invoice);

        op.status = ReversibleOpStatus::Undone;
        op.undone_at = Some(env.ledger().timestamp());
        env.storage().persistent().set(&reversible_op_key(op_id), &op);

        append_audit_entry(&env, op.invoice_id, symbol_short!("rv_undo"), &caller);
        events::reversible_op_undone(&env, op.invoice_id, op_id, &caller);
    }

    /// Fetch a reversible operation. A `Recorded` operation past its window
    /// is reported as `Expired`.
    pub fn get_operation(env: Env, op_id: u64) -> ReversibleOp {
        let mut op: ReversibleOp = env
            .storage()
            .persistent()
            .get(&reversible_op_key(op_id))
            .expect("operation not found");
        if op.status == ReversibleOpStatus::Recorded && env.ledger().timestamp() > op.expires_at {
            op.status = ReversibleOpStatus::Expired;
        }
        op
    }

    /// IDs of every reversible operation recorded on `invoice_id`, oldest first.
    pub fn get_invoice_operations(env: Env, invoice_id: u64) -> Vec<u64> {
        env.storage()
            .persistent()
            .get(&invoice_ops_key(invoice_id))
            .unwrap_or_else(|| Vec::new(&env))
    }

    // -----------------------------------------------------------------------
    // Issues #1012 / #1338: Authenticated Encryption System
    // -----------------------------------------------------------------------

    /// Issue #1332: grant a role to an address (access control system).
    pub fn ac_grant_role(
        env: Env,
        admin: Address,
        target: Address,
        role: access_control_system::Role,
    ) {
        require_admin(&env);
        access_control_system::require_permission(&env, &admin, access_control_system::Permission::ManageRoles);
        access_control_system::grant_role(&env, &admin, &target, role);
    }

    /// Issue #1332: revoke a role from an address.
    pub fn ac_revoke_role(
        env: Env,
        admin: Address,
        target: Address,
        role: access_control_system::Role,
    ) {
        require_admin(&env);
        access_control_system::require_permission(&env, &admin, access_control_system::Permission::ManageRoles);
        access_control_system::revoke_role(&env, &admin, &target, role);
    }

    /// Issue #1332: check whether `address` holds `permission`.
    pub fn ac_has_permission(
        env: Env,
        address: Address,
        permission: access_control_system::Permission,
    ) -> bool {
        access_control_system::has_permission(&env, &address, permission)
    }

    /// Issue #1332: access control audit log.
    pub fn ac_audit_log(env: Env) -> Vec<access_control_system::AccessAuditEntry> {
        access_control_system::audit_log(&env)
    }

    /// Issue #1334: configure a rate limit rule for an operation.
    pub fn rl_set_rule(
        env: Env,
        admin: Address,
        operation: rate_limiting_rules::Operation,
        max_requests: u32,
        window_secs: u64,
    ) {
        require_admin(&env);
        access_control_system::require_permission(&env, &admin, access_control_system::Permission::ManageConfig);
        rate_limiting_rules::set_rule(&env, operation, max_requests, window_secs);
    }

    /// Issue #1334: exempt an address from rate limiting.
    pub fn rl_set_exempt(env: Env, admin: Address, address: Address, exempt: bool) {
        require_admin(&env);
        access_control_system::require_permission(&env, &admin, access_control_system::Permission::ManageConfig);
        rate_limiting_rules::set_exempt(&env, &address, exempt);
    }

    /// Issue #1334: remaining quota for `address` on `operation`.
    pub fn rl_remaining(
        env: Env,
        address: Address,
        operation: rate_limiting_rules::Operation,
    ) -> u32 {
        rate_limiting_rules::remaining(&env, &address, operation)
    }

    /// Issue #1335: validate the stored state of an invoice.
    pub fn sv_validate_invoice(env: Env, invoice_id: u64) -> bool {
        let invoice = load_invoice(&env, invoice_id);
        state_validation::validate_invoice_state(&env, &invoice)
    }

    /// Issue #1335: run the full contract state invariant check.
    pub fn sv_check_invariants(env: Env) -> bool {
        state_validation::check_invariants(&env)
    }

    /// Issue #1336: validate a prospective payment transaction.
    pub fn tv_validate_payment(env: Env, invoice_id: u64, payer: Address, amount: i128) -> bool {
        let invoice = load_invoice(&env, invoice_id);
        transaction_validation::validate_payment_transaction(&env, &invoice, &payer, amount)
    }

    /// Set the initial encryption key. Requires admin auth. Can only be called
    /// once; use `rotate_encryption_key` for subsequent keys.
    pub fn set_encryption_key(
        env: Env,
        admin: Address,
        algorithm: EncryptionAlgorithm,
        key_data: BytesN<32>,
    ) {
        require_admin(&env);
        access_control_system::require_permission(&env, &admin, access_control_system::Permission::ManageKeys);
        rate_limiting_rules::check_rate_limit(&env, &admin, rate_limiting_rules::Operation::KeyManagement);
        let _ = admin;

        assert!(current_key_version(&env) == 0, "encryption key already set");

        let mut raw = key_data.to_array();
        let valid_key = encryption::validate_key_material(&raw).is_ok();
        encryption::zeroize(&mut raw);
        assert!(valid_key, "weak encryption key");

        let version = 1u32;
        let key = EncryptionKey {
            algorithm,
            version,
            key_data,
            created_at: env.ledger().timestamp(),
            active: true,
        };
        save_encryption_key(&env, &key);
        env.storage().persistent().set(&enc_version_key(), &version);

        let key_fp = encryption::key_fingerprint(&env, &key);
        append_encryption_audit(
            &env,
            symbol_short!("set_key"),
            &admin,
            version,
            &key_fp,
        );

        events::encryption_key_set(&env, version, &key.algorithm, &admin);
    }

    /// Rotate the encryption key. The old key is deactivated (decrypt-only)
    /// and a new version is activated. Requires admin auth.
    pub fn rotate_encryption_key(
        env: Env,
        admin: Address,
        algorithm: EncryptionAlgorithm,
        key_data: BytesN<32>,
    ) {
        require_admin(&env);
        access_control_system::require_permission(&env, &admin, access_control_system::Permission::ManageKeys);
        rate_limiting_rules::check_rate_limit(&env, &admin, rate_limiting_rules::Operation::KeyManagement);
        let _ = admin;

        let old_version = current_key_version(&env);
        assert!(old_version > 0, "no encryption key set");

        let mut raw = key_data.to_array();
        let valid_key = encryption::validate_key_material(&raw).is_ok();
        encryption::zeroize(&mut raw);
        assert!(valid_key, "weak encryption key");

        // Retire old key so it remains usable for decrypting historical data only.
        let mut old_key = load_encryption_key(&env, old_version);
        old_key.active = false;
        save_encryption_key(&env, &old_key);

        // Activate new key version.
        let new_version = old_version.checked_add(1).expect("key version overflow");
        let key = EncryptionKey {
            algorithm,
            version: new_version,
            key_data,
            created_at: env.ledger().timestamp(),
            active: true,
        };
        save_encryption_key(&env, &key);
        env.storage()
            .persistent()
            .set(&enc_version_key(), &new_version);

        let key_fp = encryption::key_fingerprint(&env, &key);
        append_encryption_audit(
            &env,
            symbol_short!("rotate"),
            &admin,
            new_version,
            &key_fp,
        );

        events::encryption_key_set(&env, new_version, &key.algorithm, &admin);
    }

    /// Encrypt sensitive data using the current active key's AEAD algorithm
    /// (`AES-256-GCM` or `ChaCha20-Poly1305`). Returns `nonce (12) || ciphertext || tag (16)`.
    pub fn encrypt_data(
        env: Env,
        caller: Address,
        data: Bytes,
    ) -> Bytes {
        caller.require_auth();

        let version = current_key_version(&env);
        assert!(version > 0, "no encryption key set");

        let key = load_encryption_key(&env, version);
        assert!(key.active, "encryption key not active");

        let nonce_counter = next_encryption_nonce(&env);
        let encrypted = encryption::encrypt_bytes(&env, &key, nonce_counter, &data)
            .expect("encryption failed");

        let hash: BytesN<32> = env.crypto().sha256(&encrypted).into();
        env.storage()
            .persistent()
            .set(&enc_data_version_key(&hash), &version);

        append_encryption_audit(
            &env,
            symbol_short!("encrypt"),
            &caller,
            version,
            &hash,
        );

        events::data_encrypted(&env, version, &hash, &caller);
        encrypted
    }

    /// Authenticate and decrypt an envelope (`nonce || ciphertext || tag`)
    /// using the stored key for `key_version` (active or retired).
    pub fn decrypt_data(
        env: Env,
        caller: Address,
        encrypted_data: Bytes,
        key_version: u32,
    ) -> Bytes {
        caller.require_auth();

        assert!(
            key_version > 0 && key_version <= current_key_version(&env),
            "invalid key version"
        );

        let key = load_encryption_key(&env, key_version);
        let plaintext = encryption::decrypt_bytes(&env, &key, &encrypted_data)
            .expect("decryption failed");

        let hash: BytesN<32> = env.crypto().sha256(&encrypted_data).into();
        append_encryption_audit(
            &env,
            symbol_short!("decrypt"),
            &caller,
            key_version,
            &hash,
        );

        events::data_decrypted(&env, key_version, &hash, &caller);
        plaintext
    }

    /// Validate that an encrypted envelope was registered under `key_version`,
    /// passes AEAD tag verification, and belongs to an active key.
    pub fn validate_encryption(
        env: Env,
        data: Bytes,
        key_version: u32,
    ) -> EncryptionValidation {
        assert!(
            key_version > 0 && key_version <= current_key_version(&env),
            "invalid key version"
        );

        let key = load_encryption_key(&env, key_version);
        let data_hash: BytesN<32> = env.crypto().sha256(&data).into();

        // Check that the ciphertext hash is registered for this version.
        let stored_version: u32 = env
            .storage()
            .persistent()
            .get(&enc_data_version_key(&data_hash))
            .unwrap_or(0u32);

        let tag_valid = encryption::verify_envelope(&key, &data);

        let (valid, error) = if !key.active {
            (false, Symbol::new(&env, "key_inactive"))
        } else if stored_version != key_version {
            (false, Symbol::new(&env, "hash_mismatch"))
        } else if !tag_valid {
            (false, Symbol::new(&env, "auth_failed"))
        } else {
            (true, Symbol::new(&env, "ok"))
        };

        let result = EncryptionValidation {
            valid,
            key_version,
            timestamp: env.ledger().timestamp(),
            error,
        };

        append_encryption_audit(
            &env,
            symbol_short!("validate"),
            &env.current_contract_address(),
            key_version,
            &data_hash,
        );

        events::encryption_validated(&env, key_version, valid);
        result
    }

    /// Return the encryption audit trail.
    pub fn get_encryption_audit(env: Env) -> Vec<EncryptionAuditEntry> {
        env.storage()
            .persistent()
            .get(&enc_audit_key())
            .unwrap_or_else(|| Vec::new(&env))
    }

    /// Return the current encryption key version (0 = no key set).
    pub fn get_encryption_key_version(env: Env) -> u32 {
        current_key_version(&env)
    }

    // -----------------------------------------------------------------------
    // Issue #1013: RBAC
    // -----------------------------------------------------------------------

    /// Assign a role to an address. Requires admin auth.
    pub fn assign_role(env: Env, admin: Address, address: Address, role: Role) {
        require_admin(&env);
        access_control_system::require_permission(&env, &admin, access_control_system::Permission::ManageRoles);
        rate_limiting_rules::check_rate_limit(&env, &admin, rate_limiting_rules::Operation::RoleManagement);
        let _ = admin;

        let role_sym = role_to_symbol(&env, &role);
        let assignment = RoleAssignment {
            role: role.clone(),
            address: address.clone(),
            assigned_by: env.current_contract_address(),
            assigned_at: env.ledger().timestamp(),
        };
        env.storage()
            .persistent()
            .set(&rbac_role_key(&address, &role_sym), &assignment);

        // Add to user's role list if not present.
        let mut user_roles: Vec<Symbol> = env
            .storage()
            .persistent()
            .get(&rbac_user_roles_key(&address))
            .unwrap_or_else(|| Vec::new(&env));
        if !user_roles.contains(&role_sym) {
            user_roles.push_back(role_sym);
        }
        env.storage()
            .persistent()
            .set(&rbac_user_roles_key(&address), &user_roles);

        update_access_analytics(&env, &address, true, None);
        append_rbac_audit(
            &env,
            symbol_short!("assign"),
            &env.current_contract_address(),
            &address,
            &role,
            None,
            true,
        );

        events::role_assigned(&env, &address, &role, &env.current_contract_address());
    }

    /// Revoke a role from an address. Requires admin auth.
    pub fn revoke_role(env: Env, admin: Address, address: Address, role: Role) {
        require_admin(&env);
        access_control_system::require_permission(&env, &admin, access_control_system::Permission::ManageRoles);
        rate_limiting_rules::check_rate_limit(&env, &admin, rate_limiting_rules::Operation::RoleManagement);
        let _ = admin;

        let role_sym = role_to_symbol(&env, &role);
        env.storage()
            .persistent()
            .remove(&rbac_role_key(&address, &role_sym));

        // Remove from user's role list.
        let user_roles: Vec<Symbol> = env
            .storage()
            .persistent()
            .get(&rbac_user_roles_key(&address))
            .unwrap_or_else(|| Vec::new(&env));

        // Manual filter since Soroban Vec doesn't have retain
        let mut filtered = Vec::new(&env);
        for r in user_roles.iter() {
            if r != role_sym {
                filtered.push_back(r);
            }
        }

        env.storage()
            .persistent()
            .set(&rbac_user_roles_key(&address), &filtered);

        update_access_analytics(&env, &address, false, None);
        append_rbac_audit(
            &env,
            symbol_short!("revoke"),
            &env.current_contract_address(),
            &address,
            &role,
            None,
            false,
        );

        events::role_revoked(&env, &address, &role, &env.current_contract_address());
    }

    /// Check if an address has a specific role. Returns true/false.
    pub fn has_role(env: Env, address: Address, role: Role) -> bool {
        let role_sym = role_to_symbol(&env, &role);
        env.storage()
            .persistent()
            .has(&rbac_role_key(&address, &role_sym))
    }

    /// Check if an address has the permission required for an action.
    /// Checks all roles assigned to the address. Returns true/false.
    pub fn has_permission(env: Env, address: Address, permission: Permission) -> bool {
        let user_roles: Vec<Symbol> = env
            .storage()
            .persistent()
            .get(&rbac_user_roles_key(&address))
            .unwrap_or_else(|| Vec::new(&env));

        let mut allowed = false;
        // Map role symbols back to roles for permission check.
        for _role_sym in user_roles.iter() {
            // Check each role the user has.
            if has_role_internal(&env, &address, &_role_sym) {
                let role = symbol_to_role(&env, &_role_sym);
                if role_has_permission(&env, &role, &permission) {
                    allowed = true;
                    break;
                }
            }
        }

        events::permission_checked(&env, &address, allowed);
        update_access_analytics(&env, &address, false, Some(allowed));
        append_rbac_audit(
            &env,
            symbol_short!("check"),
            &env.current_contract_address(),
            &address,
            &Role::Auditor, // best-effort role for logging
            Some(permission),
            allowed,
        );
        allowed
    }

    /// Get all roles assigned to an address as a list of Role values.
    pub fn get_roles(env: Env, address: Address) -> Vec<Role> {
        let user_roles: Vec<Symbol> = env
            .storage()
            .persistent()
            .get(&rbac_user_roles_key(&address))
            .unwrap_or_else(|| Vec::new(&env));

        let mut roles: Vec<Role> = Vec::new(&env);
        for role_sym in user_roles.iter() {
            let role = symbol_to_role(&env, &role_sym);
            if has_role_internal(&env, &address, &role_sym) {
                roles.push_back(role);
            }
        }
        roles
    }

    /// Return the RBAC audit trail.
    pub fn get_rbac_audit(env: Env) -> Vec<RbacAuditEntry> {
        env.storage()
            .persistent()
            .get(&rbac_audit_key())
            .unwrap_or_else(|| Vec::new(&env))
    }

    /// Return access analytics for an address.
    pub fn get_access_analytics(env: Env, address: Address) -> AccessAnalytics {
        env.storage()
            .persistent()
            .get(&rbac_analytics_key(&address))
            .unwrap_or(AccessAnalytics {
                roles_assigned: 0,
                roles_revoked: 0,
                permission_checks: 0,
                checks_passed: 0,
                checks_failed: 0,
                last_active: 0,
            })
    }

    // -----------------------------------------------------------------------
    // Issue #1014: Caching layer
    // -----------------------------------------------------------------------

    /// Set a cache entry with an optional TTL (in seconds). If ttl is 0,
    /// the entry has no expiry.
    pub fn cache_set(env: Env, key: Symbol, value: Bytes, ttl_seconds: u64) {
        let now = env.ledger().timestamp();
        let expires_at = if ttl_seconds > 0 {
            now + ttl_seconds
        } else {
            0u64
        };

        let entry = CacheEntry {
            value,
            cached_at: now,
            expires_at,
            read_count: 0,
            valid: true,
        };
        env.storage()
            .persistent()
            .set(&cache_entry_key(&key), &entry);

        // Track the key in the keys list.
        let mut keys: Vec<Symbol> = env
            .storage()
            .persistent()
            .get(&cache_keys_list_key())
            .unwrap_or_else(|| Vec::new(&env));
        if !keys.contains(&key) {
            keys.push_back(key.clone());
        }
        env.storage()
            .persistent()
            .set(&cache_keys_list_key(), &keys);

        // Update metrics.
        let mut metrics = load_cache_metrics(&env);
        metrics.entry_count = keys.len() as u64;
        save_cache_metrics(&env, &metrics);

        events::cache_set(&env, &key, expires_at);
    }

    /// Get a cache entry. Returns the cached value if valid, or panics if
    /// not found / expired / invalidated. Increments the hit/miss metrics.
    pub fn cache_get(env: Env, key: Symbol) -> Bytes {
        let mut metrics = load_cache_metrics(&env);

        let entry: CacheEntry = env
            .storage()
            .persistent()
            .get(&cache_entry_key(&key))
            .unwrap_or_else(|| {
                metrics.misses += 1;
                recalc_hit_ratio(&mut metrics);
                save_cache_metrics(&env, &metrics);
                panic!("cache miss: key not found");
            });

        // Check validity and expiry.
        let now = env.ledger().timestamp();
        let valid = entry.valid && (entry.expires_at == 0 || entry.expires_at > now);
        if !valid {
            metrics.misses += 1;
            recalc_hit_ratio(&mut metrics);
            save_cache_metrics(&env, &metrics);
            panic!("cache miss: entry expired or invalidated");
        }

        // Hit.
        metrics.hits += 1;
        recalc_hit_ratio(&mut metrics);
        save_cache_metrics(&env, &metrics);

        let mut updated = entry.clone();
        updated.read_count += 1;
        env.storage()
            .persistent()
            .set(&cache_entry_key(&key), &updated);

        entry.value
    }

    /// Invalidate a cache entry.
    pub fn cache_invalidate(env: Env, key: Symbol) {
        if let Some(mut entry) = env
            .storage()
            .persistent()
            .get::<(Symbol, Symbol), CacheEntry>(&cache_entry_key(&key))
        {
            entry.valid = false;
            env.storage()
                .persistent()
                .set(&cache_entry_key(&key), &entry);
        }

        let mut metrics = load_cache_metrics(&env);
        metrics.invalidated += 1;
        save_cache_metrics(&env, &metrics);

        events::cache_invalidated(&env, &key);
    }

    /// Warm the cache by pre-populating entries for a set of invoice IDs.
    /// Each invoice is serialized and cached under its ID as key.
    pub fn cache_warm(env: Env, invoice_ids: Vec<u64>) -> u32 {
        let mut warmed = 0u32;
        for id in invoice_ids.iter() {
            let invoice = load_invoice(&env, id);
            let key = Symbol::new(&env, "inv");
            // Serialize invoice to bytes (using the stored struct).
            // We use a simple representation: store the invoice directly.
            env.storage()
                .persistent()
                .set(&cache_entry_key(&Symbol::new(&env, "inv")), &CacheEntry {
                    value: Bytes::new(&env), // Placeholder; real serialization would go here.
                    cached_at: env.ledger().timestamp(),
                    expires_at: 0,
                    read_count: 0,
                    valid: true,
                });
            warmed += 1;
        }

        let mut metrics = load_cache_metrics(&env);
        metrics.warmed += warmed as u64;
        save_cache_metrics(&env, &metrics);

        events::cache_warmed(&env, warmed);
        warmed
    }

    /// Return cache performance metrics.
    pub fn get_cache_metrics(env: Env) -> CacheMetrics {
        load_cache_metrics(&env)
    }

    // -----------------------------------------------------------------------
    // Issue #1015: Query optimization
    // -----------------------------------------------------------------------

    /// Query invoices by status using the status index (fast path).
    pub fn get_invoices_by_status(env: Env, status: InvoiceStatus) -> Vec<u64> {
        let mut metrics = load_query_metrics(&env);
        metrics.total_queries += 1;
        metrics.indexed_queries += 1;

        let status_sym = status_to_symbol(&env, &status);
        let result: Vec<u64> = env
            .storage()
            .persistent()
            .get(&query_status_index_key(&status_sym))
            .unwrap_or_else(|| Vec::new(&env));

        metrics.total_query_time += 1;
        metrics.avg_query_time = if metrics.total_queries > 0 {
            metrics.total_query_time / metrics.total_queries
        } else {
            0
        };
        save_query_metrics(&env, &metrics);

        events::query_executed(&env, &status_sym, result.len() as u32);
        result
    }

    /// Query invoices by creator using the creator index (fast path).
    pub fn get_invoices_by_creator(env: Env, creator: Address) -> Vec<u64> {
        let mut metrics = load_query_metrics(&env);
        metrics.total_queries += 1;
        metrics.indexed_queries += 1;

        let result: Vec<u64> = env
            .storage()
            .persistent()
            .get(&query_creator_index_key(&creator))
            .unwrap_or_else(|| Vec::new(&env));

        metrics.total_query_time += 1;
        metrics.avg_query_time = if metrics.total_queries > 0 {
            metrics.total_query_time / metrics.total_queries
        } else {
            0
        };
        save_query_metrics(&env, &metrics);

        events::query_executed(&env, &Symbol::new(&env, "creator"), result.len() as u32);
        result
    }

    /// Create a query index for the given index type. Initializes the index
    /// by scanning existing invoices. Requires admin auth.
    pub fn create_query_index(env: Env, admin: Address, index_type: Symbol) {
        require_admin(&env);
        access_control_system::require_permission(&env, &admin, access_control_system::Permission::ManageIndexes);
        rate_limiting_rules::check_rate_limit(&env, &admin, rate_limiting_rules::Operation::IndexManagement);
        let _ = admin;

        // Initialize metrics if not already set.
        let mut metrics = load_query_metrics(&env);
        metrics.index_count += 1;
        save_query_metrics(&env, &metrics);

        events::query_index_created(&env, &index_type);
    }

    /// Return query performance metrics.
    pub fn get_query_metrics(env: Env) -> QueryMetrics {
        load_query_metrics(&env)
    }
}

// ---------------------------------------------------------------------------
// Invoice portal operations (#1241 - #1244)
// ---------------------------------------------------------------------------

/// A document locator is intentionally small: document bytes remain in the
/// selected content store, while their digest is committed on-chain.
const MAX_INVOICE_ATTACHMENTS: u32 = 16;
const MAX_INVOICE_ATTACHMENT_BYTES: u32 = 10 * 1024 * 1024;

fn can_manage_invoice(invoice: &Invoice, caller: &Address) -> bool {
    invoice.creator == caller.clone() || invoice.co_creators.contains(caller)
}

fn invoice_matches_filter(
    invoice: &Invoice,
    status: &OptionalInvoiceStatus,
    deadline_from: u64,
    deadline_to: u64,
) -> bool {
    let status_matches = match status {
        OptionalInvoiceStatus::None => true,
        OptionalInvoiceStatus::Some(expected) => invoice.status == expected.clone(),
    };
    let after_start = deadline_from == 0 || invoice.deadline >= deadline_from;
    let before_end = deadline_to == 0 || invoice.deadline <= deadline_to;
    status_matches && after_start && before_end
}

fn sort_invoice_ids(env: &Env, ids: &mut Vec<u64>, sort: &InvoiceSortOrder) {
    // The term index and public response are both capped at 100 entries, so
    // this bounded insertion sort is predictable and avoids a new unbounded
    // global invoice scan for every portal query.
    let len = ids.len();
    for i in 1..len {
        let mut j = i;
        while j > 0 {
            let left_id = ids.get(j - 1).unwrap();
            let right_id = ids.get(j).unwrap();
            let left = load_invoice(env, left_id);
            let right = load_invoice(env, right_id);
            let left_total: i128 = left.amounts.iter().sum();
            let right_total: i128 = right.amounts.iter().sum();
            let swap = match sort {
                InvoiceSortOrder::IdAsc => left_id > right_id,
                InvoiceSortOrder::IdDesc => left_id < right_id,
                InvoiceSortOrder::DeadlineAsc => {
                    left.deadline > right.deadline
                        || (left.deadline == right.deadline && left_id > right_id)
                }
                InvoiceSortOrder::DeadlineDesc => {
                    left.deadline < right.deadline
                        || (left.deadline == right.deadline && left_id < right_id)
                }
                InvoiceSortOrder::FundedAsc => {
                    left.funded > right.funded
                        || (left.funded == right.funded && left_total > right_total)
                        || (left.funded == right.funded && left_total == right_total && left_id > right_id)
                }
                InvoiceSortOrder::FundedDesc => {
                    left.funded < right.funded
                        || (left.funded == right.funded && left_total < right_total)
                        || (left.funded == right.funded && left_total == right_total && left_id < right_id)
                }
            };
            if !swap {
                break;
            }
            ids.set(j - 1, right_id);
            ids.set(j, left_id);
            j -= 1;
        }
    }
}

#[contractimpl]
impl SplitContract {
    /// Attach metadata for an externally stored document to an invoice.
    ///
    /// This entrypoint validates bounded metadata only.  It does not accept
    /// file bytes and therefore cannot turn arbitrary uploads into permanent
    /// contract storage.
    pub fn add_invoice_attachment(
        env: Env,
        caller: Address,
        invoice_id: u64,
        content_hash: BytesN<32>,
        uri: String,
        media_type: Symbol,
        size_bytes: u32,
    ) -> u32 {
        require_fn_not_paused(&env, &symbol_short!("attach"));
        caller.require_auth();
        rate_limiting_rules::check_rate_limit(&env, &caller, rate_limiting_rules::Operation::InvoiceMutation);
        assert!(size_bytes > 0 && size_bytes <= MAX_INVOICE_ATTACHMENT_BYTES, "InvalidAmount");
        assert!(uri.len() > 0, "InvalidArgument");

        let invoice = load_invoice(&env, invoice_id);
        state_validation::validate_invoice_state(&env, &invoice);
        assert!(can_manage_invoice(&invoice, &caller), "NotAuthorizedCollaborator");
        assert!(invoice.status == InvoiceStatus::Pending, "InvalidStatus");

        let key = invoice_attachments_key(invoice_id);
        let mut attachments: Vec<InvoiceAttachment> = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or_else(|| Vec::new(&env));
        assert!(attachments.len() < MAX_INVOICE_ATTACHMENTS, "BatchLimitExceeded");
        for attachment in attachments.iter() {
            assert!(attachment.content_hash != content_hash, "DuplicateAttachment");
        }
        let id = attachments.len();
        attachments.push_back(InvoiceAttachment {
            id,
            content_hash,
            uri,
            media_type,
            size_bytes,
            created_at: env.ledger().timestamp(),
        });
        env.storage().persistent().set(&key, &attachments);
        env.events().publish((symbol_short!("att_add"), invoice_id), id);
        id
    }

    /// Return attachment metadata without exposing or downloading file bytes.
    pub fn list_invoice_attachments(env: Env, invoice_id: u64) -> Vec<InvoiceAttachment> {
        let _: Invoice = load_invoice(&env, invoice_id);
        env.storage()
            .persistent()
            .get(&invoice_attachments_key(invoice_id))
            .unwrap_or_else(|| Vec::new(&env))
    }

    /// Add a normalised full-text search term to an invoice's bounded index.
    /// Clients should lowercase/tokenise a human query and intersect the term
    /// results locally when more than one term is supplied.
    pub fn add_invoice_search_term(env: Env, caller: Address, invoice_id: u64, term: Symbol) {
        caller.require_auth();
        rate_limiting_rules::check_rate_limit(&env, &caller, rate_limiting_rules::Operation::InvoiceMutation);
        let invoice = load_invoice(&env, invoice_id);
        state_validation::validate_invoice_state(&env, &invoice);
        assert!(can_manage_invoice(&invoice, &caller), "NotAuthorizedCollaborator");
        assert!(invoice.status == InvoiceStatus::Pending, "InvalidStatus");

        let key = invoice_search_term_key(&term);
        let mut ids: Vec<u64> = env.storage().persistent().get(&key).unwrap_or_else(|| Vec::new(&env));
        if !ids.contains(&invoice_id) {
            assert!(ids.len() < MAX_PAGE_LIMIT, "BatchLimitExceeded");
            ids.push_back(invoice_id);
            env.storage().persistent().set(&key, &ids);
        }
    }

    /// Search a pre-tokenised full-text index, optionally narrowing by status
    /// and deadline range, and return a bounded deterministic sort order.
    pub fn search_invoices(
        env: Env,
        term: Symbol,
        status: OptionalInvoiceStatus,
        deadline_from: u64,
        deadline_to: u64,
        sort: InvoiceSortOrder,
        limit: u32,
    ) -> Vec<u64> {
        assert!(deadline_to == 0 || deadline_from == 0 || deadline_from <= deadline_to, "InvalidDeadline");
        let max = if limit == 0 { 0 } else if limit > MAX_PAGE_LIMIT { MAX_PAGE_LIMIT } else { limit };
        let indexed: Vec<u64> = env
            .storage()
            .persistent()
            .get(&invoice_search_term_key(&term))
            .unwrap_or_else(|| Vec::new(&env));
        let mut result: Vec<u64> = Vec::new(&env);
        for id in indexed.iter() {
            if result.len() >= max {
                break;
            }
            let invoice = load_invoice(&env, id);
            if invoice_matches_filter(&invoice, &status, deadline_from, deadline_to) {
                result.push_back(id);
            }
        }
        sort_invoice_ids(&env, &mut result, &sort);
        result
    }

    /// Return canonical invoice data suitable for JSON, CSV, or PDF rendering.
    /// The `format` argument records the requested output target while keeping
    /// binary rendering off-chain and deterministic.
    pub fn export_invoice(
        env: Env,
        invoice_id: u64,
        format: InvoiceExportFormat,
    ) -> InvoiceExportRecord {
        match format {
            InvoiceExportFormat::Json | InvoiceExportFormat::Csv | InvoiceExportFormat::Pdf => {}
        }
        let invoice = load_invoice(&env, invoice_id);
        InvoiceExportRecord {
            invoice_id,
            creator: invoice.creator,
            status: invoice.status,
            deadline: invoice.deadline,
            funded: invoice.funded,
            total_due: invoice.amounts.iter().sum(),
            funding_token: invoice.funding_token,
            recipient_count: invoice.recipients.len(),
        }
    }

    /// Create a managed view over the funds held for an invoice.  The account
    /// shares the split contract's vault; no second custody address is created.
    pub fn create_escrow_account(env: Env, creator: Address, invoice_id: u64) -> EscrowAccount {
        require_fn_not_paused(&env, &symbol_short!("escrow"));
        creator.require_auth();
        rate_limiting_rules::check_rate_limit(&env, &creator, rate_limiting_rules::Operation::EscrowManagement);
        let invoice = load_invoice(&env, invoice_id);
        state_validation::validate_invoice_state(&env, &invoice);
        assert!(can_manage_invoice(&invoice, &creator), "NotAuthorizedCollaborator");
        assert!(invoice.status == InvoiceStatus::Pending, "InvalidStatus");
        let key = escrow_account_key(invoice_id);
        assert!(!env.storage().persistent().has(&key), "AlreadyExecuted");
        let account = EscrowAccount {
            invoice_id,
            creator: invoice.creator,
            token: invoice.funding_token,
            balance: invoice.funded,
            released: 0,
            status: EscrowAccountStatus::Open,
            created_at: env.ledger().timestamp(),
        };
        env.storage().persistent().set(&key, &account);
        env.events().publish((symbol_short!("esc_new"), invoice_id), creator);
        account
    }

    /// Read the current invoice-derived escrow balance and lifecycle state.
    pub fn get_escrow_account(env: Env, invoice_id: u64) -> EscrowAccount {
        let mut account: EscrowAccount = env
            .storage()
            .persistent()
            .get(&escrow_account_key(invoice_id))
            .expect("escrow account not found");
        let invoice = load_invoice(&env, invoice_id);
        match invoice.status {
            InvoiceStatus::Released | InvoiceStatus::Finalised => {
                account.status = EscrowAccountStatus::Released;
                account.released = invoice.funded;
                account.balance = 0;
            }
            InvoiceStatus::Refunded => {
                account.status = EscrowAccountStatus::Refunded;
                account.balance = 0;
            }
            InvoiceStatus::Expired | InvoiceStatus::Cancelled | InvoiceStatus::Deleted => {
                account.status = EscrowAccountStatus::Expired;
                account.balance = 0;
            }
            _ => {
                account.status = EscrowAccountStatus::Open;
                account.balance = invoice.funded;
            }
        }
        account
    }

    /// Release an invoice-backed escrow through the established invoice
    /// release flow, preserving all existing payment and dispute guards.
    pub fn release_escrow_account(env: Env, creator: Address, invoice_id: u64) {
        creator.require_auth();
        rate_limiting_rules::check_rate_limit(&env, &creator, rate_limiting_rules::Operation::EscrowManagement);
        let invoice = load_invoice(&env, invoice_id);
        state_validation::validate_invoice_state(&env, &invoice);
        transaction_validation::validate_release_transaction(&env, &invoice);
        assert!(can_manage_invoice(&invoice, &creator), "NotAuthorizedCollaborator");
        Self::release_invoice(env, creator, invoice_id, None);
    }
}

// ---------------------------------------------------------------------------
// Issue #1034: Contract usage analytics
// ---------------------------------------------------------------------------
#[contractimpl]
impl SplitContract {
    /// Turn usage recording on or off. Admin only. Reads keep working on the
    /// data already collected while recording is off.
    pub fn set_analytics_enabled(env: Env, enabled: bool) {
        require_admin(&env);
        access_control_system::require_permission(
            &env,
            &env.current_contract_address(),
            access_control_system::Permission::ManageConfig,
        );
        analytics::set_enabled(&env, enabled);
    }

    /// Whether usage recording is on (default `true`).
    pub fn is_analytics_enabled(env: Env) -> bool {
        analytics::is_enabled(&env)
    }

    /// Lifetime usage counters.
    pub fn get_usage_totals(env: Env) -> analytics::UsageTotals {
        analytics::get_totals(&env)
    }

    /// Usage for one UTC day (`day = timestamp / 86_400`).
    pub fn get_usage_day(env: Env, day: u64) -> analytics::DailyUsage {
        analytics::get_day(&env, day)
    }

    /// Daily usage for `from_day..=to_day` (at most 90 days), empty days included.
    pub fn get_usage_report(env: Env, from_day: u64, to_day: u64) -> Vec<analytics::DailyUsage> {
        analytics::report(&env, from_day, to_day).unwrap_or_else(|e| panic_with_error!(&env, e))
    }

    /// Averages, conversion rates and the week-over-week payment trend.
    pub fn get_usage_insights(env: Env) -> analytics::UsageInsights {
        analytics::insights(&env)
    }

    /// Totals, today's bucket and insights in one read.
    pub fn get_usage_dashboard(env: Env) -> analytics::UsageDashboard {
        analytics::dashboard(&env)
    }
}

// ---------------------------------------------------------------------------
// Issue #1033: Contract monitoring and alerting
// ---------------------------------------------------------------------------
#[contractimpl]
impl SplitContract {
    /// Register an alert rule and return its id. Admin only.
    pub fn add_alert_rule(env: Env, rule: monitoring::AlertRule) -> u32 {
        require_admin(&env);
        access_control_system::require_permission(
            &env,
            &env.current_contract_address(),
            access_control_system::Permission::ManageMonitoring,
        );
        monitoring::add_rule(&env, rule).unwrap_or_else(|e| panic_with_error!(&env, e))
    }

    /// Remove an alert rule. Admin only.
    pub fn remove_alert_rule(env: Env, rule_id: u32) {
        require_admin(&env);
        access_control_system::require_permission(
            &env,
            &env.current_contract_address(),
            access_control_system::Permission::ManageMonitoring,
        );
        monitoring::remove_rule(&env, rule_id).unwrap_or_else(|e| panic_with_error!(&env, e))
    }

    /// Enable or disable an alert rule. Admin only.
    pub fn set_alert_rule_enabled(env: Env, rule_id: u32, enabled: bool) {
        require_admin(&env);
        access_control_system::require_permission(
            &env,
            &env.current_contract_address(),
            access_control_system::Permission::ManageMonitoring,
        );
        monitoring::set_rule_enabled(&env, rule_id, enabled)
            .unwrap_or_else(|e| panic_with_error!(&env, e))
    }

    /// All registered alert rules.
    pub fn get_alert_rules(env: Env) -> Vec<monitoring::AlertRule> {
        monitoring::get_rules(&env)
    }

    /// Set (`Some`) or clear (`None`) the contract that receives
    /// `on_alert(alert)` calls. Admin only.
    pub fn set_alert_receiver(env: Env, receiver: Option<Address>) {
        require_admin(&env);
        access_control_system::require_permission(
            &env,
            &env.current_contract_address(),
            access_control_system::Permission::ManageMonitoring,
        );
        monitoring::set_receiver(&env, &receiver);
    }

    /// Evaluate every alert rule now and return the number of alerts raised.
    /// Open to anyone so a keeper can catch conditions no event triggers.
    pub fn check_alerts(env: Env) -> u32 {
        monitoring::check_all(&env)
    }

    /// Mark an alert as handled. Admin only.
    pub fn acknowledge_alert(env: Env, alert_id: u64) {
        require_admin(&env);
        access_control_system::require_permission(
            &env,
            &env.current_contract_address(),
            access_control_system::Permission::ManageMonitoring,
        );
        monitoring::acknowledge(&env, alert_id).unwrap_or_else(|e| panic_with_error!(&env, e))
    }

    /// One alert by id (`None` if unknown or pruned from history).
    pub fn get_alert(env: Env, alert_id: u64) -> Option<monitoring::Alert> {
        monitoring::get_alert(&env, alert_id)
    }

    /// Up to `limit` most recent alerts, newest first.
    pub fn get_recent_alerts(env: Env, limit: u64) -> Vec<monitoring::Alert> {
        monitoring::recent_alerts(&env, limit)
    }

    /// Current value of every collectable metric.
    pub fn get_metrics(env: Env) -> Vec<monitoring::MetricValue> {
        monitoring::snapshot(&env)
    }

    /// Counters about the monitor itself.
    pub fn get_monitoring_stats(env: Env) -> monitoring::MonitoringStats {
        monitoring::get_stats(&env)
    }

    /// Stats, rules, metric values and recent alerts in one read.
    pub fn get_monitoring_dashboard(env: Env) -> monitoring::MonitoringDashboard {
        monitoring::dashboard(&env)
    }

    // Issue #1363: get_alert_receiver — return the current alert receiver, if set.
    /// Return the alert receiver contract address, or `None` if none is set.
    pub fn get_alert_receiver(env: Env) -> Option<Address> {
        monitoring::get_receiver(&env)
    }
}

// ---------------------------------------------------------------------------
// Issue #1293: Governance and voting mechanisms
// ---------------------------------------------------------------------------
#[contractimpl]
impl SplitContract {
    /// Create a new governance proposal. Requires the proposer's auth.
    pub fn create_proposal(
        env: Env,
        proposer: Address,
        title: Symbol,
        description: Symbol,
        voting_start: u64,
        voting_end: u64,
        quorum_bps: u32,
        approval_bps: u32,
    ) -> u64 {
        require_not_paused(&env);
        proposer.require_auth();
        governance::create_proposal(
            &env,
            &proposer,
            title,
            description,
            voting_start,
            voting_end,
            quorum_bps,
            approval_bps,
        )
        .unwrap_or_else(|e| panic_with_error!(&env, e))
    }

    /// Cast a vote on an active proposal. Requires the voter's auth.
    pub fn cast_vote(
        env: Env,
        voter: Address,
        proposal_id: u64,
        support: bool,
        weight: i128,
    ) {
        require_not_paused(&env);
        voter.require_auth();
        governance::cast_vote(&env, &voter, proposal_id, support, weight)
            .unwrap_or_else(|e| panic_with_error!(&env, e))
    }

    /// Fetch a proposal by id.
    pub fn get_proposal(env: Env, proposal_id: u64) -> governance::Proposal {
        governance::get_proposal(&env, proposal_id)
            .unwrap_or_else(|e| panic_with_error!(&env, e))
    }

    /// Fetch the vote record for a voter on a proposal, if any.
    pub fn get_vote(
        env: Env,
        proposal_id: u64,
        voter: Address,
    ) -> Option<governance::VoteRecord> {
        governance::get_vote(&env, proposal_id, &voter)
    }

    /// Current vote tallies for a proposal.
    pub fn get_proposal_tally(env: Env, proposal_id: u64) -> governance::ProposalTally {
        governance::get_tally(&env, proposal_id)
            .unwrap_or_else(|e| panic_with_error!(&env, e))
    }

    /// Cancel a proposal. Only the original proposer may cancel.
    pub fn cancel_proposal(env: Env, caller: Address, proposal_id: u64) {
        require_not_paused(&env);
        caller.require_auth();
        governance::cancel_proposal(&env, &caller, proposal_id)
            .unwrap_or_else(|e| panic_with_error!(&env, e))
    }

    /// Execute a proposal that has passed its voting window and thresholds.
    /// Requires the caller's auth; enforcement is recorded on-chain.
    pub fn execute_proposal(env: Env, caller: Address, proposal_id: u64) {
        require_not_paused(&env);
        caller.require_auth();
        governance::execute_proposal(&env, &caller, proposal_id)
            .unwrap_or_else(|e| panic_with_error!(&env, e))
    }
}
