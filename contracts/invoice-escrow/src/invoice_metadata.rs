//! Invoice metadata tracking (issue #1318).
//!
//! The invoice creator can attach a bounded key-value map to an invoice
//! (at most [`MAX_ENTRIES`] keys, values up to [`MAX_VALUE_LEN`] bytes).
//! Every change updates a [`MetadataStats`] record (update count and last
//! update time) and a contract-wide update counter used for analytics.
//! Queries are by key or by returning the full map; there is no secondary
//! index because on-chain scans are not bounded.

use soroban_sdk::{contractimpl, contracttype, symbol_short, Env, Map, String, Symbol};

use crate::invoice_validation::{load_invoice, InvoiceExtError};
use crate::{InvoiceEscrowContract, InvoiceEscrowContractArgs, InvoiceEscrowContractClient};

/// Maximum number of metadata keys per invoice.
pub const MAX_ENTRIES: u32 = 8;
/// Maximum value length in bytes.
pub const MAX_VALUE_LEN: u32 = 64;

/// Per-invoice metadata tracking record.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MetadataStats {
    pub entries: u32,
    pub updates: u32,
    pub last_updated: u64,
}

fn meta_key(id: u64) -> (Symbol, u64) {
    (symbol_short!("meta"), id)
}
fn stats_key(id: u64) -> (Symbol, u64) {
    (symbol_short!("metastat"), id)
}
fn total_key() -> Symbol {
    symbol_short!("metatot")
}

fn touch(env: &Env, id: u64, entries: u32) {
    let mut s = env
        .storage()
        .persistent()
        .get::<_, MetadataStats>(&stats_key(id))
        .unwrap_or(MetadataStats { entries: 0, updates: 0, last_updated: 0 });
    s.entries = entries;
    s.updates += 1;
    s.last_updated = env.ledger().timestamp();
    env.storage().persistent().set(&stats_key(id), &s);
    let t: u64 = env.storage().instance().get(&total_key()).unwrap_or(0);
    env.storage().instance().set(&total_key(), &(t + 1));
}

#[contractimpl]
impl InvoiceEscrowContract {
    /// Creator: set (or overwrite) a metadata entry.
    pub fn set_invoice_metadata(env: Env, invoice_id: u64, key: Symbol, value: String) -> Result<(), InvoiceExtError> {
        let inv = load_invoice(&env, invoice_id)?;
        inv.creator.require_auth();
        if value.len() == 0 || value.len() > MAX_VALUE_LEN {
            return Err(InvoiceExtError::InvalidMetadata);
        }
        let mut m: Map<Symbol, String> = env.storage().persistent().get(&meta_key(invoice_id)).unwrap_or(Map::new(&env));
        if !m.contains_key(key.clone()) && m.len() >= MAX_ENTRIES {
            return Err(InvoiceExtError::MetadataLimit);
        }
        m.set(key, value);
        env.storage().persistent().set(&meta_key(invoice_id), &m);
        touch(&env, invoice_id, m.len());
        Ok(())
    }

    /// Creator: remove a metadata entry.
    pub fn remove_invoice_metadata(env: Env, invoice_id: u64, key: Symbol) -> Result<(), InvoiceExtError> {
        let inv = load_invoice(&env, invoice_id)?;
        inv.creator.require_auth();
        let mut m: Map<Symbol, String> = env.storage().persistent().get(&meta_key(invoice_id)).unwrap_or(Map::new(&env));
        if m.remove(key).is_none() {
            return Err(InvoiceExtError::InvalidMetadata);
        }
        env.storage().persistent().set(&meta_key(invoice_id), &m);
        touch(&env, invoice_id, m.len());
        Ok(())
    }

    /// Query one metadata value.
    pub fn get_invoice_metadata(env: Env, invoice_id: u64, key: Symbol) -> Option<String> {
        let m: Map<Symbol, String> = env.storage().persistent().get(&meta_key(invoice_id))?;
        m.get(key)
    }

    /// Query the full metadata map.
    pub fn get_invoice_metadata_all(env: Env, invoice_id: u64) -> Map<Symbol, String> {
        env.storage().persistent().get(&meta_key(invoice_id)).unwrap_or(Map::new(&env))
    }

    /// Tracking record for an invoice's metadata.
    pub fn get_metadata_stats(env: Env, invoice_id: u64) -> Option<MetadataStats> {
        env.storage().persistent().get(&stats_key(invoice_id))
    }

    /// Analytics: total metadata changes across all invoices.
    pub fn total_metadata_updates(env: Env) -> u64 {
        env.storage().instance().get(&total_key()).unwrap_or(0)
    }
}
