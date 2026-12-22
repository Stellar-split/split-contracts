//! Unified payment fee management for the split contract.
//!
//! This module provides:
//! - Fee calculation reusing the primitives from `calc.rs` and `creator_fee_tiers.rs`
//! - Admin-only fee configuration storage
//! - Validated fee updates with version bumping
//! - An append-only, bounded fee history log recording old/new rates, actor,
//!   timestamp, and ledger
//!
//! All arithmetic is performed with checked operations to avoid overflow.

use soroban_sdk::{contracttype, Address, Env, Vec};

/// Maximum number of fee history entries retained. Older entries are dropped
/// once the log reaches this bound.
pub const MAX_FEE_HISTORY: u32 = 64;

/// Basis points denominator (100% == 10_000 bps).
pub const BPS_DENOMINATOR: i128 = 10_000;

/// Maximum allowed fee rate in basis points (100%).
pub const MAX_FEE_BPS: i128 = BPS_DENOMINATOR;

/// Storage keys used by the fee management module.
#[contracttype]
#[derive(Clone)]
pub enum FeeDataKey {
    /// Current fee configuration.
    Config,
    /// Append-only bounded history log.
    History,
}

/// Fee configuration stored on-chain.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeeConfig {
    /// Platform fee in basis points.
    pub platform_fee_bps: i128,
    /// Creator fee in basis points.
    pub creator_fee_bps: i128,
    /// Monotonic version, bumped on every successful update.
    pub version: u32,
    /// Address that last updated the configuration.
    pub updated_by: Address,
    /// Ledger timestamp of the last update.
    pub updated_at: u64,
    /// Ledger sequence of the last update.
    pub updated_ledger: u32,
}

/// A single entry in the fee history log.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeeHistoryEntry {
    /// Version produced by this update.
    pub version: u32,
    /// Previous platform fee in basis points.
    pub old_platform_fee_bps: i128,
    /// New platform fee in basis points.
    pub new_platform_fee_bps: i128,
    /// Previous creator fee in basis points.
    pub old_creator_fee_bps: i128,
    /// New creator fee in basis points.
    pub new_creator_fee_bps: i128,
    /// Actor that performed the update.
    pub actor: Address,
    /// Ledger timestamp of the update.
    pub timestamp: u64,
    /// Ledger sequence of the update.
    pub ledger: u32,
}

/// Errors returned by fee management operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeeError {
    /// Caller is not authorized to modify fee configuration.
    Unauthorized,
    /// A fee rate is negative or exceeds `MAX_FEE_BPS`.
    InvalidFeeRate,
    /// Combined platform + creator fee exceeds `MAX_FEE_BPS`.
    CombinedFeeTooHigh,
    /// Arithmetic overflow while computing fees.
    Overflow,
    /// No fee configuration has been initialized.
    NotInitialized,
}

/// Result type for fee operations.
pub type FeeResult<T> = Result<T, FeeError>;

/// Validate an individual fee rate.
fn validate_rate(rate_bps: i128) -> FeeResult<()> {
    if rate_bps < 0 || rate_bps > MAX_FEE_BPS {
        return Err(FeeError::InvalidFeeRate);
    }
    Ok(())
}

/// Validate a pair of fee rates, including their combined total.
fn validate_rates(platform_fee_bps: i128, creator_fee_bps: i128) -> FeeResult<()> {
    validate_rate(platform_fee_bps)?;
    validate_rate(creator_fee_bps)?;
    let combined = platform_fee_bps
        .checked_add(creator_fee_bps)
        .ok_or(FeeError::Overflow)?;
    if combined > MAX_FEE_BPS {
        return Err(FeeError::CombinedFeeTooHigh);
    }
    Ok(())
}

/// Compute the fee amount for a given `amount` and `rate_bps`.
///
/// Mirrors the basis-points primitive used by `calc.rs`:
/// `fee = amount * rate_bps / BPS_DENOMINATOR`, using checked arithmetic.
pub fn calc_fee_amount(amount: i128, rate_bps: i128) -> FeeResult<i128> {
    if amount < 0 {
        return Err(FeeError::InvalidFeeRate);
    }
    validate_rate(rate_bps)?;
    let product = amount.checked_mul(rate_bps).ok_or(FeeError::Overflow)?;
    Ok(product / BPS_DENOMINATOR)
}

/// Compute the creator fee amount for a given `amount` and creator tier rate.
///
/// Reuses the same basis-points primitive as `creator_fee_tiers.rs`.
pub fn calc_creator_fee_amount(amount: i128, creator_fee_bps: i128) -> FeeResult<i128> {
    calc_fee_amount(amount, creator_fee_bps)
}

/// Compute the total fee breakdown for an amount.
///
/// Returns `(platform_fee, creator_fee, net_amount)`.
pub fn calc_total_fees(
    amount: i128,
    platform_fee_bps: i128,
    creator_fee_bps: i128,
) -> FeeResult<(i128, i128, i128)> {
    validate_rates(platform_fee_bps, creator_fee_bps)?;
    let platform_fee = calc_fee_amount(amount, platform_fee_bps)?;
    let creator_fee = calc_creator_fee_amount(amount, creator_fee_bps)?;
    let total_fee = platform_fee
        .checked_add(creator_fee)
        .ok_or(FeeError::Overflow)?;
    let net_amount = amount.checked_sub(total_fee).ok_or(FeeError::Overflow)?;
    if net_amount < 0 {
        return Err(FeeError::CombinedFeeTooHigh);
    }
    Ok((platform_fee, creator_fee, net_amount))
}

/// Load the current fee configuration, if initialized.
pub fn get_fee_config(env: &Env) -> Option<FeeConfig> {
    env.storage().instance().get(&FeeDataKey::Config)
}

/// Load the current fee configuration or return `NotInitialized`.
pub fn require_fee_config(env: &Env) -> FeeResult<FeeConfig> {
    get_fee_config(env).ok_or(FeeError::NotInitialized)
}

/// Initialize the fee configuration. Admin-only.
///
/// Fails if the configuration already exists.
pub fn initialize_fee_config(
    env: &Env,
    admin: &Address,
    platform_fee_bps: i128,
    creator_fee_bps: i128,
) -> FeeResult<FeeConfig> {
    admin.require_auth();
    if get_fee_config(env).is_some() {
        return Err(FeeError::Unauthorized);
    }
    validate_rates(platform_fee_bps, creator_fee_bps)?;

    let config = FeeConfig {
        platform_fee_bps,
        creator_fee_bps,
        version: 1,
        updated_by: admin.clone(),
        updated_at: env.ledger().timestamp(),
        updated_ledger: env.ledger().sequence(),
    };
    env.storage().instance().set(&FeeDataKey::Config, &config);

    // Record the initial configuration in history.
    let entry = FeeHistoryEntry {
        version: config.version,
        old_platform_fee_bps: 0,
        new_platform_fee_bps: platform_fee_bps,
        old_creator_fee_bps: 0,
        new_creator_fee_bps: creator_fee_bps,
        actor: admin.clone(),
        timestamp: config.updated_at,
        ledger: config.updated_ledger,
    };
    append_history(env, entry);

    Ok(config)
}

/// Update the fee configuration. Admin-only.
///
/// Validates the new rates, bumps the version, and appends a history entry.
pub fn update_fee_config(
    env: &Env,
    admin: &Address,
    platform_fee_bps: i128,
    creator_fee_bps: i128,
) -> FeeResult<FeeConfig> {
    admin.require_auth();
    let current = require_fee_config(env)?;
    validate_rates(platform_fee_bps, creator_fee_bps)?;

    let next_version = current
        .version
        .checked_add(1)
        .ok_or(FeeError::Overflow)?;

    let updated = FeeConfig {
        platform_fee_bps,
        creator_fee_bps,
        version: next_version,
        updated_by: admin.clone(),
        updated_at: env.ledger().timestamp(),
        updated_ledger: env.ledger().sequence(),
    };
    env.storage().instance().set(&FeeDataKey::Config, &updated);

    let entry = FeeHistoryEntry {
        version: next_version,
        old_platform_fee_bps: current.platform_fee_bps,
        new_platform_fee_bps: platform_fee_bps,
        old_creator_fee_bps: current.creator_fee_bps,
        new_creator_fee_bps: creator_fee_bps,
        actor: admin.clone(),
        timestamp: updated.updated_at,
        ledger: updated.updated_ledger,
    };
    append_history(env, entry);

    Ok(updated)
}

/// Append an entry to the bounded history log.
fn append_history(env: &Env, entry: FeeHistoryEntry) {
    let mut history: Vec<FeeHistoryEntry> = env
        .storage()
        .instance()
        .get(&FeeDataKey::History)
        .unwrap_or_else(|| Vec::new(env));

    history.push_back(entry);

    // Enforce the bound by dropping the oldest entries.
    while history.len() > MAX_FEE_HISTORY {
        history.pop_front();
    }

    env.storage().instance().set(&FeeDataKey::History, &history);
}

/// Return the full fee history log (oldest first).
pub fn get_fee_history(env: &Env) -> Vec<FeeHistoryEntry> {
    env.storage()
        .instance()
        .get(&FeeDataKey::History)
        .unwrap_or_else(|| Vec::new(env))
}

/// Return the number of entries in the fee history log.
pub fn get_fee_history_len(env: &Env) -> u32 {
    get_fee_history(env).len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::testutils::Address as _;
    use soroban_sdk::Env;

    fn setup() -> (Env, Address) {
        let env = Env::default();
        env.mock_all_auths();
        let admin = Address::generate(&env);
        (env, admin)
    }

    #[test]
    fn test_calc_fee_amount_correct() {
        // 2.5% of 10_000 = 250
        assert_eq!(calc_fee_amount(10_000, 250), Ok(250));
        // 0% fee
        assert_eq!(calc_fee_amount(10_000, 0), Ok(0));
        // 100% fee
        assert_eq!(calc_fee_amount(10_000, MAX_FEE_BPS), Ok(10_000));
        // Invalid rates
        assert_eq!(calc_fee_amount(10_000, -1), Err(FeeError::InvalidFeeRate));
        assert_eq!(
            calc_fee_amount(10_000, MAX_FEE_BPS + 1),
            Err(FeeError::InvalidFeeRate)
        );
        // Negative amount
        assert_eq!(calc_fee_amount(-1, 100), Err(FeeError::InvalidFeeRate));
    }

    #[test]
    fn test_calc_total_fees_correct() {
        // platform 2%, creator 3% of 1_000_000
        let (platform, creator, net) = calc_total_fees(1_000_000, 200, 300).unwrap();
        assert_eq!(platform, 20_000);
        assert_eq!(creator, 30_000);
        assert_eq!(net, 950_000);

        // Combined fee above 100% rejected
        assert_eq!(
            calc_total_fees(1_000, 6_000, 5_000),
            Err(FeeError::CombinedFeeTooHigh)
        );
    }

    #[test]
    fn test_storage_security_admin_only() {
        let (env, admin) = setup();
        let attacker = Address::generate(&env);

        // Uninitialized config cannot be read as required config.
        assert_eq!(require_fee_config(&env), Err(FeeError::NotInitialized));

        // Initialize as admin.
        let cfg = initialize_fee_config(&env, &admin, 200, 300).unwrap();
        assert_eq!(cfg.version, 1);
        assert_eq!(cfg.updated_by, admin);

        // Re-initialization is rejected.
        assert_eq!(
            initialize_fee_config(&env, &admin, 100, 100),
            Err(FeeError::Unauthorized)
        );

        // Without mocked auth, an attacker cannot update.
        env.set_auths(&[]);
        let result = update_fee_config(&env, &attacker, 100, 100);
        assert!(result.is_err());

        // Config remains unchanged.
        let stored = get_fee_config(&env).unwrap();
        assert_eq!(stored.platform_fee_bps, 200);
        assert_eq!(stored.creator_fee_bps, 300);
    }

    #[test]
    fn test_update_fee_config_smooth() {
        let (env, admin) = setup();
        initialize_fee_config(&env, &admin, 200, 300).unwrap();

        let updated = update_fee_config(&env, &admin, 250, 350).unwrap();
        assert_eq!(updated.platform_fee_bps, 250);
        assert_eq!(updated.creator_fee_bps, 350);
        assert_eq!(updated.version, 2);
        assert_eq!(updated.updated_by, admin);

        // Invalid updates are rejected and do not bump version.
        assert_eq!(
            update_fee_config(&env, &admin, -10, 100),
            Err(FeeError::InvalidFeeRate)
        );
        assert_eq!(
            update_fee_config(&env, &admin, 6_000, 5_000),
            Err(FeeError::CombinedFeeTooHigh)
        );
        let stored = get_fee_config(&env).unwrap();
        assert_eq!(stored.version, 2);
        assert_eq!(stored.platform_fee_bps, 250);
    }

    #[test]
    fn test_history_tracking() {
        let (env, admin) = setup();
        initialize_fee_config(&env, &admin, 200, 300).unwrap();
        update_fee_config(&env, &admin, 250, 350).unwrap();
        update_fee_config(&env, &admin, 300, 400).unwrap();

        let history = get_fee_history(&env);
        assert_eq!(history.len(), 3);

        let first = history.get(0).unwrap();
        assert_eq!(first.version, 1);
        assert_eq!(first.old_platform_fee_bps, 0);
        assert_eq!(first.new_platform_fee_bps, 200);
        assert_eq!(first.actor, admin);

        let second = history.get(1).unwrap();
        assert_eq!(second.version, 2);
        assert_eq!(second.old_platform_fee_bps, 200);
        assert_eq!(second.new_platform_fee_bps, 250);
        assert_eq!(second.old_creator_fee_bps, 300);
        assert_eq!(second.new_creator_fee_bps, 350);

        let third = history.get(2).unwrap();
        assert_eq!(third.version, 3);
        assert_eq!(third.new_platform_fee_bps, 300);
        assert_eq!(third.new_creator_fee_bps, 400);
    }

    #[test]
    fn test_history_bounded() {
        let (env, admin) = setup();
        initialize_fee_config(&env, &admin, 100, 100).unwrap();

        // Push well past the bound.
        for i in 0..(MAX_FEE_HISTORY + 10) {
            let rate = (i % 100) as i128;
            update_fee_config(&env, &admin, rate, rate).unwrap();
        }

        let history = get_fee_history(&env);
        assert_eq!(history.len(), MAX_FEE_HISTORY);

        // The newest entry should reflect the last update.
        let last = history.get(MAX_FEE_HISTORY - 1).unwrap();
        let expected_rate = ((MAX_FEE_HISTORY + 9) % 100) as i128;
        assert_eq!(last.new_platform_fee_bps, expected_rate);
        assert_eq!(last.new_creator_fee_bps, expected_rate);
    }
}