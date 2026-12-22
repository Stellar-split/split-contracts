//! Issue #1338: Authenticated encryption system for sensitive contract data.
//!
//! Provides a dependency-free, `#![no_std]`-compatible authenticated encryption
//! engine (AEAD) and versioned key-management layer designed for Soroban smart
//! contracts:
//!
//! - **Encryption algorithms**:
//!   - [`EncryptionAlgorithm::Aes256Gcm`] — NIST SP 800-38D AES-256-GCM with a
//!     4-bit Shoup table-accelerated GHASH multiplier for bounded WASM CPU cost.
//!   - [`EncryptionAlgorithm::ChaCha20Poly1305`] — RFC 8439 ChaCha20-Poly1305
//!     with 5×26-bit limb Poly1305 authentication and constant-time ARX rounds.
//! - **Key management**:
//!   - [`KeyManager`] tracks versioned keys with atomic key rotation (retiring
//!     previous active keys to decrypt-only), weak-key rejection, key
//!     fingerprinting, and explicit volatile zeroization.
//!   - Each encryption binds `(key_version, algorithm)` as Associated
//!     Authenticated Data (AAD) and uses a unique 96-bit nonce derived from
//!     `(key_version, monotonic_counter)`.
//! - **Decryption**:
//!   - Constant-time MAC verification (`ct_eq`) precedes decryption so tampered
//!     ciphertexts, invalid tags, truncated envelopes, or mismatched key
//!     versions are rejected before any plaintext is produced.
//! - **Performance**:
//!   - In-place, zero-heap AEAD operations over bounded stack buffers with a
//!     strict payload cap ([`MAX_PAYLOAD_BYTES`]) and bounded audit history
//!     ([`MAX_AUDIT_ENTRIES`]) so calls remain well inside Soroban's transaction
//!     instruction budget.
//!
//! ## On-chain confidentiality note
//! Soroban contract storage and transaction arguments are publicly readable on
//! the Stellar ledger. Callers requiring confidentiality against ledger
//! observers should encrypt off-chain with client-held keys; the on-chain
//! engine provides authenticated encryption, tamper-evident envelopes,
//! versioned key rotation, and auditable key lifecycle controls.

use core::hint::black_box;
use core::ptr::write_volatile;
use core::sync::atomic::{compiler_fence, Ordering};

use soroban_sdk::{Bytes, BytesN, Env};

use crate::types::{EncryptionAlgorithm, EncryptionKey};

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

/// Symmetric key length in bytes (256-bit keys for AES-256-GCM and ChaCha20-Poly1305).
pub const KEY_LEN: usize = 32;

/// Nonce length in bytes (96-bit nonce for both AES-256-GCM and ChaCha20-Poly1305).
pub const NONCE_LEN: usize = 12;

/// Authentication tag length in bytes (128-bit tag for both GCM and Poly1305).
pub const TAG_LEN: usize = 16;

/// Per-envelope byte overhead: `nonce (12) + tag (16) = 28` bytes.
pub const OVERHEAD_LEN: usize = NONCE_LEN + TAG_LEN;

/// Maximum plaintext payload accepted per encryption call (4 KiB), keeping
/// Soroban WASM stack usage and CPU instructions strictly bounded.
pub const MAX_PAYLOAD_BYTES: usize = 4096;

/// Maximum number of key versions retained in [`KeyManager`].
pub const MAX_KEY_VERSIONS: usize = 16;

/// Maximum entries retained in the on-chain encryption audit log.
pub const MAX_AUDIT_ENTRIES: u32 = 200;

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Errors returned by encryption, decryption, and key-management operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CryptoError {
    /// Key material failed validation (for example, all-zero key).
    WeakKey,
    /// Input payload exceeds [`MAX_PAYLOAD_BYTES`].
    PayloadTooLarge,
    /// Provided output buffer is smaller than required.
    BufferTooSmall,
    /// Envelope is shorter than [`OVERHEAD_LEN`] bytes.
    CiphertextTooShort,
    /// Authentication tag verification failed (tampered data, wrong key, or
    /// mismatched algorithm/version AAD).
    AuthenticationFailed,
    /// No active key is configured in the key manager.
    NoActiveKey,
    /// Initial key has already been set; rotate instead.
    KeyAlreadySet,
    /// Requested key version was not found.
    KeyNotFound,
    /// Key version is retired and cannot be used for new encryptions.
    KeyRetired,
    /// Key manager has reached [`MAX_KEY_VERSIONS`].
    KeyRingFull,
    /// Key version is zero or outside the valid range.
    InvalidKeyVersion,
    /// Monotonic nonce counter exhausted.
    NonceOverflow,
}

// ---------------------------------------------------------------------------
// Constant-time comparison, zeroization, and key helpers
// ---------------------------------------------------------------------------

/// Compares two byte slices in constant time without early exit on mismatch.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..a.len() {
        diff |= a[i] ^ b[i];
    }
    black_box(diff) == 0
}

/// Overwrites `buf` with zeroes using volatile writes so the compiler cannot
/// optimize away sensitive key or plaintext scrubbing.
pub fn zeroize(buf: &mut [u8]) {
    for byte in buf.iter_mut() {
        // SAFETY: `byte` is a valid, aligned, writable reference to a `u8`.
        unsafe {
            write_volatile(byte, 0u8);
        }
    }
    compiler_fence(Ordering::SeqCst);
}

/// Validates that raw 256-bit key material is non-zero.
pub fn validate_key_material(key: &[u8; KEY_LEN]) -> Result<(), CryptoError> {
    let mut acc = 0u8;
    for &b in key.iter() {
        acc |= b;
    }
    if black_box(acc) == 0 {
        return Err(CryptoError::WeakKey);
    }
    Ok(())
}

/// Returns the stable single-byte domain tag for an [`EncryptionAlgorithm`].
pub fn algorithm_id(algorithm: &EncryptionAlgorithm) -> u8 {
    match algorithm {
        EncryptionAlgorithm::Aes256Gcm => 0x01,
        EncryptionAlgorithm::ChaCha20Poly1305 => 0x02,
    }
}

/// Builds the 5-byte Associated Authenticated Data binding key version and
/// algorithm into every AEAD tag: `version_be (4) || algorithm_id (1)`.
pub fn build_aad(version: u32, algorithm: &EncryptionAlgorithm) -> [u8; 5] {
    let v = version.to_be_bytes();
    [v[0], v[1], v[2], v[3], algorithm_id(algorithm)]
}

/// Derives a unique 96-bit nonce from `(key_version, counter)`.
///
/// Because `counter` strictly increases per encryption (`1, 2, ...`), a
/// `(key, nonce)` pair is never reused under the same key version.
pub fn derive_nonce(version: u32, counter: u64) -> Result<[u8; NONCE_LEN], CryptoError> {
    if counter == 0 {
        return Err(CryptoError::NonceOverflow);
    }
    let mut nonce = [0u8; NONCE_LEN];
    nonce[..4].copy_from_slice(&version.to_be_bytes());
    nonce[4..12].copy_from_slice(&counter.to_be_bytes());
    Ok(nonce)
}

/// Computes a non-reversible SHA-256 fingerprint for a key so telemetry and
/// diagnostics can identify key versions without exposing raw key bytes.
pub fn key_fingerprint(env: &Env, key: &EncryptionKey) -> BytesN<32> {
    let mut material = [0u8; 4 + 1 + KEY_LEN];
    material[..4].copy_from_slice(&key.version.to_be_bytes());
    material[4] = algorithm_id(&key.algorithm);
    let mut raw = key.key_data.to_array();
    material[5..].copy_from_slice(&raw);
    let digest: BytesN<32> = env.crypto().sha256(&Bytes::from_slice(env, &material)).into();
    zeroize(&mut raw);
    zeroize(&mut material);
    digest
}

// ---------------------------------------------------------------------------
// Algorithm 1: AES-256-GCM (NIST FIPS 197 + NIST SP 800-38D)
// ---------------------------------------------------------------------------

const AES_SBOX: [u8; 256] = [
    0x63, 0x7c, 0x77, 0x7b, 0xf2, 0x6b, 0x6f, 0xc5, 0x30, 0x01, 0x67, 0x2b, 0xfe, 0xd7, 0xab, 0x76,
    0xca, 0x82, 0xc9, 0x7d, 0xfa, 0x59, 0x47, 0xf0, 0xad, 0xd4, 0xa2, 0xaf, 0x9c, 0xa4, 0x72, 0xc0,
    0xb7, 0xfd, 0x93, 0x26, 0x36, 0x3f, 0xf7, 0xcc, 0x34, 0xa5, 0xe5, 0xf1, 0x71, 0xd8, 0x31, 0x15,
    0x04, 0xc7, 0x23, 0xc3, 0x18, 0x96, 0x05, 0x9a, 0x07, 0x12, 0x80, 0xe2, 0xeb, 0x27, 0xb2, 0x75,
    0x09, 0x83, 0x2c, 0x1a, 0x1b, 0x6e, 0x5a, 0xa0, 0x52, 0x3b, 0xd6, 0xb3, 0x29, 0xe3, 0x2f, 0x84,
    0x53, 0xd1, 0x00, 0xed, 0x20, 0xfc, 0xb1, 0x5b, 0x6a, 0xcb, 0xbe, 0x39, 0x4a, 0x4c, 0x58, 0xcf,
    0xd0, 0xef, 0xaa, 0xfb, 0x43, 0x4d, 0x33, 0x85, 0x45, 0xf9, 0x02, 0x7f, 0x50, 0x3c, 0x9f, 0xa8,
    0x51, 0xa3, 0x40, 0x8f, 0x92, 0x9d, 0x38, 0xf5, 0xbc, 0xb6, 0xda, 0x21, 0x10, 0xff, 0xf3, 0xd2,
    0xcd, 0x0c, 0x13, 0xec, 0x5f, 0x97, 0x44, 0x17, 0xc4, 0xa7, 0x7e, 0x3d, 0x64, 0x5d, 0x19, 0x73,
    0x60, 0x81, 0x4f, 0xdc, 0x22, 0x2a, 0x90, 0x88, 0x46, 0xee, 0xb8, 0x14, 0xde, 0x5e, 0x0b, 0xdb,
    0xe0, 0x32, 0x3a, 0x0a, 0x49, 0x06, 0x24, 0x5c, 0xc2, 0xd3, 0xac, 0x62, 0x91, 0x95, 0xe4, 0x79,
    0xe7, 0xc8, 0x37, 0x6d, 0x8d, 0xd5, 0x4e, 0xa9, 0x6c, 0x56, 0xf4, 0xea, 0x65, 0x7a, 0xae, 0x08,
    0xba, 0x78, 0x25, 0x2e, 0x1c, 0xa6, 0xb4, 0xc6, 0xe8, 0xdd, 0x74, 0x1f, 0x4b, 0xbd, 0x8b, 0x8a,
    0x70, 0x3e, 0xb5, 0x66, 0x48, 0x03, 0xf6, 0x0e, 0x61, 0x35, 0x57, 0xb9, 0x86, 0xc1, 0x1d, 0x9e,
    0xe1, 0xf8, 0x98, 0x11, 0x69, 0xd9, 0x8e, 0x94, 0x9b, 0x1e, 0x87, 0xe9, 0xce, 0x55, 0x28, 0xdf,
    0x8c, 0xa1, 0x89, 0x0d, 0xbf, 0xe6, 0x42, 0x68, 0x41, 0x99, 0x2d, 0x0f, 0xb0, 0x54, 0xbb, 0x16,
];

const AES_RCON: [u8; 7] = [0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40];

const GHASH_REDUCTION: [u16; 16] = [
    0x0000, 0x1c20, 0x3840, 0x2460, 0x7080, 0x6ca0, 0x48c0, 0x54e0,
    0xe100, 0xfd20, 0xd940, 0xc560, 0x9180, 0x8da0, 0xa9c0, 0xb5e0,
];

#[inline]
fn sub_word(w: u32) -> u32 {
    let b = w.to_be_bytes();
    u32::from_be_bytes([
        AES_SBOX[b[0] as usize],
        AES_SBOX[b[1] as usize],
        AES_SBOX[b[2] as usize],
        AES_SBOX[b[3] as usize],
    ])
}

#[inline]
fn xtime(x: u8) -> u8 {
    let hi = (x >> 7) & 1;
    (x << 1) ^ (0x1b_u8.wrapping_mul(hi))
}

struct Aes256RoundKeys {
    keys: [[u8; 16]; 15],
}

impl Aes256RoundKeys {
    fn new(key: &[u8; KEY_LEN]) -> Self {
        let mut w = [0u32; 60];
        for i in 0..8 {
            w[i] = u32::from_be_bytes([key[4 * i], key[4 * i + 1], key[4 * i + 2], key[4 * i + 3]]);
        }
        for i in 8..60 {
            let mut temp = w[i - 1];
            if i % 8 == 0 {
                temp = sub_word(temp.rotate_left(8)) ^ ((AES_RCON[i / 8 - 1] as u32) << 24);
            } else if i % 8 == 4 {
                temp = sub_word(temp);
            }
            w[i] = w[i - 8] ^ temp;
        }
        let mut keys = [[0u8; 16]; 15];
        for r in 0..15 {
            for c in 0..4 {
                let bytes = w[4 * r + c].to_be_bytes();
                keys[r][4 * c..4 * c + 4].copy_from_slice(&bytes);
            }
        }
        Self { keys }
    }

    fn encrypt_block(&self, input: &[u8; 16]) -> [u8; 16] {
        let mut s = *input;
        add_round_key(&mut s, &self.keys[0]);

        for r in 1..14 {
            sub_bytes(&mut s);
            shift_rows(&mut s);
            mix_columns(&mut s);
            add_round_key(&mut s, &self.keys[r]);
        }

        sub_bytes(&mut s);
        shift_rows(&mut s);
        add_round_key(&mut s, &self.keys[14]);
        s
    }

    fn zeroize_keys(&mut self) {
        for rk in self.keys.iter_mut() {
            zeroize(rk);
        }
    }
}

#[inline]
fn add_round_key(s: &mut [u8; 16], rk: &[u8; 16]) {
    for i in 0..16 {
        s[i] ^= rk[i];
    }
}

#[inline]
fn sub_bytes(s: &mut [u8; 16]) {
    for b in s.iter_mut() {
        *b = AES_SBOX[*b as usize];
    }
}

#[inline]
fn shift_rows(s: &mut [u8; 16]) {
    let t = s[1];
    s[1] = s[5];
    s[5] = s[9];
    s[9] = s[13];
    s[13] = t;
    s.swap(2, 10);
    s.swap(6, 14);
    let t = s[15];
    s[15] = s[11];
    s[11] = s[7];
    s[7] = s[3];
    s[3] = t;
}

#[inline]
fn mix_columns(s: &mut [u8; 16]) {
    for c in 0..4 {
        let i = 4 * c;
        let a0 = s[i];
        let a1 = s[i + 1];
        let a2 = s[i + 2];
        let a3 = s[i + 3];
        let t = a0 ^ a1 ^ a2 ^ a3;
        s[i] ^= t ^ xtime(a0 ^ a1);
        s[i + 1] ^= t ^ xtime(a1 ^ a2);
        s[i + 2] ^= t ^ xtime(a2 ^ a3);
        s[i + 3] ^= t ^ xtime(a3 ^ a0);
    }
}

#[inline]
fn inc32(counter: &mut [u8; 16]) {
    let c = u32::from_be_bytes([counter[12], counter[13], counter[14], counter[15]]).wrapping_add(1);
    counter[12..16].copy_from_slice(&c.to_be_bytes());
}

struct GhashTable {
    m: [u128; 16],
}

impl GhashTable {
    fn new(h: u128) -> Self {
        const R: u128 = 0xe100_0000_0000_0000_0000_0000_0000_0000;
        #[inline]
        fn mul_x(v: u128) -> u128 {
            let lsb = v & 1;
            (v >> 1) ^ (0u128.wrapping_sub(lsb) & R)
        }

        let mut m = [0u128; 16];
        m[8] = h;
        m[4] = mul_x(m[8]);
        m[2] = mul_x(m[4]);
        m[1] = mul_x(m[2]);

        for n in 1..16 {
            let mut v = 0u128;
            if n & 8 != 0 {
                v ^= m[8];
            }
            if n & 4 != 0 {
                v ^= m[4];
            }
            if n & 2 != 0 {
                v ^= m[2];
            }
            if n & 1 != 0 {
                v ^= m[1];
            }
            m[n] = v;
        }
        Self { m }
    }

    #[inline]
    fn mul(&self, x: u128) -> u128 {
        let mut z = 0u128;
        for i in 0..32 {
            let nibble = ((x >> (i * 4)) & 0xf) as usize;
            let rem = (z & 0xf) as usize;
            z = (z >> 4) ^ ((GHASH_REDUCTION[rem] as u128) << 112) ^ self.m[nibble];
        }
        z
    }

    fn update_padded(&self, y: &mut u128, data: &[u8]) {
        let mut offset = 0;
        while offset + 16 <= data.len() {
            let mut block = [0u8; 16];
            block.copy_from_slice(&data[offset..offset + 16]);
            *y = self.mul(*y ^ u128::from_be_bytes(block));
            offset += 16;
        }
        if offset < data.len() {
            let mut block = [0u8; 16];
            let rem = data.len() - offset;
            block[..rem].copy_from_slice(&data[offset..]);
            *y = self.mul(*y ^ u128::from_be_bytes(block));
        }
    }

    fn compute_tag(&self, j0_mask: &[u8; 16], aad: &[u8], ciphertext: &[u8]) -> [u8; TAG_LEN] {
        let mut y = 0u128;
        self.update_padded(&mut y, aad);
        self.update_padded(&mut y, ciphertext);

        let mut len_block = [0u8; 16];
        len_block[..8].copy_from_slice(&((aad.len() as u64) * 8).to_be_bytes());
        len_block[8..16].copy_from_slice(&((ciphertext.len() as u64) * 8).to_be_bytes());
        y = self.mul(y ^ u128::from_be_bytes(len_block));

        let mut tag = y.to_be_bytes();
        for i in 0..16 {
            tag[i] ^= j0_mask[i];
        }
        tag
    }
}

fn aes256_gcm_gctr(rk: &Aes256RoundKeys, j0: &[u8; 16], data: &mut [u8]) {
    let mut ctr = *j0;
    inc32(&mut ctr);
    let mut offset = 0;
    while offset < data.len() {
        let mut ks = rk.encrypt_block(&ctr);
        let take = core::cmp::min(16, data.len() - offset);
        for i in 0..take {
            data[offset + i] ^= ks[i];
        }
        zeroize(&mut ks);
        inc32(&mut ctr);
        offset += take;
    }
}

fn aes256_gcm_seal_in_place(
    key: &[u8; KEY_LEN],
    nonce: &[u8; NONCE_LEN],
    aad: &[u8],
    data: &mut [u8],
) -> [u8; TAG_LEN] {
    let mut rk = Aes256RoundKeys::new(key);
    let h = u128::from_be_bytes(rk.encrypt_block(&[0u8; 16]));
    let table = GhashTable::new(h);

    let mut j0 = [0u8; 16];
    j0[..NONCE_LEN].copy_from_slice(nonce);
    j0[15] = 1;
    let mut j0_mask = rk.encrypt_block(&j0);

    aes256_gcm_gctr(&rk, &j0, data);
    let tag = table.compute_tag(&j0_mask, aad, data);

    zeroize(&mut j0_mask);
    rk.zeroize_keys();
    tag
}

fn aes256_gcm_verify_tag(
    key: &[u8; KEY_LEN],
    nonce: &[u8; NONCE_LEN],
    aad: &[u8],
    ciphertext: &[u8],
    tag: &[u8; TAG_LEN],
) -> bool {
    let mut rk = Aes256RoundKeys::new(key);
    let h = u128::from_be_bytes(rk.encrypt_block(&[0u8; 16]));
    let table = GhashTable::new(h);

    let mut j0 = [0u8; 16];
    j0[..NONCE_LEN].copy_from_slice(nonce);
    j0[15] = 1;
    let mut j0_mask = rk.encrypt_block(&j0);

    let expected = table.compute_tag(&j0_mask, aad, ciphertext);
    let ok = ct_eq(&expected, tag);

    zeroize(&mut j0_mask);
    rk.zeroize_keys();
    ok
}

fn aes256_gcm_open_in_place(
    key: &[u8; KEY_LEN],
    nonce: &[u8; NONCE_LEN],
    aad: &[u8],
    data: &mut [u8],
    tag: &[u8; TAG_LEN],
) -> Result<(), CryptoError> {
    let mut rk = Aes256RoundKeys::new(key);
    let h = u128::from_be_bytes(rk.encrypt_block(&[0u8; 16]));
    let table = GhashTable::new(h);

    let mut j0 = [0u8; 16];
    j0[..NONCE_LEN].copy_from_slice(nonce);
    j0[15] = 1;
    let mut j0_mask = rk.encrypt_block(&j0);

    let expected = table.compute_tag(&j0_mask, aad, data);
    if !ct_eq(&expected, tag) {
        zeroize(&mut j0_mask);
        rk.zeroize_keys();
        return Err(CryptoError::AuthenticationFailed);
    }

    aes256_gcm_gctr(&rk, &j0, data);
    zeroize(&mut j0_mask);
    rk.zeroize_keys();
    Ok(())
}

// ---------------------------------------------------------------------------
// Algorithm 2: ChaCha20-Poly1305 (RFC 8439)
// ---------------------------------------------------------------------------

#[inline]
fn quarter_round(s: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    s[a] = s[a].wrapping_add(s[b]);
    s[d] ^= s[a];
    s[d] = s[d].rotate_left(16);

    s[c] = s[c].wrapping_add(s[d]);
    s[b] ^= s[c];
    s[b] = s[b].rotate_left(12);

    s[a] = s[a].wrapping_add(s[b]);
    s[d] ^= s[a];
    s[d] = s[d].rotate_left(8);

    s[c] = s[c].wrapping_add(s[d]);
    s[b] ^= s[c];
    s[b] = s[b].rotate_left(7);
}

fn chacha20_block(key: &[u8; KEY_LEN], counter: u32, nonce: &[u8; NONCE_LEN]) -> [u8; 64] {
    let mut initial = [0u32; 16];
    initial[0] = 0x6170_7865;
    initial[1] = 0x3320_646e;
    initial[2] = 0x7962_2d32;
    initial[3] = 0x6b20_6574;
    for i in 0..8 {
        initial[4 + i] = u32::from_le_bytes([
            key[4 * i],
            key[4 * i + 1],
            key[4 * i + 2],
            key[4 * i + 3],
        ]);
    }
    initial[12] = counter;
    initial[13] = u32::from_le_bytes([nonce[0], nonce[1], nonce[2], nonce[3]]);
    initial[14] = u32::from_le_bytes([nonce[4], nonce[5], nonce[6], nonce[7]]);
    initial[15] = u32::from_le_bytes([nonce[8], nonce[9], nonce[10], nonce[11]]);

    let mut working = initial;
    for _ in 0..10 {
        quarter_round(&mut working, 0, 4, 8, 12);
        quarter_round(&mut working, 1, 5, 9, 13);
        quarter_round(&mut working, 2, 6, 10, 14);
        quarter_round(&mut working, 3, 7, 11, 15);
        quarter_round(&mut working, 0, 5, 10, 15);
        quarter_round(&mut working, 1, 6, 11, 12);
        quarter_round(&mut working, 2, 7, 8, 13);
        quarter_round(&mut working, 3, 4, 9, 14);
    }

    let mut out = [0u8; 64];
    for i in 0..16 {
        let word = working[i].wrapping_add(initial[i]).to_le_bytes();
        out[4 * i..4 * i + 4].copy_from_slice(&word);
    }
    out
}

fn chacha20_xor(
    key: &[u8; KEY_LEN],
    initial_counter: u32,
    nonce: &[u8; NONCE_LEN],
    data: &mut [u8],
) {
    let mut counter = initial_counter;
    let mut offset = 0;
    while offset < data.len() {
        let mut block = chacha20_block(key, counter, nonce);
        let take = core::cmp::min(64, data.len() - offset);
        for i in 0..take {
            data[offset + i] ^= block[i];
        }
        zeroize(&mut block);
        counter = counter.wrapping_add(1);
        offset += take;
    }
}

struct Poly1305 {
    r: [u64; 5],
    s: [u64; 4],
    h: [u64; 5],
    pad: [u32; 4],
}

impl Poly1305 {
    fn new(otk: &[u8; 32]) -> Self {
        let t0 = u32::from_le_bytes([otk[0], otk[1], otk[2], otk[3]]) as u64;
        let t1 = u32::from_le_bytes([otk[4], otk[5], otk[6], otk[7]]) as u64;
        let t2 = u32::from_le_bytes([otk[8], otk[9], otk[10], otk[11]]) as u64;
        let t3 = u32::from_le_bytes([otk[12], otk[13], otk[14], otk[15]]) as u64;

        let r0 = t0 & 0x03ff_ffff;
        let r1 = ((t0 >> 26) | (t1 << 6)) & 0x03ff_ff03;
        let r2 = ((t1 >> 20) | (t2 << 12)) & 0x03ff_c0ff;
        let r3 = ((t2 >> 14) | (t3 << 18)) & 0x03f0_3fff;
        let r4 = (t3 >> 8) & 0x000f_ffff;

        let pad = [
            u32::from_le_bytes([otk[16], otk[17], otk[18], otk[19]]),
            u32::from_le_bytes([otk[20], otk[21], otk[22], otk[23]]),
            u32::from_le_bytes([otk[24], otk[25], otk[26], otk[27]]),
            u32::from_le_bytes([otk[28], otk[29], otk[30], otk[31]]),
        ];

        Self {
            r: [r0, r1, r2, r3, r4],
            s: [r1 * 5, r2 * 5, r3 * 5, r4 * 5],
            h: [0; 5],
            pad,
        }
    }

    fn update_block(&mut self, block: &[u8; 16], hibit: u64) {
        let t0 = u32::from_le_bytes([block[0], block[1], block[2], block[3]]) as u64;
        let t1 = u32::from_le_bytes([block[4], block[5], block[6], block[7]]) as u64;
        let t2 = u32::from_le_bytes([block[8], block[9], block[10], block[11]]) as u64;
        let t3 = u32::from_le_bytes([block[12], block[13], block[14], block[15]]) as u64;

        let h0 = self.h[0] + (t0 & 0x03ff_ffff);
        let h1 = self.h[1] + (((t0 >> 26) | (t1 << 6)) & 0x03ff_ffff);
        let h2 = self.h[2] + (((t1 >> 20) | (t2 << 12)) & 0x03ff_ffff);
        let h3 = self.h[3] + (((t2 >> 14) | (t3 << 18)) & 0x03ff_ffff);
        let h4 = self.h[4] + (t3 >> 8) + hibit;

        let [r0, r1, r2, r3, r4] = self.r;
        let [s1, s2, s3, s4] = self.s;

        let d0 = h0 * r0 + h1 * s4 + h2 * s3 + h3 * s2 + h4 * s1;
        let mut d1 = h0 * r1 + h1 * r0 + h2 * s4 + h3 * s3 + h4 * s2;
        let mut d2 = h0 * r2 + h1 * r1 + h2 * r0 + h3 * s4 + h4 * s3;
        let mut d3 = h0 * r3 + h1 * r2 + h2 * r1 + h3 * r0 + h4 * s4;
        let mut d4 = h0 * r4 + h1 * r3 + h2 * r2 + h3 * r1 + h4 * r0;

        let mut c = d0 >> 26;
        let mut nh0 = d0 & 0x03ff_ffff;
        d1 += c;
        c = d1 >> 26;
        let mut nh1 = d1 & 0x03ff_ffff;
        d2 += c;
        c = d2 >> 26;
        let nh2 = d2 & 0x03ff_ffff;
        d3 += c;
        c = d3 >> 26;
        let nh3 = d3 & 0x03ff_ffff;
        d4 += c;
        c = d4 >> 26;
        let nh4 = d4 & 0x03ff_ffff;

        nh0 += c * 5;
        c = nh0 >> 26;
        nh0 &= 0x03ff_ffff;
        nh1 += c;

        self.h = [nh0, nh1, nh2, nh3, nh4];
    }

    fn update_padded16(&mut self, data: &[u8]) {
        let mut offset = 0;
        while offset + 16 <= data.len() {
            let mut block = [0u8; 16];
            block.copy_from_slice(&data[offset..offset + 16]);
            self.update_block(&block, 1 << 24);
            offset += 16;
        }
        if offset < data.len() {
            let mut block = [0u8; 16];
            let rem = data.len() - offset;
            block[..rem].copy_from_slice(&data[offset..]);
            self.update_block(&block, 1 << 24);
        }
    }

    fn finalize(mut self) -> [u8; TAG_LEN] {
        let mut h0 = self.h[0];
        let mut h1 = self.h[1];
        let mut h2 = self.h[2];
        let mut h3 = self.h[3];
        let mut h4 = self.h[4];

        let mut c = h1 >> 26;
        h1 &= 0x03ff_ffff;
        h2 += c;
        c = h2 >> 26;
        h2 &= 0x03ff_ffff;
        h3 += c;
        c = h3 >> 26;
        h3 &= 0x03ff_ffff;
        h4 += c;
        c = h4 >> 26;
        h4 &= 0x03ff_ffff;
        h0 += c * 5;
        c = h0 >> 26;
        h0 &= 0x03ff_ffff;
        h1 += c;

        let mut g0 = h0.wrapping_add(5);
        c = g0 >> 26;
        g0 &= 0x03ff_ffff;
        let mut g1 = h1.wrapping_add(c);
        c = g1 >> 26;
        g1 &= 0x03ff_ffff;
        let mut g2 = h2.wrapping_add(c);
        c = g2 >> 26;
        g2 &= 0x03ff_ffff;
        let mut g3 = h3.wrapping_add(c);
        c = g3 >> 26;
        g3 &= 0x03ff_ffff;
        let g4 = h4.wrapping_add(c).wrapping_sub(1 << 26);

        let mask = (g4 >> 63).wrapping_sub(1);
        h0 = (h0 & !mask) | (g0 & mask);
        h1 = (h1 & !mask) | (g1 & mask);
        h2 = (h2 & !mask) | (g2 & mask);
        h3 = (h3 & !mask) | (g3 & mask);
        h4 = (h4 & !mask) | (g4 & mask);

        let f0 = ((h0 | (h1 << 26)) & 0xffff_ffff) + self.pad[0] as u64;
        let mut f1 = (((h1 >> 6) | (h2 << 20)) & 0xffff_ffff) + self.pad[1] as u64;
        let mut f2 = (((h2 >> 12) | (h3 << 14)) & 0xffff_ffff) + self.pad[2] as u64;
        let mut f3 = (((h3 >> 18) | (h4 << 8)) & 0xffff_ffff) + self.pad[3] as u64;

        f1 += f0 >> 32;
        f2 += f1 >> 32;
        f3 += f2 >> 32;

        let mut tag = [0u8; TAG_LEN];
        tag[0..4].copy_from_slice(&(f0 as u32).to_le_bytes());
        tag[4..8].copy_from_slice(&(f1 as u32).to_le_bytes());
        tag[8..12].copy_from_slice(&(f2 as u32).to_le_bytes());
        tag[12..16].copy_from_slice(&(f3 as u32).to_le_bytes());

        self.h = [0; 5];
        self.r = [0; 5];
        self.s = [0; 4];
        self.pad = [0; 4];
        tag
    }
}

fn chacha20_poly1305_tag(
    key: &[u8; KEY_LEN],
    nonce: &[u8; NONCE_LEN],
    aad: &[u8],
    ciphertext: &[u8],
) -> [u8; TAG_LEN] {
    let mut block0 = chacha20_block(key, 0, nonce);
    let mut otk = [0u8; 32];
    otk.copy_from_slice(&block0[..32]);
    zeroize(&mut block0);

    let mut poly = Poly1305::new(&otk);
    zeroize(&mut otk);

    poly.update_padded16(aad);
    poly.update_padded16(ciphertext);

    let mut lens = [0u8; 16];
    lens[..8].copy_from_slice(&(aad.len() as u64).to_le_bytes());
    lens[8..16].copy_from_slice(&(ciphertext.len() as u64).to_le_bytes());
    poly.update_block(&lens, 1 << 24);

    poly.finalize()
}

fn chacha20_poly1305_seal_in_place(
    key: &[u8; KEY_LEN],
    nonce: &[u8; NONCE_LEN],
    aad: &[u8],
    data: &mut [u8],
) -> [u8; TAG_LEN] {
    chacha20_xor(key, 1, nonce, data);
    chacha20_poly1305_tag(key, nonce, aad, data)
}

fn chacha20_poly1305_verify_tag(
    key: &[u8; KEY_LEN],
    nonce: &[u8; NONCE_LEN],
    aad: &[u8],
    ciphertext: &[u8],
    tag: &[u8; TAG_LEN],
) -> bool {
    let expected = chacha20_poly1305_tag(key, nonce, aad, ciphertext);
    ct_eq(&expected, tag)
}

fn chacha20_poly1305_open_in_place(
    key: &[u8; KEY_LEN],
    nonce: &[u8; NONCE_LEN],
    aad: &[u8],
    data: &mut [u8],
    tag: &[u8; TAG_LEN],
) -> Result<(), CryptoError> {
    if !chacha20_poly1305_verify_tag(key, nonce, aad, data, tag) {
        return Err(CryptoError::AuthenticationFailed);
    }
    chacha20_xor(key, 1, nonce, data);
    Ok(())
}

// ---------------------------------------------------------------------------
// Unified AEAD primitives (zero-heap, slice-based)
// ---------------------------------------------------------------------------

/// Encrypts `data` in-place under `algorithm` and returns the 16-byte AEAD tag.
pub fn seal_in_place(
    algorithm: &EncryptionAlgorithm,
    key: &[u8; KEY_LEN],
    nonce: &[u8; NONCE_LEN],
    aad: &[u8],
    data: &mut [u8],
) -> [u8; TAG_LEN] {
    match algorithm {
        EncryptionAlgorithm::Aes256Gcm => aes256_gcm_seal_in_place(key, nonce, aad, data),
        EncryptionAlgorithm::ChaCha20Poly1305 => {
            chacha20_poly1305_seal_in_place(key, nonce, aad, data)
        }
    }
}

/// Verifies `tag` in constant time and decrypts `data` in-place under `algorithm`.
pub fn open_in_place(
    algorithm: &EncryptionAlgorithm,
    key: &[u8; KEY_LEN],
    nonce: &[u8; NONCE_LEN],
    aad: &[u8],
    data: &mut [u8],
    tag: &[u8; TAG_LEN],
) -> Result<(), CryptoError> {
    match algorithm {
        EncryptionAlgorithm::Aes256Gcm => aes256_gcm_open_in_place(key, nonce, aad, data, tag),
        EncryptionAlgorithm::ChaCha20Poly1305 => {
            chacha20_poly1305_open_in_place(key, nonce, aad, data, tag)
        }
    }
}

/// Verifies an AEAD authentication tag in constant time without decrypting.
pub fn verify_tag(
    algorithm: &EncryptionAlgorithm,
    key: &[u8; KEY_LEN],
    nonce: &[u8; NONCE_LEN],
    aad: &[u8],
    ciphertext: &[u8],
    tag: &[u8; TAG_LEN],
) -> bool {
    match algorithm {
        EncryptionAlgorithm::Aes256Gcm => aes256_gcm_verify_tag(key, nonce, aad, ciphertext, tag),
        EncryptionAlgorithm::ChaCha20Poly1305 => {
            chacha20_poly1305_verify_tag(key, nonce, aad, ciphertext, tag)
        }
    }
}

// ---------------------------------------------------------------------------
// Soroban Bytes envelope bridge (`nonce || ciphertext || tag`)
// ---------------------------------------------------------------------------

/// Encrypts `plaintext` using `key` and monotonic `counter`, returning an
/// authenticated envelope `nonce (12) || ciphertext (N) || tag (16)`.
pub fn encrypt_bytes(
    env: &Env,
    key: &EncryptionKey,
    counter: u64,
    plaintext: &Bytes,
) -> Result<Bytes, CryptoError> {
    let pt_len = plaintext.len() as usize;
    if pt_len > MAX_PAYLOAD_BYTES {
        return Err(CryptoError::PayloadTooLarge);
    }

    let mut raw_key = key.key_data.to_array();
    if let Err(err) = validate_key_material(&raw_key) {
        zeroize(&mut raw_key);
        return Err(err);
    }

    let nonce = match derive_nonce(key.version, counter) {
        Ok(n) => n,
        Err(err) => {
            zeroize(&mut raw_key);
            return Err(err);
        }
    };
    let aad = build_aad(key.version, &key.algorithm);

    let total_len = pt_len + OVERHEAD_LEN;
    let mut buf = [0u8; MAX_PAYLOAD_BYTES + OVERHEAD_LEN];
    buf[..NONCE_LEN].copy_from_slice(&nonce);
    if pt_len > 0 {
        plaintext.copy_into_slice(&mut buf[NONCE_LEN..NONCE_LEN + pt_len]);
    }

    let tag = seal_in_place(
        &key.algorithm,
        &raw_key,
        &nonce,
        &aad,
        &mut buf[NONCE_LEN..NONCE_LEN + pt_len],
    );
    buf[NONCE_LEN + pt_len..total_len].copy_from_slice(&tag);

    let out = Bytes::from_slice(env, &buf[..total_len]);
    zeroize(&mut raw_key);
    zeroize(&mut buf[..total_len]);
    Ok(out)
}

/// Verifies and decrypts an envelope `nonce (12) || ciphertext (N) || tag (16)`
/// produced by [`encrypt_bytes`]. Works for both active and retired keys.
pub fn decrypt_bytes(
    env: &Env,
    key: &EncryptionKey,
    envelope: &Bytes,
) -> Result<Bytes, CryptoError> {
    let total_len = envelope.len() as usize;
    if total_len < OVERHEAD_LEN {
        return Err(CryptoError::CiphertextTooShort);
    }
    let ct_len = total_len - OVERHEAD_LEN;
    if ct_len > MAX_PAYLOAD_BYTES {
        return Err(CryptoError::PayloadTooLarge);
    }

    let mut raw_key = key.key_data.to_array();
    if let Err(err) = validate_key_material(&raw_key) {
        zeroize(&mut raw_key);
        return Err(err);
    }

    let mut buf = [0u8; MAX_PAYLOAD_BYTES + OVERHEAD_LEN];
    envelope.copy_into_slice(&mut buf[..total_len]);

    let mut nonce = [0u8; NONCE_LEN];
    nonce.copy_from_slice(&buf[..NONCE_LEN]);
    let mut tag = [0u8; TAG_LEN];
    tag.copy_from_slice(&buf[NONCE_LEN + ct_len..total_len]);

    let aad = build_aad(key.version, &key.algorithm);
    let result = open_in_place(
        &key.algorithm,
        &raw_key,
        &nonce,
        &aad,
        &mut buf[NONCE_LEN..NONCE_LEN + ct_len],
        &tag,
    );

    let out = match result {
        Ok(()) => Ok(Bytes::from_slice(env, &buf[NONCE_LEN..NONCE_LEN + ct_len])),
        Err(err) => Err(err),
    };

    zeroize(&mut raw_key);
    zeroize(&mut buf[..total_len]);
    out
}

/// Cryptographically verifies that `envelope` carries a valid authentication
/// tag under `key` (and its version/algorithm AAD) without returning plaintext.
pub fn verify_envelope(key: &EncryptionKey, envelope: &Bytes) -> bool {
    let total_len = envelope.len() as usize;
    if total_len < OVERHEAD_LEN {
        return false;
    }
    let ct_len = total_len - OVERHEAD_LEN;
    if ct_len > MAX_PAYLOAD_BYTES {
        return false;
    }

    let mut raw_key = key.key_data.to_array();
    if validate_key_material(&raw_key).is_err() {
        zeroize(&mut raw_key);
        return false;
    }

    let mut buf = [0u8; MAX_PAYLOAD_BYTES + OVERHEAD_LEN];
    envelope.copy_into_slice(&mut buf[..total_len]);

    let mut nonce = [0u8; NONCE_LEN];
    nonce.copy_from_slice(&buf[..NONCE_LEN]);
    let mut tag = [0u8; TAG_LEN];
    tag.copy_from_slice(&buf[NONCE_LEN + ct_len..total_len]);
    let aad = build_aad(key.version, &key.algorithm);

    let valid = verify_tag(
        &key.algorithm,
        &raw_key,
        &nonce,
        &aad,
        &buf[NONCE_LEN..NONCE_LEN + ct_len],
        &tag,
    );

    zeroize(&mut raw_key);
    zeroize(&mut buf[..total_len]);
    valid
}

// ---------------------------------------------------------------------------
// Standalone KeyManager (versioned key lifecycle with rotation & zeroization)
// ---------------------------------------------------------------------------

/// A single versioned key entry managed by [`KeyManager`].
#[derive(Clone, Debug, PartialEq)]
pub struct ManagedKey {
    /// Monotonically increasing version number (1-based).
    pub version: u32,
    /// AEAD algorithm bound to this key.
    pub algorithm: EncryptionAlgorithm,
    key_bytes: [u8; KEY_LEN],
    /// Creation timestamp.
    pub created_at: u64,
    /// `true` while this is the active encryption key; `false` once retired.
    pub active: bool,
}

impl ManagedKey {
    /// Returns a reference to the 256-bit key bytes.
    pub fn key_bytes(&self) -> &[u8; KEY_LEN] {
        &self.key_bytes
    }

    /// Scrubs the key bytes in memory.
    pub fn zeroize_key(&mut self) {
        zeroize(&mut self.key_bytes);
        self.active = false;
    }
}

/// Bounded in-memory key manager supporting initial setup, atomic rotation,
/// decrypt-only access to retired versions, monotonic nonce counters, and
/// explicit memory zeroization.
pub struct KeyManager {
    slots: [Option<ManagedKey>; MAX_KEY_VERSIONS],
    current_version: u32,
    nonce_counter: u64,
}

impl Default for KeyManager {
    fn default() -> Self {
        Self::new()
    }
}

impl KeyManager {
    /// Creates an empty key manager with no active key.
    pub const fn new() -> Self {
        Self {
            slots: [const { None }; MAX_KEY_VERSIONS],
            current_version: 0,
            nonce_counter: 0,
        }
    }

    /// Returns the latest key version (`0` if no key has been set).
    pub fn current_version(&self) -> u32 {
        self.current_version
    }

    /// Sets the initial key (version 1). Fails if a key is already configured
    /// or if `key_bytes` is all zeros.
    pub fn set_initial_key(
        &mut self,
        algorithm: EncryptionAlgorithm,
        key_bytes: [u8; KEY_LEN],
        created_at: u64,
    ) -> Result<u32, CryptoError> {
        if self.current_version != 0 {
            return Err(CryptoError::KeyAlreadySet);
        }
        validate_key_material(&key_bytes)?;
        self.slots[0] = Some(ManagedKey {
            version: 1,
            algorithm,
            key_bytes,
            created_at,
            active: true,
        });
        self.current_version = 1;
        Ok(1)
    }

    /// Atomically retires the current active key and activates `version + 1`.
    pub fn rotate_key(
        &mut self,
        algorithm: EncryptionAlgorithm,
        key_bytes: [u8; KEY_LEN],
        created_at: u64,
    ) -> Result<u32, CryptoError> {
        if self.current_version == 0 {
            return Err(CryptoError::NoActiveKey);
        }
        validate_key_material(&key_bytes)?;

        let free_idx = self
            .slots
            .iter()
            .position(|slot| slot.is_none())
            .ok_or(CryptoError::KeyRingFull)?;

        for entry in self.slots.iter_mut().flatten() {
            entry.active = false;
        }

        let next_version = self
            .current_version
            .checked_add(1)
            .ok_or(CryptoError::InvalidKeyVersion)?;
        self.slots[free_idx] = Some(ManagedKey {
            version: next_version,
            algorithm,
            key_bytes,
            created_at,
            active: true,
        });
        self.current_version = next_version;
        Ok(next_version)
    }

    /// Returns the currently active key (for encryption).
    pub fn active_key(&self) -> Result<&ManagedKey, CryptoError> {
        self.slots
            .iter()
            .flatten()
            .find(|k| k.active)
            .ok_or(CryptoError::NoActiveKey)
    }

    /// Looks up any key version (active or retired) for decryption.
    pub fn get_key(&self, version: u32) -> Result<&ManagedKey, CryptoError> {
        if version == 0 || version > self.current_version {
            return Err(CryptoError::InvalidKeyVersion);
        }
        self.slots
            .iter()
            .flatten()
            .find(|k| k.version == version)
            .ok_or(CryptoError::KeyNotFound)
    }

    /// Encrypts `plaintext` into `out` using the active key, returning
    /// `(key_version, bytes_written)`.
    pub fn encrypt(
        &mut self,
        plaintext: &[u8],
        out: &mut [u8],
    ) -> Result<(u32, usize), CryptoError> {
        if plaintext.len() > MAX_PAYLOAD_BYTES {
            return Err(CryptoError::PayloadTooLarge);
        }
        let needed = plaintext.len() + OVERHEAD_LEN;
        if out.len() < needed {
            return Err(CryptoError::BufferTooSmall);
        }

        let next_counter = self
            .nonce_counter
            .checked_add(1)
            .ok_or(CryptoError::NonceOverflow)?;
        let active = self.active_key()?;
        let version = active.version;
        let algorithm = active.algorithm.clone();
        let mut key_bytes = active.key_bytes;

        let nonce = derive_nonce(version, next_counter)?;
        let aad = build_aad(version, &algorithm);
        self.nonce_counter = next_counter;

        out[..NONCE_LEN].copy_from_slice(&nonce);
        out[NONCE_LEN..NONCE_LEN + plaintext.len()].copy_from_slice(plaintext);
        let tag = seal_in_place(
            &algorithm,
            &key_bytes,
            &nonce,
            &aad,
            &mut out[NONCE_LEN..NONCE_LEN + plaintext.len()],
        );
        zeroize(&mut key_bytes);
        out[NONCE_LEN + plaintext.len()..needed].copy_from_slice(&tag);
        Ok((version, needed))
    }

    /// Decrypts `envelope` using `key_version` into `out`, returning the
    /// plaintext length on success.
    pub fn decrypt(
        &self,
        key_version: u32,
        envelope: &[u8],
        out: &mut [u8],
    ) -> Result<usize, CryptoError> {
        if envelope.len() < OVERHEAD_LEN {
            return Err(CryptoError::CiphertextTooShort);
        }
        let ct_len = envelope.len() - OVERHEAD_LEN;
        if ct_len > MAX_PAYLOAD_BYTES {
            return Err(CryptoError::PayloadTooLarge);
        }
        if out.len() < ct_len {
            return Err(CryptoError::BufferTooSmall);
        }

        let key = self.get_key(key_version)?;
        let mut nonce = [0u8; NONCE_LEN];
        nonce.copy_from_slice(&envelope[..NONCE_LEN]);
        let mut tag = [0u8; TAG_LEN];
        tag.copy_from_slice(&envelope[NONCE_LEN + ct_len..]);
        let aad = build_aad(key.version, &key.algorithm);

        out[..ct_len].copy_from_slice(&envelope[NONCE_LEN..NONCE_LEN + ct_len]);
        if let Err(err) = open_in_place(
            &key.algorithm,
            &key.key_bytes,
            &nonce,
            &aad,
            &mut out[..ct_len],
            &tag,
        ) {
            zeroize(&mut out[..ct_len]);
            return Err(err);
        }
        Ok(ct_len)
    }

    /// Scrubs all stored key material in memory and resets the manager.
    pub fn zeroize_all(&mut self) {
        for slot in self.slots.iter_mut() {
            if let Some(entry) = slot.as_mut() {
                entry.zeroize_key();
            }
            *slot = None;
        }
        self.current_version = 0;
    }
}
