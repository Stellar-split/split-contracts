#![cfg(test)]

use crate::invoice_validation::InvoiceExtError;
use crate::{InvoiceEscrowContract, InvoiceEscrowContractClient};
use soroban_sdk::testutils::Address as _;
use soroban_sdk::{Address, Env};

fn setup(env: &Env) -> (InvoiceEscrowContractClient<'_>, u64, Address) {
    env.mock_all_auths();
    let id = env.register_contract(None, InvoiceEscrowContract);
    let c = InvoiceEscrowContractClient::new(env, &id);
    c.initialize(&Address::generate(env));
    let token = env.register_stellar_asset_contract_v2(Address::generate(env)).address();
    let creator = Address::generate(env);
    let inv = c.create_invoice(&creator, &token, &100, &10_000);
    (c, inv, creator)
}

#[test]
fn pending_invoice_not_archivable() {
    let env = Env::default();
    let (c, id, _) = setup(&env);
    assert_eq!(c.try_archive_invoice(&id), Err(Ok(InvoiceExtError::NotArchivable)));
}

#[test]
fn archive_cancelled_invoice() {
    let env = Env::default();
    let (c, id, creator) = setup(&env);
    c.cancel_invoice(&id);
    c.archive_invoice(&id);
    let a = c.get_archived_invoice(&id);
    assert_eq!(a.creator, creator);
    assert_eq!(a.total_amount, 100);
    assert_eq!(a.final_status, 2);
}

#[test]
fn archive_twice_fails() {
    let env = Env::default();
    let (c, id, _) = setup(&env);
    c.cancel_invoice(&id);
    c.archive_invoice(&id);
    assert_eq!(c.try_archive_invoice(&id), Err(Ok(InvoiceExtError::AlreadyArchived)));
}

#[test]
fn retrieve_missing_archive_fails() {
    let env = Env::default();
    let (c, id, _) = setup(&env);
    assert_eq!(c.try_get_archived_invoice(&id), Err(Ok(InvoiceExtError::NotArchived)));
}

#[test]
fn is_archived_flag() {
    let env = Env::default();
    let (c, id, _) = setup(&env);
    assert!(!c.is_invoice_archived(&id));
    c.cancel_invoice(&id);
    c.archive_invoice(&id);
    assert!(c.is_invoice_archived(&id));
}

#[test]
fn archive_unknown_invoice_fails() {
    let env = Env::default();
    let (c, _, _) = setup(&env);
    assert_eq!(c.try_archive_invoice(&999), Err(Ok(InvoiceExtError::InvoiceNotFound)));
}
