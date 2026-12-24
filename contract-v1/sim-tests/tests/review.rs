//! Security review: each test is one suspicion, run against the compiled contracts.
mod common;
use common::*;
use kavren_v1_sim_tests::*;
use serde_json::json;

/// A stolen agent key opens the smallest possible jobs as fast as the rules allow, for one day.
#[test]
fn r1_dust_jobs_and_the_daily_cap() {
    for open in [3u32, 100] {
        let mut w = setup();
        let p = with(with(policy(), "max_per_day", json!(yocto(2 * NEAR))), "max_open_jobs", json!(open));
        w.call("owner.near", HUB, "update_policy", json!({ "agent_id": "agent.near", "policy": p }), 1).json();
        let start = num(&budget(&mut w)["balance"]);
        let spec = format!(r#"{{"evaluator_version":"0.1.0","template_id":"contacts-v1","p":"{}"}}"#, "x".repeat(1900));
        let day = w.now / 86400;
        let mut n = 0u64;
        'day: while w.now / 86400 == day {
            let first = n;
            for _ in 0..open {
                let mut a = with(with(args(&w, 1), "spec_json", json!(spec)), "deadline", json!(w.now + 600));
                a["max_attempts"] = json!(3);
                match create_with(&mut w, a).result {
                    Ok(_) => n += 1,
                    Err(_) => break 'day,
                }
            }
            w.now += 600;
            for id in first..n {
                refund(&mut w, id).json();
            }
        }
        let b = budget(&mut w);
        let gone = start - num(&b["balance"]);
        println!("max_open_jobs {open}: {n} jobs, {:.3} NEAR gone from the budget; the hub counted {} yocto against a 2 NEAR daily cap",
            gone as f64 / NEAR as f64, b["spent_today"]);
        assert!(gone <= 2 * NEAR, "the daily cap must bound everything that leaves the budget, not only payments");
        check(&mut w, ONE);
    }
}

/// The report after a job's creation never arrives, or arrives after the refund. The money must come home.
#[test]
fn r2_lost_or_late_creation_report() {
    for (late, direct) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut w = setup();
        let before = num(&budget(&mut w)["balance"]);
        let a = args(&w, NEAR);
        if late {
            w.send("agent.near", HUB, "create_job", json!({ "args": a }), 0, 100);
            while !w.accounts.contains_key(&job_id(0)) {
                assert!(w.step());
            }
        } else {
            w.faults.push(Fault { receiver: HUB.into(), what: "on_job_created".into() });
            assert!(create_with(&mut w, a).result.is_err());
        }
        assert_eq!((phase(&mut w, 0).as_str(), status(&mut w, 0).as_str()), ("Creating", "Open"));
        if !late {
            assert!(refund(&mut w, 0).err().contains("no refund condition holds"), "not before the deadline");
        }
        w.now += 3600;
        if late {
            w.shuffle = Some(7);
        }
        let to = if direct { job_id(0) } else { HUB.to_string() };
        let (m, a) = if direct { ("refund", json!({})) } else { ("refund_job", json!({ "job_id": 0 })) };
        let _ = w.call("evil.near", &to, m, a.clone(), 0);
        w.shuffle = None;
        if phase(&mut w, 0) != "Refunded" {
            w.call("evil.near", &to, m, a, 0).json();
        }
        assert_eq!((phase(&mut w, 0).as_str(), status(&mut w, 0).as_str()), ("Refunded", "Refunded"));
        let b = budget(&mut w);
        assert_eq!(b["open_jobs"], json!(0));
        assert!(before - num(&b["balance"]) < NEAR / 20, "only the job's storage is spent");
        assert!(refund(&mut w, 0).err().contains("job not active"), "and only once");
        check(&mut w, ONE);
    }
}

/// The payment or refund went through, or bounced, and the job's own callback never runs. Known and
/// accepted: it needs that callback to use ten times today's gas. If the money had already arrived, only the
/// label is wrong. If the transfer had also failed, the money stays in the job account.
#[test]
fn r3_lost_payment_callbacks() {
    for (bounced, m) in [(false, "on_paid"), (true, "on_paid"), (false, "on_refunded"), (true, "on_refunded")] {
        let mut w = setup();
        create(&mut w, NEAR);
        if m == "on_paid" {
            submit(&mut w, 0, 'a').json();
            verdict(&mut w, 0, 1, 'a', "PASS").json();
        } else {
            w.now += 3600;
        }
        if bounced {
            w.faults.push(if m == "on_paid" { Fault { receiver: "provider.near".into(), what: "transfer".into() } } else { Fault { receiver: HUB.into(), what: "job_refunded".into() } });
        }
        w.faults.push(Fault { receiver: job_id(0), what: m.into() });
        let _ = w.call("evil.near", &job_id(0), if m == "on_paid" { "claim" } else { "refund" }, json!({}), 0);
        let again = w.call("evil.near", &job_id(0), if m == "on_paid" { "claim" } else { "refund" }, json!({}), 0);
        println!("{m} lost, transfer {}: status {}, job account {:.3} NEAR, again: {}", if bounced { "bounced" } else { "arrived" }, status(&mut w, 0),
            w.accounts[&job_id(0)].balance as f64 / NEAR as f64, again.err().chars().take(90).collect::<String>());
    }
}
#[test]
fn r4_job_name_taken_before_the_lock() {
    let mut w = setup();
    w.account(&job_id(0), 5 * NEAR);
    let before = num(&budget(&mut w)["balance"]);
    let a = args(&w, NEAR);
    assert!(create_with(&mut w, a).json().is_null());
    assert!(before - num(&budget(&mut w)["balance"]) < NEAR / 100);
    assert_eq!(phase(&mut w, 0), "NotCreated");
    let r = w.call(&job_id(0), HUB, "job_refunded", json!({ "job_id": 0 }), NEAR);
    assert!(r.err().contains("job not active"));
    assert_eq!(create(&mut w, NEAR), 1);
}
