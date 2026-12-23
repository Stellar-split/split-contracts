//! Issue #1371: On-chain contract deprecation system.
//!
//! Standalone Soroban contract managing the full deprecation lifecycle for
//! StellarSplit contracts:
//!
//! - **Deprecation marking** — explicit `Active` -> `Deprecated` -> `Removed`
//!   status with reason, replacement contract address, and migration guide.
//! - **Migration support** — replacement registration, per-migrator progress
//!   tracking (`InProgress` -> `Completed`), and migration counters.
//! - **Removal timeline** — minimum notice period enforcement, monotonic
//!   timeline extensions, and strict `sunset_at` gating on final removal.
//! - **Communication** — structured Soroban events, bounded on-chain
//!   announcements, and clear `DeprecationWarning` query views.

#![no_std]

use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, symbol_short, Address, Env, String,
    Symbol, Vec,
};

// ---------------------------------------------------------------------------
// Limits
// ---------------------------------------------------------------------------

/// Maximum number of announcements retained per contract.
pub const MAX_ANNOUNCEMENTS_PER_CONTRACT: u32 = 32;

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Typed error codes for the contract deprecation system.
#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum DeprecationError {
    /// Contract has already been initialized.
    AlreadyInitialized = 1,
    /// Contract has not been initialized with an admin yet.
    NotInitialized = 2,
    /// Target contract is already marked as deprecated.
    AlreadyDeprecated = 3,
    /// Target contract is not currently deprecated.
    NotDeprecated = 4,
    /// Target contract has already been permanently removed.
    AlreadyRemoved = 5,
    /// Requested sunset timestamp violates the minimum notice period.
    NoticePeriodTooShort = 6,
    /// New sunset timestamp must be strictly greater than the current one.
    InvalidTimelineExtension = 7,
    /// Removal cannot be finalized before the sunset timestamp is reached.
    TimelineNotReached = 8,
    /// Replacement contract cannot be the same as the deprecated contract.
    InvalidReplacement = 9,
    /// No replacement contract is configured for migration.
    NoReplacementConfigured = 10,
    /// Reason or message must not be empty.
    EmptyReason = 11,
    /// Migration has already been completed by this migrator.
    MigrationAlreadyCompleted = 12,
}

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

/// Lifecycle state of a contract with respect to deprecation.
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeprecationStatus {
    /// Contract is active and not deprecated.
    Active = 0,
    /// Contract is deprecated; migration is recommended before `sunset_at`.
    Deprecated = 1,
    /// Sunset timeline has elapsed and removal has been finalized.
    Removed = 2,
}

/// Full deprecation record stored for a contract.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeprecationRecord {
    pub contract: Address,
    pub status: DeprecationStatus,
    pub reason: String,
    pub replacement: Option<Address>,
    pub migration_guide: String,
    pub deprecated_at: u64,
    pub sunset_at: u64,
    pub removed_at: Option<u64>,
    pub deprecated_by: Address,
}

/// User-facing summary of a contract's deprecation notice.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeprecationWarning {
    pub status: DeprecationStatus,
    pub reason: String,
    pub replacement: Option<Address>,
    pub migration_guide: String,
    pub sunset_at: u64,
    pub remaining_seconds: u64,
}

/// Status of an individual migrator's migration from a deprecated contract.
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MigrationStatus {
    InProgress = 0,
    Completed = 1,
}

/// Per-migrator migration record.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MigrationRecord {
    pub source_contract: Address,
    pub target_contract: Address,
    pub migrator: Address,
    pub status: MigrationStatus,
    pub started_at: u64,
    pub completed_at: Option<u64>,
    pub notes: String,
}

/// On-chain communication entry for deprecation/migration updates.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Announcement {
    pub id: u64,
    pub contract: Address,
    pub kind: Symbol,
    pub message: String,
    pub timestamp: u64,
}

// ---------------------------------------------------------------------------
// Storage Keys
// ---------------------------------------------------------------------------

#[contracttype]
#[derive(Clone)]
enum DataKey {
    Admin,
    MinNoticePeriod,
    AnnouncementCounter,
    Record(Address),
    Migration(Address, Address),
    MigrationCount(Address),
    Announcements(Address),
}

// ---------------------------------------------------------------------------
// Contract
// ---------------------------------------------------------------------------

#[contract]
pub struct ContractDeprecation;

#[contractimpl]
impl ContractDeprecation {
    /// Initializes the deprecation registry with an `admin` and minimum notice
    /// period (in seconds) required before any deprecated contract can be removed.
    pub fn initialize(
        env: Env,
        admin: Address,
        min_notice_period: u64,
    ) -> Result<(), DeprecationError> {
        if env.storage().instance().has(&DataKey::Admin) {
            return Err(DeprecationError::AlreadyInitialized);
        }
        admin.require_auth();
        env.storage().instance().set(&DataKey::Admin, &admin);
        env.storage()
            .instance()
            .set(&DataKey::MinNoticePeriod, &min_notice_period);
        env.storage()
            .instance()
            .set(&DataKey::AnnouncementCounter, &0u64);
        Ok(())
    }

    /// Updates the minimum notice period required for future deprecations.
    pub fn set_min_notice_period(
        env: Env,
        min_notice_period: u64,
    ) -> Result<(), DeprecationError> {
        let admin = require_admin(&env)?;
        admin.require_auth();
        env.storage()
            .instance()
            .set(&DataKey::MinNoticePeriod, &min_notice_period);
        Ok(())
    }

    /// Marks `contract` as `Deprecated`, enforcing `sunset_at >= now + min_notice_period`
    /// and validating that any `replacement` differs from `contract`.
    pub fn deprecate_contract(
        env: Env,
        contract: Address,
        reason: String,
        replacement: Option<Address>,
        migration_guide: String,
        sunset_at: u64,
    ) -> Result<DeprecationRecord, DeprecationError> {
        let admin = require_admin(&env)?;
        admin.require_auth();

        if reason.is_empty() {
            return Err(DeprecationError::EmptyReason);
        }
        if let Some(ref rep) = replacement {
            if rep == &contract {
                return Err(DeprecationError::InvalidReplacement);
            }
        }

        if let Some(existing) = load_record(&env, &contract) {
            match existing.status {
                DeprecationStatus::Deprecated => return Err(DeprecationError::AlreadyDeprecated),
                DeprecationStatus::Removed => return Err(DeprecationError::AlreadyRemoved),
                DeprecationStatus::Active => {}
            }
        }

        let now = env.ledger().timestamp();
        let min_notice: u64 = env
            .storage()
            .instance()
            .get(&DataKey::MinNoticePeriod)
            .unwrap_or(0);
        let earliest_sunset = now.saturating_add(min_notice);
        if sunset_at < earliest_sunset {
            return Err(DeprecationError::NoticePeriodTooShort);
        }

        let record = DeprecationRecord {
            contract: contract.clone(),
            status: DeprecationStatus::Deprecated,
            reason: reason.clone(),
            replacement,
            migration_guide,
            deprecated_at: now,
            sunset_at,
            removed_at: None,
            deprecated_by: admin,
        };

        save_record(&env, &contract, &record);
        push_announcement(&env, &contract, symbol_short!("deprec"), reason, now);
        emit_event(&env, symbol_short!("deprec"), &contract, sunset_at);

        Ok(record)
    }

    /// Cancels an active deprecation and restores `contract` to `Active`.
    /// Fails if the contract has already been permanently removed.
    pub fn cancel_deprecation(env: Env, contract: Address) -> Result<(), DeprecationError> {
        let admin = require_admin(&env)?;
        admin.require_auth();

        let mut record = load_record(&env, &contract).ok_or(DeprecationError::NotDeprecated)?;
        match record.status {
            DeprecationStatus::Active => return Err(DeprecationError::NotDeprecated),
            DeprecationStatus::Removed => return Err(DeprecationError::AlreadyRemoved),
            DeprecationStatus::Deprecated => {}
        }

        let now = env.ledger().timestamp();
        record.status = DeprecationStatus::Active;
        save_record(&env, &contract, &record);

        let msg = String::from_str(&env, "Deprecation cancelled; contract restored to active");
        push_announcement(&env, &contract, symbol_short!("cancel"), msg, now);
        emit_event(&env, symbol_short!("cancel"), &contract, now);

        Ok(())
    }

    /// Sets or updates the replacement contract and migration guide for a deprecated contract.
    pub fn set_replacement(
        env: Env,
        contract: Address,
        replacement: Address,
        migration_guide: String,
    ) -> Result<DeprecationRecord, DeprecationError> {
        let admin = require_admin(&env)?;
        admin.require_auth();

        if replacement == contract {
            return Err(DeprecationError::InvalidReplacement);
        }

        let mut record = load_record(&env, &contract).ok_or(DeprecationError::NotDeprecated)?;
        match record.status {
            DeprecationStatus::Active => return Err(DeprecationError::NotDeprecated),
            DeprecationStatus::Removed => return Err(DeprecationError::AlreadyRemoved),
            DeprecationStatus::Deprecated => {}
        }

        let now = env.ledger().timestamp();
        record.replacement = Some(replacement);
        record.migration_guide = migration_guide;
        save_record(&env, &contract, &record);

        let msg = String::from_str(&env, "Replacement contract and migration guide updated");
        push_announcement(&env, &contract, symbol_short!("replace"), msg, now);
        emit_event(&env, symbol_short!("replace"), &contract, now);

        Ok(record)
    }

    /// Extends the removal sunset timestamp. Shortening the timeline is rejected.
    pub fn extend_timeline(
        env: Env,
        contract: Address,
        new_sunset_at: u64,
    ) -> Result<DeprecationRecord, DeprecationError> {
        let admin = require_admin(&env)?;
        admin.require_auth();

        let mut record = load_record(&env, &contract).ok_or(DeprecationError::NotDeprecated)?;
        match record.status {
            DeprecationStatus::Active => return Err(DeprecationError::NotDeprecated),
            DeprecationStatus::Removed => return Err(DeprecationError::AlreadyRemoved),
            DeprecationStatus::Deprecated => {}
        }

        if new_sunset_at <= record.sunset_at {
            return Err(DeprecationError::InvalidTimelineExtension);
        }

        let now = env.ledger().timestamp();
        record.sunset_at = new_sunset_at;
        save_record(&env, &contract, &record);

        let msg = String::from_str(&env, "Deprecation sunset timeline extended");
        push_announcement(&env, &contract, symbol_short!("extend"), msg, now);
        emit_event(&env, symbol_short!("extend"), &contract, new_sunset_at);

        Ok(record)
    }

    /// Finalizes removal of a deprecated contract once `now >= sunset_at`.
    pub fn finalize_removal(
        env: Env,
        contract: Address,
    ) -> Result<DeprecationRecord, DeprecationError> {
        let admin = require_admin(&env)?;
        admin.require_auth();

        let mut record = load_record(&env, &contract).ok_or(DeprecationError::NotDeprecated)?;
        match record.status {
            DeprecationStatus::Active => return Err(DeprecationError::NotDeprecated),
            DeprecationStatus::Removed => return Err(DeprecationError::AlreadyRemoved),
            DeprecationStatus::Deprecated => {}
        }

        let now = env.ledger().timestamp();
        if now < record.sunset_at {
            return Err(DeprecationError::TimelineNotReached);
        }

        record.status = DeprecationStatus::Removed;
        record.removed_at = Some(now);
        save_record(&env, &contract, &record);

        let msg = String::from_str(&env, "Contract sunset reached; removal finalized");
        push_announcement(&env, &contract, symbol_short!("remove"), msg, now);
        emit_event(&env, symbol_short!("remove"), &contract, now);

        Ok(record)
    }

    /// Records that `migrator` has started migrating from `source_contract`
    /// to its configured replacement contract.
    pub fn start_migration(
        env: Env,
        source_contract: Address,
        migrator: Address,
        notes: String,
    ) -> Result<MigrationRecord, DeprecationError> {
        require_admin(&env)?;
        migrator.require_auth();

        let record =
            load_record(&env, &source_contract).ok_or(DeprecationError::NotDeprecated)?;
        match record.status {
            DeprecationStatus::Active => return Err(DeprecationError::NotDeprecated),
            DeprecationStatus::Removed => return Err(DeprecationError::AlreadyRemoved),
            DeprecationStatus::Deprecated => {}
        }

        let target = record
            .replacement
            .ok_or(DeprecationError::NoReplacementConfigured)?;

        if let Some(existing) = load_migration(&env, &source_contract, &migrator) {
            if existing.status == MigrationStatus::Completed {
                return Err(DeprecationError::MigrationAlreadyCompleted);
            }
        }

        let now = env.ledger().timestamp();
        let mig = MigrationRecord {
            source_contract: source_contract.clone(),
            target_contract: target,
            migrator: migrator.clone(),
            status: MigrationStatus::InProgress,
            started_at: now,
            completed_at: None,
            notes,
        };

        save_migration(&env, &source_contract, &migrator, &mig);
        emit_event(&env, symbol_short!("mig_start"), &source_contract, now);

        Ok(mig)
    }

    /// Marks `migrator`'s migration from `source_contract` as `Completed`.
    pub fn complete_migration(
        env: Env,
        source_contract: Address,
        migrator: Address,
        notes: String,
    ) -> Result<MigrationRecord, DeprecationError> {
        require_admin(&env)?;
        migrator.require_auth();

        let record =
            load_record(&env, &source_contract).ok_or(DeprecationError::NotDeprecated)?;
        match record.status {
            DeprecationStatus::Active => return Err(DeprecationError::NotDeprecated),
            DeprecationStatus::Removed => return Err(DeprecationError::AlreadyRemoved),
            DeprecationStatus::Deprecated => {}
        }

        let target = record
            .replacement
            .ok_or(DeprecationError::NoReplacementConfigured)?;

        let now = env.ledger().timestamp();
        let started_at = match load_migration(&env, &source_contract, &migrator) {
            Some(existing) => {
                if existing.status == MigrationStatus::Completed {
                    return Err(DeprecationError::MigrationAlreadyCompleted);
                }
                existing.started_at
            }
            None => now,
        };

        let mig = MigrationRecord {
            source_contract: source_contract.clone(),
            target_contract: target,
            migrator: migrator.clone(),
            status: MigrationStatus::Completed,
            started_at,
            completed_at: Some(now),
            notes,
        };

        save_migration(&env, &source_contract, &migrator, &mig);
        increment_migration_count(&env, &source_contract);
        emit_event(&env, symbol_short!("mig_done"), &source_contract, now);

        Ok(mig)
    }

    /// Publishes an admin communication notice for `contract`.
    pub fn publish_notice(
        env: Env,
        contract: Address,
        message: String,
    ) -> Result<Announcement, DeprecationError> {
        let admin = require_admin(&env)?;
        admin.require_auth();

        if message.is_empty() {
            return Err(DeprecationError::EmptyReason);
        }

        let now = env.ledger().timestamp();
        let ann = push_announcement(&env, &contract, symbol_short!("notice"), message, now);
        emit_event(&env, symbol_short!("notice"), &contract, now);
        Ok(ann)
    }

    // -----------------------------------------------------------------------
    // Read-only Views
    // -----------------------------------------------------------------------

    /// Returns the full deprecation record for `contract`, if any.
    pub fn get_deprecation(env: Env, contract: Address) -> Option<DeprecationRecord> {
        load_record(&env, &contract)
    }

    /// Returns the current `DeprecationStatus` (`Active` if never deprecated).
    pub fn get_status(env: Env, contract: Address) -> DeprecationStatus {
        load_record(&env, &contract)
            .map(|r| r.status)
            .unwrap_or(DeprecationStatus::Active)
    }

    /// Returns `true` if `contract` is currently `Deprecated`.
    pub fn is_deprecated(env: Env, contract: Address) -> bool {
        Self::get_status(env, contract) == DeprecationStatus::Deprecated
    }

    /// Returns `true` if `contract` has been permanently `Removed`.
    pub fn is_removed(env: Env, contract: Address) -> bool {
        Self::get_status(env, contract) == DeprecationStatus::Removed
    }

    /// Returns `true` if `contract` is `Deprecated` and `now >= sunset_at`.
    pub fn can_remove(env: Env, contract: Address) -> bool {
        match load_record(&env, &contract) {
            Some(r) if r.status == DeprecationStatus::Deprecated => {
                env.ledger().timestamp() >= r.sunset_at
            }
            _ => false,
        }
    }

    /// Returns seconds remaining until `sunset_at`, or `0` if not deprecated or past sunset.
    pub fn remaining_notice_seconds(env: Env, contract: Address) -> u64 {
        match load_record(&env, &contract) {
            Some(r) if r.status == DeprecationStatus::Deprecated => {
                r.sunset_at.saturating_sub(env.ledger().timestamp())
            }
            _ => 0,
        }
    }

    /// Returns a user-facing deprecation warning if `contract` is `Deprecated` or `Removed`.
    pub fn get_deprecation_warning(env: Env, contract: Address) -> Option<DeprecationWarning> {
        let r = load_record(&env, &contract)?;
        if r.status == DeprecationStatus::Active {
            return None;
        }
        let remaining_seconds = if r.status == DeprecationStatus::Deprecated {
            r.sunset_at.saturating_sub(env.ledger().timestamp())
        } else {
            0
        };
        Some(DeprecationWarning {
            status: r.status,
            reason: r.reason,
            replacement: r.replacement,
            migration_guide: r.migration_guide,
            sunset_at: r.sunset_at,
            remaining_seconds,
        })
    }

    /// Returns the replacement contract address if configured.
    pub fn get_replacement(env: Env, contract: Address) -> Option<Address> {
        load_record(&env, &contract).and_then(|r| r.replacement)
    }

    /// Returns the migration record for `(source_contract, migrator)`.
    pub fn get_migration(
        env: Env,
        source_contract: Address,
        migrator: Address,
    ) -> Option<MigrationRecord> {
        load_migration(&env, &source_contract, &migrator)
    }

    /// Returns the number of completed migrations from `source_contract`.
    pub fn get_migration_count(env: Env, source_contract: Address) -> u32 {
        env.storage()
            .persistent()
            .get(&DataKey::MigrationCount(source_contract))
            .unwrap_or(0)
    }

    /// Returns all retained announcements for `contract`.
    pub fn get_announcements(env: Env, contract: Address) -> Vec<Announcement> {
        env.storage()
            .persistent()
            .get(&DataKey::Announcements(contract))
            .unwrap_or_else(|| Vec::new(&env))
    }

    /// Returns the configured minimum notice period in seconds.
    pub fn get_min_notice_period(env: Env) -> u64 {
        env.storage()
            .instance()
            .get(&DataKey::MinNoticePeriod)
            .unwrap_or(0)
    }
}

// ---------------------------------------------------------------------------
// Internal Helpers
// ---------------------------------------------------------------------------

fn require_admin(env: &Env) -> Result<Address, DeprecationError> {
    env.storage()
        .instance()
        .get(&DataKey::Admin)
        .ok_or(DeprecationError::NotInitialized)
}

fn load_record(env: &Env, contract: &Address) -> Option<DeprecationRecord> {
    env.storage()
        .persistent()
        .get(&DataKey::Record(contract.clone()))
}

fn save_record(env: &Env, contract: &Address, record: &DeprecationRecord) {
    env.storage()
        .persistent()
        .set(&DataKey::Record(contract.clone()), record);
}

fn load_migration(
    env: &Env,
    source_contract: &Address,
    migrator: &Address,
) -> Option<MigrationRecord> {
    env.storage()
        .persistent()
        .get(&DataKey::Migration(source_contract.clone(), migrator.clone()))
}

fn save_migration(
    env: &Env,
    source_contract: &Address,
    migrator: &Address,
    migration: &MigrationRecord,
) {
    env.storage().persistent().set(
        &DataKey::Migration(source_contract.clone(), migrator.clone()),
        migration,
    );
}

fn increment_migration_count(env: &Env, source_contract: &Address) {
    let key = DataKey::MigrationCount(source_contract.clone());
    let current: u32 = env.storage().persistent().get(&key).unwrap_or(0);
    env.storage()
        .persistent()
        .set(&key, &current.saturating_add(1));
}

fn push_announcement(
    env: &Env,
    contract: &Address,
    kind: Symbol,
    message: String,
    timestamp: u64,
) -> Announcement {
    let next_id: u64 = env
        .storage()
        .instance()
        .get::<_, u64>(&DataKey::AnnouncementCounter)
        .unwrap_or(0)
        .saturating_add(1);
    env.storage()
        .instance()
        .set(&DataKey::AnnouncementCounter, &next_id);

    let ann = Announcement {
        id: next_id,
        contract: contract.clone(),
        kind,
        message,
        timestamp,
    };

    let key = DataKey::Announcements(contract.clone());
    let mut list: Vec<Announcement> = env
        .storage()
        .persistent()
        .get(&key)
        .unwrap_or_else(|| Vec::new(env));
    if list.len() >= MAX_ANNOUNCEMENTS_PER_CONTRACT {
        list.remove(0);
    }
    list.push_back(ann.clone());
    env.storage().persistent().set(&key, &list);

    ann
}

#[allow(deprecated)]
fn emit_event(env: &Env, topic: Symbol, contract: &Address, timestamp_or_sunset: u64) {
    env.events().publish(
        (symbol_short!("deprec"), topic, contract.clone()),
        timestamp_or_sunset,
    );
}

// ---------------------------------------------------------------------------
// Tests (7 focused tests matching Acceptance Criteria)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::{
        testutils::{Address as _, Events, Ledger},
        Env, String,
    };

    fn setup<'a>() -> (Env, ContractDeprecationClient<'a>, Address) {
        let env = Env::default();
        env.mock_all_auths();
        env.ledger().with_mut(|li| li.timestamp = 1_000);
        let contract_id = env.register(ContractDeprecation, ());
        let client = ContractDeprecationClient::new(&env, &contract_id);
        let admin = Address::generate(&env);
        client.initialize(&admin, &86_400);
        (env, client, admin)
    }

    #[test]
    fn test_initialize_and_clear_deprecation_marking() {
        let (env, client, _admin) = setup();
        let target = Address::generate(&env);
        let replacement = Address::generate(&env);

        assert_eq!(client.get_status(&target), DeprecationStatus::Active);
        assert!(!client.is_deprecated(&target));
        assert!(client.get_deprecation_warning(&target).is_none());

        // Self-replacement is rejected.
        let self_rep = client.try_deprecate_contract(
            &target,
            &String::from_str(&env, "Legacy v1"),
            &Some(target.clone()),
            &String::from_str(&env, "https://docs.example/migrate"),
            &100_000,
        );
        assert_eq!(self_rep, Err(Ok(DeprecationError::InvalidReplacement)));

        // Valid deprecation marking.
        let rec = client.deprecate_contract(
            &target,
            &String::from_str(&env, "Superseded by v2"),
            &Some(replacement.clone()),
            &String::from_str(&env, "https://docs.example/v2-migration"),
            &100_000,
        );
        assert_eq!(rec.status, DeprecationStatus::Deprecated);
        assert_eq!(rec.deprecated_at, 1_000);
        assert_eq!(rec.sunset_at, 100_000);
        assert!(client.is_deprecated(&target));
        assert!(!client.is_removed(&target));

        let warning = client.get_deprecation_warning(&target).unwrap();
        assert_eq!(warning.replacement, Some(replacement));
        assert_eq!(warning.remaining_seconds, 99_000);

        // Duplicate deprecation is rejected.
        let dup = client.try_deprecate_contract(
            &target,
            &String::from_str(&env, "Again"),
            &None,
            &String::from_str(&env, ""),
            &200_000,
        );
        assert_eq!(dup, Err(Ok(DeprecationError::AlreadyDeprecated)));
    }

    #[test]
    fn test_removal_timeline_enforcement_and_extension() {
        let (env, client, _admin) = setup();
        let target = Address::generate(&env);

        // Sunset earlier than now + min_notice_period (1_000 + 86_400 = 87_400) fails.
        let too_soon = client.try_deprecate_contract(
            &target,
            &String::from_str(&env, "Too soon"),
            &None,
            &String::from_str(&env, "guide"),
            &50_000,
        );
        assert_eq!(too_soon, Err(Ok(DeprecationError::NoticePeriodTooShort)));

        client.deprecate_contract(
            &target,
            &String::from_str(&env, "Scheduled sunset"),
            &None,
            &String::from_str(&env, "guide"),
            &90_000,
        );

        // Cannot finalize removal before sunset_at.
        assert!(!client.can_remove(&target));
        let early = client.try_finalize_removal(&target);
        assert_eq!(early, Err(Ok(DeprecationError::TimelineNotReached)));

        // Cannot shorten timeline.
        let shorten = client.try_extend_timeline(&target, &89_000);
        assert_eq!(
            shorten,
            Err(Ok(DeprecationError::InvalidTimelineExtension))
        );

        // Extend timeline to 120_000.
        let extended = client.extend_timeline(&target, &120_000);
        assert_eq!(extended.sunset_at, 120_000);

        // Advance ledger to sunset_at and finalize removal.
        env.ledger().with_mut(|li| li.timestamp = 120_000);
        assert!(client.can_remove(&target));
        let removed = client.finalize_removal(&target);
        assert_eq!(removed.status, DeprecationStatus::Removed);
        assert_eq!(removed.removed_at, Some(120_000));
        assert!(client.is_removed(&target));
        assert!(!client.is_deprecated(&target));
        assert_eq!(client.remaining_notice_seconds(&target), 0);
    }

    #[test]
    fn test_migration_workflow_and_replacement_tracking() {
        let (env, client, _admin) = setup();
        let source = Address::generate(&env);
        let v2 = Address::generate(&env);
        let migrator = Address::generate(&env);

        // Cannot migrate an active (non-deprecated) contract.
        let active_err = client.try_start_migration(
            &source,
            &migrator,
            &String::from_str(&env, "init"),
        );
        assert_eq!(active_err, Err(Ok(DeprecationError::NotDeprecated)));

        // Deprecate without replacement first, then attach replacement.
        client.deprecate_contract(
            &source,
            &String::from_str(&env, "Moving to v2"),
            &None,
            &String::from_str(&env, "pending"),
            &100_000,
        );
        let no_rep = client.try_start_migration(
            &source,
            &migrator,
            &String::from_str(&env, "attempt"),
        );
        assert_eq!(
            no_rep,
            Err(Ok(DeprecationError::NoReplacementConfigured))
        );

        client.set_replacement(
            &source,
            &v2,
            &String::from_str(&env, "https://docs.example/v2"),
        );
        assert_eq!(client.get_replacement(&source), Some(v2.clone()));

        let started = client.start_migration(
            &source,
            &migrator,
            &String::from_str(&env, "Exported state"),
        );
        assert_eq!(started.status, MigrationStatus::InProgress);
        assert_eq!(started.target_contract, v2);
        assert_eq!(client.get_migration_count(&source), 0);

        env.ledger().with_mut(|li| li.timestamp = 2_500);
        let done = client.complete_migration(
            &source,
            &migrator,
            &String::from_str(&env, "Imported into v2"),
        );
        assert_eq!(done.status, MigrationStatus::Completed);
        assert_eq!(done.completed_at, Some(2_500));
        assert_eq!(client.get_migration_count(&source), 1);

        // Duplicate completion is rejected.
        let dup = client.try_complete_migration(
            &source,
            &migrator,
            &String::from_str(&env, "Retry"),
        );
        assert_eq!(
            dup,
            Err(Ok(DeprecationError::MigrationAlreadyCompleted))
        );
    }

    #[test]
    fn test_cancel_deprecation_restores_active_state() {
        let (env, client, _admin) = setup();
        let target = Address::generate(&env);

        client.deprecate_contract(
            &target,
            &String::from_str(&env, "Temporary notice"),
            &None,
            &String::from_str(&env, "guide"),
            &100_000,
        );
        assert!(client.is_deprecated(&target));

        client.cancel_deprecation(&target);
        assert_eq!(client.get_status(&target), DeprecationStatus::Active);
        assert!(!client.is_deprecated(&target));
        assert!(client.get_deprecation_warning(&target).is_none());

        // Cancelling an already-active contract fails.
        let already_active = client.try_cancel_deprecation(&target);
        assert_eq!(already_active, Err(Ok(DeprecationError::NotDeprecated)));
    }

    #[test]
    fn test_communication_announcements_and_events() {
        let (env, client, _admin) = setup();
        let target = Address::generate(&env);

        client.deprecate_contract(
            &target,
            &String::from_str(&env, "v1 sunsetting"),
            &None,
            &String::from_str(&env, "https://docs.example/v2"),
            &100_000,
        );
        client.publish_notice(
            &target,
            &String::from_str(&env, "Final 48h reminder for integrators"),
        );
        client.extend_timeline(&target, &150_000);
        // Verify Soroban event was emitted for the extend_timeline invocation.
        assert_eq!(env.events().all().events().len(), 1);

        let anns = client.get_announcements(&target);
        assert_eq!(anns.len(), 3);
        assert_eq!(anns.get(0).unwrap().kind, symbol_short!("deprec"));
        assert_eq!(anns.get(1).unwrap().kind, symbol_short!("notice"));
        assert_eq!(anns.get(2).unwrap().kind, symbol_short!("extend"));
    }

    #[test]
    fn test_authorization_and_initialization_guards() {
        let env = Env::default();
        let contract_id = env.register(ContractDeprecation, ());
        let client = ContractDeprecationClient::new(&env, &contract_id);
        let target = Address::generate(&env);

        // Calling before initialize returns NotInitialized.
        let uninit = client.try_deprecate_contract(
            &target,
            &String::from_str(&env, "reason"),
            &None,
            &String::from_str(&env, "guide"),
            &100_000,
        );
        assert_eq!(uninit, Err(Ok(DeprecationError::NotInitialized)));

        env.mock_all_auths();
        let admin = Address::generate(&env);
        client.initialize(&admin, &3_600);
        assert_eq!(client.get_min_notice_period(), 3_600);

        // Re-initializing returns AlreadyInitialized.
        let reinit = client.try_initialize(&admin, &7_200);
        assert_eq!(reinit, Err(Ok(DeprecationError::AlreadyInitialized)));
    }

    #[test]
    fn test_multi_contract_isolation_and_remaining_time() {
        let (env, client, _admin) = setup();
        let c1 = Address::generate(&env);
        let c2 = Address::generate(&env);

        client.deprecate_contract(
            &c1,
            &String::from_str(&env, "c1 deprecated"),
            &None,
            &String::from_str(&env, "guide1"),
            &100_000,
        );
        client.deprecate_contract(
            &c2,
            &String::from_str(&env, "c2 deprecated"),
            &None,
            &String::from_str(&env, "guide2"),
            &200_000,
        );

        env.ledger().with_mut(|li| li.timestamp = 100_000);
        assert!(client.can_remove(&c1));
        assert!(!client.can_remove(&c2));
        assert_eq!(client.remaining_notice_seconds(&c1), 0);
        assert_eq!(client.remaining_notice_seconds(&c2), 100_000);

        client.finalize_removal(&c1);
        assert!(client.is_removed(&c1));
        assert!(client.is_deprecated(&c2));
    }
}
