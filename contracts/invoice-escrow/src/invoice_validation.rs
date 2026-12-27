//! Invoice validation rule engine (issue #1316).
//!
//! The admin stores one [`ValidationRules`] set. Each rule is a typed check
//! over an invoice's fields; [`check_rules`] returns every violated rule as a
//! stable [`InvoiceExtError`] code. "Custom validators" are limited to the
//! parameters in `ValidationRules` (arbitrary on-chain code is not supported).
//!
//! Errors in the 1300 range are used so they never collide with `Error`
//! codes added by other changes. This enum is shared by the other
//! `invoice_*` extension modules.

use soroban_sdk::{contracterror, contractimpl, contracttype, symbol_short, Address, Env, Symbol, Vec};

use crate::types::EscrowInvoice;
use crate::{InvoiceEscrowContract, InvoiceEscrowContractArgs, InvoiceEscrowContractClient};

/// Errors for the invoice extension modules (codes 1301..).
#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum InvoiceExtError {
    NotInitialized = 1301,
    InvoiceNotFound = 1302,
    InvalidRules = 1303,
    AmountBelowMin = 1311,
    AmountAboveMax = 1312,
    DeadlineTooSoon = 1313,
    TokenNotAllowed = 1314,
    InvalidMetadata = 1321,
    MetadataLimit = 1322,
    NotArchivable = 1331,
    AlreadyArchived = 1332,
    NotArchived = 1333,
    AdjustmentTooLarge = 1341,
    NothingToCorrect = 1342,
}

/// Configurable validation rules. Zero / `None` disables a rule.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ValidationRules {
    pub min_amount: i128,
    /// 0 means no upper bound.
    pub max_amount: i128,
    /// Minimum seconds between `now` and the invoice deadline.
    pub min_deadline_secs: u64,
    pub allowed_token: Option<Address>,
}

fn rules_key() -> Symbol {
    symbol_short!("val_rule")
}

pub(crate) fn admin_or_err(env: &Env) -> Result<Address, InvoiceExtError> {
    let admin: Address = env
        .storage()
        .instance()
        .get(&symbol_short!("admin"))
        .ok_or(InvoiceExtError::NotInitialized)?;
    admin.require_auth();
    Ok(admin)
}

pub(crate) fn load_invoice(env: &Env, id: u64) -> Result<EscrowInvoice, InvoiceExtError> {
    crate::get_invoice(env, id).map_err(|_| InvoiceExtError::InvoiceNotFound)
}

/// Pure rule engine: returns the error code of every violated rule.
pub fn check_rules(rules: &ValidationRules, inv: &EscrowInvoice, now: u64) -> Vec<u32> {
    let env = inv.token.env();
    let mut out = Vec::new(env);
    if inv.total_amount < rules.min_amount {
        out.push_back(InvoiceExtError::AmountBelowMin as u32);
    }
    if rules.max_amount > 0 && inv.total_amount > rules.max_amount {
        out.push_back(InvoiceExtError::AmountAboveMax as u32);
    }
    if inv.deadline < now.saturating_add(rules.min_deadline_secs) {
        out.push_back(InvoiceExtError::DeadlineTooSoon as u32);
    }
    if let Some(t) = &rules.allowed_token {
        if *t != inv.token {
            out.push_back(InvoiceExtError::TokenNotAllowed as u32);
        }
    }
    out
}

#[contractimpl]
impl InvoiceEscrowContract {
    /// Admin: set the validation rule set.
    pub fn set_validation_rules(env: Env, rules: ValidationRules) -> Result<(), InvoiceExtError> {
        admin_or_err(&env)?;
        if rules.min_amount < 0 || rules.max_amount < 0 || (rules.max_amount > 0 && rules.max_amount < rules.min_amount) {
            return Err(InvoiceExtError::InvalidRules);
        }
        env.storage().instance().set(&rules_key(), &rules);
        Ok(())
    }

    /// Current rule set, if configured.
    pub fn get_validation_rules(env: Env) -> Option<ValidationRules> {
        env.storage().instance().get(&rules_key())
    }

    /// Codes of every rule the invoice violates (empty = valid).
    pub fn validation_report(env: Env, invoice_id: u64) -> Result<Vec<u32>, InvoiceExtError> {
        let inv = load_invoice(&env, invoice_id)?;
        match env.storage().instance().get::<_, ValidationRules>(&rules_key()) {
            Some(r) => Ok(check_rules(&r, &inv, env.ledger().timestamp())),
            None => Ok(Vec::new(&env)),
        }
    }

    /// Validate an invoice; returns the first violated rule as an error.
    pub fn validate_invoice(env: Env, invoice_id: u64) -> Result<(), InvoiceExtError> {
        let report = Self::validation_report(env, invoice_id)?;
        match report.get(0) {
            None => Ok(()),
            Some(1311) => Err(InvoiceExtError::AmountBelowMin),
            Some(1312) => Err(InvoiceExtError::AmountAboveMax),
            Some(1313) => Err(InvoiceExtError::DeadlineTooSoon),
            Some(_) => Err(InvoiceExtError::TokenNotAllowed),
        }
    }
}
