//! Dispute evidence management (issue #1348).
//!
//! Provides a bounded, self-contained store for dispute evidence files:
//! metadata validation, content hashing for uploads, verification of the
//! uploaded hash, duplicate protection, and expiry-based retention pruning.

use soroban_sdk::{contracttype, Address, Bytes, BytesN, Env, Vec};

/// Maximum evidence files stored per dispute.
pub const MAX_EVIDENCE_PER_DISPUTE: u32 = 64;
/// Maximum accepted evidence file size in bytes (5 MiB).
pub const MAX_FILE_SIZE_BYTES: u32 = 5 * 1024 * 1024;
/// Maximum length of an evidence file name.
pub const MAX_FILE_NAME_BYTES: u32 = 128;
/// Maximum length of a content type string.
pub const MAX_CONTENT_TYPE_BYTES: u32 = 64;
/// How long evidence is retained after upload (180 days).
pub const EVIDENCE_RETENTION_SECS: u64 = 180 * 24 * 60 * 60;

#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EvidenceStatus {
    Pending,
    Verified,
    Rejected,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EvidenceError {
    InvalidDispute,
    InvalidMetadata,
    EmptyFile,
    FileTooLarge,
    Duplicate,
    CapacityExceeded,
    NotFound,
    AlreadyVerified,
    RetentionExpired,
    HashMismatch,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EvidenceFile {
    pub name: Bytes,
    pub content_type: Bytes,
    pub size: u32,
    pub sha256: BytesN<32>,
    pub storage_uri: Bytes,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EvidenceRecord {
    pub id: u64,
    pub dispute_id: u64,
    pub submitter: Address,
    pub file: EvidenceFile,
    pub description: Bytes,
    pub status: EvidenceStatus,
    pub uploaded_at: u64,
    pub verified_at: Option<u64>,
    pub verifier: Option<Address>,
    pub expires_at: u64,
}

/// Compute the SHA-256 digest stored alongside uploaded evidence content.
pub fn hash_content(env: &Env, content: &Bytes) -> BytesN<32> {
    env.crypto().sha256(content).into()
}

/// Validate upload metadata independently of file content.
pub fn validate_metadata(
    name: &Bytes,
    content_type: &Bytes,
    size: u32,
) -> Result<(), EvidenceError> {
    if name.is_empty()
        || content_type.is_empty()
        || name.len() > MAX_FILE_NAME_BYTES
        || content_type.len() > MAX_CONTENT_TYPE_BYTES
    {
        return Err(EvidenceError::InvalidMetadata);
    }
    if size == 0 {
        return Err(EvidenceError::EmptyFile);
    }
    if size > MAX_FILE_SIZE_BYTES {
        return Err(EvidenceError::FileTooLarge);
    }
    Ok(())
}

#[derive(Clone, Debug)]
pub struct EvidenceStore {
    next_id: u64,
    records: Vec<EvidenceRecord>,
}

impl EvidenceStore {
    pub fn new(env: &Env) -> Self {
        Self {
            next_id: 1,
            records: Vec::new(env),
        }
    }

    /// Store uploaded evidence content and return the persisted record.
    ///
    /// The content hash is computed on-chain from `content`; duplicate content
    /// (same SHA-256) for a dispute is rejected.
    #[allow(clippy::too_many_arguments)]
    pub fn upload(
        &mut self,
        env: &Env,
        dispute_id: u64,
        submitter: Address,
        name: Bytes,
        content_type: Bytes,
        content: Bytes,
        storage_uri: Bytes,
        description: Bytes,
        now: u64,
    ) -> Result<EvidenceRecord, EvidenceError> {
        if dispute_id == 0 {
            return Err(EvidenceError::InvalidDispute);
        }
        if content.is_empty() {
            return Err(EvidenceError::EmptyFile);
        }
        if content.len() > MAX_FILE_SIZE_BYTES {
            return Err(EvidenceError::FileTooLarge);
        }
        validate_metadata(&name, &content_type, content.len())?;
        if storage_uri.is_empty() {
            return Err(EvidenceError::InvalidMetadata);
        }

        let sha256 = hash_content(env, &content);
        let mut count: u32 = 0;
        for record in self.records.iter() {
            if record.dispute_id == dispute_id {
                count = count.saturating_add(1);
                if record.file.sha256 == sha256 {
                    return Err(EvidenceError::Duplicate);
                }
            }
        }
        if count >= MAX_EVIDENCE_PER_DISPUTE {
            return Err(EvidenceError::CapacityExceeded);
        }

        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        let record = EvidenceRecord {
            id,
            dispute_id,
            submitter,
            file: EvidenceFile {
                name,
                content_type,
                size: content.len(),
                sha256,
                storage_uri,
            },
            description,
            status: EvidenceStatus::Pending,
            uploaded_at: now,
            verified_at: None,
            verifier: None,
            expires_at: now.saturating_add(EVIDENCE_RETENTION_SECS),
        };
        self.records.push_back(record.clone());
        Ok(record)
    }

    /// Verify pending evidence by re-supplying its expected content hash.
    pub fn verify(
        &mut self,
        id: u64,
        verifier: Address,
        expected_hash: &BytesN<32>,
        now: u64,
    ) -> Result<(), EvidenceError> {
        for index in 0..self.records.len() {
            let mut record = self.records.get(index).unwrap();
            if record.id != id {
                continue;
            }
            match record.status {
                EvidenceStatus::Verified => return Err(EvidenceError::AlreadyVerified),
                EvidenceStatus::Rejected => return Err(EvidenceError::InvalidMetadata),
                EvidenceStatus::Pending => {}
            }
            if now > record.expires_at {
                return Err(EvidenceError::RetentionExpired);
            }
            if record.file.sha256 != *expected_hash {
                return Err(EvidenceError::HashMismatch);
            }
            record.status = EvidenceStatus::Verified;
            record.verified_at = Some(now);
            record.verifier = Some(verifier);
            self.records.set(index, record);
            return Ok(());
        }
        Err(EvidenceError::NotFound)
    }

    /// Reject pending evidence (for example, failed authenticity checks).
    pub fn reject(
        &mut self,
        id: u64,
        verifier: Address,
        now: u64,
    ) -> Result<(), EvidenceError> {
        for index in 0..self.records.len() {
            let mut record = self.records.get(index).unwrap();
            if record.id != id {
                continue;
            }
            if record.status != EvidenceStatus::Pending {
                return Err(EvidenceError::InvalidMetadata);
            }
            record.status = EvidenceStatus::Rejected;
            record.verified_at = Some(now);
            record.verifier = Some(verifier);
            self.records.set(index, record);
            return Ok(());
        }
        Err(EvidenceError::NotFound)
    }

    pub fn get(&self, id: u64) -> Option<EvidenceRecord> {
        self.records.iter().find(|record| record.id == id)
    }

    pub fn list_for_dispute(&self, env: &Env, dispute_id: u64) -> Vec<EvidenceRecord> {
        let mut result = Vec::new(env);
        for record in self.records.iter() {
            if record.dispute_id == dispute_id {
                result.push_back(record);
            }
        }
        result
    }

    pub fn len(&self) -> u32 {
        self.records.len()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// True when the record exists and has not passed its retention window.
    pub fn is_retained(&self, id: u64, now: u64) -> bool {
        match self.get(id) {
            Some(record) => now <= record.expires_at,
            None => false,
        }
    }

    /// Remove all records whose retention window has elapsed.
    pub fn prune_expired(&mut self, env: &Env, now: u64) -> u32 {
        let mut retained: Vec<EvidenceRecord> = Vec::new(env);
        let mut removed: u32 = 0;
        for record in self.records.iter() {
            if now > record.expires_at {
                removed = removed.saturating_add(1);
            } else {
                retained.push_back(record);
            }
        }
        self.records = retained;
        removed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::testutils::Address as _;

    fn seed(
        env: &Env,
        store: &mut EvidenceStore,
        dispute_id: u64,
        name: &[u8],
        content: &[u8],
        now: u64,
    ) -> EvidenceRecord {
        store
            .upload(
                env,
                dispute_id,
                Address::generate(env),
                Bytes::from_slice(env, name),
                Bytes::from_slice(env, b"application/pdf"),
                Bytes::from_slice(env, content),
                Bytes::from_slice(env, b"ipfs://evidence"),
                Bytes::from_slice(env, b"proof of payment"),
                now,
            )
            .unwrap()
    }

    #[test]
    fn upload_stores_evidence_and_assigns_sequential_ids() {
        let env = Env::default();
        let mut store = EvidenceStore::new(&env);
        let first = seed(&env, &mut store, 1, b"receipt.pdf", b"receipt-bytes", 1_000);
        let second = seed(&env, &mut store, 1, b"chat.txt", b"chat-bytes", 1_010);

        assert_eq!(first.id, 1);
        assert_eq!(second.id, 2);
        assert_eq!(first.status, EvidenceStatus::Pending);
        assert_eq!(first.file.size, 13);
        assert_eq!(first.expires_at, 1_000 + EVIDENCE_RETENTION_SECS);
        assert_eq!(store.len(), 2);
        assert_eq!(store.list_for_dispute(&env, 1).len(), 2);
        assert_eq!(store.get(2).unwrap().file.name, Bytes::from_slice(&env, b"chat.txt"));
    }

    #[test]
    fn upload_rejects_empty_and_oversized_files() {
        let env = Env::default();
        let mut store = EvidenceStore::new(&env);
        let submitter = Address::generate(&env);
        let meta_ok_name = Bytes::from_slice(&env, b"file.pdf");
        let meta_ok_type = Bytes::from_slice(&env, b"application/pdf");

        assert_eq!(
            store.upload(
                &env,
                1,
                submitter.clone(),
                meta_ok_name.clone(),
                meta_ok_type.clone(),
                Bytes::new(&env),
                Bytes::from_slice(&env, b"ipfs://x"),
                Bytes::new(&env),
                100,
            ),
            Err(EvidenceError::EmptyFile)
        );
        assert_eq!(
            validate_metadata(&meta_ok_name, &meta_ok_type, MAX_FILE_SIZE_BYTES + 1),
            Err(EvidenceError::FileTooLarge)
        );
        assert_eq!(
            validate_metadata(&Bytes::new(&env), &meta_ok_type, 10),
            Err(EvidenceError::InvalidMetadata)
        );
        assert_eq!(
            store.upload(
                &env,
                0,
                submitter,
                meta_ok_name,
                meta_ok_type,
                Bytes::from_slice(&env, b"data"),
                Bytes::from_slice(&env, b"ipfs://x"),
                Bytes::new(&env),
                100,
            ),
            Err(EvidenceError::InvalidDispute)
        );
    }

    #[test]
    fn hash_content_is_deterministic() {
        let env = Env::default();
        let content = Bytes::from_slice(&env, b"same evidence payload");
        let a = hash_content(&env, &content);
        let b = hash_content(&env, &content);
        let other = hash_content(&env, &Bytes::from_slice(&env, b"different"));
        assert_eq!(a, b);
        assert!(a != other);
    }

    #[test]
    fn verify_accepts_matching_hash_and_records_verifier() {
        let env = Env::default();
        let mut store = EvidenceStore::new(&env);
        let record = seed(&env, &mut store, 5, b"a.pdf", b"evidence", 500);
        let verifier = Address::generate(&env);

        store
            .verify(record.id, verifier.clone(), &record.file.sha256, 600)
            .unwrap();

        let verified = store.get(record.id).unwrap();
        assert_eq!(verified.status, EvidenceStatus::Verified);
        assert_eq!(verified.verified_at, Some(600));
        assert_eq!(verified.verifier, Some(verifier));
    }

    #[test]
    fn verify_rejects_mismatched_hash_and_non_pending_records() {
        let env = Env::default();
        let mut store = EvidenceStore::new(&env);
        let record = seed(&env, &mut store, 5, b"a.pdf", b"evidence", 500);
        let verifier = Address::generate(&env);
        let wrong = hash_content(&env, &Bytes::from_slice(&env, b"tampered"));

        assert_eq!(
            store.verify(record.id, verifier.clone(), &wrong, 600),
            Err(EvidenceError::HashMismatch)
        );
        store
            .verify(record.id, verifier.clone(), &record.file.sha256, 600)
            .unwrap();
        assert_eq!(
            store.verify(record.id, verifier, &record.file.sha256, 601),
            Err(EvidenceError::AlreadyVerified)
        );
        assert_eq!(
            store.verify(999, Address::generate(&env), &wrong, 601),
            Err(EvidenceError::NotFound)
        );
    }

    #[test]
    fn retention_window_expires_and_prunes_old_records() {
        let env = Env::default();
        let mut store = EvidenceStore::new(&env);
        let old = seed(&env, &mut store, 1, b"old.pdf", b"old", 100);
        let fresh = seed(&env, &mut store, 1, b"new.pdf", b"new", 200);
        let now = 100 + EVIDENCE_RETENTION_SECS + 1;

        assert!(!store.is_retained(old.id, now));
        assert!(store.is_retained(fresh.id, now));
        assert_eq!(
            store.verify(
                old.id,
                Address::generate(&env),
                &old.file.sha256,
                now,
            ),
            Err(EvidenceError::RetentionExpired)
        );
        assert_eq!(store.prune_expired(&env, now), 1);
        assert_eq!(store.len(), 1);
        assert!(store.get(old.id).is_none());
        assert!(store.get(fresh.id).is_some());
    }

    #[test]
    fn duplicate_content_and_capacity_are_rejected_per_dispute() {
        let env = Env::default();
        let mut store = EvidenceStore::new(&env);
        seed(&env, &mut store, 3, b"a.pdf", b"duplicate", 100);
        let submitter = Address::generate(&env);
        assert_eq!(
            store.upload(
                &env,
                3,
                submitter.clone(),
                Bytes::from_slice(&env, b"b.pdf"),
                Bytes::from_slice(&env, b"application/pdf"),
                Bytes::from_slice(&env, b"duplicate"),
                Bytes::from_slice(&env, b"ipfs://b"),
                Bytes::new(&env),
                101,
            ),
            Err(EvidenceError::Duplicate)
        );
        // Same content in a different dispute is allowed.
        assert!(store
            .upload(
                &env,
                4,
                submitter,
                Bytes::from_slice(&env, b"b.pdf"),
                Bytes::from_slice(&env, b"application/pdf"),
                Bytes::from_slice(&env, b"duplicate"),
                Bytes::from_slice(&env, b"ipfs://b"),
                Bytes::new(&env),
                102,
            )
            .is_ok());
    }
}
