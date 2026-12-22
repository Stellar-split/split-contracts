#![allow(clippy::too_many_arguments)]

use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, symbol_short, Address, Env, Map, String,
    Symbol, Vec,
};

/// Storage keys used by the governance module.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DataKey {
    Admin,
    ProposalCount,
    Proposal(u64),
    Votes(u64),
    Vote(u64, Address),
    Parameter(Symbol),
    Executed(u64),
}

/// Kind of proposal that can be created and enforced.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProposalKind {
    ParameterChange,
    MembershipAdd,
    MembershipRemove,
    FeeChange,
    Custom,
}

/// Lifecycle status of a proposal.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProposalStatus {
    Active,
    Passed,
    Rejected,
    Executed,
    Cancelled,
}

/// A governance proposal.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proposal {
    pub id: u64,
    pub proposer: Address,
    pub title: String,
    pub description: String,
    pub kind: ProposalKind,
    pub created_ledger: u32,
    pub voting_deadline: u32,
    pub quorum_bps: u32,
    pub status: ProposalStatus,
    /// Optional parameter key/value payload used for enforcement.
    pub param_key: Symbol,
    pub param_value: i128,
}

/// A single vote cast by an address.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoteRecord {
    pub proposal_id: u64,
    pub voter: Address,
    pub support: bool,
    pub weight: i128,
    pub ledger: u32,
}

/// Aggregated tally for a proposal.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tally {
    pub for_votes: i128,
    pub against_votes: i128,
    pub abstain_votes: i128,
    pub total_voters: u32,
}

/// Governance errors.
#[contracterror]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum GovernanceError {
    NotAuthorized = 1,
    ProposalNotFound = 2,
    InvalidProposal = 3,
    VotingClosed = 4,
    AlreadyVoted = 5,
    QuorumNotMet = 6,
    ProposalNotPassed = 7,
    AlreadyExecuted = 8,
    ProposalCancelled = 9,
    InvalidWeight = 10,
    InvalidDeadline = 11,
    InvalidQuorum = 12,
}

const BPS_DENOMINATOR: i128 = 10_000;

#[contract]
pub struct GovernanceContract;

#[contractimpl]
impl GovernanceContract {
    /// Initialize the governance contract with an admin address.
    pub fn initialize(env: Env, admin: Address) -> Result<(), GovernanceError> {
        if env.storage().instance().has(&DataKey::Admin) {
            return Err(GovernanceError::NotAuthorized);
        }
        env.storage().instance().set(&DataKey::Admin, &admin);
        env.storage().instance().set(&DataKey::ProposalCount, &0u64);
        Ok(())
    }

    /// Return the configured admin.
    pub fn admin(env: Env) -> Address {
        env.storage()
            .instance()
            .get(&DataKey::Admin)
            .expect("admin not set")
    }

    /// Create a new proposal. Only the proposer may authorize creation.
    pub fn create_proposal(
        env: Env,
        proposer: Address,
        title: String,
        description: String,
        kind: ProposalKind,
        voting_deadline: u32,
        quorum_bps: u32,
        param_key: Symbol,
        param_value: i128,
    ) -> Result<u64, GovernanceError> {
        proposer.require_auth();

        let current_ledger = env.ledger().sequence();
        if voting_deadline <= current_ledger {
            return Err(GovernanceError::InvalidDeadline);
        }
        if quorum_bps == 0 || quorum_bps > BPS_DENOMINATOR as u32 {
            return Err(GovernanceError::InvalidQuorum);
        }
        if title.len() == 0 {
            return Err(GovernanceError::InvalidProposal);
        }

        let count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::ProposalCount)
            .unwrap_or(0);
        let id = count + 1;

        let proposal = Proposal {
            id,
            proposer: proposer.clone(),
            title,
            description,
            kind,
            created_ledger: current_ledger,
            voting_deadline,
            quorum_bps,
            status: ProposalStatus::Active,
            param_key,
            param_value,
        };

        env.storage().persistent().set(&DataKey::Proposal(id), &proposal);
        env.storage().instance().set(&DataKey::ProposalCount, &id);

        let empty_votes: Vec<VoteRecord> = Vec::new(&env);
        env.storage().persistent().set(&DataKey::Votes(id), &empty_votes);

        env.events().publish(
            (symbol_short!("gov"), symbol_short!("created")),
            (id, proposer, current_ledger),
        );

        Ok(id)
    }

    /// Cast a vote on an active proposal. One vote per address.
    pub fn vote(
        env: Env,
        voter: Address,
        proposal_id: u64,
        support: bool,
        weight: i128,
    ) -> Result<(), GovernanceError> {
        voter.require_auth();

        let mut proposal: Proposal = env
            .storage()
            .persistent()
            .get(&DataKey::Proposal(proposal_id))
            .ok_or(GovernanceError::ProposalNotFound)?;

        if proposal.status == ProposalStatus::Cancelled {
            return Err(GovernanceError::ProposalCancelled);
        }
        if proposal.status != ProposalStatus::Active {
            return Err(GovernanceError::VotingClosed);
        }
        if env.ledger().sequence() > proposal.voting_deadline {
            return Err(GovernanceError::VotingClosed);
        }
        if weight <= 0 {
            return Err(GovernanceError::InvalidWeight);
        }

        let vote_key = DataKey::Vote(proposal_id, voter.clone());
        if env.storage().persistent().has(&vote_key) {
            return Err(GovernanceError::AlreadyVoted);
        }

        let record = VoteRecord {
            proposal_id,
            voter: voter.clone(),
            support,
            weight,
            ledger: env.ledger().sequence(),
        };

        env.storage().persistent().set(&vote_key, &record);

        let mut votes: Vec<VoteRecord> = env
            .storage()
            .persistent()
            .get(&DataKey::Votes(proposal_id))
            .unwrap_or_else(|| Vec::new(&env));
        votes.push_back(record);
        env.storage().persistent().set(&DataKey::Votes(proposal_id), &votes);

        // Keep proposal status fresh in case deadline has passed.
        proposal.status = ProposalStatus::Active;
        env.storage()
            .persistent()
            .set(&DataKey::Proposal(proposal_id), &proposal);

        env.events().publish(
            (symbol_short!("gov"), symbol_short!("voted")),
            (proposal_id, voter, support, weight),
        );

        Ok(())
    }

    /// Compute the tally for a proposal.
    pub fn tally(env: Env, proposal_id: u64) -> Result<Tally, GovernanceError> {
        let votes: Vec<VoteRecord> = env
            .storage()
            .persistent()
            .get(&DataKey::Votes(proposal_id))
            .ok_or(GovernanceError::ProposalNotFound)?;

        let mut for_votes: i128 = 0;
        let mut against_votes: i128 = 0;
        let mut abstain_votes: i128 = 0;
        let mut total_voters: u32 = 0;

        for i in 0..votes.len() {
            let v = votes.get(i).unwrap();
            if v.support {
                for_votes += v.weight;
            } else {
                against_votes += v.weight;
            }
            total_voters += 1;
        }

        Ok(Tally {
            for_votes,
            against_votes,
            abstain_votes,
            total_voters,
        })
    }

    /// Finalize a proposal after its voting deadline, updating its status.
    pub fn finalize(env: Env, proposal_id: u64) -> Result<ProposalStatus, GovernanceError> {
        let mut proposal: Proposal = env
            .storage()
            .persistent()
            .get(&DataKey::Proposal(proposal_id))
            .ok_or(GovernanceError::ProposalNotFound)?;

        if proposal.status != ProposalStatus::Active {
            return Ok(proposal.status);
        }
        if env.ledger().sequence() <= proposal.voting_deadline {
            return Err(GovernanceError::VotingClosed);
        }

        let tally = Self::tally(env.clone(), proposal_id)?;
        let total = tally.for_votes + tally.against_votes + tally.abstain_votes;

        let quorum_required = (total * proposal.quorum_bps as i128) / BPS_DENOMINATOR;

        let status = if total == 0 || tally.for_votes < quorum_required {
            ProposalStatus::Rejected
        } else if tally.for_votes > tally.against_votes {
            ProposalStatus::Passed
        } else {
            ProposalStatus::Rejected
        };

        proposal.status = status.clone();
        env.storage()
            .persistent()
            .set(&DataKey::Proposal(proposal_id), &proposal);

        env.events().publish(
            (symbol_short!("gov"), symbol_short!("final")),
            (proposal_id, status.clone()),
        );

        Ok(status)
    }

    /// Cancel a proposal. Only the proposer or admin may cancel.
    pub fn cancel_proposal(
        env: Env,
        caller: Address,
        proposal_id: u64,
    ) -> Result<(), GovernanceError> {
        caller.require_auth();

        let mut proposal: Proposal = env
            .storage()
            .persistent()
            .get(&DataKey::Proposal(proposal_id))
            .ok_or(GovernanceError::ProposalNotFound)?;

        let admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(GovernanceError::NotAuthorized)?;

        if caller != proposal.proposer && caller != admin {
            return Err(GovernanceError::NotAuthorized);
        }
        if proposal.status == ProposalStatus::Executed {
            return Err(GovernanceError::AlreadyExecuted);
        }

        proposal.status = ProposalStatus::Cancelled;
        env.storage()
            .persistent()
            .set(&DataKey::Proposal(proposal_id), &proposal);

        env.events().publish(
            (symbol_short!("gov"), symbol_short!("cancel")),
            (proposal_id, caller),
        );

        Ok(())
    }

    /// Execute/enforce a passed proposal. Admin-only and idempotent.
    pub fn execute_proposal(
        env: Env,
        caller: Address,
        proposal_id: u64,
    ) -> Result<(), GovernanceError> {
        caller.require_auth();

        let admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(GovernanceError::NotAuthorized)?;
        if caller != admin {
            return Err(GovernanceError::NotAuthorized);
        }

        if env
            .storage()
            .persistent()
            .has(&DataKey::Executed(proposal_id))
        {
            return Err(GovernanceError::AlreadyExecuted);
        }

        let mut proposal: Proposal = env
            .storage()
            .persistent()
            .get(&DataKey::Proposal(proposal_id))
            .ok_or(GovernanceError::ProposalNotFound)?;

        if proposal.status == ProposalStatus::Cancelled {
            return Err(GovernanceError::ProposalCancelled);
        }
        if proposal.status != ProposalStatus::Passed {
            return Err(GovernanceError::ProposalNotPassed);
        }

        // Enforce the proposal by applying its parameter change.
        env.storage()
            .persistent()
            .set(&DataKey::Parameter(proposal.param_key.clone()), &proposal.param_value);

        proposal.status = ProposalStatus::Executed;
        env.storage()
            .persistent()
            .set(&DataKey::Proposal(proposal_id), &proposal);
        env.storage()
            .persistent()
            .set(&DataKey::Executed(proposal_id), &true);

        env.events().publish(
            (symbol_short!("gov"), symbol_short!("exec")),
            (proposal_id, proposal.param_key, proposal.param_value),
        );

        Ok(())
    }

    /// Fetch a proposal by id.
    pub fn get_proposal(env: Env, proposal_id: u64) -> Result<Proposal, GovernanceError> {
        env.storage()
            .persistent()
            .get(&DataKey::Proposal(proposal_id))
            .ok_or(GovernanceError::ProposalNotFound)
    }

    /// Fetch a vote record for a voter on a proposal.
    pub fn get_vote(
        env: Env,
        proposal_id: u64,
        voter: Address,
    ) -> Result<VoteRecord, GovernanceError> {
        env.storage()
            .persistent()
            .get(&DataKey::Vote(proposal_id, voter))
            .ok_or(GovernanceError::ProposalNotFound)
    }

    /// Fetch a stored parameter value.
    pub fn get_parameter(env: Env, key: Symbol) -> Option<i128> {
        env.storage().persistent().get(&DataKey::Parameter(key))
    }

    /// Return the total number of proposals created.
    pub fn proposal_count(env: Env) -> u64 {
        env.storage()
            .instance()
            .get(&DataKey::ProposalCount)
            .unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::testutils::Address as _;
    use soroban_sdk::testutils::Ledger;
    use soroban_sdk::{Env, String, Symbol};

    fn setup() -> (Env, GovernanceContractClient<'static>, Address) {
        let env = Env::default();
        env.mock_all_auths();
        let contract_id = env.register_contract(None, GovernanceContract);
        let client = GovernanceContractClient::new(&env, &contract_id);
        let admin = Address::generate(&env);
        client.initialize(&admin);
        (env, client, admin)
    }

    fn make_proposal(
        env: &Env,
        client: &GovernanceContractClient,
        proposer: &Address,
        deadline: u32,
        quorum_bps: u32,
    ) -> u64 {
        client.create_proposal(
            proposer,
            &String::from_str(env, "Test Proposal"),
            &String::from_str(env, "A description"),
            &ProposalKind::ParameterChange,
            &deadline,
            &quorum_bps,
            &Symbol::new(env, "fee"),
            &100i128,
        )
    }

    #[test]
    fn test_create_proposal() {
        let (env, client, _admin) = setup();
        let proposer = Address::generate(&env);
        env.ledger().set_sequence_number(10);

        let id = make_proposal(&env, &client, &proposer, 100, 5000);
        assert_eq!(id, 1);

        let proposal = client.get_proposal(&id);
        assert_eq!(proposal.id, 1);
        assert_eq!(proposal.proposer, proposer);
        assert_eq!(proposal.status, ProposalStatus::Active);
        assert_eq!(client.proposal_count(), 1);
    }

    #[test]
    fn test_create_proposal_validation() {
        let (env, client, _admin) = setup();
        let proposer = Address::generate(&env);
        env.ledger().set_sequence_number(10);

        // Deadline in the past.
        let res = client.try_create_proposal(
            &proposer,
            &String::from_str(&env, "Bad"),
            &String::from_str(&env, "desc"),
            &ProposalKind::Custom,
            &5u32,
            &5000u32,
            &Symbol::new(&env, "k"),
            &1i128,
        );
        assert_eq!(res, Err(Ok(GovernanceError::InvalidDeadline)));

        // Invalid quorum.
        let res = client.try_create_proposal(
            &proposer,
            &String::from_str(&env, "Bad"),
            &String::from_str(&env, "desc"),
            &ProposalKind::Custom,
            &100u32,
            &0u32,
            &Symbol::new(&env, "k"),
            &1i128,
        );
        assert_eq!(res, Err(Ok(GovernanceError::InvalidQuorum)));
    }

    #[test]
    fn test_voting_and_one_vote_per_address() {
        let (env, client, _admin) = setup();
        let proposer = Address::generate(&env);
        let voter = Address::generate(&env);
        env.ledger().set_sequence_number(10);

        let id = make_proposal(&env, &client, &proposer, 100, 5000);

        client.vote(&voter, &id, &true, &10);
        let record = client.get_vote(&id, &voter);
        assert_eq!(record.support, true);
        assert_eq!(record.weight, 10);

        // Second vote from same address must fail.
        let res = client.try_vote(&voter, &id, &false, &5);
        assert_eq!(res, Err(Ok(GovernanceError::AlreadyVoted)));
    }

    #[test]
    fn test_tally_and_result_tracking() {
        let (env, client, _admin) = setup();
        let proposer = Address::generate(&env);
        let v1 = Address::generate(&env);
        let v2 = Address::generate(&env);
        env.ledger().set_sequence_number(10);

        let id = make_proposal(&env, &client, &proposer, 100, 5000);

        client.vote(&v1, &id, &true, &60);
        client.vote(&v2, &id, &false, &40);

        let tally = client.tally(&id);
        assert_eq!(tally.for_votes, 60);
        assert_eq!(tally.against_votes, 40);
        assert_eq!(tally.total_voters, 2);

        // Move past deadline and finalize.
        env.ledger().set_sequence_number(101);
        let status = client.finalize(&id);
        assert_eq!(status, ProposalStatus::Passed);

        let proposal = client.get_proposal(&id);
        assert_eq!(proposal.status, ProposalStatus::Passed);
    }

    #[test]
    fn test_quorum_not_met_rejected() {
        let (env, client, _admin) = setup();
        let proposer = Address::generate(&env);
        let v1 = Address::generate(&env);
        env.ledger().set_sequence_number(10);

        // High quorum requirement.
        let id = make_proposal(&env, &client, &proposer, 100, 9000);

        client.vote(&v1, &id, &true, &10);

        env.ledger().set_sequence_number(101);
        let status = client.finalize(&id);
        assert_eq!(status, ProposalStatus::Rejected);
    }

    #[test]
    fn test_execute_proposal_enforcement_and_idempotency() {
        let (env, client, admin) = setup();
        let proposer = Address::generate(&env);
        let v1 = Address::generate(&env);
        env.ledger().set_sequence_number(10);

        let id = make_proposal(&env, &client, &proposer, 100, 5000);
        client.vote(&v1, &id, &true, &100);

        env.ledger().set_sequence_number(101);
        let status = client.finalize(&id);
        assert_eq!(status, ProposalStatus::Passed);

        // Non-admin cannot execute.
        let res = client.try_execute_proposal(&v1, &id);
        assert_eq!(res, Err(Ok(GovernanceError::NotAuthorized)));

        // Admin executes.
        client.execute_proposal(&admin, &id);
        let proposal = client.get_proposal(&id);
        assert_eq!(proposal.status, ProposalStatus::Executed);
        assert_eq!(client.get_parameter(&Symbol::new(&env, "fee")), Some(100));

        // Idempotency: second execution fails.
        let res = client.try_execute_proposal(&admin, &id);
        assert_eq!(res, Err(Ok(GovernanceError::AlreadyExecuted)));
    }

    #[test]
    fn test_cancel_and_voting_closed() {
        let (env, client, admin) = setup();
        let proposer = Address::generate(&env);
        let voter = Address::generate(&env);
        env.ledger().set_sequence_number(10);

        let id = make_proposal(&env, &client, &proposer, 100, 5000);

        // Cancel by proposer.
        client.cancel_proposal(&proposer, &id);
        let proposal = client.get_proposal(&id);
        assert_eq!(proposal.status, ProposalStatus::Cancelled);

        // Voting on cancelled proposal fails.
        let res = client.try_vote(&voter, &id, &true, &1);
        assert_eq!(res, Err(Ok(GovernanceError::ProposalCancelled)));

        // Execute on cancelled proposal fails.
        let res = client.try_execute_proposal(&admin, &id);
        assert_eq!(res, Err(Ok(GovernanceError::ProposalCancelled)));
    }
}