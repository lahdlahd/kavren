"""The buyer agent: rule-based and autonomous within the owner's on-chain policy.

Loop (no human per job):
  1. a CSV appears in INBOX_DIR (the owner drops it there and does nothing else);
  2. pick the single approved template whose columns match (owner policy decides
     which templates are allowed);
  3. check the on-chain budget policy: not revoked/expired, open-job room, price
     within max_per_job, today's spending cap and the available balance;
  4. pick an allowed provider; get a protocol draft from the API;
  5. create_job on-chain with the agent's function-call key; register it;
  6. monitor: refund when a refund condition holds; on PASS download the
     deliverable AND re-run the evaluation itself (kavren_core) against the
     on-chain hashes before accepting it; write a receipt to OUTBOX_DIR.

Run: kavren-buyer  (reads ~/.kavren/v2/buyer-agent.env plus the environment)
"""
from __future__ import annotations

import json
import logging
import os
import shutil
import time
from pathlib import Path
from typing import Callable, Optional

from kavren_api.chain import is_passed, job_fee
from kavren_core.canaries import InputError, read_input
from kavren_core.canonical import load_canonical, sha256_hex
from kavren_core.evaluator import evaluate
from kavren_core.spec import load_spec
from kavren_core.templates import get_template, select_template

from .common import KEY_DIR, provider_refs

log = logging.getLogger("kavren.buyer")

DEFAULT_DEADLINE_SECS = 3600
DEFAULT_ATTEMPTS = 3
MAX_CREATE_FAILURES = 2  # stop retrying a file whose job account can't be created


class BuyerAgent:
    def __init__(self, account_id: str, owner_id: str, chain, api, inbox: Path, outbox: Path,
                 clock: Callable[[], float] = time.time):
        self.account_id, self.owner_id = account_id, owner_id
        self.chain, self.api, self.clock = chain, api, clock
        self.inbox, self.outbox = Path(inbox), Path(outbox)
        self.inbox.mkdir(parents=True, exist_ok=True)
        self.outbox.mkdir(parents=True, exist_ok=True)
        (self.inbox / "processed").mkdir(exist_ok=True)
        self.state_path = self.outbox / "state.json"
        self.state = json.loads(self.state_path.read_text()) if self.state_path.exists() else {"jobs": {}}
        self.state.setdefault("pending", {})
        self._bind_state(getattr(chain, "contract_id", None))
        self._reconciled = False

    def _bind_state(self, contract_id: Optional[str]) -> None:
        """Job ids restart at 0 on every new contract, so a state file belongs to one contract."""
        have = self.state.get("contract_id")
        if contract_id is None or have == contract_id:
            return
        if have or self.state["jobs"]:
            raise SystemExit(f"{self.state_path} belongs to {have or 'an earlier contract'}, not {contract_id}. "
                             "Use a new OUTBOX_DIR (or KAVREN_AGENT_STATE_DIR).")
        self.state["contract_id"] = contract_id

    # ------------------------------------------------------------------ main loop
    def tick(self) -> list[dict]:
        events = []
        if not self._reconciled:
            events.extend(self.reconcile())
            self._reconciled = True
            self._save()
        for f in sorted(self.inbox.glob("*.csv")):
            events.append(self.take(f))
        for job_id in list(self.state["jobs"]):
            ev = self.monitor(int(job_id))
            if ev:
                events.append(ev)
        self._save()
        return events

    # ------------------------------------------------------------------ hiring
    def take(self, path: Path) -> dict:
        recovered = self._recover_pending(path.name, on_found=lambda: self._move(path, "processed"))
        if recovered:
            return recovered
        out = self.hire_bytes(path.name, path.read_bytes(), after_hire=lambda: self._move(path, "processed"))
        if out["action"] == "wait":
            return out  # keep the file in the inbox; try again on a later tick
        if out["action"] != "hired":
            self._move(path, "processed")
            self._receipt(path.stem, out)
        return out

    def hire_bytes(self, name: str, data: bytes, after_hire: Optional[Callable[[], None]] = None) -> dict:
        """Decide under the owner's policy and, if allowed, hire: draft -> create_job -> register.
        Shared by the inbox loop and the MCP tools. `after_hire` runs once the job is tracked
        (the inbox loop moves the file there)."""
        decision = self.decide(name, data)
        if decision["action"] != "hire":
            return decision
        r = self.api.request("POST", "/drafts", files={"file": (name, data, "text/csv")},
                             data={"template_id": decision["template_id"]})
        if r.status_code != 200:
            return {"file": name, "action": "skip", "reason": f"draft refused: {r.json().get('detail')}"}
        draft = r.json()
        price = int(draft["price_yocto"])
        if price != decision["price_yocto"]:
            return {"file": name, "action": "skip", "reason": "price mismatch between agent and protocol"}
        if draft["evaluator_id"] != decision["evaluator_id"]:  # nobody would ever judge the work
            return {"file": name, "action": "skip", "reason": f"the owner's rules name evaluator {decision['evaluator_id']}, "
                    f"but this KAVREN service judges as {draft['evaluator_id']}"}
        args = {"args": {
            "owner_id": self.owner_id, "provider_id": decision["provider_id"], "amount": str(price),
            "template_id": draft["template_id"], "spec_json": draft["spec_json"], "draft_id": draft["draft_id"],
            "input_hash": draft["input_hash"], "work_hash": draft["work_hash"],
            "canary_commitment": draft["canary_commitment"],
            "deadline": int(self.clock()) + DEFAULT_DEADLINE_SECS, "max_attempts": decision["max_attempts"],
        }}
        # Idempotent hiring: remember the draft BEFORE the transaction, so that if the call
        # errors after the job was actually created, the next attempt finds and adopts it
        # instead of hiring a second time.
        self.state.setdefault("pending", {})[name] = {
            "draft_id": draft["draft_id"], "provider_id": decision["provider_id"], "at": int(self.clock())}
        self._save()
        res = self.chain.call("create_job", args)
        if res["value"] is None:
            return self._not_created(name, res["tx"])
        self.state.get("not_created", {}).pop(name, None)
        job_id = int(res["value"])
        self._track(job_id, name, draft["draft_id"], str(price), create_tx=res["tx"])
        self.state["pending"].pop(name, None)
        if after_hire:
            after_hire()
        self._save()
        self._register(job_id, after_write=True)
        out = {"file": name, "action": "hired", "job_id": job_id, "provider_id": decision["provider_id"],
               "price_yocto": str(price), "tx": res["tx"]}
        log.info("hired: %s", out)
        return out

    def _not_created(self, name: str, tx: str) -> dict:
        """The contract couldn't create the job's account and put the money back in the budget."""
        self.state["pending"].pop(name, None)
        fails = self.state.setdefault("not_created", {})
        fails[name] = fails.get(name, 0) + 1
        retry = fails[name] < MAX_CREATE_FAILURES
        if not retry:
            fails.pop(name)
        self._save()
        return {"file": name, "action": "wait" if retry else "skip", "tx": tx,
                "reason": "the job's account couldn't be created; the money is back in the budget"}

    def _recover_pending(self, name: str, on_found: Optional[Callable[[], None]] = None) -> Optional[dict]:
        """A previous hire for this file may have reached the chain even though the call
        raised. Look for it before hiring again."""
        p = self.state.get("pending", {}).get(name)
        if not p:
            return None
        for ref in reversed(provider_refs(self.chain, p["provider_id"])):  # newest first
            if ref["agent_id"] != self.account_id or ref["phase"] == "NotCreated":
                continue
            j = self.chain.job(ref["job_id"])
            if j is None:  # still being created, or not visible on this node yet
                continue
            if j["created_at"] < p["at"] - 600:
                break  # older than the hire we're looking for
            if j["draft_id"] == p["draft_id"]:
                self._track(j["job_id"], name, p["draft_id"], j["amount"])
                self.state["pending"].pop(name)
                if on_found:
                    on_found()
                self._register(j["job_id"])
                return {"file": name, "action": "recovered", "job_id": j["job_id"]}
        if int(self.clock()) - p["at"] < 180:
            return {"file": name, "action": "wait", "reason": "checking whether the last hire reached the chain"}
        self.state["pending"].pop(name)  # it really did not happen; hiring again is safe
        return None

    def reconcile(self) -> list[dict]:
        """Adopt any live job this agent created that its state file does not know about
        (e.g. after a crash between create_job and saving state)."""
        budget = self.chain.view("get_budget", {"owner_id": self.owner_id, "agent_id": self.account_id})
        if not budget:
            return []
        out = []
        for prov in budget["policy"]["allowed_providers"]:
            for ref in provider_refs(self.chain, prov):
                if (ref["agent_id"] != self.account_id or ref["owner_id"] != self.owner_id or ref["phase"] != "Active"
                        or str(ref["job_id"]) in self.state["jobs"]):
                    continue
                j = self.chain.job(ref["job_id"])
                if j and j["status"] in ("Open", "Submitted"):
                    self._track(j["job_id"], "adopted.csv", j["draft_id"], j["amount"], adopted=True)
                    self._register(j["job_id"])
                    out.append({"job_id": j["job_id"], "action": "adopted", "status": j["status"]})
        return out

    def _track(self, job_id: int, file: str, draft_id: str, price: str, **extra) -> None:
        self.state["jobs"][str(job_id)] = {"file": file, "draft_id": draft_id, "status": "Open",
                                           "price_yocto": price, "registered": False, **extra}

    def _register(self, job_id: int, after_write: bool = False) -> None:
        st = self.state["jobs"][str(job_id)]
        url = f"/jobs/{job_id}/register"
        r = self.api.request_after_write("POST", url) if after_write else self.api.request("POST", url)
        if r.status_code == 200:
            st["registered"] = True
        else:
            log.warning("register job %s not accepted yet (%s); will retry", job_id, r.status_code)

    def decide(self, name: str, data: bytes) -> dict:
        """Pure policy decision from the on-chain budget; no side effects."""
        budget = self.chain.view("get_budget", {"owner_id": self.owner_id, "agent_id": self.account_id})
        if not budget:
            return {"file": name, "action": "skip", "reason": "no budget from the owner"}
        p = budget["policy"]
        now = int(self.clock())
        header = data.split(b"\n", 1)[0].decode("utf-8", "replace").split(",")
        template_id = select_template(header, allowed=p["allowed_templates"])
        if template_id is None:
            return {"file": name, "action": "skip", "reason": "no eligible template allowed by the owner"}
        if budget["revoked"]:
            return {"file": name, "action": "skip", "reason": "agent revoked by the owner"}
        if now >= p["expires_at"]:
            return {"file": name, "action": "skip", "reason": "budget expired"}
        if self.chain.view("is_stopped", {}):
            return {"file": name, "action": "skip", "reason": "KAVREN has stopped taking new jobs on this contract"}
        if budget["open_jobs"] >= p["max_open_jobs"]:
            return {"file": name, "action": "wait", "reason": "max open jobs reached"}
        try:
            rows = len(read_input(get_template(template_id).build_spec(), data))
        except InputError as e:
            return {"file": name, "action": "skip", "reason": f"input not usable: {e}"}
        price = get_template(template_id).price_yocto(rows)
        if price > int(p["max_per_job"]):
            return {"file": name, "action": "skip", "reason": "price exceeds the owner's max_per_job"}
        spent = int(budget["spent_today"]) if budget["spend_day"] == now // 86400 else 0
        max_attempts = min(DEFAULT_ATTEMPTS, p["max_attempts"])
        fee = job_fee(self.owner_id, self.account_id, (p["allowed_providers"] or [""])[0], p["evaluator_id"], template_id,
                      get_template(template_id).build_spec().canonical().decode(), max_attempts)
        if price + fee > int(p["max_per_day"]):
            return {"file": name, "action": "skip", "reason": "the price and the job's storage fee are over the owner's daily cap"}
        if spent + price + fee > int(p["max_per_day"]):  # the contract counts the job's storage fee too
            return {"file": name, "action": "wait", "reason": "the owner's daily spending cap is reached; it resets at midnight UTC"}
        # leave a margin for the job's storage cost, which the contract also charges
        if price + 10**23 > int(budget["balance"]):
            return {"file": name, "action": "skip", "reason": "insufficient budget"}
        if not p["allowed_providers"]:
            return {"file": name, "action": "skip", "reason": "no provider allowed"}
        return {"file": name, "action": "hire", "template_id": template_id, "price_yocto": price,
                "provider_id": p["allowed_providers"][0], "evaluator_id": p["evaluator_id"],
                "max_attempts": max_attempts, "fee_yocto": fee}

    # ------------------------------------------------------------------ monitoring
    def monitor(self, job_id: int) -> Optional[dict]:
        st = self.state["jobs"][str(job_id)]
        if st.get("done"):
            return None
        if not st.get("registered", True):
            self._register(job_id)
        j = self.chain.job(job_id)
        if j is None:  # this node doesn't see the job's account yet
            return None
        st["status"] = j["status"]
        now = int(self.clock())
        if j["status"] == "Open" and (now >= j["deadline"] or j["attempts_used"] >= j["max_attempts"]):
            return self._refund(job_id, st, "deadline passed" if now >= j["deadline"] else "attempts exhausted")
        if j["status"] == "Submitted" and now >= j["submitted_at"] + j["eval_window_secs"]:
            return self._refund(job_id, st, "evaluator did not answer in time")
        if j["status"] == "Refunded":
            st["done"] = True
            self._receipt(_out(job_id, st), {"job_id": job_id, "result": "refunded", "job": _summ(j)})
            return {"job_id": job_id, "action": "closed", "result": "refunded"}
        if is_passed(j["status"]):
            return self._accept(job_id, st, j)
        return None

    def _refund(self, job_id: int, st: dict, why: str) -> dict:
        res = self.chain.call("refund_job", {"job_id": job_id})
        if res["value"] is not True:  # the transfer bounced: the job is as it was, so try again later
            return {"job_id": job_id, "action": "refund_failed", "reason": "the refund didn't go through; it can be repeated",
                    "tx": res["tx"]}
        st.update(status="Refunded", refund_tx=res["tx"], done=True)
        self._receipt(_out(job_id, st), {"job_id": job_id, "result": "refunded", "reason": why, "tx": res["tx"]})
        return {"job_id": job_id, "action": "refunded", "reason": why, "tx": res["tx"]}

    def _accept(self, job_id: int, st: dict, j: dict) -> Optional[dict]:
        """Re-run the evaluation locally before trusting the PASS."""
        reveal = self.api.public("GET", f"/jobs/{job_id}/reveal")
        if reveal.status_code != 200 or sha256_hex(reveal.content) != j["canary_commitment"]:
            return None  # the evaluator reveals shortly after the job is final; try again next tick
        passed = next(v for v in j["verdicts"] if v["verdict"] == "PASS")
        work = self.api.request("GET", f"/jobs/{job_id}/audit/work").content
        sub = self.api.request("GET", f"/jobs/{job_id}/audit/submissions/{passed['seq']}").content
        spec = load_spec(j["spec_json"].encode())
        checks = {
            "work_hash_matches_chain": sha256_hex(work) == j["work_hash"],
            "submission_hash_matches_chain": sha256_hex(sub) == passed["output_hash"],
        }
        ev = evaluate(spec, work, sub, load_canonical(reveal.content)) if all(checks.values()) else None
        checks["independent_verdict_is_pass"] = bool(ev) and ev.verdict == "PASS"
        checks["report_hash_matches_chain"] = bool(ev) and ev.report_hash == passed["report_hash"]
        deliverable = self.api.request("GET", f"/jobs/{job_id}/deliverable")
        ok = all(checks.values()) and deliverable.status_code == 200
        stem = _out(job_id, st)
        if ok:
            (self.outbox / f"{stem}.cleaned.csv").write_bytes(deliverable.content)
        st.update(done=True, verified=ok)
        self._receipt(stem, {"job_id": job_id, "result": "passed" if ok else "passed_but_verification_failed",
                             "checks": checks, "job": _summ(j)})
        return {"job_id": job_id, "action": "accepted" if ok else "verification_failed", "checks": checks}

    # ------------------------------------------------------------------ helpers
    def _move(self, path: Path, sub: str) -> None:
        dest = self.inbox / sub / path.name
        if dest.exists():
            dest = dest.with_name(f"{path.stem}.{int(self.clock())}{path.suffix}")
        shutil.move(str(path), dest)

    def _receipt(self, stem: str, body: dict) -> None:
        (self.outbox / f"{stem}.receipt.json").write_text(json.dumps(body, indent=2, default=str) + "\n")

    def _save(self) -> None:
        tmp = self.state_path.with_suffix(".tmp")
        tmp.write_text(json.dumps(self.state, indent=2) + "\n")
        tmp.replace(self.state_path)  # atomic: a crash never leaves a half-written state file


def _out(job_id: int, st: dict) -> str:
    """Outputs are named by job, so two jobs from files with the same name never overwrite each other."""
    return f"job{job_id}-{Path(st['file']).stem}"


def _summ(j: dict) -> dict:
    return {k: j[k] for k in ("job_id", "status", "provider_id", "amount", "work_hash", "canary_commitment",
                              "attempts_used", "verdicts")}


def main() -> None:
    from .common import AgentChain, ApiClient, load_env_file

    from kavren_api.chain import quiet_rpc_race_noise

    logging.basicConfig(level=logging.INFO, format="%(asctime)s %(name)s %(message)s")
    quiet_rpc_race_noise()
    env = {**load_env_file(os.environ.get("BUYER_KEY_FILE", f"{KEY_DIR}/buyer-agent.env")), **os.environ}
    acct, key = env["BUYER_AGENT_ACCOUNT_ID"], env["BUYER_AGENT_FC_PRIVATE_KEY"]
    chain = AgentChain(env.get("NEAR_RPC_URL", ""), env["KAVREN_CONTRACT_ID"], acct, key)
    api = ApiClient(env.get("KAVREN_API_URL", "https://kavren.onrender.com"), acct, key)
    api.check_contract(env["KAVREN_CONTRACT_ID"])
    agent = BuyerAgent(acct, env["BUYER_OWNER_ACCOUNT_ID"], chain, api,
                       Path(env.get("INBOX_DIR", "./inbox")).expanduser(), Path(env.get("OUTBOX_DIR", "./outbox")).expanduser())
    log.info("buyer agent %s for owner %s watching %s", acct, agent.owner_id, agent.inbox)
    while True:
        try:
            events = agent.tick()
        except Exception as e:  # a transient RPC/API error must never kill the agent
            log.warning("tick failed, will retry: %s", str(e)[:300])
            time.sleep(30)
            continue
        for ev in events:
            log.info("%s", ev)
        time.sleep(15)


if __name__ == "__main__":
    main()
