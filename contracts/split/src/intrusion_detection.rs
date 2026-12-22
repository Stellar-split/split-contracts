//! On-chain Intrusion Detection System (IDS) for [`SplitContract`].
//!
//! Provides real-time security monitoring and automated containment covering:
//!
//! - **Anomaly detection** — rolling-window behavioral profiling per actor
//!   ([`ActorBehaviorProfile`]) with deterministic detection of velocity spikes,
//!   failed-authorization bursts, statistical and absolute payment-amount
//!   outliers (without baseline poisoning), repeated cancellations, privileged
//!   escalation probes, integrity/reentrancy violations, quarantined-actor
//!   access attempts, and multi-signal coordinated attacks.
//! - **Alert system** — immediate in-transaction [`IdsAlert`] creation with
//!   configurable per-`(actor, anomaly)` cooldowns (bypassed for `Critical`
//!   threats so critical alerts are never delayed), real-time Soroban event
//!   emission, optional external receiver delivery via `try_invoke_contract`,
//!   bounded history retention, and full `Active` -> `Acknowledged` ->
//!   `Resolved` / `FalsePositive` lifecycle management.
//! - **Response actions** — fast, single-transaction automated containment via
//!   configurable severity policies ([`IdsResponsePolicy`]) plus admin manual
//!   overrides: `LogOnly`, `ThrottleActor`, `QuarantineActor`, `FreezeInvoice`
//!   (sets `admin_frozen` on the live invoice), and `PauseContract` (engages
//!   [`SplitContract`]'s global pause flag), with tracked execution latency and
//!   clean recovery helpers.
//! - **Logging** — structured, sequenced, bounded security event log
//!   ([`IdsLogEntry`]) capturing detections, alerts, responses, quarantine
//!   transitions, and configuration updates, with actor and category query
//!   filters and contract-wide [`IdsStats`] telemetry.
//!
//! ## Storage layout
//!
//! | Key (`IdsKey`)              | Tier       | Value                  | Purpose                              |
//! |-----------------------------|------------|------------------------|--------------------------------------|
//! | `Config`                    | instance   | `IdsConfig`            | Detection thresholds & auto-response |
//! | `ResponsePolicy`            | instance   | `IdsResponsePolicy`    | Per-severity response action mapping |
//! | `Sensors`                   | instance   | `Vec<Address>`         | Authorized IDS reporter addresses    |
//! | `AlertReceiver`             | instance   | `Address`              | Optional external alert receiver     |
//! | `NextAlertId`               | instance   | `u64`                  | Monotonic alert ID counter           |
//! | `NextResponseId`            | instance   | `u64`                  | Monotonic response record ID counter |
//! | `NextLogId`                 | instance   | `u64`                  | Monotonic IDS log ID counter         |
//! | `Stats`                     | instance   | `IdsStats`             | Aggregate IDS counters               |
//! | `QuarantinedList`           | persistent | `Vec<Address>`         | Tracked quarantined actor addresses  |
//! | `ActorProfile(Address)`     | persistent | `ActorBehaviorProfile` | Rolling baseline & window counters   |
//! | `Alert(u64)`                | persistent | `IdsAlert`             | Persisted alert (newest 100 kept)    |
//! | `AlertCooldown(Address,u32)`| persistent | `u64`                  | Last alert timestamp per kind        |
//! | `Quarantine(Address)`       | persistent | `QuarantineRecord`     | Active/historical actor quarantine   |
//! | `Throttle(Address)`         | persistent | `u64`                  | Actor throttle expiry timestamp      |
//! | `Response(u64)`             | persistent | `ResponseRecord`       | Executed response (newest 100 kept)  |
//! | `LogEntry(u64)`             | persistent | `IdsLogEntry`          | Security log entry (newest 200 kept) |
//! | `IdsFrozenInvoice(u64)`     | persistent | `bool`                 | Marker for IDS-owned invoice freezes |

use crate::types::{Invoice, InvoiceStatus};
use crate::SplitContract;
#[allow(unused_imports)]
use crate::{SplitContractArgs, SplitContractClient};
use soroban_sdk::{
    contracterror, contractimpl, contracttype, symbol_short, Address, Env, IntoVal, String, Symbol,
    Val, Vec,
};

// ---------------------------------------------------------------------------
// Limits & constants
// ---------------------------------------------------------------------------

/// Maximum number of authorized IDS sensor addresses.
pub const MAX_IDS_SENSORS: u32 = 20;

/// Maximum number of quarantined actors tracked simultaneously.
pub const MAX_QUARANTINED_ACTORS: u32 = 128;

/// Maximum number of historical alerts retained in persistent storage.
pub const MAX_IDS_ALERTS: u64 = 100;

/// Maximum number of historical response records retained in persistent storage.
pub const MAX_IDS_RESPONSES: u64 = 100;

/// Maximum number of structured IDS log entries retained in persistent storage.
pub const MAX_IDS_LOGS: u64 = 200;

/// Function invoked on an optional external alert receiver contract.
pub const IDS_RECEIVER_FN: &str = "on_ids_alert";

macro_rules! emit_ids_event {
    ($env:expr, $topics:expr, $data:expr) => {{
        #[allow(deprecated)]
        $env.events().publish($topics, $data);
    }};
}

/// Bitmask flags identifying individual anomaly signals that fired during
/// activity evaluation.
pub mod anomaly_flag {
    /// Request count in the active rolling window exceeded `max_requests_per_window`.
    pub const VELOCITY_SPIKE: u32 = 1 << 0;
    /// Failed authorizations in the window exceeded `max_failed_auths_per_window`.
    pub const FAILED_AUTH_BURST: u32 = 1 << 1;
    /// Payment amount exceeded absolute cap or statistical baseline multiple.
    pub const AMOUNT_OUTLIER: u32 = 1 << 2;
    /// Cancellations in the window exceeded `max_cancellations_per_window`.
    pub const REPEATED_CANCELLATION: u32 = 1 << 3;
    /// Actor attempted an unauthorized privileged or admin probe.
    pub const PRIVILEGED_ESCALATION: u32 = 1 << 4;
    /// Critical integrity or reentrancy invariant violation was reported.
    pub const INTEGRITY_VIOLATION: u32 = 1 << 5;
    /// An already-quarantined actor attempted activity.
    pub const QUARANTINED_ACCESS: u32 = 1 << 6;
    /// An actor currently under throttle attempted activity before expiry.
    pub const THROTTLED_VIOLATION: u32 = 1 << 7;
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Typed error codes for the Intrusion Detection System (codes `13501..`).
///
/// Discriminants live in a dedicated range above core `ContractError` so they
/// never collide with existing contract error codes.
#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum IntrusionError {
    /// Contract has not been initialized with an admin yet.
    NotInitialized = 13501,
    /// Caller is not authorized (must be admin, registered sensor, or auditor).
    NotAuthorized = 13502,
    /// Supplied IDS configuration or response policy failed validation.
    InvalidConfig = 13503,
    /// Maximum number of authorized IDS sensors has been reached.
    SensorLimitReached = 13504,
    /// Referenced sensor is not registered.
    SensorNotFound = 13505,
    /// Referenced alert does not exist or has been evicted from history.
    AlertNotFound = 13506,
    /// Referenced alert is already finalized (`Resolved` or `FalsePositive`).
    AlertAlreadyClosed = 13507,
    /// Requested response action cannot be applied to the target state.
    InvalidResponseAction = 13508,
    /// Referenced invoice does not exist in storage.
    InvoiceNotFound = 13509,
    /// Active quarantine capacity has been reached.
    QuarantineListFull = 13510,
    /// Referenced actor is not currently quarantined.
    ActorNotQuarantined = 13511,
    /// Referenced IDS log entry does not exist or has been evicted.
    LogNotFound = 13512,
    /// Supplied activity signal contains invalid input (e.g. negative amount).
    InvalidSignal = 13513,
}

// ---------------------------------------------------------------------------
// Storage keys
// ---------------------------------------------------------------------------

/// Module-scoped storage keys for IDS state.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum IdsKey {
    Config,
    ResponsePolicy,
    Sensors,
    AlertReceiver,
    NextAlertId,
    NextResponseId,
    NextLogId,
    Stats,
    QuarantinedList,
    ActorProfile(Address),
    Alert(u64),
    AlertCooldown(Address, u32),
    Quarantine(Address),
    Throttle(Address),
    Response(u64),
    LogEntry(u64),
    IdsFrozenInvoice(u64),
}

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

/// Severity level assigned to a detected anomaly, alert, or log entry.
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum IdsSeverity {
    Low = 1,
    Medium = 2,
    High = 3,
    Critical = 4,
}

/// Primary classification of an anomaly detected by the IDS.
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum AnomalyKind {
    /// Normal activity — no anomaly detected.
    None = 0,
    /// Burst of requests exceeding the rolling-window limit.
    VelocitySpike = 1,
    /// Repeated failed authorization checks within the window.
    FailedAuthBurst = 2,
    /// Payment amount exceeded absolute cap or baseline deviation multiple.
    AmountOutlier = 3,
    /// Repeated cancellations indicating potential round-trip abuse.
    RepeatedCancellation = 4,
    /// Unauthorized privileged or administrative probe.
    PrivilegedEscalation = 5,
    /// Critical integrity or reentrancy invariant violation.
    IntegrityViolation = 6,
    /// Activity attempted by an actor already under active quarantine.
    QuarantinedActorAccess = 7,
    /// Two or more independent anomaly signals fired simultaneously.
    MultiSignalAttack = 8,
}

/// Automated or manual containment action executed in response to a threat.
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum ResponseAction {
    /// No response action required.
    None = 0,
    /// Record the alert and security log without mutating actor/contract state.
    LogOnly = 1,
    /// Temporarily throttle the actor for `throttle_duration_secs`.
    ThrottleActor = 2,
    /// Quarantine the actor for `quarantine_duration_secs` (or until release).
    QuarantineActor = 3,
    /// Freeze the referenced invoice (`admin_frozen = true`).
    FreezeInvoice = 4,
    /// Immediately pause the contract globally (`paused = true`).
    PauseContract = 5,
}

/// Lifecycle state of an [`IdsAlert`].
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum IdsAlertStatus {
    /// Alert raised and awaiting triage.
    Active = 0,
    /// Alert acknowledged by an admin.
    Acknowledged = 1,
    /// Confirmed incident mitigated and closed.
    Resolved = 2,
    /// Closed as a false positive.
    FalsePositive = 3,
}

/// Category attached to each entry in the structured IDS security log.
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum IdsLogCategory {
    ActivityEvaluated = 0,
    AnomalyDetected = 1,
    AlertRaised = 2,
    AlertUpdated = 3,
    ResponseExecuted = 4,
    QuarantineChanged = 5,
    ConfigChanged = 6,
}

/// Tunable detection thresholds and automation flags for the IDS.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IdsConfig {
    /// Master enable switch for intrusion detection.
    pub enabled: bool,
    /// Rolling activity window duration in seconds.
    pub window_secs: u64,
    /// Maximum normal requests allowed per actor within `window_secs`.
    pub max_requests_per_window: u32,
    /// Maximum failed authorizations allowed per actor within `window_secs`.
    pub max_failed_auths_per_window: u32,
    /// Absolute single-operation amount threshold (`0` disables absolute cap).
    pub max_single_amount: i128,
    /// Statistical outlier multiplier over the actor's baseline average (`>= 2`).
    pub amount_deviation_multiple: u32,
    /// Minimum normal amount observations required before statistical deviation fires.
    pub min_baseline_samples: u32,
    /// Maximum cancellations allowed per actor within `window_secs`.
    pub max_cancellations_per_window: u32,
    /// Cooldown in seconds between repeated non-critical alerts for the same
    /// `(actor, anomaly)` pair (`0` alerts immediately every time).
    pub alert_cooldown_secs: u64,
    /// Execute configured response actions automatically in the same transaction.
    pub auto_respond: bool,
    /// Allow `Critical` automated responses to pause the contract globally.
    pub auto_pause_on_critical: bool,
    /// Default actor quarantine duration in seconds (`0` = indefinite).
    pub quarantine_duration_secs: u64,
    /// Default actor throttle duration in seconds.
    pub throttle_duration_secs: u64,
}

impl Default for IdsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            window_secs: 300,
            max_requests_per_window: 10,
            max_failed_auths_per_window: 3,
            max_single_amount: 1_000_000,
            amount_deviation_multiple: 5,
            min_baseline_samples: 3,
            max_cancellations_per_window: 3,
            alert_cooldown_secs: 0,
            auto_respond: true,
            auto_pause_on_critical: true,
            quarantine_duration_secs: 3_600,
            throttle_duration_secs: 60,
        }
    }
}

/// Maps each [`IdsSeverity`] level to an automated [`ResponseAction`].
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IdsResponsePolicy {
    pub low_action: ResponseAction,
    pub medium_action: ResponseAction,
    pub high_action: ResponseAction,
    pub critical_action: ResponseAction,
}

impl Default for IdsResponsePolicy {
    fn default() -> Self {
        Self {
            low_action: ResponseAction::LogOnly,
            medium_action: ResponseAction::ThrottleActor,
            high_action: ResponseAction::QuarantineActor,
            critical_action: ResponseAction::PauseContract,
        }
    }
}

/// Activity telemetry signal submitted for intrusion evaluation.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ActivitySignal {
    /// Short operation tag (e.g. `pay`, `create`, `cancel`, `auth`, `admin`).
    pub action: Symbol,
    /// Monetary amount associated with the action (`0` for non-payment actions).
    pub amount: i128,
    /// Optional target invoice ID associated with the activity.
    pub invoice_id: Option<u64>,
    /// `true` when an authorization or signature check failed.
    pub auth_failed: bool,
    /// `true` when the activity represents an invoice or payment cancellation.
    pub is_cancellation: bool,
    /// `true` when an unauthorized privileged/admin escalation was probed.
    pub is_privileged_probe: bool,
    /// `true` when a reentrancy or core invariant violation was observed.
    pub is_integrity_violation: bool,
}

/// Rolling behavioral profile maintained per actor.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ActorBehaviorProfile {
    pub actor: Address,
    pub window_start: u64,
    pub requests_in_window: u32,
    pub failed_auths_in_window: u32,
    pub cancellations_in_window: u32,
    pub total_events: u64,
    /// Number of non-anomalous amount observations incorporated into the baseline.
    pub amount_samples: u64,
    /// Running mean of normal payment amounts (protected against outlier poisoning).
    pub average_amount: i128,
    /// Most recent computed risk score (`0..=100`).
    pub last_risk_score: u32,
    pub anomaly_count: u32,
    pub last_seen_at: u64,
}

/// Pure or persisted outcome of evaluating one [`ActivitySignal`].
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DetectionOutcome {
    pub detected: bool,
    pub anomaly: AnomalyKind,
    /// Bitmask of [`anomaly_flag`] values that triggered.
    pub matched_flags: u32,
    pub severity: IdsSeverity,
    /// Weighted risk score capped at `100`.
    pub risk_score: u32,
    /// Persisted alert ID if an alert was raised (`None` if no anomaly, preview, or cooled down).
    pub alert_id: Option<u64>,
    /// Response action executed (or recommended for previews).
    pub response_action: ResponseAction,
    /// Persisted response record ID if an automated response ran.
    pub response_id: Option<u64>,
    pub evaluated_at: u64,
    pub evaluated_ledger: u32,
}

/// Raised intrusion alert record.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IdsAlert {
    pub alert_id: u64,
    pub actor: Address,
    pub invoice_id: Option<u64>,
    pub action: Symbol,
    pub anomaly: AnomalyKind,
    pub matched_flags: u32,
    pub severity: IdsSeverity,
    pub risk_score: u32,
    pub status: IdsAlertStatus,
    pub created_at: u64,
    pub created_ledger: u32,
    pub response_action: ResponseAction,
    pub response_executed_at: Option<u64>,
    /// `Some(true)` delivered to receiver, `Some(false)` receiver call failed, `None` no receiver.
    pub delivered: Option<bool>,
    pub acknowledged_by: Option<Address>,
    pub acknowledged_at: Option<u64>,
    pub resolution_note: String,
}

/// Actor quarantine record.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QuarantineRecord {
    pub actor: Address,
    pub active: bool,
    pub reason: String,
    pub alert_id: Option<u64>,
    pub quarantined_at: u64,
    /// Expiry timestamp (`0` means indefinite until explicit admin release).
    pub expires_at: u64,
    pub released_at: Option<u64>,
    pub released_by: Option<Address>,
}

/// Record of an automated or manual containment response execution.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResponseRecord {
    pub response_id: u64,
    pub alert_id: u64,
    pub actor: Address,
    pub invoice_id: Option<u64>,
    pub action: ResponseAction,
    pub auto_triggered: bool,
    pub executed_by: Address,
    pub detected_at: u64,
    pub executed_at: u64,
    /// Seconds elapsed between detection and execution (`0` for immediate auto-response).
    pub latency_secs: u64,
    pub succeeded: bool,
    pub note: String,
}

/// Structured entry in the bounded IDS security log.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IdsLogEntry {
    pub log_id: u64,
    pub category: IdsLogCategory,
    pub severity: IdsSeverity,
    pub actor: Address,
    pub invoice_id: Option<u64>,
    pub alert_id: Option<u64>,
    pub action_tag: Symbol,
    pub risk_score: u32,
    pub detail: String,
    pub timestamp: u64,
    pub ledger: u32,
}

/// Contract-wide IDS telemetry counters.
#[contracttype]
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct IdsStats {
    pub total_evaluations: u64,
    pub total_anomalies: u64,
    pub total_alerts: u64,
    pub active_alerts: u64,
    pub critical_alerts: u64,
    pub high_alerts: u64,
    pub medium_alerts: u64,
    pub low_alerts: u64,
    pub false_positives: u64,
    pub total_responses: u64,
    pub auto_responses: u64,
    pub failed_deliveries: u64,
    pub quarantined_actors: u32,
    pub total_logs: u64,
    pub last_alert_at: u64,
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

fn require_ids_admin(env: &Env) -> Result<Address, IntrusionError> {
    let admin: Address = env
        .storage()
        .instance()
        .get(&crate::admin_key())
        .ok_or(IntrusionError::NotInitialized)?;
    crate::migrations::require_schema_current(env);
    admin.require_auth();
    Ok(admin)
}

fn require_ids_reporter(env: &Env, reporter: &Address) -> Result<(), IntrusionError> {
    let admin: Address = env
        .storage()
        .instance()
        .get(&crate::admin_key())
        .ok_or(IntrusionError::NotInitialized)?;
    crate::migrations::require_schema_current(env);
    reporter.require_auth();

    if *reporter == admin
        || is_sensor(env, reporter)
        || crate::security_audit::is_auditor(env, reporter)
    {
        return Ok(());
    }
    Err(IntrusionError::NotAuthorized)
}

fn load_config(env: &Env) -> IdsConfig {
    env.storage()
        .instance()
        .get(&IdsKey::Config)
        .unwrap_or_default()
}

fn save_config(env: &Env, config: &IdsConfig) {
    env.storage().instance().set(&IdsKey::Config, config);
}

fn load_policy(env: &Env) -> IdsResponsePolicy {
    env.storage()
        .instance()
        .get(&IdsKey::ResponsePolicy)
        .unwrap_or_default()
}

fn save_policy(env: &Env, policy: &IdsResponsePolicy) {
    env.storage()
        .instance()
        .set(&IdsKey::ResponsePolicy, policy);
}

fn load_sensors(env: &Env) -> Vec<Address> {
    env.storage()
        .instance()
        .get(&IdsKey::Sensors)
        .unwrap_or_else(|| Vec::new(env))
}

fn save_sensors(env: &Env, sensors: &Vec<Address>) {
    env.storage().instance().set(&IdsKey::Sensors, sensors);
}

fn is_sensor(env: &Env, addr: &Address) -> bool {
    load_sensors(env).iter().any(|s| &s == addr)
}

fn load_stats(env: &Env) -> IdsStats {
    env.storage()
        .instance()
        .get(&IdsKey::Stats)
        .unwrap_or_default()
}

fn save_stats(env: &Env, stats: &IdsStats) {
    env.storage().instance().set(&IdsKey::Stats, stats);
}

fn load_quarantined_list(env: &Env) -> Vec<Address> {
    env.storage()
        .persistent()
        .get(&IdsKey::QuarantinedList)
        .unwrap_or_else(|| Vec::new(env))
}

fn save_quarantined_list(env: &Env, list: &Vec<Address>) {
    env.storage()
        .persistent()
        .set(&IdsKey::QuarantinedList, list);
}

fn load_profile(env: &Env, actor: &Address) -> ActorBehaviorProfile {
    env.storage()
        .persistent()
        .get(&IdsKey::ActorProfile(actor.clone()))
        .unwrap_or(ActorBehaviorProfile {
            actor: actor.clone(),
            window_start: 0,
            requests_in_window: 0,
            failed_auths_in_window: 0,
            cancellations_in_window: 0,
            total_events: 0,
            amount_samples: 0,
            average_amount: 0,
            last_risk_score: 0,
            anomaly_count: 0,
            last_seen_at: 0,
        })
}

fn save_profile(env: &Env, profile: &ActorBehaviorProfile) {
    env.storage()
        .persistent()
        .set(&IdsKey::ActorProfile(profile.actor.clone()), profile);
}

fn validate_config(config: &IdsConfig) -> Result<(), IntrusionError> {
    if config.window_secs == 0
        || config.max_requests_per_window == 0
        || config.max_failed_auths_per_window == 0
        || config.max_single_amount < 0
        || config.amount_deviation_multiple < 2
        || config.min_baseline_samples == 0
        || config.max_cancellations_per_window == 0
        || config.throttle_duration_secs == 0
    {
        return Err(IntrusionError::InvalidConfig);
    }
    Ok(())
}

fn validate_policy(policy: &IdsResponsePolicy) -> Result<(), IntrusionError> {
    if policy.low_action == ResponseAction::None
        || policy.medium_action == ResponseAction::None
        || policy.high_action == ResponseAction::None
        || policy.critical_action == ResponseAction::None
    {
        return Err(IntrusionError::InvalidConfig);
    }
    Ok(())
}

fn validate_signal(signal: &ActivitySignal) -> Result<(), IntrusionError> {
    if signal.amount < 0 {
        return Err(IntrusionError::InvalidSignal);
    }
    Ok(())
}

fn is_quarantine_live(record: &QuarantineRecord, now: u64) -> bool {
    record.active && (record.expires_at == 0 || now < record.expires_at)
}

fn check_actor_quarantined(env: &Env, actor: &Address, now: u64) -> bool {
    match env
        .storage()
        .persistent()
        .get::<IdsKey, QuarantineRecord>(&IdsKey::Quarantine(actor.clone()))
    {
        Some(rec) => is_quarantine_live(&rec, now),
        None => false,
    }
}

fn check_actor_throttled(env: &Env, actor: &Address, now: u64) -> bool {
    match env
        .storage()
        .persistent()
        .get::<IdsKey, u64>(&IdsKey::Throttle(actor.clone()))
    {
        Some(until) => now < until,
        None => false,
    }
}

fn count_active_quarantines(env: &Env, now: u64) -> u32 {
    let list = load_quarantined_list(env);
    let mut active: u32 = 0;
    for addr in list.iter() {
        if check_actor_quarantined(env, &addr, now) {
            active = active.saturating_add(1);
        }
    }
    active
}

fn try_load_invoice(env: &Env, invoice_id: u64) -> Result<Invoice, IntrusionError> {
    let key = crate::invoice_key(invoice_id);
    if !env.storage().persistent().has(&key) && !env.storage().instance().has(&key) {
        return Err(IntrusionError::InvoiceNotFound);
    }
    Ok(crate::load_invoice(env, invoice_id))
}

fn is_terminal_invoice(status: &InvoiceStatus) -> bool {
    matches!(
        status,
        InvoiceStatus::Released
            | InvoiceStatus::Refunded
            | InvoiceStatus::Expired
            | InvoiceStatus::Cancelled
            | InvoiceStatus::Finalised
            | InvoiceStatus::Deleted
    )
}

/// Pure, deterministic anomaly detection over an actor's behavioral profile
/// and an incoming [`ActivitySignal`].
///
/// Returns `(updated_profile, anomaly_kind, matched_flags, severity, risk_score)`.
pub fn detect_anomalies(
    profile: &ActorBehaviorProfile,
    signal: &ActivitySignal,
    config: &IdsConfig,
    is_quarantined: bool,
    is_throttled: bool,
    now: u64,
) -> (ActorBehaviorProfile, AnomalyKind, u32, IdsSeverity, u32) {
    let mut next = profile.clone();

    // Advance rolling window if expired or uninitialized.
    if next.window_start == 0 || now >= next.window_start.saturating_add(config.window_secs) {
        next.window_start = now;
        next.requests_in_window = 0;
        next.failed_auths_in_window = 0;
        next.cancellations_in_window = 0;
    }

    next.requests_in_window = next.requests_in_window.saturating_add(1);
    next.total_events = next.total_events.saturating_add(1);
    if signal.auth_failed {
        next.failed_auths_in_window = next.failed_auths_in_window.saturating_add(1);
    }
    if signal.is_cancellation {
        next.cancellations_in_window = next.cancellations_in_window.saturating_add(1);
    }
    next.last_seen_at = now;

    let mut flags: u32 = 0;
    let mut risk_score: u32 = 0;
    let mut signal_count: u32 = 0;

    if is_quarantined {
        flags |= anomaly_flag::QUARANTINED_ACCESS;
        risk_score = risk_score.saturating_add(40);
        signal_count = signal_count.saturating_add(1);
    } else if is_throttled {
        flags |= anomaly_flag::THROTTLED_VIOLATION;
        risk_score = risk_score.saturating_add(15);
        signal_count = signal_count.saturating_add(1);
    }

    if next.requests_in_window > config.max_requests_per_window {
        flags |= anomaly_flag::VELOCITY_SPIKE;
        risk_score = risk_score.saturating_add(25);
        signal_count = signal_count.saturating_add(1);
    }

    if signal.auth_failed && next.failed_auths_in_window > config.max_failed_auths_per_window {
        flags |= anomaly_flag::FAILED_AUTH_BURST;
        risk_score = risk_score.saturating_add(35);
        signal_count = signal_count.saturating_add(1);
    }

    if signal.is_cancellation && next.cancellations_in_window > config.max_cancellations_per_window
    {
        flags |= anomaly_flag::REPEATED_CANCELLATION;
        risk_score = risk_score.saturating_add(25);
        signal_count = signal_count.saturating_add(1);
    }

    let mut amount_is_outlier = false;
    if signal.amount > 0 {
        let exceeds_cap = config.max_single_amount > 0 && signal.amount > config.max_single_amount;
        let exceeds_baseline = next.amount_samples >= u64::from(config.min_baseline_samples)
            && next.average_amount > 0
            && signal.amount
                > next
                    .average_amount
                    .saturating_mul(i128::from(config.amount_deviation_multiple));
        if exceeds_cap || exceeds_baseline {
            amount_is_outlier = true;
            flags |= anomaly_flag::AMOUNT_OUTLIER;
            risk_score = risk_score.saturating_add(30);
            signal_count = signal_count.saturating_add(1);
        }
    }

    if signal.is_privileged_probe {
        flags |= anomaly_flag::PRIVILEGED_ESCALATION;
        risk_score = risk_score.saturating_add(45);
        signal_count = signal_count.saturating_add(1);
    }

    if signal.is_integrity_violation {
        flags |= anomaly_flag::INTEGRITY_VIOLATION;
        risk_score = risk_score.saturating_add(80);
        signal_count = signal_count.saturating_add(1);
    }

    // Update running baseline mean only on non-anomalous positive amounts so an
    // attacker cannot poison their own behavioral baseline.
    if signal.amount > 0 && !amount_is_outlier {
        let prev_n = i128::from(next.amount_samples);
        let new_n = prev_n.saturating_add(1);
        let weighted = next
            .average_amount
            .saturating_mul(prev_n)
            .saturating_add(signal.amount);
        next.average_amount = weighted / new_n;
        next.amount_samples = next.amount_samples.saturating_add(1);
    }

    risk_score = risk_score.min(100);
    next.last_risk_score = risk_score;

    if flags == 0 {
        return (next, AnomalyKind::None, 0, IdsSeverity::Low, 0);
    }

    next.anomaly_count = next.anomaly_count.saturating_add(1);

    let (anomaly, severity) = if signal_count >= 2 {
        let sev = if (flags & anomaly_flag::INTEGRITY_VIOLATION) != 0 || risk_score >= 70 {
            IdsSeverity::Critical
        } else {
            IdsSeverity::High
        };
        (AnomalyKind::MultiSignalAttack, sev)
    } else if (flags & anomaly_flag::INTEGRITY_VIOLATION) != 0 {
        (AnomalyKind::IntegrityViolation, IdsSeverity::Critical)
    } else if (flags & anomaly_flag::PRIVILEGED_ESCALATION) != 0 {
        (AnomalyKind::PrivilegedEscalation, IdsSeverity::High)
    } else if (flags & anomaly_flag::QUARANTINED_ACCESS) != 0 {
        (AnomalyKind::QuarantinedActorAccess, IdsSeverity::High)
    } else if (flags & anomaly_flag::FAILED_AUTH_BURST) != 0 {
        (AnomalyKind::FailedAuthBurst, IdsSeverity::High)
    } else if (flags & anomaly_flag::AMOUNT_OUTLIER) != 0 {
        (AnomalyKind::AmountOutlier, IdsSeverity::High)
    } else if (flags & anomaly_flag::REPEATED_CANCELLATION) != 0 {
        (AnomalyKind::RepeatedCancellation, IdsSeverity::Medium)
    } else if (flags & anomaly_flag::VELOCITY_SPIKE) != 0 {
        (AnomalyKind::VelocitySpike, IdsSeverity::Medium)
    } else {
        (AnomalyKind::VelocitySpike, IdsSeverity::Low)
    };

    (next, anomaly, flags, severity, risk_score)
}

fn select_policy_action(
    severity: IdsSeverity,
    policy: &IdsResponsePolicy,
    config: &IdsConfig,
    has_invoice: bool,
) -> ResponseAction {
    let raw = match severity {
        IdsSeverity::Low => policy.low_action,
        IdsSeverity::Medium => policy.medium_action,
        IdsSeverity::High => policy.high_action,
        IdsSeverity::Critical => policy.critical_action,
    };
    match raw {
        ResponseAction::PauseContract if !config.auto_pause_on_critical => {
            ResponseAction::QuarantineActor
        }
        ResponseAction::FreezeInvoice if !has_invoice => ResponseAction::QuarantineActor,
        other => other,
    }
}

fn append_log(
    env: &Env,
    category: IdsLogCategory,
    severity: IdsSeverity,
    actor: &Address,
    invoice_id: Option<u64>,
    alert_id: Option<u64>,
    action_tag: Symbol,
    risk_score: u32,
    detail: String,
    stats: &mut IdsStats,
) -> u64 {
    let log_id: u64 = env
        .storage()
        .instance()
        .get(&IdsKey::NextLogId)
        .unwrap_or(1u64);
    env.storage()
        .instance()
        .set(&IdsKey::NextLogId, &log_id.saturating_add(1));

    let entry = IdsLogEntry {
        log_id,
        category,
        severity,
        actor: actor.clone(),
        invoice_id,
        alert_id,
        action_tag: action_tag.clone(),
        risk_score,
        detail,
        timestamp: env.ledger().timestamp(),
        ledger: env.ledger().sequence(),
    };

    env.storage()
        .persistent()
        .set(&IdsKey::LogEntry(log_id), &entry);

    if log_id > MAX_IDS_LOGS {
        let evict_id = log_id - MAX_IDS_LOGS;
        env.storage()
            .persistent()
            .remove(&IdsKey::LogEntry(evict_id));
    }

    stats.total_logs = stats.total_logs.saturating_add(1);

    emit_ids_event!(
        env,
        (symbol_short!("split"), symbol_short!("ids_log"), log_id),
        (category as u32, severity as u32, actor.clone(), action_tag)
    );

    log_id
}

fn apply_quarantine(
    env: &Env,
    actor: &Address,
    alert_id: Option<u64>,
    reason: String,
    duration_secs: u64,
    now: u64,
    stats: &mut IdsStats,
) -> Result<(), IntrusionError> {
    let mut list = load_quarantined_list(env);
    let already_listed = list.iter().any(|a| &a == actor);
    if !already_listed {
        // Reap any expired entries first to preserve list capacity.
        let mut live_list = Vec::new(env);
        for addr in list.iter() {
            if check_actor_quarantined(env, &addr, now) {
                live_list.push_back(addr);
            }
        }
        if live_list.len() >= MAX_QUARANTINED_ACTORS {
            return Err(IntrusionError::QuarantineListFull);
        }
        live_list.push_back(actor.clone());
        list = live_list;
        save_quarantined_list(env, &list);
    }

    let expires_at = if duration_secs == 0 {
        0
    } else {
        now.saturating_add(duration_secs)
    };
    let record = QuarantineRecord {
        actor: actor.clone(),
        active: true,
        reason: reason.clone(),
        alert_id,
        quarantined_at: now,
        expires_at,
        released_at: None,
        released_by: None,
    };
    env.storage()
        .persistent()
        .set(&IdsKey::Quarantine(actor.clone()), &record);

    stats.quarantined_actors = count_active_quarantines(env, now);

    append_log(
        env,
        IdsLogCategory::QuarantineChanged,
        IdsSeverity::High,
        actor,
        None,
        alert_id,
        symbol_short!("quar_add"),
        0,
        reason,
        stats,
    );

    emit_ids_event!(
        env,
        (symbol_short!("split"), symbol_short!("ids_quar")),
        (actor.clone(), true, expires_at)
    );
    Ok(())
}

fn execute_containment_action(
    env: &Env,
    action: ResponseAction,
    actor: &Address,
    invoice_id: Option<u64>,
    alert_id: u64,
    executed_by: &Address,
    config: &IdsConfig,
    note: &String,
    now: u64,
    stats: &mut IdsStats,
) -> Result<bool, IntrusionError> {
    match action {
        ResponseAction::None | ResponseAction::LogOnly => Ok(true),
        ResponseAction::ThrottleActor => {
            let until = now.saturating_add(config.throttle_duration_secs);
            env.storage()
                .persistent()
                .set(&IdsKey::Throttle(actor.clone()), &until);
            Ok(true)
        }
        ResponseAction::QuarantineActor => {
            apply_quarantine(
                env,
                actor,
                Some(alert_id),
                note.clone(),
                config.quarantine_duration_secs,
                now,
                stats,
            )?;
            Ok(true)
        }
        ResponseAction::FreezeInvoice => {
            let id = invoice_id.ok_or(IntrusionError::InvalidResponseAction)?;
            let mut invoice = try_load_invoice(env, id)?;
            if is_terminal_invoice(&invoice.status) {
                return Err(IntrusionError::InvalidResponseAction);
            }
            if !invoice.admin_frozen {
                invoice.admin_frozen = true;
                invoice.pause_reason = Some(note.clone());
                crate::save_invoice(env, id, &invoice);
                env.storage()
                    .persistent()
                    .set(&IdsKey::IdsFrozenInvoice(id), &true);
                crate::append_audit_entry(env, id, symbol_short!("ids_frz"), executed_by);
                crate::events::invoice_admin_frozen(env, id, executed_by, note);
            }
            Ok(true)
        }
        ResponseAction::PauseContract => {
            env.storage().instance().set(&crate::paused_key(), &true);
            crate::events::contract_paused(env, executed_by);
            Ok(true)
        }
    }
}

fn record_response(
    env: &Env,
    alert_id: u64,
    actor: &Address,
    invoice_id: Option<u64>,
    action: ResponseAction,
    auto_triggered: bool,
    executed_by: &Address,
    detected_at: u64,
    executed_at: u64,
    succeeded: bool,
    note: String,
    stats: &mut IdsStats,
) -> ResponseRecord {
    let response_id: u64 = env
        .storage()
        .instance()
        .get(&IdsKey::NextResponseId)
        .unwrap_or(1u64);
    env.storage()
        .instance()
        .set(&IdsKey::NextResponseId, &response_id.saturating_add(1));

    let latency_secs = executed_at.saturating_sub(detected_at);
    let record = ResponseRecord {
        response_id,
        alert_id,
        actor: actor.clone(),
        invoice_id,
        action,
        auto_triggered,
        executed_by: executed_by.clone(),
        detected_at,
        executed_at,
        latency_secs,
        succeeded,
        note: note.clone(),
    };

    env.storage()
        .persistent()
        .set(&IdsKey::Response(response_id), &record);

    if response_id > MAX_IDS_RESPONSES {
        let evict_id = response_id - MAX_IDS_RESPONSES;
        env.storage()
            .persistent()
            .remove(&IdsKey::Response(evict_id));
    }

    stats.total_responses = stats.total_responses.saturating_add(1);
    if auto_triggered {
        stats.auto_responses = stats.auto_responses.saturating_add(1);
    }

    append_log(
        env,
        IdsLogCategory::ResponseExecuted,
        if action == ResponseAction::PauseContract {
            IdsSeverity::Critical
        } else {
            IdsSeverity::High
        },
        actor,
        invoice_id,
        Some(alert_id),
        symbol_short!("ids_resp"),
        0,
        note,
        stats,
    );

    emit_ids_event!(
        env,
        (
            symbol_short!("split"),
            symbol_short!("ids_resp"),
            response_id,
        ),
        (alert_id, action as u32, auto_triggered, latency_secs)
    );

    record
}

// ---------------------------------------------------------------------------
// Contract entry points
// ---------------------------------------------------------------------------

#[contractimpl]
impl SplitContract {
    // --- Configuration & sensor authorization ---

    /// Configure the intrusion detection thresholds and automation flags. Admin only.
    pub fn ids_set_config(env: Env, config: IdsConfig) -> Result<(), IntrusionError> {
        let admin = require_ids_admin(&env)?;
        validate_config(&config)?;
        save_config(&env, &config);

        let mut stats = load_stats(&env);
        append_log(
            &env,
            IdsLogCategory::ConfigChanged,
            IdsSeverity::Low,
            &admin,
            None,
            None,
            symbol_short!("ids_cfg"),
            0,
            String::from_str(&env, "ids_config_updated"),
            &mut stats,
        );
        save_stats(&env, &stats);

        emit_ids_event!(
            env,
            (symbol_short!("split"), symbol_short!("ids_cfg")),
            (config.enabled, config.auto_respond, config.window_secs)
        );
        Ok(())
    }

    /// Return the current intrusion detection configuration.
    pub fn ids_get_config(env: Env) -> IdsConfig {
        load_config(&env)
    }

    /// Configure the severity-to-response policy mapping. Admin only.
    pub fn ids_set_response_policy(
        env: Env,
        policy: IdsResponsePolicy,
    ) -> Result<(), IntrusionError> {
        let admin = require_ids_admin(&env)?;
        validate_policy(&policy)?;
        save_policy(&env, &policy);

        let mut stats = load_stats(&env);
        append_log(
            &env,
            IdsLogCategory::ConfigChanged,
            IdsSeverity::Low,
            &admin,
            None,
            None,
            symbol_short!("ids_pol"),
            0,
            String::from_str(&env, "ids_policy_updated"),
            &mut stats,
        );
        save_stats(&env, &stats);
        Ok(())
    }

    /// Return the current severity-to-response policy.
    pub fn ids_get_response_policy(env: Env) -> IdsResponsePolicy {
        load_policy(&env)
    }

    /// Register an authorized IDS sensor address (idempotent). Admin only.
    pub fn ids_add_sensor(env: Env, sensor: Address) -> Result<(), IntrusionError> {
        let admin = require_ids_admin(&env)?;
        let mut sensors = load_sensors(&env);
        if sensors.iter().any(|s| s == sensor) {
            return Ok(());
        }
        if sensors.len() >= MAX_IDS_SENSORS {
            return Err(IntrusionError::SensorLimitReached);
        }
        sensors.push_back(sensor.clone());
        save_sensors(&env, &sensors);

        let mut stats = load_stats(&env);
        append_log(
            &env,
            IdsLogCategory::ConfigChanged,
            IdsSeverity::Low,
            &admin,
            None,
            None,
            symbol_short!("ids_sns"),
            0,
            String::from_str(&env, "sensor_added"),
            &mut stats,
        );
        save_stats(&env, &stats);

        emit_ids_event!(
            env,
            (symbol_short!("split"), symbol_short!("ids_sns")),
            (sensor, true)
        );
        Ok(())
    }

    /// Remove a registered IDS sensor address. Admin only.
    pub fn ids_remove_sensor(env: Env, sensor: Address) -> Result<(), IntrusionError> {
        let admin = require_ids_admin(&env)?;
        let sensors = load_sensors(&env);
        let mut kept = Vec::new(&env);
        let mut removed = false;
        for s in sensors.iter() {
            if s == sensor {
                removed = true;
            } else {
                kept.push_back(s);
            }
        }
        if !removed {
            return Err(IntrusionError::SensorNotFound);
        }
        save_sensors(&env, &kept);

        let mut stats = load_stats(&env);
        append_log(
            &env,
            IdsLogCategory::ConfigChanged,
            IdsSeverity::Low,
            &admin,
            None,
            None,
            symbol_short!("ids_sns"),
            0,
            String::from_str(&env, "sensor_removed"),
            &mut stats,
        );
        save_stats(&env, &stats);

        emit_ids_event!(
            env,
            (symbol_short!("split"), symbol_short!("ids_sns")),
            (sensor, false)
        );
        Ok(())
    }

    /// Return all authorized IDS sensor addresses.
    pub fn ids_get_sensors(env: Env) -> Vec<Address> {
        load_sensors(&env)
    }

    /// Set (`Some`) or clear (`None`) the external alert receiver contract. Admin only.
    pub fn ids_set_alert_receiver(
        env: Env,
        receiver: Option<Address>,
    ) -> Result<(), IntrusionError> {
        require_ids_admin(&env)?;
        match &receiver {
            Some(addr) => env.storage().instance().set(&IdsKey::AlertReceiver, addr),
            None => env.storage().instance().remove(&IdsKey::AlertReceiver),
        }
        emit_ids_event!(
            env,
            (symbol_short!("split"), symbol_short!("ids_rcv")),
            receiver
        );
        Ok(())
    }

    /// Return the currently configured external alert receiver, if any.
    pub fn ids_get_alert_receiver(env: Env) -> Option<Address> {
        env.storage().instance().get(&IdsKey::AlertReceiver)
    }

    // --- Anomaly detection & real-time alerting ---

    /// Read-only dry-run anomaly evaluation without mutating profiles, alerts,
    /// response state, or logs.
    pub fn ids_preview_anomaly(
        env: Env,
        actor: Address,
        signal: ActivitySignal,
    ) -> Result<DetectionOutcome, IntrusionError> {
        validate_signal(&signal)?;
        let config = load_config(&env);
        let now = env.ledger().timestamp();
        let ledger = env.ledger().sequence();

        if !config.enabled {
            return Ok(DetectionOutcome {
                detected: false,
                anomaly: AnomalyKind::None,
                matched_flags: 0,
                severity: IdsSeverity::Low,
                risk_score: 0,
                alert_id: None,
                response_action: ResponseAction::None,
                response_id: None,
                evaluated_at: now,
                evaluated_ledger: ledger,
            });
        }

        let profile = load_profile(&env, &actor);
        let is_quarantined = check_actor_quarantined(&env, &actor, now);
        let is_throttled = check_actor_throttled(&env, &actor, now);
        let (_, anomaly, matched_flags, severity, risk_score) = detect_anomalies(
            &profile,
            &signal,
            &config,
            is_quarantined,
            is_throttled,
            now,
        );

        let detected = anomaly != AnomalyKind::None;
        let response_action = if detected {
            let policy = load_policy(&env);
            select_policy_action(severity, &policy, &config, signal.invoice_id.is_some())
        } else {
            ResponseAction::None
        };

        Ok(DetectionOutcome {
            detected,
            anomaly,
            matched_flags,
            severity,
            risk_score,
            alert_id: None,
            response_action,
            response_id: None,
            evaluated_at: now,
            evaluated_ledger: ledger,
        })
    }

    /// Evaluate an actor's [`ActivitySignal`] for intrusions, updating their
    /// rolling behavioral profile, raising a timely alert, executing any
    /// configured automated response action immediately, and recording
    /// structured IDS logs.
    ///
    /// Callable by the contract admin, a registered IDS sensor, or a registered
    /// security auditor.
    pub fn ids_evaluate_activity(
        env: Env,
        reporter: Address,
        actor: Address,
        signal: ActivitySignal,
    ) -> Result<DetectionOutcome, IntrusionError> {
        require_ids_reporter(&env, &reporter)?;
        validate_signal(&signal)?;

        let config = load_config(&env);
        let now = env.ledger().timestamp();
        let ledger = env.ledger().sequence();

        if !config.enabled {
            return Ok(DetectionOutcome {
                detected: false,
                anomaly: AnomalyKind::None,
                matched_flags: 0,
                severity: IdsSeverity::Low,
                risk_score: 0,
                alert_id: None,
                response_action: ResponseAction::None,
                response_id: None,
                evaluated_at: now,
                evaluated_ledger: ledger,
            });
        }

        let profile = load_profile(&env, &actor);
        let is_quarantined = check_actor_quarantined(&env, &actor, now);
        let is_throttled = check_actor_throttled(&env, &actor, now);
        let (updated_profile, anomaly, matched_flags, severity, risk_score) = detect_anomalies(
            &profile,
            &signal,
            &config,
            is_quarantined,
            is_throttled,
            now,
        );
        save_profile(&env, &updated_profile);

        let mut stats = load_stats(&env);
        stats.total_evaluations = stats.total_evaluations.saturating_add(1);

        if anomaly == AnomalyKind::None {
            save_stats(&env, &stats);
            return Ok(DetectionOutcome {
                detected: false,
                anomaly: AnomalyKind::None,
                matched_flags: 0,
                severity: IdsSeverity::Low,
                risk_score: 0,
                alert_id: None,
                response_action: ResponseAction::None,
                response_id: None,
                evaluated_at: now,
                evaluated_ledger: ledger,
            });
        }

        stats.total_anomalies = stats.total_anomalies.saturating_add(1);

        append_log(
            &env,
            IdsLogCategory::AnomalyDetected,
            severity,
            &actor,
            signal.invoice_id,
            None,
            signal.action.clone(),
            risk_score,
            String::from_str(&env, "anomaly_detected"),
            &mut stats,
        );

        // Cooldown check: Critical alerts always bypass cooldown so severe
        // intrusions are reported immediately.
        let cooldown_key = IdsKey::AlertCooldown(actor.clone(), anomaly as u32);
        let cooled_down = if severity == IdsSeverity::Critical || config.alert_cooldown_secs == 0 {
            true
        } else {
            match env.storage().persistent().get::<IdsKey, u64>(&cooldown_key) {
                Some(last_ts) => now >= last_ts.saturating_add(config.alert_cooldown_secs),
                None => true,
            }
        };

        if !cooled_down {
            save_stats(&env, &stats);
            return Ok(DetectionOutcome {
                detected: true,
                anomaly,
                matched_flags,
                severity,
                risk_score,
                alert_id: None,
                response_action: ResponseAction::None,
                response_id: None,
                evaluated_at: now,
                evaluated_ledger: ledger,
            });
        }

        env.storage().persistent().set(&cooldown_key, &now);

        let policy = load_policy(&env);
        let planned_action =
            select_policy_action(severity, &policy, &config, signal.invoice_id.is_some());

        let alert_id: u64 = env
            .storage()
            .instance()
            .get(&IdsKey::NextAlertId)
            .unwrap_or(1u64);
        env.storage()
            .instance()
            .set(&IdsKey::NextAlertId, &alert_id.saturating_add(1));

        let mut alert = IdsAlert {
            alert_id,
            actor: actor.clone(),
            invoice_id: signal.invoice_id,
            action: signal.action.clone(),
            anomaly,
            matched_flags,
            severity,
            risk_score,
            status: IdsAlertStatus::Active,
            created_at: now,
            created_ledger: ledger,
            response_action: planned_action,
            response_executed_at: None,
            delivered: None,
            acknowledged_by: None,
            acknowledged_at: None,
            resolution_note: String::from_str(&env, ""),
        };

        // Immediate automated containment inside the same transaction.
        let mut response_id: Option<u64> = None;
        let mut executed_action = ResponseAction::LogOnly;
        if config.auto_respond {
            let note = String::from_str(&env, "auto_response");
            let succeeded = execute_containment_action(
                &env,
                planned_action,
                &actor,
                signal.invoice_id,
                alert_id,
                &reporter,
                &config,
                &note,
                now,
                &mut stats,
            )
            .is_ok();
            let rec = record_response(
                &env,
                alert_id,
                &actor,
                signal.invoice_id,
                planned_action,
                true,
                &reporter,
                now,
                now,
                succeeded,
                note,
                &mut stats,
            );
            response_id = Some(rec.response_id);
            executed_action = planned_action;
            if succeeded {
                alert.response_executed_at = Some(now);
            }
        }

        // Push alert to optional external receiver contract (non-reverting).
        if let Some(receiver) = env
            .storage()
            .instance()
            .get::<IdsKey, Address>(&IdsKey::AlertReceiver)
        {
            let mut args: Vec<Val> = Vec::new(&env);
            args.push_back(alert.clone().into_val(&env));
            let res = env.try_invoke_contract::<Val, soroban_sdk::Error>(
                &receiver,
                &Symbol::new(&env, IDS_RECEIVER_FN),
                args,
            );
            let ok = matches!(res, Ok(Ok(_)));
            alert.delivered = Some(ok);
            if !ok {
                stats.failed_deliveries = stats.failed_deliveries.saturating_add(1);
            }
        }

        env.storage()
            .persistent()
            .set(&IdsKey::Alert(alert_id), &alert);

        if alert_id > MAX_IDS_ALERTS {
            let old_key = IdsKey::Alert(alert_id - MAX_IDS_ALERTS);
            if let Some(old_alert) = env.storage().persistent().get::<IdsKey, IdsAlert>(&old_key) {
                if old_alert.status == IdsAlertStatus::Active
                    || old_alert.status == IdsAlertStatus::Acknowledged
                {
                    stats.active_alerts = stats.active_alerts.saturating_sub(1);
                }
                env.storage().persistent().remove(&old_key);
            }
        }

        stats.total_alerts = stats.total_alerts.saturating_add(1);
        stats.active_alerts = stats.active_alerts.saturating_add(1);
        stats.last_alert_at = now;
        match severity {
            IdsSeverity::Low => stats.low_alerts = stats.low_alerts.saturating_add(1),
            IdsSeverity::Medium => stats.medium_alerts = stats.medium_alerts.saturating_add(1),
            IdsSeverity::High => stats.high_alerts = stats.high_alerts.saturating_add(1),
            IdsSeverity::Critical => {
                stats.critical_alerts = stats.critical_alerts.saturating_add(1)
            }
        }

        append_log(
            &env,
            IdsLogCategory::AlertRaised,
            severity,
            &actor,
            signal.invoice_id,
            Some(alert_id),
            symbol_short!("ids_alrt"),
            risk_score,
            String::from_str(&env, "alert_raised"),
            &mut stats,
        );

        stats.quarantined_actors = count_active_quarantines(&env, now);
        save_stats(&env, &stats);

        emit_ids_event!(
            env,
            (symbol_short!("split"), symbol_short!("ids_alrt"), alert_id),
            (
                actor,
                anomaly as u32,
                severity as u32,
                risk_score,
                executed_action as u32,
            )
        );

        Ok(DetectionOutcome {
            detected: true,
            anomaly,
            matched_flags,
            severity,
            risk_score,
            alert_id: Some(alert_id),
            response_action: executed_action,
            response_id,
            evaluated_at: now,
            evaluated_ledger: ledger,
        })
    }

    /// Return the behavioral profile recorded for `actor`, if any.
    pub fn ids_get_actor_profile(env: Env, actor: Address) -> Option<ActorBehaviorProfile> {
        env.storage().persistent().get(&IdsKey::ActorProfile(actor))
    }

    // --- Alert management ---

    /// Fetch a single intrusion alert by ID.
    pub fn ids_get_alert(env: Env, alert_id: u64) -> Result<IdsAlert, IntrusionError> {
        env.storage()
            .persistent()
            .get(&IdsKey::Alert(alert_id))
            .ok_or(IntrusionError::AlertNotFound)
    }

    /// Return up to `limit` most recent alerts, newest first.
    pub fn ids_get_recent_alerts(env: Env, limit: u64) -> Vec<IdsAlert> {
        let mut out = Vec::new(&env);
        let next: u64 = env
            .storage()
            .instance()
            .get(&IdsKey::NextAlertId)
            .unwrap_or(1u64);
        let cap = limit.min(MAX_IDS_ALERTS);
        let mut id = next;
        while id > 1 && u64::from(out.len()) < cap {
            id -= 1;
            match env
                .storage()
                .persistent()
                .get::<IdsKey, IdsAlert>(&IdsKey::Alert(id))
            {
                Some(alert) => out.push_back(alert),
                None => break,
            }
        }
        out
    }

    /// Return up to `limit` currently open (`Active` or `Acknowledged`) alerts,
    /// newest first.
    pub fn ids_get_active_alerts(env: Env, limit: u64) -> Vec<IdsAlert> {
        let mut out = Vec::new(&env);
        let next: u64 = env
            .storage()
            .instance()
            .get(&IdsKey::NextAlertId)
            .unwrap_or(1u64);
        let cap = limit.min(MAX_IDS_ALERTS);
        let mut id = next;
        while id > 1 && u64::from(out.len()) < cap {
            id -= 1;
            match env
                .storage()
                .persistent()
                .get::<IdsKey, IdsAlert>(&IdsKey::Alert(id))
            {
                Some(alert) => {
                    if alert.status == IdsAlertStatus::Active
                        || alert.status == IdsAlertStatus::Acknowledged
                    {
                        out.push_back(alert);
                    }
                }
                None => break,
            }
        }
        out
    }

    /// Acknowledge an active intrusion alert. Admin only.
    pub fn ids_acknowledge_alert(
        env: Env,
        alert_id: u64,
        note: String,
    ) -> Result<IdsAlert, IntrusionError> {
        let admin = require_ids_admin(&env)?;
        let mut alert: IdsAlert = env
            .storage()
            .persistent()
            .get(&IdsKey::Alert(alert_id))
            .ok_or(IntrusionError::AlertNotFound)?;

        if alert.status == IdsAlertStatus::Resolved || alert.status == IdsAlertStatus::FalsePositive
        {
            return Err(IntrusionError::AlertAlreadyClosed);
        }

        let now = env.ledger().timestamp();
        alert.status = IdsAlertStatus::Acknowledged;
        alert.acknowledged_by = Some(admin.clone());
        alert.acknowledged_at = Some(now);
        alert.resolution_note = note.clone();

        env.storage()
            .persistent()
            .set(&IdsKey::Alert(alert_id), &alert);

        let mut stats = load_stats(&env);
        append_log(
            &env,
            IdsLogCategory::AlertUpdated,
            alert.severity,
            &admin,
            alert.invoice_id,
            Some(alert_id),
            symbol_short!("ids_ack"),
            alert.risk_score,
            note,
            &mut stats,
        );
        save_stats(&env, &stats);

        emit_ids_event!(
            env,
            (symbol_short!("split"), symbol_short!("ids_ack")),
            alert_id
        );
        Ok(alert)
    }

    /// Close an intrusion alert as `Resolved` or `FalsePositive`. Admin only.
    pub fn ids_resolve_alert(
        env: Env,
        alert_id: u64,
        is_false_positive: bool,
        note: String,
    ) -> Result<IdsAlert, IntrusionError> {
        let admin = require_ids_admin(&env)?;
        let mut alert: IdsAlert = env
            .storage()
            .persistent()
            .get(&IdsKey::Alert(alert_id))
            .ok_or(IntrusionError::AlertNotFound)?;

        if alert.status == IdsAlertStatus::Resolved || alert.status == IdsAlertStatus::FalsePositive
        {
            return Err(IntrusionError::AlertAlreadyClosed);
        }

        let now = env.ledger().timestamp();
        alert.status = if is_false_positive {
            IdsAlertStatus::FalsePositive
        } else {
            IdsAlertStatus::Resolved
        };
        if alert.acknowledged_by.is_none() {
            alert.acknowledged_by = Some(admin.clone());
            alert.acknowledged_at = Some(now);
        }
        alert.resolution_note = note.clone();

        env.storage()
            .persistent()
            .set(&IdsKey::Alert(alert_id), &alert);

        let mut stats = load_stats(&env);
        stats.active_alerts = stats.active_alerts.saturating_sub(1);
        if is_false_positive {
            stats.false_positives = stats.false_positives.saturating_add(1);
        }
        append_log(
            &env,
            IdsLogCategory::AlertUpdated,
            alert.severity,
            &admin,
            alert.invoice_id,
            Some(alert_id),
            symbol_short!("ids_rslv"),
            alert.risk_score,
            note,
            &mut stats,
        );
        save_stats(&env, &stats);

        emit_ids_event!(
            env,
            (symbol_short!("split"), symbol_short!("ids_rslv")),
            (alert_id, is_false_positive)
        );
        Ok(alert)
    }

    // --- Manual response actions & quarantine/freeze management ---

    /// Execute an explicit response action against an existing alert. Admin only.
    pub fn ids_execute_response(
        env: Env,
        alert_id: u64,
        action: ResponseAction,
        note: String,
    ) -> Result<ResponseRecord, IntrusionError> {
        let admin = require_ids_admin(&env)?;
        if action == ResponseAction::None {
            return Err(IntrusionError::InvalidResponseAction);
        }

        let mut alert: IdsAlert = env
            .storage()
            .persistent()
            .get(&IdsKey::Alert(alert_id))
            .ok_or(IntrusionError::AlertNotFound)?;

        let config = load_config(&env);
        let now = env.ledger().timestamp();
        let mut stats = load_stats(&env);

        execute_containment_action(
            &env,
            action,
            &alert.actor,
            alert.invoice_id,
            alert_id,
            &admin,
            &config,
            &note,
            now,
            &mut stats,
        )?;

        alert.response_action = action;
        alert.response_executed_at = Some(now);
        env.storage()
            .persistent()
            .set(&IdsKey::Alert(alert_id), &alert);

        let rec = record_response(
            &env,
            alert_id,
            &alert.actor,
            alert.invoice_id,
            action,
            false,
            &admin,
            alert.created_at,
            now,
            true,
            note,
            &mut stats,
        );

        stats.quarantined_actors = count_active_quarantines(&env, now);
        save_stats(&env, &stats);
        Ok(rec)
    }

    /// Release an actor from IDS quarantine. Admin only.
    pub fn ids_release_quarantine(
        env: Env,
        actor: Address,
        note: String,
    ) -> Result<QuarantineRecord, IntrusionError> {
        let admin = require_ids_admin(&env)?;
        let now = env.ledger().timestamp();

        let mut record: QuarantineRecord = env
            .storage()
            .persistent()
            .get(&IdsKey::Quarantine(actor.clone()))
            .ok_or(IntrusionError::ActorNotQuarantined)?;

        if !record.active {
            return Err(IntrusionError::ActorNotQuarantined);
        }

        record.active = false;
        record.released_at = Some(now);
        record.released_by = Some(admin.clone());
        env.storage()
            .persistent()
            .set(&IdsKey::Quarantine(actor.clone()), &record);

        let list = load_quarantined_list(&env);
        let mut kept = Vec::new(&env);
        for addr in list.iter() {
            if addr != actor {
                kept.push_back(addr);
            }
        }
        save_quarantined_list(&env, &kept);

        let mut stats = load_stats(&env);
        stats.quarantined_actors = count_active_quarantines(&env, now);
        append_log(
            &env,
            IdsLogCategory::QuarantineChanged,
            IdsSeverity::Low,
            &actor,
            None,
            record.alert_id,
            symbol_short!("quar_rel"),
            0,
            note,
            &mut stats,
        );
        save_stats(&env, &stats);

        emit_ids_event!(
            env,
            (symbol_short!("split"), symbol_short!("ids_quar")),
            (actor, false, now)
        );
        Ok(record)
    }

    /// Unfreeze an invoice that was frozen by an IDS response action. Admin only.
    pub fn ids_unfreeze_invoice(
        env: Env,
        invoice_id: u64,
        note: String,
    ) -> Result<(), IntrusionError> {
        let admin = require_ids_admin(&env)?;
        let ids_frozen: bool = env
            .storage()
            .persistent()
            .get(&IdsKey::IdsFrozenInvoice(invoice_id))
            .unwrap_or(false);
        if !ids_frozen {
            return Err(IntrusionError::InvalidResponseAction);
        }

        let mut invoice = try_load_invoice(&env, invoice_id)?;
        if invoice.admin_frozen {
            invoice.admin_frozen = false;
            if !invoice.frozen {
                invoice.pause_reason = None;
            }
            crate::save_invoice(&env, invoice_id, &invoice);
            crate::append_audit_entry(&env, invoice_id, symbol_short!("ids_unfz"), &admin);
            crate::events::invoice_admin_unfrozen(&env, invoice_id, &admin);
        }

        env.storage()
            .persistent()
            .remove(&IdsKey::IdsFrozenInvoice(invoice_id));

        let mut stats = load_stats(&env);
        append_log(
            &env,
            IdsLogCategory::ResponseExecuted,
            IdsSeverity::Low,
            &admin,
            Some(invoice_id),
            None,
            symbol_short!("ids_unfz"),
            0,
            note,
            &mut stats,
        );
        save_stats(&env, &stats);
        Ok(())
    }

    /// Returns `true` when `actor` is currently under active, unexpired quarantine.
    pub fn ids_is_actor_quarantined(env: Env, actor: Address) -> bool {
        check_actor_quarantined(&env, &actor, env.ledger().timestamp())
    }

    /// Returns `true` when `actor` is currently under an active throttle window.
    pub fn ids_is_actor_throttled(env: Env, actor: Address) -> bool {
        check_actor_throttled(&env, &actor, env.ledger().timestamp())
    }

    /// Return the stored quarantine record for `actor`, if any.
    pub fn ids_get_quarantine(env: Env, actor: Address) -> Option<QuarantineRecord> {
        env.storage().persistent().get(&IdsKey::Quarantine(actor))
    }

    /// Return up to `limit` most recent executed response records, newest first.
    pub fn ids_get_recent_responses(env: Env, limit: u64) -> Vec<ResponseRecord> {
        let mut out = Vec::new(&env);
        let next: u64 = env
            .storage()
            .instance()
            .get(&IdsKey::NextResponseId)
            .unwrap_or(1u64);
        let cap = limit.min(MAX_IDS_RESPONSES);
        let mut id = next;
        while id > 1 && u64::from(out.len()) < cap {
            id -= 1;
            match env
                .storage()
                .persistent()
                .get::<IdsKey, ResponseRecord>(&IdsKey::Response(id))
            {
                Some(rec) => out.push_back(rec),
                None => break,
            }
        }
        out
    }

    // --- Structured security logging & telemetry ---

    /// Fetch a single structured IDS log entry by ID.
    pub fn ids_get_log(env: Env, log_id: u64) -> Result<IdsLogEntry, IntrusionError> {
        env.storage()
            .persistent()
            .get(&IdsKey::LogEntry(log_id))
            .ok_or(IntrusionError::LogNotFound)
    }

    /// Return up to `limit` most recent IDS log entries, newest first.
    pub fn ids_get_recent_logs(env: Env, limit: u64) -> Vec<IdsLogEntry> {
        let mut out = Vec::new(&env);
        let next: u64 = env
            .storage()
            .instance()
            .get(&IdsKey::NextLogId)
            .unwrap_or(1u64);
        let cap = limit.min(MAX_IDS_LOGS);
        let mut id = next;
        while id > 1 && u64::from(out.len()) < cap {
            id -= 1;
            match env
                .storage()
                .persistent()
                .get::<IdsKey, IdsLogEntry>(&IdsKey::LogEntry(id))
            {
                Some(entry) => out.push_back(entry),
                None => break,
            }
        }
        out
    }

    /// Return up to `limit` most recent IDS log entries matching `actor`.
    pub fn ids_get_logs_by_actor(env: Env, actor: Address, limit: u64) -> Vec<IdsLogEntry> {
        let mut out = Vec::new(&env);
        let next: u64 = env
            .storage()
            .instance()
            .get(&IdsKey::NextLogId)
            .unwrap_or(1u64);
        let cap = limit.min(MAX_IDS_LOGS);
        let mut id = next;
        while id > 1 && u64::from(out.len()) < cap {
            id -= 1;
            match env
                .storage()
                .persistent()
                .get::<IdsKey, IdsLogEntry>(&IdsKey::LogEntry(id))
            {
                Some(entry) => {
                    if entry.actor == actor {
                        out.push_back(entry);
                    }
                }
                None => break,
            }
        }
        out
    }

    /// Return up to `limit` most recent IDS log entries matching `category`.
    pub fn ids_get_logs_by_category(
        env: Env,
        category: IdsLogCategory,
        limit: u64,
    ) -> Vec<IdsLogEntry> {
        let mut out = Vec::new(&env);
        let next: u64 = env
            .storage()
            .instance()
            .get(&IdsKey::NextLogId)
            .unwrap_or(1u64);
        let cap = limit.min(MAX_IDS_LOGS);
        let mut id = next;
        while id > 1 && u64::from(out.len()) < cap {
            id -= 1;
            match env
                .storage()
                .persistent()
                .get::<IdsKey, IdsLogEntry>(&IdsKey::LogEntry(id))
            {
                Some(entry) => {
                    if entry.category == category {
                        out.push_back(entry);
                    }
                }
                None => break,
            }
        }
        out
    }

    /// Return aggregate IDS telemetry statistics with live active quarantine count.
    pub fn ids_get_stats(env: Env) -> IdsStats {
        let mut stats = load_stats(&env);
        stats.quarantined_actors = count_active_quarantines(&env, env.ledger().timestamp());
        stats
    }
}

// ---------------------------------------------------------------------------
// Tests (6 acceptance tests)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use crate::test::default_options;
    use soroban_sdk::{
        contract, contractimpl,
        testutils::{Address as _, Ledger},
        vec,
        xdr::ToXdr,
        Address, Env, String,
    };

    #[contract]
    pub struct MockAlertReceiver;

    #[contractimpl]
    impl MockAlertReceiver {
        pub fn on_ids_alert(env: Env, alert: IdsAlert) {
            let count: u32 = env
                .storage()
                .instance()
                .get(&symbol_short!("rcvd"))
                .unwrap_or(0);
            env.storage()
                .instance()
                .set(&symbol_short!("rcvd"), &(count + 1));
            env.storage()
                .instance()
                .set(&symbol_short!("last_id"), &alert.alert_id);
        }

        pub fn received_count(env: Env) -> u32 {
            env.storage()
                .instance()
                .get(&symbol_short!("rcvd"))
                .unwrap_or(0)
        }

        pub fn last_alert_id(env: Env) -> u64 {
            env.storage()
                .instance()
                .get(&symbol_short!("last_id"))
                .unwrap_or(0)
        }
    }

    #[contract]
    pub struct FailingAlertReceiver;

    #[contractimpl]
    impl FailingAlertReceiver {
        pub fn on_ids_alert(_env: Env, _alert: IdsAlert) {
            panic!("simulated receiver failure");
        }
    }

    struct TestCtx<'a> {
        env: Env,
        client: SplitContractClient<'a>,
        admin: Address,
        token: Address,
    }

    fn setup<'a>() -> TestCtx<'a> {
        let env = Env::default();
        env.mock_all_auths();
        env.ledger().set_timestamp(10_000);
        env.ledger().set_sequence_number(100);

        let contract_id = env.register(SplitContract, ());
        let client = SplitContractClient::new(&env, &contract_id);

        let admin = Address::generate(&env);
        let treasury = Address::generate(&env);
        let token_admin = Address::generate(&env);
        let token = env
            .register_stellar_asset_contract_v2(token_admin)
            .address();

        client.initialize(
            &admin, &0i128, &treasury, &token, &0u32, &None, &10_000u32, &0u32, &0u64,
        );

        TestCtx {
            env,
            client,
            admin,
            token,
        }
    }

    fn create_test_invoice(ctx: &TestCtx, creator: &Address, amount: i128) -> u64 {
        let recipient = Address::generate(&ctx.env);
        let opts = default_options(&ctx.env);
        ctx.client.create_invoice(
            creator,
            &vec![&ctx.env, recipient],
            &vec![&ctx.env, amount],
            &ctx.token,
            &(ctx.env.ledger().timestamp() + 86_400),
            &opts,
        )
    }

    fn normal_payment_signal(amount: i128, invoice_id: Option<u64>) -> ActivitySignal {
        ActivitySignal {
            action: symbol_short!("pay"),
            amount,
            invoice_id,
            auth_failed: false,
            is_cancellation: false,
            is_privileged_probe: false,
            is_integrity_violation: false,
        }
    }

    /// Test 1: Configuration validation, response policy updates, sensor
    /// authorization, and storage key collision-freedom.
    #[test]
    fn test_ids_configuration_and_sensor_authorization() {
        let ctx = setup();

        // Defaults are sensible and enabled out of the box.
        let default_cfg = ctx.client.ids_get_config();
        assert!(default_cfg.enabled);
        assert!(default_cfg.auto_respond);
        assert_eq!(default_cfg.window_secs, 300);

        let default_pol = ctx.client.ids_get_response_policy();
        assert_eq!(default_pol.low_action, ResponseAction::LogOnly);
        assert_eq!(default_pol.medium_action, ResponseAction::ThrottleActor);
        assert_eq!(default_pol.high_action, ResponseAction::QuarantineActor);
        assert_eq!(default_pol.critical_action, ResponseAction::PauseContract);

        // Invalid config and policy updates are rejected cleanly.
        let mut bad_cfg = default_cfg.clone();
        bad_cfg.window_secs = 0;
        assert_eq!(
            ctx.client.try_ids_set_config(&bad_cfg),
            Err(Ok(IntrusionError::InvalidConfig))
        );

        let mut bad_mult = default_cfg.clone();
        bad_mult.amount_deviation_multiple = 1;
        assert_eq!(
            ctx.client.try_ids_set_config(&bad_mult),
            Err(Ok(IntrusionError::InvalidConfig))
        );

        let mut bad_pol = default_pol.clone();
        bad_pol.high_action = ResponseAction::None;
        assert_eq!(
            ctx.client.try_ids_set_response_policy(&bad_pol),
            Err(Ok(IntrusionError::InvalidConfig))
        );

        // Valid config and policy updates persist.
        let mut custom_cfg = default_cfg;
        custom_cfg.window_secs = 120;
        custom_cfg.max_requests_per_window = 5;
        ctx.client.ids_set_config(&custom_cfg);
        assert_eq!(ctx.client.ids_get_config().window_secs, 120);
        assert_eq!(ctx.client.ids_get_config().max_requests_per_window, 5);

        // Unregistered reporter cannot submit activity evaluations.
        let stranger = Address::generate(&ctx.env);
        let target = Address::generate(&ctx.env);
        assert_eq!(
            ctx.client.try_ids_evaluate_activity(
                &stranger,
                &target,
                &normal_payment_signal(100, None),
            ),
            Err(Ok(IntrusionError::NotAuthorized))
        );

        // Registering a sensor grants reporting access; removing revokes it.
        let sensor = Address::generate(&ctx.env);
        ctx.client.ids_add_sensor(&sensor);
        ctx.client.ids_add_sensor(&sensor); // idempotent
        assert_eq!(ctx.client.ids_get_sensors().len(), 1);

        let outcome =
            ctx.client
                .ids_evaluate_activity(&sensor, &target, &normal_payment_signal(100, None));
        assert!(!outcome.detected);

        ctx.client.ids_remove_sensor(&sensor);
        assert_eq!(ctx.client.ids_get_sensors().len(), 0);
        assert_eq!(
            ctx.client.try_ids_remove_sensor(&sensor),
            Err(Ok(IntrusionError::SensorNotFound))
        );
        assert_eq!(
            ctx.client.try_ids_evaluate_activity(
                &sensor,
                &target,
                &normal_payment_signal(100, None),
            ),
            Err(Ok(IntrusionError::NotAuthorized))
        );

        // Verify all IdsKey variants serialize to unique XDR values.
        let a = Address::generate(&ctx.env);
        let keys = std::vec![
            IdsKey::Config.to_xdr(&ctx.env),
            IdsKey::ResponsePolicy.to_xdr(&ctx.env),
            IdsKey::Sensors.to_xdr(&ctx.env),
            IdsKey::AlertReceiver.to_xdr(&ctx.env),
            IdsKey::NextAlertId.to_xdr(&ctx.env),
            IdsKey::NextResponseId.to_xdr(&ctx.env),
            IdsKey::NextLogId.to_xdr(&ctx.env),
            IdsKey::Stats.to_xdr(&ctx.env),
            IdsKey::QuarantinedList.to_xdr(&ctx.env),
            IdsKey::ActorProfile(a.clone()).to_xdr(&ctx.env),
            IdsKey::Alert(1).to_xdr(&ctx.env),
            IdsKey::AlertCooldown(a.clone(), 1).to_xdr(&ctx.env),
            IdsKey::Quarantine(a.clone()).to_xdr(&ctx.env),
            IdsKey::Throttle(a).to_xdr(&ctx.env),
            IdsKey::Response(1).to_xdr(&ctx.env),
            IdsKey::LogEntry(1).to_xdr(&ctx.env),
            IdsKey::IdsFrozenInvoice(1).to_xdr(&ctx.env),
        ];
        let mut seen = std::collections::HashSet::new();
        for k in keys {
            assert!(seen.insert(k), "IdsKey XDR collision detected");
        }
    }

    /// Test 2: Accurate anomaly detection across all signal types, baseline
    /// protection against outlier poisoning, window resets, and zero false
    /// positives on normal traffic.
    #[test]
    fn test_anomaly_detection_accuracy_and_baseline_profiling() {
        let ctx = setup();

        let cfg = IdsConfig {
            enabled: true,
            window_secs: 100,
            max_requests_per_window: 4,
            max_failed_auths_per_window: 2,
            max_single_amount: 50_000,
            amount_deviation_multiple: 4,
            min_baseline_samples: 3,
            max_cancellations_per_window: 2,
            alert_cooldown_secs: 0,
            auto_respond: false,
            auto_pause_on_critical: false,
            quarantine_duration_secs: 600,
            throttle_duration_secs: 30,
        };
        ctx.client.ids_set_config(&cfg);

        // Normal traffic establishes a baseline of 1_000 without false positives.
        let alice = Address::generate(&ctx.env);
        for _ in 0..3 {
            let res = ctx.client.ids_evaluate_activity(
                &ctx.admin,
                &alice,
                &normal_payment_signal(1_000, None),
            );
            assert!(!res.detected);
            assert_eq!(res.anomaly, AnomalyKind::None);
            assert_eq!(res.matched_flags, 0);
            assert_eq!(res.risk_score, 0);
            assert!(res.alert_id.is_none());
        }

        // Dry-run preview detects a 5_000 (> 4x 1_000) outlier without mutating state.
        let preview = ctx
            .client
            .ids_preview_anomaly(&alice, &normal_payment_signal(5_000, None));
        assert!(preview.detected);
        assert_eq!(preview.anomaly, AnomalyKind::AmountOutlier);
        assert_eq!(preview.matched_flags, anomaly_flag::AMOUNT_OUTLIER);
        assert_eq!(preview.severity, IdsSeverity::High);
        assert!(preview.alert_id.is_none());
        assert_eq!(ctx.client.ids_get_stats().total_alerts, 0);

        // Live evaluation flags AmountOutlier and does NOT poison Alice's 1_000 baseline.
        let outlier = ctx.client.ids_evaluate_activity(
            &ctx.admin,
            &alice,
            &normal_payment_signal(5_000, None),
        );
        assert!(outlier.detected);
        assert_eq!(outlier.anomaly, AnomalyKind::AmountOutlier);
        assert_eq!(outlier.severity, IdsSeverity::High);
        let alice_profile = ctx.client.ids_get_actor_profile(&alice).unwrap();
        assert_eq!(alice_profile.average_amount, 1_000);
        assert_eq!(alice_profile.amount_samples, 3);

        // 5th request in the same 100s window triggers VelocitySpike.
        let burst = ctx.client.ids_evaluate_activity(
            &ctx.admin,
            &alice,
            &normal_payment_signal(1_000, None),
        );
        assert!(burst.detected);
        assert_eq!(burst.anomaly, AnomalyKind::VelocitySpike);
        assert_eq!(burst.matched_flags, anomaly_flag::VELOCITY_SPIKE);
        assert_eq!(burst.severity, IdsSeverity::Medium);

        // Advancing past the rolling window resets counters — normal activity passes again.
        ctx.env.ledger().set_timestamp(10_200);
        let clean_after_reset = ctx.client.ids_evaluate_activity(
            &ctx.admin,
            &alice,
            &normal_payment_signal(1_000, None),
        );
        assert!(!clean_after_reset.detected);

        // Failed auth burst detection on Bob (3rd failure exceeds max 2).
        let bob = Address::generate(&ctx.env);
        let auth_fail = ActivitySignal {
            action: symbol_short!("auth"),
            amount: 0,
            invoice_id: None,
            auth_failed: true,
            is_cancellation: false,
            is_privileged_probe: false,
            is_integrity_violation: false,
        };
        assert!(
            !ctx.client
                .ids_evaluate_activity(&ctx.admin, &bob, &auth_fail)
                .detected
        );
        assert!(
            !ctx.client
                .ids_evaluate_activity(&ctx.admin, &bob, &auth_fail)
                .detected
        );
        let auth_burst = ctx
            .client
            .ids_evaluate_activity(&ctx.admin, &bob, &auth_fail);
        assert!(auth_burst.detected);
        assert_eq!(auth_burst.anomaly, AnomalyKind::FailedAuthBurst);
        assert_eq!(auth_burst.severity, IdsSeverity::High);

        // Repeated cancellation detection on Carol.
        let carol = Address::generate(&ctx.env);
        let cancel_sig = ActivitySignal {
            action: symbol_short!("cancel"),
            amount: 0,
            invoice_id: None,
            auth_failed: false,
            is_cancellation: true,
            is_privileged_probe: false,
            is_integrity_violation: false,
        };
        assert!(
            !ctx.client
                .ids_evaluate_activity(&ctx.admin, &carol, &cancel_sig)
                .detected
        );
        assert!(
            !ctx.client
                .ids_evaluate_activity(&ctx.admin, &carol, &cancel_sig)
                .detected
        );
        let cancel_anom = ctx
            .client
            .ids_evaluate_activity(&ctx.admin, &carol, &cancel_sig);
        assert!(cancel_anom.detected);
        assert_eq!(cancel_anom.anomaly, AnomalyKind::RepeatedCancellation);
        assert_eq!(cancel_anom.severity, IdsSeverity::Medium);

        // Multi-signal coordinated attack (privileged probe + amount cap breach -> Critical).
        let mallory = Address::generate(&ctx.env);
        let multi = ActivitySignal {
            action: symbol_short!("admin"),
            amount: 100_000,
            invoice_id: None,
            auth_failed: false,
            is_cancellation: false,
            is_privileged_probe: true,
            is_integrity_violation: false,
        };
        let attack = ctx
            .client
            .ids_evaluate_activity(&ctx.admin, &mallory, &multi);
        assert!(attack.detected);
        assert_eq!(attack.anomaly, AnomalyKind::MultiSignalAttack);
        assert_eq!(
            attack.matched_flags,
            anomaly_flag::AMOUNT_OUTLIER | anomaly_flag::PRIVILEGED_ESCALATION
        );
        assert_eq!(attack.severity, IdsSeverity::Critical);
        assert_eq!(attack.risk_score, 75);

        // Negative amount is rejected as InvalidSignal.
        assert_eq!(
            ctx.client.try_ids_evaluate_activity(
                &ctx.admin,
                &alice,
                &normal_payment_signal(-1, None),
            ),
            Err(Ok(IntrusionError::InvalidSignal))
        );
    }

    /// Test 3: Timely alerting, external receiver delivery (including graceful
    /// handling of receiver failures), cooldown deduplication with Critical
    /// bypass, and alert triage lifecycle.
    #[test]
    fn test_alert_system_timeliness_delivery_and_lifecycle() {
        let ctx = setup();

        let mut cfg = ctx.client.ids_get_config();
        cfg.alert_cooldown_secs = 60;
        cfg.auto_respond = false;
        ctx.client.ids_set_config(&cfg);

        // Wire a working alert receiver contract.
        let receiver_id = ctx.env.register(MockAlertReceiver, ());
        let receiver_client = MockAlertReceiverClient::new(&ctx.env, &receiver_id);
        ctx.client
            .ids_set_alert_receiver(&Some(receiver_id.clone()));
        assert_eq!(ctx.client.ids_get_alert_receiver(), Some(receiver_id));

        let attacker = Address::generate(&ctx.env);
        let probe = ActivitySignal {
            action: symbol_short!("admin"),
            amount: 0,
            invoice_id: None,
            auth_failed: false,
            is_cancellation: false,
            is_privileged_probe: true,
            is_integrity_violation: false,
        };

        // Alert 1 is raised immediately in the same ledger/timestamp and delivered.
        let out1 = ctx
            .client
            .ids_evaluate_activity(&ctx.admin, &attacker, &probe);
        let alert1_id = out1.alert_id.expect("alert must be raised immediately");
        let alert1 = ctx.client.ids_get_alert(&alert1_id);
        assert_eq!(alert1.created_at, 10_000);
        assert_eq!(alert1.created_ledger, 100);
        assert_eq!(alert1.status, IdsAlertStatus::Active);
        assert_eq!(alert1.delivered, Some(true));
        assert_eq!(receiver_client.received_count(), 1);
        assert_eq!(receiver_client.last_alert_id(), alert1_id);

        // Repeat High anomaly inside 60s cooldown is detected but does not spam duplicate alerts.
        ctx.env.ledger().set_timestamp(10_020);
        let suppressed = ctx
            .client
            .ids_evaluate_activity(&ctx.admin, &attacker, &probe);
        assert!(suppressed.detected);
        assert!(suppressed.alert_id.is_none());
        assert_eq!(receiver_client.received_count(), 1);

        // Critical integrity violation bypasses cooldown and alerts immediately!
        let critical_sig = ActivitySignal {
            action: symbol_short!("release"),
            amount: 0,
            invoice_id: None,
            auth_failed: false,
            is_cancellation: false,
            is_privileged_probe: false,
            is_integrity_violation: true,
        };
        let crit_out = ctx
            .client
            .ids_evaluate_activity(&ctx.admin, &attacker, &critical_sig);
        let crit_id = crit_out
            .alert_id
            .expect("critical alert must bypass cooldown");
        let crit_alert = ctx.client.ids_get_alert(&crit_id);
        assert_eq!(crit_alert.severity, IdsSeverity::Critical);
        assert_eq!(crit_alert.created_at, 10_020);
        assert_eq!(crit_alert.delivered, Some(true));
        assert_eq!(receiver_client.received_count(), 2);

        // Failing receiver never reverts intrusion detection and records delivery failure.
        let bad_receiver = ctx.env.register(FailingAlertReceiver, ());
        ctx.client.ids_set_alert_receiver(&Some(bad_receiver));
        ctx.env.ledger().set_timestamp(10_100);
        let out3 = ctx
            .client
            .ids_evaluate_activity(&ctx.admin, &attacker, &probe);
        let alert3_id = out3
            .alert_id
            .expect("alert raised despite failing receiver");
        let alert3 = ctx.client.ids_get_alert(&alert3_id);
        assert_eq!(alert3.delivered, Some(false));
        assert_eq!(ctx.client.ids_get_stats().failed_deliveries, 1);

        // Alert lifecycle: Active -> Acknowledged -> Resolved / FalsePositive.
        assert_eq!(ctx.client.ids_get_active_alerts(&10).len(), 3);
        let acked = ctx
            .client
            .ids_acknowledge_alert(&alert1_id, &String::from_str(&ctx.env, "investigating"));
        assert_eq!(acked.status, IdsAlertStatus::Acknowledged);
        assert_eq!(acked.acknowledged_by, Some(ctx.admin.clone()));

        let resolved = ctx.client.ids_resolve_alert(
            &alert1_id,
            &false,
            &String::from_str(&ctx.env, "threat mitigated"),
        );
        assert_eq!(resolved.status, IdsAlertStatus::Resolved);

        let fp = ctx.client.ids_resolve_alert(
            &alert3_id,
            &true,
            &String::from_str(&ctx.env, "benign admin test"),
        );
        assert_eq!(fp.status, IdsAlertStatus::FalsePositive);

        // Closed alerts cannot be acknowledged or resolved again.
        assert_eq!(
            ctx.client
                .try_ids_acknowledge_alert(&alert1_id, &String::from_str(&ctx.env, "dup")),
            Err(Ok(IntrusionError::AlertAlreadyClosed))
        );
        assert_eq!(
            ctx.client.try_ids_get_alert(&999),
            Err(Ok(IntrusionError::AlertNotFound))
        );

        // Only alert 2 remains active; recent alerts are newest-first.
        let active = ctx.client.ids_get_active_alerts(&10);
        assert_eq!(active.len(), 1);
        assert_eq!(active.get(0).unwrap().alert_id, crit_id);

        let recent = ctx.client.ids_get_recent_alerts(&2);
        assert_eq!(recent.len(), 2);
        assert_eq!(recent.get(0).unwrap().alert_id, alert3_id);
        assert_eq!(recent.get(1).unwrap().alert_id, crit_id);
    }

    /// Test 4: Immediate automated response actions — throttling, actor
    /// quarantine, live invoice freezing, and global contract pause with zero
    /// response latency.
    #[test]
    fn test_automated_quick_response_actions_quarantine_freeze_and_pause() {
        let ctx = setup();

        let cfg = IdsConfig {
            enabled: true,
            window_secs: 300,
            max_requests_per_window: 2,
            max_failed_auths_per_window: 2,
            max_single_amount: 10_000,
            amount_deviation_multiple: 5,
            min_baseline_samples: 3,
            max_cancellations_per_window: 2,
            alert_cooldown_secs: 0,
            auto_respond: true,
            auto_pause_on_critical: true,
            quarantine_duration_secs: 300,
            throttle_duration_secs: 45,
        };
        ctx.client.ids_set_config(&cfg);

        // 1. Medium velocity spike -> immediate ThrottleActor (0s latency).
        let spammer = Address::generate(&ctx.env);
        ctx.client
            .ids_evaluate_activity(&ctx.admin, &spammer, &normal_payment_signal(100, None));
        ctx.client
            .ids_evaluate_activity(&ctx.admin, &spammer, &normal_payment_signal(100, None));
        let throttle_out = ctx.client.ids_evaluate_activity(
            &ctx.admin,
            &spammer,
            &normal_payment_signal(100, None),
        );
        assert_eq!(throttle_out.severity, IdsSeverity::Medium);
        assert_eq!(throttle_out.response_action, ResponseAction::ThrottleActor);
        assert!(ctx.client.ids_is_actor_throttled(&spammer));
        let resp1 = ctx.client.ids_get_recent_responses(&1).get(0).unwrap();
        assert!(resp1.auto_triggered);
        assert!(resp1.succeeded);
        assert_eq!(resp1.latency_secs, 0);

        // Throttle expires cleanly after 45s.
        ctx.env.ledger().set_timestamp(10_050);
        assert!(!ctx.client.ids_is_actor_throttled(&spammer));

        // 2. High anomaly -> immediate QuarantineActor + subsequent access flagged.
        let intruder = Address::generate(&ctx.env);
        let big_outlier = normal_payment_signal(50_000, None);
        let quar_out = ctx
            .client
            .ids_evaluate_activity(&ctx.admin, &intruder, &big_outlier);
        assert_eq!(quar_out.severity, IdsSeverity::High);
        assert_eq!(quar_out.response_action, ResponseAction::QuarantineActor);
        assert!(ctx.client.ids_is_actor_quarantined(&intruder));
        assert_eq!(ctx.client.ids_get_stats().quarantined_actors, 1);

        let blocked_followup = ctx.client.ids_evaluate_activity(
            &ctx.admin,
            &intruder,
            &normal_payment_signal(50, None),
        );
        assert!(blocked_followup.detected);
        assert_eq!(
            blocked_followup.anomaly,
            AnomalyKind::QuarantinedActorAccess
        );

        // Quarantine automatically expires after 300s.
        ctx.env.ledger().set_timestamp(10_400);
        assert!(!ctx.client.ids_is_actor_quarantined(&intruder));
        assert_eq!(ctx.client.ids_get_stats().quarantined_actors, 0);

        // 3. Policy set to FreezeInvoice on High -> immediately freezes live SplitContract invoice.
        let mut policy = ctx.client.ids_get_response_policy();
        policy.high_action = ResponseAction::FreezeInvoice;
        ctx.client.ids_set_response_policy(&policy);

        let creator = Address::generate(&ctx.env);
        let inv_id = create_test_invoice(&ctx, &creator, 5_000);
        assert!(!ctx.client.get_invoice(&inv_id).admin_frozen);

        let freeze_out = ctx.client.ids_evaluate_activity(
            &ctx.admin,
            &creator,
            &normal_payment_signal(50_000, Some(inv_id)),
        );
        assert_eq!(freeze_out.response_action, ResponseAction::FreezeInvoice);
        assert!(ctx.client.get_invoice(&inv_id).admin_frozen);

        // 4. Critical integrity violation -> immediately pauses SplitContract globally.
        assert!(!ctx.client.is_paused());
        let exploit_actor = Address::generate(&ctx.env);
        let crit_sig = ActivitySignal {
            action: symbol_short!("release"),
            amount: 0,
            invoice_id: Some(inv_id),
            auth_failed: false,
            is_cancellation: false,
            is_privileged_probe: false,
            is_integrity_violation: true,
        };
        let pause_out = ctx
            .client
            .ids_evaluate_activity(&ctx.admin, &exploit_actor, &crit_sig);
        assert_eq!(pause_out.severity, IdsSeverity::Critical);
        assert_eq!(pause_out.response_action, ResponseAction::PauseContract);
        assert!(ctx.client.is_paused());

        let latest_resp = ctx.client.ids_get_recent_responses(&1).get(0).unwrap();
        assert_eq!(latest_resp.action, ResponseAction::PauseContract);
        assert_eq!(latest_resp.latency_secs, 0);
        assert!(latest_resp.succeeded);
    }

    /// Test 5: Manual admin response execution, quarantine release, IDS-owned
    /// invoice unfreeze, and invalid action error handling.
    #[test]
    fn test_manual_response_override_and_quarantine_recovery() {
        let ctx = setup();

        let mut cfg = ctx.client.ids_get_config();
        cfg.auto_respond = false;
        cfg.quarantine_duration_secs = 0; // indefinite until explicit release
        ctx.client.ids_set_config(&cfg);

        let creator = Address::generate(&ctx.env);
        let inv_id = create_test_invoice(&ctx, &creator, 2_000);

        // Raise an alert linked to inv_id with auto_respond disabled.
        let sig = ActivitySignal {
            action: symbol_short!("pay"),
            amount: 2_000_000,
            invoice_id: Some(inv_id),
            auth_failed: false,
            is_cancellation: false,
            is_privileged_probe: false,
            is_integrity_violation: false,
        };
        let out = ctx.client.ids_evaluate_activity(&ctx.admin, &creator, &sig);
        let alert_id = out.alert_id.expect("alert raised");
        assert!(out.response_id.is_none());
        assert!(!ctx.client.get_invoice(&inv_id).admin_frozen);

        // Admin manually freezes the invoice 15s later -> latency tracked accurately.
        ctx.env.ledger().set_timestamp(10_015);
        let frz_resp = ctx.client.ids_execute_response(
            &alert_id,
            &ResponseAction::FreezeInvoice,
            &String::from_str(&ctx.env, "manual freeze during review"),
        );
        assert!(!frz_resp.auto_triggered);
        assert!(frz_resp.succeeded);
        assert_eq!(frz_resp.latency_secs, 15);
        assert!(ctx.client.get_invoice(&inv_id).admin_frozen);

        // Admin also quarantines the actor manually and verifies recovery flow.
        ctx.client.ids_execute_response(
            &alert_id,
            &ResponseAction::QuarantineActor,
            &String::from_str(&ctx.env, "quarantined pending kyc"),
        );
        assert!(ctx.client.ids_is_actor_quarantined(&creator));
        let qrec = ctx.client.ids_get_quarantine(&creator).unwrap();
        assert_eq!(qrec.expires_at, 0);
        assert!(qrec.active);

        // Release quarantine and unfreeze the IDS-owned invoice cleanly.
        let released = ctx.client.ids_release_quarantine(
            &creator,
            &String::from_str(&ctx.env, "cleared after verification"),
        );
        assert!(!released.active);
        assert_eq!(released.released_by, Some(ctx.admin.clone()));
        assert!(!ctx.client.ids_is_actor_quarantined(&creator));

        // Releasing again fails cleanly.
        assert_eq!(
            ctx.client.try_ids_release_quarantine(
                &creator,
                &String::from_str(&ctx.env, "already released"),
            ),
            Err(Ok(IntrusionError::ActorNotQuarantined))
        );

        ctx.client
            .ids_unfreeze_invoice(&inv_id, &String::from_str(&ctx.env, "invoice cleared"));
        assert!(!ctx.client.get_invoice(&inv_id).admin_frozen);

        // Unfreezing a non-IDS-frozen invoice or freezing an alert with no invoice fails.
        assert_eq!(
            ctx.client
                .try_ids_unfreeze_invoice(&inv_id, &String::from_str(&ctx.env, "not frozen"),),
            Err(Ok(IntrusionError::InvalidResponseAction))
        );

        let no_inv_out = ctx.client.ids_evaluate_activity(
            &ctx.admin,
            &Address::generate(&ctx.env),
            &normal_payment_signal(2_000_000, None),
        );
        let no_inv_alert = no_inv_out.alert_id.unwrap();
        assert_eq!(
            ctx.client.try_ids_execute_response(
                &no_inv_alert,
                &ResponseAction::FreezeInvoice,
                &String::from_str(&ctx.env, "missing invoice"),
            ),
            Err(Ok(IntrusionError::InvalidResponseAction))
        );
    }

    /// Test 6: Structured security logging across every IDS lifecycle category,
    /// actor/category query filters, and end-to-end telemetry stats reconciliation.
    #[test]
    fn test_comprehensive_security_logging_and_metrics() {
        let ctx = setup();

        // Trigger a ConfigChanged log.
        let mut cfg = ctx.client.ids_get_config();
        cfg.max_single_amount = 5_000;
        cfg.auto_respond = true;
        ctx.client.ids_set_config(&cfg);

        // Actor 1: normal evaluation (no alert), then High outlier -> Quarantine + logs.
        let actor1 = Address::generate(&ctx.env);
        ctx.client
            .ids_evaluate_activity(&ctx.admin, &actor1, &normal_payment_signal(500, None));
        let high_out = ctx.client.ids_evaluate_activity(
            &ctx.admin,
            &actor1,
            &normal_payment_signal(20_000, None),
        );
        let alert1_id = high_out.alert_id.unwrap();

        // Actor 2: High privileged probe -> Quarantine + resolve as FalsePositive.
        let actor2 = Address::generate(&ctx.env);
        let probe_out = ctx.client.ids_evaluate_activity(
            &ctx.admin,
            &actor2,
            &ActivitySignal {
                action: symbol_short!("admin"),
                amount: 0,
                invoice_id: None,
                auth_failed: false,
                is_cancellation: false,
                is_privileged_probe: true,
                is_integrity_violation: false,
            },
        );
        let alert2_id = probe_out.alert_id.unwrap();
        ctx.client.ids_resolve_alert(
            &alert2_id,
            &true,
            &String::from_str(&ctx.env, "expected maintenance probe"),
        );

        // Query logs by ID, recency, actor, and category.
        let first_log = ctx.client.ids_get_log(&1);
        assert_eq!(first_log.category, IdsLogCategory::ConfigChanged);
        assert_eq!(
            ctx.client.try_ids_get_log(&999),
            Err(Ok(IntrusionError::LogNotFound))
        );

        let recent_logs = ctx.client.ids_get_recent_logs(&5);
        assert_eq!(recent_logs.len(), 5);
        assert!(recent_logs.get(0).unwrap().log_id > recent_logs.get(4).unwrap().log_id);

        let actor1_logs = ctx.client.ids_get_logs_by_actor(&actor1, &20);
        // AnomalyDetected + QuarantineChanged + ResponseExecuted + AlertRaised = 4 entries.
        assert_eq!(actor1_logs.len(), 4);
        assert!(actor1_logs.iter().all(|e| e.actor == actor1));

        let alert_logs = ctx
            .client
            .ids_get_logs_by_category(&IdsLogCategory::AlertRaised, &10);
        assert_eq!(alert_logs.len(), 2);
        assert_eq!(alert_logs.get(0).unwrap().alert_id, Some(alert2_id));
        assert_eq!(alert_logs.get(1).unwrap().alert_id, Some(alert1_id));

        let response_logs = ctx
            .client
            .ids_get_logs_by_category(&IdsLogCategory::ResponseExecuted, &10);
        assert_eq!(response_logs.len(), 2);

        let quarantine_logs = ctx
            .client
            .ids_get_logs_by_category(&IdsLogCategory::QuarantineChanged, &10);
        assert_eq!(quarantine_logs.len(), 2);

        let update_logs = ctx
            .client
            .ids_get_logs_by_category(&IdsLogCategory::AlertUpdated, &10);
        assert_eq!(update_logs.len(), 1);

        // Reconcile contract-wide IDS statistics.
        let stats = ctx.client.ids_get_stats();
        assert_eq!(stats.total_evaluations, 3);
        assert_eq!(stats.total_anomalies, 2);
        assert_eq!(stats.total_alerts, 2);
        assert_eq!(stats.active_alerts, 1);
        assert_eq!(stats.high_alerts, 2);
        assert_eq!(stats.false_positives, 1);
        assert_eq!(stats.total_responses, 2);
        assert_eq!(stats.auto_responses, 2);
        assert_eq!(stats.quarantined_actors, 2);
        assert!(stats.total_logs >= 10);
        assert_eq!(stats.last_alert_at, 10_000);
    }
}
