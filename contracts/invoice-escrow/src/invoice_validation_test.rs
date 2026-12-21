#![cfg(test)]

use crate::invoice_validation::{InvoiceExtError, ValidationRules};
use crate::{InvoiceEscrowContract, InvoiceEscrowContractClient};
use soroban_sdk::testutils::Address as _;
use soroban_sdk::{Address, Env};

fn setup(env: &Env, amount: i128, deadline: u64) -> (InvoiceEscrowContractClient<'_>, u64, Address) {
    env.mock_all_auths();
    let id = env.register_contract(None, InvoiceEscrowContract);
    let c = InvoiceEscrowContractClient::new(env, &id);
    c.initialize(&Address::generate(env));
    let token = env.register_stellar_asset_contract_v2(Address::generate(env)).address();
    let inv = c.create_invoice(&Address::generate(env), &token, &amount, &deadline);
    (c, inv, token)
}

fn rules(min: i128, max: i128, secs: u64, tok: Option<Address>) -> ValidationRules {
    ValidationRules { min_amount: min, max_amount: max, min_deadline_secs: secs, allowed_token: tok }
}

#[test]
fn no_rules_means_valid() {
    let env = Env::default();
    let (c, id, _) = setup(&env, 100, 10_000);
    c.validate_invoice(&id);
    assert_eq!(c.validation_report(&id).len(), 0);
}

#[test]
fn amount_below_min_rejected() {
    let env = Env::default();
    let (c, id, _) = setup(&env, 100, 10_000);
    c.set_validation_rules(&rules(500, 0, 0, None));
    assert_eq!(c.try_validate_invoice(&id), Err(Ok(InvoiceExtError::AmountBelowMin)));
}

#[test]
fn amount_above_max_rejected() {
    let env = Env::default();
    let (c, id, _) = setup(&env, 100, 10_000);
    c.set_validation_rules(&rules(0, 50, 0, None));
    assert_eq!(c.try_validate_invoice(&id), Err(Ok(InvoiceExtError::AmountAboveMax)));
}

#[test]
fn deadline_too_soon_rejected() {
    let env = Env::default();
    let (c, id, _) = setup(&env, 100, 10_000);
    c.set_validation_rules(&rules(0, 0, 1_000_000, None));
    assert_eq!(c.try_validate_invoice(&id), Err(Ok(InvoiceExtError::DeadlineTooSoon)));
}

#[test]
fn token_allowlist_enforced() {
    let env = Env::default();
    let (c, id, _) = setup(&env, 100, 10_000);
    c.set_validation_rules(&rules(0, 0, 0, Some(Address::generate(&env))));
    assert_eq!(c.try_validate_invoice(&id), Err(Ok(InvoiceExtError::TokenNotAllowed)));
}

#[test]
fn report_lists_all_violations() {
    let env = Env::default();
    let (c, id, _) = setup(&env, 100, 10_000);
    c.set_validation_rules(&rules(500, 0, 0, Some(Address::generate(&env))));
    let r = c.validation_report(&id);
    assert_eq!(r.len(), 2);
    assert_eq!(r.get(0), Some(1311));
    assert_eq!(r.get(1), Some(1314));
}

#[test]
fn invalid_rules_and_unknown_invoice() {
    let env = Env::default();
    let (c, _, _) = setup(&env, 100, 10_000);
    assert_eq!(c.try_set_validation_rules(&rules(10, 5, 0, None)), Err(Ok(InvoiceExtError::InvalidRules)));
    assert_eq!(c.try_validate_invoice(&999), Err(Ok(InvoiceExtError::InvoiceNotFound)));
}
