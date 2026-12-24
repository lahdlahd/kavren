//! Every path a job can take, and every rule that should refuse a call.
mod common;
use common::*;
use kavren_v1_sim_tests::*;
use serde_json::{json, Value};

macro_rules! refused {
    ($tx:expr, $msg:expr) => {{
        let e = $tx.err();
        assert!(e.contains($msg), "expected \"{}\", got: {e}", $msg);
    }};
}

#[test]
fn pass_pays_the_provider_once_and_only_the_provider() {
    let mut w = setup();
    let id = create(&mut w, NEAR);
    assert_eq!(phase(&mut w, id), "Active");
    assert!(bal(&w, &job_id(id)) > NEAR);
    check(&mut w, ONE);

    assert_eq!(submit(&mut w, id, 'a').json(), json!(1));
    assert_eq!(verdict(&mut w, id, 1, 'a', "PASS").json(), json!("Passed"));
    assert_eq!(phase(&mut w, id), "Passed");
    assert_eq!(budget(&mut w)["open_jobs"], 0);
    check(&mut w, ONE);

    let (p, e) = (bal(&w, "provider.near"), bal(&w, "evil.near"));
    // a stranger triggers the payment; the provider gets it
    assert_eq!(w.call("evil.near", &job_id(id), "claim", json!({}), 0).json(), json!(true));
    assert_eq!(bal(&w, "provider.near"), p + NEAR);
    assert_eq!(bal(&w, "evil.near"), e);
    assert_eq!(status(&mut w, id), "Paid");
    refused!(claim(&mut w, id), "nothing to claim");
    reveal(&mut w, id).json();
    refused!(reveal(&mut w, id), "already revealed");
    assert_eq!(bal(&w, "provider.near"), p + NEAR);
    check(&mut w, ONE);
}

#[test]
fn fail_then_retry_then_pass() {
    let mut w = setup();
    let id = create(&mut w, NEAR);
    submit(&mut w, id, 'a').json();
    assert_eq!(verdict(&mut w, id, 1, 'a', "FAIL").json(), json!("Open"));
    refused!(claim(&mut w, id), "nothing to claim");
    refused!(refund(&mut w, id), "no refund condition holds");
    submit(&mut w, id, 'b').json();
    refused!(verdict(&mut w, id, 1, 'a', "PASS"), "stale or unknown submission seq");
    refused!(verdict(&mut w, id, 2, 'a', "PASS"), "output_hash does not match");
    verdict(&mut w, id, 2, 'b', "PASS").json();
    claim(&mut w, id).json();
    let j = w.view(&job_id(id), "get_job", json!({}));
    assert_eq!(j["verdicts"].as_array().unwrap().len(), 2);
    assert_eq!(j["attempts_used"], 1);
    check(&mut w, ONE);
}

#[test]
fn all_three_refunds_return_the_money_to_the_budget() {
    for path in ["deadline_passed", "attempts_exhausted", "evaluator_timeout"] {
        let mut w = setup();
        let id = create(&mut w, NEAR);
        let before = num(&budget(&mut w)["balance"]);
        refused!(refund(&mut w, id), "no refund condition holds");
        match path {
            "deadline_passed" => {
                w.now = T0 + 3599;
                refused!(refund(&mut w, id), "no refund condition holds");
                w.now = T0 + 3600;
                refused!(submit(&mut w, id, 'a'), "deadline passed");
            }
            "attempts_exhausted" => {
                for (s, c) in [(1, 'a'), (2, 'b')] {
                    submit(&mut w, id, c).json();
                    verdict(&mut w, id, s, c, "FAIL").json();
                }
                refused!(submit(&mut w, id, 'c'), "no attempts left");
            }
            _ => {
                submit(&mut w, id, 'a').json();
                w.now = T0 + 1799;
                refused!(refund(&mut w, id), "no refund condition holds");
                w.now = T0 + 1800;
                refused!(verdict(&mut w, id, 1, 'a', "PASS"), "evaluation window closed");
            }
        }
        let caller = bal(&w, "evil.near");
        let tx = refund(&mut w, id);
        assert_eq!(tx.json(), json!(true));
        assert!(tx.events().contains(path), "{}", tx.events());
        assert_eq!(bal(&w, "evil.near"), caller, "the caller gains nothing");
        assert_eq!(num(&budget(&mut w)["balance"]), before + NEAR);
        assert_eq!(status(&mut w, id), "Refunded");
        refused!(refund(&mut w, id), "job not active");
        refused!(w.call("evil.near", &job_id(id), "refund", json!({}), 0), "no refund condition holds");
        reveal(&mut w, id).json();
        check(&mut w, ONE);
    }
}

#[test]
fn a_late_verdict_inside_the_window_still_counts() {
    let mut w = setup();
    let id = create(&mut w, NEAR);
    w.now = T0 + 3599;
    submit(&mut w, id, 'a').json();
    w.now = T0 + 3599 + 1799;
    refused!(refund(&mut w, id), "no refund condition holds");
    verdict(&mut w, id, 1, 'a', "PASS").json();
    check(&mut w, ONE);
}

#[test]
fn only_the_named_parties_act_and_only_through_the_hub() {
    let mut w = setup();
    let id = create(&mut w, NEAR);
    let j = job_id(id);
    for who in ["evil.near", "agent.near", "owner.near", "evaluator.near", "provider2.near", "guardian.near"] {
        refused!(w.call(who, HUB, "submit_work", json!({ "job_id": id, "output_hash": h('a') }), 0), "only the job's provider");
    }
    // straight to the job account, claiming to be the provider or evaluator
    refused!(w.call_raw("evil.near", &j, "submit_work", borsh::to_vec(&("provider.near", h('a'))).unwrap()), "only through the hub");
    submit(&mut w, id, 'a').json();
    for who in ["evil.near", "provider.near", "agent.near", "owner.near", "guardian.near"] {
        refused!(w.call(who, HUB, "submit_verdict", verdict_args(id, 1, 'a', "PASS"), 0), "only the job's evaluator");
    }
    let direct = borsh::to_vec(&("evaluator.near", 1u32, h('a'), 0u8, h('e'))).unwrap(); // 0 = PASS
    refused!(w.call_raw("provider.near", &j, "submit_verdict", direct), "only through the hub");
    refused!(w.call_raw("evil.near", &j, "reveal_canaries", borsh::to_vec(&("evaluator.near", b"x".to_vec())).unwrap()), "only through the hub");
    refused!(w.call("evil.near", HUB, "reveal_canaries", json!({ "job_id": id, "blob": REVEAL }), 0), "only the job's evaluator");
    refused!(reveal(&mut w, id), "job not final");
    refused!(w.call("evil.near", HUB, "submit_work", json!({ "job_id": 99, "output_hash": h('a') }), 0), "no such job");
    assert_eq!(status(&mut w, id), "Submitted");
    check(&mut w, ONE);
}

#[test]
fn callbacks_and_internal_methods_are_closed_to_everyone() {
    let mut w = setup();
    let id = create(&mut w, NEAR);
    let j = job_id(id);
    for who in ["evil.near", "provider.near", "owner.near", "evaluator.near", "guardian.near"] {
        for (m, a) in [
            ("on_job_created", json!({ "job_id": id, "reserve": "1", "day": 0, "evaluator_id": "evil.near", "template_id": "x", "deadline": 1 })),
            ("on_status", json!({ "job_id": id })),
            ("on_budget_withdrawn", json!({ "owner_id": "owner.near", "agent_id": "agent.near", "amount": yocto(NEAR) })),
            ("new", json!({ "guardian": who, "job_code_hash": "11111111111111111111111111111111" })),
        ] {
            assert!(w.call(who, HUB, m, a, 0).result.is_err(), "{who} reached hub.{m}");
        }
        for (m, a) in [("on_paid", json!({})), ("on_refunded", json!({ "was": "Open", "reason": "x" })), ("new", json!({ "terms": {} }))] {
            assert!(w.call(who, &j, m, a, 0).result.is_err(), "{who} reached job.{m}");
        }
        refused!(w.call(who, HUB, "job_refunded", json!({ "job_id": id }), NEAR), "only the job's own account");
    }
    check(&mut w, ONE);
}

/// Anyone can run the published job code on their own account. It must not be able to
/// pretend to be one of the hub's jobs.
#[test]
fn a_fake_job_account_cannot_touch_the_hub() {
    let mut w = setup();
    let id = create(&mut w, NEAR);
    let code = *w.codes.iter().find(|(_, c)| c.code() == job_wasm().as_slice()).unwrap().0;
    w.account("j0.evil.near", 10 * NEAR);
    w.accounts.get_mut("j0.evil.near").unwrap().code = Some(code);
    // JobTerms, field by field
    let terms = borsh::to_vec(&(
        (0u64, "owner.near", "agent.near", "evil.near", "evil.near", NEAR, "contacts-v1", SPEC),
        ("d", h('1'), h('2'), h('3'), T0, T0, 1u8, 1u64),
    ))
    .unwrap();
    refused!(w.call_raw("owner.near", "j0.evil.near", "new", terms.clone()), "only the hub that owns this name");
    w.call_raw("evil.near", "j0.evil.near", "new", terms).json();
    // its "hub" is evil.near, which has no contract: the refund goes nowhere and bounces
    assert_eq!(w.call("evil.near", "j0.evil.near", "refund", json!({}), 0).json(), json!(false));
    assert_eq!(phase(&mut w, id), "Active");
    check(&mut w, ONE);
}

#[test]
fn policy_is_enforced_on_every_job() {
    let mut w = setup();
    let a = args(&w, NEAR);
    let cases: Vec<(Value, &str)> = vec![
        (with(a.clone(), "amount", json!(yocto(2 * NEAR + 1))), "amount exceeds max_per_job"),
        (with(a.clone(), "amount", json!("0")), "amount must be > 0"),
        (with(a.clone(), "template_id", json!("other-v1")), "template not allowed by policy"),
        (with(a.clone(), "provider_id", json!("evil.near")), "provider not allowed by policy"),
        (with(a.clone(), "owner_id", json!("owner2.near")), "no budget for this owner and agent"),
        (with(a.clone(), "deadline", json!(T0 + 599)), "deadline too soon"),
        (with(a.clone(), "deadline", json!(T0 + 7 * 24 * 3600 + 1)), "deadline too far"),
        (with(a.clone(), "max_attempts", json!(4)), "max_attempts out of range"),
        (with(a.clone(), "max_attempts", json!(0)), "max_attempts out of range"),
        (with(a.clone(), "work_hash", json!("XYZ")), "hashes must be 64 lowercase hex"),
        (with(a.clone(), "draft_id", json!("")), "bad draft_id"),
        (with(a.clone(), "spec_json", json!("not json")), "spec_json is not valid JSON"),
        (with(a.clone(), "spec_json", json!(r#"{"template_id":"x","evaluator_version":"1"}"#)), "spec template_id does not match"),
        (with(a.clone(), "spec_json", json!(" ".repeat(2049))), "spec_json size out of range"),
    ];
    for (x, msg) in cases {
        refused!(create_with(&mut w, x), msg);
    }
    refused!(w.call("evil.near", HUB, "create_job", json!({ "args": a.clone() }), 0), "no budget");
    refused!(w.call("owner.near", HUB, "create_job", json!({ "args": a.clone() }), 0), "no budget");
    for _ in 0..3 {
        create(&mut w, NEAR);
    }
    refused!(create_with(&mut w, a.clone()), "max_open_jobs reached");
    w.call("owner.near", HUB, "revoke_agent", json!({ "agent_id": "agent.near" }), 1).json();
    refused!(create_with(&mut w, a.clone()), "agent revoked");
    check(&mut w, ONE);

    let mut w = setup();
    w.now = T0 + 30 * 24 * 3600;
    let a = args(&w, NEAR);
    refused!(create_with(&mut w, a), "budget expired");
}

#[test]
fn daily_cap_survives_refunds_and_resets_next_day() {
    let mut w = setup();
    let first = create(&mut w, NEAR);
    let one = num(&budget(&mut w)["spent_today"]); // the payment and the job's storage
    assert!(one > NEAR && one < NEAR + NEAR / 20);
    assert_eq!(one, 10 * NEAR - budget_fee() - num(&budget(&mut w)["balance"]), "the cap counts exactly what left the budget");
    create(&mut w, NEAR);
    let two = num(&budget(&mut w)["spent_today"]);
    let p = with(policy(), "max_per_day", json!(yocto(two)));
    w.call("owner.near", HUB, "update_policy", json!({ "agent_id": "agent.near", "policy": p }), 1).json();
    let a = args(&w, 1);
    refused!(create_with(&mut w, a), "max_per_day reached");
    w.now += 3600;
    refund(&mut w, first).json();
    let a = args(&w, 1);
    refused!(create_with(&mut w, a), "max_per_day reached");
    w.now = (T0 / 86400 + 1) * 86400;
    create(&mut w, NEAR);
    let today = num(&budget(&mut w)["spent_today"]);
    assert!(today > NEAR && today < two);
    check(&mut w, ONE);
}

fn budget_fee() -> u128 {
    3_000 * BYTE
}

#[test]
fn bad_policies_are_refused() {
    let mut w = bare();
    for (k, v, msg) in [
        ("max_per_job", json!(yocto(5 * NEAR + 1)), "max_per_job out of range"),
        ("max_per_day", json!("1"), "max_per_day below max_per_job"),
        ("max_open_jobs", json!(0), "max_open_jobs out of range"),
        ("allowed_templates", json!([]), "allowed_templates must list"),
        ("allowed_templates", json!(["Bad Name"]), "bad template id"),
        ("allowed_providers", json!([]), "allowed_providers must list"),
        ("allowed_providers", json!(["agent.near"]), "provider must be a different account"),
        ("allowed_providers", json!(["owner.near"]), "provider must be a different account"),
        ("allowed_providers", json!(["evaluator.near"]), "provider cannot be the evaluator"),
        ("evaluator_id", json!("owner.near"), "evaluator must be a different account"),
        ("evaluator_id", json!("agent.near"), "evaluator must be a different account"),
        ("max_deadline_secs", json!(7 * 24 * 3600 + 1), "max_deadline_secs out of range"),
        ("max_attempts", json!(6), "max_attempts out of range"),
        ("expires_at", json!(T0), "policy already expired"),
    ] {
        refused!(fund(&mut w, "owner.near", "agent.near", with(policy(), k, v), NEAR), msg);
    }
    refused!(fund(&mut w, "owner.near", "owner.near", policy(), NEAR), "agent must differ from owner");
    refused!(fund(&mut w, "owner.near", "agent.near", policy(), 1), "deposit does not cover storage");
    assert_eq!(bal(&w, "owner.near"), 200 * NEAR, "refused deposits come back");
}

#[test]
fn owner_reaches_only_unlocked_money() {
    let mut w = setup();
    create(&mut w, 2 * NEAR);
    let free = num(&budget(&mut w)["balance"]);
    let wd = |n: u128| json!({ "agent_id": "agent.near", "amount": yocto(n) });
    refused!(w.call("owner.near", HUB, "withdraw_budget", wd(free + 1), 1), "insufficient unlocked budget");
    refused!(w.call("owner.near", HUB, "withdraw_budget", wd(free), 0), "1 yoctoNEAR");
    refused!(w.call("agent.near", HUB, "withdraw_budget", wd(1), 1), "no budget");
    let o = bal(&w, "owner.near");
    assert_eq!(w.call("owner.near", HUB, "withdraw_budget", wd(free), 1).json(), json!(true));
    assert_eq!(bal(&w, "owner.near"), o + free - 1);
    check(&mut w, ONE);
}

#[test]
fn the_protocol_never_holds_more_than_its_limit() {
    let mut w = setup();
    let room = 100 * NEAR - num(&w.view(HUB, "get_totals", json!({}))["budgets"]);
    refused!(fund(&mut w, "owner.near", "agent.near", policy(), room + 1), "protocol limit reached");
    fund(&mut w, "owner.near", "agent.near", policy(), room).json();
    let id = create(&mut w, NEAR); // moves money into escrow: still counted
    let left = 100 * NEAR - num(&w.view(HUB, "get_totals", json!({}))["budgets"]) - NEAR;
    refused!(fund(&mut w, "owner.near", "agent.near", policy(), left + 1), "protocol limit reached");
    submit(&mut w, id, 'a').json();
    verdict(&mut w, id, 1, 'a', "PASS").json(); // released money is the provider's: no longer counted
    fund(&mut w, "owner.near", "agent.near", policy(), NEAR).json();
    check(&mut w, ONE);
}

#[test]
fn the_guardian_can_only_stop_new_work_and_only_once() {
    let mut w = setup();
    let id = create(&mut w, NEAR);
    let id2 = create(&mut w, NEAR);
    submit(&mut w, id, 'a').json();
    for who in ["owner.near", "evil.near", "evaluator.near", HUB] {
        refused!(w.call(who, HUB, "stop_new_jobs", json!({}), 1), "only the guardian");
    }
    refused!(w.call("guardian.near", HUB, "stop_new_jobs", json!({}), 0), "1 yoctoNEAR");
    w.call("guardian.near", HUB, "stop_new_jobs", json!({}), 1).json();
    refused!(w.call("guardian.near", HUB, "stop_new_jobs", json!({}), 1), "already stopped");
    let a = args(&w, NEAR);
    refused!(create_with(&mut w, a), "new jobs are stopped");
    refused!(fund(&mut w, "owner.near", "agent.near", policy(), NEAR), "new jobs are stopped");
    // everything already running finishes, and owners get their money out
    verdict(&mut w, id, 1, 'a', "PASS").json();
    claim(&mut w, id).json();
    w.now += 3600;
    refund(&mut w, id2).json();
    let free = budget(&mut w)["balance"].clone();
    assert_eq!(w.call("owner.near", HUB, "withdraw_budget", json!({ "agent_id": "agent.near", "amount": free }), 1).json(), json!(true));
    check(&mut w, ONE);
}

#[test]
fn a_new_evaluator_cannot_judge_an_old_job() {
    let mut w = setup();
    let old = create(&mut w, NEAR);
    let p = with(policy(), "evaluator_id", json!("evil.near"));
    w.call("owner.near", HUB, "update_policy", json!({ "agent_id": "agent.near", "policy": p }), 1).json();
    submit(&mut w, old, 'a').json();
    refused!(w.call("evil.near", HUB, "submit_verdict", verdict_args(old, 1, 'a', "PASS"), 0), "only the job's evaluator");
    verdict(&mut w, old, 1, 'a', "PASS").json();
    let new = create(&mut w, NEAR);
    assert_eq!(w.view(&job_id(new), "get_job", json!({}))["evaluator_id"], "evil.near");
}

#[test]
fn unwanted_deposits_are_refused() {
    let mut w = setup();
    let id = create(&mut w, NEAR);
    for (who, m, a) in [
        ("provider.near", "submit_work", json!({ "job_id": id, "output_hash": h('a') })),
        ("evil.near", "refund_job", json!({ "job_id": id })),
        ("evil.near", "claim", json!({ "job_id": id })),
        ("evil.near", "sync_job", json!({ "job_id": id })),
    ] {
        refused!(w.call(who, HUB, m, a, 1), "doesn't accept deposit");
    }
    check(&mut w, ONE);
}

#[test]
fn the_job_view_keeps_the_fields_the_site_and_agents_read() {
    let mut w = setup();
    let id = create(&mut w, NEAR);
    let j = w.view(&job_id(id), "get_job", json!({}));
    for k in [
        "job_id", "owner_id", "buyer_agent", "provider_id", "evaluator_id", "amount", "template_id", "spec_json", "draft_id", "input_hash",
        "work_hash", "canary_commitment", "created_at", "deadline", "max_attempts", "attempts_used", "eval_window_secs", "submission_seq",
        "current_output_hash", "submitted_at", "status", "verdicts", "canaries_revealed",
    ] {
        assert!(j.get(k).is_some(), "missing {k}: {j}");
    }
    let l = w.view(HUB, "get_jobs_for_provider", json!({ "provider_id": "provider.near" }));
    assert_eq!(l[0]["account_id"], job_id(id));
    assert_eq!(w.view(HUB, "get_jobs_for_provider", json!({ "provider_id": "provider.near", "from_index": 1 })), json!([]));
}

/// Between deploying and initialising, nobody else can take over the hub.
#[test]
fn only_the_hub_account_can_initialise_it() {
    let mut w = World::new(T0);
    w.account(HUB, 4 * NEAR);
    w.account("evil.near", NEAR);
    let hub = w.publish(hub_wasm());
    w.deploy(HUB, hub);
    let a = json!({ "guardian": "evil.near", "job_code_hash": "11111111111111111111111111111111" });
    refused!(w.call("evil.near", HUB, "new", a.clone(), 0), "Method new is private");
    w.call(HUB, HUB, "new", a.clone(), 0).json();
    refused!(w.call(HUB, HUB, "new", a, 0), "already been initialized");
}

/// An attacker's contract can call our callbacks with a promise result of its choosing.
#[test]
fn forged_callback_results_are_refused() {
    let mut w = setup();
    let open = create(&mut w, NEAR);
    let passed = create(&mut w, NEAR);
    submit(&mut w, passed, 'a').json();
    verdict(&mut w, passed, 1, 'a', "PASS").json();
    for outcome in [Ok("\"Passed\""), Ok(""), Err(())] {
        for (id, to) in [(open, HUB.to_string()), (passed, HUB.to_string()), (open, job_id(open)), (passed, job_id(passed))] {
            for (m, a) in [
                ("on_status", json!({ "job_id": id })),
                ("on_job_created", json!({ "job_id": id, "reserve": yocto(NEAR), "day": T0 / 86400, "evaluator_id": "evil.near", "template_id": "x", "deadline": 1 })),
                ("on_budget_withdrawn", json!({ "owner_id": "owner.near", "agent_id": "agent.near", "amount": yocto(NEAR) })),
                ("on_paid", json!({})),
                ("on_refunded", json!({ "was": "Open", "reason": "x" })),
            ] {
                let e = w.call_as_callback("evil.near", &to, m, a, outcome).err();
                assert!(e.contains("is private") || e.contains("MethodNotFound"), "{to}.{m}: {e}");
            }
        }
    }
    assert_eq!((phase(&mut w, open).as_str(), status(&mut w, passed).as_str()), ("Active", "Passed"));
    check(&mut w, ONE);
}

/// The job code always returns its exact escrow. The hub doesn't rely on that.
#[test]
fn a_refund_of_the_wrong_amount_is_refused() {
    let mut w = setup();
    let id = create(&mut w, NEAR);
    for n in [0, 1, NEAR - 1, NEAR + 1] {
        w.accounts.get_mut(&job_id(id)).unwrap().balance += n;
        refused!(w.call(&job_id(id), HUB, "job_refunded", json!({ "job_id": id }), n), "refund must equal the escrow");
        w.accounts.get_mut(&job_id(id)).unwrap().balance -= n;
    }
    let other = create(&mut w, NEAR);
    refused!(w.call(&job_id(id), HUB, "job_refunded", json!({ "job_id": other }), NEAR), "only the job's own account");
    check(&mut w, ONE);
}

#[test]
fn a_reveal_must_open_the_commitment() {
    let mut w = setup();
    let id = create(&mut w, NEAR);
    submit(&mut w, id, 'a').json();
    verdict(&mut w, id, 1, 'a', "PASS").json();
    let blob = |b: &str| json!({ "job_id": id, "blob": b });
    refused!(w.call("evaluator.near", HUB, "reveal_canaries", blob("e30="), 0), "reveal does not match commitment");
    refused!(w.call("evaluator.near", HUB, "reveal_canaries", blob(&"AAAA".repeat(5462)), 0), "reveal too large");
    reveal(&mut w, id).json();
}
