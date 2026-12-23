//! What the simulator can't show: real access keys, real publishing by hash, a hub with
//! no keys left, and NEAR really moving on a NEAR node.
//! Run: KAVREN_V1_WASM=<folder with hub.wasm, job.wasm, test_publisher.wasm> cargo test

use near_workspaces::network::Sandbox;
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::types::{AccessKey, Gas, KeyType, NearToken, SecretKey};
use near_workspaces::{Account, AccountId, Worker};
use serde_json::{json, Value};
use sha2::Digest;
use std::time::{SystemTime, UNIX_EPOCH};

fn wasm(name: &str) -> Vec<u8> {
    let dir = std::env::var("KAVREN_V1_WASM").expect("set KAVREN_V1_WASM");
    std::fs::read(format!("{dir}/{name}.wasm")).unwrap_or_else(|e| panic!("{name}.wasm: {e}"))
}
fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs()
}
fn h(c: char) -> String {
    c.to_string().repeat(64)
}

struct Env {
    worker: Worker<Sandbox>,
    hub: AccountId,
    owner: Account,
    provider: Account,
    agent_fc: Account,
    provider_fc: Account,
    evaluator_fc: Account,
}

/// A handle that signs with ONLY a function-call key for `methods` on the hub.
async fn fc(w: &Worker<Sandbox>, a: &Account, hub: &AccountId, methods: &[&str]) -> anyhow::Result<Account> {
    let sk = SecretKey::from_random(KeyType::ED25519);
    a.batch(a.id())
        .add_key(sk.public_key(), AccessKey::function_call_access(hub, methods, Some(NearToken::from_millinear(250))))
        .transact()
        .await?
        .into_result()?;
    Ok(Account::from_secret_key(a.id().clone(), sk, w))
}

/// Publish, deploy, initialise, then delete every key on the hub, as on mainnet.
async fn setup() -> anyhow::Result<Env> {
    let worker = near_workspaces::sandbox().await?;
    let publisher = worker.dev_deploy(&wasm("test_publisher")).await?;
    let before = publisher.view_account().await?.balance;
    let r = publisher.call("publish").args(wasm("job")).gas(Gas::from_tgas(300)).transact().await?;
    assert!(r.is_success(), "publishing failed: {r:#?}");
    let spent = before.as_yoctonear().saturating_sub(publisher.view_account().await?.balance.as_yoctonear());
    println!("publishing job.wasm ({} bytes) cost {:.3} NEAR", wasm("job").len(), spent as f64 / 1e24);
    worker.fast_forward(20).await?;

    let root = worker.dev_create_account().await?;
    let hub = root.create_subaccount("v1").initial_balance(NearToken::from_near(5)).transact().await?.into_result()?;
    let guardian = worker.dev_create_account().await?;
    let owner = worker.dev_create_account().await?;
    let agent = worker.dev_create_account().await?;
    let provider = worker.dev_create_account().await?;
    let evaluator = worker.dev_create_account().await?;

    let code_hash = bs58::encode(sha2::Sha256::digest(wasm("job"))).into_string();
    let init = near_workspaces::operations::Function::new("new").args_json(json!({ "guardian": guardian.id(), "job_code_hash": code_hash }));
    hub.batch(hub.id()).deploy(&wasm("hub")).call(init).transact().await?.into_result()?;

    let keys = hub.view_access_keys().await?;
    let mut lock = hub.batch(hub.id());
    for k in &keys {
        lock = lock.delete_key(k.public_key.clone());
    }
    lock.transact().await?.into_result()?;
    assert!(hub.view_access_keys().await?.is_empty(), "the hub must have no keys left");

    owner
        .call(hub.id(), "fund_budget")
        .args_json(json!({ "agent_id": agent.id(), "policy": {
            "max_per_job": NearToken::from_near(2), "max_per_day": NearToken::from_near(5), "max_open_jobs": 2,
            "allowed_templates": ["contacts-v1"], "allowed_providers": [provider.id()], "evaluator_id": evaluator.id(),
            "max_deadline_secs": 7 * 24 * 3600, "max_attempts": 3, "expires_at": now() + 30 * 24 * 3600 } }))
        .deposit(NearToken::from_near(6))
        .transact()
        .await?
        .into_result()?;

    let id = hub.id().clone();
    Ok(Env {
        agent_fc: fc(&worker, &agent, &id, &["create_job", "refund_job"]).await?,
        provider_fc: fc(&worker, &provider, &id, &["submit_work", "claim"]).await?,
        evaluator_fc: fc(&worker, &evaluator, &id, &["submit_verdict", "reveal_canaries", "sync_job"]).await?,
        worker,
        hub: id,
        owner,
        provider,
    })
}

async fn call(a: &Account, to: &AccountId, method: &str, args: Value) -> Result<ExecutionFinalResult, near_workspaces::error::Error> {
    a.call(to, method).args_json(args).gas(Gas::from_tgas(100)).transact().await
}

fn rejected(r: Result<ExecutionFinalResult, near_workspaces::error::Error>, what: &str) {
    match r {
        Err(e) => println!("{what}: refused before execution: {e}"),
        Ok(r) => assert!(r.is_failure(), "{what}: expected a failure"),
    }
}

async fn create(env: &Env) -> anyhow::Result<(u64, AccountId)> {
    let r = call(&env.agent_fc, &env.hub, "create_job", json!({ "args": {
        "owner_id": env.owner.id(), "provider_id": env.provider.id(), "amount": NearToken::from_millinear(1500),
        "template_id": "contacts-v1", "spec_json": r#"{"evaluator_version":"0.1.0","template_id":"contacts-v1"}"#, "draft_id": "draft-1",
        "input_hash": h('1'), "work_hash": h('2'), "canary_commitment": h('3'), "deadline": now() + 3600, "max_attempts": 2 } }))
    .await?;
    println!("create_job burnt {}", r.total_gas_burnt);
    let id: Option<u64> = r.into_result()?.json()?;
    let id = id.expect("the job account was not created");
    Ok((id, format!("j{id}.{}", env.hub).parse()?))
}

#[tokio::test]
async fn full_job_on_a_locked_hub_with_function_call_keys() -> anyhow::Result<()> {
    let env = setup().await?;
    let (id, job) = create(&env).await?;
    assert!(env.worker.view_access_keys(&job).await?.is_empty(), "a job account has no keys");
    let acc = env.worker.view_account(&job).await?;
    assert!(matches!(acc.contract_state, near_workspaces::ContractState::GlobalHash(_)), "code is fixed by hash: {:?}", acc.contract_state);
    assert!(acc.balance > NearToken::from_millinear(1500), "escrow sits in the job account");

    call(&env.provider_fc, &env.hub, "submit_work", json!({ "job_id": id, "output_hash": h('a') })).await?.into_result()?;
    let v = json!({ "job_id": id, "seq": 1, "output_hash": h('a'), "verdict": "PASS", "report_hash": h('e') });
    call(&env.evaluator_fc, &env.hub, "submit_verdict", v).await?.into_result()?;

    let before = env.provider.view_account().await?.balance.as_yoctonear();
    let paid: bool = call(&env.provider_fc, &env.hub, "claim", json!({ "job_id": id })).await?.into_result()?.json()?;
    assert!(paid);
    let gained = env.provider.view_account().await?.balance.as_yoctonear() - before;
    assert!(gained > NearToken::from_millinear(1480).as_yoctonear(), "provider gained {gained}");
    rejected(call(&env.provider_fc, &env.hub, "claim", json!({ "job_id": id })).await, "second claim");
    let status: String = env.worker.view(&job, "get_status").await?.json()?;
    assert_eq!(status, "Paid");
    Ok(())
}

#[tokio::test]
async fn function_call_keys_reach_nothing_else() -> anyhow::Result<()> {
    let env = setup().await?;
    let (id, job) = create(&env).await?;
    let submit = json!({ "job_id": id, "output_hash": h('a') });
    rejected(call(&env.agent_fc, &env.hub, "submit_work", submit.clone()).await, "agent key: submit_work");
    rejected(call(&env.agent_fc, &env.hub, "withdraw_budget", json!({ "agent_id": env.agent_fc.id(), "amount": "1" })).await, "agent key: withdraw_budget");
    rejected(call(&env.provider_fc, &env.hub, "submit_verdict", json!({})).await, "provider key: submit_verdict");
    rejected(call(&env.provider_fc, &job, "claim", json!({})).await, "provider key: another contract");
    let r = env.agent_fc.call(&env.hub, "create_job").args_json(json!({})).deposit(NearToken::from_yoctonear(1)).transact().await;
    rejected(r, "agent key with a deposit");
    Ok(())
}
