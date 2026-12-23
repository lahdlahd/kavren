//! Prints what each step really costs, and keeps a wide gas margin on every callback:
//! once the hub is locked, its gas numbers can't be raised.
mod common;
use common::*;
use kavren_v1_sim_tests::*;
use serde_json::json;

#[test]
fn gas_and_storage_costs() {
    let mut w = setup();
    let spec = format!(r#"{{"evaluator_version":"0.1.0","template_id":"contacts-v1","p":"{}"}}"#, "x".repeat(900));
    let before = num(&budget(&mut w)["balance"]);
    let mut txs = vec![];
    let a = with(args(&w, NEAR), "spec_json", json!(spec));
    txs.push(("create_job", create_with(&mut w, a.clone())));
    println!("storage charged for a ~1 KB spec: {:.5} NEAR", (before - num(&budget(&mut w)["balance"]) - NEAR) as f64 / NEAR as f64);
    txs.push(("submit_work", submit(&mut w, 0, 'a')));
    txs.push(("submit_verdict", verdict(&mut w, 0, 1, 'a', "PASS")));
    txs.push(("claim", claim(&mut w, 0)));
    txs.push(("reveal_canaries", reveal(&mut w, 0)));
    create_with(&mut w, a).json();
    w.now += 3600;
    txs.push(("refund_job", refund(&mut w, 1)));
    txs.push(("withdraw_budget", w.call("owner.near", HUB, "withdraw_budget", json!({ "agent_id": "agent.near", "amount": "9" }), 1)));
    let mut worst: f64 = 0.0;
    for (name, t) in &txs {
        t.result.as_ref().unwrap();
        println!("{name}: burns {:.1} TGas in contract code", t.burnt() as f64 / TGAS as f64);
        for (i, e) in t.execs.iter().enumerate().filter(|(_, e)| e.prepaid > 0) {
            println!("   {:<16} used {:>5.2} of {:>5.1} TGas", e.what, e.used as f64 / TGAS as f64, e.prepaid as f64 / TGAS as f64);
            if i > 0 {
                worst = worst.max(e.used as f64 / e.prepaid as f64);
            }
        }
    }
    println!("tightest inner call uses {:.0}% of its gas", worst * 100.0);
    assert!(worst < 0.5, "keep at least 2x gas on every inner call");
    println!("hub.wasm {} bytes, job.wasm {} bytes", hub_wasm().len(), job_wasm().len());
}

#[test]
fn smallest_gas_that_works() {
    for (name, setup_steps) in [("create_job", 0), ("submit_work", 1), ("submit_verdict", 2), ("claim", 3), ("reveal_canaries", 4), ("refund_job", 5)] {
        let need = (1..=150).find(|&g| {
            let mut w = setup();
            let a = args(&w, NEAR);
            if setup_steps == 0 {
                return w.call_gas("agent.near", HUB, name, json!({ "args": a }), 0, g).result.is_ok_and(|v| v != b"null");
            }
            create(&mut w, NEAR);
            if (2..5).contains(&setup_steps) {
                submit(&mut w, 0, 'a').json();
            }
            if (3..5).contains(&setup_steps) {
                verdict(&mut w, 0, 1, 'a', "PASS").json();
            }
            if setup_steps == 5 {
                w.now += 3600;
            }
            let args = match name {
                "submit_work" => json!({ "job_id": 0, "output_hash": h('a') }),
                "submit_verdict" => verdict_args(0, 1, 'a', "PASS"),
                "reveal_canaries" => json!({ "job_id": 0, "blob": REVEAL }),
                _ => json!({ "job_id": 0 }),
            };
            let who = match name { "submit_work" => "provider.near", "submit_verdict" | "reveal_canaries" => "evaluator.near", _ => "evil.near" };
            w.call_gas(who, HUB, name, args, 0, g).result.is_ok()
        });
        println!("{name}: needs {} TGas attached", need.unwrap());
        assert!(need.unwrap() <= 100);
    }
}
