//! Invoice archiving (issue #1317).
//!
//! The admin can archive an invoice that reached a terminal state
//! (Released, Refunded or Cancelled). A compact [`ArchivedInvoice`] record is
//! written to persistent storage under its own key and can be fetched with
//! `get_archived_invoice`. The original invoice entry is left untouched
//! because other entrypoints depend on it.
//!
//! "Compression" is a compact encoding only: the archive keeps the
//! essential fields and drops transient ones (refund reason, revision). No
//! byte-level compression is done on-chain.

use soroban_sdk::{contractimpl, contracttype, symbol_short, Address, Env};

use crate::invoice_validation::{admin_or_err, load_invoice, InvoiceExtError};
use crate::types::EscrowStatus;
use crate::{InvoiceEscrowContract, InvoiceEscrowContractArgs, InvoiceEscrowContractClient};

/// Compact archived form of an invoice.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ArchivedInvoice {
    pub creator: Address,
    pub token: Address,
    pub total_amount: i128,
    pub funded_amount: i128,
    /// 0 = Released, 1 = Refunded, 2 = Cancelled.
    pub final_status: u32,
    pub archived_at: u64,
}

fn archive_key(id: u64) -> (soroban_sdk::Symbol, u64) {
    (symbol_short!("archive"), id)
}

#[contractimpl]
impl InvoiceEscrowContract {
    /// Admin: archive a terminal-state invoice.
    pub fn archive_invoice(env: Env, invoice_id: u64) -> Result<(), InvoiceExtError> {
        admin_or_err(&env)?;
        let inv = load_invoice(&env, invoice_id)?;
        let final_status = match inv.status {
            EscrowStatus::Released => 0,
            EscrowStatus::Refunded => 1,
            EscrowStatus::Cancelled => 2,
            _ => return Err(InvoiceExtError::NotArchivable),
        };
        if env.storage().persistent().has(&archive_key(invoice_id)) {
            return Err(InvoiceExtError::AlreadyArchived);
        }
        let rec = ArchivedInvoice {
            creator: inv.creator,
            token: inv.token,
            total_amount: inv.total_amount,
            funded_amount: inv.funded_amount,
            final_status,
            archived_at: env.ledger().timestamp(),
        };
        env.storage().persistent().set(&archive_key(invoice_id), &rec);
        env.events().publish((symbol_short!("escrow"), symbol_short!("archived"), invoice_id), final_status);
        Ok(())
    }

    /// Fetch an archived invoice record.
    pub fn get_archived_invoice(env: Env, invoice_id: u64) -> Result<ArchivedInvoice, InvoiceExtError> {
        env.storage()
            .persistent()
            .get(&archive_key(invoice_id))
            .ok_or(InvoiceExtError::NotArchived)
    }

    /// Whether an invoice has been archived.
    pub fn is_invoice_archived(env: Env, invoice_id: u64) -> bool {
        env.storage().persistent().has(&archive_key(invoice_id))
    }
}
