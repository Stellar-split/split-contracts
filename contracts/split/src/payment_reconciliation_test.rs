#![cfg(test)]

use soroban_sdk::{
    testutils::{Address as _, Events, Ledger},
    token, vec, Address, Env, IntoVal, Symbol, Vec,
};

use crate::{
    PaymentReconciliationError, ReconciliationReport, SplitContract, SplitContractClient,
    SplitError, SplitStatus,
};

fn setup(env: &Env) -> (SplitContractClient<'_>, Address, Address, Address, Address) {
    env.mock_all_auths();

    let contract_id = env.register_contract(None, SplitContract);
    let client = SplitContractClient::new(env, &contract_id);

    let admin = Address::generate(env);
    let token_admin = Address::generate(env);
    let token_id = env.register_stellar_asset_contract(token_admin.clone());
    let token = token::Client::new(env, &token_id);
    let token_admin_client = token::StellarAssetClient::new(env, &token_id);

    let sender = Address::generate(env);
    let recipient_a = Address::generate(env);
    let recipient_b = Address::generate(env);

    token_admin_client.mint(&sender, &10_000);

    client.initialize(&admin, &token_id);

    (client, admin, token_id, sender, recipient_a)
}

fn create_split(
    env: &Env,
    client: &SplitContractClient<'_>,
    sender: &Address,
    recipients: Vec<(Address, u32)>,
    total: i128,
) -> u64 {
    let id = client.create_split(sender, &recipients, &total, &0u64);
    id
}

#[test]
fn test_reconciliation_matching_state() {
    let env = Env::default();
    let (client, _admin, token_id, sender, recipient_a) = setup(&env);
    let recipient_b = Address::generate(&env);

    let recipients = vec![
        &env,
        (recipient_a.clone(), 6_000u32),
        (recipient_b.clone(), 4_000u32),
    ];
    let split_id = create_split(&env, &client, &sender, recipients, 10_000);

    // Fund and execute the split so on-chain state matches expected payments.
    client.fund_split(&split_id, &sender, &10_000);
    client.execute_split(&split_id);

    let report: ReconciliationReport = client.reconcile_split(&split_id);

    assert!(report.matched, "expected reconciliation to match");
    assert_eq!(report.discrepancies.len(), 0);
    assert_eq!(report.expected_total, 10_000);
    assert_eq!(report.actual_total, 10_000);
    assert_eq!(report.split_id, split_id);

    // Token balances reflect the split.
    let token = token::Client::new(&env, &token_id);
    assert_eq!(token.balance(&recipient_a), 6_000);
    assert_eq!(token.balance(&recipient_b), 4_000);
}

#[test]
fn test_reconciliation_mismatch_detection() {
    let env = Env::default();
    let (client, _admin, _token_id, sender, recipient_a) = setup(&env);
    let recipient_b = Address::generate(&env);

    let recipients = vec![
        &env,
        (recipient_a.clone(), 5_000u32),
        (recipient_b.clone(), 5_000u32),
    ];
    let split_id = create_split(&env, &client, &sender, recipients, 10_000);

    // Only partially fund: expected total is 10_000 but actual is 4_000.
    client.fund_split(&split_id, &sender, &4_000);

    let report: ReconciliationReport = client.reconcile_split(&split_id);

    assert!(!report.matched, "expected reconciliation to detect mismatch");
    assert!(!report.discrepancies.is_empty());
    assert_eq!(report.expected_total, 10_000);
    assert_eq!(report.actual_total, 4_000);
}

#[test]
fn test_reconciliation_categorized_discrepancies() {
    let env = Env::default();
    let (client, _admin, _token_id, sender, recipient_a) = setup(&env);
    let recipient_b = Address::generate(&env);

    let recipients = vec![
        &env,
        (recipient_a.clone(), 7_000u32),
        (recipient_b.clone(), 3_000u32),
    ];
    let split_id = create_split(&env, &client, &sender, recipients, 10_000);

    // Underfunded split: discrepancy should be categorized as underfunded.
    client.fund_split(&split_id, &sender, &2_500);

    let report: ReconciliationReport = client.reconcile_split(&split_id);

    assert!(!report.matched);
    assert_eq!(report.discrepancies.len(), 1);

    let discrepancy = report.discrepancies.get(0).unwrap();
    assert_eq!(discrepancy.kind, Symbol::new(&env, "underfunded"));
    assert_eq!(discrepancy.expected, 10_000);
    assert_eq!(discrepancy.actual, 2_500);
    assert_eq!(discrepancy.delta, -7_500);
}

#[test]
fn test_reconciliation_guarded_auto_correction() {
    let env = Env::default();
    let (client, _admin, token_id, sender, recipient_a) = setup(&env);
    let recipient_b = Address::generate(&env);

    let recipients = vec![
        &env,
        (recipient_a.clone(), 6_000u32),
        (recipient_b.clone(), 4_000u32),
    ];
    let split_id = create_split(&env, &client, &sender, recipients, 10_000);

    // Fund fully but do not execute: the split is funded yet unexecuted.
    client.fund_split(&split_id, &sender, &10_000);

    let report: ReconciliationReport = client.reconcile_split(&split_id);
    assert!(!report.matched);

    // Auto-correction is guarded: it requires explicit authorization and
    // only corrects discrepancies that are safe to correct.
    let corrected = client.auto_correct_reconciliation(&split_id, &sender);
    assert!(corrected, "expected guarded auto-correction to succeed");

    let after: ReconciliationReport = client.reconcile_split(&split_id);
    assert!(after.matched, "expected reconciliation to match after correction");

    let token = token::Client::new(&env, &token_id);
    assert_eq!(token.balance(&recipient_a), 6_000);
    assert_eq!(token.balance(&recipient_b), 4_000);
}

#[test]
fn test_reconciliation_over_bound_rejection() {
    let env = Env::default();
    let (client, _admin, _token_id, sender, recipient_a) = setup(&env);
    let recipient_b = Address::generate(&env);

    let recipients = vec![
        &env,
        (recipient_a.clone(), 5_000u32),
        (recipient_b.clone(), 5_000u32),
    ];
    let split_id = create_split(&env, &client, &sender, recipients, 10_000);

    // Overfund beyond the expected total.
    client.fund_split(&split_id, &sender, &12_000);

    let report: ReconciliationReport = client.reconcile_split(&split_id);
    assert!(!report.matched);
    assert_eq!(report.actual_total, 12_000);

    // Auto-correction must reject an over-bound state rather than silently
    // moving funds.
    let result = client.try_auto_correct_reconciliation(&split_id, &sender);
    assert_eq!(
        result,
        Err(Ok(SplitError::ReconciliationOverBound)),
        "expected over-bound rejection"
    );
}

#[test]
fn test_reconciliation_nothing_to_correct() {
    let env = Env::default();
    let (client, _admin, _token_id, sender, recipient_a) = setup(&env);
    let recipient_b = Address::generate(&env);

    let recipients = vec![
        &env,
        (recipient_a.clone(), 6_000u32),
        (recipient_b.clone(), 4_000u32),
    ];
    let split_id = create_split(&env, &client, &sender, recipients, 10_000);

    client.fund_split(&split_id, &sender, &10_000);
    client.execute_split(&split_id);

    // Already reconciled: auto-correction should be a safe no-op.
    let corrected = client.auto_correct_reconciliation(&split_id, &sender);
    assert!(!corrected, "expected nothing to correct");

    let report: ReconciliationReport = client.reconcile_split(&split_id);
    assert!(report.matched);
    assert_eq!(report.discrepancies.len(), 0);
}

#[test]
fn test_reconciliation_reporting_events() {
    let env = Env::default();
    let (client, _admin, _token_id, sender, recipient_a) = setup(&env);
    let recipient_b = Address::generate(&env);

    let recipients = vec![
        &env,
        (recipient_a.clone(), 5_000u32),
        (recipient_b.clone(), 5_000u32),
    ];
    let split_id = create_split(&env, &client, &sender, recipients, 10_000);

    client.fund_split(&split_id, &sender, &5_000);

    let report: ReconciliationReport = client.reconcile_split(&split_id);
    assert!(!report.matched);

    // Reconciliation must emit a reporting event describing the outcome.
    let events = env.events().all();
    let expected_topic: Vec<soroban_sdk::Val> =
        vec![&env, Symbol::new(&env, "reconciliation").into_val(&env)];
    let found = events.iter().any(|(_, topics, _)| topics == expected_topic);
    assert!(found, "expected reconciliation reporting event to be emitted");

    // The report is also retrievable for off-chain reporting consumers.
    let stored = client.get_reconciliation_report(&split_id);
    assert_eq!(stored.split_id, split_id);
    assert_eq!(stored.expected_total, 10_000);
    assert_eq!(stored.actual_total, 5_000);
    assert!(!stored.matched);
}