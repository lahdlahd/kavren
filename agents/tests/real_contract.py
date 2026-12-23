"""The real compiled v1 contracts (hub.wasm, job.wasm) behind the interface the agents and
the API use. They run in NEAR's own virtual machine through contract-v1/sim-tests'
`sim-server`; nothing here re-implements a contract rule.

Needs KAVREN_V1_WASM (folder with the two wasm files) and KAVREN_V1_SIM (the sim-server
binary). CI sets both; without them these tests are skipped."""
from __future__ import annotations

import base64
import json
import os
import subprocess

from fake_contract import BUYER, CONTRACT, EVALUATOR, OWNER, PROVIDER

from kavren_agents.common import ChainCallError
from kavren_api.chain import job_account

GUARDIAN = "guardian.lahd-kavren.testnet"
STRANGER = "stranger.testnet"
AVAILABLE = bool(os.environ.get("KAVREN_V1_WASM") and os.environ.get("KAVREN_V1_SIM"))


class RealContracts:
    def __init__(self, clock):
        self.clock, self.keys, self.n, self._now = clock, {}, 0, None
        self.p = subprocess.Popen([os.environ["KAVREN_V1_SIM"]], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        self._send(op="init", now=int(clock()), hub=CONTRACT, guardian=GUARDIAN,
                   accounts=[OWNER, BUYER, PROVIDER, EVALUATOR, GUARDIAN, STRANGER])

    def close(self):
        self.p.stdin.close()
        self.p.wait(timeout=10)

    def _send(self, **c):
        self.p.stdin.write(json.dumps(c) + "\n")
        self.p.stdin.flush()
        line = self.p.stdout.readline()
        assert line, "sim-server stopped"
        return json.loads(line)

    def _tick(self):
        if self._now != int(self.clock()):
            self._now = int(self.clock())
            self._send(op="time", now=self._now)

    # ---- transactions
    def send(self, sender, method, args, deposit=0, tgas=100, to=CONTRACT):
        self._tick()
        self.n += 1
        a = {"hex": args.hex()} if isinstance(args, bytes) else {"args": args}
        r = self._send(op="call", **{"from": sender}, to=to, method=method, deposit=str(deposit), tgas=tgas, **a)
        if not r["ok"]:
            raise ChainCallError(method, " | ".join(r["errors"]), f"tx{self.n}")
        return {"tx": f"tx{self.n}", "value": r["value"]}

    def fault(self, receiver, what):
        self._send(op="fault", receiver=receiver, what=what)

    def balance(self, account):
        return int(self._send(op="balance", id=account)["value"])

    # ---- views
    def view_at(self, account, method, args):
        self._tick()
        r = self._send(op="view", to=account, method=method, args=args)
        return None if r.get("missing") else r["value"]

    def view(self, method, args):
        return self.view_at(CONTRACT, method, args)

    # ---- the API's Chain protocol. Gas as in kavren_api.chain.NearChain
    def get_job(self, job_id):
        return self.view_at(job_account(job_id, CONTRACT), "get_job", {})

    def get_job_ref(self, job_id):
        return self.view("get_job_ref", {"job_id": job_id})

    def get_access_key_permission(self, account_id, public_key):
        return self.keys.get((account_id, public_key))

    def submit_verdict(self, job_id, seq, output_hash, verdict, report_hash):
        return self.send(EVALUATOR, "submit_verdict", {"job_id": job_id, "seq": seq, "output_hash": output_hash,
                                                       "verdict": verdict, "report_hash": report_hash}, tgas=50)["tx"]

    def reveal_canaries(self, job_id, blob):
        return self.send(EVALUATOR, "reveal_canaries", {"job_id": job_id, "blob": base64.b64encode(blob).decode()}, tgas=50)["tx"]

    def sync_job(self, job_id):
        return self.send(EVALUATOR, "sync_job", {"job_id": job_id}, tgas=50)["tx"]


class RealAgentChain:
    """AgentChain's interface, bound to one account and (optionally) its key's allowed methods."""

    def __init__(self, contracts: RealContracts, account_id: str, methods: list[str] | None = None):
        self.c, self.account_id, self.methods, self.contract_id = contracts, account_id, methods, CONTRACT

    def view(self, method, args):
        return self.c.view(method, args)

    def job(self, job_id):
        return self.c.get_job(job_id)

    def call(self, method, args, to=None):
        if to not in (None, CONTRACT) and self.methods is not None:
            raise ChainCallError(method, f"InvalidTxError: InvalidAccessKeyError: ReceiverMismatch {{tx_receiver: {to}}}", None)
        if self.methods is not None and method not in self.methods:
            raise ChainCallError(method, f"InvalidTxError: InvalidAccessKeyError: MethodNameMismatch {{method_name: {method}}}", None)
        return self.c.send(self.account_id, method, args)


class RealStranger:
    """StrangerChain's interface: any contract, any bytes, any deposit."""

    def __init__(self, contracts: RealContracts, account_id: str = STRANGER):
        self.c, self.account_id, self.contract_id = contracts, account_id, CONTRACT

    def call(self, to, method, args, deposit=0):
        return self.c.send(self.account_id, method, args, deposit=deposit, to=to)
