#![cfg(test)]

extern crate std;

use crate::invoice_validation::InvoiceExtError;
use crate::{InvoiceEscrowContract, InvoiceEscrowContractClient};
use soroban_sdk::testutils::Address as _;
use soroban_sdk::{symbol_short, Address, Env, String, Symbol};

fn setup(env: &Env) -> (InvoiceEscrowContractClient<'_>, u64) {
    env.mock_all_auths();
    let id = env.register_contract(None, InvoiceEscrowContract);
    let c = InvoiceEscrowContractClient::new(env, &id);
    c.initialize(&Address::generate(env));
    let token = env.register_stellar_asset_contract_v2(Address::generate(env)).address();
    let inv = c.create_invoice(&Address::generate(env), &token, &100, &10_000);
    (c, inv)
}

#[test]
fn set_and_get() {
    let env = Env::default();
    let (c, id) = setup(&env);
    c.set_invoice_metadata(&id, &symbol_short!("po"), &String::from_str(&env, "PO-1"));
    assert_eq!(c.get_invoice_metadata(&id, &symbol_short!("po")), Some(String::from_str(&env, "PO-1")));
    assert_eq!(c.get_invoice_metadata(&id, &symbol_short!("nope")), None);
}

#[test]
fn overwrite_keeps_entry_count() {
    let env = Env::default();
    let (c, id) = setup(&env);
    c.set_invoice_metadata(&id, &symbol_short!("po"), &String::from_str(&env, "a"));
    c.set_invoice_metadata(&id, &symbol_short!("po"), &String::from_str(&env, "b"));
    assert_eq!(c.get_invoice_metadata_all(&id).len(), 1);
}

#[test]
fn tracking_counts_updates() {
    let env = Env::default();
    let (c, id) = setup(&env);
    c.set_invoice_metadata(&id, &symbol_short!("po"), &String::from_str(&env, "a"));
    c.set_invoice_metadata(&id, &symbol_short!("ref"), &String::from_str(&env, "b"));
    let s = c.get_metadata_stats(&id).unwrap();
    assert_eq!(s.entries, 2);
    assert_eq!(s.updates, 2);
}

#[test]
fn entry_limit_enforced() {
    let env = Env::default();
    let (c, id) = setup(&env);
    let keys = ["k1", "k2", "k3", "k4", "k5", "k6", "k7", "k8", "k9"];
    for (i, k) in keys.iter().enumerate() {
        let r = c.try_set_invoice_metadata(&id, &Symbol::new(&env, k), &String::from_str(&env, "v"));
        if i < 8 {
            assert!(r.is_ok());
        } else {
            assert_eq!(r, Err(Ok(InvoiceExtError::MetadataLimit)));
        }
    }
}

#[test]
fn empty_or_long_value_rejected() {
    let env = Env::default();
    let (c, id) = setup(&env);
    assert_eq!(
        c.try_set_invoice_metadata(&id, &symbol_short!("po"), &String::from_str(&env, "")),
        Err(Ok(InvoiceExtError::InvalidMetadata))
    );
    let long = "x".repeat(65);
    assert_eq!(
        c.try_set_invoice_metadata(&id, &symbol_short!("po"), &String::from_str(&env, &long)),
        Err(Ok(InvoiceExtError::InvalidMetadata))
    );
}

#[test]
fn remove_entry() {
    let env = Env::default();
    let (c, id) = setup(&env);
    c.set_invoice_metadata(&id, &symbol_short!("po"), &String::from_str(&env, "a"));
    c.remove_invoice_metadata(&id, &symbol_short!("po"));
    assert_eq!(c.get_invoice_metadata(&id, &symbol_short!("po")), None);
    assert_eq!(
        c.try_remove_invoice_metadata(&id, &symbol_short!("po")),
        Err(Ok(InvoiceExtError::InvalidMetadata))
    );
}

#[test]
fn analytics_total_updates() {
    let env = Env::default();
    let (c, id) = setup(&env);
    assert_eq!(c.total_metadata_updates(), 0);
    c.set_invoice_metadata(&id, &symbol_short!("po"), &String::from_str(&env, "a"));
    c.remove_invoice_metadata(&id, &symbol_short!("po"));
    assert_eq!(c.total_metadata_updates(), 2);
}
