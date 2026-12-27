//! Issue #1314: Invoice templates.
//!
//! A template is a creator-owned reusable parameter set (token, total amount,
//! duration in seconds). Applying it creates a normal invoice through the
//! existing `create_invoice` path, with optional per-call overrides.

use crate::{create_invoice_unauthed, InvoiceEscrowContract, InvoiceEscrowContractArgs, InvoiceEscrowContractClient};
use soroban_sdk::{contracterror, contractimpl, contracttype, symbol_short, Address, Env, Symbol};

/// Errors for the templates module (codes 1411-1419).
#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum TemplateError {
    /// Template does not exist.
    TemplateNotFound = 1411,
    /// Caller does not own the template.
    NotTemplateOwner = 1412,
    /// Amount or duration is not positive.
    InvalidTemplate = 1413,
    /// The underlying invoice creation failed (e.g. not initialised, bad deadline).
    CreationFailed = 1414,
}

/// Reusable invoice parameters.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InvoiceTemplate {
    /// Owner of the template.
    pub owner: Address,
    /// Token contract the invoice will use.
    pub token: Address,
    /// Default total amount.
    pub total_amount: i128,
    /// Default duration; the deadline is `now + duration_secs` at application time.
    pub duration_secs: u64,
}

fn counter_key() -> Symbol {
    symbol_short!("tpl_cnt")
}

fn template_key(id: u32) -> (Symbol, u32) {
    (symbol_short!("tpl_item"), id)
}

fn load(env: &Env, id: u32) -> Result<InvoiceTemplate, TemplateError> {
    env.storage()
        .persistent()
        .get(&template_key(id))
        .ok_or(TemplateError::TemplateNotFound)
}

#[contractimpl]
impl InvoiceEscrowContract {
    /// Store a new template owned by `owner`; returns its id.
    pub fn create_invoice_template(
        env: Env,
        owner: Address,
        token: Address,
        total_amount: i128,
        duration_secs: u64,
    ) -> Result<u32, TemplateError> {
        owner.require_auth();
        if total_amount <= 0 || duration_secs == 0 {
            return Err(TemplateError::InvalidTemplate);
        }
        let id: u32 = env.storage().instance().get(&counter_key()).unwrap_or(0u32) + 1;
        env.storage().instance().set(&counter_key(), &id);
        let t = InvoiceTemplate { owner, token, total_amount, duration_secs };
        env.storage().persistent().set(&template_key(id), &t);
        Ok(id)
    }

    /// Read a template.
    pub fn get_invoice_template(env: Env, template_id: u32) -> Result<InvoiceTemplate, TemplateError> {
        load(&env, template_id)
    }

    /// Customise a template's amount and duration (owner only).
    pub fn update_invoice_template(
        env: Env,
        template_id: u32,
        total_amount: i128,
        duration_secs: u64,
    ) -> Result<(), TemplateError> {
        let mut t = load(&env, template_id)?;
        t.owner.require_auth();
        if total_amount <= 0 || duration_secs == 0 {
            return Err(TemplateError::InvalidTemplate);
        }
        t.total_amount = total_amount;
        t.duration_secs = duration_secs;
        env.storage().persistent().set(&template_key(template_id), &t);
        Ok(())
    }

    /// Delete a template (owner only).
    pub fn delete_invoice_template(env: Env, template_id: u32) -> Result<(), TemplateError> {
        let t = load(&env, template_id)?;
        t.owner.require_auth();
        env.storage().persistent().remove(&template_key(template_id));
        Ok(())
    }

    /// Create an invoice from a template (owner only) via the normal creation
    /// path, optionally overriding the amount and/or duration. Returns the invoice id.
    pub fn create_invoice_from_template(
        env: Env,
        template_id: u32,
        total_override: Option<i128>,
        duration_override: Option<u64>,
    ) -> Result<u64, TemplateError> {
        let t = load(&env, template_id)?;
        t.owner.require_auth();
        let total = total_override.unwrap_or(t.total_amount);
        let dur = duration_override.unwrap_or(t.duration_secs);
        let deadline = env.ledger().timestamp().saturating_add(dur);
        create_invoice_unauthed(env, t.owner, t.token, total, deadline)
            .map_err(|_| TemplateError::CreationFailed)
    }
}
