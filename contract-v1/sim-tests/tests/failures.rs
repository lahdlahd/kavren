//! What happens when a step fails, arrives late, races another, or is starved of gas.
//! Rule for all of them: money ends up in a safe place and the step can be repeated.
mod common;
use common::*;
use kavren_v1_sim_tests::*;
use serde_json::{json, Value};

fn fault(w: &mut World, receiver: &str, what: &str) {
    w.faults.push(Fault { receiver: receiver.into(), what: what.into() });
}

#[test]
fn if_the_job_account_cannot_be_created_everything_returns() {
    for missing_code in [true, false] {
        let mut w = setup();
        let before = budget(&mut w);
        let id = if missing_code {
            let k = *w.codes.iter().find(|(_, c)| c.code() == job_wasm().as_slice()).unwrap().0;
            let code = w.codes.remove(&k).unwrap();
            let a = args(&w, NEAR);
            assert_eq!(create_with(&mut w, a).json(), Value::Null);
            w.codes.insert(k, code);
            0
        } else {
            fault(&mut w, &job_id(0), "new");
            let a = args(&w, NEAR);
            assert_eq!(create_with(&mut w, a).json(), Value::Null);
            0
        };
        assert_eq!(phase(&mut w, id), "NotCreated");
        let after = budget(&mut w);
        let lost = num(&before["balance"]) - num(&after["balance"]);
        assert!(lost < NEAR / 100, "only the hub's index entry is spent, got {lost}");
        assert_eq!(after["open_jobs"], json!(0));
        assert_eq!(num(&after["spent_today"]), lost, "the day's spending keeps only what really left the budget");
        check(&mut w, ONE);
        for m in ["refund_job", "sync_job"] {
            assert!(w.call("evil.near", HUB, m, json!({ "job_id": id }), 0).err().contains("job not active"));
        }
        assert!(claim(&mut w, id).result.is_err());
        assert_eq!(create(&mut w, NEAR), 1, "the next job works");
        check(&mut w, ONE);
    }
}

#[test]
fn if_the_provider_cannot_be_paid_the_money_waits() {
    let mut w = setup();
    let id = create(&mut w, NEAR);
    submit(&mut w, id, 'a').json();
    verdict(&mut w, id, 1, 'a', "PASS").json();
    let gone = w.accounts.remove("provider.near").unwrap();
    for _ in 0..3 {
        assert_eq!(w.call("evil.near", HUB, "claim", json!({ "job_id": id }), 0).json(), json!(false));
        assert_eq!(status(&mut w, id), "Passed");
        check(&mut w, ONE);
    }
    // nobody else can take it back in the meantime
    w.now += 30 * 24 * 3600;
    assert!(w.call("owner.near", &job_id(id), "refund", json!({}), 0).err().contains("no refund condition holds"));
    w.accounts.insert("provider.near".into(), gone);
    let p = bal(&w, "provider.near");
    claim(&mut w, id).json();
    assert_eq!(bal(&w, "provider.near"), p + NEAR);
    check(&mut w, ONE);
}

#[test]
fn if_a_refund_bounces_the_job_goes_back_to_where_it_was() {
    for submitted in [false, true] {
        let mut w = setup();
        let id = create(&mut w, NEAR);
        if submitted {
            submit(&mut w, id, 'a').json();
        }
        w.now += 3600;
        fault(&mut w, HUB, "job_refunded");
        assert_eq!(refund(&mut w, id).json(), json!(false));
        assert_eq!(status(&mut w, id), if submitted { "Submitted" } else { "Open" });
        check(&mut w, ONE);
        assert_eq!(refund(&mut w, id).json(), json!(true));
        check(&mut w, ONE);
    }
}

#[test]
fn a_missed_pass_report_can_be_repaired_by_anyone() {
    let mut w = setup();
    let id = create(&mut w, NEAR);
    submit(&mut w, id, 'a').json();
    fault(&mut w, HUB, "on_status");
    assert!(verdict(&mut w, id, 1, 'a', "PASS").result.is_err());
    assert_eq!((status(&mut w, id).as_str(), phase(&mut w, id).as_str()), ("Passed", "Active"));
    claim(&mut w, id).json(); // the provider doesn't have to wait for the repair
    let sync = |w: &mut World| w.call("evil.near", HUB, "sync_job", json!({ "job_id": id }), 0);
    assert_eq!(sync(&mut w).json(), json!("Paid"));
    check(&mut w, ONE);
    assert!(sync(&mut w).err().contains("job not active"));
    check(&mut w, ONE);
}

#[test]
fn sync_changes_nothing_on_a_healthy_job() {
    let mut w = setup();
    let id = create(&mut w, NEAR);
    let before = w.view(HUB, "get_totals", json!({}));
    assert_eq!(w.call("evil.near", HUB, "sync_job", json!({ "job_id": id }), 0).json(), json!("Open"));
    assert_eq!(w.view(HUB, "get_totals", json!({})), before);
}

#[test]
fn if_the_owner_cannot_be_paid_the_budget_is_restored() {
    let mut w = setup();
    w.send("owner.near", HUB, "withdraw_budget", json!({ "agent_id": "agent.near", "amount": yocto(NEAR) }), 1, 100);
    let before = num(&budget(&mut w)["balance"]);
    let gone = w.accounts.remove("owner.near").unwrap();
    w.drain();
    assert_eq!(num(&budget(&mut w)["balance"]), before);
    w.accounts.insert("owner.near".into(), gone);
    check(&mut w, ONE);
}

/// Several calls in flight at once, executed in many different orders.
#[test]
fn races_never_pay_twice() {
    for seed in 1..=150u64 {
        // two claims, a refund and a sync all at once after a PASS
        let mut w = setup();
        create(&mut w, NEAR); // a second open job, so closing the first one twice would show
        let id = create(&mut w, NEAR);
        submit(&mut w, id, 'a').json();
        let start = bal(&w, "provider.near");
        w.shuffle = Some(seed);
        w.now += 1799;
        w.send("evaluator.near", HUB, "submit_verdict", verdict_args(id, 1, 'a', "PASS"), 0, 100);
        for _ in 0..3 {
            w.send("evil.near", &job_id(id), "claim", json!({}), 0, 100);
            w.send("evil.near", HUB, "claim", json!({ "job_id": id }), 0, 100);
            w.send("evil.near", HUB, "sync_job", json!({ "job_id": id }), 0, 100);
        }
        w.now += seed % 2; // half the runs: the window closes while the verdict is in flight
        w.send("owner.near", &job_id(id), "refund", json!({}), 0, 100);
        w.send("owner.near", HUB, "refund_job", json!({ "job_id": id }), 0, 100);
        w.drain();
        let st = status(&mut w, id);
        let paid = bal(&w, "provider.near") - start;
        match st.as_str() {
            "Paid" => assert_eq!(paid, NEAR),
            "Passed" | "Refunded" | "Submitted" => assert_eq!(paid, 0),
            other => panic!("seed {seed}: {other}"),
        }
        w.shuffle = None;
        check(&mut w, ONE);
    }
}

/// A caller chooses how much gas to attach. No amount may leave a job half-done.
#[test]
fn starving_a_call_of_gas_never_strands_money() {
    for tgas in 1..=100u64 {
        let mut w = setup();
        let money = w.total();
        let a = args(&w, NEAR);
        let _ = w.call_gas("agent.near", HUB, "create_job", json!({ "args": a }), 0, tgas);
        check(&mut w, ONE);
        let id = create(&mut w, NEAR);
        submit(&mut w, id, 'a').json();
        let _ = w.call_gas("evaluator.near", HUB, "submit_verdict", verdict_args(id, 1, 'a', "PASS"), 0, tgas);
        assert!(matches!((status(&mut w, id).as_str(), phase(&mut w, id).as_str()), ("Passed", "Passed") | ("Submitted", "Active")), "{tgas} TGas");
        if status(&mut w, id) == "Submitted" {
            verdict(&mut w, id, 1, 'a', "PASS").json();
        }
        let _ = w.call_gas("evil.near", &job_id(id), "claim", json!({}), 0, tgas);
        check(&mut w, ONE);
        let id = create(&mut w, NEAR);
        w.now += 3600;
        let _ = w.call_gas("evil.near", &job_id(id), "refund", json!({}), 0, tgas);
        let _ = w.call_gas("evil.near", HUB, "refund_job", json!({ "job_id": id }), 0, tgas);
        let _ = w.call_gas("owner.near", HUB, "withdraw_budget", json!({ "agent_id": "agent.near", "amount": "5" }), 1, tgas);
        check(&mut w, ONE);
        assert_eq!(w.total(), money);
    }
}

/// Longest names, largest spec, most attempts, fullest policy.
#[test]
fn the_storage_charged_always_covers_the_storage_used() {
    let name = |c: char| format!("{}.near", c.to_string().repeat(59));
    let (owner, agent, eval) = (name('o'), name('a'), name('e'));
    let mut w = bare();
    let providers: Vec<String> = ('b'..).filter(|c| !"eo".contains(*c)).take(16).map(name).collect();
    let provider = providers[0].clone();
    for a in [&owner, &agent, &eval, &provider] {
        w.account(a, 200 * NEAR);
    }
    let small = with(with(with(policy(), "allowed_providers", json!([provider])), "evaluator_id", json!(eval)), "max_attempts", json!(5));
    let usage = w.accounts[HUB].usage;
    fund(&mut w, &owner, &agent, small.clone(), 20 * NEAR).json();
    let charged = num(&w.view(HUB, "get_totals", json!({}))["storage"]) / BYTE;
    let templates: Vec<String> = (0..16).map(|i| format!("{:-<62}{i:02}", "contacts-v1")).collect();
    let full = with(with(small.clone(), "allowed_templates", json!(templates)), "allowed_providers", json!(providers));
    w.call(&owner, HUB, "update_policy", json!({ "agent_id": agent, "policy": full }), 1).json();
    let used = w.accounts[HUB].usage - usage;
    println!("largest budget uses {used} of the {charged} bytes paid for");
    assert!(used as u128 <= charged);

    let t = &templates[0];
    let pad = 2048 - format!(r#"{{"evaluator_version":"0.1.0","template_id":"{t}","p":""}}"#).len();
    let spec = format!(r#"{{"evaluator_version":"0.1.0","template_id":"{t}","p":"{}"}}"#, "x".repeat(pad));
    assert_eq!(spec.len(), 2048);
    let big: String = near_primitives_core::hash::hash(&[b' '; 16384]).as_bytes().iter().map(|b| format!("{b:02x}")).collect();
    let a = json!({ "args": {
        "owner_id": owner, "provider_id": provider, "amount": yocto(NEAR), "template_id": t, "spec_json": spec, "draft_id": "d".repeat(64),
        "input_hash": h('1'), "work_hash": h('2'), "canary_commitment": big, "deadline": w.now + 3600, "max_attempts": 5 } });
    let mut inner = vec![];
    let mut keep = |t: Tx| {
        inner.extend(t.execs.iter().skip(1).filter(|e| e.prepaid > 0).map(|e| (e.used as f64 / e.prepaid as f64, e.what.clone())));
        t.json()
    };
    let id = keep(w.call(&agent, HUB, "create_job", a, 0)).as_u64().unwrap();
    for s in 1..=5u32 {
        keep(w.call(&provider, HUB, "submit_work", json!({ "job_id": id, "output_hash": h('a') }), 0));
        keep(w.call(&eval, HUB, "submit_verdict", verdict_args(id, s, 'a', if s == 5 { "PASS" } else { "FAIL" }), 0));
    }
    assert_eq!(keep(claim(&mut w, id)), json!(true));
    // the largest reveal allowed: 16 KB (base64 of 16,384 spaces)
    keep(w.call(&eval, HUB, "reveal_canaries", json!({ "job_id": id, "blob": format!("{}IA==", "ICAg".repeat(5461)) }), 0));
    inner.sort_by(|a, b| b.0.total_cmp(&a.0));
    println!("tightest inner call at the largest sizes: {:?}", inner[0]);
    assert!(inner[0].0 < 0.5, "keep at least 2x gas");
    let j = &w.accounts[&job_id(id)];
    let spare = j.balance - j.usage as u128 * BYTE;
    println!("largest job uses {} bytes, spare {} bytes", j.usage, spare / BYTE);
    check(&mut w, &[(&owner, &agent)]);
}

/// Random calls by everyone, in random order, with random failures.
#[test]
fn random_histories_keep_the_books_and_the_money_right() {
    let budgets = [("owner.near", "agent.near"), ("owner2.near", "agent2.near")];
    let mut done = std::collections::BTreeMap::<String, u32>::new();
    for round in 1..=40u64 {
        let mut s = round * 7919;
        let mut w = bare();
        for (o, a) in budgets {
            fund(&mut w, o, a, with(policy(), "expires_at", json!(T0 + 3000 * 24 * 3600)), 15 * NEAR).json();
        }
        let money = w.total();
        for _ in 0..12 {
            w.shuffle = Some(s | 1);
            for _ in 0..8 {
                let n = w.view(HUB, "get_job_count", json!({})).as_u64().unwrap().max(1);
                let id = n - 1 - rand(&mut s) % n.min(4);
                let j = if w.accounts.contains_key(&job_id(id)) { w.view(&job_id(id), "get_job", json!({})) } else { Value::Null };
                let (prov, seq) = (j["provider_id"].as_str().unwrap_or("provider.near").to_string(), j["submission_seq"].as_u64().unwrap_or(1));
                let (o, a) = budgets[(rand(&mut s) % 2) as usize];
                let gas = [8, 20, 35, 100, 100, 100][(rand(&mut s) % 6) as usize];
                // mostly the next sensible step for the job, otherwise anything at all
                let sensible = rand(&mut s) % 10 < 6;
                let action = match j["status"].as_str() {
                    Some("Open") if sensible => 3,
                    Some("Submitted") if sensible => 5,
                    Some("Passed") if sensible => 9,
                    _ => rand(&mut s) % 12,
                };
                match action {
                    0..=2 => {
                        let mut x = with(args(&w, NEAR / 2 + rand(&mut s) as u128), "owner_id", json!(o));
                        x["provider_id"] = json!(["provider.near", "provider2.near"][(rand(&mut s) % 2) as usize]);
                        w.send(a, HUB, "create_job", json!({ "args": x }), 0, gas);
                    }
                    3 | 4 => {
                        w.send(&prov, HUB, "submit_work", json!({ "job_id": id, "output_hash": h('a') }), 0, gas);
                    }
                    5 | 6 => {
                        let v = if rand(&mut s) % 2 == 0 { "PASS" } else { "FAIL" };
                        w.send("evaluator.near", HUB, "submit_verdict", verdict_args(id, seq as u32, 'a', v), 0, gas);
                    }
                    7 => {
                        w.send("evil.near", HUB, "refund_job", json!({ "job_id": id }), 0, gas);
                    }
                    8 if !j.is_null() => {
                        w.send("evil.near", &job_id(id), ["claim", "refund"][(rand(&mut s) % 2) as usize], json!({}), 0, gas);
                    }
                    9 => {
                        w.send("evil.near", HUB, "claim", json!({ "job_id": id }), 0, gas);
                    }
                    10 => {
                        w.send(o, HUB, "withdraw_budget", json!({ "agent_id": a, "amount": yocto(NEAR / 3) }), 1, gas);
                    }
                    _ => {
                        w.send("evil.near", HUB, "sync_job", json!({ "job_id": id }), 0, gas);
                    }
                }
                if rand(&mut s) % 6 == 0 {
                    let (r, m) = match rand(&mut s) % 4 {
                        0 => (job_id(n), "new".to_string()),
                        1 => (HUB.to_string(), "job_refunded".to_string()),
                        2 => (HUB.to_string(), "on_status".to_string()),
                        _ => ("provider.near".to_string(), "transfer".to_string()),
                    };
                    w.faults.push(Fault { receiver: r, what: m });
                }
                for _ in 0..rand(&mut s) % 6 {
                    w.step();
                }
                w.now += [0, 0, 60, 60, 300, 2000][(rand(&mut s) % 6) as usize];
            }
            w.drain();
            w.faults.clear();
            w.shuffle = None;
            // a missed PASS report is allowed until someone syncs it
            for id in 0..w.view(HUB, "get_job_count", json!({})).as_u64().unwrap() {
                if phase(&mut w, id) == "Active" {
                    w.call("evil.near", HUB, "sync_job", json!({ "job_id": id }), 0).json();
                }
            }
            check(&mut w, &budgets);
            assert_eq!(w.total(), money, "round {round}: money appeared or vanished");
        }
        // No permanent lock: once time passes, every job settles.
        w.now += 8 * 24 * 3600;
        for id in 0..w.view(HUB, "get_job_count", json!({})).as_u64().unwrap() {
            match phase(&mut w, id).as_str() {
                "Active" => assert_eq!(refund(&mut w, id).json(), json!(true)),
                "Passed" if status(&mut w, id) == "Passed" => assert_eq!(claim(&mut w, id).json(), json!(true)),
                _ => {}
            }
            let end = if phase(&mut w, id) == "NotCreated" { "NotCreated".into() } else { status(&mut w, id) };
            assert!(matches!(end.as_str(), "Paid" | "Refunded" | "NotCreated"), "{end}");
            *done.entry(end).or_default() += 1;
        }
        check(&mut w, &budgets);
        assert_eq!(num(&w.view(HUB, "get_totals", json!({}))["escrow"]), 0);
        assert_eq!(w.total(), money);
    }
    println!("jobs by outcome: {done:?}");
    assert!(done.len() == 3 && done.values().all(|n| *n > 20), "the random mix must reach every outcome: {done:?}");
}
