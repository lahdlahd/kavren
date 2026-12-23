"""The deployment check must notice each thing that can be wrong."""
import base64
import sys
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "scripts"))
import v1_check  # noqa: E402
from new_agent_key import PARENT, ROLES  # noqa: E402

HUB = "v1.lahd-kavren.testnet"


class Net:
    contract_id = HUB

    def __init__(self, hub, job):
        self.hub_hash, self.job_code, self.job_hash = v1_check.code_hash(hub), Path(job).read_bytes(), v1_check.code_hash(job)
        self.limits, self.keys = dict(v1_check.LIMITS), []
        self.perm = {"FunctionCall": {"receiver_id": HUB, "method_names": ROLES["evaluator"][2]}}

    def _query(self, p):
        return {"view_account": {"code_hash": self.hub_hash, "amount": str(3 * 10**24)}, "view_access_key_list": {"keys": self.keys},
                "view_global_contract_code": {"code_base64": base64.b64encode(self.job_code).decode()}}[p["request_type"]]

    def view(self, m, a):
        return {"get_job_code_hash": self.job_hash, "get_limits": self.limits, "get_guardian": "g", "is_stopped": False, "get_job_count": 0}[m]

    def get_access_key_permission(self, account, pk):
        assert account == f"evaluator.{PARENT}"
        return self.perm


@pytest.mark.parametrize("wrong", [None, "hub", "job_code", "job_hash", "limits", "keys", "perm", "receiver"])
def test_each_problem_is_reported(tmp_path, wrong):
    hub, job = tmp_path / "hub.wasm", tmp_path / "job.wasm"
    hub.write_bytes(b"hub")
    job.write_bytes(b"job")
    n = Net(hub, job)
    if wrong == "hub":
        n.hub_hash = "x"
    elif wrong == "job_code":
        n.job_code = b"other"
    elif wrong == "job_hash":
        n.job_hash = "x"
    elif wrong == "limits":
        n.limits["max_job_amount"] = "1"
    elif wrong == "keys":
        n.keys = [{"public_key": "k"}]
    elif wrong == "perm":
        n.perm = "FullAccess"
    elif wrong == "receiver":
        n.perm["FunctionCall"]["receiver_id"] = "kavren.lahd-kavren.testnet"
    assert v1_check.run(n, hub, job, locked=True, say=lambda s: None, keys={"evaluator": "pk"}) is (wrong is None)
