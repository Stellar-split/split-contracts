//! Issues #1009 & #1339: Comprehensive security audit logging for compliance.
//!
//! Provides a contract-wide, access-controlled, tamper-evident security audit
//! trail capturing administrative, lifecycle, payment, and security operations:
//!
//! - **Event logging** — a bounded, append-only log of [`ComplianceLogEntry`]
//!   records keyed by a monotonic sequence number with ledger sequence,
//!   timestamp, optional off-chain payload `data_hash`, and emitted events.
//! - **Action tracking** — lifetime per-action aggregates ([`ActionMetrics`]),
//!   per-actor activity summaries ([`ActorActivity`]), and live query filters
//!   by actor, action, kind, invoice, and timestamp window.
//! - **Tamper detection** — every entry is linked into a SHA-256 hash chain
//!   (`prev_hash` → `entry_hash`) anchored by `al_h_prev` (head anchor) and
//!   `al_tip` (chain tip). [`verify_entry`], [`verify_integrity`], and
//!   [`detect_tampering`] detect modified fields, forged hashes, broken chain
//!   links, missing live entries, and tip mismatches while remaining valid
//!   across retention purges and capacity eviction.
//! - **Reporting** — [`generate_report`] produces a windowed [`AuditReport`]
//!   summarising volume, category distribution, security event counts, unique
//!   actors/actions, live integrity verification status, and the chain tip.
//! - **Data retention & access control** — configurable retention window with
//!   admin-driven [`purge_expired`] sweeps and an [`AuditReader`] role list
//!   gating reads and reports.
//!
//! ## Storage layout
//!
//! | Key symbol        | Tier       | Type                 | Purpose                         |
//! |-------------------|------------|----------------------|---------------------------------|
//! | `al_seq`          | instance   | `u64`                | Global log sequence counter     |
//! | `al_head`         | instance   | `u64`                | Oldest retained entry seq       |
//! | `al_retntn`       | instance   | `u64`                | Retention window in seconds     |
//! | `al_readrs`       | persistent | `Vec<Address>`       | Authorised audit reader list    |
//! | `al_stats`        | instance   | `AuditStats`         | Aggregate counts by kind        |
//! | `al_tip`          | instance   | `BytesN<32>`         | Latest chain tip SHA-256 hash   |
//! | `al_h_prev`       | instance   | `BytesN<32>`         | Expected `prev_hash` at `head`  |
//! | `(al_entry, seq)` | persistent | `ComplianceLogEntry` | Hash-chained log entry `seq`    |
//! | `(al_act, sym)`   | persistent | `ActionMetrics`      | Lifetime metrics per action     |
//! | `(al_actor, addr)`| persistent | `ActorActivity`      | Lifetime activity per actor     |

use soroban_sdk::xdr::ToXdr;
use soroban_sdk::{
    contracttype, symbol_short, Address, Bytes, BytesN, Env, Map, String, Symbol, Vec,
};

// ---------------------------------------------------------------------------
// Limits
// ---------------------------------------------------------------------------

/// Hard cap on the number of log entries kept on-chain at any time.
/// Oldest entries are evicted when the cap is exceeded.
pub const MAX_LOG_ENTRIES: u64 = 500;

/// Maximum number of authorised audit readers.
pub const MAX_READERS: u32 = 30;

/// Default retention window: 90 days in seconds.
pub const DEFAULT_RETENTION_SECS: u64 = 90 * 24 * 60 * 60;

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

/// Category of an auditable event.
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LogEventKind {
    /// An administrative action (pause, config change, role grant…).
    AdminAction = 0,
    /// An invoice lifecycle transition (created, released, refunded…).
    InvoiceLifecycle = 1,
    /// A payment received or transferred.
    Payment = 2,
    /// A security event (circuit breaker, failed auth, anomaly).
    SecurityEvent = 3,
    /// A contract upgrade (proposed, executed, rolled back).
    UpgradeEvent = 4,
    /// A rate-limiting event (limit hit, backoff applied).
    RateLimitEvent = 5,
    /// Any other event not covered above.
    Other = 6,
}

/// A single tamper-evident, hash-chained compliance log entry.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ComplianceLogEntry {
    /// Monotonically increasing sequence number across all entries.
    pub seq: u64,
    /// Category of the event.
    pub kind: LogEventKind,
    /// Short action tag (e.g. `pause`, `pay`, `upg_exec`).
    pub action: Symbol,
    /// Address that initiated the action.
    pub actor: Address,
    /// Invoice ID if the event is scoped to an invoice (0 = contract-level).
    pub invoice_id: u64,
    /// Unix timestamp of the event.
    pub timestamp: u64,
    /// Soroban ledger sequence of the event.
    pub ledger: u32,
    /// SHA-256 hash of the off-chain encrypted detail payload (optional).
    /// Allows off-chain systems to verify the log is tamper-evident.
    pub data_hash: Option<BytesN<32>>,
    /// Free-form note (on-chain, kept short for gas efficiency).
    pub note: String,
    /// SHA-256 hash of the preceding log entry (32 zero bytes for entry 1).
    pub prev_hash: BytesN<32>,
    /// Deterministic SHA-256 commitment over all fields of this entry.
    pub entry_hash: BytesN<32>,
}

/// Aggregate statistics for the audit log.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AuditStats {
    /// Total entries ever appended (never decremented, survives purges).
    pub total_appended: u64,
    /// Total entries purged via retention sweeps.
    pub total_purged: u64,
    /// Count of entries per `LogEventKind` discriminant (0–6).
    pub counts_by_kind: Map<u32, u64>,
}

/// Lifetime tracking metrics for a specific action symbol.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ActionMetrics {
    /// Action tag being tracked.
    pub action: Symbol,
    /// Total number of times this action has been logged.
    pub count: u64,
    /// Ledger timestamp when this action was first observed.
    pub first_timestamp: u64,
    /// Ledger timestamp when this action was most recently observed.
    pub last_timestamp: u64,
    /// Most recent actor to trigger this action.
    pub last_actor: Address,
    /// Sequence number of the most recent entry for this action.
    pub last_seq: u64,
}

/// Lifetime activity summary tracked for a single actor address.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ActorActivity {
    /// Actor address being tracked.
    pub actor: Address,
    /// Total number of logged actions initiated by this actor.
    pub total_actions: u64,
    /// Most recent action symbol performed by this actor.
    pub last_action: Symbol,
    /// Ledger timestamp of the actor's most recent logged action.
    pub last_timestamp: u64,
    /// Sequence number of the actor's most recent log entry.
    pub last_seq: u64,
    /// Per-`LogEventKind` counts for this actor.
    pub counts_by_kind: Map<u32, u64>,
}

/// Classification of a tamper detection failure.
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TamperReason {
    /// No tampering detected; the hash chain is intact.
    None = 0,
    /// A sequence number within the live `[head..=tail]` range is missing.
    MissingEntry = 1,
    /// An entry's stored `entry_hash` does not match its recomputed digest.
    HashMismatch = 2,
    /// An entry's `prev_hash` does not match the preceding entry's `entry_hash`
    /// (or the head anchor for the oldest live entry).
    ChainLinkBroken = 3,
    /// The recorded global chain tip does not match the final verified hash.
    TipHashMismatch = 4,
}

/// Result of running cryptographic tamper detection across the live audit log.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IntegrityReport {
    /// `true` iff every live entry and chain link verified and the tip matches.
    pub valid: bool,
    /// Number of live entries inspected during verification.
    pub checked_entries: u64,
    /// First sequence number where tampering was detected, if any.
    pub first_invalid_seq: Option<u64>,
    /// Reason verification failed (`TamperReason::None` when `valid == true`).
    pub reason: TamperReason,
    /// Recorded global chain tip hash (32 zero bytes when log is empty).
    pub tip_hash: BytesN<32>,
    /// Ledger timestamp when verification executed.
    pub verified_at: u64,
}

/// Comprehensive security audit report covering a timestamp window.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AuditReport {
    /// Start of the reporting window (inclusive).
    pub from_ts: u64,
    /// End of the reporting window (inclusive).
    pub to_ts: u64,
    /// Ledger timestamp when the report was generated.
    pub generated_at: u64,
    /// Number of live entries currently retained on-chain.
    pub total_live_entries: u64,
    /// Total entries ever appended (lifetime).
    pub total_appended: u64,
    /// Total entries removed by retention purges (lifetime).
    pub total_purged: u64,
    /// Number of live entries whose timestamp falls within `[from_ts, to_ts]`.
    pub window_entries: u64,
    /// Breakdown of windowed entries by `LogEventKind` discriminant.
    pub window_counts_by_kind: Map<u32, u64>,
    /// Number of `LogEventKind::SecurityEvent` entries in the window.
    pub security_event_count: u64,
    /// Number of distinct actors observed in the window.
    pub unique_actors: u32,
    /// Number of distinct action symbols observed in the window.
    pub unique_actions: u32,
    /// Whether the live log passed hash-chain integrity verification.
    pub integrity_valid: bool,
    /// First tampered sequence number detected during report generation, if any.
    pub tampered_seq: Option<u64>,
    /// Current recorded chain tip hash for off-chain anchoring.
    pub chain_tip: BytesN<32>,
}

// ---------------------------------------------------------------------------
// Storage keys
// ---------------------------------------------------------------------------

fn seq_key() -> Symbol {
    symbol_short!("al_seq")
}

fn head_key() -> Symbol {
    symbol_short!("al_head")
}

fn retention_key() -> Symbol {
    symbol_short!("al_retntn")
}

fn readers_key() -> Symbol {
    symbol_short!("al_readrs")
}

fn stats_key() -> Symbol {
    symbol_short!("al_stats")
}

fn tip_key() -> Symbol {
    symbol_short!("al_tip")
}

fn head_prev_key() -> Symbol {
    symbol_short!("al_h_prev")
}

/// Key for a specific log entry (persistent storage).
fn entry_key(seq: u64) -> (Symbol, u64) {
    (symbol_short!("al_entry"), seq)
}

/// Key for per-action lifetime metrics (persistent storage).
fn action_metrics_key(action: &Symbol) -> (Symbol, Symbol) {
    (symbol_short!("al_act"), action.clone())
}

/// Key for per-actor lifetime activity (persistent storage).
fn actor_activity_key(actor: &Address) -> (Symbol, Address) {
    (symbol_short!("al_actor"), actor.clone())
}

// ---------------------------------------------------------------------------
// Hash-chain helpers
// ---------------------------------------------------------------------------

/// Return the 32-byte all-zero genesis hash used as `prev_hash` for entry 1.
pub fn genesis_hash(env: &Env) -> BytesN<32> {
    BytesN::from_array(env, &[0u8; 32])
}

/// Return the current global SHA-256 chain tip hash (32 zero bytes if empty).
pub fn get_chain_tip(env: &Env) -> BytesN<32> {
    env.storage()
        .instance()
        .get(&tip_key())
        .unwrap_or_else(|| genesis_hash(env))
}

fn set_chain_tip(env: &Env, tip: &BytesN<32>) {
    env.storage().instance().set(&tip_key(), tip);
}

fn get_head_prev_hash(env: &Env) -> BytesN<32> {
    env.storage()
        .instance()
        .get(&head_prev_key())
        .unwrap_or_else(|| genesis_hash(env))
}

fn set_head_prev_hash(env: &Env, hash: &BytesN<32>) {
    env.storage().instance().set(&head_prev_key(), hash);
}

/// Compute the canonical SHA-256 hash commitment over all fields of `entry`
/// (excluding `entry.entry_hash` itself).
///
/// Variable-length fields are encoded via XDR (`ToXdr`), which is self-delimiting,
/// preventing boundary ambiguity or length-extension collisions between fields.
pub fn compute_entry_hash(env: &Env, entry: &ComplianceLogEntry) -> BytesN<32> {
    let mut payload = Bytes::new(env);
    payload.append(&entry.prev_hash.clone().to_xdr(env));
    payload.append(&Bytes::from_slice(env, &entry.seq.to_be_bytes()));
    payload.append(&Bytes::from_slice(env, &(entry.kind as u32).to_be_bytes()));
    payload.append(&entry.action.clone().to_xdr(env));
    payload.append(&entry.actor.clone().to_xdr(env));
    payload.append(&Bytes::from_slice(env, &entry.invoice_id.to_be_bytes()));
    payload.append(&Bytes::from_slice(env, &entry.timestamp.to_be_bytes()));
    payload.append(&Bytes::from_slice(env, &entry.ledger.to_be_bytes()));
    payload.append(&entry.data_hash.clone().to_xdr(env));
    payload.append(&entry.note.clone().to_xdr(env));
    env.crypto().sha256(&payload).into()
}

// ---------------------------------------------------------------------------
// Accessors
// ---------------------------------------------------------------------------

fn get_seq(env: &Env) -> u64 {
    env.storage().instance().get(&seq_key()).unwrap_or(0u64)
}

fn increment_seq(env: &Env) -> u64 {
    let next = get_seq(env) + 1;
    env.storage().instance().set(&seq_key(), &next);
    next
}

fn get_head(env: &Env) -> u64 {
    env.storage().instance().get(&head_key()).unwrap_or(1u64)
}

fn set_head(env: &Env, head: u64) {
    env.storage().instance().set(&head_key(), &head);
}

/// Return the configured retention window in seconds (defaults to 90 days).
pub fn get_retention_secs(env: &Env) -> u64 {
    env.storage()
        .instance()
        .get(&retention_key())
        .unwrap_or(DEFAULT_RETENTION_SECS)
}

/// Configure the audit log retention window in seconds. Must be strictly positive.
pub fn set_retention_secs(env: &Env, secs: u64) {
    assert!(secs > 0, "retention window must be positive");
    env.storage().instance().set(&retention_key(), &secs);
    emit_retention_configured(env, secs);
}

/// Return lifetime aggregate statistics across all appended and purged entries.
pub fn get_stats(env: &Env) -> AuditStats {
    env.storage()
        .instance()
        .get(&stats_key())
        .unwrap_or_else(|| AuditStats {
            total_appended: 0,
            total_purged: 0,
            counts_by_kind: Map::new(env),
        })
}

fn set_stats(env: &Env, stats: &AuditStats) {
    env.storage().instance().set(&stats_key(), stats);
}

// ---------------------------------------------------------------------------
// Access-controlled reader list
// ---------------------------------------------------------------------------

/// Return all registered authorised audit readers.
pub fn get_readers(env: &Env) -> Vec<Address> {
    env.storage()
        .persistent()
        .get(&readers_key())
        .unwrap_or_else(|| Vec::new(env))
}

fn set_readers(env: &Env, readers: &Vec<Address>) {
    env.storage().persistent().set(&readers_key(), readers);
}

/// Add an audit reader. Callers must hold SuperAdmin or Operator role (enforced
/// before calling this helper).
pub fn add_reader(env: &Env, admin: &Address, reader: Address) {
    let mut readers = get_readers(env);
    if readers.iter().any(|r| r == reader) {
        return; // idempotent
    }
    assert!(readers.len() < MAX_READERS, "reader list full");
    readers.push_back(reader.clone());
    set_readers(env, &readers);
    emit_reader_added(env, admin, &reader);
}

/// Remove an audit reader. Panics if `reader` is not registered.
pub fn remove_reader(env: &Env, admin: &Address, reader: &Address) {
    let readers = get_readers(env);
    let mut new_readers = Vec::new(env);
    let mut found = false;
    for r in readers.iter() {
        if &r == reader {
            found = true;
        } else {
            new_readers.push_back(r);
        }
    }
    assert!(found, "reader not found");
    set_readers(env, &new_readers);
    emit_reader_removed(env, admin, reader);
}

/// Returns `true` when `addr` is registered in the authorised audit reader list.
pub fn is_authorised_reader(env: &Env, addr: &Address) -> bool {
    get_readers(env).iter().any(|r| &r == addr)
}

/// Require that `caller` authorised the invocation and is either the contract
/// admin or a registered audit reader.
pub fn require_authorised_reader(env: &Env, caller: &Address) {
    caller.require_auth();
    let admin: Option<Address> = env.storage().instance().get(&crate::admin_key());
    let is_admin = admin.map(|a| a == *caller).unwrap_or(false);
    assert!(
        is_admin || is_authorised_reader(env, caller),
        "caller is not an authorised audit reader"
    );
}

// ---------------------------------------------------------------------------
// Action tracking helpers
// ---------------------------------------------------------------------------

fn update_action_tracking(
    env: &Env,
    seq: u64,
    kind: LogEventKind,
    action: &Symbol,
    actor: &Address,
    timestamp: u64,
) {
    // Update per-action lifetime metrics.
    let act_key = action_metrics_key(action);
    let metrics = match env.storage().persistent().get::<_, ActionMetrics>(&act_key) {
        Some(mut existing) => {
            existing.count += 1;
            existing.last_timestamp = timestamp;
            existing.last_actor = actor.clone();
            existing.last_seq = seq;
            existing
        }
        None => ActionMetrics {
            action: action.clone(),
            count: 1,
            first_timestamp: timestamp,
            last_timestamp: timestamp,
            last_actor: actor.clone(),
            last_seq: seq,
        },
    };
    env.storage().persistent().set(&act_key, &metrics);

    // Update per-actor lifetime activity.
    let actor_key = actor_activity_key(actor);
    let kind_disc = kind as u32;
    let activity = match env
        .storage()
        .persistent()
        .get::<_, ActorActivity>(&actor_key)
    {
        Some(mut existing) => {
            existing.total_actions += 1;
            existing.last_action = action.clone();
            existing.last_timestamp = timestamp;
            existing.last_seq = seq;
            let k_count = existing.counts_by_kind.get(kind_disc).unwrap_or(0u64);
            existing.counts_by_kind.set(kind_disc, k_count + 1);
            existing
        }
        None => {
            let mut counts = Map::new(env);
            counts.set(kind_disc, 1u64);
            ActorActivity {
                actor: actor.clone(),
                total_actions: 1,
                last_action: action.clone(),
                last_timestamp: timestamp,
                last_seq: seq,
                counts_by_kind: counts,
            }
        }
    };
    env.storage().persistent().set(&actor_key, &activity);
}

/// Retrieve lifetime action tracking metrics for `action`, if ever logged.
pub fn get_action_metrics(env: &Env, action: &Symbol) -> Option<ActionMetrics> {
    env.storage().persistent().get(&action_metrics_key(action))
}

/// Retrieve lifetime activity tracking metrics for `actor`, if ever logged.
pub fn get_actor_activity(env: &Env, actor: &Address) -> Option<ActorActivity> {
    env.storage().persistent().get(&actor_activity_key(actor))
}

// ---------------------------------------------------------------------------
// Logging
// ---------------------------------------------------------------------------

/// Append a hash-chained compliance log entry. Returns the assigned sequence number.
///
/// Updates global stats, per-action metrics, per-actor activity, and the
/// cryptographic hash chain tip. If live entries exceed [`MAX_LOG_ENTRIES`],
/// the oldest entry is evicted and its hash is saved as the head anchor so
/// chain verification continues to succeed seamlessly.
pub fn append(
    env: &Env,
    kind: LogEventKind,
    action: Symbol,
    actor: &Address,
    invoice_id: u64,
    data_hash: Option<BytesN<32>>,
    note: String,
) -> u64 {
    let seq = increment_seq(env);
    let timestamp = env.ledger().timestamp();
    let ledger = env.ledger().sequence();
    let prev_hash = get_chain_tip(env);

    let mut entry = ComplianceLogEntry {
        seq,
        kind,
        action: action.clone(),
        actor: actor.clone(),
        invoice_id,
        timestamp,
        ledger,
        data_hash,
        note,
        prev_hash,
        entry_hash: genesis_hash(env),
    };
    let entry_hash = compute_entry_hash(env, &entry);
    entry.entry_hash = entry_hash.clone();

    env.storage().persistent().set(&entry_key(seq), &entry);
    set_chain_tip(env, &entry_hash);

    // Update stats.
    let mut stats = get_stats(env);
    stats.total_appended += 1;
    let kind_disc = kind as u32;
    let count = stats.counts_by_kind.get(kind_disc).unwrap_or(0u64);
    stats.counts_by_kind.set(kind_disc, count + 1);
    set_stats(env, &stats);

    // Update per-action and per-actor tracking indices.
    update_action_tracking(env, seq, kind, &action, actor, timestamp);

    // Evict oldest if over the cap while preserving the head hash-chain anchor.
    let mut head = get_head(env);
    while seq >= head && (seq - head + 1) > MAX_LOG_ENTRIES {
        if let Some(evicted) = get_entry(env, head) {
            set_head_prev_hash(env, &evicted.entry_hash);
        }
        env.storage().persistent().remove(&entry_key(head));
        head += 1;
        set_head(env, head);
    }

    emit_entry_appended(env, seq, &action, actor, kind);
    seq
}

// ---------------------------------------------------------------------------
// Read & query API
// ---------------------------------------------------------------------------

/// Retrieve a single log entry by its sequence number.
/// Returns `None` if the entry has been evicted, purged, or does not exist.
pub fn get_entry(env: &Env, seq: u64) -> Option<ComplianceLogEntry> {
    env.storage().persistent().get(&entry_key(seq))
}

/// Current range of live (non-evicted) sequence numbers: `(head, tail)`.
/// `head` is the oldest live entry; `tail` is the most recently appended.
pub fn get_live_range(env: &Env) -> (u64, u64) {
    let tail = get_seq(env);
    let head = get_head(env);
    (head, tail)
}

/// Retrieve up to `limit` entries starting from `from_seq` (inclusive).
/// Skips evicted or missing entries silently.
pub fn get_entries_from(env: &Env, from_seq: u64, limit: u32) -> Vec<ComplianceLogEntry> {
    let (head, tail) = get_live_range(env);
    let mut result = Vec::new(env);
    if tail == 0 || limit == 0 {
        return result;
    }
    let mut seq = if from_seq < head { head } else { from_seq };
    let mut count = 0u32;
    while seq <= tail && count < limit {
        if let Some(entry) = get_entry(env, seq) {
            result.push_back(entry);
            count += 1;
        }
        seq += 1;
    }
    result
}

/// Count lifetime appended entries by event kind.
pub fn count_by_kind(env: &Env, kind: LogEventKind) -> u64 {
    let stats = get_stats(env);
    stats.counts_by_kind.get(kind as u32).unwrap_or(0u64)
}

/// Return live entries (up to `max_results`) whose `timestamp` falls in
/// `[from_ts, to_ts]` inclusive. Scans from the head forward.
pub fn entries_in_range(
    env: &Env,
    from_ts: u64,
    to_ts: u64,
    max_results: u32,
) -> Vec<ComplianceLogEntry> {
    let (head, tail) = get_live_range(env);
    let mut result = Vec::new(env);
    if from_ts > to_ts || max_results == 0 {
        return result;
    }
    let mut seq = head;
    while seq <= tail && result.len() < max_results {
        if let Some(entry) = get_entry(env, seq) {
            if entry.timestamp >= from_ts && entry.timestamp <= to_ts {
                result.push_back(entry);
            }
        }
        seq += 1;
    }
    result
}

/// Return live entries (up to `max_results`) initiated by `actor`.
pub fn entries_by_actor(env: &Env, actor: &Address, max_results: u32) -> Vec<ComplianceLogEntry> {
    let (head, tail) = get_live_range(env);
    let mut result = Vec::new(env);
    let mut seq = head;
    while seq <= tail && result.len() < max_results {
        if let Some(entry) = get_entry(env, seq) {
            if entry.actor == *actor {
                result.push_back(entry);
            }
        }
        seq += 1;
    }
    result
}

/// Return live entries (up to `max_results`) matching `action`.
pub fn entries_by_action(env: &Env, action: &Symbol, max_results: u32) -> Vec<ComplianceLogEntry> {
    let (head, tail) = get_live_range(env);
    let mut result = Vec::new(env);
    let mut seq = head;
    while seq <= tail && result.len() < max_results {
        if let Some(entry) = get_entry(env, seq) {
            if entry.action == *action {
                result.push_back(entry);
            }
        }
        seq += 1;
    }
    result
}

/// Return live entries (up to `max_results`) matching `kind`.
pub fn entries_by_kind(env: &Env, kind: LogEventKind, max_results: u32) -> Vec<ComplianceLogEntry> {
    let (head, tail) = get_live_range(env);
    let mut result = Vec::new(env);
    let mut seq = head;
    while seq <= tail && result.len() < max_results {
        if let Some(entry) = get_entry(env, seq) {
            if entry.kind == kind {
                result.push_back(entry);
            }
        }
        seq += 1;
    }
    result
}

/// Return live entries (up to `max_results`) scoped to `invoice_id`.
pub fn entries_by_invoice(env: &Env, invoice_id: u64, max_results: u32) -> Vec<ComplianceLogEntry> {
    let (head, tail) = get_live_range(env);
    let mut result = Vec::new(env);
    let mut seq = head;
    while seq <= tail && result.len() < max_results {
        if let Some(entry) = get_entry(env, seq) {
            if entry.invoice_id == invoice_id {
                result.push_back(entry);
            }
        }
        seq += 1;
    }
    result
}

// ---------------------------------------------------------------------------
// Tamper detection
// ---------------------------------------------------------------------------

/// Verify the hash commitment and chain linkage of a single live log entry.
///
/// Returns `true` only when `seq` is in the live range `[head..=tail]`, its
/// stored fields match `entry_hash`, its `prev_hash` links to its predecessor
/// (or the head anchor when `seq == head`), and—if `seq == tail`—`entry_hash`
/// equals the recorded chain tip.
pub fn verify_entry(env: &Env, seq: u64) -> bool {
    let (head, tail) = get_live_range(env);
    if seq == 0 || tail == 0 || seq < head || seq > tail {
        return false;
    }
    let entry = match get_entry(env, seq) {
        Some(e) => e,
        None => return false,
    };
    if entry.seq != seq {
        return false;
    }
    if compute_entry_hash(env, &entry) != entry.entry_hash {
        return false;
    }
    let expected_prev = if seq == head {
        get_head_prev_hash(env)
    } else {
        match get_entry(env, seq - 1) {
            Some(prev) => prev.entry_hash,
            None => return false,
        }
    };
    if entry.prev_hash != expected_prev {
        return false;
    }
    if seq == tail && entry.entry_hash != get_chain_tip(env) {
        return false;
    }
    true
}

/// Verify the full cryptographic hash chain across all live entries without
/// emitting events.
pub fn verify_integrity(env: &Env) -> IntegrityReport {
    let (head, tail) = get_live_range(env);
    let stored_tip = get_chain_tip(env);
    let verified_at = env.ledger().timestamp();

    // Empty log (never appended).
    if tail == 0 {
        let valid = stored_tip == genesis_hash(env);
        return IntegrityReport {
            valid,
            checked_entries: 0,
            first_invalid_seq: if valid { None } else { Some(0) },
            reason: if valid {
                TamperReason::None
            } else {
                TamperReason::TipHashMismatch
            },
            tip_hash: stored_tip,
            verified_at,
        };
    }

    // All entries purged via retention sweep (`head > tail`).
    if head > tail {
        let valid = get_head_prev_hash(env) == stored_tip;
        return IntegrityReport {
            valid,
            checked_entries: 0,
            first_invalid_seq: if valid { None } else { Some(tail) },
            reason: if valid {
                TamperReason::None
            } else {
                TamperReason::TipHashMismatch
            },
            tip_hash: stored_tip,
            verified_at,
        };
    }

    let mut expected_prev = get_head_prev_hash(env);
    let mut checked = 0u64;
    let mut seq = head;

    while seq <= tail {
        let entry = match get_entry(env, seq) {
            Some(e) => e,
            None => {
                return IntegrityReport {
                    valid: false,
                    checked_entries: checked,
                    first_invalid_seq: Some(seq),
                    reason: TamperReason::MissingEntry,
                    tip_hash: stored_tip,
                    verified_at,
                };
            }
        };

        checked += 1;

        if entry.prev_hash != expected_prev {
            return IntegrityReport {
                valid: false,
                checked_entries: checked,
                first_invalid_seq: Some(seq),
                reason: TamperReason::ChainLinkBroken,
                tip_hash: stored_tip,
                verified_at,
            };
        }

        if entry.seq != seq || compute_entry_hash(env, &entry) != entry.entry_hash {
            return IntegrityReport {
                valid: false,
                checked_entries: checked,
                first_invalid_seq: Some(seq),
                reason: TamperReason::HashMismatch,
                tip_hash: stored_tip,
                verified_at,
            };
        }

        expected_prev = entry.entry_hash;
        seq += 1;
    }

    if expected_prev != stored_tip {
        return IntegrityReport {
            valid: false,
            checked_entries: checked,
            first_invalid_seq: Some(tail),
            reason: TamperReason::TipHashMismatch,
            tip_hash: stored_tip,
            verified_at,
        };
    }

    IntegrityReport {
        valid: true,
        checked_entries: checked,
        first_invalid_seq: None,
        reason: TamperReason::None,
        tip_hash: stored_tip,
        verified_at,
    }
}

/// Run [`verify_integrity`] and emit a `(al, tamper)` alert event if tampering
/// or corruption is detected.
pub fn detect_tampering(env: &Env) -> IntegrityReport {
    let report = verify_integrity(env);
    if !report.valid {
        emit_tamper_detected(env, report.first_invalid_seq.unwrap_or(0), report.reason);
    }
    report
}

// ---------------------------------------------------------------------------
// Reporting
// ---------------------------------------------------------------------------

/// Generate a comprehensive security audit report for the `[from_ts, to_ts]`
/// timestamp window (inclusive), including live integrity verification.
///
/// Panics if `from_ts > to_ts`. Emits a `(al, report)` event on completion.
pub fn generate_report(env: &Env, from_ts: u64, to_ts: u64) -> AuditReport {
    assert!(from_ts <= to_ts, "invalid report range: from_ts > to_ts");

    let (head, tail) = get_live_range(env);
    let stats = get_stats(env);
    let generated_at = env.ledger().timestamp();

    let mut total_live_entries = 0u64;
    let mut window_entries = 0u64;
    let mut window_counts_by_kind: Map<u32, u64> = Map::new(env);
    let mut security_event_count = 0u64;
    let mut seen_actors: Map<Address, bool> = Map::new(env);
    let mut seen_actions: Map<Symbol, bool> = Map::new(env);

    if tail > 0 && head <= tail {
        let mut seq = head;
        while seq <= tail {
            if let Some(entry) = get_entry(env, seq) {
                total_live_entries += 1;
                if entry.timestamp >= from_ts && entry.timestamp <= to_ts {
                    window_entries += 1;
                    let kind_disc = entry.kind as u32;
                    let current = window_counts_by_kind.get(kind_disc).unwrap_or(0u64);
                    window_counts_by_kind.set(kind_disc, current + 1);
                    if entry.kind == LogEventKind::SecurityEvent {
                        security_event_count += 1;
                    }
                    seen_actors.set(entry.actor, true);
                    seen_actions.set(entry.action, true);
                }
            }
            seq += 1;
        }
    }

    let integrity = verify_integrity(env);
    emit_report_generated(env, from_ts, to_ts, window_entries, integrity.valid);

    AuditReport {
        from_ts,
        to_ts,
        generated_at,
        total_live_entries,
        total_appended: stats.total_appended,
        total_purged: stats.total_purged,
        window_entries,
        window_counts_by_kind,
        security_event_count,
        unique_actors: seen_actors.len(),
        unique_actions: seen_actions.len(),
        integrity_valid: integrity.valid,
        tampered_seq: integrity.first_invalid_seq,
        chain_tip: integrity.tip_hash,
    }
}

// ---------------------------------------------------------------------------
// Retention / purge
// ---------------------------------------------------------------------------

/// Purge entries older than the configured retention window while advancing
/// the head hash-chain anchor so remaining entries continue to verify cleanly.
/// Emits a `purged` event with the count of entries removed.
/// Returns the number of entries purged.
pub fn purge_expired(env: &Env, admin: &Address) -> u64 {
    let retention = get_retention_secs(env);
    let cutoff_ts = env.ledger().timestamp().saturating_sub(retention);
    let (head, tail) = get_live_range(env);
    let mut purged = 0u64;
    let mut new_head = head;
    let mut new_head_prev = get_head_prev_hash(env);

    let mut seq = head;
    while seq <= tail {
        match get_entry(env, seq) {
            Some(entry) if entry.timestamp < cutoff_ts => {
                new_head_prev = entry.entry_hash;
                env.storage().persistent().remove(&entry_key(seq));
                purged += 1;
                new_head = seq + 1;
            }
            _ => break, // entries are in timestamp order; stop at first live one
        }
        seq += 1;
    }

    if purged > 0 {
        set_head(env, new_head);
        set_head_prev_hash(env, &new_head_prev);
        let mut stats = get_stats(env);
        stats.total_purged += purged;
        set_stats(env, &stats);
        emit_entries_purged(env, admin, purged, new_head);
    }

    purged
}

// ---------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------

fn emit_entry_appended(env: &Env, seq: u64, action: &Symbol, actor: &Address, kind: LogEventKind) {
    env.events().publish(
        (symbol_short!("al"), symbol_short!("appended")),
        (seq, action.clone(), actor.clone(), kind as u32),
    );
}

fn emit_entries_purged(env: &Env, admin: &Address, count: u64, new_head: u64) {
    env.events().publish(
        (symbol_short!("al"), symbol_short!("purged")),
        (admin.clone(), count, new_head),
    );
}

fn emit_retention_configured(env: &Env, secs: u64) {
    env.events()
        .publish((symbol_short!("al"), symbol_short!("retntn")), secs);
}

fn emit_reader_added(env: &Env, admin: &Address, reader: &Address) {
    env.events().publish(
        (symbol_short!("al"), symbol_short!("rdr_add")),
        (admin.clone(), reader.clone()),
    );
}

fn emit_reader_removed(env: &Env, admin: &Address, reader: &Address) {
    env.events().publish(
        (symbol_short!("al"), symbol_short!("rdr_del")),
        (admin.clone(), reader.clone()),
    );
}

fn emit_tamper_detected(env: &Env, seq: u64, reason: TamperReason) {
    env.events().publish(
        (symbol_short!("al"), symbol_short!("tamper")),
        (seq, reason as u32),
    );
}

fn emit_report_generated(
    env: &Env,
    from_ts: u64,
    to_ts: u64,
    window_entries: u64,
    integrity_valid: bool,
) {
    env.events().publish(
        (symbol_short!("al"), symbol_short!("report")),
        (from_ts, to_ts, window_entries, integrity_valid),
    );
}

// ---------------------------------------------------------------------------
// Tests (Issue #1339: 8 comprehensive security audit logging tests)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SplitContract, SplitContractClient};
    use soroban_sdk::{
        testutils::{Address as _, Events as _, Ledger},
        token::StellarAssetClient,
        Address, BytesN, Env, String,
    };

    fn setup_audit() -> (Env, Address, Address) {
        let env = Env::default();
        env.mock_all_auths();

        let contract_id = env.register(SplitContract, ());
        let token_admin = Address::generate(&env);
        let token_id = env
            .register_stellar_asset_contract_v2(token_admin.clone())
            .address();
        StellarAssetClient::new(&env, &token_id).mint(&token_admin, &1_000_000_000);

        let admin = Address::generate(&env);
        let treasury = Address::generate(&env);
        let c = SplitContractClient::new(&env, &contract_id);
        c.initialize(
            &admin, &0_i128, &treasury, &token_id, &0_u32, &None, &0_u32, &0_u32, &0_u64,
        );
        env.ledger().set_timestamp(1_000);
        env.ledger().set_sequence_number(10);

        (env, contract_id, admin)
    }

    /// Test 1: Event logging records complete metadata, assigns monotonic sequence
    /// numbers, persists data hashes, supports range/pagination queries, and emits events.
    #[test]
    fn test_1339_event_logging_and_retrieval() {
        let (env, contract_id, admin) = setup_audit();
        let c = SplitContractClient::new(&env, &contract_id);

        let payload_hash = BytesN::from_array(&env, &[0xAB; 32]);
        let seq1 = c.log_audit_event(
            &admin,
            &LogEventKind::AdminAction,
            &symbol_short!("pause"),
            &0,
            &Some(payload_hash.clone()),
            &String::from_str(&env, "maintenance pause"),
        );
        assert_eq!(seq1, 1);

        env.ledger().set_timestamp(1_500);
        env.ledger().set_sequence_number(15);
        let seq2 = c.log_audit_event(
            &admin,
            &LogEventKind::SecurityEvent,
            &symbol_short!("anom_pay"),
            &42,
            &None,
            &String::from_str(&env, "velocity spike"),
        );
        assert_eq!(seq2, 2);

        env.ledger().set_timestamp(2_000);
        let seq3 = c.log_audit_event(
            &admin,
            &LogEventKind::Payment,
            &symbol_short!("pay"),
            &42,
            &None,
            &String::from_str(&env, "invoice funded"),
        );
        assert_eq!(seq3, 3);

        // Verify entry fields and metadata.
        let e1 = c
            .get_audit_entry(&admin, &1)
            .expect("entry 1 must be stored");
        assert_eq!(e1.seq, 1);
        assert_eq!(e1.kind, LogEventKind::AdminAction);
        assert_eq!(e1.action, symbol_short!("pause"));
        assert_eq!(e1.actor, admin);
        assert_eq!(e1.invoice_id, 0);
        assert_eq!(e1.timestamp, 1_000);
        assert_eq!(e1.ledger, 10);
        assert_eq!(e1.data_hash, Some(payload_hash));
        assert_eq!(e1.note, String::from_str(&env, "maintenance pause"));

        // Verify pagination and timestamp window queries.
        let page = c.get_audit_entries(&admin, &1, &2);
        assert_eq!(page.len(), 2);
        assert_eq!(page.get(0).expect("first").seq, 1);
        assert_eq!(page.get(1).expect("second").seq, 2);

        let window = c.get_audit_entries_in_range(&admin, &1_200, &2_000, &10);
        assert_eq!(window.len(), 2);
        assert_eq!(window.get(0).expect("first in window").seq, 2);
        assert_eq!(window.get(1).expect("second in window").seq, 3);

        // Verify aggregate stats and per-kind counts.
        let stats = c.get_audit_stats();
        assert_eq!(stats.total_appended, 3);
        assert_eq!(stats.total_purged, 0);
        assert_eq!(
            stats.counts_by_kind.get(LogEventKind::SecurityEvent as u32),
            Some(1)
        );
        assert!(!env.events().all().events().is_empty());
    }

    /// Test 2: Reader and auditor access controls enforce least privilege.
    #[test]
    fn test_1339_access_control_and_reader_management() {
        let (env, contract_id, admin) = setup_audit();
        let c = SplitContractClient::new(&env, &contract_id);

        let reader = Address::generate(&env);
        let auditor = Address::generate(&env);
        let outsider = Address::generate(&env);

        // Outsider cannot log events.
        assert!(c
            .try_log_audit_event(
                &outsider,
                &LogEventKind::SecurityEvent,
                &symbol_short!("spoof"),
                &0,
                &None,
                &String::from_str(&env, "unauthorized"),
            )
            .is_err());

        // Registered security auditor can log events.
        c.add_security_auditor(&auditor);
        let seq = c.log_audit_event(
            &auditor,
            &LogEventKind::SecurityEvent,
            &symbol_short!("sec_chk"),
            &7,
            &None,
            &String::from_str(&env, "auditor note"),
        );
        assert_eq!(seq, 1);

        // Outsider cannot read entries or generate reports.
        assert!(c.try_get_audit_entry(&outsider, &1).is_err());
        assert!(c
            .try_generate_security_audit_report(&outsider, &0, &5_000)
            .is_err());

        // Admin adds reader (idempotently); reader can now read and generate reports.
        c.add_audit_reader(&reader);
        c.add_audit_reader(&reader);
        assert_eq!(c.get_audit_readers().len(), 1);
        assert!(c.get_audit_entry(&reader, &1).is_some());
        let report = c.generate_security_audit_report(&reader, &0, &5_000);
        assert_eq!(report.window_entries, 1);

        // Removing reader revokes read access; removing again fails.
        c.remove_audit_reader(&reader);
        assert!(c.get_audit_readers().is_empty());
        assert!(c.try_get_audit_entry(&reader, &1).is_err());
        assert!(c.try_remove_audit_reader(&reader).is_err());
    }

    /// Test 3: Action tracking accurately aggregates per-action metrics,
    /// per-actor activity, and filtered log queries across actors and kinds.
    #[test]
    fn test_1339_action_tracking_accuracy() {
        let (env, contract_id, admin) = setup_audit();
        let c = SplitContractClient::new(&env, &contract_id);

        let auditor = Address::generate(&env);
        c.add_security_auditor(&auditor);

        env.ledger().set_timestamp(1_000);
        c.log_audit_event(
            &admin,
            &LogEventKind::AdminAction,
            &symbol_short!("set_fee"),
            &0,
            &None,
            &String::from_str(&env, "fee 50bps"),
        );

        env.ledger().set_timestamp(2_000);
        c.log_audit_event(
            &auditor,
            &LogEventKind::SecurityEvent,
            &symbol_short!("alert"),
            &10,
            &None,
            &String::from_str(&env, "first alert"),
        );

        env.ledger().set_timestamp(3_000);
        c.log_audit_event(
            &admin,
            &LogEventKind::SecurityEvent,
            &symbol_short!("alert"),
            &10,
            &None,
            &String::from_str(&env, "escalated alert"),
        );

        // Verify per-action metrics.
        let alert_metrics = c
            .get_audit_action_metrics(&admin, &symbol_short!("alert"))
            .expect("alert metrics should exist");
        assert_eq!(alert_metrics.action, symbol_short!("alert"));
        assert_eq!(alert_metrics.count, 2);
        assert_eq!(alert_metrics.first_timestamp, 2_000);
        assert_eq!(alert_metrics.last_timestamp, 3_000);
        assert_eq!(alert_metrics.last_actor, admin);
        assert_eq!(alert_metrics.last_seq, 3);
        assert!(c
            .get_audit_action_metrics(&admin, &symbol_short!("missing"))
            .is_none());

        // Verify per-actor activity tracking.
        let admin_activity = c
            .get_audit_actor_activity(&admin, &admin)
            .expect("admin activity should exist");
        assert_eq!(admin_activity.total_actions, 2);
        assert_eq!(admin_activity.last_action, symbol_short!("alert"));
        assert_eq!(admin_activity.last_timestamp, 3_000);
        assert_eq!(admin_activity.last_seq, 3);
        assert_eq!(
            admin_activity
                .counts_by_kind
                .get(LogEventKind::AdminAction as u32),
            Some(1)
        );
        assert_eq!(
            admin_activity
                .counts_by_kind
                .get(LogEventKind::SecurityEvent as u32),
            Some(1)
        );

        let auditor_activity = c
            .get_audit_actor_activity(&admin, &auditor)
            .expect("auditor activity should exist");
        assert_eq!(auditor_activity.total_actions, 1);
        assert_eq!(auditor_activity.last_seq, 2);

        // Verify filtered queries by actor, action, kind, and invoice.
        assert_eq!(c.get_audit_entries_by_actor(&admin, &admin, &10).len(), 2);
        assert_eq!(
            c.get_audit_entries_by_action(&admin, &symbol_short!("alert"), &10)
                .len(),
            2
        );
        assert_eq!(
            c.get_audit_entries_by_kind(&admin, &LogEventKind::SecurityEvent, &10)
                .len(),
            2
        );
        let invoice_entries = env.as_contract(&contract_id, || entries_by_invoice(&env, 10, 10));
        assert_eq!(invoice_entries.len(), 2);
    }

    /// Test 4: Hash-chain links and integrity verification succeed on an
    /// untampered empty and populated audit log.
    #[test]
    fn test_1339_hash_chain_integrity_on_valid_log() {
        let (env, contract_id, admin) = setup_audit();
        let c = SplitContractClient::new(&env, &contract_id);

        // Empty log is valid with all-zero genesis tip.
        let empty_report = c.verify_audit_log_integrity();
        assert!(empty_report.valid);
        assert_eq!(empty_report.checked_entries, 0);
        assert_eq!(empty_report.first_invalid_seq, None);
        assert_eq!(empty_report.reason, TamperReason::None);
        assert_eq!(empty_report.tip_hash, genesis_hash(&env));
        assert!(!c.verify_audit_entry(&1));

        // Append three entries and confirm unbroken SHA-256 chain linkage.
        for i in 1..=3u64 {
            env.ledger().set_timestamp(1_000 + i * 100);
            c.log_audit_event(
                &admin,
                &LogEventKind::InvoiceLifecycle,
                &symbol_short!("st_chg"),
                &i,
                &None,
                &String::from_str(&env, "transition"),
            );
        }

        let e1 = c.get_audit_entry(&admin, &1).expect("entry 1");
        let e2 = c.get_audit_entry(&admin, &2).expect("entry 2");
        let e3 = c.get_audit_entry(&admin, &3).expect("entry 3");

        assert_eq!(e1.prev_hash, genesis_hash(&env));
        assert_eq!(e2.prev_hash, e1.entry_hash);
        assert_eq!(e3.prev_hash, e2.entry_hash);
        assert_eq!(c.get_audit_chain_tip(), e3.entry_hash);
        assert_ne!(e1.entry_hash, e2.entry_hash);

        assert!(c.verify_audit_entry(&1));
        assert!(c.verify_audit_entry(&2));
        assert!(c.verify_audit_entry(&3));

        let report = c.verify_audit_log_integrity();
        assert!(report.valid);
        assert_eq!(report.checked_entries, 3);
        assert_eq!(report.first_invalid_seq, None);
        assert_eq!(report.reason, TamperReason::None);
        assert_eq!(report.tip_hash, e3.entry_hash);
    }

    /// Test 5: Tamper detection catches modified entry fields (`HashMismatch`),
    /// forged entry hashes (`ChainLinkBroken`), and tip mismatches (`TipHashMismatch`).
    #[test]
    fn test_1339_tamper_detection_modified_entry_and_forged_hash() {
        let (env, contract_id, admin) = setup_audit();
        let c = SplitContractClient::new(&env, &contract_id);

        for i in 1..=3u64 {
            c.log_audit_event(
                &admin,
                &LogEventKind::AdminAction,
                &symbol_short!("cfg_upd"),
                &i,
                &None,
                &String::from_str(&env, "original"),
            );
        }

        // Case A: Mutate entry 2's note in storage without touching hashes -> HashMismatch.
        env.as_contract(&contract_id, || {
            let mut tampered = get_entry(&env, 2).expect("entry 2 exists");
            tampered.note = String::from_str(&env, "tampered note");
            env.storage().persistent().set(&entry_key(2), &tampered);
        });
        assert!(!c.verify_audit_entry(&2));
        let r_hash = c.verify_audit_log_integrity();
        assert!(!r_hash.valid);
        assert_eq!(r_hash.first_invalid_seq, Some(2));
        assert_eq!(r_hash.reason, TamperReason::HashMismatch);

        // Case B: Attacker recomputes entry 2's entry_hash to hide the edit ->
        // entry 3's prev_hash no longer matches -> ChainLinkBroken at seq 3.
        env.as_contract(&contract_id, || {
            let mut forged = get_entry(&env, 2).expect("entry 2 exists");
            forged.entry_hash = compute_entry_hash(&env, &forged);
            env.storage().persistent().set(&entry_key(2), &forged);
        });
        assert!(!c.verify_audit_entry(&3));
        let r_link = c.verify_audit_log_integrity();
        assert!(!r_link.valid);
        assert_eq!(r_link.first_invalid_seq, Some(3));
        assert_eq!(r_link.reason, TamperReason::ChainLinkBroken);

        // Case C: Attacker rewrites chain tip to a bogus hash on an otherwise valid log.
        let (env2, cid2, admin2) = setup_audit();
        let c2 = SplitContractClient::new(&env2, &cid2);
        c2.log_audit_event(
            &admin2,
            &LogEventKind::SecurityEvent,
            &symbol_short!("login"),
            &0,
            &None,
            &String::from_str(&env2, "ok"),
        );
        env2.as_contract(&cid2, || {
            set_chain_tip(&env2, &BytesN::from_array(&env2, &[0xFF; 32]));
        });
        assert!(!c2.verify_audit_entry(&1));
        let r_tip = c2.verify_audit_log_integrity();
        assert!(!r_tip.valid);
        assert_eq!(r_tip.first_invalid_seq, Some(1));
        assert_eq!(r_tip.reason, TamperReason::TipHashMismatch);
    }

    /// Test 6: Tamper detection catches deleted live entries (`MissingEntry`).
    #[test]
    fn test_1339_tamper_detection_missing_entry_gap() {
        let (env, contract_id, admin) = setup_audit();
        let c = SplitContractClient::new(&env, &contract_id);

        for i in 1..=3u64 {
            c.log_audit_event(
                &admin,
                &LogEventKind::Payment,
                &symbol_short!("pay"),
                &i,
                &None,
                &String::from_str(&env, "payment"),
            );
        }

        // Remove live entry 2 directly from persistent storage.
        env.as_contract(&contract_id, || {
            env.storage().persistent().remove(&entry_key(2));
        });

        assert!(!c.verify_audit_entry(&2));
        assert!(!c.verify_audit_entry(&3));

        let report = c.verify_audit_log_integrity();
        assert!(!report.valid);
        assert_eq!(report.checked_entries, 1);
        assert_eq!(report.first_invalid_seq, Some(2));
        assert_eq!(report.reason, TamperReason::MissingEntry);
    }

    /// Test 7: Retention configuration and expired-entry purges preserve
    /// hash-chain integrity across partial and full sweeps.
    #[test]
    fn test_1339_retention_purge_preserves_chain_integrity() {
        let (env, contract_id, admin) = setup_audit();
        let c = SplitContractClient::new(&env, &contract_id);

        assert_eq!(c.get_audit_retention(), DEFAULT_RETENTION_SECS);
        c.set_audit_retention(&500);
        assert_eq!(c.get_audit_retention(), 500);

        // Log entries at t=1000, t=1200, t=1700.
        env.ledger().set_timestamp(1_000);
        c.log_audit_event(
            &admin,
            &LogEventKind::AdminAction,
            &symbol_short!("old_1"),
            &0,
            &None,
            &String::from_str(&env, "first"),
        );
        env.ledger().set_timestamp(1_200);
        c.log_audit_event(
            &admin,
            &LogEventKind::AdminAction,
            &symbol_short!("old_2"),
            &0,
            &None,
            &String::from_str(&env, "second"),
        );
        env.ledger().set_timestamp(1_700);
        c.log_audit_event(
            &admin,
            &LogEventKind::SecurityEvent,
            &symbol_short!("recent"),
            &0,
            &None,
            &String::from_str(&env, "third"),
        );

        // Advance to t=1800 -> cutoff = 1300; entries 1 and 2 expire, entry 3 remains.
        env.ledger().set_timestamp(1_800);
        let purged = c.purge_expired_audit_logs();
        assert_eq!(purged, 2);
        assert!(c.get_audit_entry(&admin, &1).is_none());
        assert!(c.get_audit_entry(&admin, &2).is_none());
        assert!(c.get_audit_entry(&admin, &3).is_some());

        // Remaining entry 3 verifies cleanly against the updated head anchor.
        assert!(c.verify_audit_entry(&3));
        let partial = c.verify_audit_log_integrity();
        assert!(partial.valid);
        assert_eq!(partial.checked_entries, 1);
        assert_eq!(partial.reason, TamperReason::None);

        // Advance past entry 3 and purge everything; then append entry 4 and re-verify.
        env.ledger().set_timestamp(3_000);
        assert_eq!(c.purge_expired_audit_logs(), 1);
        let empty_after_purge = c.verify_audit_log_integrity();
        assert!(empty_after_purge.valid);
        assert_eq!(empty_after_purge.checked_entries, 0);

        let seq4 = c.log_audit_event(
            &admin,
            &LogEventKind::SecurityEvent,
            &symbol_short!("post_prg"),
            &0,
            &None,
            &String::from_str(&env, "after full purge"),
        );
        assert_eq!(seq4, 4);
        assert!(c.verify_audit_entry(&4));
        let post_report = c.verify_audit_log_integrity();
        assert!(post_report.valid);
        assert_eq!(post_report.checked_entries, 1);

        let stats = c.get_audit_stats();
        assert_eq!(stats.total_appended, 4);
        assert_eq!(stats.total_purged, 3);
    }

    /// Test 8: Comprehensive audit reporting summarises windowed metrics,
    /// kind breakdowns, unique actors/actions, and reflects tamper status.
    #[test]
    fn test_1339_comprehensive_audit_reporting() {
        let (env, contract_id, admin) = setup_audit();
        let c = SplitContractClient::new(&env, &contract_id);

        let auditor = Address::generate(&env);
        c.add_security_auditor(&auditor);

        env.ledger().set_timestamp(1_000);
        c.log_audit_event(
            &admin,
            &LogEventKind::AdminAction,
            &symbol_short!("init_cfg"),
            &0,
            &None,
            &String::from_str(&env, "outside window"),
        );

        env.ledger().set_timestamp(2_000);
        c.log_audit_event(
            &admin,
            &LogEventKind::SecurityEvent,
            &symbol_short!("auth_fl"),
            &1,
            &None,
            &String::from_str(&env, "failed auth"),
        );

        env.ledger().set_timestamp(2_500);
        c.log_audit_event(
            &auditor,
            &LogEventKind::SecurityEvent,
            &symbol_short!("anom_tx"),
            &2,
            &None,
            &String::from_str(&env, "anomaly"),
        );

        env.ledger().set_timestamp(3_000);
        c.log_audit_event(
            &auditor,
            &LogEventKind::Payment,
            &symbol_short!("pay"),
            &2,
            &None,
            &String::from_str(&env, "payment ok"),
        );

        // Invalid range (from_ts > to_ts) is rejected.
        assert!(c
            .try_generate_security_audit_report(&admin, &3_000, &2_000)
            .is_err());

        // Windowed report over [2_000, 3_000] covers entries 2, 3, 4.
        let report = c.generate_security_audit_report(&admin, &2_000, &3_000);
        assert_eq!(report.from_ts, 2_000);
        assert_eq!(report.to_ts, 3_000);
        assert_eq!(report.total_live_entries, 4);
        assert_eq!(report.total_appended, 4);
        assert_eq!(report.total_purged, 0);
        assert_eq!(report.window_entries, 3);
        assert_eq!(report.security_event_count, 2);
        assert_eq!(
            report
                .window_counts_by_kind
                .get(LogEventKind::SecurityEvent as u32),
            Some(2)
        );
        assert_eq!(
            report
                .window_counts_by_kind
                .get(LogEventKind::Payment as u32),
            Some(1)
        );
        assert_eq!(report.unique_actors, 2);
        assert_eq!(report.unique_actions, 3);
        assert!(report.integrity_valid);
        assert_eq!(report.tampered_seq, None);
        assert_eq!(report.chain_tip, c.get_audit_chain_tip());

        // Tamper entry 3 and verify report flags integrity_valid = false and tampered_seq = Some(3).
        env.as_contract(&contract_id, || {
            let mut tampered = get_entry(&env, 3).expect("entry 3");
            tampered.invoice_id = 999;
            env.storage().persistent().set(&entry_key(3), &tampered);
        });
        let tampered_report = c.generate_security_audit_report(&admin, &2_000, &3_000);
        assert!(!tampered_report.integrity_valid);
        assert_eq!(tampered_report.tampered_seq, Some(3));
    }
}
