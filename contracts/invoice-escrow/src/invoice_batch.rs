//! Issue #1313: Batch invoice creation.
//!
//! Creates up to [`MAX_BATCH`] invoices in one call through the existing
//! `create_invoice` path. Error recovery is per-item: `create_invoice` validates
//! before writing, so a failing item leaves no state behind and the remaining
//! items still proceed. A [`BatchReport`] gives per-item results (progress
//! tracking) and the latest report per creator is stored for later lookup.

use crate::{create_invoice_unauthed, InvoiceEscrowContract, InvoiceEscrowContractArgs, InvoiceEscrowContractClient};
use soroban_sdk::{contracterror, contractimpl, contracttype, symbol_short, Address, Env, Symbol, Vec};

/// Maximum entries in one batch.
pub const MAX_BATCH: u32 = 20;

/// Errors for the batch module (codes 1421-1429).
#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum BatchError {
    /// Batch is empty.
    EmptyBatch = 1421,
    /// Batch exceeds the maximum size.
    BatchTooLarge = 1422,
}

/// One requested invoice.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BatchEntry {
    /// Token contract.
    pub token: Address,
    /// Total amount.
    pub total_amount: i128,
    /// Absolute deadline.
    pub deadline: u64,
}

/// Outcome of a batch. Vectors are index-aligned with the input entries.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BatchReport {
    /// Entries processed.
    pub total: u32,
    /// Entries created.
    pub succeeded: u32,
    /// Entries that failed.
    pub failed: u32,
    /// Created invoice id per entry (0 if the entry failed).
    pub ids: Vec<u64>,
    /// Error code per entry (0 if it succeeded).
    pub error_codes: Vec<u32>,
}

fn report_key(creator: &Address) -> (Symbol, Address) {
    (symbol_short!("bat_last"), creator.clone())
}

#[contractimpl]
impl InvoiceEscrowContract {
    /// Create many invoices for `creator`; failures are reported per item, not fatal.
    pub fn create_invoice_batch(
        env: Env,
        creator: Address,
        entries: Vec<BatchEntry>,
    ) -> Result<BatchReport, BatchError> {
        if entries.is_empty() {
            return Err(BatchError::EmptyBatch);
        }
        if entries.len() > MAX_BATCH {
            return Err(BatchError::BatchTooLarge);
        }
        creator.require_auth();
        let mut ids = Vec::new(&env);
        let mut codes = Vec::new(&env);
        let mut ok = 0u32;
        for e in entries.iter() {
            match create_invoice_unauthed(env.clone(), creator.clone(), e.token, e.total_amount, e.deadline) {
                Ok(id) => {
                    ok += 1;
                    ids.push_back(id);
                    codes.push_back(0u32);
                }
                Err(err) => {
                    ids.push_back(0u64);
                    codes.push_back(err as u32);
                }
            }
        }
        let total = entries.len();
        let report = BatchReport { total, succeeded: ok, failed: total - ok, ids, error_codes: codes };
        env.storage().persistent().set(&report_key(&creator), &report);
        env.events()
            .publish((symbol_short!("escrow"), symbol_short!("batch"), creator), (ok, total));
        Ok(report)
    }

    /// Latest batch report recorded for `creator`.
    pub fn get_last_batch_report(env: Env, creator: Address) -> Option<BatchReport> {
        env.storage().persistent().get(&report_key(&creator))
    }
}
