//! Revenue-share distributions and royalty accounting (#1355, #1356).

use crate::SplitContract;
#[allow(unused_imports)]
use crate::{SplitContractArgs, SplitContractClient};
use soroban_sdk::{contractimpl, contracttype, symbol_short, token, Address, Env, Vec};

const MAX_REVENUE_RECIPIENTS: u32 = 32;

#[contracttype]
#[derive(Clone, Debug, PartialEq)]
pub struct RevenueSharePlan {
    pub id: u64,
    pub owner: Address,
    pub recipients: Vec<Address>,
    pub shares_bps: Vec<u32>,
    pub total_distributed: i128,
    pub distribution_count: u32,
}

#[contracttype]
#[derive(Clone, Debug, PartialEq)]
pub struct RevenueDistribution {
    pub sequence: u32,
    pub payer: Address,
    pub token: Address,
    pub gross_amount: i128,
    pub payouts: Vec<i128>,
    pub timestamp: u64,
}

#[contracttype]
#[derive(Clone, Debug, PartialEq)]
pub struct RoyaltySchedule {
    pub id: u64,
    pub owner: Address,
    pub rate_bps: u32,
    pub total_sales: i128,
    pub total_royalties: i128,
    pub payment_count: u32,
}

#[contracttype]
#[derive(Clone, Debug, PartialEq)]
pub struct RoyaltyPayment {
    pub sequence: u32,
    pub payer: Address,
    pub token: Address,
    pub sale_amount: i128,
    pub royalty_amount: i128,
    pub timestamp: u64,
}

#[contracttype]
#[derive(Clone, Debug, PartialEq)]
enum ShareKey {
    NextPlan,
    Plan(u64),
    Distribution(u64, u32),
    NextRoyalty,
    Royalty(u64),
    RoyaltyPayment(u64, u32),
}

fn read_plan(env: &Env, id: u64) -> RevenueSharePlan {
    env.storage()
        .persistent()
        .get(&ShareKey::Plan(id))
        .expect("revenue share plan not found")
}

fn read_royalty(env: &Env, id: u64) -> RoyaltySchedule {
    env.storage()
        .persistent()
        .get(&ShareKey::Royalty(id))
        .expect("royalty schedule not found")
}

#[contractimpl]
impl SplitContract {
    /// Create an immutable revenue allocation. Shares must be positive,
    /// distinct-recipient and sum to exactly 10,000 basis points.
    pub fn create_revenue_share(
        env: Env,
        owner: Address,
        recipients: Vec<Address>,
        shares_bps: Vec<u32>,
    ) -> u64 {
        crate::require_not_paused(&env);
        owner.require_auth();
        assert!(
            !recipients.is_empty() && recipients.len() <= MAX_REVENUE_RECIPIENTS,
            "invalid recipient count"
        );
        assert_eq!(
            recipients.len(),
            shares_bps.len(),
            "recipient/share length mismatch"
        );
        let mut total = 0u32;
        for (i, recipient) in recipients.iter().enumerate() {
            let share = shares_bps.get(i as u32).unwrap();
            assert!(share > 0, "share must be positive");
            total = total.checked_add(share).expect("share total overflow");
            for previous in 0..i as u32 {
                assert!(
                    recipients.get(previous).unwrap() != recipient,
                    "duplicate recipient"
                );
            }
        }
        assert_eq!(total, 10_000, "shares must sum to 10000 bps");

        let id = env
            .storage()
            .persistent()
            .get(&ShareKey::NextPlan)
            .unwrap_or(1u64);
        env.storage().persistent().set(
            &ShareKey::NextPlan,
            &id.checked_add(1).expect("plan id overflow"),
        );
        env.storage().persistent().set(
            &ShareKey::Plan(id),
            &RevenueSharePlan {
                id,
                owner: owner.clone(),
                recipients,
                shares_bps,
                total_distributed: 0,
                distribution_count: 0,
            },
        );
        env.events()
            .publish((symbol_short!("rev_plan"), id), (owner,));
        id
    }

    /// Transfer and split a revenue payment, recording the exact payout vector.
    /// Any rounding remainder is assigned to the final recipient.
    pub fn distribute_revenue(
        env: Env,
        payer: Address,
        plan_id: u64,
        token_address: Address,
        amount: i128,
    ) -> RevenueDistribution {
        crate::require_not_paused(&env);
        payer.require_auth();
        assert!(amount > 0, "amount must be positive");
        let mut plan = read_plan(&env, plan_id);
        token::Client::new(&env, &token_address).transfer(
            &payer,
            &env.current_contract_address(),
            &amount,
        );
        let mut payouts = Vec::new(&env);
        let last = plan.recipients.len() - 1;
        let mut allocated = 0i128;
        for (index, recipient) in plan.recipients.iter().enumerate() {
            let index = index as u32;
            let payout = if index == last {
                amount - allocated
            } else {
                amount
                    .checked_mul(plan.shares_bps.get(index).unwrap() as i128)
                    .expect("payout overflow")
                    / 10_000
            };
            allocated = allocated.checked_add(payout).expect("allocation overflow");
            payouts.push_back(payout);
            if payout > 0 {
                token::Client::new(&env, &token_address).transfer(
                    &env.current_contract_address(),
                    &recipient,
                    &payout,
                );
            }
        }
        let sequence = plan.distribution_count;
        let distribution = RevenueDistribution {
            sequence,
            payer: payer.clone(),
            token: token_address.clone(),
            gross_amount: amount,
            payouts: payouts.clone(),
            timestamp: env.ledger().timestamp(),
        };
        plan.total_distributed = plan
            .total_distributed
            .checked_add(amount)
            .expect("revenue total overflow");
        plan.distribution_count = plan
            .distribution_count
            .checked_add(1)
            .expect("distribution count overflow");
        env.storage()
            .persistent()
            .set(&ShareKey::Plan(plan_id), &plan);
        env.storage()
            .persistent()
            .set(&ShareKey::Distribution(plan_id, sequence), &distribution);
        env.events().publish(
            (symbol_short!("rev_dist"), plan_id, sequence),
            (payer, token_address, amount, payouts),
        );
        distribution
    }

    pub fn get_revenue_share_plan(env: Env, plan_id: u64) -> RevenueSharePlan {
        read_plan(&env, plan_id)
    }

    pub fn get_revenue_distribution(
        env: Env,
        plan_id: u64,
        sequence: u32,
    ) -> Option<RevenueDistribution> {
        env.storage()
            .persistent()
            .get(&ShareKey::Distribution(plan_id, sequence))
    }

    /// Create a royalty schedule paid to `owner` as a share of each sale.
    pub fn create_royalty_schedule(env: Env, owner: Address, rate_bps: u32) -> u64 {
        crate::require_not_paused(&env);
        owner.require_auth();
        assert!(
            rate_bps > 0 && rate_bps <= 10_000,
            "royalty rate must be 1..=10000 bps"
        );
        let id = env
            .storage()
            .persistent()
            .get(&ShareKey::NextRoyalty)
            .unwrap_or(1u64);
        env.storage().persistent().set(
            &ShareKey::NextRoyalty,
            &id.checked_add(1).expect("royalty id overflow"),
        );
        env.storage().persistent().set(
            &ShareKey::Royalty(id),
            &RoyaltySchedule {
                id,
                owner: owner.clone(),
                rate_bps,
                total_sales: 0,
                total_royalties: 0,
                payment_count: 0,
            },
        );
        env.events()
            .publish((symbol_short!("roy_set"), id), (owner, rate_bps));
        id
    }

    /// Record a sale and transfer its calculated royalty to the schedule owner.
    pub fn pay_royalty(
        env: Env,
        payer: Address,
        schedule_id: u64,
        token_address: Address,
        sale_amount: i128,
    ) -> RoyaltyPayment {
        crate::require_not_paused(&env);
        payer.require_auth();
        assert!(sale_amount > 0, "sale amount must be positive");
        let mut schedule = read_royalty(&env, schedule_id);
        let amount = sale_amount
            .checked_mul(schedule.rate_bps as i128)
            .expect("royalty overflow")
            / 10_000;
        assert!(amount > 0, "sale amount is below royalty precision");
        let client = token::Client::new(&env, &token_address);
        client.transfer(&payer, &env.current_contract_address(), &amount);
        client.transfer(&env.current_contract_address(), &schedule.owner, &amount);
        let sequence = schedule.payment_count;
        let payment = RoyaltyPayment {
            sequence,
            payer: payer.clone(),
            token: token_address.clone(),
            sale_amount,
            royalty_amount: amount,
            timestamp: env.ledger().timestamp(),
        };
        schedule.total_sales = schedule
            .total_sales
            .checked_add(sale_amount)
            .expect("sales total overflow");
        schedule.total_royalties = schedule
            .total_royalties
            .checked_add(amount)
            .expect("royalty total overflow");
        schedule.payment_count = schedule
            .payment_count
            .checked_add(1)
            .expect("royalty count overflow");
        env.storage()
            .persistent()
            .set(&ShareKey::Royalty(schedule_id), &schedule);
        env.storage()
            .persistent()
            .set(&ShareKey::RoyaltyPayment(schedule_id, sequence), &payment);
        env.events().publish(
            (symbol_short!("roy_pay"), schedule_id, sequence),
            (payer, token_address, sale_amount, amount),
        );
        payment
    }

    pub fn get_royalty_schedule(env: Env, schedule_id: u64) -> RoyaltySchedule {
        read_royalty(&env, schedule_id)
    }

    pub fn get_royalty_payment(
        env: Env,
        schedule_id: u64,
        sequence: u32,
    ) -> Option<RoyaltyPayment> {
        env.storage()
            .persistent()
            .get(&ShareKey::RoyaltyPayment(schedule_id, sequence))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::testutils::Address as _;
    use soroban_sdk::token::{Client as TokenClient, StellarAssetClient};
    use soroban_sdk::vec;

    fn setup() -> (Env, SplitContractClient<'static>, Address) {
        let env = Env::default();
        env.mock_all_auths();
        let contract_id = env.register(SplitContract, ());
        let token = env
            .register_stellar_asset_contract_v2(Address::generate(&env))
            .address();
        (
            env.clone(),
            SplitContractClient::new(&env, &contract_id),
            token,
        )
    }

    #[test]
    fn revenue_distribution_tracks_payouts_and_dust() {
        let (env, client, token) = setup();
        let owner = Address::generate(&env);
        let payer = Address::generate(&env);
        let first = Address::generate(&env);
        let second = Address::generate(&env);
        StellarAssetClient::new(&env, &token).mint(&payer, &1_001);
        let plan = client.create_revenue_share(
            &owner,
            &vec![&env, first.clone(), second.clone()],
            &vec![&env, 7_000u32, 3_000u32],
        );
        let receipt = client.distribute_revenue(&payer, &plan, &token, &1_001);
        assert_eq!(receipt.payouts.get(0), Some(700));
        assert_eq!(receipt.payouts.get(1), Some(301));
        assert_eq!(TokenClient::new(&env, &token).balance(&first), 700);
        assert_eq!(TokenClient::new(&env, &token).balance(&second), 301);
        assert_eq!(
            client.get_revenue_share_plan(&plan).total_distributed,
            1_001
        );
        assert_eq!(
            client
                .get_revenue_distribution(&plan, &0)
                .unwrap()
                .gross_amount,
            1_001
        );
    }

    #[test]
    fn revenue_share_rejects_invalid_allocation() {
        let (env, client, _) = setup();
        let owner = Address::generate(&env);
        let one = Address::generate(&env);
        let two = Address::generate(&env);
        let result = client.try_create_revenue_share(
            &owner,
            &vec![&env, one, two],
            &vec![&env, 6_000u32, 3_000u32],
        );
        assert!(result.is_err());
    }

    #[test]
    fn royalty_payment_calculates_and_tracks_history() {
        let (env, client, token) = setup();
        let owner = Address::generate(&env);
        let payer = Address::generate(&env);
        StellarAssetClient::new(&env, &token).mint(&payer, &10_000);
        let schedule = client.create_royalty_schedule(&owner, &750u32);
        let payment = client.pay_royalty(&payer, &schedule, &token, &10_000);
        assert_eq!(payment.royalty_amount, 750);
        assert_eq!(TokenClient::new(&env, &token).balance(&owner), 750);
        let stored = client.get_royalty_schedule(&schedule);
        assert_eq!(stored.total_sales, 10_000);
        assert_eq!(stored.total_royalties, 750);
        assert_eq!(stored.payment_count, 1);
        assert_eq!(
            client
                .get_royalty_payment(&schedule, &0)
                .unwrap()
                .royalty_amount,
            750
        );
    }

    #[test]
    fn royalty_schedule_rejects_invalid_rate() {
        let (env, client, _) = setup();
        let owner = Address::generate(&env);
        let result = client.try_create_royalty_schedule(&owner, &10_001u32);
        assert!(result.is_err());
    }
}
