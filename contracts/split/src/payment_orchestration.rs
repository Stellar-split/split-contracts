//! Bounded, direct payment orchestration primitives.
//!
//! The helpers in this module deliberately settle funds from the payer directly
//! to recipients. This means multi-token and waterfall operations can be
//! composed in one Soroban transaction without creating token balances that
//! the split contract must later reconcile.

use soroban_sdk::{symbol_short, token, Address, Env, Symbol, Vec};

use crate::{
    calc::distribute_with_remainder,
    constants::{MAX_PLATFORM_FEE_BPS, TOTAL_BPS},
    error::ContractError,
    storage::{self, StorageTier},
    types::{
        MultiTokenDistribution, MultiTokenPayment, PaymentCondition, WaterfallRecipient,
        WaterfallState,
    },
};

/// Work and storage bounds for a single contract invocation.
pub const MAX_MULTI_TOKEN_LEGS: u32 = 8;
pub const MAX_ORCHESTRATION_RECIPIENTS: u32 = 16;

fn waterfall_state_key(payer: &Address, waterfall_id: u64) -> (Symbol, Address, u64) {
    (symbol_short!("wf_state"), payer.clone(), waterfall_id)
}

/// Validate recipients and shares once, returning the ratios in basis points.
/// Recipient addresses are read a single time per index and duplicate detection
/// is performed against the already-validated prefix.
fn validate_recipients(
    env: &Env,
    recipients: &Vec<Address>,
    shares_bps: &Vec<u32>,
) -> Result<Vec<i128>, ContractError> {
    let len = recipients.len();
    if len == 0 || len > MAX_ORCHESTRATION_RECIPIENTS || len != shares_bps.len() {
        return Err(ContractError::InvalidRecipients);
    }

    let mut total = 0u32;
    let mut ratios = Vec::new(env);
    for i in 0..len {
        let recipient = recipients.get(i).ok_or(ContractError::InvalidRecipients)?;
        let share = shares_bps.get(i).ok_or(ContractError::InvalidRecipients)?;
        if share == 0 {
            return Err(ContractError::InvalidRatioSum);
        }
        for j in 0..i {
            let existing = recipients.get(j).ok_or(ContractError::InvalidRecipients)?;
            if existing == recipient {
                return Err(ContractError::InvalidRecipients);
            }
        }
        total = total
            .checked_add(share)
            .ok_or(ContractError::InvalidRatioSum)?;
        ratios.push_back(share as i128);
    }
    if total != TOTAL_BPS {
        return Err(ContractError::InvalidRatioSum);
    }
    Ok(ratios)
}

pub fn fee_for(amount: i128, fee_bps: u32) -> Result<i128, ContractError> {
    if amount <= 0 {
        return Err(ContractError::InvalidAmount);
    }
    if fee_bps > MAX_PLATFORM_FEE_BPS {
        return Err(ContractError::FeeSumExceedsCap);
    }
    amount
        .checked_mul(fee_bps as i128)
        .ok_or(ContractError::ArithmeticOverflow)
        .map(|value| value / TOTAL_BPS as i128)
}

/// Validate balances and calculate every multi-token distribution before any
/// transfer is attempted. This is also exposed as a safe preview operation.
pub fn plan_multi_token_distribution(
    env: &Env,
    payer: &Address,
    recipients: &Vec<Address>,
    shares_bps: &Vec<u32>,
    payments: &Vec<MultiTokenPayment>,
) -> Result<Vec<MultiTokenDistribution>, ContractError> {
    let payment_count = payments.len();
    if payment_count == 0 || payment_count > MAX_MULTI_TOKEN_LEGS {
        return Err(ContractError::BatchLimitExceeded);
    }
    let ratios = validate_recipients(env, recipients, shares_bps)?;
    let mut result = Vec::new(env);

    // Cache previously seen tokens so duplicate detection does not re-read
    // payments from storage on every iteration.
    let mut seen_tokens: Vec<Address> = Vec::new(env);

    for i in 0..payment_count {
        let payment = payments.get(i).ok_or(ContractError::InvalidAmount)?;
        if payment.amount <= 0 {
            return Err(ContractError::InvalidAmount);
        }
        for j in 0..seen_tokens.len() {
            if seen_tokens.get(j).ok_or(ContractError::DuplicatePayment)? == payment.token {
                return Err(ContractError::DuplicatePayment);
            }
        }
        seen_tokens.push_back(payment.token.clone());

        let balance = token::Client::new(env, &payment.token).balance(payer);
        if balance < payment.amount {
            return Err(ContractError::FundingInsufficient);
        }
        let fee = fee_for(payment.amount, payment.fee_bps)?;
        let net = payment
            .amount
            .checked_sub(fee)
            .ok_or(ContractError::ArithmeticOverflow)?;
        let payouts = distribute_with_remainder(env, net, &ratios, TOTAL_BPS as i128)?;

        // Verify the plan conserves funds before it is ever executed.
        let mut distributed: i128 = 0;
        for k in 0..payouts.len() {
            let payout = payouts.get(k).ok_or(ContractError::ArithmeticOverflow)?;
            if payout < 0 {
                return Err(ContractError::ArithmeticOverflow);
            }
            distributed = distributed
                .checked_add(payout)
                .ok_or(ContractError::ArithmeticOverflow)?;
        }
        if distributed != net {
            return Err(ContractError::ArithmeticOverflow);
        }

        result.push_back(MultiTokenDistribution {
            token: payment.token,
            gross: payment.amount,
            fee,
            net,
            payouts,
        });
    }
    Ok(result)
}

/// Execute a previously-valid distribution plan. Transfers are direct from the
/// payer, and Soroban transaction atomicity rolls all earlier legs back if a
/// later SEP-41 transfer fails.
pub fn execute_multi_token_distribution(
    env: &Env,
    payer: &Address,
    recipients: &Vec<Address>,
    fee_recipient: &Address,
    plan: &Vec<MultiTokenDistribution>,
) -> Result<(), ContractError> {
    let recipient_count = recipients.len();
    if recipient_count == 0 || recipient_count > MAX_ORCHESTRATION_RECIPIENTS {
        return Err(ContractError::InvalidRecipients);
    }
    if plan.is_empty() || plan.len() > MAX_MULTI_TOKEN_LEGS {
        return Err(ContractError::BatchLimitExceeded);
    }

    // Cache recipient addresses once instead of re-reading them for every leg.
    let mut cached_recipients: Vec<Address> = Vec::new(env);
    for i in 0..recipient_count {
        cached_recipients.push_back(
            recipients
                .get(i)
                .ok_or(ContractError::InvalidRecipients)?,
        );
    }

    for distribution in plan.iter() {
        if distribution.payouts.len() != recipient_count {
            return Err(ContractError::InvalidRecipients);
        }
        if distribution.gross <= 0 || distribution.fee < 0 || distribution.net < 0 {
            return Err(ContractError::InvalidAmount);
        }
        let expected_net = distribution
            .gross
            .checked_sub(distribution.fee)
            .ok_or(ContractError::ArithmeticOverflow)?;
        if expected_net != distribution.net {
            return Err(ContractError::ArithmeticOverflow);
        }

        let client = token::Client::new(env, &distribution.token);

        // Verify conservation of funds before any transfer is attempted.
        let mut distributed: i128 = 0;
        for i in 0..recipient_count {
            let payout = distribution
                .payouts
                .get(i)
                .ok_or(ContractError::ArithmeticOverflow)?;
            if payout < 0 {
                return Err(ContractError::ArithmeticOverflow);
            }
            distributed = distributed
                .checked_add(payout)
                .ok_or(ContractError::ArithmeticOverflow)?;
        }
        if distributed != distribution.net {
            return Err(ContractError::ArithmeticOverflow);
        }

        if distribution.fee > 0 {
            client.transfer(payer, fee_recipient, &distribution.fee);
        }
        for i in 0..recipient_count {
            let payout = distribution
                .payouts
                .get(i)
                .ok_or(ContractError::ArithmeticOverflow)?;
            if payout > 0 {
                let recipient = cached_recipients
                    .get(i)
                    .ok_or(ContractError::InvalidRecipients)?;
                client.transfer(payer, &recipient, &payout);
            }
        }
        env.events().publish(
            (symbol_short!("mt_dist"), distribution.token.clone()),
            (
                payer.clone(),
                distribution.gross,
                distribution.fee,
                distribution.net,
            ),
        );
    }
    Ok(())
}

fn validate_waterfall(recipients: &Vec<WaterfallRecipient>) -> Result<(), ContractError> {
    if recipients.is_empty() || recipients.len() > MAX_ORCHESTRATION_RECIPIENTS {
        return Err(ContractError::InvalidRecipients);
    }
    let mut fallback_count = 0u32;
    for i in 0..recipients.len() {
        let recipient = recipients.get(i).ok_or(ContractError::InvalidRecipients)?;
        if recipient.fallback {
            fallback_count += 1;
        } else if recipient.cap <= 0 {
            return Err(ContractError::InvalidAmount);
        }
        for j in 0..i {
            let previous = recipients.get(j).ok_or(ContractError::InvalidRecipients)?;
            if previous.recipient == recipient.recipient
                || (!previous.fallback
                    && !recipient.fallback
                    && previous.priority == recipient.priority)
            {
                return Err(ContractError::InvalidRecipients);
            }
        }
    }
    if fallback_count > 1 {
        return Err(ContractError::InvalidRecipients);
    }
    Ok(())
}

/// Calculate waterfall payouts in priority order. The optional fallback is
/// paid only after every capped recipient has been considered.
pub fn plan_waterfall(
    env: &Env,
    amount: i128,
    recipients: &Vec<WaterfallRecipient>,
) -> Result<(Vec<i128>, i128), ContractError> {
    if amount <= 0 {
        return Err(ContractError::InvalidAmount);
    }
    validate_waterfall(recipients)?;
    let mut payouts = Vec::new(env);
    for _ in 0..recipients.len() {
        payouts.push_back(0);
    }

    let mut remaining = amount;
    let mut last_priority: Option<u32> = None;
    for _ in 0..recipients.len() {
        let mut selected: Option<u32> = None;
        for i in 0..recipients.len() {
            let candidate = recipients.get(i).unwrap();
            if candidate.fallback || last_priority.map(|last| candidate.priority <= last).unwrap_or(false) {
                continue;
            }
            if selected
                .map(|current| candidate.priority < recipients.get(current).unwrap().priority)
                .unwrap_or(true)
            {
                selected = Some(i);
            }
        }
        let Some(index) = selected else { break };
        let recipient = recipients.get(index).unwrap();
        let paid = remaining.min(recipient.cap);
        payouts.set(index, paid);
        remaining -= paid;
        last_priority = Some(recipient.priority);
    }

    for i in 0..recipients.len() {
        if recipients.get(i).unwrap().fallback {
            payouts.set(i, remaining);
            remaining = 0;
            break;
        }
    }
    Ok((payouts, remaining))
}

pub fn save_waterfall_state(env: &Env, payer: &Address, state: &WaterfallState) {
    storage::save_in_tier(
        env,
        StorageTier::Persistent,
        waterfall_state_key(payer, state.waterfall_id),
        state,
    );
}

pub fn get_waterfall_state(
    env: &Env,
    payer: &Address,
    waterfall_id: u64,
) -> Option<WaterfallState> {
    env.storage().persistent().get(&waterfall_state_key(payer, waterfall_id))
}

/// A waterfall id is a payer-scoped idempotency key: its state must never be
/// overwritten by a later execution.
pub fn waterfall_state_exists(env: &Env, payer: &Address, waterfall_id: u64) -> bool {
    env.storage()
        .persistent()
        .has(&waterfall_state_key(payer, waterfall_id))
}

pub fn condition_matches(
    env: &Env,
    payer: &Address,
    token_address: &Address,
    condition: &PaymentCondition,
) -> Result<bool, ContractError> {
    match condition {
        PaymentCondition::Always => Ok(true),
        PaymentCondition::LedgerAtLeast(ledger) => Ok(env.ledger().sequence() >= *ledger),
        PaymentCondition::LedgerBefore(ledger) => Ok(env.ledger().sequence() < *ledger),
        PaymentCondition::PayerBalanceAtLeast(amount) => {
            if *amount <= 0 {
                return Err(ContractError::InvalidAmount);
            }
            Ok(token::Client::new(env, token_address).balance(payer) >= *amount)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::{testutils::{Address as _, Ledger as _}, Env};

    fn recipient(env: &Env, priority: u32, cap: i128, fallback: bool) -> WaterfallRecipient {
        WaterfallRecipient {
            recipient: Address::generate(env),
            priority,
            cap,
            fallback,
        }
    }

    #[test]
    fn waterfall_respects_priority_then_uses_fallback() {
        let env = Env::default();
        let mut recipients = Vec::new(&env);
        recipients.push_back(recipient(&env, 20, 30, false));
        recipients.push_back(recipient(&env, 10, 50, false));
        recipients.push_back(recipient(&env, 0, 0, true));

        let (payouts, remainder) = plan_waterfall(&env, 100, &recipients).unwrap();
        assert_eq!(payouts.get(0), Some(30));
        assert_eq!(payouts.get(1), Some(50));
        assert_eq!(payouts.get(2), Some(20));
        assert_eq!(remainder, 0);
    }

    #[test]
    fn waterfall_without_fallback_tracks_remainder() {
        let env = Env::default();
        let mut recipients = Vec::new(&env);
        recipients.push_back(recipient(&env, 1, 25, false));

        let (payouts, remainder) = plan_waterfall(&env, 100, &recipients).unwrap();
        assert_eq!(payouts.get(0), Some(25));
        assert_eq!(remainder, 75);
    }

    #[test]
    fn ledger_conditions_are_deterministic() {
        let env = Env::default();
        env.ledger().set_sequence(100);
        let payer = Address::generate(&env);
        let token_address = Address::generate(&env);

        assert!(condition_matches(
            &env,
            &payer,
            &token_address,
            &PaymentCondition::LedgerAtLeast(100),
        )
        .unwrap());
        assert!(!condition_matches(
            &env,
            &payer,
            &token_address,
            &PaymentCondition::LedgerBefore(100),
        )
        .unwrap());
    }

    #[test]
    fn fee_validation_rejects_out_of_range_rates() {
        assert_eq!(fee_for(10_000, 100).unwrap(), 100);
        assert_eq!(
            fee_for(10_000, MAX_PLATFORM_FEE_BPS + 1),
            Err(ContractError::FeeSumExceedsCap)
        );
    }

    #[test]
    fn recipient_validation_rejects_duplicate_and_non_total_shares() {
        let env = Env::default();
        let address = Address::generate(&env);
        let mut recipients = Vec::new(&env);
        recipients.push_back(address.clone());
        recipients.push_back(address);
        let mut shares = Vec::new(&env);
        shares.push_back(5_000);
        shares.push_back(5_000);
        assert_eq!(
            validate_recipients(&env, &recipients, &shares),
            Err(ContractError::InvalidRecipients)
        );

        let mut distinct = Vec::new(&env);
        distinct.push_back(Address::generate(&env));
        let mut bad_total = Vec::new(&env);
        bad_total.push_back(9_999);
        assert_eq!(
            validate_recipients(&env, &distinct, &bad_total),
            Err(ContractError::InvalidRatioSum)
        );
    }

    #[test]
    fn waterfall_rejects_ambiguous_priorities() {
        let env = Env::default();
        let mut recipients = Vec::new(&env);
        recipients.push_back(recipient(&env, 1, 25, false));
        recipients.push_back(recipient(&env, 1, 25, false));
        assert_eq!(
            plan_waterfall(&env, 50, &recipients),
            Err(ContractError::InvalidRecipients)
        );
    }

    #[test]
    fn balance_condition_rejects_non_positive_threshold() {
        let env = Env::default();
        assert_eq!(
            condition_matches(
                &env,
                &Address::generate(&env),
                &Address::generate(&env),
                &PaymentCondition::PayerBalanceAtLeast(0),
            ),
            Err(ContractError::InvalidAmount)
        );
    }

    #[test]
    fn plan_rejects_duplicate_tokens_and_non_positive_amounts() {
        let env = Env::default();
        let payer = Address::generate(&env);
        let token_address = Address::generate(&env);

        let mut recipients = Vec::new(&env);
        recipients.push_back(Address::generate(&env));
        let mut shares = Vec::new(&env);
        shares.push_back(TOTAL_BPS);

        let mut payments = Vec::new(&env);
        payments.push_back(MultiTokenPayment {
            token: token_address.clone(),
            amount: 1_000,
            fee_bps: 0,
        });
        payments.push_back(MultiTokenPayment {
            token: token_address,
            amount: 1_000,
            fee_bps: 0,
        });
        assert_eq!(
            plan_multi_token_distribution(&env, &payer, &recipients, &shares, &payments),
            Err(ContractError::DuplicatePayment)
        );

        let mut bad_payments = Vec::new(&env);
        bad_payments.push_back(MultiTokenPayment {
            token: Address::generate(&env),
            amount: 0,
            fee_bps: 0,
        });
        assert_eq!(
            plan_multi_token_distribution(&env, &payer, &recipients, &shares, &bad_payments),
            Err(ContractError::InvalidAmount)
        );
    }

    #[test]
    fn plan_rejects_empty_and_oversized_batches() {
        let env = Env::default();
        let payer = Address::generate(&env);
        let mut recipients = Vec::new(&env);
        recipients.push_back(Address::generate(&env));
        let mut shares = Vec::new(&env);
        shares.push_back(TOTAL_BPS);

        let empty = Vec::new(&env);
        assert_eq!(
            plan_multi_token_distribution(&env, &payer, &recipients, &shares, &empty),
            Err(ContractError::BatchLimitExceeded)
        );

        let mut too_many = Vec::new(&env);
        for _ in 0..=MAX_MULTI_TOKEN_LEGS {
            too_many.push_back(MultiTokenPayment {
                token: Address::generate(&env),
                amount: 100,
                fee_bps: 0,
            });
        }
        assert_eq!(
            plan_multi_token_distribution(&env, &payer, &recipients, &shares, &too_many),
            Err(ContractError::BatchLimitExceeded)
        );
    }

    #[test]
    fn execute_rejects_inconsistent_plan_before_transfer() {
        let env = Env::default();
        let payer = Address::generate(&env);
        let fee_recipient = Address::generate(&env);
        let mut recipients = Vec::new(&env);
        recipients.push_back(Address::generate(&env));

        let mut payouts = Vec::new(&env);
        payouts.push_back(900);
        let mut plan = Vec::new(&env);
        plan.push_back(MultiTokenDistribution {
            token: Address::generate(&env),
            gross: 1_000,
            fee: 100,
            net: 900,
            payouts,
        });
        assert_eq!(
            execute_multi_token_distribution(&env, &payer, &recipients, &fee_recipient, &plan),
            Ok(())
        );

        // Payouts that do not sum to net must be rejected.
        let mut bad_payouts = Vec::new(&env);
        bad_payouts.push_back(800);
        let mut bad_plan = Vec::new(&env);
        bad_plan.push_back(MultiTokenDistribution {
            token: Address::generate(&env),
            gross: 1_000,
            fee: 100,
            net: 900,
            payouts: bad_payouts,
        });
        assert_eq!(
            execute_multi_token_distribution(&env, &payer, &recipients, &fee_recipient, &bad_plan),
            Err(ContractError::ArithmeticOverflow)
        );

        // A payout vector whose length does not match recipients is rejected.
        let mut mismatched_payouts = Vec::new(&env);
        mismatched_payouts.push_back(450);
        mismatched_payouts.push_back(450);
        let mut mismatched_plan = Vec::new(&env);
        mismatched_plan.push_back(MultiTokenDistribution {
            token: Address::generate(&env),
            gross: 1_000,
            fee: 100,
            net: 900,
            payouts: mismatched_payouts,
        });
        assert_eq!(
            execute_multi_token_distribution(
                &env,
                &payer,
                &recipients,
                &fee_recipient,
                &mismatched_plan
            ),
            Err(ContractError::InvalidRecipients)
        );
    }

    #[test]
    fn execute_rejects_empty_plan_and_empty_recipients() {
        let env = Env::default();
        let payer = Address::generate(&env);
        let fee_recipient = Address::generate(&env);
        let mut recipients = Vec::new(&env);
        recipients.push_back(Address::generate(&env));
        let empty_plan = Vec::new(&env);
        assert_eq!(
            execute_multi_token_distribution(&env, &payer, &recipients, &fee_recipient, &empty_plan),
            Err(ContractError::BatchLimitExceeded)
        );

        let mut payouts = Vec::new(&env);
        payouts.push_back(100);
        let mut plan = Vec::new(&env);
        plan.push_back(MultiTokenDistribution {
            token: Address::generate(&env),
            gross: 100,
            fee: 0,
            net: 100,
            payouts,
        });
        let empty_recipients = Vec::new(&env);
        assert_eq!(
            execute_multi_token_distribution(
                &env,
                &payer,
                &empty_recipients,
                &fee_recipient,
                &plan
            ),
            Err(ContractError::InvalidRecipients)
        );
    }
}
