import base64
import json

import httpx
import pytest

from kavren_api.chain import DEFAULT_TESTNET_RPCS, ChainError, NearChain, rpc_list


def ok_view(value):
    raw = list(json.dumps(value).encode())
    return httpx.Response(200, json={"jsonrpc": "2.0", "id": "kavren", "result": {"result": raw}})


def test_rate_limited_provider_fails_over_to_the_next():
    hits = []

    def handler(req):
        hits.append(str(req.url))
        if "fastnear" in str(req.url):
            return httpx.Response(429, text="Too Many Requests")
        return ok_view({"job_id": 0})

    slept = []
    c = NearChain("", "kavren.testnet", http=httpx.Client(transport=httpx.MockTransport(handler)), sleep=slept.append)
    assert c.get_job(0) == {"job_id": 0}
    assert any("drpc" in h for h in hits) and slept  # rotated after backing off


def test_gives_a_clear_error_when_every_provider_fails():
    c = NearChain("https://a.example,https://b.example", "k",
                  http=httpx.Client(transport=httpx.MockTransport(lambda r: httpx.Response(503))), sleep=lambda s: None)
    with pytest.raises(ChainError, match="all RPC providers failed"):
        c.get_job(0)


def test_network_errors_also_fail_over():
    calls = {"n": 0}

    def handler(req):
        calls["n"] += 1
        if calls["n"] == 1:
            raise httpx.ConnectError("boom")
        return ok_view(None)

    c = NearChain("https://a.example,https://b.example", "k", http=httpx.Client(transport=httpx.MockTransport(handler)),
                  sleep=lambda s: None)
    assert c.get_job(5) is None and calls["n"] == 2


def test_rpc_list_defaults_put_near_org_last():
    assert rpc_list("") == DEFAULT_TESTNET_RPCS and DEFAULT_TESTNET_RPCS[-1] == "https://rpc.testnet.near.org"
    assert rpc_list(" https://x.example , https://y.example ") == ["https://x.example", "https://y.example"]


# ---------------------------------------------------------------- v1: hub + one account per job
def rpc(handler):
    return httpx.Client(transport=httpx.MockTransport(handler))


def test_a_job_is_read_from_its_own_account_and_the_index_from_the_hub():
    seen = []

    def handler(req):
        p = json.loads(req.content)["params"]
        seen.append((p["account_id"], p["method_name"], json.loads(base64.b64decode(p["args_base64"]))))
        return ok_view({"status": "Open"})
    c = NearChain("https://a.example", "v1.kavren.near", http=rpc(handler), sleep=lambda s: None)
    c.get_job(12)
    c.get_job_ref(12)
    assert seen == [("j12.v1.kavren.near", "get_job", {}), ("v1.kavren.near", "get_job_ref", {"job_id": 12})]


@pytest.mark.parametrize("body", [
    {"error": {"cause": {"name": "UNKNOWN_ACCOUNT"}, "message": "Server error"}},
    {"result": {"error": "account j9.v1.kavren.near does not exist while viewing"}},
])
def test_a_job_that_was_never_created_is_none_not_an_error(body):
    c = NearChain("https://a.example", "v1.kavren.near", http=rpc(lambda r: httpx.Response(200, json=body)), sleep=lambda s: None)
    assert c.get_job(9) is None
    with pytest.raises(ChainError):  # but a missing HUB is never mistaken for "no such job"
        c.get_job_ref(9)


def test_other_view_errors_are_not_swallowed():
    c = NearChain("https://a.example", "v1.kavren.near", sleep=lambda s: None,
                  http=rpc(lambda r: httpx.Response(200, json={"error": {"cause": {"name": "CONTRACT_EXECUTION_ERROR"}}})))
    with pytest.raises(ChainError):
        c.get_job(1)


def test_a_mainnet_contract_never_defaults_to_testnet_rpcs():
    from kavren_api.chain import DEFAULT_MAINNET_RPCS
    assert rpc_list("", "v1.kavren.near") == DEFAULT_MAINNET_RPCS
    assert not any("testnet" in u for u in DEFAULT_MAINNET_RPCS)
    assert rpc_list("", "v1.lahd-kavren.testnet") == DEFAULT_TESTNET_RPCS


def test_only_paid_means_paid_and_a_refund_in_flight_is_not_final():
    from kavren_api.chain import is_final, is_passed
    assert [s for s in ("Open", "Submitted", "Passed", "Paying", "Paid", "Refunding", "Refunded") if is_passed(s)] == ["Passed", "Paying", "Paid"]
    assert not is_final("Refunding") and is_final("Refunded") and is_final("Paying") and not is_final("Submitted")


def test_failure_text_includes_the_job_accounts_own_reason():
    from types import SimpleNamespace as NS

    from kavren_api.chain import failure_text
    r = NS(status={"Failure": "the job account refused the call"},
           receipt_outcome=[NS(status={"SuccessReceiptId": "x"}), NS(status={"Failure": "stale or unknown submission seq"})])
    assert "stale or unknown submission seq" in failure_text(r) and "refused the call" in failure_text(r)


# ---------------------------------------------------------------- one database, one contract
def test_a_database_belongs_to_one_contract(tmp_path):
    from sqlalchemy import insert

    from kavren_api.db import WrongContract, bind_contract, jobs, make_engine
    e = make_engine(f"sqlite:///{tmp_path}/a.db")
    bind_contract(e, "v1.kavren.near")
    bind_contract(e, "v1.kavren.near")  # restarts are fine
    with pytest.raises(WrongContract, match="holds jobs of v1.kavren.near"):
        bind_contract(e, "v2.kavren.near")
    old = make_engine(f"sqlite:///{tmp_path}/old.db")  # from before this check existed, with jobs in it
    with old.begin() as c:
        c.execute(insert(jobs).values(job_id=0, draft_id="d", registered_at=1))
    with pytest.raises(WrongContract, match="an earlier contract"):
        bind_contract(old, "v1.kavren.near")
