//! Issue #1333: Add signature verification.
//!
//! Extends the basic [`SignerRegistry`] and `check_threshold` helpers in
//! `signature_verification.rs` with:
//!
//! - Persistent storage for active keys and per-key recovery entries.
//! - Structural key validation.
//! - Recovery logic: map a revoked key to its registered backup.
//! - A time-bounded verification cache so callers avoid re-running expensive
//!   cryptographic checks within the same session.
//!
//! ## Storage layout
//!
//! | Key                          | Tier       | Type                    | Purpose                              |
//! |------------------------------|------------|-------------------------|--------------------------------------|
//! | `("sv_cfg")`                 | persistent | `SigVerificationConfig` | Module-wide configuration            |
//! | `("sv_keys")`                | persistent | `Vec<BytesN<32>>`       | Ordered list of active public keys   |
//! | `("sv_rec", key)`            | persistent | `RecoveryEntry`         | Backup key and activation state      |
//! | `("sv_cch", key, msg_hash)`  | temporary  | `VerificationCacheEntry`| Short-lived result cache             |

#![allow(dead_code)]

use soroban_sdk::{contracttype, symbol_short, BytesN, Env, Symbol, Vec};

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

/// Default cache time-to-live: 5 minutes in seconds.
pub const CACHE_TTL_DEFAULT: u64 = 300;

/// Maximum number of keys that may be registered simultaneously.
pub const MAX_REGISTERED_KEYS: u32 = 32;

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

/// Result of structurally validating a 32-byte public key.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum KeyValidationResult {
    /// The key is structurally sound and can be used.
    Valid,
    /// The byte slice is not exactly 32 bytes (cannot occur for `BytesN<32>`).
    InvalidLength,
    /// The key is structurally invalid (e.g. all-zero).
    InvalidFormat,
    /// The key is registered but has been revoked.
    Revoked,
    /// The key has never been registered.
    NotRegistered,
}

/// Persistent record linking a primary key to its backup and tracking whether
/// the primary is still active.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecoveryEntry {
    /// The primary public key this entry belongs to.
    pub key: BytesN<32>,
    /// Fallback key to use when the primary is revoked.
    pub backup_key: BytesN<32>,
    /// Ledger timestamp at which the primary key was registered.
    pub registered_at: u64,
    /// `true` while the primary key is active; `false` after revocation.
    pub is_active: bool,
}

/// Temporary cache entry recording whether a (key, message_hash) pair was
/// previously verified, and until when the result is considered fresh.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerificationCacheEntry {
    /// The public key that was checked.
    pub key: BytesN<32>,
    /// Hash of the message that was signed.
    pub message_hash: BytesN<32>,
    /// Whether the signature was valid at the time of caching.
    pub verified: bool,
    /// Ledger timestamp when this entry was stored.
    pub cached_at: u64,
    /// Ledger timestamp after which this entry must not be trusted.
    pub expires_at: u64,
}

/// Module-wide policy settings.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SigVerificationConfig {
    /// Minimum number of active verified keys required by `verify_signatures`.
    pub required_threshold: u32,
    /// Lifetime of a cache entry in seconds.
    pub cache_ttl_secs: u64,
    /// Maximum number of simultaneously registered keys.
    pub max_keys: u32,
}

// ---------------------------------------------------------------------------
// Storage key helpers
// ---------------------------------------------------------------------------

/// Key for the module configuration record.
pub fn config_key() -> Symbol {
    symbol_short!("sv_cfg")
}

/// Key for the flat list of currently active public keys.
pub fn active_keys_key() -> Symbol {
    symbol_short!("sv_keys")
}

/// Composite key for the recovery entry of `key`.
pub fn recovery_key(key: &BytesN<32>) -> (Symbol, BytesN<32>) {
    (symbol_short!("sv_rec"), key.clone())
}

/// Composite key for the cache entry of `(key, msg_hash)`.
pub fn cache_key(key: &BytesN<32>, msg_hash: &BytesN<32>) -> (Symbol, BytesN<32>, BytesN<32>) {
    (symbol_short!("sv_cch"), key.clone(), msg_hash.clone())
}

// ---------------------------------------------------------------------------
// Configuration
// ---------------------------------------------------------------------------

/// Loads the stored configuration, or returns the default if none has been
/// written yet.
pub fn get_config(env: &Env) -> SigVerificationConfig {
    env.storage()
        .persistent()
        .get(&config_key())
        .unwrap_or(SigVerificationConfig {
            required_threshold: 1,
            cache_ttl_secs: CACHE_TTL_DEFAULT,
            max_keys: MAX_REGISTERED_KEYS,
        })
}

/// Persists `config`.
///
/// # Panics
///
/// Panics when `required_threshold` is zero.
pub fn set_config(env: &Env, config: SigVerificationConfig) {
    assert!(config.required_threshold >= 1, "threshold must be >= 1");
    env.storage().persistent().set(&config_key(), &config);
}

// ---------------------------------------------------------------------------
// Key validation
// ---------------------------------------------------------------------------

/// Structurally validates a 32-byte public key.
///
/// A `BytesN<32>` is always exactly 32 bytes, so length is never wrong.
/// The only structural invalidity we can detect without a specific curve
/// context is the all-zero key, which is rejected as `InvalidFormat`.
pub fn validate_key(key: &BytesN<32>) -> KeyValidationResult {
    // An all-zero key is structurally invalid on every common curve.
    if key == &BytesN::from_array(&soroban_sdk::Env::default(), &[0u8; 32]) {
        return KeyValidationResult::InvalidFormat;
    }
    KeyValidationResult::Valid
}

// ---------------------------------------------------------------------------
// Key registration and revocation
// ---------------------------------------------------------------------------

/// Registers `key` with an associated `backup_key`.
///
/// # Panics
///
/// - If `key` is structurally invalid (all-zero).
/// - If the number of active keys has already reached `max_keys`.
pub fn register_key(env: &Env, key: BytesN<32>, backup_key: BytesN<32>) {
    assert!(
        validate_key(&key) == KeyValidationResult::Valid,
        "key is structurally invalid"
    );

    let config = get_config(env);
    let mut keys = get_active_keys(env);
    assert!(
        keys.len() < config.max_keys,
        "max registered keys reached"
    );

    keys.push_back(key.clone());
    env.storage().persistent().set(&active_keys_key(), &keys);

    let entry = RecoveryEntry {
        key: key.clone(),
        backup_key,
        registered_at: env.ledger().timestamp(),
        is_active: true,
    };
    env.storage().persistent().set(&recovery_key(&key), &entry);
}

/// Revokes `key`: removes it from the active list and marks its recovery
/// entry as inactive.
///
/// # Panics
///
/// Panics when `key` is not currently in the active list.
pub fn revoke_key(env: &Env, key: &BytesN<32>) {
    let mut keys = get_active_keys(env);

    // Find the index of the key to remove.
    let idx = keys.iter().position(|k| k == *key).expect("key not found in active list");

    keys.remove(idx as u32);
    env.storage().persistent().set(&active_keys_key(), &keys);

    // Mark the recovery entry as inactive.
    let mut entry: RecoveryEntry = env
        .storage()
        .persistent()
        .get(&recovery_key(key))
        .expect("recovery entry missing for key");
    entry.is_active = false;
    env.storage().persistent().set(&recovery_key(key), &entry);
}

// ---------------------------------------------------------------------------
// Active-key access
// ---------------------------------------------------------------------------

/// Returns the list of currently active public keys.
pub fn get_active_keys(env: &Env) -> Vec<BytesN<32>> {
    env.storage()
        .persistent()
        .get(&active_keys_key())
        .unwrap_or_else(|| Vec::new(env))
}

// ---------------------------------------------------------------------------
// Recovery
// ---------------------------------------------------------------------------

/// If `revoked_key` has been revoked, returns its registered backup key.
/// Returns `None` while the key is still active or has no recovery entry.
pub fn recover_key(env: &Env, revoked_key: &BytesN<32>) -> Option<BytesN<32>> {
    let entry: RecoveryEntry = env.storage().persistent().get(&recovery_key(revoked_key))?;
    if !entry.is_active {
        Some(entry.backup_key)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Verification cache
// ---------------------------------------------------------------------------

/// Writes a cache entry for `(key, message_hash)` using the configured TTL.
pub fn cache_verification(
    env: &Env,
    key: BytesN<32>,
    message_hash: BytesN<32>,
    verified: bool,
) {
    let config = get_config(env);
    let now = env.ledger().timestamp();
    let entry = VerificationCacheEntry {
        key: key.clone(),
        message_hash: message_hash.clone(),
        verified,
        cached_at: now,
        expires_at: now.saturating_add(config.cache_ttl_secs),
    };
    env.storage()
        .temporary()
        .set(&cache_key(&key, &message_hash), &entry);
}

/// Returns `Some(verified)` if a fresh cache entry exists for
/// `(key, message_hash)`, otherwise `None`.
///
/// An entry is stale when `now > expires_at`.
pub fn get_cached_verification(
    env: &Env,
    key: &BytesN<32>,
    message_hash: &BytesN<32>,
) -> Option<bool> {
    let entry: VerificationCacheEntry = env
        .storage()
        .temporary()
        .get(&cache_key(key, message_hash))?;
    let now = env.ledger().timestamp();
    if now > entry.expires_at {
        None
    } else {
        Some(entry.verified)
    }
}

// ---------------------------------------------------------------------------
// Threshold verification
// ---------------------------------------------------------------------------

/// Counts how many of `keys[i]` are both currently active and have
/// `verified_flags[i] == true`, then compares against the configured
/// threshold.  Results are written to the cache for each key.
///
/// Returns `true` when the count meets or exceeds `required_threshold`.
///
/// The two slices must have equal length; mismatched entries are skipped.
pub fn verify_signatures(
    env: &Env,
    keys: &Vec<BytesN<32>>,
    message_hash: BytesN<32>,
    verified_flags: &Vec<bool>,
) -> bool {
    let config = get_config(env);
    let active = get_active_keys(env);

    let pair_count = keys.len().min(verified_flags.len());
    let mut valid: u32 = 0;

    for i in 0..pair_count {
        let key = keys.get(i).unwrap();
        let flag = verified_flags.get(i).unwrap();

        // Cache the caller-supplied result regardless of active status.
        cache_verification(env, key.clone(), message_hash.clone(), flag);

        if flag && active.iter().any(|k| k == key) {
            valid = valid.saturating_add(1);
        }
    }

    valid >= config.required_threshold
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::Env;

    /// Build a 32-byte key where every byte is `val`.
    fn make_key(env: &Env, val: u8) -> BytesN<32> {
        BytesN::from_array(env, &[val; 32])
    }

    /// Build a `Vec<bool>` from a slice.
    fn bool_vec(env: &Env, flags: &[bool]) -> Vec<bool> {
        let mut v: Vec<bool> = Vec::new(env);
        for &f in flags {
            v.push_back(f);
        }
        v
    }

    /// Build a `Vec<BytesN<32>>` from a slice of keys.
    fn key_vec(env: &Env, keys: &[BytesN<32>]) -> Vec<BytesN<32>> {
        let mut v: Vec<BytesN<32>> = Vec::new(env);
        for k in keys {
            v.push_back(k.clone());
        }
        v
    }

    #[test]
    fn test_register_and_get_active_keys() {
        let env = Env::default();
        env.ledger().set_timestamp(1_000);

        let k1 = make_key(&env, 1);
        let k2 = make_key(&env, 2);
        let backup = make_key(&env, 0xff);

        register_key(&env, k1.clone(), backup.clone());
        register_key(&env, k2.clone(), backup.clone());

        let active = get_active_keys(&env);
        assert_eq!(active.len(), 2);
        assert!(active.iter().any(|k| k == k1));
        assert!(active.iter().any(|k| k == k2));
    }

    #[test]
    fn test_revoke_key_removes_from_active() {
        let env = Env::default();
        env.ledger().set_timestamp(1_000);

        let k1 = make_key(&env, 1);
        let backup = make_key(&env, 0xff);

        register_key(&env, k1.clone(), backup.clone());
        revoke_key(&env, &k1);

        let active = get_active_keys(&env);
        assert_eq!(active.len(), 0);
    }

    #[test]
    fn test_recover_key_returns_backup() {
        let env = Env::default();
        env.ledger().set_timestamp(1_000);

        let k1 = make_key(&env, 1);
        let backup = make_key(&env, 0xab);

        register_key(&env, k1.clone(), backup.clone());
        revoke_key(&env, &k1);

        let recovered = recover_key(&env, &k1);
        assert_eq!(recovered, Some(backup));
    }

    #[test]
    fn test_validate_key_zero_is_invalid() {
        let env = Env::default();
        let zero = make_key(&env, 0);
        assert_eq!(validate_key(&zero), KeyValidationResult::InvalidFormat);
    }

    #[test]
    fn test_validate_key_non_zero_is_valid() {
        let env = Env::default();
        let k = make_key(&env, 42);
        assert_eq!(validate_key(&k), KeyValidationResult::Valid);
    }

    #[test]
    fn test_cache_verification_and_retrieve() {
        let env = Env::default();
        env.ledger().set_timestamp(1_000);

        let key = make_key(&env, 7);
        let msg_hash = make_key(&env, 0x55);

        cache_verification(&env, key.clone(), msg_hash.clone(), true);

        let result = get_cached_verification(&env, &key, &msg_hash);
        assert_eq!(result, Some(true));
    }

    #[test]
    fn test_verify_signatures_meets_threshold() {
        let env = Env::default();
        env.ledger().set_timestamp(1_000);

        let k1 = make_key(&env, 1);
        let k2 = make_key(&env, 2);
        let backup = make_key(&env, 0xff);
        let msg_hash = make_key(&env, 0xde);

        register_key(&env, k1.clone(), backup.clone());
        register_key(&env, k2.clone(), backup.clone());

        let keys = key_vec(&env, &[k1.clone(), k2.clone()]);
        let flags = bool_vec(&env, &[true, true]);

        // Default threshold is 1 — two valid active keys satisfies it.
        assert!(verify_signatures(&env, &keys, msg_hash.clone(), &flags));

        // Raise threshold above the number of verified keys.
        set_config(
            &env,
            SigVerificationConfig {
                required_threshold: 3,
                cache_ttl_secs: CACHE_TTL_DEFAULT,
                max_keys: MAX_REGISTERED_KEYS,
            },
        );
        assert!(!verify_signatures(&env, &keys, msg_hash, &flags));
    }
}
