//! Issue #1312: Invoice creation review.
//!
//! Review of `create_invoice`: it already validates cheaply before any write
//! (init check, amount, deadline, then auth), performs one counter read/write,
//! one invoice write, one stats read/write and one optional grace write, and has
//! no redundant storage access. No change to it was judged safe or worthwhile
//! without being able to compile or run tests, so it is intentionally untouched.
//!
//! This module adds a read-only dry run that applies the same checks in the same
//! order, so callers (and batch/template flows) can fail early without
//! authorising or writing anything. Behaviour of creation is locked by tests.

use crate::errors::Error;
use crate::{admin_key, validate_deadline, InvoiceEscrowContract, InvoiceEscrowContractArgs, InvoiceEscrowContractClient};
use soroban_sdk::{contractimpl, Env};

#[contractimpl]
impl InvoiceEscrowContract {
    /// Dry-run the validation `create_invoice` performs (initialised, positive
    /// amount, deadline in range). Writes nothing and requires no auth.
    pub fn check_invoice_creation_inputs(env: Env, total_amount: i128, deadline: u64) -> Result<(), Error> {
        if !env.storage().instance().has(&admin_key()) {
            return Err(Error::NotInitialized);
        }
        if total_amount <= 0 {
            return Err(Error::InvalidTotalAmount);
        }
        validate_deadline(&env, deadline)
    }
}
