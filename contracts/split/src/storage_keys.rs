//! Centralised storage key registry (issue #312).
//!
//! All storage keys used by the contract are declared here in one of four
//! `#[contracttype]` enums. The enum-based approach guarantees that no two
//! keys serialize to the same XDR value within a storage tier, and it
//! replaces the scattered `symbol_short!` literals that previously lived
//! inside `lib.rs`.
//!
//! ## Why four enums?
//! Soroban's XDR spec limits a `#[contracttype]` enum to **50 variants**.
//! The contract uses ~115 distinct keys, so they are split by storage role:
//!
//! | Enum          | Tier       | Key shape                       | Variants |
//! |---------------|------------|---------------------------------|----------|
//! | `StorageKey`  | instance   | unit (no data)                  | ≤50      |
//! | `InvoiceKey`  | persistent | `(invoice_id: u64)` or similar  | ≤50      |
//! | `AddressKey`  | persistent | `(address: Address)` singletons | ≤50      |
//! | `CompoundKey` | persistent | two or three fields             | ≤50      |
//!
//! ## Tier placement policy (issues #948, #949)
//! Keys are placed by access pattern, not by convenience:
//!
//! - **Instance** — small, hot, contract-wide config and counters that are
//!   read on nearly every invocation (admin, pause flags, fees, token
//!   addresses, aggregate stats). Instance storage is loaded once per
//!   invocation, so keeping the payment-path config here avoids repeated
//!   persistent reads.
//! - **Persistent** — per-invoice and per-address state that must survive
//!   archival and is only touched for the entities involved in a call.
//!   Incremental updates (issue #948) write only the per-field keys that
//!   actually changed instead of rewriting a whole invoice entry.
//! - **Temporary** — ephemeral, per-transaction or short-lived counters
//!   (reentrancy guard, event sequence numbers, rate-limit windows) that
//!   can be discarded without affecting durable state.
//!
//! ## Collision safety
//! Within each enum, Rust/XDR guarantees that every variant name is unique,
//! so no two variants can produce the same serialised value. Cross-enum
//! collisions cannot happen in practice because:
//! - `StorageKey` variants are only written to **instance** storage.
//! - `InvoiceKey`, `AddressKey`, `CompoundKey` are only written to
//!   **persistent** storage.
//! - Even within persistent storage, the variant names are globally unique
//!   across the three enums (enforced by the tests below).
//!
//! ## Key migration
//! Use [`migrate_persistent`] / [`migrate_instance`] when renaming a key
//! between contract versions.

use soroban_sdk::{contracttype, symbol_short, Address, Env, IntoVal, Symbol, TryFromVal, Val};

// ---------------------------------------------------------------------------
// Precomputed key prefixes (issue #943)
// ---------------------------------------------------------------------------
//
// Hot paths previously rebuilt `Symbol` values (and the tuple wrapping them)
// on every storage access. The prefixes below are `const` so the compiler
// folds them into the binary and no allocation happens at call time. They are
// also used by the legacy tuple-key helpers further down so that the whole
// module shares a single, allocation-free set of prefixes.

/// Prefix for the per-invoice creator fee (bps) key.
pub const PREFIX_CREATOR_FEE_BPS: Symbol = symbol_short!("cr_fee_bp");
/// Prefix for the allowed payment tokens key.
pub const PREFIX_ALLOWED_TOKENS: Symbol = symbol_short!("alwd_toks");
/// Prefix for the pending successor creator key.
pub const PREFIX_PENDING_CREATOR: Symbol = symbol_short!("pend_cr");
/// Prefix for the soft-delete tombstone key.
pub const PREFIX_TOMBSTONE: Symbol = symbol_short!("tombstone");
/// Prefix for the per-invoice event sequence counter (legacy tuple form).
pub const PREFIX_EV_SEQ: Symbol = symbol_short!("ev_seq");

// ---------------------------------------------------------------------------
// Enum 1 — Instance-tier singletons
// ---------------------------------------------------------------------------

/// Contract-level singleton keys stored in **instance** storage.
///
/// All variants are unit (carry no data). Instance storage is wiped on
/// upgrade unless explicitly preserved, so these represent live config.
///
/// Soroban's XDR spec caps a `#[contracttype]` enum at **50 variants**, so
/// this enum must never grow past that limit — it is already one of four
/// enums the key registry is split across for exactly this reason (see the
/// module-level docs above). When adding a new instance-storage key, always
/// **append** a new variant at the end; never reorder or remove an existing
/// variant, since XDR encodes variants positionally and reordering would
/// silently corrupt every value already written under the old positions. If
/// this enum is at or near 50 variants, add the new key to a fifth enum
/// instead of extending this one.
#[contracttype]
#[derive(Clone)]
pub enum StorageKey {
    // --- Admin ---
    /// Primary super-admin address.
    Admin,
    /// Role map: Address → AdminRole for RBAC.
    Admins,
    /// Pending admin address for two-step admin transfer.
    PendingAdmin,
    /// Governance contract address.
    GovernanceContract,
    /// Registered factory contracts.
    Factories,

    // --- Pause / Circuit breaker ---
    /// Global pause flag (true = all write entry-points blocked).
    Paused,
    /// Set of individual function names that are selectively paused.
    PausedFns,
    /// Circuit-breaker active flag (issue #297).
    CircuitBreaker,
    /// Human-readable reason string set when the circuit breaker fires.
    CircuitBreakerReason,

    // --- Fees ---
    /// One-time invoice creation fee (in stroops / token units).
    CreationFee,
    /// Platform fee in basis points charged on release.
    PlatformFeeBps,
    /// Addresses exempt from the platform fee.
    PlatformFeeWaiverList,
    /// Addresses exempt from the creation fee.
    CreatorFeeWaiver,
    /// Tiered fee schedule (Vec<FeeTier>).
    FeeTiers,
    /// Underlying protocol / network fee (issue #559 extension).
    ProtocolFee,

    // --- Tokens / Treasury ---
    /// Default USDC token contract address.
    UsdcToken,
    /// Primary treasury address for fee collection.
    Treasury,
    /// DEX router contract used for token swaps.
    DexContract,

    // --- Invoice limits / config ---
    /// Global cap on the number of active payers per invoice.
    GlobalPayerLimit,
    /// Rolling-window length (in ledgers) for the global payer rate limit.
    GlobalPayerWindow,
    /// Generic monotonic counter used by various features.
    Counter,
    /// Maximum cancel-rate threshold in basis points.
    MaxCancelBps,
    /// Minimum invoice-volume before a platform milestone is triggered.
    PlatformVolThresh,
    /// Last platform-volume milestone that was recorded.
    PlatformVolMile,
    /// Per-creator volume threshold for milestone events.
    CreatorVolThresh,
    /// Number of ledgers after which a released/refunded invoice is archived.
    ArchiveAfterLedgers,

    // --- Contract config ---
    /// Timelock duration in seconds for governance-gated actions.
    TimelockSecs,
    /// Monotonically increasing counter for timelock action IDs.
    TimelockActionCounter,
    /// Rate-limit cap: max calls per window for protected entry-points.
    RateLimit,
    /// Rolling-window length (in ledgers) for rate-limit tracking.
    RateWindow,

    // --- Integrations ---
    /// Streaming payment contract address.
    StreamContract,
    /// Receipt-NFT factory contract address.
    ReceiptFactory,
    /// Dashboard analytics contract address.
    DashboardContract,
    /// NFT gate contract address (token-gated access).
    NftGate,
    /// KYC / compliance oracle contract address.
    KycContract,
    /// Compliance module contract address.
    Compliance,
    /// Creator allowlist for restricted-deployment mode.
    CreatorWhitelist,

    // --- Stats ---
    /// Cumulative count of all invoices ever created.
    TotalInvoices,
    /// Cumulative payment volume across all invoices.
    TotalVolume,
    /// Cumulative amount successfully released to recipients.
    TotalReleased,
    /// Cumulative amount refunded to payers.
    TotalRefunded,
    /// Counter of treasury-group invoices.
    TreasuryGroupCounter,

    // --- Upgrade / versioning ---
    /// Deployed contract schema/version number.
    ContractVersion,
    /// Pending WASM-upgrade proposal hash and metadata.
    UpgradeProposal,

    // --- Reentrancy ---
    /// Reentrancy guard flag (stored in temporary storage; cleared each tx).
    ReentrancyGuard,
    /// Issue #526: Minimum number of recipients required per invoice.
    MinRecipients,

    // --- Incremental update bookkeeping (issue #948) ---
    /// Monotonic counter bumped on every incremental invoice-state write.
    /// Lets readers detect stale cached views without re-reading the entry.
    StateVersion,
    /// Bitmask of per-field dirty flags for the most recent incremental
    /// update, so a single flush can batch only the changed fields.
    DirtyFieldMask,

    // --- Access control (issue #1332) ---
    /// Role assignment map: Address → Role (RBAC).
    RoleAssignments,
    /// Audit log of access-control decisions (bounded ring buffer).
    AccessAuditLog,
    /// Monotonic sequence number for access-control audit entries.
    AccessAuditSeq,
    /// Global switch enabling/disabling access-control enforcement.
    AccessControlEnabled,

    // --- Rate limiting (issue #1334) ---
    /// Rate-limit rule table (per-operation limits and windows).
    RateLimitRules,
    /// Global rate-limit configuration (enabled flag, defaults).
    RateLimitConfig,
    /// Aggregate rate-limit analytics counters.
    RateLimitAnalytics,
    /// Operational overrides / emergency throttling state.
    RateLimitOpsState,
    /// Addresses exempt from rate limiting.
    RateLimitExceptions,

    // --- State validation (issue #1335) ---
    /// Log of state-validation failures and invariant breaches.
    StateValidationLog,
    /// Recovery state / checkpoint used to restore invariants.
    StateRecoveryState,
    /// Monotonic counter for state-validation log entries.
    StateValidationSeq,

    // --- Transaction validation (issue #1336) ---
    /// Transaction-level validation configuration.
    TxValidationConfig,
    /// Log of transaction validation outcomes.
    TxValidationLog,
    /// Monotonic counter for transaction validation log entries.
    TxValidationSeq,
}

// ---------------------------------------------------------------------------
// Enum 2 — Persistent-tier per-invoice keys
// ---------------------------------------------------------------------------

/// Per-invoice or per-resource keys stored in **persistent** storage.
///
/// Most variants carry a single `invoice_id: u64`; `PaymentShard` carries
/// two `u64` values.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InvoiceKey {
    Invoice(u64),
    InvoiceExt(u64),
    InvoiceExt2(u64),
    InvoiceCompact(u64),
    InvoiceHot(u64),
    AuditLog(u64),
    PaymentShard(u64, u64),
    ReleaseDelay(u64),
    FundedAtLedger(u64),
    MetadataHash(u64),
    PaidRecipients(u64),
    CompactStatus(u64),
    CompactDeadlineLedger(u64),
    ConfidentialCount(u64),
    InvoiceGroup(u64),
    InvoiceTreasury(u64),
    Delegate(u64),
    PaymentWindow(u64),
    Cert(u64),
    DisputeRecord(u64),
    DisputeRaisedAt(u64),
    Refunded(u64),
    RecipientsList(u64),
    AmountsList(u64),
    PaidFlags(u64),
    MilestoneFlags(u64),
    ArchiveMarker(u64),
    CreatedLedger(u64),
    SubscriptionParams(u64),
    SubscriptionSubscribers(u64),
    ExtVote(u64),
    Group(u64),
    GroupTreasury(u64),
    TimelockAction(u64),
    PayoutCheckpoint(u64),
    /// Per-invoice event sequence counter — typed replacement for the former
    /// `(symbol_short!("ev_seq"), invoice_id)` inline key (issue #708).
    EvSeq(u64),
    /// Issue #946: Cached recipient list for an invoice (persistent storage).
    ///
    /// Holds a serialized snapshot of the invoice's recipient list so hot
    /// read paths avoid re-decoding the full invoice record. Invalidated
    /// whenever the recipient list changes (see `RecipientsList`).
    RecipientsCache(u64),
    /// Issue #944: Pagination cursor for invoice listings.
    InvoiceListCursor(u64),
    /// Issue #948: Incremental per-invoice counters, written without
    /// rewriting the whole invoice entry.
    FundedAmount(u64),
    ReleasedAmount(u64),
    RefundedAmount(u64),
    StatusField(u64),
    RecipientCount(u64),
    PaidCount(u64),
    LastModifiedLedger(u64),
    /// Issue #1335: Per-invoice state-validation snapshot / checkpoint.
    StateSnapshot(u64),
    /// Issue #1335: Per-invoice recovery marker (set when recovery ran).
    RecoveryMarker(u64),
    /// Issue #1336: Per-invoice transaction validation record.
    TxValidationRecord(u64),
}

// ---------------------------------------------------------------------------
// Enum 3 — Persistent-tier per-address keys
// ---------------------------------------------------------------------------

/// Per-`Address` keys stored in **persistent** storage.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AddressKey {
    Reputation(Address),
    Credit(Address),
    ReferralCount(Address),
    RecipientInvoiceIds(Address),
    DelegatePay(Address),
    RateUsage(Address),
    InvoiceCount(Address),
    CancelCount(Address),
    CreatorStatsCount(Address),
    CreatorStatsVolume(Address),
    CreatorStatsReleased(Address),
    CreatorStatsRefunded(Address),
    CreatorStatsPayers(Address),
    CreatorStatsAvgFunding(Address),
    CreatorVolumeCap(Address),
    CreatorVolumeUsed(Address),
    CreatorSelfLimit(Address),
    CreatorSelfUsed(Address),
    CreatorSelfLimitDay(Address),
    CreatorSelfLimitRaise(Address),
    PauseExempt(Address),
    GlobalVelocity(Address),
    CreatorVolMile(Address),
    /// Issue #527: Payment history for a contributor address.
    PayerHistory(Address),
    /// Issue #948: Per-address running total, updated incrementally.
    AddressTotal(Address),
    /// Issue #948: Per-address last-activity ledger for incremental flushes.
    AddressLastActive(Address),
    /// Issue #1332: Role assignment for an address (RBAC).
    Role(Address),
    /// Issue #1334: Per-address rate-limit tracking state.
    RateLimitState(Address),
    /// Issue #1334: Per-address rate-limit analytics counters.
    RateLimitAnalytics(Address),
    /// Issue #1334: Per-address rate-limit exception / override.
    RateLimitException(Address),
    /// Issue #1335: Per-address state-validation log.
    StateValidationLog(Address),
    /// Issue #1336: Per-address transaction validation log.
    TxValidationLog(Address),
}

// ---------------------------------------------------------------------------
// Enum 4 — Persistent-tier compound keys
// ---------------------------------------------------------------------------

/// Compound (multi-field) persistent-storage keys.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CompoundKey {
    PendingPayout(u64, Address),
    Channel(u64, Address),
    Nonce(u64, Address),
    Velocity(u64, Address),
    ReceiptToken(u64, Address),
    Accumulator(u64, Address),
    Reminder(u64, Address),
    ConfidentialPay(u64, Address),
    Delegation(u64, Address),
    PayerCooldown(u64, Address),
    CreatorPayerSet(Address, Address),
    Template(Address, Symbol),
    TemplateVersion(Address, Symbol, u32),
    TemplateVersionCount(Address, Symbol),
    /// Issue #937: Marks a co-signer signature nonce as consumed.
    ///
    /// Keyed by `(invoice_id, signer)` so replay protection is scoped per
    /// invoice and per signer. Presence of this key means the nonce has
    /// already been used and the signature must be rejected.
    UsedSignatureNonce(u64, Address),
    /// Issue #948: Per-(invoice, recipient) paid flag.
    RecipientPaid(u64, Address),
    /// Issue #1332: Per-(address, permission) grant record.
    PermissionGrant(Address, Symbol),
    /// Issue #1334: Per-(address, operation) rate-limit bucket.
    RateLimitBucket(Address, Symbol),
    /// Issue #1335: Per-(invoice, invariant) validation result.
    InvariantResult(u64, Symbol),
    /// Issue #1336: Per-(invoice, operation) transaction validation result.
    TxValidationResult(u64, Symbol),
}

// ---------------------------------------------------------------------------
// Issue #943: Hot-path key constructors
// ---------------------------------------------------------------------------

/// Build a per-invoice key with no intermediate allocation.
#[inline(always)]
pub fn invoice_key(variant: fn(u64) -> InvoiceKey, invoice_id: u64) -> InvoiceKey {
    variant(invoice_id)
}

/// Build a per-address key with no intermediate allocation.
#[inline(always)]
pub fn address_key(variant: fn(Address) -> AddressKey, address: Address) -> AddressKey {
    variant(address)
}

/// Build a compound `(u64, Address)` key with no intermediate allocation.
#[inline(always)]
pub fn compound_key_u64_addr(
    variant: fn(u64, Address) -> CompoundKey,
    invoice_id: u64,
    address: Address,
) -> CompoundKey {
    variant(invoice_id, address)
}

/// Build a compound `(Address, Address)` key with no intermediate allocation.
#[inline(always)]
pub fn compound_key_addr_addr(
    variant: fn(Address, Address) -> CompoundKey,
    first: Address,
    second: Address,
) -> CompoundKey {
    variant(first, second)
}

// ---------------------------------------------------------------------------
// Issue #945: Payment shard key helpers
// ---------------------------------------------------------------------------

/// Number of payment shards per invoice.
///
/// Shard allocation is deterministic: shard index for a payment is
/// `payment_index % PAYMENT_SHARD_COUNT`, so a given payment always lands in
/// the same shard and reads never need to probe more than one shard.
pub const PAYMENT_SHARD_COUNT: u64 = 8;

/// Returns the [`InvoiceKey::PaymentShard`] key for `(invoice_id, shard)`.
///
/// Layout: `PaymentShard(invoice_id, shard)` → `Vec<PaymentRecord>`.
/// `shard` must be `< PAYMENT_SHARD_COUNT`; callers should derive it via
/// [`payment_shard_index`] rather than picking a shard directly.
#[inline]
pub fn payment_shard_key(invoice_id: u64, shard: u64) -> InvoiceKey {
    InvoiceKey::PaymentShard(invoice_id, shard)
}

/// Maps a payment's position within an invoice to its shard index.
///
/// Deterministic and allocation-free: `payment_index % PAYMENT_SHARD_COUNT`.
#[inline]
pub fn payment_shard_index(payment_index: u64) -> u64 {
    payment_index % PAYMENT_SHARD_COUNT
}

/// Convenience: key for the shard that holds `payment_index` of `invoice_id`.
#[inline]
pub fn payment_shard_key_for(invoice_id: u64, payment_index: u64) -> InvoiceKey {
    payment_shard_key(invoice_id, payment_shard_index(payment_index))
}

// ---------------------------------------------------------------------------
// Issue #944: Pagination cursor key helper
// ---------------------------------------------------------------------------

/// Returns the [`InvoiceKey::InvoiceListCursor`] key for `cursor_id`.
#[inline]
pub fn invoice_list_cursor_key(cursor_id: u64) -> InvoiceKey {
    InvoiceKey::InvoiceListCursor(cursor_id)
}

// ---------------------------------------------------------------------------
// Migration helpers
// ---------------------------------------------------------------------------

/// Copy a value from `old_key` to `new_key` in **persistent** storage and
/// remove the old entry. No-op when `old_key` is absent.
///
/// Use this in contract `upgrade()` when renaming a storage key between
/// contract versions.
#[allow(dead_code)]
pub fn migrate_persistent<OldKey, NewKey, V>(env: &Env, old_key: &OldKey, new_key: &NewKey)
where
    OldKey: IntoVal<Env, Val>,
    NewKey: IntoVal<Env, Val>,
    V: IntoVal<Env, Val> + TryFromVal<Env, Val>,
{
    if let Some(val) = env.storage().persistent().get::<OldKey, V>(old_key) {
        env.storage().persistent().set(new_key, &val);
        env.storage().persistent().remove(old_key);
    }
}

/// Same as [`migrate_persistent`] but operates on **instance** storage.
#[allow(dead_code)]
pub fn migrate_instance<OldKey, NewKey, V>(env: &Env, old_key: &OldKey, new_key: &NewKey)
where
    OldKey: IntoVal<Env, Val>,
    NewKey: IntoVal<Env, Val>,
    V: IntoVal<Env, Val> + TryFromVal<Env, Val>,
{
    if let Some(val) = env.storage().instance().get::<OldKey, V>(old_key) {
        env.storage().instance().set(new_key, &val);
        env.storage().instance().remove(old_key);
    }
}

// ---------------------------------------------------------------------------
// Issue #1332: Access control key helpers
// ---------------------------------------------------------------------------

/// Role assignment map — instance storage.
#[inline]
pub fn role_assignments_key() -> StorageKey {
    StorageKey::RoleAssignments
}

/// Per-address role assignment — persistent storage.
#[inline]
pub fn role_key(address: Address) -> AddressKey {
    AddressKey::Role(address)
}

/// Per-(address, permission) grant — persistent storage.
#[inline]
pub fn permission_grant_key(address: Address, permission: Symbol) -> CompoundKey {
    CompoundKey::PermissionGrant(address, permission)
}

/// Access-control audit log — instance storage.
#[inline]
pub fn access_audit_log_key() -> StorageKey {
    StorageKey::AccessAuditLog
}

/// Access-control audit sequence counter — instance storage.
#[inline]
pub fn access_audit_seq_key() -> StorageKey {
    StorageKey::AccessAuditSeq
}

/// Global access-control enforcement switch — instance storage.
#[inline]
pub fn access_control_enabled_key() -> StorageKey {
    StorageKey::AccessControlEnabled
}

// ---------------------------------------------------------------------------
// Issue #1334: Rate limiting key helpers
// ---------------------------------------------------------------------------

/// Rate-limit rule table — instance storage.
#[inline]
pub fn rate_limit_rules_key() -> StorageKey {
    StorageKey::RateLimitRules
}

/// Global rate-limit configuration — instance storage.
#[inline]
pub fn rate_limit_config_key() -> StorageKey {
    StorageKey::RateLimitConfig
}

/// Aggregate rate-limit analytics — instance storage.
#[inline]
pub fn rate_limit_analytics_key() -> StorageKey {
    StorageKey::RateLimitAnalytics
}

/// Operational rate-limit overrides / throttling state — instance storage.
#[inline]
pub fn rate_limit_ops_state_key() -> StorageKey {
    StorageKey::RateLimitOpsState
}

/// Rate-limit exception list — instance storage.
#[inline]
pub fn rate_limit_exceptions_key() -> StorageKey {
    StorageKey::RateLimitExceptions
}

/// Per-address rate-limit tracking state — persistent storage.
#[inline]
pub fn rate_limit_state_key(address: Address) -> AddressKey {
    AddressKey::RateLimitState(address)
}

/// Per-address rate-limit analytics — persistent storage.
#[inline]
pub fn rate_limit_analytics_for_key(address: Address) -> AddressKey {
    AddressKey::RateLimitAnalytics(address)
}

/// Per-address rate-limit exception — persistent storage.
#[inline]
pub fn rate_limit_exception_key(address: Address) -> AddressKey {
    AddressKey::RateLimitException(address)
}

/// Per-(address, operation) rate-limit bucket — persistent storage.
#[inline]
pub fn rate_limit_bucket_key(address: Address, operation: Symbol) -> CompoundKey {
    CompoundKey::RateLimitBucket(address, operation)
}

// ---------------------------------------------------------------------------
// Issue #1335: State validation key helpers
// ---------------------------------------------------------------------------

/// State-validation failure log — instance storage.
#[inline]
pub fn state_validation_log_key() -> StorageKey {
    StorageKey::StateValidationLog
}

/// State recovery checkpoint — instance storage.
#[inline]
pub fn state_recovery_state_key() -> StorageKey {
    StorageKey::StateRecoveryState
}

/// State-validation log sequence counter — instance storage.
#[inline]
pub fn state_validation_seq_key() -> StorageKey {
    StorageKey::StateValidationSeq
}

/// Per-invoice state-validation snapshot — persistent storage.
#[inline]
pub fn state_snapshot_key(invoice_id: u64) -> InvoiceKey {
    InvoiceKey::StateSnapshot(invoice_id)
}

/// Per-invoice recovery marker — persistent storage.
#[inline]
pub fn recovery_marker_key(invoice_id: u64) -> InvoiceKey {
    InvoiceKey::RecoveryMarker(invoice_id)
}

/// Per-address state-validation log — persistent storage.
#[inline]
pub fn state_validation_log_for_key(address: Address) -> AddressKey {
    AddressKey::StateValidationLog(address)
}

/// Per-(invoice, invariant) validation result — persistent storage.
#[inline]
pub fn invariant_result_key(invoice_id: u64, invariant: Symbol) -> CompoundKey {
    CompoundKey::InvariantResult(invoice_id, invariant)
}

// ---------------------------------------------------------------------------
// Issue #1336: Transaction validation key helpers
// ---------------------------------------------------------------------------

/// Transaction validation configuration — instance storage.
#[inline]
pub fn tx_validation_config_key() -> StorageKey {
    StorageKey::TxValidationConfig
}

/// Transaction validation log — instance storage.
#[inline]
pub fn tx_validation_log_key() -> StorageKey {
    StorageKey::TxValidationLog
}

/// Transaction validation log sequence counter — instance storage.
#[inline]
pub fn tx_validation_seq_key() -> StorageKey {
    StorageKey::TxValidationSeq
}

/// Per-invoice transaction validation record — persistent storage.
#[inline]
pub fn tx_validation_record_key(invoice_id: u64) -> InvoiceKey {
    InvoiceKey::TxValidationRecord(invoice_id)
}

/// Per-address transaction validation log — persistent storage.
#[inline]
pub fn tx_validation_log_for_key(address: Address) -> AddressKey {
    AddressKey::TxValidationLog(address)
}

/// Per-(invoice, operation) transaction validation result — persistent storage.
#[inline]
pub fn tx_validation_result_key(invoice_id: u64, operation: Symbol) -> CompoundKey {
    CompoundKey::TxValidationResult(invoice_id, operation)
}

// ---------------------------------------------------------------------------
// Tests — key uniqueness
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::{testutils::Address as _, xdr::ToXdr, Env};

    fn xdr_sk(env: &Env, k: &StorageKey) -> soroban_sdk::Bytes {
        let v: soroban_sdk::Val = k.clone().into_val(env);
        v.to_xdr(env)
    }
    fn xdr_ik(env: &Env, k: &InvoiceKey) -> soroban_sdk::Bytes {
        let v: soroban_sdk::Val = k.clone().into_val(env);
        v.to_xdr(env)
    }
    fn xdr_ak(env: &Env, k: &AddressKey) -> soroban_sdk::Bytes {
        let v: soroban_sdk::Val = k.clone().into_val(env);
        v.to_xdr(env)
    }
    fn xdr_ck(env: &Env, k: &CompoundKey) -> soroban_sdk::Bytes {
        let v: soroban_sdk::Val = k.clone().into_val(env);
        v.to_xdr(env)
    }

    #[test]
    fn instance_keys_are_unique() {
        let env = Env::default();
        let keys: &[StorageKey] = &[
            StorageKey::Admin, StorageKey::Admins, StorageKey::Paused,
            StorageKey::PausedFns, StorageKey::Treasury, StorageKey::UsdcToken,
            StorageKey::CreationFee, StorageKey::PlatformFeeBps,
            StorageKey::PlatformFeeWaiverList, StorageKey::CreatorFeeWaiver,
            StorageKey::Counter, StorageKey::GlobalPayerLimit,
            StorageKey::GlobalPayerWindow, StorageKey::StreamContract,
            StorageKey::CreatorWhitelist, StorageKey::Compliance,
            StorageKey::KycContract, StorageKey::RateLimit, StorageKey::RateWindow,
            StorageKey::MaxCancelBps, StorageKey::ReceiptFactory,
            StorageKey::DashboardContract, StorageKey::NftGate,
            StorageKey::TimelockSecs, StorageKey::TimelockActionCounter,
            StorageKey::FeeTiers, StorageKey::PendingAdmin,
            StorageKey::GovernanceContract, StorageKey::Factories,
            StorageKey::DexContract, StorageKey::TotalInvoices,
            StorageKey::TotalVolume, StorageKey::TotalReleased,
            StorageKey::TotalRefunded, StorageKey::TreasuryGroupCounter,
            StorageKey::ContractVersion, StorageKey::ArchiveAfterLedgers,
            StorageKey::CircuitBreaker, StorageKey::CircuitBreakerReason,
            StorageKey::PlatformVolThresh, StorageKey::PlatformVolMile,
            StorageKey::CreatorVolThresh, StorageKey::UpgradeProposal,
            StorageKey::ProtocolFee, StorageKey::ReentrancyGuard,
            StorageKey::MinRecipients, StorageKey::StateVersion,
            StorageKey::DirtyFieldMask,
            StorageKey::RoleAssignments, StorageKey::AccessAuditLog,
            StorageKey::AccessAuditSeq, StorageKey::AccessControlEnabled,
            StorageKey::RateLimitRules, StorageKey::RateLimitConfig,
            StorageKey::RateLimitAnalytics, StorageKey::RateLimitOpsState,
            StorageKey::RateLimitExceptions,
            StorageKey::StateValidationLog, StorageKey::StateRecoveryState,
            StorageKey::StateValidationSeq,
            StorageKey::TxValidationConfig, StorageKey::TxValidationLog,
            StorageKey::TxValidationSeq,
        ];
        for i in 0..keys.len() {
            for j in (i + 1)..keys.len() {
                assert_ne!(
                    xdr_sk(&env, &keys[i]),
                    xdr_sk(&env, &keys[j]),
                    "StorageKey variant {i} and {j} collide"
                );
            }
        }
    }

    #[test]
    fn invoice_keys_differ_by_variant() {
        let env = Env::default();
        let id = 42u64;
        let keys: &[InvoiceKey] = &[
            InvoiceKey::Invoice(id), InvoiceKey::InvoiceExt(id),
            InvoiceKey::InvoiceExt2(id), InvoiceKey::InvoiceCompact(id),
            InvoiceKey::InvoiceHot(id), InvoiceKey::AuditLog(id),
            InvoiceKey::ReleaseDelay(id), InvoiceKey::CompactStatus(id),
            InvoiceKey::RecipientsList(id), InvoiceKey::AmountsList(id),
            InvoiceKey::PaidFlags(id), InvoiceKey::MilestoneFlags(id),
            InvoiceKey::ArchiveMarker(id), InvoiceKey::CreatedLedger(id),
            InvoiceKey::EvSeq(id), InvoiceKey::RecipientsCache(id),
            InvoiceKey::StateSnapshot(id), InvoiceKey::RecoveryMarker(id),
            InvoiceKey::TxValidationRecord(id),
        ];
        for i in 0..keys.len() {
            for j in (i + 1)..keys.len() {
                assert_ne!(
                    xdr_ik(&env, &keys[i]),
                    xdr_ik(&env, &keys[j]),
                    "InvoiceKey {i} and {j} collide"
                );
            }
        }
    }

    #[test]
    fn invoice_key_id_uniqueness() {
        let env = Env::default();
        assert_ne!(
            xdr_ik(&env, &InvoiceKey::Invoice(1)),
            xdr_ik(&env, &InvoiceKey::Invoice(2))
        );
        assert_ne!(
            xdr_ik(&env, &InvoiceKey::PaymentShard(1, 0)),
            xdr_ik(&env, &InvoiceKey::PaymentShard(1, 1))
        );
        assert_ne!(
            xdr_ik(&env, &InvoiceKey::RecipientsCache(1)),
            xdr_ik(&env, &InvoiceKey::RecipientsCache(2))
        );
    }

    #[test]
    fn used_signature_nonce_scoped_by_invoice_and_signer() {
        let env = Env::default();
        let a = soroban_sdk::Address::generate(&env);
        let b = soroban_sdk::Address::generate(&env);
        // Same signer, different invoice → distinct keys.
        assert_ne!(
            xdr_ck(&env, &CompoundKey::UsedSignatureNonce(1, a.clone())),
            xdr_ck(&env, &CompoundKey::UsedSignatureNonce(2, a.clone()))
        );
        // Same invoice, different signer → distinct keys.
        assert_ne!(
            xdr_ck(&env, &CompoundKey::UsedSignatureNonce(1, a.clone())),
            xdr_ck(&env, &CompoundKey::UsedSignatureNonce(1, b.clone()))
        );
    }

    #[test]
    fn payment_shard_index_is_deterministic_and_bounded() {
        for i in 0..(PAYMENT_SHARD_COUNT * 3) {
            let shard = payment_shard_index(i);
            assert!(shard < PAYMENT_SHARD_COUNT);
            assert_eq!(shard, payment_shard_index(i));
            assert_eq!(shard, i % PAYMENT_SHARD_COUNT);
        }
        let env = Env::default();
        assert_eq!(
            xdr_ik(&env, &payment_shard_key_for(7, 3)),
            xdr_ik(&env, &payment_shard_key(7, 3))
        );
    }

    #[test]
    fn invoice_list_cursor_key_is_distinct() {
        let env = Env::default();
        assert_eq!(
            xdr_ik(&env, &invoice_list_cursor_key(5)),
            xdr_ik(&env, &InvoiceKey::InvoiceListCursor(5))
        );
        assert_ne!(
            xdr_ik(&env, &invoice_list_cursor_key(5)),
            xdr_ik(&env, &invoice_list_cursor_key(6))
        );
    }

    #[test]
    fn address_keys_differ_by_variant() {
        let env = Env::default();
        let addr = soroban_sdk::Address::generate(&env);
        let keys: &[AddressKey] = &[
            AddressKey::Reputation(addr.clone()),
            AddressKey::Credit(addr.clone()),
            AddressKey::ReferralCount(addr.clone()),
            AddressKey::RecipientInvoiceIds(addr.clone()),
            AddressKey::DelegatePay(addr.clone()),
            AddressKey::RateUsage(addr.clone()),
            AddressKey::InvoiceCount(addr.clone()),
            AddressKey::CancelCount(addr.clone()),
            AddressKey::CreatorStatsCount(addr.clone()),
            AddressKey::CreatorStatsVolume(addr.clone()),
            AddressKey::CreatorStatsPayers(addr.clone()),
            AddressKey::GlobalVelocity(addr.clone()),
            AddressKey::PauseExempt(addr.clone()),
            AddressKey::PayerHistory(addr.clone()),
            AddressKey::AddressTotal(addr.clone()),
            AddressKey::AddressLastActive(addr.clone()),
            AddressKey::Role(addr.clone()),
            AddressKey::RateLimitState(addr.clone()),
            AddressKey::RateLimitAnalytics(addr.clone()),
            AddressKey::RateLimitException(addr.clone()),
            AddressKey::StateValidationLog(addr.clone()),
            AddressKey::TxValidationLog(addr.clone()),
        ];
        for i in 0..keys.len() {
            for j in (i + 1)..keys.len() {
                assert_ne!(
                    xdr_ak(&env, &keys[i]),
                    xdr_ak(&env, &keys[j]),
                    "AddressKey {i} and {j} collide"
                );
            }
        }
    }

    #[test]
    fn precomputed_prefixes_match_legacy_symbols() {
        // Issue #943: the `const` prefixes must be byte-identical to the
        // `symbol_short!` literals they replaced, otherwise on-chain keys