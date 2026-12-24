"""Agents, API and evaluator end to end against the REAL compiled v1 contracts.
What the stand-in in fake_contract.py assumes is checked here for real: method names,
argument shapes, return values, statuses, amounts and gas."""
import random
import sys
from pathlib import Path

import pytest
from fastapi.testclient import TestClient

sys.path.insert(0, str(Path(__file__).parent))
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "scripts"))
from fake_contract import BUYER, CONTRACT, EVALUATOR, NEAR, OWNER, PROVIDER  # noqa: E402
from new_agent_key import ROLES  # noqa: E402  (the key scopes the owner really creates)
from real_contract import AVAILABLE, GUARDIAN, STRANGER, RealAgentChain, RealContracts, RealStranger  # noqa: E402
from test_buyer import INPUT, Clock, fc_key, policy, provider_does_work  # noqa: E402
from test_provider import Scripted  # noqa: E402

import attack_gallery as ag  # noqa: E402
import v1_drills  # noqa: E402
from kavren_agents.buyer import BuyerAgent  # noqa: E402
from kavren_agents.common import ApiClient, provider_refs  # noqa: E402
from kavren_agents.mcp_server import BuyerTools  # noqa: E402
from kavren_agents.provider import ProviderAgent  # noqa: E402
from kavren_api.chain import job_account  # noqa: E402
from kavren_api.config import Settings  # noqa: E402
from kavren_api.db import make_engine  # noqa: E402
from kavren_api.main import create_app  # noqa: E402
from kavren_api.service import Service  # noqa: E402
from kavren_api.storage import LocalStorage  # noqa: E402

pytestmark = pytest.mark.skipif(not AVAILABLE, reason="needs KAVREN_V1_WASM and KAVREN_V1_SIM (see real_contract.py)")
PRICE = 240 * 10**21


@pytest.fixture
def w(tmp_path):
    clock = Clock()
    clock.t = Clock.t
    c = RealContracts(clock)
    s = Settings(database_url=f"sqlite:///{tmp_path}/db.sqlite", storage_dir=str(tmp_path / "files"),
                 contract_id=CONTRACT, rpc_url="unused", evaluator_account_id=EVALUATOR,
                 evaluator_fc_private_key="", auth_recipient="kavren-api", file_retention_days=7)
    svc = Service(s, make_engine(s.database_url), LocalStorage(s.storage_dir), c, clock, random.Random(11))
    http = TestClient(create_app(svc))
    buyer_api = ApiClient("unused", BUYER, fc_key(c, BUYER), http=http)
    prov_api = ApiClient("unused", PROVIDER, fc_key(c, PROVIDER), http=http)
    buyer_api.sleep = prov_api.sleep = lambda s: None
    c.send(OWNER, "fund_budget", {"agent_id": BUYER, "policy": policy()}, deposit=5 * NEAR)
    agent = BuyerAgent(BUYER, OWNER, RealAgentChain(c, BUYER, ROLES["buyer-agent"][2]), buyer_api,
                       tmp_path / "inbox", tmp_path / "outbox", clock)

    def provider(planner=None, evaluators=(EVALUATOR,)):
        return ProviderAgent(PROVIDER, RealAgentChain(c, PROVIDER, ROLES["provider-agent"][2]), prov_api,
                             planner or Scripted(), list(evaluators), clock, state_dir=tmp_path / "provider-state")
    yield dict(clock=clock, contract=c, svc=svc, agent=agent, prov_api=prov_api, tmp=tmp_path, provider=provider)
    c.close()


def drop(w, name="job.csv"):
    (w["agent"].inbox / name).write_bytes(INPUT)
    return w["agent"].tick()


def budget(w):
    return w["contract"].view("get_budget", {"owner_id": OWNER, "agent_id": BUYER})


def test_hire_work_pass_pay_reveal_accept(w):
    c = w["contract"]
    jid = drop(w)[0]["job_id"]
    acct = job_account(jid, CONTRACT)
    assert c.balance(acct) > PRICE  # the money is in the job's own account
    p, before = w["provider"](), c.balance(PROVIDER)
    assert p.tick()[0]["action"] == "submitted"
    assert w["svc"].process_pending()[0]["state"] == "sent"
    assert c.get_job(jid)["status"] == "Passed" and c.get_job_ref(jid)["phase"] == "Passed"
    ev = p.tick()
    assert ev[0]["action"] == "paid" and c.balance(PROVIDER) == before + PRICE
    assert c.get_job(jid)["status"] == "Paid" and p.tick() == [] and p.cursor == 1
    assert "revealed_tx" in w["svc"].reveal_finished()[0]
    assert c.get_job(jid)["canaries_revealed"] is True
    ev = w["agent"].tick()
    assert ev[0]["action"] == "accepted" and all(ev[0]["checks"].values())
    assert budget(w)["open_jobs"] == 0


def test_fail_retry_pass_with_the_same_agents(w):
    c = w["contract"]
    jid = drop(w)[0]["job_id"]
    provider_does_work(w_for_helper(w), jid, good=False)
    assert w["svc"].process_pending()[0]["verdict"] == "FAIL"
    assert c.get_job(jid)["status"] == "Open" and c.get_job(jid)["attempts_used"] == 1
    p = w["provider"]()
    assert p.tick()[0]["seq"] == 2
    w["svc"].process_pending()
    assert p.tick()[0]["action"] == "paid"
    assert w["agent"].tick()[0]["action"] == "accepted"


def w_for_helper(w):
    """provider_does_work calls `call_as`; give it that name on the real contracts."""
    c = w["contract"]
    c.call_as = lambda who, m, a: c.send(who, m, a)["value"]
    return w


def test_deadline_and_silent_evaluator_refunds(w):
    c = w["contract"]
    start = int(budget(w)["balance"])
    drop(w)
    w["clock"].t += 3600
    assert w["agent"].tick()[0]["action"] == "refunded"
    drop(w, "b.csv")
    w["provider"]().tick()
    w["clock"].t += 1800
    ev = w["agent"].tick()
    assert ev[0]["action"] == "refunded" and "evaluator" in ev[0]["reason"]
    assert [c.get_job(i)["status"] for i in (0, 1)] == ["Refunded", "Refunded"]
    lost = start - int(budget(w)["balance"])
    assert 0 < lost < NEAR // 10  # storage only
    assert int(budget(w)["open_jobs"]) == 0


def test_a_job_that_cannot_be_created_costs_nothing_and_is_retried_once(w):
    c = w["contract"]
    start = int(budget(w)["balance"])
    c.fault(job_account(0, CONTRACT), "new")
    ev = drop(w)
    assert ev[0]["action"] == "wait" and "back in the budget" in ev[0]["reason"]
    assert start - int(budget(w)["balance"]) < NEAR // 100
    assert (w["agent"].inbox / "job.csv").exists()
    ev = w["agent"].tick()
    assert ev[0]["action"] == "hired" and ev[0]["job_id"] == 1  # number 0 was used up
    p = w["provider"]()
    assert p.tick()[0]["job_id"] == 1  # the provider isn't confused by the gap


def test_a_lost_pass_report_is_repaired_by_the_evaluator(w):
    c = w["contract"]
    jid = drop(w)[0]["job_id"]
    p = w["provider"]()
    p.tick()
    c.fault(CONTRACT, "on_status")
    r = w["svc"].process_pending()[0]
    assert r["state"] == "evaluated" and "error" in r  # the call reported a failure...
    assert c.get_job(jid)["status"] == "Passed" and c.get_job_ref(jid)["phase"] == "Active"  # ...but the PASS landed
    assert p.tick()[0]["action"] == "paid"  # and the provider doesn't wait for the repair
    assert w["svc"].process_pending()[0]["state"] == "sent"
    assert budget(w)["open_jobs"] == 1
    assert "revealed_tx" in w["svc"].reveal_finished()[0]
    assert budget(w)["open_jobs"] == 0 and c.get_job_ref(jid)["phase"] == "Passed"


def test_a_bounced_refund_is_repeated(w):
    drop(w)
    w["clock"].t += 3600
    w["contract"].fault(CONTRACT, "job_refunded")
    assert w["agent"].tick()[0]["action"] == "refund_failed"
    assert w["agent"].tick()[0]["action"] == "refunded"


def test_the_quoted_job_fee_is_what_the_contract_charges(w):
    """Found on testnet: the tools quoted the price only, and the agent couldn't explain the rest."""
    from kavren_api.chain import job_fee
    from kavren_core.templates import get_template
    spec = get_template("contacts-v1").build_spec().canonical().decode()
    fee = job_fee(OWNER, BUYER, PROVIDER, EVALUATOR, "contacts-v1", spec, 3)
    charged = []
    for name in ("a.csv", "b.csv"):
        before = int(budget(w)["balance"])
        assert drop(w, name)[0]["action"] == "hired"
        charged.append(before - int(budget(w)["balance"]) - PRICE)
    assert charged[1] == fee  # exact
    assert 0 < charged[0] - fee < 10**21  # the provider's first job also creates its counter


def test_the_provider_refuses_an_evaluator_it_does_not_know(w):
    c = w["contract"]
    c.send(OWNER, "update_policy", {"agent_id": BUYER, "policy": policy(evaluator_id=STRANGER)}, deposit=1)
    ev = drop(w)
    assert ev[0]["action"] == "skip" and "judges as" in ev[0]["reason"]  # an honest buyer never opens such a job
    a = {"owner_id": OWNER, "provider_id": PROVIDER, "amount": str(PRICE), "template_id": "contacts-v1",
         "spec_json": '{"template_id":"contacts-v1","evaluator_version":"0.1.0"}', "draft_id": "d", "input_hash": "1" * 64,
         "work_hash": "2" * 64, "canary_commitment": "3" * 64, "deadline": w["clock"].t + 3600, "max_attempts": 1}
    c.send(BUYER, "create_job", {"args": a})
    planner = Scripted()
    ev = w["provider"](planner).tick()
    assert ev[0]["action"] == "refused" and STRANGER in ev[0]["reason"] and planner.calls == []


def test_daily_cap_and_the_stop_switch_reach_the_agent(w):
    c = w["contract"]
    c.send(OWNER, "update_policy", {"agent_id": BUYER, "policy": policy(max_per_job=str(PRICE), max_per_day=str(PRICE + 25 * 10**21))}, deposit=1)
    assert drop(w)[0]["action"] == "hired"
    t = BuyerTools(w["agent"], "https://x")
    assert t.budget()["spent_today_near"].startswith("0.264")  # the payment and the job's storage
    assert "daily spending cap" in t.quote(csv_text=INPUT.decode())["reason"]
    w["clock"].t += 86400
    assert t.quote(csv_text=INPUT.decode())["can_hire_now"] is True
    c.send(OWNER, "update_policy", {"agent_id": BUYER, "policy": policy(max_per_job=str(PRICE), max_per_day=str(PRICE))}, deposit=1)
    assert "storage fee are over" in t.quote(csv_text=INPUT.decode())["reason"]  # never fits: say so instead of waiting for ever
    c.send(OWNER, "update_policy", {"agent_id": BUYER, "policy": policy()}, deposit=1)
    c.send(GUARDIAN, "stop_new_jobs", {}, deposit=1)
    assert "stopped taking new jobs" in t.quote(csv_text=INPUT.decode())["reason"]


def test_provider_sees_jobs_beyond_the_first_hundred(w):
    """The earlier provider read only its first 50 jobs."""
    c = w["contract"]
    c.send(OWNER, "fund_budget", {"agent_id": BUYER, "policy": policy(max_open_jobs=100, max_per_day=str(90 * NEAR))}, deposit=20 * NEAR)
    a = {"owner_id": OWNER, "provider_id": PROVIDER, "amount": "1", "template_id": "contacts-v1",
         "spec_json": '{"template_id":"contacts-v1","evaluator_version":"0.1.0"}', "draft_id": "d", "input_hash": "1" * 64,
         "work_hash": "2" * 64, "canary_commitment": "3" * 64, "deadline": w["clock"].t + 600, "max_attempts": 1}
    for start in (0, 60):
        for _ in range(60):
            c.send(BUYER, "create_job", {"args": dict(a, deadline=w["clock"].t + 600)})
        w["clock"].t += 600
        for i in range(start, start + 60):
            c.send(STRANGER, "refund_job", {"job_id": i})
    assert len(provider_refs(RealAgentChain(c, PROVIDER), PROVIDER)) == 120
    assert drop(w)[0]["job_id"] == 120
    p = w["provider"]()
    assert p.tick()[0] ["job_id"] == 120 and p.cursor == 120


def gallery(w, stranger=False, wait=None):
    c = w["contract"]
    scoped = lambda acct, role: RealAgentChain(c, acct, ROLES[role][2])  # noqa: E731
    return ag.Gallery(owner_id=OWNER, buyer_id=BUYER, buyer_chain=scoped(BUYER, "buyer-agent"), buyer_api=w["agent"].api,
                      provider_id=PROVIDER, provider_chain=scoped(PROVIDER, "provider-agent"), provider_api=w["prov_api"],
                      evaluator_chain=scoped(EVALUATOR, "evaluator"), wait=wait or w["svc"].process_pending, clock=w["clock"],
                      log=lambda s: None, balance=c.balance, stranger=RealStranger(c) if stranger else None)


def test_the_original_attack_gallery_holds_against_the_real_contracts(w):
    c, before = w["contract"], w["contract"].balance(PROVIDER)
    g = gallery(w)
    bad = [(r.title, r.expected, r.actual) for r in g.run() if not r.ok]
    assert not bad, bad
    assert len(g.results) == 21 and g.money["paid_to_provider"] == 0
    assert c.balance(PROVIDER) == before


def test_the_full_gallery_with_a_stranger_and_a_passed_job(w, tmp_path):
    c, before = w["contract"], w["contract"].balance(PROVIDER)
    start = int(budget(w)["balance"])
    g = gallery(w, stranger=True)
    bad = [(r.title, r.expected, r.actual) for r in g.run() if not r.ok]
    assert not bad, bad
    assert len(g.results) == 39 and sum("tranger" in r.title for r in g.results) == 13
    assert g.money["paid_to_provider"] == 0 and c.balance(PROVIDER) == before + PRICE  # the honest job only
    assert start - int(budget(w)["balance"]) < PRICE + NEAR // 10
    # the live report once showed a negative gas bill: the provider's pay was counted as a refund of fees
    gas = ag.gas_paid({BUYER: 100, PROVIDER: 100}, {BUYER: 97, PROVIDER: 95 + g.earned}, PROVIDER, g.earned)
    assert g.earned == PRICE and gas["total"] == 8
    ag.write_report(tmp_path / "A.md", g, "now", CONTRACT, None)
    assert "39 of 39 outcomes matched" in (tmp_path / "A.md").read_text()


def test_a_successful_attack_would_be_reported_as_a_miss(w):
    g = gallery(w, stranger=True)
    job_id, *_ = g._open_job()
    r = g._expect_rejected("harmless call", "Contract", g.stranger, STRANGER, "sync_job", {"job_id": job_id}, "refused", job_id)
    assert r.ok is False and "UNEXPECTEDLY SUCCEEDED" in r.actual


def test_retry_drill_with_the_provider_agent(w):
    p, started = w["provider"](), []

    def wait():
        w["clock"].t += 15
        if started:
            p.tick()
        w["svc"].process_pending()
    out = v1_drills.retry(gallery(w, wait=wait), say=lambda s: started.append(1) if "START" in s else None)
    assert out["result"] == "OK" and out["verdicts"] == ["FAIL", "PASS"], out


def test_timeout_drill(w):
    def wait():
        w["clock"].t += 60  # and the evaluator never runs
    out = v1_drills.timeout(gallery(w, wait=wait), say=lambda s: None)
    assert out["result"] == "OK" and out["returned_near"] == 0.24, out


def test_deletion_drill(w):
    from dataclasses import replace

    from kavren_api import backup
    from kavren_api.worker import run_once
    jid = drop(w)[0]["job_id"]
    w["provider"]().tick()
    run_once(w["svc"])
    data = w["tmp"]
    backup.create(w["svc"].settings, data / "backups")
    assert v1_drills.private_files(data)["files"]
    w["svc"].settings = replace(w["svc"].settings, file_retention_days=0)  # what serve-delete-now does

    def wait():
        w["clock"].t += 15
        run_once(w["svc"])
    get = lambda u: w["agent"].api.request("GET", u).status_code  # noqa: E731
    out = v1_drills.deletion(data, get, [jid], wait)
    assert out["result"] == "OK" and out["api_answers"] == {jid: 410}, out
    # files counted before the restart still count, even if they're gone when the drill looks again
    had = {"files": ["a", "b"], "backups": {"x": 2}}
    assert v1_drills.deletion(data, get, [jid], wait, tries=1, before=had)["result"] == "OK"
    # and the check itself isn't a rubber stamp: with nothing to delete it says so
    assert v1_drills.deletion(data, get, [jid], wait, tries=1)["result"] == "PROBLEM"
