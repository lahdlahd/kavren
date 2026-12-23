#![allow(dead_code)]
use kavren_v1_sim_tests::*;
use near_primitives_core::hash::hash;
use serde_json::{json, Value};
use std::sync::OnceLock;

pub const HUB: &str = "v1.kavren.near";
pub const T0: u64 = 1_800_000_000;
pub const SPEC: &str = r#"{"evaluator_version":"0.1.0","template_id":"contacts-v1"}"#;
pub const REVEAL: &str = "eyJjYW5hcmllcyI6W119"; // base64 of {"canaries":[]}

fn wasm(which: &str) -> Vec<u8> {
    let dir = std::env::var("KAVREN_V1_WASM").expect("set KAVREN_V1_WASM to the folder with hub.wasm and job.wasm (see build.sh)");
    std::fs::read(format!("{dir}/{which}.wasm")).unwrap_or_else(|e| panic!("{which}.wasm: {e}"))
}
pub fn hub_wasm() -> Vec<u8> {
    static W: OnceLock<Vec<u8>> = OnceLock::new();
    W.get_or_init(|| wasm("hub")).clone()
}
pub fn job_wasm() -> Vec<u8> {
    static W: OnceLock<Vec<u8>> = OnceLock::new();
    W.get_or_init(|| wasm("job")).clone()
}

pub fn h(c: char) -> String {
    c.to_string().repeat(64)
}
pub fn commitment() -> String {
    hash(br#"{"canaries":[]}"#).as_bytes().iter().map(|b| format!("{b:02x}")).collect()
}
pub fn yocto(n: u128) -> String {
    n.to_string()
}
pub fn num(v: &Value) -> u128 {
    v.as_str().unwrap().parse().unwrap()
}
pub fn job_id(id: u64) -> String {
    format!("j{id}.{HUB}")
}

/// Hub deployed and initialised, job code published, everyone funded. No budget yet.
pub fn bare() -> World {
    let mut w = World::new(T0);
    for a in ["guardian.near", "owner.near", "owner2.near", "agent.near", "agent2.near", "provider.near", "provider2.near", "evaluator.near", "evil.near"] {
        w.account(a, 200 * NEAR);
    }
    w.account(HUB, 4 * NEAR);
    let job = w.publish(job_wasm());
    let hub = w.publish(hub_wasm());
    w.deploy(HUB, hub);
    w.call(HUB, HUB, "new", json!({ "guardian": "guardian.near", "job_code_hash": job.to_string() }), 0).json();
    w
}

pub fn policy() -> Value {
    json!({
        "max_per_job": yocto(2 * NEAR), "max_per_day": yocto(6 * NEAR), "max_open_jobs": 3,
        "allowed_templates": ["contacts-v1"], "allowed_providers": ["provider.near", "provider2.near"],
        "evaluator_id": "evaluator.near",
        "max_deadline_secs": 7 * 24 * 3600, "max_attempts": 3, "expires_at": T0 + 30 * 24 * 3600
    })
}

pub fn fund(w: &mut World, owner: &str, agent: &str, p: Value, amount: u128) -> Tx {
    w.call(owner, HUB, "fund_budget", json!({ "agent_id": agent, "policy": p }), amount)
}

pub fn setup() -> World {
    let mut w = bare();
    fund(&mut w, "owner.near", "agent.near", policy(), 10 * NEAR).json();
    w
}

pub fn args(w: &World, amount: u128) -> Value {
    json!({
        "owner_id": "owner.near", "provider_id": "provider.near", "amount": yocto(amount), "template_id": "contacts-v1",
        "spec_json": SPEC, "draft_id": "draft-1", "input_hash": h('1'), "work_hash": h('2'), "canary_commitment": commitment(),
        "deadline": w.now + 3600, "max_attempts": 2
    })
}

pub fn with(mut v: Value, key: &str, val: Value) -> Value {
    v[key] = val;
    v
}

pub fn create_with(w: &mut World, a: Value) -> Tx {
    w.call("agent.near", HUB, "create_job", json!({ "args": a }), 0)
}
pub fn create(w: &mut World, amount: u128) -> u64 {
    let a = args(w, amount);
    create_with(w, a).json().as_u64().unwrap()
}
pub fn submit(w: &mut World, id: u64, out: char) -> Tx {
    w.call("provider.near", HUB, "submit_work", json!({ "job_id": id, "output_hash": h(out) }), 0)
}
pub fn verdict_args(id: u64, seq: u32, out: char, v: &str) -> Value {
    json!({ "job_id": id, "seq": seq, "output_hash": h(out), "verdict": v, "report_hash": h('e') })
}
pub fn verdict(w: &mut World, id: u64, seq: u32, out: char, v: &str) -> Tx {
    w.call("evaluator.near", HUB, "submit_verdict", verdict_args(id, seq, out, v), 0)
}
pub fn refund(w: &mut World, id: u64) -> Tx {
    w.call("evil.near", HUB, "refund_job", json!({ "job_id": id }), 0)
}
pub fn claim(w: &mut World, id: u64) -> Tx {
    w.call("provider.near", HUB, "claim", json!({ "job_id": id }), 0)
}
pub fn reveal(w: &mut World, id: u64) -> Tx {
    w.call("evaluator.near", HUB, "reveal_canaries", json!({ "job_id": id, "blob": REVEAL }), 0)
}

pub fn status(w: &mut World, id: u64) -> String {
    w.view(&job_id(id), "get_status", json!({})).as_str().unwrap().into()
}
pub fn phase(w: &mut World, id: u64) -> String {
    w.view(HUB, "get_job_ref", json!({ "job_id": id }))["phase"].as_str().unwrap().into()
}
pub fn budget_of(w: &mut World, owner: &str, agent: &str) -> Value {
    w.view(HUB, "get_budget", json!({ "owner_id": owner, "agent_id": agent }))
}
pub fn budget(w: &mut World) -> Value {
    budget_of(w, "owner.near", "agent.near")
}
pub fn bal(w: &World, a: &str) -> u128 {
    w.accounts[a].balance
}

/// The books and the real balances must agree, with no receipts in flight.
pub fn check(w: &mut World, budgets: &[(&str, &str)]) {
    assert!(w.idle());
    let t = w.view(HUB, "get_totals", json!({}));
    let g = |k: &str| num(&t[k]);
    assert_eq!(g("deposited"), g("withdrawn") + g("budgets") + g("escrow") + g("released") + g("storage"), "books don't balance: {t}");

    let list: Vec<Value> = budgets.iter().map(|(o, a)| budget_of(w, o, a)).filter(|b| !b.is_null()).collect();
    assert_eq!(list.iter().map(|b| num(&b["balance"])).sum::<u128>(), g("budgets"), "budget total");

    let (mut escrow, mut released) = (0, 0);
    let mut open = std::collections::HashMap::<(String, String), u64>::new();
    let n = w.view(HUB, "get_job_count", json!({})).as_u64().unwrap();
    for id in 0..n {
        let r = w.view(HUB, "get_job_ref", json!({ "job_id": id }));
        let amount = num(&r["amount"]);
        let ph = r["phase"].as_str().unwrap();
        if ph == "NotCreated" {
            assert!(!w.accounts.contains_key(&job_id(id)));
            continue;
        }
        let st = status(w, id);
        let acc = &w.accounts[&job_id(id)];
        let rent = acc.usage as u128 * BYTE;
        let holds = matches!(st.as_str(), "Open" | "Submitted" | "Passed");
        assert!(holds || matches!(st.as_str(), "Paid" | "Refunded"), "job {id} stuck in {st}");
        assert!(acc.balance >= rent + if holds { amount } else { 0 }, "job {id} ({st}) is short: {} for {rent}", acc.balance);
        if !holds {
            assert!(acc.balance < NEAR / 10, "job {id} ({st}) kept money");
        }
        match ph {
            "Active" => {
                assert!(matches!(st.as_str(), "Open" | "Submitted"), "job {id}: hub Active, account {st}");
                escrow += amount;
                *open.entry((r["owner_id"].as_str().unwrap().into(), r["agent_id"].as_str().unwrap().into())).or_default() += 1;
            }
            "Passed" => {
                assert!(matches!(st.as_str(), "Passed" | "Paid"), "job {id}: hub Passed, account {st}");
                released += amount;
            }
            "Refunded" => assert_eq!(st, "Refunded"),
            _ => panic!("job {id} left in {ph}"),
        }
    }
    assert_eq!(escrow, g("escrow"), "escrow total");
    assert_eq!(released, g("released"), "released total");
    for b in &list {
        let k = (b["owner_id"].as_str().unwrap().to_string(), b["agent_id"].as_str().unwrap().to_string());
        assert_eq!(b["open_jobs"].as_u64().unwrap(), open.get(&k).copied().unwrap_or(0), "open_jobs of {k:?}");
    }
    // Every budget could be withdrawn right now and the hub could still pay for its storage.
    let hub = &w.accounts[HUB];
    assert!(hub.balance >= g("budgets") + hub.usage as u128 * BYTE, "hub is short");
}
pub const ONE: &[(&str, &str)] = &[("owner.near", "agent.near")];
