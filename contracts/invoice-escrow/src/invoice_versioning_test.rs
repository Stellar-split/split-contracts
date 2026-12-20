#![cfg(test)]

use crate::invoice_versioning::VersioningError;
use crate::types::EscrowStatus;
use crate::{InvoiceEscrowContract, InvoiceEscrowContractClient};
use soroban_sdk::testutils::Address as _;
use soroban_sdk::{Address, Env};

fn setup() -> (Env, InvoiceEscrowContractClient<'static>, Address, Address, u64) {
    let env = Env::default();
    env.mock_all_auths();
    let cid = env.register_contract(None, InvoiceEscrowContract);
    let client = InvoiceEscrowContractClient::new(&env, &cid);
    let admin = Address::generate(&env);
    let creator = Address::generate(&env);
    let token = Address::generate(&env);
    client.initialize(&admin);
    let id = client.create_invoice(&creator, &token, &1_000, &10_000);
    (env, client, admin, creator, id)
}

#[test]
fn no_history_before_amend() {
    let (_e, c, _a, _cr, id) = setup();
    assert_eq!(c.get_invoice_version_count(&id), 0);
}

#[test]
fn amend_records_baseline_and_new_version() {
    let (_e, c, _a, _cr, id) = setup();
    assert_eq!(c.amend_invoice_terms(&id, &2_000, &20_000), 2);
    let h = c.get_invoice_versions(&id);
    assert_eq!(h.len(), 2);
    assert_eq!(h.get(0).unwrap().total_amount, 1_000);
    assert_eq!(h.get(1).unwrap().total_amount, 2_000);
}

#[test]
fn amend_updates_invoice() {
    let (_e, c, _a, _cr, id) = setup();
    c.amend_invoice_terms(&id, &2_000, &20_000);
    let inv = c.get_invoice(&id);
    assert_eq!(inv.total_amount, 2_000);
    assert_eq!(inv.deadline, 20_000);
}

#[test]
fn amend_rejects_invalid_terms() {
    let (_e, c, _a, _cr, id) = setup();
    assert_eq!(c.try_amend_invoice_terms(&id, &0, &20_000), Err(Ok(VersioningError::InvalidTerms)));
}

#[test]
fn amend_rejects_cancelled_invoice() {
    let (_e, c, _a, _cr, id) = setup();
    c.cancel_invoice(&id);
    assert_ne!(c.get_invoice(&id).status, EscrowStatus::Pending);
    assert_eq!(c.try_amend_invoice_terms(&id, &5, &20_000), Err(Ok(VersioningError::NotEditable)));
}

#[test]
fn rollback_restores_baseline_and_logs() {
    let (_e, c, _a, cr, id) = setup();
    c.amend_invoice_terms(&id, &2_000, &20_000);
    assert_eq!(c.rollback_invoice_version(&id, &cr, &1), 3);
    let inv = c.get_invoice(&id);
    assert_eq!((inv.total_amount, inv.deadline), (1_000, 10_000));
    assert_eq!(c.get_invoice_version_count(&id), 3);
}

#[test]
fn rollback_allowed_for_admin_not_stranger() {
    let (e, c, admin, _cr, id) = setup();
    c.amend_invoice_terms(&id, &2_000, &20_000);
    let stranger = Address::generate(&e);
    assert_eq!(c.try_rollback_invoice_version(&id, &stranger, &1), Err(Ok(VersioningError::NotAuthorised)));
    assert_eq!(c.rollback_invoice_version(&id, &admin, &1), 3);
}

#[test]
fn rollback_unknown_version_fails() {
    let (_e, c, _a, cr, id) = setup();
    c.amend_invoice_terms(&id, &2_000, &20_000);
    assert_eq!(c.try_rollback_invoice_version(&id, &cr, &9), Err(Ok(VersioningError::VersionNotFound)));
}
