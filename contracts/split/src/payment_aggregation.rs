//! Payment aggregation for efficiency (issue #1324).
//!
//! Collects individual payments into bounded batches, then flushes each batch
//! into a stored [`AggregateRecord`] keyed by batch id. Aggregates can be
//! retrieved individually or over an id range.

use soroban_sdk::{contracttype, symbol_short, Address, Env, Map, Symbol, Vec};

/// Maximum number of payments that may be collected in a single pending batch.
pub const MAX_AGGREGATION_BATCH: u32 = 100;

/// Storage key prefix for aggregate records.
const AGGREGATE_PREFIX: Symbol = symbol_short!("agg");

/// Storage key for the pending batch.
const PENDING_KEY: Symbol = symbol_short!("pending");

/// Storage key for the next batch id counter.
const NEXT_ID_KEY: Symbol = symbol_short!("nextid");

/// A pending batch collecting payments prior to aggregation.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PendingBatch {
    /// Maximum number of payments this batch may hold.
    pub max_batch_size: u32,
    /// Total amount collected so far.
    pub total_amount: i128,
    /// Number of payments collected so far.
    pub payment_count: u32,
    /// Per-target totals collected so far.
    pub per_target: Map<Address, i128>,
}

/// A stored, flushed aggregate of a batch of payments.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AggregateRecord {
    /// Unique identifier of the batch.
    pub batch_id: u64,
    /// Sum of all payment amounts in the batch.
    pub total_amount: i128,
    /// Number of payments in the batch.
    pub payment_count: u32,
    /// Ledger timestamp at which the batch was flushed.
    pub created_at: u64,
    /// Per-target totals in the batch.
    pub per_target: Map<Address, i128>,
}

/// Storage key for an aggregate record.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AggregateKey {
    Record(u64),
}

/// Returns the effective batch size limit, bounded by [`MAX_AGGREGATION_BATCH`].
fn effective_max_batch_size(max_batch_size: u32) -> u32 {
    if max_batch_size == 0 || max_batch_size > MAX_AGGREGATION_BATCH {
        MAX_AGGREGATION_BATCH
    } else {
        max_batch_size
    }
}

/// Loads the pending batch, creating an empty one if none exists.
fn load_pending(env: &Env, max_batch_size: u32) -> PendingBatch {
    let limit = effective_max_batch_size(max_batch_size);
    match env.storage().instance().get::<Symbol, PendingBatch>(&PENDING_KEY) {
        Some(batch) => batch,
        None => PendingBatch {
            max_batch_size: limit,
            total_amount: 0,
            payment_count: 0,
            per_target: Map::new(env),
        },
    }
}

/// Persists the pending batch.
fn save_pending(env: &Env, batch: &PendingBatch) {
    env.storage().instance().set(&PENDING_KEY, batch);
}

/// Returns the next batch id and increments the counter.
fn next_batch_id(env: &Env) -> u64 {
    let id: u64 = env
        .storage()
        .instance()
        .get(&NEXT_ID_KEY)
        .unwrap_or(0u64);
    env.storage().instance().set(&NEXT_ID_KEY, &(id + 1));
    id
}

/// Adds a payment to the pending batch.
///
/// Returns `true` if the payment was added, or `false` if the batch is full
/// and must be flushed before further additions are accepted.
pub fn add_payment(
    env: &Env,
    target: &Address,
    amount: i128,
    max_batch_size: u32,
) -> bool {
    let mut batch = load_pending(env, max_batch_size);
    let limit = effective_max_batch_size(max_batch_size);
    batch.max_batch_size = limit;

    if batch.payment_count >= batch.max_batch_size {
        return false;
    }

    batch.total_amount += amount;
    batch.payment_count += 1;

    let current = batch.per_target.get(target.clone()).unwrap_or(0);
    batch.per_target.set(target.clone(), current + amount);

    save_pending(env, &batch);
    true
}

/// Returns the current pending batch, if any.
pub fn get_pending(env: &Env, max_batch_size: u32) -> PendingBatch {
    load_pending(env, max_batch_size)
}

/// Flushes the pending batch into a stored [`AggregateRecord`].
///
/// Returns `None` if the pending batch is empty (no payments collected).
pub fn flush_batch(env: &Env) -> Option<AggregateRecord> {
    let batch = match env.storage().instance().get::<Symbol, PendingBatch>(&PENDING_KEY) {
        Some(batch) => batch,
        None => return None,
    };

    if batch.payment_count == 0 {
        env.storage().instance().remove(&PENDING_KEY);
        return None;
    }

    let batch_id = next_batch_id(env);
    let record = AggregateRecord {
        batch_id,
        total_amount: batch.total_amount,
        payment_count: batch.payment_count,
        created_at: env.ledger().timestamp(),
        per_target: batch.per_target,
    };

    env.storage()
        .persistent()
        .set(&AggregateKey::Record(batch_id), &record);
    env.storage().instance().remove(&PENDING_KEY);

    Some(record)
}

/// Retrieves a stored aggregate record by batch id.
pub fn get_aggregate(env: &Env, batch_id: u64) -> Option<AggregateRecord> {
    env.storage()
        .persistent()
        .get(&AggregateKey::Record(batch_id))
}

/// Retrieves stored aggregate records for batch ids in the inclusive range
/// `[start_id, end_id]`, ordered by ascending batch id.
pub fn get_aggregates_in_range(
    env: &Env,
    start_id: u64,
    end_id: u64,
) -> Vec<AggregateRecord> {
    let mut results = Vec::new(env);
    if start_id > end_id {
        return results;
    }
    let mut id = start_id;
    while id <= end_id {
        if let Some(record) = get_aggregate(env, id) {
            results.push_back(record);
        }
        if id == u64::MAX {
            break;
        }
        id += 1;
    }
    results
}

/// Returns the number of batches flushed so far.
pub fn batch_count(env: &Env) -> u64 {
    env.storage()
        .instance()
        .get(&NEXT_ID_KEY)
        .unwrap_or(0u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::testutils::Address as _;
    use soroban_sdk::Env;

    fn setup() -> (Env, Address, Address) {
        let env = Env::default();
        let a = Address::generate(&env);
        let b = Address::generate(&env);
        (env, a, b)
    }

    #[test]
    fn test_aggregation_correctness() {
        let (env, a, b) = setup();

        assert!(add_payment(&env, &a, 100, 10));
        assert!(add_payment(&env, &b, 250, 10));
        assert!(add_payment(&env, &a, 50, 10));

        let record = flush_batch(&env).expect("batch should flush");
        assert_eq!(record.total_amount, 400);
        assert_eq!(record.payment_count, 3);
        assert_eq!(record.per_target.get(a.clone()), Some(150));
        assert_eq!(record.per_target.get(b.clone()), Some(250));
    }

    #[test]
    fn test_batch_size_limit_enforced() {
        let (env, a, _b) = setup();

        assert!(add_payment(&env, &a, 10, 2));
        assert!(add_payment(&env, &a, 10, 2));
        // Batch is full; further additions are rejected until flushed.
        assert!(!add_payment(&env, &a, 10, 2));

        let record = flush_batch(&env).expect("batch should flush");
        assert_eq!(record.payment_count, 2);
        assert_eq!(record.total_amount, 20);

        // After flushing, additions are accepted again.
        assert!(add_payment(&env, &a, 10, 2));
    }

    #[test]
    fn test_storage_round_trip() {
        let (env, a, b) = setup();

        assert!(add_payment(&env, &a, 75, 10));
        assert!(add_payment(&env, &b, 25, 10));

        let record = flush_batch(&env).expect("batch should flush");
        let stored = get_aggregate(&env, record.batch_id).expect("record should be stored");

        assert_eq!(stored, record);
        assert_eq!(stored.total_amount, 100);
        assert_eq!(stored.payment_count, 2);
        assert_eq!(stored.per_target.get(a), Some(75));
        assert_eq!(stored.per_target.get(b), Some(25));
    }

    #[test]
    fn test_retrieval_by_id_and_range() {
        let (env, a, _b) = setup();

        // First batch.
        assert!(add_payment(&env, &a, 10, 10));
        let first = flush_batch(&env).expect("first batch should flush");

        // Second batch.
        assert!(add_payment(&env, &a, 20, 10));
        let second = flush_batch(&env).expect("second batch should flush");

        // Third batch.
        assert!(add_payment(&env, &a, 30, 10));
        let third = flush_batch(&env).expect("third batch should flush");

        assert_eq!(get_aggregate(&env, first.batch_id), Some(first.clone()));
        assert_eq!(get_aggregate(&env, second.batch_id), Some(second.clone()));
        assert_eq!(get_aggregate(&env, third.batch_id), Some(third.clone()));
        assert_eq!(get_aggregate(&env, 999), None);

        let range = get_aggregates_in_range(&env, first.batch_id, third.batch_id);
        assert_eq!(range.len(), 3);
        assert_eq!(range.get(0), Some(first));
        assert_eq!(range.get(1), Some(second));
        assert_eq!(range.get(2), Some(third));

        // Empty range when start > end.
        let empty = get_aggregates_in_range(&env, third.batch_id, first.batch_id);
        assert_eq!(empty.len(), 0);
    }

    #[test]
    fn test_empty_batch_handling() {
        let (env, _a, _b) = setup();

        // Flushing with no pending batch returns None.
        assert_eq!(flush_batch(&env), None);

        // Pending batch with zero payments also returns None.
        let pending = get_pending(&env, 10);
        assert_eq!(pending.payment_count, 0);
        assert_eq!(pending.total_amount, 0);
        assert_eq!(flush_batch(&env), None);

        // No records were stored.
        assert_eq!(batch_count(&env), 0);
        assert_eq!(get_aggregate(&env, 0), None);
    }

    #[test]
    fn test_multiple_sequential_batches() {
        let (env, a, b) = setup();

        // Batch 1: two payments.
        assert!(add_payment(&env, &a, 100, 2));
        assert!(add_payment(&env, &b, 200, 2));
        assert!(!add_payment(&env, &a, 1, 2));
        let r1 = flush_batch(&env).expect("batch 1 should flush");

        // Batch 2: one payment.
        assert!(add_payment(&env, &a, 300, 2));
        let r2 = flush_batch(&env).expect("batch 2 should flush");

        // Batch 3: two payments.
        assert!(add_payment(&env, &b, 400, 2));
        assert!(add_payment(&env, &a, 500, 2));
        let r3 = flush_batch(&env).expect("batch 3 should flush");

        assert_eq!(batch_count(&env), 3);
        assert_eq!(r1.batch_id, 0);
        assert_eq!(r2.batch_id, 1);
        assert_eq!(r3.batch_id, 2);

        assert_eq!(r1.total_amount, 300);
        assert_eq!(r1.payment_count, 2);
        assert_eq!(r2.total_amount, 300);
        assert_eq!(r2.payment_count, 1);
        assert_eq!(r3.total_amount, 900);
        assert_eq!(r3.payment_count, 2);

        let all = get_aggregates_in_range(&env, 0, 2);
        assert_eq!(all.len(), 3);
        assert_eq!(all.get(0), Some(r1));
        assert_eq!(all.get(1), Some(r2));
        assert_eq!(all.get(2), Some(r3));
    }
}