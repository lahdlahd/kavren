"""Check a v1 deployment against the files it should have come from. Read-only, no keys used.

    .venv/bin/python scripts/v1_check.py hub.wasm job.wasm [--locked]

It compares the hub's code hash with hub.wasm, the published job code with job.wasm, and the hub's fixed
settings with the source. It lists who still holds a key to the hub, and checks each agent key's scope.
--locked: the hub must have no keys left.
"""
from __future__ import annotations

import base64
import hashlib
import sys
from pathlib import Path

import base58

sys.path.insert(0, str(Path(__file__).parent))
from new_agent_key import CONTRACT, PARENT, ROLES  # noqa: E402

from kavren_api.chain import ChainError, NearChain  # noqa: E402

LIMITS = {"max_job_amount": str(5 * 10**24), "max_total_held": str(100 * 10**24), "eval_window_secs": 1800,
          "min_deadline_secs": 600, "max_deadline_secs": 604800, "max_attempts": 5}


def code_hash(path: str) -> str:
    return base58.b58encode(hashlib.sha256(Path(path).read_bytes()).digest()).decode()


def run(c: NearChain, hub_wasm: str, job_wasm: str, locked: bool, say=print, keys: dict | None = None) -> bool:
    hub, bad = c.contract_id, 0

    def check(what: str, ok: bool, detail: str = "") -> None:
        nonlocal bad
        bad += not ok
        say(f"{'OK  ' if ok else 'BAD '} {what}{': ' + detail if detail else ''}")

    want_hub, want_job = code_hash(hub_wasm), code_hash(job_wasm)
    acct = c._query({"request_type": "view_account", "finality": "final", "account_id": hub})
    check("hub code is hub.wasm", acct["code_hash"] == want_hub, f"{acct['code_hash']}, {int(acct['amount']) / 1e24:.3f} NEAR on the account")
    try:
        g = c._query({"request_type": "view_global_contract_code", "finality": "final", "code_hash": want_job})
        got = base58.b58encode(hashlib.sha256(base64.b64decode(g["code_base64"])).digest()).decode()
        check("job code is published and is job.wasm", got == want_job, got)
    except ChainError as e:
        check("job code is published and is job.wasm", False, str(e)[:160])
    check("hub creates jobs from that job code", c.view("get_job_code_hash", {}) == want_job)
    check("fixed limits: 5 NEAR per job, 100 NEAR in total", c.view("get_limits", {}) == LIMITS)
    guardian, stopped = c.view("get_guardian", {}), c.view("is_stopped", {})
    say(f"     guardian {guardian}; new jobs {'STOPPED' if stopped else 'open'}; jobs so far {c.view('get_job_count', {})}")

    full = c._query({"request_type": "view_access_key_list", "finality": "final", "account_id": hub})["keys"]
    if locked:
        check("nobody holds a key to the hub", not full, f"{len(full)} key(s)")
    else:
        say(f"     the hub still has {len(full)} key(s): not locked yet")
    for role, pk in (keys or {}).items():
        perm = c.get_access_key_permission(f"{role}.{PARENT}", pk)
        fc = perm.get("FunctionCall", {}) if isinstance(perm, dict) else {}
        ok = fc.get("receiver_id") == hub and sorted(fc.get("method_names", [])) == sorted(ROLES[role][2])
        check(f"{role} key can only call {', '.join(ROLES[role][2])}", ok, "" if ok else f"found {perm}")
    say("\nALL GOOD" if not bad else f"\n{bad} PROBLEM(S): stop here")
    return not bad


def local_keys() -> dict:
    """Public halves of the keys in ~/.kavren/v2 (the private halves never leave this function)."""
    from kavren_agents.common import KEY_DIR, load_env_file
    out = {}
    for role, (_, key_var, _) in ROLES.items():
        p = Path(KEY_DIR).expanduser() / f"{role}.env"
        if p.exists():
            out[role] = "ed25519:" + base58.b58encode(base58.b58decode(load_env_file(p)[key_var].split(":")[1])[32:]).decode()
    return out


if __name__ == "__main__":
    files = [a for a in sys.argv[1:] if not a.startswith("--")]
    if len(files) != 2:
        sys.exit(__doc__)
    ok = run(NearChain("", CONTRACT, finality="final"), files[0], files[1], "--locked" in sys.argv, keys=local_keys())
    sys.exit(0 if ok else 1)
