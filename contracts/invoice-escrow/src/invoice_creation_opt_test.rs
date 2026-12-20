#![cfg(test)]

use crate::errors::Error;
use crate::types::EscrowStatus;
use crate::{InvoiceEscrowContract, InvoiceEscrowContractClient};
use soroban_sdk::testutils::{Address as _, Ledger};
use soroban_sdk::{Address, Env};

fn setup() -> (Env, InvoiceEscrowContractClient<'static>, Address, Address) {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().with_mut(|l| l.timestamp = 100);
    let cid = env.register_contract(None, InvoiceEscrowContract);
    let client = InvoiceEscrowContractClient::new(&env, &cid);
    client.initialize(&Address::generate(&env));
    (env.clone(), client, Address::generate(&env), Address::generate(&env))
}

#[test]
fn creation_stores_pending_unfunded_invoice() {
    let (_e, c, cr, t) = setup();
    let id = c.create_invoice(&cr, &t, &500, &1_000);
    let inv = c.get_invoice(&id);
    assert_eq!((inv.total_amount, inv.funded_amount, inv.deadline), (500, 0, 1_000));
    assert_eq!(inv.status, EscrowStatus::Pending);
    assert_eq!(inv.revision, 0);
}

#[test]
fn ids_increment_sequentially() {
    let (_e, c, cr, t) = setup();
    let a = c.create_invoice(&cr, &t, &1, &1_000);
    let b = c.create_invoice(&cr, &t, &1, &1_000);
    assert_eq!(b, a + 1);
}

#[test]
fn zero_amount_rejected() {
    let (_e, c, cr, t) = setup();
    assert_eq!(c.try_create_invoice(&cr, &t, &0, &1_000), Err(Ok(Error::InvalidTotalAmount)));
}

#[test]
fn past_deadline_rejected() {
    let (_e, c, cr, t) = setup();
    assert_eq!(c.try_create_invoice(&cr, &t, &1, &100), Err(Ok(Error::DeadlinePassed)));
}

#[test]
fn far_deadline_rejected() {
    let (_e, c, cr, t) = setup();
    assert_eq!(c.try_create_invoice(&cr, &t, &1, &u64::MAX), Err(Ok(Error::DeadlineOutOfRange)));
}

#[test]
fn failed_creation_does_not_consume_id() {
    let (_e, c, cr, t) = setup();
    let _ = c.try_create_invoice(&cr, &t, &0, &1_000);
    assert_eq!(c.create_invoice(&cr, &t, &1, &1_000), 1);
}

#[test]
fn dry_run_accepts_valid_inputs_and_writes_nothing() {
    let (_e, c, cr, t) = setup();
    c.check_invoice_creation_inputs(&10, &1_000);
    assert_eq!(c.create_invoice(&cr, &t, &10, &1_000), 1);
}

#[test]
fn dry_run_matches_creation_errors() {
    let (_e, c, _cr, _t) = setup();
    assert_eq!(c.try_check_invoice_creation_inputs(&0, &1_000), Err(Ok(Error::InvalidTotalAmount)));
    assert_eq!(c.try_check_invoice_creation_inputs(&1, &100), Err(Ok(Error::DeadlinePassed)));
}
