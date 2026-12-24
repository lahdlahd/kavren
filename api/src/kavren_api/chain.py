"""Chain access for the v1 contracts (contract-v1/): one hub, and one account per job.

Budgets and the job index are read from the hub; a job's own record is read from the job's
account, `j<id>.<hub>`. Every write goes to the hub, which forwards it to the job, because
a function-call key works on one contract only. The evaluator's writes are signed with its
FUNCTION-CALL key (py-near). A Fake implementation lives in the tests."""
from __future__ import annotations

import base64
import logging
import json
from typing import Optional, Protocol

import httpx


PASSED = ("Passed", "Paying", "Paid")


def is_passed(status: str) -> bool:
    """A PASS is recorded. `Passed` means released, not yet collected; only `Paid` means paid."""
    return status in PASSED


def is_final(status: str) -> bool:
    """No more work or verdicts. `Refunding` isn't final: a refund that bounces is undone."""
    return status in PASSED or status == "Refunded"


def job_account(job_id: int, hub: str) -> str:
    return f"j{int(job_id)}.{hub}"


def job_fee(owner: str, agent: str, provider: str, evaluator: str, template_id: str, spec_json: str, max_attempts: int) -> int:
    """What creating a job costs the budget on top of its price, in yoctoNEAR: on-chain storage for the
    job's own account and for the hub's index entry. It isn't refunded. Mirrors job_storage_bytes and
    index_job in contract-v1/hub; a test compares it with what the compiled contract really charges.
    A provider's very first job costs about 0.0008 NEAR more (its counter is created)."""
    s = lambda x: 4 + len(x.encode())  # noqa: E731 - a borsh string
    terms = 8 + s(owner) + s(agent) + s(provider) + s(evaluator) + 16 + s(template_id) + s(spec_json) \
        + (4 + 25) + 3 * (4 + 64) + 8 + 8 + 1 + 8  # 25 = the length of a KAVREN draft id
    account = 400 + terms + 80 + 150 * max_attempts
    index = 119 + s(owner) + s(agent) + 2 * s(provider)
    return (account + index) * 10**19



class Chain(Protocol):
    def get_job(self, job_id: int) -> Optional[dict]: ...
    def get_job_ref(self, job_id: int) -> Optional[dict]: ...
    def sync_job(self, job_id: int) -> str: ...
    def get_access_key_permission(self, account_id: str, public_key: str) -> Optional[object]: ...
    def submit_verdict(self, job_id: int, seq: int, output_hash: str, verdict: str, report_hash: str) -> str: ...
    def reveal_canaries(self, job_id: int, blob: bytes) -> str: ...


class ChainError(RuntimeError):
    pass


class UnknownAccount(ChainError):
    """The account a view was sent to doesn't exist (yet)."""


# Public testnet RPC providers listed in NEAR's docs (docs.near.org/api/rpc/providers).
# rpc.testnet.near.org is "severely rate limited", so it is the last resort.
DEFAULT_TESTNET_RPCS = [
    "https://rpc.testnet.fastnear.com",
    "https://test.rpc.fastnear.com",
    "https://near-testnet.drpc.org",
    "https://rpc.testnet.near.org",
]


# Public mainnet providers from the same page.
DEFAULT_MAINNET_RPCS = [
    "https://rpc.mainnet.fastnear.com",
    "https://near.drpc.org",
    "https://rpc.intea.rs",
]


def rpc_list(value: str | None, contract_id: str = "") -> list[str]:
    """NEAR_RPC_URL may hold one URL or a comma-separated list. Empty -> the defaults for the
    contract's own network, so a mainnet contract is never looked up on testnet."""
    urls = [u.strip() for u in (value or "").split(",") if u.strip()]
    return urls or list(DEFAULT_MAINNET_RPCS if contract_id.endswith(".near") else DEFAULT_TESTNET_RPCS)


class NearChain:
    GAS = 50 * 10**12

    def __init__(self, rpc_url, contract_id: str, evaluator_id: str = "", evaluator_key: str = "",
                 sleep=None, http: httpx.Client | None = None, finality: str = "optimistic"):
        import time as _time
        # "optimistic" sees a transaction as soon as its block is produced. "final" lags
        # by a few blocks, so an agent reading right after its own write saw stale state
        # (register 404 / upload 409). Every write is still re-validated by the contract.
        self.finality = finality
        self.rpcs = rpc_url if isinstance(rpc_url, list) else rpc_list(rpc_url, contract_id)
        self.rpc_url, self.contract_id = self.rpcs[0], contract_id
        self.evaluator_id, self.evaluator_key = evaluator_id, evaluator_key
        self.http = http or httpx.Client(timeout=20)
        self.sleep = sleep or _time.sleep
        self._i = 0

    def _post(self, payload: dict) -> dict:
        """Try each provider in turn with exponential backoff on 429 / 5xx / network errors."""
        last = None
        for attempt in range(2 * len(self.rpcs)):
            url = self.rpcs[self._i % len(self.rpcs)]
            try:
                r = self.http.post(url, json=payload)
                if r.status_code == 429 or r.status_code >= 500:
                    raise httpx.HTTPStatusError(f"{r.status_code} from {url}", request=r.request, response=r)
                r.raise_for_status()
                return r.json()
            except (httpx.HTTPStatusError, httpx.TransportError) as e:
                last = e
                self._i += 1  # rotate provider
                self.sleep(min(8.0, 0.5 * 2 ** attempt))
        raise ChainError(f"all RPC providers failed: {last}")

    def _query(self, params: dict) -> dict:
        body = self._post({"jsonrpc": "2.0", "id": "kavren", "method": "query", "params": params})
        err = body.get("error") or (body.get("result") or {}).get("error")
        if err:
            text = err if isinstance(err, str) else json.dumps(err)
            kind = UnknownAccount if ("UNKNOWN_ACCOUNT" in text or "does not exist while viewing" in text) else ChainError
            raise kind(text[:300])
        return body["result"]

    def view(self, method: str, args: dict, account_id: str | None = None) -> object:
        """A view on the hub, or on `account_id` when given."""
        res = self._query({
            "request_type": "call_function", "finality": self.finality, "account_id": account_id or self.contract_id,
            "method_name": method, "args_base64": base64.b64encode(json.dumps(args).encode()).decode(),
        })
        return json.loads(bytes(res["result"]).decode())

    def get_job(self, job_id: int) -> Optional[dict]:
        """The job's own record, or None when there is no such job account (never created, or not
        visible on this node yet)."""
        try:
            return self.view("get_job", {}, job_account(job_id, self.contract_id))
        except UnknownAccount:
            return None

    def get_job_ref(self, job_id: int) -> Optional[dict]:
        """The hub's index entry: account, parties, amount and phase."""
        return self.view("get_job_ref", {"job_id": job_id})

    def evaluator_fees_left(self) -> Optional[int]:
        """yoctoNEAR the evaluator can still spend on fees: the smaller of its key's allowance and its
        account's balance. None if it can't be read. When this runs out, verdicts stop."""
        import base58
        pub = "ed25519:" + base58.b58encode(base58.b58decode(self.evaluator_key.split(":", 1)[1])[32:]).decode()
        perm = self.get_access_key_permission(self.evaluator_id, pub)
        if perm is None:
            return None
        acct = self._query({"request_type": "view_account", "finality": self.finality, "account_id": self.evaluator_id})
        free = max(0, int(acct["amount"]) - int(acct["storage_usage"]) * 10**19)
        allowance = perm.get("FunctionCall", {}).get("allowance") if isinstance(perm, dict) else None
        return free if allowance is None else min(free, int(allowance))

    def get_access_key_permission(self, account_id: str, public_key: str) -> Optional[object]:
        try:
            res = self._query({"request_type": "view_access_key", "finality": self.finality,
                               "account_id": account_id, "public_key": public_key})
        except ChainError:
            return None
        return res.get("permission")

    # -- evaluator writes (function-call key; no deposit)
    def _call(self, method: str, args: dict) -> str:
        import asyncio

        from py_near.account import Account

        async def go():
            acc = Account(self.evaluator_id, self.evaluator_key, self.rpcs)
            await acc.startup()
            try:
                r = await acc.function_call(self.contract_id, method, args, gas=self.GAS, amount=0)
            finally:
                await acc.shutdown()
            status = getattr(r, "status", {})
            if not (isinstance(status, dict) and "SuccessValue" in status):
                raise ChainError(f"{method} failed: {failure_text(r)[:300]}")
            return r.transaction.hash

        return asyncio.run(go())

    def submit_verdict(self, job_id, seq, output_hash, verdict, report_hash) -> str:
        return self._call("submit_verdict", {"job_id": job_id, "seq": seq, "output_hash": output_hash,
                                             "verdict": verdict, "report_hash": report_hash})

    def reveal_canaries(self, job_id: int, blob: bytes) -> str:
        return self._call("reveal_canaries", {"job_id": job_id, "blob": base64.b64encode(blob).decode()})

    def sync_job(self, job_id: int) -> str:
        """Repair the hub's books when its report after a PASS was missed (anyone may call it)."""
        return self._call("sync_job", {"job_id": job_id})


def failure_text(result) -> str:
    """Why a transaction failed, including the job account's own message. The hub forwards calls,
    so the reason is often in an inner receipt and not in the transaction's final status."""
    parts = [json.dumps(getattr(result, "status", {}))]
    for o in getattr(result, "receipt_outcome", None) or []:
        st = getattr(o, "status", None)
        if isinstance(st, dict) and "Failure" in st:
            parts.append(json.dumps(st["Failure"]))
    return " | ".join(dict.fromkeys(parts))


def tx_failures(body: dict) -> str | None:
    """From an RPC `tx` answer: why the transaction failed, inner receipts included. None if it succeeded."""
    status = body.get("status", {})
    if not (isinstance(status, dict) and "Failure" in status):
        return None
    parts = [json.dumps(status["Failure"])]
    for o in body.get("receipts_outcome", []):
        st = o.get("outcome", {}).get("status", {})
        if isinstance(st, dict) and "Failure" in st:
            parts.append(json.dumps(st["Failure"]))
    return " | ".join(dict.fromkeys(parts))


class _RpcRaceFilter(logging.Filter):
    """py-near sends each request to several RPC servers at once and keeps the first
    answer. When a slower server then drops its connection, asyncio logs 'Task exception
    was never retrieved' with a full traceback, although the request already succeeded.
    Drop only that case; every other asyncio error still shows."""

    def filter(self, record: logging.LogRecord) -> bool:
        if "Task exception was never retrieved" not in record.getMessage():
            return True
        exc = record.exc_info[1] if record.exc_info else None
        text = repr(exc)
        return not any(k in text for k in ("ServerDisconnected", "ClientConnector", "ClientOSError", "ServerTimeout"))


def quiet_rpc_race_noise() -> None:
    logging.getLogger("asyncio").addFilter(_RpcRaceFilter())

