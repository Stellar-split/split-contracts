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
    /// A data integrity event (checksum, hash verification, recovery).
    IntegrityEvent = 6,
    /// A payment reconciliation event (mismatch detection, auto-correction).
    ReconciliationEvent = 7,
    /// Any other event not covered above.
    Other = 8,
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
    /// Count of entries per `LogEventKind` discriminant (0–8).
    pub counts_by_kind: Map<u32, u64>,
}

/// Outcome of an access-control decision recorded in the audit log.
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AccessDecision {
    /// The actor was granted a role.
    RoleGranted = 0,
    /// A role was revoked from the actor.
    RoleRevoked = 1,
    /// The actor was permitted to perform the requested operation.
    Allowed = 2,
    /// The actor was denied the requested operation.
    Denied = 3,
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
// Integrity / reconciliation audit helpers
// ---------------------------------------------------------------------------

/// Append an integrity-related audit entry (checksum, hash verification,
/// recovery). `action` should be a short tag such as `chk_ok`, `chk_fail`,
/// `hash_ok`, `hash_bad`, `recovered`, or `rec_fail`.
pub fn append_integrity_event(
    env: &Env,
    action: Symbol,
    actor: &Address,
    invoice_id: u64,
    data_hash: Option<BytesN<32>>,
    note: String,
) -> u64 {
    append(
        env,
        LogEventKind::IntegrityEvent,
        action,
        actor,
        invoice_id,
        data_hash,
        note,
    )
}

/// Append a reconciliation-related audit entry (mismatch detection,
/// auto-correction, manual resolution). `action` should be a short tag such as
/// `rec_ok`, `mismatch`, `corrected`, or `corr_fail`.
pub fn append_reconciliation_event(
    env: &Env,
    action: Symbol,
    actor: &Address,
    invoice_id: u64,
    data_hash: Option<BytesN<32>>,
    note: String,
) -> u64 {
    append(
        env,
        LogEventKind::ReconciliationEvent,
        action,
        actor,
        invoice_id,
        data_hash,
        note,
    )
}

/// Convenience helper: record a successful integrity verification for an
/// invoice, binding the verified payload hash into the audit trail.
pub fn record_integrity_verified(
    env: &Env,
    actor: &Address,
    invoice_id: u64,
    data_hash: BytesN<32>,
) -> u64 {
    append_integrity_event(
        env,
        symbol_short!("chk_ok"),
        actor,
        invoice_id,
        Some(data_hash),
        String::from_str(env, "integrity verified"),
    )
}

/// Convenience helper: record a failed integrity verification.
pub fn record_integrity_failure(
    env: &Env,
    actor: &Address,
    invoice_id: u64,
    data_hash: Option<BytesN<32>>,
) -> u64 {
    append_integrity_event(
        env,
        symbol_short!("chk_fail"),
        actor,
        invoice_id,
        data_hash,
        String::from_str(env, "integrity check failed"),
    )
}

/// Convenience helper: record a safe recovery action taken after an integrity
/// failure.
pub fn record_integrity_recovery(
    env: &Env,
    actor: &Address,
    invoice_id: u64,
    data_hash: Option<BytesN<32>>,
) -> u64 {
    append_integrity_event(
        env,
        symbol_short!("recovered"),
        actor,
        invoice_id,
        data_hash,
        String::from_str(env, "integrity recovery applied"),
    )
}

/// Convenience helper: record a reconciliation mismatch detected for an
/// invoice.
pub fn record_reconciliation_mismatch(
    env: &Env,
    actor: &Address,
    invoice_id: u64,
    data_hash: Option<BytesN<32>>,
) -> u64 {
    append_reconciliation_event(
        env,
        symbol_short!("mismatch"),
        actor,
        invoice_id,
        data_hash,
        String::from_str(env, "reconciliation mismatch"),
    )
}

/// Convenience helper: record an auto-correction applied during
/// reconciliation.
pub fn record_reconciliation_correction(
    env: &Env,
    actor: &Address,
    invoice_id: u64,
    data_hash: Option<BytesN<32>>,
) -> u64 {
    append_reconciliation_event(
        env,
        symbol_short!("corrected"),
        actor,
        invoice_id,
        data_hash,
        String::from_str(env, "reconciliation auto-correction"),
    )
}

// ---------------------------------------------------------------------------
// Read API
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

fn emit_access_decision(
    env: &Env,
    seq: u64,
    actor: &Address,
    target: &Address,
    role: &Symbol,
    permission: &Symbol,
    decision: AccessDecision,
) {
    env.events().publish(
        (symbol_short!("al"), symbol_short!("ac_dec")),
        (
            seq,
            actor.clone(),
            target.clone(),
            role.clone(),
            permission.clone(),
            decision as u32,
        ),
    );
}
