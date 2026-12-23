//! Time-lock functionality for delayed execution (issue #1353).
//!
//! Provides bounded lock creation, deterministic time tracking, guarded unlock
//! logic and a notification log (with Soroban events) for created, extended,
//! cancelled, unlocked and soon-to-expire locks.

use soroban_sdk::{contracttype, Address, BytesN, Env, Symbol, Vec};

/// Smallest accepted unlock delay.
pub const MIN_LOCK_DELAY_SECS: u64 = 1;
/// Largest accepted unlock delay (365 days).
pub const MAX_LOCK_DELAY_SECS: u64 = 365 * 24 * 60 * 60;
/// Maximum number of locks retained by one manager instance.
pub const MAX_LOCKS: u32 = 256;
/// Maximum number of extensions allowed per lock.
pub const MAX_LOCK_EXTENSIONS: u32 = 4;
/// Maximum notification records retained by one manager instance.
pub const MAX_LOCK_NOTIFICATIONS: u32 = 512;
/// Default window before unlock during which an expiry warning is emitted.
pub const EXPIRY_WARNING_WINDOW_SECS: u64 = 24 * 60 * 60;

#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LockStatus {
    Pending,
    Unlocked,
    Cancelled,
}

#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TimeLockNotification {
    LockCreated,
    LockExtended,
    LockCancelled,
    LockUnlocked,
    LockExpiringSoon,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TimeLockError {
    DelayTooShort,
    DelayTooLong,
    NotFound,
    Unauthorized,
    AlreadyFinal,
    AlreadyCancelled,
    StillLocked,
    TooManyExtensions,
    CapacityExceeded,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TimeLock {
    pub id: u64,
    pub owner: Address,
    pub beneficiary: Address,
    pub action_hash: BytesN<32>,
    pub created_at: u64,
    pub unlock_at: u64,
    pub extended_count: u32,
    pub status: LockStatus,
    pub executed_at: Option<u64>,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TimeLockNotificationRecord {
    pub lock_id: u64,
    pub kind: TimeLockNotification,
    pub emitted_at: u64,
}

/// Validate a requested lock delay against the configured bounds.
pub fn validate_delay(delay: u64) -> Result<(), TimeLockError> {
    if delay < MIN_LOCK_DELAY_SECS {
        return Err(TimeLockError::DelayTooShort);
    }
    if delay > MAX_LOCK_DELAY_SECS {
        return Err(TimeLockError::DelayTooLong);
    }
    Ok(())
}

/// Return `true` when a lock can be unlocked at `now`.
pub fn is_unlockable(lock: &TimeLock, now: u64) -> bool {
    lock.status == LockStatus::Pending && now >= lock.unlock_at
}

#[derive(Clone, Debug)]
pub struct TimeLockManager {
    next_id: u64,
    locks: Vec<TimeLock>,
    notifications: Vec<TimeLockNotificationRecord>,
}

impl TimeLockManager {
    pub fn new(env: &Env) -> Self {
        Self {
            next_id: 1,
            locks: Vec::new(env),
            notifications: Vec::new(env),
        }
    }

    #[allow(deprecated)]
    fn emit(
        &mut self,
        env: &Env,
        lock_id: u64,
        kind: TimeLockNotification,
        now: u64,
    ) -> Result<(), TimeLockError> {
        env.events().publish(
            (Symbol::new(env, "TimeLockEvent"),),
            (lock_id, kind),
        );
        if self.notifications.len() < MAX_LOCK_NOTIFICATIONS {
            self.notifications.push_back(TimeLockNotificationRecord {
                lock_id,
                kind,
                emitted_at: now,
            });
        }
        Ok(())
    }

    /// Create a new pending time-lock.
    #[allow(clippy::too_many_arguments)]
    pub fn create(
        &mut self,
        env: &Env,
        owner: Address,
        beneficiary: Address,
        action_hash: BytesN<32>,
        delay: u64,
        now: u64,
    ) -> Result<TimeLock, TimeLockError> {
        validate_delay(delay)?;
        if self.locks.len() >= MAX_LOCKS {
            return Err(TimeLockError::CapacityExceeded);
        }
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        let lock = TimeLock {
            id,
            owner,
            beneficiary,
            action_hash,
            created_at: now,
            unlock_at: now.saturating_add(delay),
            extended_count: 0,
            status: LockStatus::Pending,
            executed_at: None,
        };
        self.locks.push_back(lock.clone());
        self.emit(env, id, TimeLockNotification::LockCreated, now)?;
        Ok(lock)
    }

    /// Look up a lock by id.
    pub fn get(&self, id: u64) -> Option<TimeLock> {
        self.locks.iter().find(|lock| lock.id == id)
    }

    /// Seconds remaining until unlock (0 when already unlockable or final).
    pub fn time_remaining(&self, id: u64, now: u64) -> Result<u64, TimeLockError> {
        let lock = self.get(id).ok_or(TimeLockError::NotFound)?;
        if lock.status != LockStatus::Pending || now >= lock.unlock_at {
            return Ok(0);
        }
        Ok(lock.unlock_at.saturating_sub(now))
    }

    /// Seconds elapsed since the lock was created.
    pub fn elapsed_since_creation(&self, id: u64, now: u64) -> Result<u64, TimeLockError> {
        let lock = self.get(id).ok_or(TimeLockError::NotFound)?;
        Ok(now.saturating_sub(lock.created_at))
    }

    /// Return `true` when the lock exists and may be unlocked at `now`.
    pub fn is_unlockable(&self, id: u64, now: u64) -> bool {
        match self.get(id) {
            Some(lock) => is_unlockable(&lock, now),
            None => false,
        }
    }

    /// Push the unlock time further into the future. Only the owner may extend
    /// a pending lock, at most [`MAX_LOCK_EXTENSIONS`] times.
    pub fn extend(
        &mut self,
        env: &Env,
        id: u64,
        owner: Address,
        additional_delay: u64,
        now: u64,
    ) -> Result<TimeLock, TimeLockError> {
        let mut lock = self.get(id).ok_or(TimeLockError::NotFound)?;
        if lock.status != LockStatus::Pending {
            return Err(TimeLockError::AlreadyFinal);
        }
        if lock.owner != owner {
            return Err(TimeLockError::Unauthorized);
        }
        if additional_delay < MIN_LOCK_DELAY_SECS {
            return Err(TimeLockError::DelayTooShort);
        }
        if additional_delay > MAX_LOCK_DELAY_SECS {
            return Err(TimeLockError::DelayTooLong);
        }
        if lock.extended_count >= MAX_LOCK_EXTENSIONS {
            return Err(TimeLockError::TooManyExtensions);
        }
        let new_unlock = lock.unlock_at.saturating_add(additional_delay);
        if new_unlock > now.saturating_add(MAX_LOCK_DELAY_SECS) {
            return Err(TimeLockError::DelayTooLong);
        }
        lock.unlock_at = new_unlock;
        lock.extended_count = lock.extended_count.saturating_add(1);

        for index in 0..self.locks.len() {
            let existing = self.locks.get(index).unwrap();
            if existing.id == id {
                self.locks.set(index, lock.clone());
                break;
            }
        }
        self.emit(env, id, TimeLockNotification::LockExtended, now)?;
        Ok(lock)
    }

    /// Cancel a pending lock. Only the owner may cancel.
    pub fn cancel(
        &mut self,
        env: &Env,
        id: u64,
        owner: Address,
        now: u64,
    ) -> Result<TimeLock, TimeLockError> {
        let mut lock = self.get(id).ok_or(TimeLockError::NotFound)?;
        if lock.status != LockStatus::Pending {
            return Err(TimeLockError::AlreadyFinal);
        }
        if lock.owner != owner {
            return Err(TimeLockError::Unauthorized);
        }
        lock.status = LockStatus::Cancelled;
        for index in 0..self.locks.len() {
            let existing = self.locks.get(index).unwrap();
            if existing.id == id {
                self.locks.set(index, lock.clone());
                break;
            }
        }
        self.emit(env, id, TimeLockNotification::LockCancelled, now)?;
        Ok(lock)
    }

    /// Unlock a pending lock once its unlock time has arrived.
    ///
    /// Only the owner or beneficiary may unlock. Calling before `unlock_at`
    /// fails with [`TimeLockError::StillLocked`] and leaves the lock pending.
    pub fn unlock(
        &mut self,
        env: &Env,
        id: u64,
        executor: Address,
        now: u64,
    ) -> Result<TimeLock, TimeLockError> {
        let mut lock = self.get(id).ok_or(TimeLockError::NotFound)?;
        if lock.status == LockStatus::Cancelled {
            return Err(TimeLockError::AlreadyCancelled);
        }
        if lock.status != LockStatus::Pending {
            return Err(TimeLockError::AlreadyFinal);
        }
        if executor != lock.owner && executor != lock.beneficiary {
            return Err(TimeLockError::Unauthorized);
        }
        if now < lock.unlock_at {
            return Err(TimeLockError::StillLocked);
        }
        lock.status = LockStatus::Unlocked;
        lock.executed_at = Some(now);
        for index in 0..self.locks.len() {
            let existing = self.locks.get(index).unwrap();
            if existing.id == id {
                self.locks.set(index, lock.clone());
                break;
            }
        }
        self.emit(env, id, TimeLockNotification::LockUnlocked, now)?;
        Ok(lock)
    }

    /// Emit a one-time `LockExpiringSoon` notification when a pending lock is
    /// within `window` seconds of unlocking. Returns `true` if emitted.
    pub fn notify_expiring(
        &mut self,
        env: &Env,
        id: u64,
        now: u64,
        window: u64,
    ) -> Result<bool, TimeLockError> {
        let lock = self.get(id).ok_or(TimeLockError::NotFound)?;
        if lock.status != LockStatus::Pending || now >= lock.unlock_at {
            return Ok(false);
        }
        if lock.unlock_at.saturating_sub(now) > window {
            return Ok(false);
        }
        for record in self.notifications.iter() {
            if record.lock_id == id && record.kind == TimeLockNotification::LockExpiringSoon {
                return Ok(false);
            }
        }
        self.emit(env, id, TimeLockNotification::LockExpiringSoon, now)?;
        Ok(true)
    }

    pub fn notifications_for(&self, env: &Env, lock_id: u64) -> Vec<TimeLockNotificationRecord> {
        let mut result = Vec::new(env);
        for record in self.notifications.iter() {
            if record.lock_id == lock_id {
                result.push_back(record);
            }
        }
        result
    }

    pub fn notifications(&self) -> Vec<TimeLockNotificationRecord> {
        self.notifications.clone()
    }

    pub fn len(&self) -> u32 {
        self.locks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.locks.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::contract;
    use soroban_sdk::testutils::{Address as _, Events};

    #[contract]
    pub struct TimeLockProbe;

    fn hash(env: &Env, byte: u8) -> BytesN<32> {
        BytesN::from_array(env, &[byte; 32])
    }

    fn create_lock(
        env: &Env,
        manager: &mut TimeLockManager,
        owner: &Address,
        beneficiary: &Address,
        delay: u64,
        now: u64,
    ) -> TimeLock {
        manager
            .create(
                env,
                owner.clone(),
                beneficiary.clone(),
                hash(env, 7),
                delay,
                now,
            )
            .unwrap()
    }

    #[test]
    fn create_lock_records_timing_and_notification() {
        let env = Env::default();
        let contract_id = env.register(TimeLockProbe, ());
        let owner = Address::generate(&env);
        let beneficiary = Address::generate(&env);

        let (lock, notifications) = env.as_contract(&contract_id, || {
            let mut manager = TimeLockManager::new(&env);
            let lock = create_lock(&env, &mut manager, &owner, &beneficiary, 100, 1_000);
            let notifications = manager.notifications_for(&env, 1);
            (lock, notifications)
        });

        assert_eq!(lock.id, 1);
        assert_eq!(lock.created_at, 1_000);
        assert_eq!(lock.unlock_at, 1_100);
        assert_eq!(lock.status, LockStatus::Pending);
        assert_eq!(lock.executed_at, None);
        assert_eq!(notifications.len(), 1);
        assert_eq!(notifications.get(0).unwrap().kind, TimeLockNotification::LockCreated);
        assert_eq!(notifications.get(0).unwrap().emitted_at, 1_000);
        assert!(!env.events().all().events().is_empty());
    }

    #[test]
    fn create_rejects_invalid_delays() {
        let env = Env::default();
        let mut manager = TimeLockManager::new(&env);
        let owner = Address::generate(&env);
        let beneficiary = Address::generate(&env);

        assert_eq!(
            manager.create(&env, owner.clone(), beneficiary.clone(), hash(&env, 1), 0, 100),
            Err(TimeLockError::DelayTooShort)
        );
        assert_eq!(
            manager.create(
                &env,
                owner.clone(),
                beneficiary.clone(),
                hash(&env, 1),
                MAX_LOCK_DELAY_SECS + 1,
                100,
            ),
            Err(TimeLockError::DelayTooLong)
        );
        assert!(manager.is_empty());
        // Minimum and maximum accepted boundaries succeed.
        assert!(manager
            .create(&env, owner.clone(), beneficiary.clone(), hash(&env, 1), 1, 100)
            .is_ok());
        assert!(manager
            .create(
                &env,
                owner,
                beneficiary,
                hash(&env, 2),
                MAX_LOCK_DELAY_SECS,
                100,
            )
            .is_ok());
    }

    #[test]
    fn time_tracking_reports_remaining_and_unlock_state() {
        let env = Env::default();
        let mut manager = TimeLockManager::new(&env);
        let owner = Address::generate(&env);
        let beneficiary = Address::generate(&env);
        let lock = create_lock(&env, &mut manager, &owner, &beneficiary, 100, 1_000);

        assert_eq!(manager.time_remaining(lock.id, 1_000).unwrap(), 100);
        assert_eq!(manager.time_remaining(lock.id, 1_050).unwrap(), 50);
        assert_eq!(manager.time_remaining(lock.id, 1_100).unwrap(), 0);
        assert_eq!(manager.elapsed_since_creation(lock.id, 1_050).unwrap(), 50);
        assert!(!manager.is_unlockable(lock.id, 1_099));
        assert!(manager.is_unlockable(lock.id, 1_100));
        assert_eq!(
            manager.time_remaining(999, 1_000),
            Err(TimeLockError::NotFound)
        );
    }

    #[test]
    fn unlock_rejects_before_deadline_and_unauthorized_callers() {
        let env = Env::default();
        let mut manager = TimeLockManager::new(&env);
        let owner = Address::generate(&env);
        let beneficiary = Address::generate(&env);
        let stranger = Address::generate(&env);
        let lock = create_lock(&env, &mut manager, &owner, &beneficiary, 100, 1_000);

        assert_eq!(
            manager.unlock(&env, lock.id, owner.clone(), 1_099),
            Err(TimeLockError::StillLocked)
        );
        assert_eq!(
            manager.unlock(&env, lock.id, stranger, 1_100),
            Err(TimeLockError::Unauthorized)
        );
        assert_eq!(manager.get(lock.id).unwrap().status, LockStatus::Pending);

        let unlocked = manager.unlock(&env, lock.id, beneficiary, 1_100).unwrap();
        assert_eq!(unlocked.status, LockStatus::Unlocked);
        assert_eq!(unlocked.executed_at, Some(1_100));
    }

    #[test]
    fn unlock_is_final_and_emits_notification() {
        let env = Env::default();
        let mut manager = TimeLockManager::new(&env);
        let owner = Address::generate(&env);
        let beneficiary = Address::generate(&env);
        let lock = create_lock(&env, &mut manager, &owner, &beneficiary, 10, 500);

        manager.unlock(&env, lock.id, owner.clone(), 510).unwrap();
        assert_eq!(
            manager.unlock(&env, lock.id, owner, 511),
            Err(TimeLockError::AlreadyFinal)
        );
        let notifications = manager.notifications_for(&env, lock.id);
        assert_eq!(notifications.len(), 2);
        assert_eq!(
            notifications.get(1).unwrap().kind,
            TimeLockNotification::LockUnlocked
        );
    }

    #[test]
    fn extend_updates_unlock_time_and_respects_owner_and_limit() {
        let env = Env::default();
        let mut manager = TimeLockManager::new(&env);
        let owner = Address::generate(&env);
        let beneficiary = Address::generate(&env);
        let stranger = Address::generate(&env);
        let lock = create_lock(&env, &mut manager, &owner, &beneficiary, 100, 1_000);

        assert_eq!(
            manager.extend(&env, lock.id, stranger, 50, 1_010),
            Err(TimeLockError::Unauthorized)
        );
        assert_eq!(
            manager.extend(&env, lock.id, owner.clone(), 0, 1_010),
            Err(TimeLockError::DelayTooShort)
        );
        let extended = manager.extend(&env, lock.id, owner.clone(), 50, 1_010).unwrap();
        assert_eq!(extended.unlock_at, 1_150);
        assert_eq!(extended.extended_count, 1);

        for _ in 1..MAX_LOCK_EXTENSIONS {
            manager.extend(&env, lock.id, owner.clone(), 10, 1_020).unwrap();
        }
        assert_eq!(
            manager.extend(&env, lock.id, owner.clone(), 10, 1_020),
            Err(TimeLockError::TooManyExtensions)
        );
        assert_eq!(
            manager.notifications_for(&env, lock.id).get(0).unwrap().kind,
            TimeLockNotification::LockCreated
        );
    }

    #[test]
    fn cancel_prevents_unlock_and_expiring_notification_is_emitted_once() {
        let env = Env::default();
        let mut manager = TimeLockManager::new(&env);
        let owner = Address::generate(&env);
        let beneficiary = Address::generate(&env);
        let lock = create_lock(&env, &mut manager, &owner, &beneficiary, 1_000, 1_000);

        // Too far from unlock: no expiry warning yet.
        assert!(!manager.notify_expiring(&env, lock.id, 1_000, 500).unwrap());
        assert!(manager.notify_expiring(&env, lock.id, 1_500, 500).unwrap());
        assert!(!manager.notify_expiring(&env, lock.id, 1_600, 500).unwrap());
        assert_eq!(manager.notifications_for(&env, lock.id).len(), 2);

        assert_eq!(
            manager.cancel(&env, lock.id, beneficiary.clone(), 1_600),
            Err(TimeLockError::Unauthorized)
        );
        let cancelled = manager.cancel(&env, lock.id, owner.clone(), 1_600).unwrap();
        assert_eq!(cancelled.status, LockStatus::Cancelled);
        assert_eq!(
            manager.unlock(&env, lock.id, beneficiary, 2_000),
            Err(TimeLockError::AlreadyCancelled)
        );
        assert_eq!(manager.time_remaining(lock.id, 1_600).unwrap(), 0);
    }
}
