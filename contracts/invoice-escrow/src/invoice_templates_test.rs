#![cfg(test)]

use crate::invoice_templates::TemplateError;
use crate::{InvoiceEscrowContract, InvoiceEscrowContractClient};
use soroban_sdk::testutils::Address as _;
use soroban_sdk::{Address, Env};

fn setup() -> (Env, InvoiceEscrowContractClient<'static>, Address, Address) {
    let env = Env::default();
    env.mock_all_auths();
    let cid = env.register_contract(None, InvoiceEscrowContract);
    let client = InvoiceEscrowContractClient::new(&env, &cid);
    client.initialize(&Address::generate(&env));
    let owner = Address::generate(&env);
    let token = Address::generate(&env);
    (env, client, owner, token)
}

#[test]
fn create_and_read_template() {
    let (_e, c, o, t) = setup();
    let id = c.create_invoice_template(&o, &t, &500, &3_600);
    let tpl = c.get_invoice_template(&id);
    assert_eq!((tpl.total_amount, tpl.duration_secs, tpl.owner), (500, 3_600, o));
}

#[test]
fn invalid_template_rejected() {
    let (_e, c, o, t) = setup();
    assert_eq!(c.try_create_invoice_template(&o, &t, &0, &10), Err(Ok(TemplateError::InvalidTemplate)));
    assert_eq!(c.try_create_invoice_template(&o, &t, &10, &0), Err(Ok(TemplateError::InvalidTemplate)));
}

#[test]
fn apply_template_creates_invoice() {
    let (_e, c, o, t) = setup();
    let id = c.create_invoice_template(&o, &t, &500, &3_600);
    let inv_id = c.create_invoice_from_template(&id, &None, &None);
    let inv = c.get_invoice(&inv_id);
    assert_eq!((inv.total_amount, inv.deadline, inv.creator), (500, 3_600, o));
}

#[test]
fn apply_with_overrides() {
    let (_e, c, o, t) = setup();
    let id = c.create_invoice_template(&o, &t, &500, &3_600);
    let inv_id = c.create_invoice_from_template(&id, &Some(900), &Some(7_200));
    let inv = c.get_invoice(&inv_id);
    assert_eq!((inv.total_amount, inv.deadline), (900, 7_200));
}

#[test]
fn update_customises_template() {
    let (_e, c, o, t) = setup();
    let id = c.create_invoice_template(&o, &t, &500, &3_600);
    c.update_invoice_template(&id, &700, &1_000);
    let tpl = c.get_invoice_template(&id);
    assert_eq!((tpl.total_amount, tpl.duration_secs), (700, 1_000));
}

#[test]
fn delete_removes_template() {
    let (_e, c, o, t) = setup();
    let id = c.create_invoice_template(&o, &t, &500, &3_600);
    c.delete_invoice_template(&id);
    assert_eq!(c.try_get_invoice_template(&id), Err(Ok(TemplateError::TemplateNotFound)));
}
