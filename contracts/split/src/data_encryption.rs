//! Issue #1269: encrypted-data envelope and key ring (first slice).
//!
//! Anything written to contract state or transaction arguments is public, so
//! the contract cannot encrypt for confidentiality (see
//! `docs/ISSUE_1121_METADATA_ENCRYPTION_STATUS.md`). Encryption therefore
//! happens off-chain, and the contract stores an opaque ciphertext reference
//! plus the metadata needed to manage it. This module provides that
//! metadata layer:
//!
//! - **Data encryption**: [`EnvelopeHeader`] records the algorithm, key
//!   version, nonce and a hash of the ciphertext, and [`verify_ciphertext`]
//!   checks that stored ciphertext still matches it.
//! - **Key derivation**: [`derive_key_id`] derives a stable identifier for a
//!   purpose-specific key from a master key id, using a caller-supplied hash.
//!   No key material is derived or stored here.
//! - **Secure storage**: [`KeyRing`] holds versioned key *identifiers* (never
//!   raw keys), with one active version and retired ones kept for decryption.
//! - **Decryption logic**: [`KeyRing::resolve`] tells a reader whether the
//!   key version named in an envelope may still be used to decrypt.
//!
//! The hash function is a caller-supplied closure (for example backed by
//! `env.crypto().sha256`). It is a standalone helper and is not yet wired
//! into any contract entry point.
#![allow(dead_code)]

/// Maximum number of key versions a ring tracks.
pub const MAX_KEY_VERSIONS: usize = 8;
/// Nonce length in bytes (96-bit nonce used by AES-GCM and ChaCha20-Poly1305).
pub const NONCE_LEN: usize = 12;

/// Supported off-chain cipher suites.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Algorithm {
    /// AES-256-GCM.
    Aes256Gcm,
    /// ChaCha20-Poly1305.
    ChaCha20Poly1305,
}

/// Errors returned by envelope and key ring operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EncryptionError {
    /// The key ring has no free slot.
    RingFull,
    /// Key versions must increase.
    VersionNotIncreasing,
    /// The key version is not in the ring.
    UnknownVersion,
    /// The key version has been retired and may not be used to encrypt.
    RetiredVersion,
    /// The ciphertext does not match the hash recorded in the envelope.
    CiphertextMismatch,
}

/// Metadata stored next to an off-chain ciphertext.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EnvelopeHeader {
    /// Cipher suite used off-chain.
    pub algorithm: Algorithm,
    /// Version of the key that encrypted the data.
    pub key_version: u32,
    /// Nonce used for this encryption. Never reuse a nonce with the same key.
    pub nonce: [u8; NONCE_LEN],
    /// Hash of the ciphertext bytes.
    pub ciphertext_hash: [u8; 32],
}

/// Returns `Ok` when `hash(ciphertext)` equals the hash recorded in `header`.
pub fn verify_ciphertext<F>(header: &EnvelopeHeader, ciphertext: &[u8], hash: F) -> Result<(), EncryptionError>
where
    F: Fn(&[u8]) -> [u8; 32],
{
    if hash(ciphertext) == header.ciphertext_hash {
        Ok(())
    } else {
        Err(EncryptionError::CiphertextMismatch)
    }
}

/// Derives a 32-byte identifier for the key used for `purpose` under
/// `master_key_id`. The identifier is `hash(master_key_id || version || purpose)`
/// and contains no key material.
pub fn derive_key_id<F>(master_key_id: &[u8; 32], version: u32, purpose: &[u8], hash: F) -> [u8; 32]
where
    F: Fn(&[u8]) -> [u8; 32],
{
    const MAX_PURPOSE: usize = 64;
    let mut buf = [0u8; 32 + 4 + MAX_PURPOSE];
    buf[..32].copy_from_slice(master_key_id);
    buf[32..36].copy_from_slice(&version.to_be_bytes());
    let n = if purpose.len() > MAX_PURPOSE { MAX_PURPOSE } else { purpose.len() };
    buf[36..36 + n].copy_from_slice(&purpose[..n]);
    hash(&buf[..36 + n])
}

/// One key version in the ring.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyRecord {
    /// Key version.
    pub version: u32,
    /// Identifier of the key (not the key itself).
    pub key_id: [u8; 32],
    /// `true` once a newer version has replaced this one.
    pub retired: bool,
}

/// What a reader may do with a key version.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyUse {
    /// Current version: may encrypt and decrypt.
    Active,
    /// Retired version: decrypt only.
    DecryptOnly,
}

/// Versioned key identifiers with a single active version.
#[derive(Clone, Copy, Debug)]
pub struct KeyRing {
    keys: [Option<KeyRecord>; MAX_KEY_VERSIONS],
}

impl Default for KeyRing {
    fn default() -> Self {
        Self::new()
    }
}

impl KeyRing {
    /// Creates an empty ring.
    pub const fn new() -> Self {
        Self { keys: [None; MAX_KEY_VERSIONS] }
    }

    /// The active key version, if any.
    pub fn active_version(&self) -> Option<u32> {
        self.keys.iter().flatten().find(|k| !k.retired).map(|k| k.version)
    }

    /// Adds a new key version and retires the previous active one (key rotation).
    pub fn rotate(&mut self, version: u32, key_id: [u8; 32]) -> Result<(), EncryptionError> {
        if let Some(current) = self.keys.iter().flatten().map(|k| k.version).max() {
            if version <= current {
                return Err(EncryptionError::VersionNotIncreasing);
            }
        }
        let slot = self.keys.iter().position(|k| k.is_none()).ok_or(EncryptionError::RingFull)?;
        for k in self.keys.iter_mut().flatten() {
            k.retired = true;
        }
        self.keys[slot] = Some(KeyRecord { version, key_id, retired: false });
        Ok(())
    }

    /// Looks up `version` and reports how it may be used.
    pub fn resolve(&self, version: u32) -> Result<(KeyRecord, KeyUse), EncryptionError> {
        let record = self
            .keys
            .iter()
            .flatten()
            .find(|k| k.version == version)
            .copied()
            .ok_or(EncryptionError::UnknownVersion)?;
        let usage = if record.retired { KeyUse::DecryptOnly } else { KeyUse::Active };
        Ok((record, usage))
    }

    /// Checks that `version` may be used to encrypt new data.
    pub fn require_active(&self, version: u32) -> Result<KeyRecord, EncryptionError> {
        match self.resolve(version)? {
            (record, KeyUse::Active) => Ok(record),
            _ => Err(EncryptionError::RetiredVersion),
        }
    }
}
