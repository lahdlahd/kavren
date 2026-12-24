"""In-memory stand-in for the v1 hub and its job accounts, mirroring their rules for the
fields agents and the API use. It lets tests reach into the state. The real compiled
contracts run behind the same agents and API in test_real_contracts.py, and on their own
in contract-v1/."""
from __future__ import annotations

import base64
import json

from kavren_core.canonical import sha256_hex

CONTRACT = "v1.lahd-kavren.testnet"
EVALUATOR = "evaluator.lahd-kavren.testnet"
OWNER = "lahd-kavren.testnet"
BUYER = "buyer-agent.lahd-kavren.testnet"
PROVIDER = "provider-agent.lahd-kavren.testnet"
NEAR = 10**24


class Reject(Exception):
    pass


class FakeContract:
    def __init__(self, clock):
        self.clock = clock
        self.budgets, self.jobs, self.paid, self.keys = {}, {}, {}, {}
        self.phase = {}  # job_id -> the hub's phase
        self.stopped = False
        self.fail_create = self.fail_transfer = 0  # make the next N job creations / payments fail
        self.lose_reports = 0
        self.tx = 0

    def _tx(self):
        self.tx += 1
        return f"tx{self.tx}"

    def now(self):
        return int(self.clock())

    # ---------------- owner (full key)
    def fund_budget(self, owner, agent, amount, policy):
        b = self.budgets.setdefault((owner, agent), {"owner_id": owner, "agent_id": agent, "balance": "0",
                                                     "open_jobs": 0, "revoked": False, "spend_day": 0, "spent_today": "0",
                                                     "policy": policy})
        b["policy"] = policy
        b["balance"] = str(int(b["balance"]) + amount)

    # ---------------- contract methods by caller
    def call_as(self, caller, method, args):
        return getattr(self, "_m_" + method)(caller, **args)

    def _m_create_job(self, caller, args):
        b = self.budgets.get((args["owner_id"], caller))
        if not b:
            raise Reject("no budget for this owner and agent")
        p, amt = b["policy"], int(args["amount"])
        if b["revoked"] or self.now() >= p["expires_at"]:
            raise Reject("budget unusable")
        if b["open_jobs"] >= p["max_open_jobs"]:
            raise Reject("max_open_jobs reached")
        if args["template_id"] not in p["allowed_templates"] or args["provider_id"] not in p["allowed_providers"]:
            raise Reject("not allowed by policy")
        if self.stopped:
            raise Reject("new jobs are stopped")
        today = self.now() // 86400
        spent = (int(b["spent_today"]) if b["spend_day"] == today else 0) + amt + 10**22  # the job's storage counts too
        if spent > int(p["max_per_day"]):
            raise Reject("max_per_day reached")
        if amt > int(p["max_per_job"]) or amt + 10**22 > int(b["balance"]):
            raise Reject("amount")
        if not (self.now() + 600 <= args["deadline"] <= self.now() + p["max_deadline_secs"]):
            raise Reject("deadline")
        jid = len(self.phase)
        if self.fail_create:  # the account couldn't be created: everything is back in the budget
            self.fail_create -= 1
            self.phase[jid] = dict(phase="NotCreated", owner_id=args["owner_id"], agent_id=caller,
                                   provider_id=args["provider_id"], amount=args["amount"])
            return None
        self.phase[jid] = dict(phase="Active", owner_id=args["owner_id"], agent_id=caller,
                               provider_id=args["provider_id"], amount=args["amount"])
        self.jobs[jid] = dict(hub_id=CONTRACT, job_id=jid, owner_id=args["owner_id"], buyer_agent=caller, provider_id=args["provider_id"],
                              evaluator_id=p["evaluator_id"], amount=args["amount"], template_id=args["template_id"],
                              spec_json=args["spec_json"], draft_id=args["draft_id"], input_hash=args["input_hash"],
                              work_hash=args["work_hash"], canary_commitment=args["canary_commitment"],
                              created_at=self.now(), deadline=args["deadline"], max_attempts=args["max_attempts"],
                              attempts_used=0, eval_window_secs=1800, submission_seq=0, current_output_hash=None,
                              submitted_at=None, status="Open", verdicts=[], canaries_revealed=False)
        b["balance"] = str(int(b["balance"]) - amt - 10**22)
        b["open_jobs"] += 1
        b.update(spend_day=today, spent_today=str(spent))
        return jid

    def _active(self, job_id):
        if job_id not in self.phase:
            raise Reject("no such job")
        if self.phase[job_id]["phase"] != "Active":
            raise Reject("job not active")
        return self.jobs[job_id]

    def _m_refund_job(self, caller, job_id):
        j = self._active(job_id)
        t = self.now()
        ok = (j["status"] == "Open" and (t >= j["deadline"] or j["attempts_used"] >= j["max_attempts"])) or \
             (j["status"] == "Submitted" and t >= j["submitted_at"] + j["eval_window_secs"])
        if not ok:
            raise Reject("no refund condition holds")
        if self.fail_transfer:
            self.fail_transfer -= 1
            return False
        b = self.budgets[(j["owner_id"], j["buyer_agent"])]
        b["balance"] = str(int(b["balance"]) + int(j["amount"]))
        b["open_jobs"] -= 1
        j["status"] = "Refunded"
        self.phase[job_id]["phase"] = "Refunded"
        return True

    def _m_submit_work(self, caller, job_id, output_hash):
        j = self._active(job_id)
        # same checks, same order and same messages as contract-v1/job/src/lib.rs
        if caller != j["provider_id"]:
            raise Reject("only the job's provider")
        if j["status"] != "Open":
            raise Reject("job not open")
        if self.now() >= j["deadline"]:
            raise Reject("deadline passed")
        if j["attempts_used"] >= j["max_attempts"]:
            raise Reject("no attempts left")
        j.update(submission_seq=j["submission_seq"] + 1, current_output_hash=output_hash,
                 submitted_at=self.now(), status="Submitted")
        return j["submission_seq"]

    def _m_withdraw_budget(self, caller, agent_id, amount, deposit=0):
        # owner-only and #[payable] with assert_one_yocto(): a function-call key cannot attach it
        if deposit != 1:
            raise Reject("Requires attached deposit of exactly 1 yoctoNEAR")
        raise Reject("only the owner")

    def _m_claim(self, caller, job_id):
        j = self.jobs.get(job_id)
        if j is None:
            raise Reject("no such job")
        if j["status"] != "Passed":
            raise Reject("nothing to claim")
        if self.fail_transfer:
            self.fail_transfer -= 1
            return False
        j["status"] = "Paid"
        self.paid[j["provider_id"]] = self.paid.get(j["provider_id"], 0) + int(j["amount"])
        return True

    def _m_sync_job(self, caller, job_id):
        j = self._active(job_id)
        if j["status"] in ("Passed", "Paying", "Paid"):
            self._close(job_id)
        return j["status"]

    def _close(self, job_id):
        self.phase[job_id]["phase"] = "Passed"
        j = self.jobs[job_id]
        self.budgets[(j["owner_id"], j["buyer_agent"])]["open_jobs"] -= 1

    def _m_submit_verdict(self, caller, job_id, seq, output_hash, verdict, report_hash):
        j = self._active(job_id)
        if caller != j["evaluator_id"]:
            raise Reject("only the job's evaluator")
        if j["status"] != "Submitted":
            raise Reject("no submission awaiting a verdict")
        if seq != j["submission_seq"]:
            raise Reject("stale or unknown submission seq")
        if output_hash != j["current_output_hash"]:
            raise Reject("output_hash does not match current submission")
        if self.now() >= j["submitted_at"] + j["eval_window_secs"]:
            raise Reject("evaluation window closed")
        j["verdicts"].append({"seq": seq, "verdict": verdict, "output_hash": output_hash, "report_hash": report_hash, "at": self.now()})
        if verdict == "PASS":
            j["status"] = "Passed"
            if self.lose_reports:  # the job has its PASS, but the hub never hears of it
                self.lose_reports -= 1
                raise Reject("the job account refused the call")
            self._close(job_id)
        else:
            j.update(status="Open", attempts_used=j["attempts_used"] + 1)

    def _m_reveal_canaries(self, caller, job_id, blob):
        j = self.jobs[job_id]
        if caller != j["evaluator_id"] or j["status"] not in ("Passed", "Paying", "Paid", "Refunded") or j["canaries_revealed"]:
            raise Reject("reveal not allowed")
        if sha256_hex(base64.b64decode(blob)) != j["canary_commitment"]:
            raise Reject("reveal does not match commitment")
        j["canaries_revealed"] = True

    # ---------------- views on the hub
    def view(self, method, args):
        if method == "get_job_ref":
            return self._ref(args["job_id"])
        if method == "get_budget":
            return json.loads(json.dumps(self.budgets.get((args["owner_id"], args["agent_id"]))))
        if method == "get_jobs_for_provider":
            ids = [i for i, r in self.phase.items() if r["provider_id"] == args["provider_id"]]
            start = args.get("from_index") or 0
            return [self._ref(i) for i in ids[start:start + min(args.get("limit") or 50, 100)]]
        if method == "is_stopped":
            return self.stopped
        if method == "get_job_count":
            return len(self.phase)
        raise KeyError(method)

    def _ref(self, job_id):
        r = self.phase.get(job_id)
        return {"job_id": job_id, "account_id": f"j{job_id}.{CONTRACT}", **r} if r else None

    # ---------------- the API's Chain protocol (the evaluator side)
    def get_job(self, job_id):
        """The view on the job's own account."""
        return json.loads(json.dumps(self.jobs.get(job_id)))

    def get_job_ref(self, job_id):
        return self._ref(job_id)

    def sync_job(self, job_id):
        self._m_sync_job(EVALUATOR, job_id)
        return self._tx()

    def get_access_key_permission(self, account_id, public_key):
        return self.keys.get((account_id, public_key))

    def submit_verdict(self, job_id, seq, output_hash, verdict, report_hash):
        self._m_submit_verdict(EVALUATOR, job_id, seq, output_hash, verdict, report_hash)
        return self._tx()

    def reveal_canaries(self, job_id, blob):
        self._m_reveal_canaries(EVALUATOR, job_id, base64.b64encode(blob).decode())
        return self._tx()


class AgentChainFake:
    """Same interface as kavren_agents.common.AgentChain, bound to one caller."""

    def __init__(self, contract: FakeContract, account_id: str, methods: list[str] | None = None):
        # `methods`: the function-call key's allowlist (None = unrestricted, as in older tests)
        self.c, self.account_id, self.methods, self.contract_id = contract, account_id, methods, CONTRACT

    def view(self, method, args):
        return self.c.view(method, args)

    def job(self, job_id):
        return self.c.get_job(job_id)

    def call(self, method, args):
        if self.methods is not None and method not in self.methods:
            # what the NEAR runtime answers before execution; no transaction is recorded
            raise Reject(f"InvalidTxError: InvalidAccessKeyError: MethodNameMismatch {{method_name: {method}}}")
        return {"tx": self.c._tx(), "value": self.c.call_as(self.account_id, method, args)}
