//! Issue #1265: signature verification policy (first slice).
//!
//! Heap-free bookkeeping for multi-signature checks: a fixed-capacity registry
//! of signer public keys with revocation, and a threshold policy that counts
//! the distinct, still-active signers whose signature verified. The
//! cryptographic check itself is a caller-supplied closure (for example one
//! backed by `env.crypto().ed25519_verify`), so this module is independent of
//! any particular signature scheme. It is a standalone helper and is not yet
//! wired into any contract entry point.
#![allow(dead_code)]

/// Maximum number of signers (active or revoked) tracked by a registry.
pub const MAX_SIGNERS: usize = 16;

/// Errors returned by registry operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignatureError {
    /// The registry has no free slot.
    RegistryFull,
    /// The key is already registered and active.
    AlreadyRegistered,
    /// The key is not registered.
    UnknownKey,
    /// The threshold is zero or larger than the number of active signers.
    InvalidThreshold,
}

/// A registered signer key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SignerKey {
    /// 32-byte public key.
    pub key: [u8; 32],
    /// Ledger timestamp the key was registered.
    pub added_at: u64,
    /// Timestamp the key was revoked, or `None` while active.
    pub revoked_at: Option<u64>,
}

impl SignerKey {
    /// `true` while the key has not been revoked.
    pub fn is_active(&self) -> bool {
        self.revoked_at.is_none()
    }
}

/// Fixed-capacity signer registry.
#[derive(Clone, Copy, Debug)]
pub struct SignerRegistry {
    slots: [Option<SignerKey>; MAX_SIGNERS],
}

impl Default for SignerRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl SignerRegistry {
    /// Creates an empty registry.
    pub const fn new() -> Self {
        Self { slots: [None; MAX_SIGNERS] }
    }

    /// Registers `key`. A revoked key may be registered again in a new slot.
    pub fn register(&mut self, key: [u8; 32], now: u64) -> Result<(), SignatureError> {
        if self.is_active(&key) {
            return Err(SignatureError::AlreadyRegistered);
        }
        for slot in self.slots.iter_mut() {
            if slot.is_none() {
                *slot = Some(SignerKey { key, added_at: now, revoked_at: None });
                return Ok(());
            }
        }
        Err(SignatureError::RegistryFull)
    }

    /// Revokes the active entry for `key`.
    pub fn revoke(&mut self, key: &[u8; 32], now: u64) -> Result<(), SignatureError> {
        for slot in self.slots.iter_mut().flatten() {
            if slot.key == *key && slot.is_active() {
                slot.revoked_at = Some(now);
                return Ok(());
            }
        }
        Err(SignatureError::UnknownKey)
    }

    /// `true` if `key` is registered and not revoked.
    pub fn is_active(&self, key: &[u8; 32]) -> bool {
        self.slots.iter().flatten().any(|s| s.key == *key && s.is_active())
    }

    /// Number of active signers.
    pub fn active_count(&self) -> u32 {
        self.slots.iter().flatten().filter(|s| s.is_active()).count() as u32
    }
}

/// Outcome of a threshold check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThresholdReport {
    /// Distinct active signers whose signature verified.
    pub valid: u32,
    /// Offered signatures ignored because the key is unknown or revoked.
    pub inactive: u32,
    /// Offered signatures that failed verification.
    pub invalid: u32,
    /// Offered signatures repeating an already counted key.
    pub duplicates: u32,
    /// `true` when `valid >= threshold`.
    pub satisfied: bool,
}

/// Counts how many of `offered` signer keys count towards `threshold`.
///
/// `verify` is called once per distinct active key and must return `true`
/// when that key's signature over the signed message is valid. A key offered
/// twice is counted once.
pub fn check_threshold<F>(
    registry: &SignerRegistry,
    offered: &[[u8; 32]],
    threshold: u32,
    mut verify: F,
) -> Result<ThresholdReport, SignatureError>
where
    F: FnMut(&[u8; 32]) -> bool,
{
    if threshold == 0 || threshold > registry.active_count() {
        return Err(SignatureError::InvalidThreshold);
    }
    let mut report = ThresholdReport { valid: 0, inactive: 0, invalid: 0, duplicates: 0, satisfied: false };
    for (i, key) in offered.iter().enumerate() {
        if offered[..i].contains(key) {
            report.duplicates += 1;
        } else if !registry.is_active(key) {
            report.inactive += 1;
        } else if verify(key) {
            report.valid += 1;
        } else {
            report.invalid += 1;
        }
    }
    report.satisfied = report.valid >= threshold;
    Ok(report)
}
