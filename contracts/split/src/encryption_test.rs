#![cfg(test)]

extern crate std;

use soroban_sdk::{
    testutils::{Address as _, Events as _, Ledger},
    Address, Bytes, BytesN, Env, Symbol,
};

use crate::encryption::{
    build_aad, ct_eq, key_fingerprint, open_in_place, seal_in_place, validate_key_material,
    verify_tag, zeroize, CryptoError, KeyManager, KEY_LEN, MAX_AUDIT_ENTRIES, MAX_KEY_VERSIONS,
    MAX_PAYLOAD_BYTES, NONCE_LEN, OVERHEAD_LEN, TAG_LEN,
};
use crate::types::EncryptionAlgorithm;
use crate::{SplitContract, SplitContractClient};

fn setup_contract() -> (Env, Address, Address) {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().set_timestamp(1_700_000_000);

    let contract_id = env.register(SplitContract, ());
    let token_admin = Address::generate(&env);
    let token_id = env
        .register_stellar_asset_contract_v2(token_admin)
        .address();

    let admin = Address::generate(&env);
    let treasury = Address::generate(&env);
    let client = SplitContractClient::new(&env, &contract_id);
    client.initialize(
        &admin,
        &0_i128,
        &treasury,
        &token_id,
        &0_u32,
        &None,
        &0_u32,
        &0_u32,
        &0_u64,
    );

    (env, contract_id, admin)
}

fn sample_key(seed: u8) -> [u8; KEY_LEN] {
    let mut k = [0u8; KEY_LEN];
    for (i, b) in k.iter_mut().enumerate() {
        *b = seed.wrapping_add((i as u8).wrapping_mul(7)).wrapping_add(1);
    }
    k
}

// ---------------------------------------------------------------------------
// Test 1: Encryption algorithms match official NIST SP 800-38D & RFC 8439 vectors
// ---------------------------------------------------------------------------

#[test]
fn test_1_encryption_algorithms_standard_vectors() {
    // --- AES-256-GCM: NIST SP 800-38D Test Case 13 (empty plaintext & AAD) ---
    {
        let key = [0u8; 32];
        let nonce = [0u8; 12];
        let mut buf: [u8; 0] = [];
        let tag = seal_in_place(&EncryptionAlgorithm::Aes256Gcm, &key, &nonce, &[], &mut buf);
        let expected_tag: [u8; 16] = [
            0x53, 0x0f, 0x8a, 0xfb, 0xc7, 0x45, 0x36, 0xb9, 0xa9, 0x63, 0xb4, 0xf1, 0xc4, 0xcb,
            0x73, 0x8b,
        ];
        assert_eq!(tag, expected_tag, "AES-256-GCM NIST TC13 tag mismatch");
        assert!(verify_tag(
            &EncryptionAlgorithm::Aes256Gcm,
            &key,
            &nonce,
            &[],
            &buf,
            &tag
        ));
        open_in_place(
            &EncryptionAlgorithm::Aes256Gcm,
            &key,
            &nonce,
            &[],
            &mut buf,
            &tag,
        )
        .expect("NIST TC13 open should succeed");
    }

    // --- AES-256-GCM: NIST SP 800-38D Test Case 16 (60-byte PT + 20-byte AAD) ---
    {
        let key: [u8; 32] = [
            0xfe, 0xff, 0xe9, 0x92, 0x86, 0x65, 0x73, 0x1c, 0x6d, 0x6a, 0x8f, 0x94, 0x67, 0x30,
            0x83, 0x08, 0xfe, 0xff, 0xe9, 0x92, 0x86, 0x65, 0x73, 0x1c, 0x6d, 0x6a, 0x8f, 0x94,
            0x67, 0x30, 0x83, 0x08,
        ];
        let nonce: [u8; 12] = [
            0xca, 0xfe, 0xba, 0xbe, 0xfa, 0xce, 0xdb, 0xad, 0xde, 0xca, 0xf8, 0x88,
        ];
        let aad: [u8; 20] = [
            0xfe, 0xed, 0xfa, 0xce, 0xde, 0xad, 0xbe, 0xef, 0xfe, 0xed, 0xfa, 0xce, 0xde, 0xad,
            0xbe, 0xef, 0xab, 0xad, 0xda, 0xd2,
        ];
        let pt: [u8; 60] = [
            0xd9, 0x31, 0x32, 0x25, 0xf8, 0x84, 0x06, 0xe5, 0xa5, 0x59, 0x09, 0xc5, 0xaf, 0xf5,
            0x26, 0x9a, 0x86, 0xa7, 0xa9, 0x53, 0x15, 0x34, 0xf7, 0xda, 0x2e, 0x4c, 0x30, 0x3d,
            0x8a, 0x31, 0x8a, 0x72, 0x1c, 0x3c, 0x0c, 0x95, 0x95, 0x68, 0x09, 0x53, 0x2f, 0xcf,
            0x0e, 0x24, 0x49, 0xa6, 0xb5, 0x25, 0xb1, 0x6a, 0xed, 0xf5, 0xaa, 0x0d, 0xe6, 0x57,
            0xba, 0x63, 0x7b, 0x39,
        ];
        let expected_ct: [u8; 60] = [
            0x52, 0x2d, 0xc1, 0xf0, 0x99, 0x56, 0x7d, 0x07, 0xf4, 0x7f, 0x37, 0xa3, 0x2a, 0x84,
            0x42, 0x7d, 0x64, 0x3a, 0x8c, 0xdc, 0xbf, 0xe5, 0xc0, 0xc9, 0x75, 0x98, 0xa2, 0xbd,
            0x25, 0x55, 0xd1, 0xaa, 0x8c, 0xb0, 0x8e, 0x48, 0x59, 0x0d, 0xbb, 0x3d, 0xa7, 0xb0,
            0x8b, 0x10, 0x56, 0x82, 0x88, 0x38, 0xc5, 0xf6, 0x1e, 0x63, 0x93, 0xba, 0x7a, 0x0a,
            0xbc, 0xc9, 0xf6, 0x62,
        ];
        let expected_tag: [u8; 16] = [
            0x76, 0xfc, 0x6e, 0xce, 0x0f, 0x4e, 0x17, 0x68, 0xcd, 0xdf, 0x88, 0x53, 0xbb, 0x2d,
            0x55, 0x1b,
        ];

        let mut buf = pt;
        let tag = seal_in_place(&EncryptionAlgorithm::Aes256Gcm, &key, &nonce, &aad, &mut buf);
        assert_eq!(buf, expected_ct, "AES-256-GCM NIST TC16 ciphertext mismatch");
        assert_eq!(tag, expected_tag, "AES-256-GCM NIST TC16 tag mismatch");

        open_in_place(
            &EncryptionAlgorithm::Aes256Gcm,
            &key,
            &nonce,
            &aad,
            &mut buf,
            &tag,
        )
        .expect("NIST TC16 open should succeed");
        assert_eq!(buf, pt, "AES-256-GCM NIST TC16 roundtrip mismatch");
    }

    // --- ChaCha20-Poly1305: RFC 8439 Section 2.8.2 test vector ---
    {
        let key: [u8; 32] = [
            0x80, 0x81, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x8b, 0x8c, 0x8d,
            0x8e, 0x8f, 0x90, 0x91, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0x9b,
            0x9c, 0x9d, 0x9e, 0x9f,
        ];
        let nonce: [u8; 12] = [
            0x07, 0x00, 0x00, 0x00, 0x40, 0x41, 0x42, 0x43, 0x44, 0x45, 0x46, 0x47,
        ];
        let aad: [u8; 12] = [
            0x50, 0x51, 0x52, 0x53, 0xc0, 0xc1, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7,
        ];
        let pt = b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it.";
        let expected_ct: [u8; 114] = [
            0xd3, 0x1a, 0x8d, 0x34, 0x64, 0x8e, 0x60, 0xdb, 0x7b, 0x86, 0xaf, 0xbc, 0x53, 0xef,
            0x7e, 0xc2, 0xa4, 0xad, 0xed, 0x51, 0x29, 0x6e, 0x08, 0xfe, 0xa9, 0xe2, 0xb5, 0xa7,
            0x36, 0xee, 0x62, 0xd6, 0x3d, 0xbe, 0xa4, 0x5e, 0x8c, 0xa9, 0x67, 0x12, 0x82, 0xfa,
            0xfb, 0x69, 0xda, 0x92, 0x72, 0x8b, 0x1a, 0x71, 0xde, 0x0a, 0x9e, 0x06, 0x0b, 0x29,
            0x05, 0xd6, 0xa5, 0xb6, 0x7e, 0xcd, 0x3b, 0x36, 0x92, 0xdd, 0xbd, 0x7f, 0x2d, 0x77,
            0x8b, 0x8c, 0x98, 0x03, 0xae, 0xe3, 0x28, 0x09, 0x1b, 0x58, 0xfa, 0xb3, 0x24, 0xe4,
            0xfa, 0xd6, 0x75, 0x94, 0x55, 0x85, 0x80, 0x8b, 0x48, 0x31, 0xd7, 0xbc, 0x3f, 0xf4,
            0xde, 0xf0, 0x8e, 0x4b, 0x7a, 0x9d, 0xe5, 0x76, 0xd2, 0x65, 0x86, 0xce, 0xc6, 0x4b,
            0x61, 0x16,
        ];
        let expected_tag: [u8; 16] = [
            0x1a, 0xe1, 0x0b, 0x59, 0x4f, 0x09, 0xe2, 0x6a, 0x7e, 0x90, 0x2e, 0xcb, 0xd0, 0x60,
            0x06, 0x91,
        ];

        let mut buf = *pt;
        let tag = seal_in_place(
            &EncryptionAlgorithm::ChaCha20Poly1305,
            &key,
            &nonce,
            &aad,
            &mut buf,
        );
        assert_eq!(buf, expected_ct, "ChaCha20-Poly1305 RFC 8439 ct mismatch");
        assert_eq!(tag, expected_tag, "ChaCha20-Poly1305 RFC 8439 tag mismatch");

        open_in_place(
            &EncryptionAlgorithm::ChaCha20Poly1305,
            &key,
            &nonce,
            &aad,
            &mut buf,
            &tag,
        )
        .expect("RFC 8439 open should succeed");
        assert_eq!(&buf, pt, "ChaCha20-Poly1305 RFC 8439 roundtrip mismatch");
    }
}

// ---------------------------------------------------------------------------
// Test 2: End-to-end encrypt/decrypt roundtrips for both algorithms & payloads
// ---------------------------------------------------------------------------

#[test]
fn test_2_encrypt_decrypt_roundtrip_both_algorithms() {
    for algorithm in [
        EncryptionAlgorithm::Aes256Gcm,
        EncryptionAlgorithm::ChaCha20Poly1305,
    ] {
        let (env, contract_id, admin) = setup_contract();
        let client = SplitContractClient::new(&env, &contract_id);
        let caller = Address::generate(&env);

        let key_bytes = BytesN::from_array(&env, &sample_key(0x21));
        client.set_encryption_key(&admin, &algorithm, &key_bytes);
        assert_eq!(client.get_encryption_key_version(), 1);

        let mut all_bytes = [0u8; 256];
        for (i, b) in all_bytes.iter_mut().enumerate() {
            *b = i as u8;
        }
        let samples: [&[u8]; 9] = [
            b"",
            b"X",
            &[0xaa; 15],
            &[0xbb; 16],
            &[0xcc; 17],
            &[0xdd; 32],
            &[0xee; 64],
            br#"{"invoice_id":42,"payer_tax_id":"US-99-1234567","memo":"Q4 payroll"}"#,
            &all_bytes,
        ];

        for sample in samples {
            let pt = Bytes::from_slice(&env, sample);
            let ct = client.encrypt_data(&caller, &pt);

            assert_eq!(
                ct.len() as usize,
                sample.len() + OVERHEAD_LEN,
                "envelope must have exact nonce (12) + tag (16) overhead"
            );
            if !sample.is_empty() {
                assert_ne!(ct, pt, "ciphertext must never equal plaintext");
            }

            let recovered = client.decrypt_data(&caller, &ct, &1);
            assert_eq!(recovered, pt, "decrypted payload must match original");
        }

        let sensitive = Bytes::from_slice(&env, b"secret-recipient-routing-info");
        let ct_a = client.encrypt_data(&caller, &sensitive);
        let ct_b = client.encrypt_data(&caller, &sensitive);
        assert_ne!(
            ct_a, ct_b,
            "repeated encryptions must use unique nonces and yield distinct ciphertexts"
        );
        assert_eq!(client.decrypt_data(&caller, &ct_a, &1), sensitive);
        assert_eq!(client.decrypt_data(&caller, &ct_b, &1), sensitive);
    }
}

// ---------------------------------------------------------------------------
// Test 3: Key management lifecycle, atomic rotation, and historical decryption
// ---------------------------------------------------------------------------

#[test]
fn test_3_key_management_lifecycle_and_rotation() {
    let (env, contract_id, admin) = setup_contract();
    let client = SplitContractClient::new(&env, &contract_id);
    let caller = Address::generate(&env);

    assert_eq!(client.get_encryption_key_version(), 0);

    let k1 = BytesN::from_array(&env, &sample_key(0x10));
    assert!(client
        .try_rotate_encryption_key(&admin, &EncryptionAlgorithm::Aes256Gcm, &k1)
        .is_err());

    client.set_encryption_key(&admin, &EncryptionAlgorithm::Aes256Gcm, &k1);
    assert_eq!(client.get_encryption_key_version(), 1);
    assert!(client
        .try_set_encryption_key(&admin, &EncryptionAlgorithm::Aes256Gcm, &k1)
        .is_err());

    let msg_v1 = Bytes::from_slice(&env, b"sensitive-payload-v1");
    let ct_v1 = client.encrypt_data(&caller, &msg_v1);

    let k2 = BytesN::from_array(&env, &sample_key(0x40));
    client.rotate_encryption_key(&admin, &EncryptionAlgorithm::ChaCha20Poly1305, &k2);
    assert_eq!(client.get_encryption_key_version(), 2);

    let msg_v2 = Bytes::from_slice(&env, b"sensitive-payload-v2");
    let ct_v2 = client.encrypt_data(&caller, &msg_v2);

    let k3 = BytesN::from_array(&env, &sample_key(0x70));
    client.rotate_encryption_key(&admin, &EncryptionAlgorithm::Aes256Gcm, &k3);
    assert_eq!(client.get_encryption_key_version(), 3);

    let msg_v3 = Bytes::from_slice(&env, b"sensitive-payload-v3");
    let ct_v3 = client.encrypt_data(&caller, &msg_v3);

    assert_eq!(client.decrypt_data(&caller, &ct_v1, &1), msg_v1);
    assert_eq!(client.decrypt_data(&caller, &ct_v2, &2), msg_v2);
    assert_eq!(client.decrypt_data(&caller, &ct_v3, &3), msg_v3);

    let mut km = KeyManager::new();
    assert_eq!(km.active_key(), Err(CryptoError::NoActiveKey));
    assert_eq!(
        km.set_initial_key(EncryptionAlgorithm::Aes256Gcm, sample_key(1), 100),
        Ok(1)
    );
    assert_eq!(
        km.set_initial_key(EncryptionAlgorithm::Aes256Gcm, sample_key(2), 101),
        Err(CryptoError::KeyAlreadySet)
    );
    for v in 2..=(MAX_KEY_VERSIONS as u32) {
        assert_eq!(
            km.rotate_key(
                EncryptionAlgorithm::ChaCha20Poly1305,
                sample_key(v as u8),
                100 + v as u64
            ),
            Ok(v)
        );
        assert!(!km.get_key(v - 1).expect("retired key exists").active);
        assert!(km.active_key().expect("active key exists").active);
    }
    assert_eq!(
        km.rotate_key(EncryptionAlgorithm::Aes256Gcm, sample_key(99), 999),
        Err(CryptoError::KeyRingFull)
    );
}

// ---------------------------------------------------------------------------
// Test 4: Key security guards, access control, constant-time eq & zeroization
// ---------------------------------------------------------------------------

#[test]
fn test_4_key_security_guards_and_zeroization() {
    let (env, contract_id, admin) = setup_contract();
    let client = SplitContractClient::new(&env, &contract_id);
    let attacker = Address::generate(&env);

    let zero_key = [0u8; KEY_LEN];
    assert_eq!(validate_key_material(&zero_key), Err(CryptoError::WeakKey));
    assert!(client
        .try_set_encryption_key(
            &admin,
            &EncryptionAlgorithm::Aes256Gcm,
            &BytesN::from_array(&env, &zero_key),
        )
        .is_err());

    let valid_key = BytesN::from_array(&env, &sample_key(0x55));
    assert!(client
        .try_set_encryption_key(&attacker, &EncryptionAlgorithm::Aes256Gcm, &valid_key)
        .is_err());
    assert_eq!(client.get_encryption_key_version(), 0);

    client.set_encryption_key(&admin, &EncryptionAlgorithm::Aes256Gcm, &valid_key);
    let next_key = BytesN::from_array(&env, &sample_key(0x66));
    assert!(client
        .try_rotate_encryption_key(&attacker, &EncryptionAlgorithm::ChaCha20Poly1305, &next_key)
        .is_err());
    assert!(client
        .try_rotate_encryption_key(
            &admin,
            &EncryptionAlgorithm::ChaCha20Poly1305,
            &BytesN::from_array(&env, &zero_key),
        )
        .is_err());
    assert_eq!(client.get_encryption_key_version(), 1);

    let ct = client.encrypt_data(&attacker, &Bytes::from_slice(&env, b"secret"));
    assert!(client.try_decrypt_data(&attacker, &ct, &0).is_err());
    assert!(client.try_decrypt_data(&attacker, &ct, &2).is_err());
    assert!(client.try_validate_encryption(&ct, &0).is_err());
    assert!(client.try_validate_encryption(&ct, &2).is_err());

    assert!(ct_eq(b"16-byte-mac-tag!", b"16-byte-mac-tag!"));
    assert!(!ct_eq(b"16-byte-mac-tag!", b"16-byte-mac-tag?"));
    assert!(!ct_eq(b"short", b"longer"));

    let raw_key = sample_key(0x88);
    let key_record = crate::types::EncryptionKey {
        algorithm: EncryptionAlgorithm::ChaCha20Poly1305,
        version: 1,
        key_data: BytesN::from_array(&env, &raw_key),
        created_at: 100,
        active: true,
    };
    let fp = key_fingerprint(&env, &key_record);
    assert_ne!(
        fp.to_array(),
        raw_key,
        "key fingerprint must never expose raw key bytes"
    );

    let mut sensitive_buf = raw_key;
    zeroize(&mut sensitive_buf);
    assert_eq!(sensitive_buf, [0u8; KEY_LEN], "zeroize must wipe key bytes");

    let mut km = KeyManager::new();
    km.set_initial_key(EncryptionAlgorithm::Aes256Gcm, raw_key, 100)
        .expect("initial key set");
    km.zeroize_all();
    assert_eq!(km.current_version(), 0);
    assert_eq!(km.active_key(), Err(CryptoError::NoActiveKey));
}

// ---------------------------------------------------------------------------
// Test 5: Decryption tamper detection, truncation, wrong key & algorithm mismatch
// ---------------------------------------------------------------------------

#[test]
fn test_5_decryption_tamper_and_wrong_key_detection() {
    for algorithm in [
        EncryptionAlgorithm::Aes256Gcm,
        EncryptionAlgorithm::ChaCha20Poly1305,
    ] {
        let (env, contract_id, admin) = setup_contract();
        let client = SplitContractClient::new(&env, &contract_id);
        let caller = Address::generate(&env);

        let k1 = BytesN::from_array(&env, &sample_key(0x31));
        let k2 = BytesN::from_array(&env, &sample_key(0x32));
        client.set_encryption_key(&admin, &algorithm, &k1);

        let pt = Bytes::from_slice(&env, b"top-secret-invoice-recipient-details");
        let ct = client.encrypt_data(&caller, &pt);
        let total = ct.len() as usize;
        let mut raw = [0u8; 128];
        ct.copy_into_slice(&mut raw[..total]);

        let mut bad_nonce = raw;
        bad_nonce[0] ^= 0x01;
        assert!(client
            .try_decrypt_data(&caller, &Bytes::from_slice(&env, &bad_nonce[..total]), &1)
            .is_err());

        let mut bad_body = raw;
        bad_body[NONCE_LEN + 3] ^= 0x80;
        assert!(client
            .try_decrypt_data(&caller, &Bytes::from_slice(&env, &bad_body[..total]), &1)
            .is_err());

        let mut bad_tag = raw;
        bad_tag[total - 1] ^= 0x40;
        assert!(client
            .try_decrypt_data(&caller, &Bytes::from_slice(&env, &bad_tag[..total]), &1)
            .is_err());

        assert!(client
            .try_decrypt_data(&caller, &Bytes::from_slice(&env, &raw[..OVERHEAD_LEN - 1]), &1)
            .is_err());

        client.rotate_encryption_key(&admin, &algorithm, &k2);
        assert!(client.try_decrypt_data(&caller, &ct, &2).is_err());

        let other_alg = match algorithm {
            EncryptionAlgorithm::Aes256Gcm => EncryptionAlgorithm::ChaCha20Poly1305,
            EncryptionAlgorithm::ChaCha20Poly1305 => EncryptionAlgorithm::Aes256Gcm,
        };
        let mut nonce = [0u8; NONCE_LEN];
        nonce.copy_from_slice(&raw[..NONCE_LEN]);
        let mut tag = [0u8; TAG_LEN];
        tag.copy_from_slice(&raw[total - TAG_LEN..total]);
        let mut body = [0u8; 128];
        let body_len = total - OVERHEAD_LEN;
        body[..body_len].copy_from_slice(&raw[NONCE_LEN..NONCE_LEN + body_len]);
        let wrong_aad = build_aad(1, &other_alg);
        assert_eq!(
            open_in_place(
                &other_alg,
                &k1.to_array(),
                &nonce,
                &wrong_aad,
                &mut body[..body_len],
                &tag
            ),
            Err(CryptoError::AuthenticationFailed)
        );
    }
}

// ---------------------------------------------------------------------------
// Test 6: Encryption validation, event emission, and bounded audit trail
// ---------------------------------------------------------------------------

#[test]
fn test_6_encryption_validation_and_audit_trail() {
    let (env, contract_id, admin) = setup_contract();
    let client = SplitContractClient::new(&env, &contract_id);
    let caller = Address::generate(&env);

    let k1 = BytesN::from_array(&env, &sample_key(0x91));
    client.set_encryption_key(&admin, &EncryptionAlgorithm::Aes256Gcm, &k1);

    let plaintext = Bytes::from_slice(&env, b"kyc-sensitive-record-001");
    let ct = client.encrypt_data(&caller, &plaintext);

    let val_ok = client.validate_encryption(&ct, &1);
    assert!(val_ok.valid);
    assert_eq!(val_ok.key_version, 1);
    assert_eq!(val_ok.error, Symbol::new(&env, "ok"));

    let unknown = Bytes::from_slice(&env, b"never-encrypted-by-contract-envelope-bytes");
    let val_missing = client.validate_encryption(&unknown, &1);
    assert!(!val_missing.valid);
    assert_eq!(val_missing.error, Symbol::new(&env, "hash_mismatch"));

    let pt = client.decrypt_data(&caller, &ct, &1);
    assert_eq!(pt, plaintext);

    let k2 = BytesN::from_array(&env, &sample_key(0x92));
    client.rotate_encryption_key(&admin, &EncryptionAlgorithm::ChaCha20Poly1305, &k2);

    let val_retired = client.validate_encryption(&ct, &1);
    assert!(!val_retired.valid);
    assert_eq!(val_retired.error, Symbol::new(&env, "key_inactive"));

    let audit = client.get_encryption_audit();
    assert_eq!(audit.len(), 7);
    assert_eq!(audit.get(0).expect("entry 0").actor, admin);
    assert_eq!(audit.get(1).expect("entry 1").actor, caller);
    assert_eq!(audit.get(4).expect("entry 4").actor, caller);
    assert_eq!(audit.get(5).expect("entry 5").actor, admin);

    for entry in audit.iter() {
        assert_ne!(entry.data_hash.to_array(), k1.to_array());
        assert_ne!(entry.data_hash.to_array(), k2.to_array());
    }

    assert!(
        !env.events().all().events().is_empty(),
        "encryption operations must emit Soroban events"
    );

    let small = Bytes::from_slice(&env, b"ping");
    for _ in 0..MAX_AUDIT_ENTRIES {
        client.encrypt_data(&caller, &small);
    }
    assert_eq!(client.get_encryption_audit().len(), MAX_AUDIT_ENTRIES);
}

// ---------------------------------------------------------------------------
// Test 7: Performance bounds, payload limits, and Soroban compute budget
// ---------------------------------------------------------------------------

#[test]
fn test_7_encryption_performance_and_soroban_budget() {
    {
        let mut km = KeyManager::new();
        km.set_initial_key(EncryptionAlgorithm::ChaCha20Poly1305, sample_key(0xaa), 1)
            .expect("key init");
        let oversized = [0x42u8; MAX_PAYLOAD_BYTES + 1];
        let mut out = [0u8; MAX_PAYLOAD_BYTES + OVERHEAD_LEN + 16];
        assert_eq!(
            km.encrypt(&oversized, &mut out),
            Err(CryptoError::PayloadTooLarge)
        );
    }

    const SOROBAN_TX_CPU_LIMIT: u64 = 100_000_000;

    for algorithm in [
        EncryptionAlgorithm::Aes256Gcm,
        EncryptionAlgorithm::ChaCha20Poly1305,
    ] {
        let (env, contract_id, admin) = setup_contract();
        let client = SplitContractClient::new(&env, &contract_id);
        let caller = Address::generate(&env);

        let key = BytesN::from_array(&env, &sample_key(0xb1));
        client.set_encryption_key(&admin, &algorithm, &key);

        for payload_size in [1024usize, MAX_PAYLOAD_BYTES] {
            let mut raw = [0u8; MAX_PAYLOAD_BYTES];
            for (i, b) in raw[..payload_size].iter_mut().enumerate() {
                *b = ((i * 31) & 0xff) as u8;
            }
            let payload = Bytes::from_slice(&env, &raw[..payload_size]);

            env.cost_estimate().budget().reset_unlimited();
            let encrypted = client.encrypt_data(&caller, &payload);
            let enc_cpu = env.cost_estimate().budget().cpu_instruction_cost();

            env.cost_estimate().budget().reset_unlimited();
            let decrypted = client.decrypt_data(&caller, &encrypted, &1);
            let dec_cpu = env.cost_estimate().budget().cpu_instruction_cost();

            assert_eq!(decrypted, payload);
            assert_eq!(encrypted.len() as usize, payload_size + OVERHEAD_LEN);
            assert!(
                enc_cpu < SOROBAN_TX_CPU_LIMIT,
                "encrypt({:?}, {}B) exceeded Soroban tx CPU budget: {}",
                algorithm,
                payload_size,
                enc_cpu
            );
            assert!(
                dec_cpu < SOROBAN_TX_CPU_LIMIT,
                "decrypt({:?}, {}B) exceeded Soroban tx CPU budget: {}",
                algorithm,
                payload_size,
                dec_cpu
            );
        }

        let mut oversized_vec = [0u8; MAX_PAYLOAD_BYTES + 1];
        oversized_vec[0] = 1;
        let oversized = Bytes::from_slice(&env, &oversized_vec);
        assert!(
            client.try_encrypt_data(&caller, &oversized).is_err(),
            "contract must reject payload exceeding MAX_PAYLOAD_BYTES"
        );
    }

    let mut km = KeyManager::new();
    km.set_initial_key(EncryptionAlgorithm::Aes256Gcm, sample_key(0xc1), 1)
        .expect("init AES");
    let block = [0x5au8; 1024];
    let mut env_buf = [0u8; 1024 + OVERHEAD_LEN];
    let mut pt_buf = [0u8; 1024];

    for i in 0..50u32 {
        if i == 25 {
            km.rotate_key(EncryptionAlgorithm::ChaCha20Poly1305, sample_key(0xc2), 2)
                .expect("rotate to ChaCha20");
        }
        let (ver, ct_len) = km.encrypt(&block, &mut env_buf).expect("fast encrypt");
        let pt_len = km
            .decrypt(ver, &env_buf[..ct_len], &mut pt_buf)
            .expect("fast decrypt");
        assert_eq!(pt_len, block.len());
        assert_eq!(&pt_buf[..pt_len], &block[..]);
    }
}
