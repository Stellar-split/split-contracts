#![cfg(test)]

use crate::invoice_validation::InvoiceExtError;
use crate::{InvoiceEscrowContract, InvoiceEscrowContractClient};
use soroban_sdk::testutils::Address as _;
use soroban_sdk::{token, vec, Address, Env};

struct Ctx<'a> {
    env: Env,
    c: InvoiceEscrowContractClient<'a>,
    contract: Address,
    id: u64,
    payer: Address,
}

fn setup<'a>() -> Ctx<'a> {
    let env = Env::default();
    env.mock_all_auths();
    let contract = env.register_contract(None, InvoiceEscrowContract);
    let c = InvoiceEscrowContractClient::new(&env, &contract);
    c.initialize(&Address::generate(&env));
    let token = env.register_stellar_asset_contract_v2(Address::generate(&env)).address();
    let payer = Address::generate(&env);
    token::StellarAssetClient::new(&env, &token).mint(&payer, &1_000);
    let id = c.create_invoice(&Address::generate(&env), &token, &1_000, &10_000);
    c.deposit(&payer, &id, &300, &0u64);
    Ctx { env, c, contract, id, payer }
}

fn corrupt(ctx: &Ctx, funded: i128) {
    ctx.env.as_contract(&ctx.contract, || {
        let mut inv = crate::get_invoice(&ctx.env, ctx.id).unwrap();
        inv.funded_amount = funded;
        crate::save_invoice(&ctx.env, ctx.id, &inv);
    });
}

#[test]
fn matching_invoice_reports_matched() {
    let x = setup();
    let r = x.c.reconcile_invoice(&x.id, &vec![&x.env, x.payer.clone()]);
    assert!(r.matched);
    assert_eq!(r.difference, 0);
}

#[test]
fn mismatch_detected() {
    let x = setup();
    corrupt(&x, 250);
    let r = x.c.reconcile_invoice(&x.id, &vec![&x.env, x.payer.clone()]);
    assert!(!r.matched);
    assert_eq!(r.recorded_deposits, 300);
    assert_eq!(r.difference, 50);
}

#[test]
fn report_without_payers_shows_gap() {
    let x = setup();
    let r = x.c.reconcile_invoice(&x.id, &vec![&x.env]);
    assert_eq!(r.difference, -300);
}

#[test]
fn duplicate_payers_rejected() {
    let x = setup();
    let r = x.c.try_reconcile_invoice(&x.id, &vec![&x.env, x.payer.clone(), x.payer.clone()]);
    assert_eq!(r, Err(Ok(InvoiceExtError::InvalidMetadata)));
}

#[test]
fn auto_correct_within_bound() {
    let x = setup();
    corrupt(&x, 250);
    assert_eq!(x.c.auto_correct_invoice(&x.id, &vec![&x.env, x.payer.clone()], &100), 50);
    assert_eq!(x.c.get_invoice(&x.id).funded_amount, 300);
}

#[test]
fn auto_correct_over_bound_rejected() {
    let x = setup();
    corrupt(&x, 100);
    let r = x.c.try_auto_correct_invoice(&x.id, &vec![&x.env, x.payer.clone()], &50);
    assert_eq!(r, Err(Ok(InvoiceExtError::AdjustmentTooLarge)));
}

#[test]
fn auto_correct_nothing_to_do() {
    let x = setup();
    let r = x.c.try_auto_correct_invoice(&x.id, &vec![&x.env, x.payer.clone()], &50);
    assert_eq!(r, Err(Ok(InvoiceExtError::NothingToCorrect)));
}

#[test]
fn unknown_invoice_rejected() {
    let x = setup();
    let r = x.c.try_reconcile_invoice(&999, &vec![&x.env]);
    assert_eq!(r, Err(Ok(InvoiceExtError::InvoiceNotFound)));
}
