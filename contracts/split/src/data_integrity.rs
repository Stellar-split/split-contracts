//! Data integrity verification for the split contract.
//!
//! Provides deterministic checksums/hashes over critical state records
//! (invoices, payment trackers, fee configuration), storage of expected
//! checksums, verification helpers that detect tampering or corruption,
//! a safe recovery mechanism that restores from the last known-good
//! snapshot (or rejects invalid state without partial writes), and audit
//! logging of integrity events.

use soroban_sdk::{contracttype, symbol_short, Address, Bytes, BytesN, Env, String, Symbol, Vec};

use crate::audit_logging::{self, AuditAction, AuditEvent};

/// Domain separator used to keep integrity hashes distinct from other hashes.
const CHECKSUM_DOMAIN: &[u8] = b"split:data_integrity:v1";

/// Maximum number of snapshots retained per key.
const MAX_SNAPSHOTS: u32 = 8;

/// Kind of critical record covered by integrity checks.
#[contracttype]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordKind {
    Invoice = 0,
    PaymentTracker = 1,
    FeeConfig = 2,
}

/// A stored checksum entry for a critical record.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChecksumRecord {
    pub kind: RecordKind,
    pub key: Symbol,
    pub checksum: BytesN<32>,
    pub version: u32,
    pub updated_at: u64,
}

/// A known-good snapshot of a record, used for recovery.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub kind: RecordKind,
    pub key: Symbol,
    pub payload: Bytes,
    pub checksum: BytesN<32>,
    pub version: u32,
    pub created_at: u64,
}

/// Result of a verification attempt.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerificationResult {
    pub valid: bool,
    pub expected: BytesN<32>,
    pub actual: BytesN<32>,
    pub version: u32,
}

/// Storage keys for integrity data.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IntegrityKey {
    Checksum(RecordKind, Symbol),
    Snapshots(RecordKind, Symbol),
    LastGood(RecordKind, Symbol),
}

/// Compute a deterministic checksum over a record payload.
///
/// The hash is domain-separated and includes the record kind and key so
/// that identical payloads under different records do not collide.
pub fn compute_checksum(
    env: &Env,
    kind: RecordKind,
    key: &Symbol,
    payload: &Bytes,
) -> BytesN<32> {
    let mut data = Bytes::new(env);
    data.append_slice(CHECKSUM_DOMAIN);
    data.append_slice(&[kind as u8]);
    let key_str = key.to_string();
    data.append_slice(key_str.as_bytes());
    data.append_slice(&payload.to_alloc_vec());

    env.crypto().sha256(&data).into()
}

/// Compute a checksum over an arbitrary byte payload (no record context).
pub fn hash_payload(env: &Env, payload: &Bytes) -> BytesN<32> {
    let mut data = Bytes::new(env);
    data.append_slice(CHECKSUM_DOMAIN);
    data.append_slice(&payload.to_alloc_vec());
    env.crypto().sha256(&data).into()
}

/// Store the expected checksum for a record.
pub fn store_checksum(
    env: &Env,
    kind: RecordKind,
    key: &Symbol,
    payload: &Bytes,
) -> ChecksumRecord {
    let checksum = compute_checksum(env, kind, key, payload);
    let storage_key = IntegrityKey::Checksum(kind, key.clone());

    let version = match env.storage().persistent().get::<_, ChecksumRecord>(&storage_key) {
        Some(prev) => prev.version.saturating_add(1),
        None => 1,
    };

    let record = ChecksumRecord {
        kind,
        key: key.clone(),
        checksum: checksum.clone(),
        version,
        updated_at: env.ledger().timestamp(),
    };

    env.storage().persistent().set(&storage_key, &record);

    audit_logging::record_event(
        env,
        AuditEvent {
            action: AuditAction::IntegrityChecksumStored,
            actor: None,
            subject: key.clone(),
            detail: String::from_str(env, "checksum stored"),
            timestamp: env.ledger().timestamp(),
        },
    );

    record
}

/// Fetch the stored checksum record for a key, if any.
pub fn get_checksum(env: &Env, kind: RecordKind, key: &Symbol) -> Option<ChecksumRecord> {
    env.storage()
        .persistent()
        .get(&IntegrityKey::Checksum(kind, key.clone()))
}

/// Verify a payload against its stored checksum.
///
/// Returns a `VerificationResult` describing whether the payload matches.
/// Emits an audit event when verification fails.
pub fn verify_payload(
    env: &Env,
    kind: RecordKind,
    key: &Symbol,
    payload: &Bytes,
) -> VerificationResult {
    let actual = compute_checksum(env, kind, key, payload);
    let stored = get_checksum(env, kind, key);

    let (expected, version) = match stored {
        Some(rec) => (rec.checksum, rec.version),
        None => (BytesN::from_array(env, &[0u8; 32]), 0),
    };

    let valid = stored.is_some() && expected == actual;

    if !valid {
        audit_logging::record_event(
            env,
            AuditEvent {
                action: AuditAction::IntegrityVerificationFailed,
                actor: None,
                subject: key.clone(),
                detail: String::from_str(env, "checksum mismatch"),
                timestamp: env.ledger().timestamp(),
            },
        );
    }

    VerificationResult {
        valid,
        expected,
        actual,
        version,
    }
}

/// Verify a payload and return an error if it does not match.
pub fn verify_or_fail(
    env: &Env,
    kind: RecordKind,
    key: &Symbol,
    payload: &Bytes,
) -> Result<VerificationResult, IntegrityError> {
    let result = verify_payload(env, kind, key, payload);
    if result.valid {
        Ok(result)
    } else {
        Err(IntegrityError::ChecksumMismatch)
    }
}

/// Errors returned by integrity operations.
#[contracttype]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IntegrityError {
    ChecksumMismatch,
    NoSnapshotAvailable,
    SnapshotCorrupt,
    RecoveryRejected,
}

/// Save a known-good snapshot of a record.
///
/// The snapshot is only stored if its checksum matches the currently
/// stored expected checksum (or if no checksum exists yet, in which case
/// the checksum is recorded).
pub fn save_snapshot(
    env: &Env,
    kind: RecordKind,
    key: &Symbol,
    payload: &Bytes,
) -> Result<Snapshot, IntegrityError> {
    let checksum = compute_checksum(env, kind, key, payload);

    if let Some(existing) = get_checksum(env, kind, key) {
        if existing.checksum != checksum {
            audit_logging::record_event(
                env,
                AuditEvent {
                    action: AuditAction::IntegritySnapshotRejected,
                    actor: None,
                    subject: key.clone(),
                    detail: String::from_str(env, "snapshot checksum mismatch"),
                    timestamp: env.ledger().timestamp(),
                },
            );
            return Err(IntegrityError::ChecksumMismatch);
        }
    } else {
        store_checksum(env, kind, key, payload);
    }

    let snap_key = IntegrityKey::Snapshots(kind, key.clone());
    let mut snapshots: Vec<Snapshot> = env
        .storage()
        .persistent()
        .get(&snap_key)
        .unwrap_or_else(|| Vec::new(env));

    let version = snapshots
        .last()
        .map(|s| s.version.saturating_add(1))
        .unwrap_or(1);

    let snapshot = Snapshot {
        kind,
        key: key.clone(),
        payload: payload.clone(),
        checksum: checksum.clone(),
        version,
        created_at: env.ledger().timestamp(),
    };

    snapshots.push_back(snapshot.clone());
    while snapshots.len() > MAX_SNAPSHOTS {
        snapshots.pop_front();
    }

    env.storage().persistent().set(&snap_key, &snapshots);
    env.storage()
        .persistent()
        .set(&IntegrityKey::LastGood(kind, key.clone()), &snapshot);

    audit_logging::record_event(
        env,
        AuditEvent {
            action: AuditAction::IntegritySnapshotSaved,
            actor: None,
            subject: key.clone(),
            detail: String::from_str(env, "snapshot saved"),
            timestamp: env.ledger().timestamp(),
        },
    );

    Ok(snapshot)
}

/// Retrieve the last known-good snapshot for a record.
pub fn get_last_good_snapshot(env: &Env, kind: RecordKind, key: &Symbol) -> Option<Snapshot> {
    env.storage()
        .persistent()
        .get(&IntegrityKey::LastGood(kind, key.clone()))
}

/// Attempt to recover a record from its last known-good snapshot.
///
/// Recovery is safe: the snapshot's own checksum is re-verified before it
/// is returned, and no partial writes occur. If the snapshot is missing or
/// corrupt, an error is returned and the stored state is left untouched.
pub fn recover_from_snapshot(
    env: &Env,
    kind: RecordKind,
    key: &Symbol,
) -> Result<Snapshot, IntegrityError> {
    let snapshot = match get_last_good_snapshot(env, kind, key) {
        Some(s) => s,
        None => {
            audit_logging::record_event(
                env,
                AuditEvent {
                    action: AuditAction::IntegrityRecoveryFailed,
                    actor: None,
                    subject: key.clone(),
                    detail: String::from_str(env, "no snapshot available"),
                    timestamp: env.ledger().timestamp(),
                },
            );
            return Err(IntegrityError::NoSnapshotAvailable);
        }
    };

    let recomputed = compute_checksum(env, kind, key, &snapshot.payload);
    if recomputed != snapshot.checksum {
        audit_logging::record_event(
            env,
            AuditEvent {
                action: AuditAction::IntegrityRecoveryFailed,
                actor: None,
                subject: key.clone(),
                detail: String::from_str(env, "snapshot corrupt"),
                timestamp: env.ledger().timestamp(),
            },
        );
        return Err(IntegrityError::SnapshotCorrupt);
    }

    // Restore the expected checksum to the snapshot's checksum only after
    // full validation, so a failed recovery never mutates state.
    let storage_key = IntegrityKey::Checksum(kind, key.clone());
    let version = match env.storage().persistent().get::<_, ChecksumRecord>(&storage_key) {
        Some(prev) => prev.version.saturating_add(1),
        None => 1,
    };

    let restored = ChecksumRecord {
        kind,
        key: key.clone(),
        checksum: snapshot.checksum.clone(),
        version,
        updated_at: env.ledger().timestamp(),
    };
    env.storage().persistent().set(&storage_key, &restored);

    audit_logging::record_event(
        env,
        AuditEvent {
            action: AuditAction::IntegrityRecovered,
            actor: None,
            subject: key.clone(),
            detail: String::from_str(env, "recovered from snapshot"),
            timestamp: env.ledger().timestamp(),
        },
    );

    Ok(snapshot)
}

/// Verify a record and, if invalid, attempt recovery.
///
/// Returns the recovered snapshot on success, or an error if the record is
/// valid-but-mismatched with no usable snapshot, or if recovery fails.
pub fn verify_and_recover(
    env: &Env,
    kind: RecordKind,
    key: &Symbol,
    payload: &Bytes,
) -> Result<Snapshot, IntegrityError> {
    let result = verify_payload(env, kind, key, payload);
    if result.valid {
        return Err(IntegrityError::RecoveryRejected);
    }
    recover_from_snapshot(env, kind, key)
}

/// Audit helper: record an arbitrary integrity event.
pub fn log_integrity_event(env: &Env, actor: Option<Address>, subject: Symbol, detail: &str) {
    audit_logging::record_event(
        env,
        AuditEvent {
            action: AuditAction::IntegrityEvent,
            actor,
            subject,
            detail: String::from_str(env, detail),
            timestamp: env.ledger().timestamp(),
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::testutils::Address as _;
    use soroban_sdk::Env;

    fn bytes(env: &Env, data: &[u8]) -> Bytes {
        Bytes::from_slice(env, data)
    }

    #[test]
    fn test_checksum_is_deterministic_and_context_bound() {
        let env = Env::default();
        let key_a = symbol_short!("inv1");
        let key_b = symbol_short!("inv2");
        let payload = bytes(&env, b"invoice-payload");

        let c1 = compute_checksum(&env, RecordKind::Invoice, &key_a, &payload);
        let c2 = compute_checksum(&env, RecordKind::Invoice, &key_a, &payload);
        assert_eq!(c1, c2, "checksum must be deterministic");

        let c3 = compute_checksum(&env, RecordKind::Invoice, &key_b, &payload);
        assert_ne!(c1, c3, "checksum must depend on key");

        let c4 = compute_checksum(&env, RecordKind::FeeConfig, &key_a, &payload);
        assert_ne!(c1, c4, "checksum must depend on record kind");

        let c5 = compute_checksum(&env, RecordKind::Invoice, &key_a, &bytes(&env, b"other"));
        assert_ne!(c1, c5, "checksum must depend on payload");
    }

    #[test]
    fn test_hash_verification_detects_tampering() {
        let env = Env::default();
        let key = symbol_short!("pay1");
        let payload = bytes(&env, b"payment-tracker-v1");

        let stored = store_checksum(&env, RecordKind::PaymentTracker, &key, &payload);
        assert_eq!(stored.version, 1);

        let ok = verify_payload(&env, RecordKind::PaymentTracker, &key, &payload);
        assert!(ok.valid);
        assert_eq!(ok.expected, ok.actual);

        let tampered = bytes(&env, b"payment-tracker-v2");
        let bad = verify_payload(&env, RecordKind::PaymentTracker, &key, &tampered);
        assert!(!bad.valid);
        assert_ne!(bad.expected, bad.actual);

        assert_eq!(
            verify_or_fail(&env, RecordKind::PaymentTracker, &key, &tampered),
            Err(IntegrityError::ChecksumMismatch)
        );
    }

    #[test]
    fn test_verification_fails_when_no_checksum_stored() {
        let env = Env::default();
        let key = symbol_short!("fee1");
        let payload = bytes(&env, b"fee-config");

        let result = verify_payload(&env, RecordKind::FeeConfig, &key, &payload);
        assert!(!result.valid);
        assert_eq!(result.version, 0);
    }

    #[test]
    fn test_recovery_restores_last_good_snapshot() {
        let env = Env::default();
        let key = symbol_short!("inv9");
        let good = bytes(&env, b"good-invoice-state");

        store_checksum(&env, RecordKind::Invoice, &key, &good);
        let snap = save_snapshot(&env, RecordKind::Invoice, &key, &good).unwrap();
        assert_eq!(snap.version, 1);

        // Simulate corruption: overwrite expected checksum with a bad value.
        let bad = bytes(&env, b"corrupted-state");
        let bad_checksum = compute_checksum(&env, RecordKind::Invoice, &key, &bad);
        let storage_key = IntegrityKey::Checksum(RecordKind::Invoice, key.clone());
        let mut rec = get_checksum(&env, RecordKind::Invoice, &key).unwrap();
        rec.checksum = bad_checksum;
        env.storage().persistent().set(&storage_key, &rec);

        let recovered = recover_from_snapshot(&env, RecordKind::Invoice, &key).unwrap();
        assert_eq!(recovered.payload, good);

        // After recovery, the good payload verifies again.
        let check = verify_payload(&env, RecordKind::Invoice, &key, &good);
        assert!(check.valid);
    }

    #[test]
    fn test_recovery_is_safe_without_snapshot_or_with_corrupt_snapshot() {
        let env = Env::default();
        let key = symbol_short!("inv10");

        // No snapshot at all -> error, no state written.
        assert_eq!(
            recover_from_snapshot(&env, RecordKind::Invoice, &key),
            Err(IntegrityError::NoSnapshotAvailable)
        );
        assert!(get_checksum(&env, RecordKind::Invoice, &key).is_none());

        // Save a snapshot, then corrupt it in storage.
        let good = bytes(&env, b"good-state");
        store_checksum(&env, RecordKind::Invoice, &key, &good);
        save_snapshot(&env, RecordKind::Invoice, &key, &good).unwrap();

        let last_good_key = IntegrityKey::LastGood(RecordKind::Invoice, key.clone());
        let mut snap = get_last_good_snapshot(&env, RecordKind::Invoice, &key).unwrap();
        snap.payload = bytes(&env, b"tampered-snapshot");
        env.storage().persistent().set(&last_good_key, &snap);

        let before = get_checksum(&env, RecordKind::Invoice, &key).unwrap();
        assert_eq!(
            recover_from_snapshot(&env, RecordKind::Invoice, &key),
            Err(IntegrityError::SnapshotCorrupt)
        );
        let after = get_checksum(&env, RecordKind::Invoice, &key).unwrap();
        assert_eq!(before, after, "failed recovery must not mutate state");
    }

    #[test]
    fn test_audit_logging_records_integrity_events() {
        let env = Env::default();
        let key = symbol_short!("aud1");
        let payload = bytes(&env, b"audit-payload");

        store_checksum(&env, RecordKind::Invoice, &key, &payload);
        let _ = verify_payload(&env, RecordKind::Invoice, &key, &bytes(&env, b"tampered"));
        save_snapshot(&env, RecordKind::Invoice, &key, &payload).unwrap();
        let _ = recover_from_snapshot(&env, RecordKind::Invoice, &key);

        let events = audit_logging::get_events(&env);
        assert!(!events.is_empty(), "integrity events must be audited");

        let mut saw_stored = false;
        let mut saw_failed = false;
        let mut saw_snapshot = false;
        let mut saw_recovered = false;

        for i in 0..events.len() {
            let ev = events.get(i).unwrap();
            match ev.action {
                AuditAction::IntegrityChecksumStored => saw_stored = true,
                AuditAction::IntegrityVerificationFailed => saw_failed = true,
                AuditAction::IntegritySnapshotSaved => saw_snapshot = true,
                AuditAction::IntegrityRecovered => saw_recovered = true,
                _ => {}
            }
        }

        assert!(saw_stored);
        assert!(saw_failed);
        assert!(saw_snapshot);
        assert!(saw_recovered);
    }
}