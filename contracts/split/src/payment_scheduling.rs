//! Payment scheduling for the split contract (issue #1325).
//!
//! Provides schedule creation, cancellation, querying, and an execution engine
//! that evaluates triggers (timestamp or condition based) and executes due
//! schedules exactly once.

use soroban_sdk::{contracttype, Address, Env, Symbol, Vec};

use crate::events;

/// Trigger that determines when a schedule becomes due.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TriggerType {
    /// Fires once the ledger timestamp is greater than or equal to the value.
    Timestamp(u64),
    /// Fires once the supplied condition state is satisfied.
    Condition(ConditionData),
}

/// Condition data for condition-based triggers.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConditionData {
    /// Identifier of the condition being watched.
    pub condition_id: Symbol,
    /// Required value the condition must reach.
    pub required_value: u64,
}

/// Lifecycle status of a schedule.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScheduleStatus {
    Active,
    Executed,
    Cancelled,
}

/// A scheduled payment.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Schedule {
    pub id: u64,
    pub creator: Address,
    pub invoice_id: u64,
    pub amount: i128,
    pub trigger: TriggerType,
    pub status: ScheduleStatus,
}

/// Storage keys for scheduling.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScheduleKey {
    Schedule(u64),
    NextId,
    ByCreator(Address),
    ByStatus(ScheduleStatus),
}

/// Error type for scheduling operations.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScheduleError {
    NotFound,
    NotActive,
    InvalidAmount,
    Unauthorized,
}

/// Create a new schedule and store it as `Active`.
///
/// Returns the newly assigned schedule id.
pub fn create_schedule(
    env: &Env,
    creator: Address,
    invoice_id: u64,
    amount: i128,
    trigger: TriggerType,
) -> Result<u64, ScheduleError> {
    if amount <= 0 {
        return Err(ScheduleError::InvalidAmount);
    }

    creator.require_auth();

    let id: u64 = env
        .storage()
        .instance()
        .get(&ScheduleKey::NextId)
        .unwrap_or(0u64);
    let next_id = id + 1;
    env.storage().instance().set(&ScheduleKey::NextId, &next_id);

    let schedule = Schedule {
        id,
        creator: creator.clone(),
        invoice_id,
        amount,
        trigger,
        status: ScheduleStatus::Active,
    };

    env.storage()
        .persistent()
        .set(&ScheduleKey::Schedule(id), &schedule);

    // Index by creator.
    let mut creator_ids: Vec<u64> = env
        .storage()
        .persistent()
        .get(&ScheduleKey::ByCreator(creator.clone()))
        .unwrap_or_else(|| Vec::new(env));
    creator_ids.push_back(id);
    env.storage()
        .persistent()
        .set(&ScheduleKey::ByCreator(creator), &creator_ids);

    // Index by status.
    add_to_status_index(env, ScheduleStatus::Active, id);

    events::emit_schedule_created(env, id, &schedule);

    Ok(id)
}

/// Cancel a schedule. Only schedules that are still `Active` may be cancelled.
pub fn cancel_schedule(
    env: &Env,
    caller: Address,
    schedule_id: u64,
) -> Result<(), ScheduleError> {
    let mut schedule = get_schedule(env, schedule_id).ok_or(ScheduleError::NotFound)?;

    if schedule.creator != caller {
        return Err(ScheduleError::Unauthorized);
    }
    caller.require_auth();

    if schedule.status != ScheduleStatus::Active {
        return Err(ScheduleError::NotActive);
    }

    remove_from_status_index(env, ScheduleStatus::Active, schedule_id);
    schedule.status = ScheduleStatus::Cancelled;
    env.storage()
        .persistent()
        .set(&ScheduleKey::Schedule(schedule_id), &schedule);
    add_to_status_index(env, ScheduleStatus::Cancelled, schedule_id);

    events::emit_schedule_cancelled(env, schedule_id, &schedule);

    Ok(())
}

/// Fetch a schedule by id.
pub fn get_schedule(env: &Env, schedule_id: u64) -> Option<Schedule> {
    env.storage()
        .persistent()
        .get(&ScheduleKey::Schedule(schedule_id))
}

/// Query all schedule ids created by a given creator.
pub fn get_schedules_by_creator(env: &Env, creator: Address) -> Vec<u64> {
    env.storage()
        .persistent()
        .get(&ScheduleKey::ByCreator(creator))
        .unwrap_or_else(|| Vec::new(env))
}

/// Query all schedule ids with a given status.
pub fn get_schedules_by_status(env: &Env, status: ScheduleStatus) -> Vec<u64> {
    env.storage()
        .persistent()
        .get(&ScheduleKey::ByStatus(status))
        .unwrap_or_else(|| Vec::new(env))
}

/// Evaluate whether a schedule's trigger is due.
///
/// `condition_value` is the current value of the condition being watched; it is
/// only consulted for `TriggerType::Condition`.
pub fn is_trigger_due(env: &Env, schedule: &Schedule, condition_value: Option<u64>) -> bool {
    match &schedule.trigger {
        TriggerType::Timestamp(due_at) => env.ledger().timestamp() >= *due_at,
        TriggerType::Condition(data) => match condition_value {
            Some(value) => value >= data.required_value,
            None => false,
        },
    }
}

/// Execute a single schedule if it is active and its trigger is due.
///
/// Returns `Ok(true)` if the schedule was executed, `Ok(false)` if it was not
/// due, and an error if the schedule does not exist or is not active.
pub fn execute_schedule(
    env: &Env,
    schedule_id: u64,
    condition_value: Option<u64>,
) -> Result<bool, ScheduleError> {
    let mut schedule = get_schedule(env, schedule_id).ok_or(ScheduleError::NotFound)?;

    if schedule.status != ScheduleStatus::Active {
        return Err(ScheduleError::NotActive);
    }

    if !is_trigger_due(env, &schedule, condition_value) {
        return Ok(false);
    }

    // Mark executed before emitting so re-entrancy cannot double-execute.
    remove_from_status_index(env, ScheduleStatus::Active, schedule_id);
    schedule.status = ScheduleStatus::Executed;
    env.storage()
        .persistent()
        .set(&ScheduleKey::Schedule(schedule_id), &schedule);
    add_to_status_index(env, ScheduleStatus::Executed, schedule_id);

    events::emit_schedule_executed(env, schedule_id, &schedule);

    Ok(true)
}

/// Execution engine: evaluate all active schedules and execute those that are
/// due. Returns the list of schedule ids that were executed.
///
/// `condition_value` is the current condition state used for condition-based
/// triggers.
pub fn execute_due_schedules(env: &Env, condition_value: Option<u64>) -> Vec<u64> {
    let active_ids = get_schedules_by_status(env, ScheduleStatus::Active);
    let mut executed = Vec::new(env);

    for i in 0..active_ids.len() {
        let id = active_ids.get(i).unwrap();
        if let Ok(true) = execute_schedule(env, id, condition_value) {
            executed.push_back(id);
        }
    }

    executed
}

fn add_to_status_index(env: &Env, status: ScheduleStatus, id: u64) {
    let mut ids: Vec<u64> = env
        .storage()
        .persistent()
        .get(&ScheduleKey::ByStatus(status.clone()))
        .unwrap_or_else(|| Vec::new(env));
    ids.push_back(id);
    env.storage()
        .persistent()
        .set(&ScheduleKey::ByStatus(status), &ids);
}

fn remove_from_status_index(env: &Env, status: ScheduleStatus, id: u64) {
    let ids: Vec<u64> = env
        .storage()
        .persistent()
        .get(&ScheduleKey::ByStatus(status.clone()))
        .unwrap_or_else(|| Vec::new(env));
    let mut filtered = Vec::new(env);
    for i in 0..ids.len() {
        let existing = ids.get(i).unwrap();
        if existing != id {
            filtered.push_back(existing);
        }
    }
    env.storage()
        .persistent()
        .set(&ScheduleKey::ByStatus(status), &filtered);
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::testutils::{Address as _, Ledger};
    use soroban_sdk::Env;

    fn setup() -> (Env, Address) {
        let env = Env::default();
        env.mock_all_auths();
        let creator = Address::generate(&env);
        (env, creator)
    }

    #[test]
    fn test_schedule_creation() {
        let (env, creator) = setup();
        let id = create_schedule(
            &env,
            creator.clone(),
            42,
            1000,
            TriggerType::Timestamp(100),
        )
        .unwrap();

        let schedule = get_schedule(&env, id).unwrap();
        assert_eq!(schedule.id, id);
        assert_eq!(schedule.creator, creator);
        assert_eq!(schedule.invoice_id, 42);
        assert_eq!(schedule.amount, 1000);
        assert_eq!(schedule.status, ScheduleStatus::Active);
        assert_eq!(schedule.trigger, TriggerType::Timestamp(100));
    }

    #[test]
    fn test_timestamp_trigger_fires_when_due() {
        let (env, creator) = setup();
        env.ledger().set_timestamp(50);
        let id = create_schedule(
            &env,
            creator,
            1,
            500,
            TriggerType::Timestamp(100),
        )
        .unwrap();

        // Not due yet.
        assert_eq!(execute_schedule(&env, id, None), Ok(false));
        assert_eq!(get_schedule(&env, id).unwrap().status, ScheduleStatus::Active);

        // Advance ledger time to the due timestamp.
        env.ledger().set_timestamp(100);
        assert_eq!(execute_schedule(&env, id, None), Ok(true));
        assert_eq!(
            get_schedule(&env, id).unwrap().status,
            ScheduleStatus::Executed
        );
    }

    #[test]
    fn test_condition_trigger_fires_when_satisfied() {
        let (env, creator) = setup();
        let condition = ConditionData {
            condition_id: Symbol::new(&env, "delivery"),
            required_value: 10,
        };
        let id = create_schedule(
            &env,
            creator,
            7,
            250,
            TriggerType::Condition(condition),
        )
        .unwrap();

        // Condition not satisfied.
        assert_eq!(execute_schedule(&env, id, Some(5)), Ok(false));
        assert_eq!(get_schedule(&env, id).unwrap().status, ScheduleStatus::Active);

        // Condition satisfied.
        assert_eq!(execute_schedule(&env, id, Some(10)), Ok(true));
        assert_eq!(
            get_schedule(&env, id).unwrap().status,
            ScheduleStatus::Executed
        );
    }

    #[test]
    fn test_non_due_schedules_do_not_fire() {
        let (env, creator) = setup();
        env.ledger().set_timestamp(10);

        let ts_id = create_schedule(
            &env,
            creator.clone(),
            1,
            100,
            TriggerType::Timestamp(1000),
        )
        .unwrap();

        let condition = ConditionData {
            condition_id: Symbol::new(&env, "approval"),
            required_value: 100,
        };
        let cond_id = create_schedule(
            &env,
            creator,
            2,
            200,
            TriggerType::Condition(condition),
        )
        .unwrap();

        let executed = execute_due_schedules(&env, Some(50));
        assert_eq!(executed.len(), 0);
        assert_eq!(
            get_schedule(&env, ts_id).unwrap().status,
            ScheduleStatus::Active
        );
        assert_eq!(
            get_schedule(&env, cond_id).unwrap().status,
            ScheduleStatus::Active
        );
    }

    #[test]
    fn test_cancellation_prevents_execution() {
        let (env, creator) = setup();
        env.ledger().set_timestamp(100);

        let id = create_schedule(
            &env,
            creator.clone(),
            1,
            100,
            TriggerType::Timestamp(50),
        )
        .unwrap();

        cancel_schedule(&env, creator, id).unwrap();
        assert_eq!(
            get_schedule(&env, id).unwrap().status,
            ScheduleStatus::Cancelled
        );

        // Execution must fail for a cancelled schedule.
        assert_eq!(execute_schedule(&env, id, None), Err(ScheduleError::NotActive));
        assert_eq!(
            get_schedule(&env, id).unwrap().status,
            ScheduleStatus::Cancelled
        );

        // Execution engine must skip cancelled schedules.
        let executed = execute_due_schedules(&env, None);
        assert_eq!(executed.len(), 0);
    }

    #[test]
    fn test_double_execution_prevention() {
        let (env, creator) = setup();
        env.ledger().set_timestamp(100);

        let id = create_schedule(
            &env,
            creator,
            1,
            100,
            TriggerType::Timestamp(50),
        )
        .unwrap();

        assert_eq!(execute_schedule(&env, id, None), Ok(true));
        // Second attempt must fail because the schedule is no longer active.
        assert_eq!(execute_schedule(&env, id, None), Err(ScheduleError::NotActive));

        // Running the engine again must not re-execute.
        let executed = execute_due_schedules(&env, None);
        assert_eq!(executed.len(), 0);
        assert_eq!(
            get_schedule(&env, id).unwrap().status,
            ScheduleStatus::Executed
        );
    }

    #[test]
    fn test_query_by_creator_and_status() {
        let (env, creator) = setup();
        let other = Address::generate(&env);
        env.ledger().set_timestamp(100);

        let id1 = create_schedule(
            &env,
            creator.clone(),
            1,
            100,
            TriggerType::Timestamp(50),
        )
        .unwrap();
        let id2 = create_schedule(
            &env,
            creator.clone(),
            2,
            200,
            TriggerType::Timestamp(500),
        )
        .unwrap();
        let id3 = create_schedule(
            &env,
            other.clone(),
            3,
            300,
            TriggerType::Timestamp(50),
        )
        .unwrap();

        let creator_ids = get_schedules_by_creator(&env, creator.clone());
        assert_eq!(creator_ids.len(), 2);
        assert_eq!(creator_ids.get(0).unwrap(), id1);
        assert_eq!(creator_ids.get(1).unwrap(), id2);

        let other_ids = get_schedules_by_creator(&env, other);
        assert_eq!(other_ids.len(), 1);
        assert_eq!(other_ids.get(0).unwrap(), id3);

        // Execute due schedules: id1 and id3 are due, id2 is not.
        let executed = execute_due_schedules(&env, None);
        assert_eq!(executed.len(), 2);

        let active = get_schedules_by_status(&env, ScheduleStatus::Active);
        assert_eq!(active.len(), 1);
        assert_eq!(active.get(0).unwrap(), id2);

        let executed_ids = get_schedules_by_status(&env, ScheduleStatus::Executed);
        assert_eq!(executed_ids.len(), 2);
    }

    #[test]
    fn test_invalid_and_cancelled_schedule_handling() {
        let (env, creator) = setup();

        // Non-existent schedule.
        assert_eq!(
            execute_schedule(&env, 999, None),
            Err(ScheduleError::NotFound)
        );
        assert_eq!(
            cancel_schedule(&env, creator.clone(), 999),
            Err(ScheduleError::NotFound)
        );

        // Invalid amount.
        assert_eq!(
            create_schedule(&env, creator.clone(), 1, 0, TriggerType::Timestamp(10)),
            Err(ScheduleError::InvalidAmount)
        );

        // Cancelling an already-cancelled schedule fails.
        let id = create_schedule(
            &env,
            creator.clone(),
            1,
            100,
            TriggerType::Timestamp(10),
        )
        .unwrap();
        cancel_schedule(&env, creator.clone(), id).unwrap();
        assert_eq!(
            cancel_schedule(&env, creator, id),
            Err(ScheduleError::NotActive)
        );
    }
}