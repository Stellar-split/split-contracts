#![cfg(test)]

use crate::invoice_batch::{BatchEntry, BatchError, MAX_BATCH};
use crate::{InvoiceEscrowContract, InvoiceEscrowContractClient};
use soroban_sdk::testutils::Address as _;
use soroban_sdk::{vec, Address, Env, Vec};

fn setup() -> (Env, InvoiceEscrowContractClient<'static>, Address, Address) {
    let env = Env::default();
    env.mock_all_auths();
    let cid = env.register_contract(None, InvoiceEscrowContract);
    let client = InvoiceEscrowContractClient::new(&env, &cid);
    client.initialize(&Address::generate(&env));
    let creator = Address::generate(&env);
    let token = Address::generate(&env);
    (env, client, creator, token)
}

fn entry(token: &Address, total: i128, deadline: u64) -> BatchEntry {
    BatchEntry { token: token.clone(), total_amount: total, deadline }
}

#[test]
fn batch_creates_all() {
    let (env, c, cr, t) = setup();
    let r = c.create_invoice_batch(&cr, &vec![&env, entry(&t, 100, 1_000), entry(&t, 200, 2_000)]);
    assert_eq!((r.total, r.succeeded, r.failed), (2, 2, 0));
    assert_eq!(c.get_invoice(&r.ids.get(1).unwrap()).total_amount, 200);
}

#[test]
fn batch_ids_are_distinct() {
    let (env, c, cr, t) = setup();
    let r = c.create_invoice_batch(&cr, &vec![&env, entry(&t, 1, 1_000), entry(&t, 1, 1_000)]);
    assert_ne!(r.ids.get(0).unwrap(), r.ids.get(1).unwrap());
}

#[test]
fn batch_reports_failed_item_and_continues() {
    let (env, c, cr, t) = setup();
    let r = c.create_invoice_batch(&cr, &vec![&env, entry(&t, 100, 1_000), entry(&t, 0, 1_000), entry(&t, 50, 1_000)]);
    assert_eq!((r.succeeded, r.failed), (2, 1));
    assert_eq!(r.ids.get(1).unwrap(), 0);
    assert_ne!(r.error_codes.get(1).unwrap(), 0);
    assert_eq!(r.error_codes.get(0).unwrap(), 0);
}

#[test]
fn batch_failed_item_leaves_no_invoice() {
    let (env, c, cr, t) = setup();
    let r = c.create_invoice_batch(&cr, &vec![&env, entry(&t, 0, 1_000), entry(&t, 5, 1_000)]);
    assert_eq!(c.get_invoice(&r.ids.get(1).unwrap()).total_amount, 5);
}

#[test]
fn empty_batch_rejected() {
    let (env, c, cr, _t) = setup();
    assert_eq!(c.try_create_invoice_batch(&cr, &Vec::new(&env)), Err(Ok(BatchError::EmptyBatch)));
}

#[test]
fn oversized_batch_rejected() {
    let (env, c, cr, t) = setup();
    let mut v = Vec::new(&env);
    for _ in 0..(MAX_BATCH + 1) {
        v.push_back(entry(&t, 1, 1_000));
    }
    assert_eq!(c.try_create_invoice_batch(&cr, &v), Err(Ok(BatchError::BatchTooLarge)));
}

#[test]
fn last_report_is_stored() {
    let (env, c, cr, t) = setup();
    assert_eq!(c.get_last_batch_report(&cr), None);
    let r = c.create_invoice_batch(&cr, &vec![&env, entry(&t, 1, 1_000)]);
    assert_eq!(c.get_last_batch_report(&cr), Some(r));
}
