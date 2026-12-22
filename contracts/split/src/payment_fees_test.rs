#![cfg(test)]

use soroban_sdk::{testutils::Address as _, Address, Env, Vec};

use crate::{
    payment_fees::{FeeConfig, FeeHistoryEntry, FeeManager, FeeTier},
    split::{SplitContract, SplitContractClient},
};

fn setup() -> (Env, SplitContractClient<'static>, Address, Address) {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register_contract(None, SplitContract);
    let client = SplitContractClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let recipient = Address::generate(&env);

    client.initialize(&admin);

    (env, client, admin, recipient)
}

#[test]
fn test_fee_calculation_correct() {
    let (env, client, admin, _recipient) = setup();

    // Configure a tiered fee structure: 2.5% base, capped at 1000 stroops.
    let config = FeeConfig {
        base_bps: 250,
        min_fee: 10,
        max_fee: 1_000,
        tiers: Vec::from_array(
            &env,
            [
                FeeTier {
                    threshold: 0,
                    bps: 250,
                },
                FeeTier {
                    threshold: 100_000,
                    bps: 150,
                },
            ],
        ),
    };

    client.set_fee_config(&admin, &config);

    // Below the first tier threshold: 250 bps of 10_000 = 250.
    let fee_small = client.calculate_fee(&10_000);
    assert_eq!(fee_small, 250);

    // Above the second tier threshold: 150 bps of 200_000 = 3_000, capped at 1_000.
    let fee_large = client.calculate_fee(&200_000);
    assert_eq!(fee_large, 1_000);

    // Very small amount hits the minimum fee floor.
    let fee_min = client.calculate_fee(&100);
    assert_eq!(fee_min, 10);

    // Zero amount yields zero fee.
    let fee_zero = client.calculate_fee(&0);
    assert_eq!(fee_zero, 0);
}

#[test]
fn test_fee_storage_secure() {
    let (env, client, admin, _recipient) = setup();

    let config = FeeConfig {
        base_bps: 300,
        min_fee: 5,
        max_fee: 5_000,
        tiers: Vec::new(&env),
    };

    client.set_fee_config(&admin, &config);

    // Stored configuration round-trips exactly.
    let stored = client.get_fee_config();
    assert_eq!(stored.base_bps, 300);
    assert_eq!(stored.min_fee, 5);
    assert_eq!(stored.max_fee, 5_000);

    // Fee state is persisted in contract storage, not transient memory.
    let manager = FeeManager::load(&env);
    assert_eq!(manager.config.base_bps, 300);
    assert_eq!(manager.version, 1);

    // Non-admin cannot read privileged internal state through mutation paths.
    let attacker = Address::generate(&env);
    let result = client.try_set_fee_config(&attacker, &config);
    assert!(result.is_err());
}

#[test]
fn test_fee_updates_admin_only() {
    let (env, client, admin, _recipient) = setup();

    let initial = FeeConfig {
        base_bps: 100,
        min_fee: 1,
        max_fee: 1_000,
        tiers: Vec::new(&env),
    };
    client.set_fee_config(&admin, &initial);

    let updated = FeeConfig {
        base_bps: 200,
        min_fee: 2,
        max_fee: 2_000,
        tiers: Vec::new(&env),
    };

    // Admin update succeeds.
    client.set_fee_config(&admin, &updated);
    assert_eq!(client.get_fee_config().base_bps, 200);

    // Non-admin update is rejected.
    let attacker = Address::generate(&env);
    let result = client.try_set_fee_config(&attacker, &updated);
    assert!(result.is_err());

    // Configuration remains unchanged after the rejected attempt.
    assert_eq!(client.get_fee_config().base_bps, 200);
}

#[test]
fn test_fee_history_tracking() {
    let (env, client, admin, _recipient) = setup();

    let first = FeeConfig {
        base_bps: 100,
        min_fee: 1,
        max_fee: 1_000,
        tiers: Vec::new(&env),
    };
    let second = FeeConfig {
        base_bps: 150,
        min_fee: 2,
        max_fee: 1_500,
        tiers: Vec::new(&env),
    };
    let third = FeeConfig {
        base_bps: 200,
        min_fee: 3,
        max_fee: 2_000,
        tiers: Vec::new(&env),
    };

    client.set_fee_config(&admin, &first);
    client.set_fee_config(&admin, &second);
    client.set_fee_config(&admin, &third);

    let history: Vec<FeeHistoryEntry> = client.get_fee_history();
    assert_eq!(history.len(), 3);

    assert_eq!(history.get(0).unwrap().config.base_bps, 100);
    assert_eq!(history.get(1).unwrap().config.base_bps, 150);
    assert_eq!(history.get(2).unwrap().config.base_bps, 200);

    // History entries are ordered and carry monotonically increasing versions.
    assert_eq!(history.get(0).unwrap().version, 1);
    assert_eq!(history.get(1).unwrap().version, 2);
    assert_eq!(history.get(2).unwrap().version, 3);
}

#[test]
fn test_fee_validation_rejection() {
    let (env, client, admin, _recipient) = setup();

    // Base bps above 10_000 (100%) is invalid.
    let invalid_bps = FeeConfig {
        base_bps: 10_001,
        min_fee: 0,
        max_fee: 1_000,
        tiers: Vec::new(&env),
    };
    assert!(client.try_set_fee_config(&admin, &invalid_bps).is_err());

    // min_fee greater than max_fee is invalid.
    let invalid_bounds = FeeConfig {
        base_bps: 100,
        min_fee: 5_000,
        max_fee: 1_000,
        tiers: Vec::new(&env),
    };
    assert!(client.try_set_fee_config(&admin, &invalid_bounds).is_err());

    // Tier thresholds must be strictly increasing.
    let invalid_tiers = FeeConfig {
        base_bps: 100,
        min_fee: 0,
        max_fee: 1_000,
        tiers: Vec::from_array(
            &env,
            [
                FeeTier {
                    threshold: 500,
                    bps: 100,
                },
                FeeTier {
                    threshold: 500,
                    bps: 50,
                },
            ],
        ),
    };
    assert!(client.try_set_fee_config(&admin, &invalid_tiers).is_err());

    // No invalid configuration was persisted.
    let stored = client.get_fee_config();
    assert_eq!(stored.base_bps, 0);
}

#[test]
fn test_fee_version_bump() {
    let (env, client, admin, _recipient) = setup();

    let config = FeeConfig {
        base_bps: 100,
        min_fee: 1,
        max_fee: 1_000,
        tiers: Vec::new(&env),
    };

    client.set_fee_config(&admin, &config);
    assert_eq!(client.get_fee_version(), 1);

    client.set_fee_config(&admin, &config);
    assert_eq!(client.get_fee_version(), 2);

    let updated = FeeConfig {
        base_bps: 250,
        min_fee: 2,
        max_fee: 2_000,
        tiers: Vec::new(&env),
    };
    client.set_fee_config(&admin, &updated);
    assert_eq!(client.get_fee_version(), 3);

    // Version is reflected in the persisted manager state.
    let manager = FeeManager::load(&env);
    assert_eq!(manager.version, 3);
}