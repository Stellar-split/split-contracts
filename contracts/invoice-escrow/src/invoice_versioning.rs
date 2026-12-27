//! Issue #1315: Invoice versioning (bounded snapshot history, change log, rollback).
//!
//! Only the commercial terms (`total_amount`, `deadline`) of a still-`Pending`,
//! unfunded invoice can be amended or rolled back. Funded amounts and status are
//! never touched. Each change appends a [`VersionSnapshot`]; the list doubles as
//! the change log. History is capped at [`MAX_VERSIONS`] entries per invoice.

use crate::types::EscrowStatus;
use crate::{admin_key, get_invoice, save_invoice, validate_deadline, InvoiceEscrowContract, InvoiceEscrowContractArgs, InvoiceEscrowContractClient};
use soroban_sdk::{contracterror, contractimpl, contracttype, symbol_short, Address, Env, Symbol, Vec};

/// Maximum snapshots kept per invoice.
pub const MAX_VERSIONS: u32 = 20;

/// Errors for the versioning module (codes 1401-1409).
#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum VersioningError {
    /// Invoice does not exist.
    InvoiceNotFound = 1401,
    /// Caller is neither the invoice creator nor the admin.
    NotAuthorised = 1402,
    /// Invoice is not Pending or already has funds.
    NotEditable = 1403,
    /// New amount or deadline is invalid.
    InvalidTerms = 1404,
    /// Requested version does not exist.
    VersionNotFound = 1405,
    /// History is at its maximum size.
    HistoryFull = 1406,
}

/// One entry in an invoice's version history / change log.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VersionSnapshot {
    /// 1-based version number.
    pub version: u32,
    /// Total amount at this version.
    pub total_amount: i128,
    /// Deadline at this version.
    pub deadline: u64,
    /// Who made the change.
    pub actor: Address,
    /// Ledger timestamp of the change.
    pub at: u64,
    /// `baseline`, `amended` or `rolledbck`.
    pub kind: Symbol,
}

fn history_key(id: u64) -> (Symbol, u64) {
    (symbol_short!("ver_hist"), id)
}

fn load_history(env: &Env, id: u64) -> Vec<VersionSnapshot> {
    env.storage()
        .persistent()
        .get(&history_key(id))
        .unwrap_or(Vec::new(env))
}

fn push(env: &Env, h: &mut Vec<VersionSnapshot>, total: i128, deadline: u64, actor: &Address, kind: Symbol) -> u32 {
    let version = h.len() + 1;
    h.push_back(VersionSnapshot {
        version,
        total_amount: total,
        deadline,
        actor: actor.clone(),
        at: env.ledger().timestamp(),
        kind,
    });
    version
}

#[contractimpl]
impl InvoiceEscrowContract {
    /// Amend an unfunded Pending invoice's total and deadline (creator only),
    /// recording a baseline snapshot first if no history exists. Returns the new version.
    pub fn amend_invoice_terms(
        env: Env,
        invoice_id: u64,
        new_total: i128,
        new_deadline: u64,
    ) -> Result<u32, VersioningError> {
        let mut inv = get_invoice(&env, invoice_id).map_err(|_| VersioningError::InvoiceNotFound)?;
        inv.creator.require_auth();
        if inv.status != EscrowStatus::Pending || inv.funded_amount != 0 {
            return Err(VersioningError::NotEditable);
        }
        if new_total <= 0 || validate_deadline(&env, new_deadline).is_err() {
            return Err(VersioningError::InvalidTerms);
        }
        let mut h = load_history(&env, invoice_id);
        let needed = if h.is_empty() { 2 } else { 1 };
        if h.len() + needed > MAX_VERSIONS {
            return Err(VersioningError::HistoryFull);
        }
        let creator = inv.creator.clone();
        if h.is_empty() {
            push(&env, &mut h, inv.total_amount, inv.deadline, &creator, symbol_short!("baseline"));
        }
        inv.total_amount = new_total;
        inv.deadline = new_deadline;
        save_invoice(&env, invoice_id, &inv);
        let v = push(&env, &mut h, new_total, new_deadline, &creator, symbol_short!("amended"));
        env.storage().persistent().set(&history_key(invoice_id), &h);
        env.events()
            .publish((symbol_short!("escrow"), symbol_short!("amended"), invoice_id), v);
        Ok(v)
    }

    /// Restore the terms of a recorded version (creator or admin, Pending and
    /// unfunded only). The rollback is itself logged as a new version.
    pub fn rollback_invoice_version(
        env: Env,
        invoice_id: u64,
        caller: Address,
        version: u32,
    ) -> Result<u32, VersioningError> {
        caller.require_auth();
        let mut inv = get_invoice(&env, invoice_id).map_err(|_| VersioningError::InvoiceNotFound)?;
        let admin: Option<Address> = env.storage().instance().get(&admin_key());
        if caller != inv.creator && admin != Some(caller.clone()) {
            return Err(VersioningError::NotAuthorised);
        }
        if inv.status != EscrowStatus::Pending || inv.funded_amount != 0 {
            return Err(VersioningError::NotEditable);
        }
        let mut h = load_history(&env, invoice_id);
        if version == 0 || version > h.len() {
            return Err(VersioningError::VersionNotFound);
        }
        if h.len() + 1 > MAX_VERSIONS {
            return Err(VersioningError::HistoryFull);
        }
        let snap = h.get(version - 1).ok_or(VersioningError::VersionNotFound)?;
        if validate_deadline(&env, snap.deadline).is_err() {
            return Err(VersioningError::InvalidTerms);
        }
        inv.total_amount = snap.total_amount;
        inv.deadline = snap.deadline;
        save_invoice(&env, invoice_id, &inv);
        let v = push(&env, &mut h, snap.total_amount, snap.deadline, &caller, symbol_short!("rolledbck"));
        env.storage().persistent().set(&history_key(invoice_id), &h);
        env.events()
            .publish((symbol_short!("escrow"), symbol_short!("rolledbck"), invoice_id), v);
        Ok(v)
    }

    /// Full version history / change log of an invoice (empty if never amended).
    pub fn get_invoice_versions(env: Env, invoice_id: u64) -> Vec<VersionSnapshot> {
        load_history(&env, invoice_id)
    }

    /// Number of recorded versions.
    pub fn get_invoice_version_count(env: Env, invoice_id: u64) -> u32 {
        load_history(&env, invoice_id).len()
    }
}
