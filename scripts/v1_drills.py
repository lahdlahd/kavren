"""Live drills for the v1 contracts (testnet). One at a time:

    .venv/bin/python scripts/v1_drills.py retry      # a FAIL, then the real provider agent does the job again
    .venv/bin/python scripts/v1_drills.py timeout    # the evaluator stays silent for 30 minutes: refund
    .venv/bin/python scripts/v1_drills.py deletion   # private files are gone after the retention time

What must be running is printed first. Nothing here can touch mainnet: it refuses a hub that isn't on testnet.
"""
from __future__ import annotations

import json
import os
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
from attack_gallery import Gallery, attack_deleted_rows, clean  # noqa: E402

from kavren_api.chain import is_passed  # noqa: E402
from kavren_core.canonical import sha256_hex  # noqa: E402
from kavren_core.spec import load_spec  # noqa: E402

TX = "https://testnet.nearblocks.io/txns/"


def retry(g: Gallery, say=print) -> dict:
    """A bad file FAILs and uses one attempt. The provider agent then finds the open job and does it properly."""
    job_id, create_tx, work, args = g._open_job()
    bad = attack_deleted_rows(load_spec(args["spec_json"].encode()), work)
    res = g.pc.call("submit_work", {"job_id": job_id, "output_hash": sha256_hex(bad)})
    assert g._upload(job_id, bad).status_code == 200, "upload refused"
    j = g._await_verdict(job_id, 0)
    say(f"job {job_id}: attempt 1 judged {j['verdicts'][0]['verdict']}, {j['attempts_used']} failed attempt; escrow still locked ({j['status']})")
    first_ok = j["verdicts"][0]["verdict"] == "FAIL" and j["status"] == "Open"
    say(">>> START THE PROVIDER AGENT NOW. Waiting for its attempt...")
    j = g._await_verdict(job_id, 1)
    start = g.clock()
    while j["status"] != "Paid" and g.clock() - start < 300:
        g.wait()
        j = g._job(job_id)
    ok = first_ok and [v["verdict"] for v in j["verdicts"]] == ["FAIL", "PASS"] and j["status"] == "Paid"
    return {"drill": "retry", "job_id": job_id, "verdicts": [v["verdict"] for v in j["verdicts"]], "status": j["status"],
            "create_tx": create_tx, "bad_submit_tx": res["tx"], "result": "OK" if ok else "PROBLEM"}


def timeout(g: Gallery, say=print) -> dict:
    """Good work is submitted, but the evaluator never answers: nobody can refund early, anybody can refund late."""
    job_id, create_tx, work, args = g._open_job()
    good = clean(load_spec(args["spec_json"].encode()), work)
    res = g.pc.call("submit_work", {"job_id": job_id, "output_hash": sha256_hex(good)})
    j = g._job(job_id)
    until = j["submitted_at"] + j["eval_window_secs"]
    early = None
    try:
        g.bc.call("refund_job", {"job_id": job_id})
    except Exception as e:  # noqa: BLE001
        early = str(e)
    say(f"job {job_id}: submitted; an early refund was {'refused' if early else 'NOT refused'}. Waiting for the 30-minute window to close")
    while g.clock() < until + 20:
        g.wait()
    b0 = int(g._budget()["balance"])
    ref = g.bc.call("refund_job", {"job_id": job_id})
    back = int(g._budget()["balance"]) - b0
    j = g._job(job_id)
    ok = bool(early) and "no refund condition holds" in early and j["status"] == "Refunded" and back == int(j["amount"])
    return {"drill": "timeout", "job_id": job_id, "status": j["status"], "returned_near": back / 1e24, "create_tx": create_tx,
            "submit_tx": res["tx"], "refund_tx": ref["tx"], "result": "OK" if ok else "PROBLEM"}


def private_files(data: Path) -> dict:
    """Private files on disk: in storage, and inside backup archives."""
    import tarfile
    files = [str(p.relative_to(data)) for p in (data / "files").rglob("*") if p.is_file()] if (data / "files").exists() else []
    archives = {}
    for a in sorted((data / "backups").glob("*.tar.gz")) if (data / "backups").exists() else []:
        with tarfile.open(a) as t:
            archives[a.name] = sum(1 for m in t.getnames() if m.startswith("files/") and not m.endswith("/"))
    return {"files": files, "backups": archives}


def make_backup(data: Path, contract: str) -> Path:
    """The service's own backup, made by hand: it holds the private files that are on disk now."""
    from kavren_api import backup
    from kavren_api.config import Settings
    s = Settings(database_url=f"sqlite:///{data}/kavren.db", storage_dir=str(data / "files"), contract_id=contract, rpc_url="",
                 evaluator_account_id="", evaluator_fc_private_key="", auth_recipient="", file_retention_days=7)
    return backup.create(s, data / "backups")


def deletion(data: Path, api_get, job_ids: list[int], wait, tries: int = 40, before: dict | None = None) -> dict:
    """Waits until the service has deleted every private file, then checks that it can't serve one.
    `before`: what was there before the service restarted. Counting later can miss files already gone."""
    before = before or private_files(data)
    now = before
    for _ in range(tries):
        now = private_files(data)
        if not now["files"] and not any(now["backups"].values()):
            break
        wait()
    codes = {i: api_get(f"/jobs/{i}/audit/work") for i in job_ids}
    ok = bool(before["files"]) and not now["files"] and not any(now["backups"].values()) and set(codes.values()) == {410}
    return {"drill": "deletion", "files_before": len(before["files"]), "files_after": len(now["files"]),
            "backups_with_private_files": {k: v for k, v in now["backups"].items() if v}, "api_answers": codes,
            "result": "OK" if ok else "PROBLEM"}


def main() -> None:
    from kavren_agents.common import KEY_DIR, AgentChain, ApiClient, load_env_file
    from kavren_api.chain import quiet_rpc_race_noise

    quiet_rpc_race_noise()
    which = sys.argv[1] if len(sys.argv) > 1 else ""
    if which not in ("retry", "timeout", "deletion"):
        sys.exit(__doc__)
    buyer, prov = load_env_file(f"{KEY_DIR}/buyer-agent.env"), load_env_file(f"{KEY_DIR}/provider-agent.env")
    contract = buyer["KAVREN_CONTRACT_ID"]
    if not contract.endswith(".testnet"):
        sys.exit("these drills are for testnet only")
    api_url, rpc = os.environ.get("KAVREN_API_URL", "http://127.0.0.1:8000"), os.environ.get("NEAR_RPC_URL", "")
    b_id, p_id = buyer["BUYER_AGENT_ACCOUNT_ID"], prov["PROVIDER_ACCOUNT_ID"]
    bapi = ApiClient(api_url, b_id, buyer["BUYER_AGENT_FC_PRIVATE_KEY"])
    bapi.check_contract(contract)
    g = Gallery(owner_id=buyer["BUYER_OWNER_ACCOUNT_ID"], buyer_id=b_id, provider_id=p_id, evaluator_chain=None,
                buyer_chain=AgentChain(rpc, contract, b_id, buyer["BUYER_AGENT_FC_PRIVATE_KEY"]), buyer_api=bapi,
                provider_chain=AgentChain(rpc, contract, p_id, prov["PROVIDER_FC_PRIVATE_KEY"]),
                provider_api=ApiClient(api_url, p_id, prov["PROVIDER_FC_PRIVATE_KEY"]), wait=lambda: time.sleep(10), verdict_timeout=1500)
    print({"retry": "Needs: API and evaluator RUNNING, provider agent STOPPED (you start it when told).",
           "timeout": "Needs: API RUNNING without the evaluator (`scripts/v1_testnet.sh api-only`), provider agent STOPPED. Takes 31 minutes.",
           "deletion": "Needs: `scripts/v1_testnet.sh serve` STOPPED (Ctrl+C in its tab), all jobs finished, and at least one job less than 7 days old."}[which])
    if input("Type 'go' to start: ").strip() != "go":
        sys.exit("cancelled")
    if which == "deletion":
        data = Path(os.environ.get("KAVREN_DATA_DIR", "~/.kavren-v2-testnet")).expanduser()
        archive = make_backup(data, contract)  # so that the test covers backups too
        had = private_files(data)
        print(f"{len(had['files'])} private files on disk; the backup {archive.name} holds {had['backups'][archive.name]}")
        print(">>> NOW RUN `scripts/v1_testnet.sh serve-delete-now` in the other tab. Waiting for the files to go...")
        n = g.bc.view("get_job_count", {})
        mine = [i for i in range(n) if (j := g._job(i)) and j["buyer_agent"] == b_id and (is_passed(j["status"]) or j["status"] == "Refunded")]
        out = deletion(data, lambda u: bapi.request("GET", u).status_code, mine, lambda: time.sleep(10), before=had)
    else:
        out = {"retry": retry, "timeout": timeout}[which](g)
    print(json.dumps(out, indent=2))
    sys.exit(0 if out["result"] == "OK" else 1)


if __name__ == "__main__":
    main()
