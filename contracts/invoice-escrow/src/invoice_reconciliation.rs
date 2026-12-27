//! Invoice reconciliation (issue #1319).
//!
//! Compares an invoice's `funded_amount` against the sum of the per-payer
//! deposit records for a caller-supplied list of payers (the contract keeps no
//! payer index, so the list must be provided; at most [`MAX_PAYERS`], no
//! duplicates). Returns a [`ReconciliationReport`] and emits a
//! `(escrow, mismatch, id)` event when they differ.
//!
//! Auto-correction is admin-only, limited to invoices still open for funding
//! (Pending/Active), bounded by a caller-given `max_adjustment`, and never
//! sets `funded_amount` above `total_amount`. It does not move tokens.

use soroban_sdk::{contractimpl, contracttype, symbol_short, Address, Env, Vec};

use crate::invoice_validation::{admin_or_err, load_invoice, InvoiceExtError};
use crate::types::EscrowStatus;
use crate::{InvoiceEscrowContract, InvoiceEscrowContractArgs, InvoiceEscrowContractClient};

/// Maximum payers examined per call.
pub const MAX_PAYERS: u32 = 20;

/// Result of a reconciliation check.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReconciliationReport {
    pub invoice_id: u64,
    pub funded_amount: i128,
    pub recorded_deposits: i128,
    /// `recorded_deposits - funded_amount`.
    pub difference: i128,
    pub matched: bool,
}

fn sum_deposits(env: &Env, id: u64, payers: &Vec<Address>) -> Result<i128, InvoiceExtError> {
    if payers.len() > MAX_PAYERS {
        return Err(InvoiceExtError::InvalidMetadata);
    }
    let mut total: i128 = 0;
    for i in 0..payers.len() {
        let p = payers.get(i).unwrap();
        for j in 0..i {
            if payers.get(j).unwrap() == p {
                return Err(InvoiceExtError::InvalidMetadata);
            }
        }
        let d: i128 = env.storage().persistent().get(&crate::deposit_key(id, &p)).unwrap_or(0);
        total += d;
    }
    Ok(total)
}

#[contractimpl]
impl InvoiceEscrowContract {
    /// Detect and report a mismatch between funded amount and deposit records.
    pub fn reconcile_invoice(env: Env, invoice_id: u64, payers: Vec<Address>) -> Result<ReconciliationReport, InvoiceExtError> {
        let inv = load_invoice(&env, invoice_id)?;
        let recorded = sum_deposits(&env, invoice_id, &payers)?;
        let report = ReconciliationReport {
            invoice_id,
            funded_amount: inv.funded_amount,
            recorded_deposits: recorded,
            difference: recorded - inv.funded_amount,
            matched: recorded == inv.funded_amount,
        };
        if !report.matched {
            env.events().publish((symbol_short!("escrow"), symbol_short!("mismatch"), invoice_id), report.difference);
        }
        Ok(report)
    }

    /// Admin: set `funded_amount` to the recorded deposit sum when the
    /// difference is within `max_adjustment`.
    pub fn auto_correct_invoice(env: Env, invoice_id: u64, payers: Vec<Address>, max_adjustment: i128) -> Result<i128, InvoiceExtError> {
        admin_or_err(&env)?;
        let mut inv = load_invoice(&env, invoice_id)?;
        let recorded = sum_deposits(&env, invoice_id, &payers)?;
        let diff = recorded - inv.funded_amount;
        if diff == 0 {
            return Err(InvoiceExtError::NothingToCorrect);
        }
        let open = inv.status == EscrowStatus::Pending || inv.status == EscrowStatus::Active;
        if !open || max_adjustment <= 0 || diff.abs() > max_adjustment || recorded > inv.total_amount {
            return Err(InvoiceExtError::AdjustmentTooLarge);
        }
        inv.funded_amount = recorded;
        crate::save_invoice(&env, invoice_id, &inv);
        env.events().publish((symbol_short!("escrow"), symbol_short!("corrected"), invoice_id), diff);
        Ok(diff)
    }
}
