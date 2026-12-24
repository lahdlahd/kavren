"""Evaluator worker loop: evaluate + post verdicts, reveal canaries, apply retention.
Run: python -m kavren_api.worker   (one process; the reconciler pass repeats every 15 s)."""
from __future__ import annotations

import logging
import os
import time
from pathlib import Path

from . import backup
from .chain import NearChain
from .config import Settings
from .db import bind_contract, make_engine
from .service import Service
from .storage import LocalStorage

log = logging.getLogger("kavren.worker")


def run_once(svc: Service) -> dict:
    out = {"verdicts": [], "reveals": [], "deleted": []}
    try:
        out["verdicts"] = svc.process_pending()
        out["reveals"] = svc.reveal_finished()
        out["deleted"] = svc.apply_retention()
        svc.purge_auth()
        if out["deleted"] and svc.settings.database_url.startswith("sqlite:///"):
            backup.drop_deleted(svc.settings)  # a deleted file must not live on inside a backup
    except Exception:  # keep the loop alive; each item records its own error
        log.exception("worker pass failed")
    try:  # separate: an attestation problem can never hold up verdicts, reveals or retention
        out["attested"] = svc.verify_attestations()
    except Exception:
        log.exception("attestation pass failed")
    return out


def heartbeat_path(settings: Settings) -> Path:
    """Where the worker records that it is alive (read by /health and the supervisor)."""
    return Path(os.environ.get("WORKER_HEARTBEAT_FILE") or Path(settings.storage_dir).parent / "worker-heartbeat")


def beat(path: Path, now: float | None = None) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(".tmp")
    tmp.write_text(str(int(now if now is not None else time.time())))
    tmp.replace(path)


FEES_EVERY_SECS = 600
FEES_LOW = 5 * 10**22  # 0.05 NEAR: about 80 more verdicts or reveals


def fees_path(settings: Settings) -> Path:
    return heartbeat_path(settings).with_name("evaluator-fees-left")


def record_fees(svc: Service, path: Path) -> int | None:
    """Write down what the evaluator can still spend on fees, for /health, and warn while there's time."""
    try:
        left = svc.chain.evaluator_fees_left()
    except Exception as e:  # never let a check stop the evaluator
        log.warning("couldn't read the evaluator's remaining fees: %s", str(e)[:200])
        return None
    if left is None:
        return None
    path.write_text(str(left))
    if left < FEES_LOW:
        log.warning("the evaluator has only %.3f NEAR left for fees: add a new key or top it up, or verdicts will stop", left / 1e24)
    return left


def main() -> None:
    logging.basicConfig(level=logging.INFO)
    from .chain import quiet_rpc_race_noise
    quiet_rpc_race_noise()
    s = Settings.from_env()
    engine = make_engine(s.database_url)
    bind_contract(engine, s.contract_id)
    svc = Service(s, engine, LocalStorage(s.storage_dir),
                  NearChain(s.rpc_url, s.contract_id, s.evaluator_account_id, s.evaluator_fc_private_key))
    hb, fees_at = heartbeat_path(s), 0.0
    while True:
        r = run_once(svc)
        beat(hb)
        if time.time() >= fees_at:
            record_fees(svc, fees_path(s))
            fees_at = time.time() + FEES_EVERY_SECS
        if any(r.values()):
            log.info("%s", r)
        time.sleep(15)


if __name__ == "__main__":
    main()
