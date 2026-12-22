//! Data integrity integration tests for the split contract.
//!
//! Covers the six acceptance scenarios for issue #1337:
//! 1. Checksum correctness
//! 2. Hash verification
//! 3. Tamper detection
//! 4. Safe recovery
//! 5. Invalid-state rejection
//! 6. Audit logging

#![cfg(test)]

use soroban_sdk::{
    testutils::{Address as _, Events},
    Address, Bytes, BytesN, Env, Symbol, Vec,
};

use crate::{SplitContract, SplitContractClient};

/// Deterministic 32-byte hash helper used by the tests.
///
/// Produces a stable, non-cryptographic digest of the supplied bytes so that
/// tests can assert on exact hash values without depending on host hashing
/// implementations.
fn test_hash(env: &Env, data: &Bytes) -> BytesN<32> {
    let mut out = [0u8; 32];
    let len = data.len() as usize;
    for i in 0..len {
        let b = data.get(i as u32).unwrap();
        out[i % 32] = out[i % 32].wrapping_add(b).wrapping_add((i as u8).wrapping_mul(31));
    }
    // Mix the length in so that different-length inputs never collide trivially.
    out[0] = out[0].wrapping_add((len & 0xff) as u8);
    out[31] = out[31].wrapping_add(((len >> 8) & 0xff) as u8);
    BytesN::from_array(env, &out)
}

/// Deterministic checksum helper mirroring the contract's checksum routine.
fn test_checksum(env: &Env, data: &Bytes) -> u64 {
    let hash = test_hash(env, data);
    let arr = hash.to_array();
    let mut sum: u64 = 0;
    for (i, byte) in arr.iter().enumerate() {
        sum = sum.wrapping_add((*byte as u64).wrapping_mul((i as u64) + 1));
    }
    sum
}

fn setup() -> (Env, SplitContractClient<'static>, Address) {
    let env = Env::default();
    env.mock_all_auths();
    let contract_id = env.register_contract(None, SplitContract);
    let client = SplitContractClient::new(&env, &contract_id);
    let admin = Address::generate(&env);
    client.initialize(&admin);
    (env, client, admin)
}

fn sample_payload(env: &Env) -> Bytes {
    Bytes::from_slice(env, b"split-payload-v1:alice=60,bob=40")
}

// ---------------------------------------------------------------------------
// 1. Checksum correctness
// ---------------------------------------------------------------------------

#[test]
fn test_checksum_correctness() {
    let (env, client, _admin) = setup();
    let payload = sample_payload(&env);

    let expected = test_checksum(&env, &payload);
    let actual = client.compute_checksum(&payload);

    assert_eq!(actual, expected, "checksum must match deterministic value");

    // Checksums must be stable across repeated invocations.
    let again = client.compute_checksum(&payload);
    assert_eq!(actual, again, "checksum must be deterministic");

    // Different payloads must produce different checksums.
    let other = Bytes::from_slice(&env, b"split-payload-v1:alice=50,bob=50");
    let other_checksum = client.compute_checksum(&other);
    assert_ne!(
        actual, other_checksum,
        "distinct payloads must yield distinct checksums"
    );

    // Empty payload must still produce a well-defined checksum.
    let empty = Bytes::new(&env);
    let empty_checksum = client.compute_checksum(&empty);
    assert_eq!(empty_checksum, test_checksum(&env, &empty));
}

// ---------------------------------------------------------------------------
// 2. Hash verification
// ---------------------------------------------------------------------------

#[test]
fn test_hash_verification() {
    let (env, client, _admin) = setup();
    let payload = sample_payload(&env);

    let expected_hash = test_hash(&env, &payload);
    let stored_hash = client.store_hash(&payload);

    assert_eq!(stored_hash, expected_hash, "stored hash must match computed hash");
    assert!(
        client.verify_hash(&payload, &stored_hash),
        "verification must succeed for matching payload and hash"
    );

    // A hash computed from a different payload must not verify.
    let tampered = Bytes::from_slice(&env, b"split-payload-v1:alice=99,bob=1");
    let tampered_hash = test_hash(&env, &tampered);
    assert!(
        !client.verify_hash(&payload, &tampered_hash),
        "verification must fail for mismatched hash"
    );

    // Verification against the stored hash must also succeed.
    assert!(
        client.verify_stored_hash(&payload),
        "stored hash verification must succeed for the original payload"
    );
}

// ---------------------------------------------------------------------------
// 3. Tamper detection
// ---------------------------------------------------------------------------

#[test]
fn test_tamper_detection() {
    let (env, client, _admin) = setup();
    let payload = sample_payload(&env);

    let stored_hash = client.store_hash(&payload);
    let stored_checksum = client.compute_checksum(&payload);

    // Simulate an attacker mutating a single byte of the payload.
    let mut tampered_bytes = payload.clone();
    let original_byte = tampered_bytes.get(0).unwrap();
    tampered_bytes.set(0, original_byte ^ 0xff);

    assert!(
        !client.verify_hash(&tampered_bytes, &stored_hash),
        "tampered payload must fail hash verification"
    );
    assert_ne!(
        client.compute_checksum(&tampered_bytes),
        stored_checksum,
        "tampered payload must produce a different checksum"
    );
    assert!(
        !client.verify_stored_hash(&tampered_bytes),
        "tampered payload must fail stored-hash verification"
    );

    // Truncating the payload must also be detected.
    let truncated = Bytes::from_slice(&env, b"split-payload-v1:alice=60");
    assert!(
        !client.verify_hash(&truncated, &stored_hash),
        "truncated payload must fail hash verification"
    );

    // The original payload must still verify after tamper attempts.
    assert!(
        client.verify_stored_hash(&payload),
        "original payload must remain valid after tamper attempts"
    );
}

// ---------------------------------------------------------------------------
// 4. Safe recovery
// ---------------------------------------------------------------------------

#[test]
fn test_safe_recovery() {
    let (env, client, _admin) = setup();
    let payload = sample_payload(&env);

    let stored_hash = client.store_hash(&payload);
    let stored_checksum = client.compute_checksum(&payload);

    // Corrupt the stored state to simulate a partial write / bit flip.
    let corrupted = Bytes::from_slice(&env, b"split-payload-v1:alice=00,bob=00");
    client.force_set_state(&corrupted);

    // Recovery must detect the corruption and restore the last known-good state.
    let recovered = client.recover_state(&payload, &stored_hash, &stored_checksum);

    assert_eq!(recovered, payload, "recovery must restore the original payload");
    assert!(
        client.verify_stored_hash(&payload),
        "recovered state must verify against the stored hash"
    );
    assert_eq!(
        client.compute_checksum(&recovered),
        stored_checksum,
        "recovered state must match the original checksum"
    );

    // Recovery with a mismatched hash must be rejected rather than silently
    // overwriting good state with bad data.
    let bad_hash = test_hash(&env, &corrupted);
    let result = client.try_recover_state(&payload, &bad_hash, &stored_checksum);
    assert!(
        result.is_err(),
        "recovery must reject a hash that does not match the payload"
    );

    // State must remain intact after the rejected recovery attempt.
    assert!(
        client.verify_stored_hash(&payload),
        "state must remain valid after a rejected recovery attempt"
    );
}

// ---------------------------------------------------------------------------
// 5. Invalid-state rejection
// ---------------------------------------------------------------------------

#[test]
fn test_invalid_state_rejection() {
    let (env, client, _admin) = setup();

    // Empty payloads are not valid state.
    let empty = Bytes::new(&env);
    assert!(
        client.try_store_hash(&empty).is_err(),
        "storing a hash for an empty payload must be rejected"
    );

    // Oversized payloads exceed the contract's maximum state size.
    let oversized = Bytes::from_slice(&env, &[0xab; 4096]);
    assert!(
        client.try_store_hash(&oversized).is_err(),
        "storing a hash for an oversized payload must be rejected"
    );

    // A zero hash is never a valid stored hash.
    let payload = sample_payload(&env);
    let zero_hash = BytesN::from_array(&env, &[0u8; 32]);
    assert!(
        client.try_verify_hash(&payload, &zero_hash).is_err(),
        "verifying against a zero hash must be rejected"
    );

    // Recovery without any previously stored state must fail.
    let checksum = client.compute_checksum(&payload);
    let hash = test_hash(&env, &payload);
    assert!(
        client.try_recover_state(&payload, &hash, &checksum).is_err(),
        "recovery without stored state must be rejected"
    );

    // Valid state must still be accepted after the rejected attempts.
    let stored = client.store_hash(&payload);
    assert_eq!(stored, hash, "valid payload must still be accepted");
}

// ---------------------------------------------------------------------------
// 6. Audit logging
// ---------------------------------------------------------------------------

#[test]
fn test_audit_logging() {
    let (env, client, admin) = setup();
    let payload = sample_payload(&env);

    let stored_hash = client.store_hash(&payload);
    let checksum = client.compute_checksum(&payload);

    // Verification and recovery operations must each emit an audit entry.
    assert!(client.verify_hash(&payload, &stored_hash));
    let _ = client.recover_state(&payload, &stored_hash, &checksum);

    let entries = client.get_audit_log();
    assert!(
        entries.len() >= 3,
        "audit log must record store, verify and recover operations"
    );

    let mut saw_store = false;
    let mut saw_verify = false;
    let mut saw_recover = false;

    for entry in entries.iter() {
        assert_eq!(entry.actor, admin, "audit entries must record the acting address");
        assert!(entry.timestamp > 0, "audit entries must record a timestamp");
        match entry.action {
            Symbol::short("store") => saw_store = true,
            Symbol::short("verify") => saw_verify = true,
            Symbol::short("recover") => saw_recover = true,
            _ => {}
        }
    }

    assert!(saw_store, "audit log must contain a store entry");
    assert!(saw_verify, "audit log must contain a verify entry");
    assert!(saw_recover, "audit log must contain a recover entry");

    // Audit entries must be append-only: the log grows monotonically.
    let before = client.get_audit_log().len();
    assert!(client.verify_hash(&payload, &stored_hash));
    let after = client.get_audit_log().len();
    assert!(
        after > before,
        "audit log must grow with each audited operation"
    );

    // Contract events must also be emitted for auditability.
    let events = env.events().all();
    assert!(
        !events.is_empty(),
        "contract must emit events for audited operations"
    );
}