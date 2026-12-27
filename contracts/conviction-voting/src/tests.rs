extern crate std;

use super::*;
use soroban_sdk::{
    contract, contractimpl, contracttype, testutils::Address as _, testutils::Ledger, Address, Env,
    IntoVal, Val,
};
use soroban_sdk::xdr::ToXdr;

#[contracttype]
enum VotesKey {
    Votes(Address),
    Supply,
}

#[contract]
struct MockVotes;

#[contractimpl]
impl MockVotes {
    pub fn set_votes(env: Env, account: Address, votes: i128) {
        env.storage()
            .instance()
            .set(&VotesKey::Votes(account), &votes);
    }

    pub fn set_supply(env: Env, supply: i128) {
        env.storage().instance().set(&VotesKey::Supply, &supply);
    }

    pub fn get_votes(env: Env, account: Address) -> i128 {
        env.storage()
            .instance()
            .get(&VotesKey::Votes(account))
            .unwrap_or(0)
    }

    pub fn get_past_total_supply(env: Env, _ledger: u32) -> i128 {
        env.storage().instance().get(&VotesKey::Supply).unwrap_or(0)
    }
}

#[contract]
struct Target;

#[contractimpl]
impl Target {
    pub fn transfer(env: Env, _token: Address, _recipient: Address, _amount: i128) {
        let calls: u32 = env.storage().instance().get(&0u32).unwrap_or(0);
        env.storage().instance().set(&0u32, &(calls + 1));
    }

    pub fn execute(env: Env) -> u32 {
        let calls: u32 = env.storage().instance().get(&0u32).unwrap_or(0);
        env.storage().instance().set(&0u32, &(calls + 1));
        calls + 1
    }

    pub fn calls(env: Env) -> u32 {
        env.storage().instance().get(&0u32).unwrap_or(0)
    }
}

struct Fixture {
    env: Env,
    contract_id: Address,
    votes_id: Address,
    target_id: Address,
    proposer: Address,
    staker: Address,
    admin: Address,
    treasury: Address,
}

fn setup(minimum: i128) -> Fixture {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().with_mut(|ledger| ledger.sequence_number = 1);
    let votes_id = env.register(MockVotes, ());
    let contract_id = env.register(ConvictionVotingContract, ());
    let target_id = env.register(Target, ());
    let admin = Address::generate(&env);
    let proposer = Address::generate(&env);
    let staker = Address::generate(&env);
    let treasury = target_id.clone();
    let client = ConvictionVotingContractClient::new(&env, &contract_id);
    let votes = MockVotesClient::new(&env, &votes_id);
    votes.set_supply(&1_000_000);
    votes.set_votes(&staker, &100_000);
    client.initialize(
        &admin,
        &votes_id,
        &treasury,
        &9_000,
        &2_000,
        &minimum,
        &10_000,
    );
    Fixture {
        env,
        contract_id,
        votes_id,
        target_id,
        proposer,
        staker,
        admin,
        treasury,
    }
}

#[test]
fn admin_can_update_config_and_rotate_authority() {
    let f = setup(100);
    let client = ConvictionVotingContractClient::new(&f.env, &f.contract_id);
    let before = client.get_required_threshold(&100);
    client.update_config(&f.admin, &8_000, &2_000, &200, &9_000);
    assert!(client.get_required_threshold(&100) > before);

    let replacement = Address::generate(&f.env);
    client.set_admin(&f.admin, &replacement);
    assert_eq!(
        client.try_update_config(&f.admin, &8_000, &2_000, &300, &9_000),
        Err(Ok(ConvictionVotingError::Unauthorized.into())),
    );
    client.update_config(&replacement, &8_000, &2_000, &300, &9_000);
}

#[test]
fn update_config_reuses_initialize_bounds() {
    let f = setup(100);
    let client = ConvictionVotingContractClient::new(&f.env, &f.contract_id);
    for (decay, ratio, minimum, weight) in [
        (0, 2_000, 100, 10_000),
        (10_000, 2_000, 100, 10_000),
        (9_000, 0, 100, 10_000),
        (9_000, 10_001, 100, 10_000),
        (9_000, 2_000, 0, 10_000),
        (9_000, 2_000, 100, 0),
        (9_000, 2_000, 100, 10_001),
    ] {
        assert_eq!(
            client.try_update_config(&f.admin, &decay, &ratio, &minimum, &weight),
            Err(Ok(ConvictionVotingError::InvalidConfiguration.into())),
        );
    }
}

fn proposal(fixture: &Fixture, requested: i128) -> u64 {
    let mut args = Vec::<Val>::new(&fixture.env);
    args.push_back(fixture.treasury.clone().into_val(&fixture.env));
    args.push_back(fixture.proposer.clone().into_val(&fixture.env));
    args.push_back(requested.into_val(&fixture.env));
    ConvictionVotingContractClient::new(&fixture.env, &fixture.contract_id).create_proposal(
        &fixture.proposer,
        &fixture.treasury,
        &Symbol::new(&fixture.env, "transfer"),
        &args.to_xdr(&fixture.env),
        &requested,
    )
}

#[test]
fn sustained_stake_converges_to_steady_state() {
    let f = setup(i128::MAX / 4);
    let client = ConvictionVotingContractClient::new(&f.env, &f.contract_id);
    let id = proposal(&f, 0);
    client.stake(&f.staker, &id, &1_000);
    f.env
        .ledger()
        .with_mut(|ledger| ledger.sequence_number = 101);
    let conviction = client.checkpoint_conviction(&id);
    assert!(conviction > 9_990 && conviction <= 10_000);
}

#[test]
fn conviction_decays_after_withdrawal() {
    let f = setup(i128::MAX / 4);
    let client = ConvictionVotingContractClient::new(&f.env, &f.contract_id);
    let id = proposal(&f, 0);
    client.stake(&f.staker, &id, &1_000);
    f.env
        .ledger()
        .with_mut(|ledger| ledger.sequence_number = 11);
    let before = client.checkpoint_conviction(&id);
    client.withdraw_stake(&f.staker);
    f.env
        .ledger()
        .with_mut(|ledger| ledger.sequence_number = 21);
    assert!(client.checkpoint_conviction(&id) < before);
}

#[test]
fn threshold_increases_toward_max_ratio() {
    let f = setup(100);
    let client = ConvictionVotingContractClient::new(&f.env, &f.contract_id);
    let small = client.get_required_threshold(&10_000);
    let large = client.get_required_threshold(&190_000);
    assert!(large > small);
    assert_eq!(client.get_required_threshold(&200_000), i128::MAX);
}

#[test]
fn permissionless_checkpoint_executes_exactly_once() {
    let f = setup(100);
    let client = ConvictionVotingContractClient::new(&f.env, &f.contract_id);
    let id = proposal(&f, 0);
    client.stake(&f.staker, &id, &1_000);
    f.env.ledger().with_mut(|ledger| ledger.sequence_number = 2);
    client.checkpoint_conviction(&id);
    client.checkpoint_conviction(&id);
    assert_eq!(TargetClient::new(&f.env, &f.target_id).calls(), 1);
    assert!(client.get_proposal(&id).executed);
}

#[test]
fn moving_stake_updates_both_proposals() {
    let f = setup(i128::MAX / 4);
    let client = ConvictionVotingContractClient::new(&f.env, &f.contract_id);
    let first = proposal(&f, 0);
    let second = proposal(&f, 0);
    client.stake(&f.staker, &first, &1_000);
    client.stake(&f.staker, &second, &800);
    assert!(client.get_stakes(&first, &0, &100).is_empty());
    assert_eq!(client.get_stakes(&second, &0, &100).get(0).unwrap().amount, 800);
}

#[test]
#[should_panic(expected = "Error(Contract, #6)")]
fn cancelled_proposal_rejects_stakes() {
    let f = setup(100);
    let client = ConvictionVotingContractClient::new(&f.env, &f.contract_id);
    let id = proposal(&f, 0);
    client.cancel_proposal(&f.admin, &id);
    client.stake(&f.staker, &id, &1_000);
}

#[test]
#[should_panic(expected = "Error(Contract, #8)")]
fn withdraw_stake_rejects_never_staked() {
    let f = setup(100);
    let client = ConvictionVotingContractClient::new(&f.env, &f.contract_id);
    let never_staked = Address::generate(&f.env);
    client.withdraw_stake(&never_staked);
}

#[test]
#[should_panic(expected = "Error(Contract, #8)")]
fn withdraw_stake_rejects_after_withdrawal() {
    let f = setup(100);
    let client = ConvictionVotingContractClient::new(&f.env, &f.contract_id);
    let id = proposal(&f, 0);
    client.stake(&f.staker, &id, &1_000);
    client.withdraw_stake(&f.staker);
    client.withdraw_stake(&f.staker);
}

#[test]
fn zero_amount_uses_minimum_threshold() {
    let f = setup(777);
    assert_eq!(
        ConvictionVotingContractClient::new(&f.env, &f.contract_id).get_required_threshold(&0),
        777
    );
}

#[test]
#[should_panic(expected = "Error(Contract, #12)")]
fn requested_amount_must_match_transfer_calldata() {
    let f = setup(100);
    let mut args = Vec::<Val>::new(&f.env);
    args.push_back(f.treasury.clone().into_val(&f.env));
    args.push_back(f.proposer.clone().into_val(&f.env));
    args.push_back(1_000i128.into_val(&f.env));
    ConvictionVotingContractClient::new(&f.env, &f.contract_id).create_proposal(
        &f.proposer,
        &f.treasury,
        &Symbol::new(&f.env, "transfer"),
        &args.to_xdr(&f.env),
        &0,
    );
}

#[test]
fn transfer_and_restake_prevents_double_accrual() {
    let f = setup(i128::MAX / 4);
    let client = ConvictionVotingContractClient::new(&f.env, &f.contract_id);
    let votes = MockVotesClient::new(&f.env, &f.votes_id);

    let alice = Address::generate(&f.env);
    let bob = Address::generate(&f.env);
    votes.set_votes(&alice, &1_000);
    votes.set_votes(&bob, &0);

    let proposal_a = proposal(&f, 0);
    let proposal_b = proposal(&f, 0);

    // Alice stakes 1,000 on proposal A.
    client.stake(&alice, &proposal_a, &1_000);
    assert_eq!(client.get_effective_total_staked(&proposal_a), 1_000);

    // Alice transfers/delegates her 1,000 voting power to Bob, who stakes it on proposal B.
    votes.set_votes(&alice, &0);
    votes.set_votes(&bob, &1_000);
    client.stake(&bob, &proposal_b, &1_000);

    assert_eq!(client.get_effective_total_staked(&proposal_a), 0);
    assert_eq!(client.get_effective_total_staked(&proposal_b), 1_000);

    // Advance 20 ledgers and checkpoint both proposals.
    f.env
        .ledger()
        .with_mut(|ledger| ledger.sequence_number = 21);

    let conviction_a = client.checkpoint_conviction(&proposal_a);
    let conviction_b = client.checkpoint_conviction(&proposal_b);

    // Proposal A accrues zero conviction because Alice's live voting power dropped to 0,
    // while Proposal B accrues conviction normally from Bob's active 1,000 votes.
    assert_eq!(conviction_a, 0);
    assert!(conviction_b > 0);
}

#[test]
fn partial_balance_drop_clamps_effective_stake_during_accrual() {
    let f = setup(i128::MAX / 4);
    let client = ConvictionVotingContractClient::new(&f.env, &f.contract_id);
    let votes = MockVotesClient::new(&f.env, &f.votes_id);

    let alice = Address::generate(&f.env);
    let baseline = Address::generate(&f.env);
    votes.set_votes(&alice, &1_000);
    votes.set_votes(&baseline, &400);

    let prop_clamped = proposal(&f, 0);
    let prop_baseline = proposal(&f, 0);

    client.stake(&alice, &prop_clamped, &1_000);
    client.stake(&baseline, &prop_baseline, &400);

    // Alice transfers 600 tokens away, leaving only 400 voting power.
    votes.set_votes(&alice, &400);
    assert_eq!(client.get_effective_total_staked(&prop_clamped), 400);

    f.env
        .ledger()
        .with_mut(|ledger| ledger.sequence_number = 15);

    let clamped_conviction = client.checkpoint_conviction(&prop_clamped);
    let baseline_conviction = client.checkpoint_conviction(&prop_baseline);

    // Clamped proposal accrues the exact same conviction as an honest 400-vote stake.
    assert_eq!(clamped_conviction, baseline_conviction);
}

#[test]
fn moving_tokens_after_partial_accrual_decays_conviction_and_blocks_execution() {
    let f = setup(5_000);
    let client = ConvictionVotingContractClient::new(&f.env, &f.contract_id);
    let votes = MockVotesClient::new(&f.env, &f.votes_id);

    let alice = Address::generate(&f.env);
    let bob = Address::generate(&f.env);
    votes.set_votes(&alice, &1_000);
    votes.set_votes(&bob, &0);

    let prop_a = proposal(&f, 0);
    let prop_b = proposal(&f, 0);

    client.stake(&alice, &prop_a, &1_000);
    f.env.ledger().with_mut(|ledger| ledger.sequence_number = 4);
    let before_transfer = client.checkpoint_conviction(&prop_a);
    assert!(before_transfer > 0 && before_transfer < 5_000);
    assert!(!client.get_proposal(&prop_a).executed);

    // Alice transfers all voting power to Bob, who backs proposal B.
    votes.set_votes(&alice, &0);
    votes.set_votes(&bob, &1_000);
    client.stake(&bob, &prop_b, &1_000);

    f.env
        .ledger()
        .with_mut(|ledger| ledger.sequence_number = 30);
    let after_transfer_a = client.checkpoint_conviction(&prop_a);
    let after_transfer_b = client.checkpoint_conviction(&prop_b);

    // Proposal A decays and never executes, whereas Proposal B reaches threshold and executes.
    assert!(after_transfer_a < before_transfer);
    assert!(!client.get_proposal(&prop_a).executed);
    assert!(after_transfer_b >= 5_000);
    assert!(client.get_proposal(&prop_b).executed);
    assert_eq!(TargetClient::new(&f.env, &f.target_id).calls(), 1);
}

#[test]
fn negative_votes_clamp_to_zero_without_reducing_other_stakers() {
    let f = setup(i128::MAX / 4);
    let client = ConvictionVotingContractClient::new(&f.env, &f.contract_id);
    let votes = MockVotesClient::new(&f.env, &f.votes_id);

    let alice = Address::generate(&f.env);
    let bob = Address::generate(&f.env);
    votes.set_votes(&alice, &1_000);
    votes.set_votes(&bob, &500);

    let id = proposal(&f, 0);
    client.stake(&alice, &id, &1_000);
    client.stake(&bob, &id, &500);

    // Defensive check: a negative vote balance from the votes contract clamps to 0.
    votes.set_votes(&alice, &-250);
    assert_eq!(client.get_effective_total_staked(&id), 500);
}
