"""Database tables (SQLite locally, Postgres in deployment via DATABASE_URL)."""
from __future__ import annotations

from sqlalchemy import (BigInteger, Boolean, Column, Integer, LargeBinary, MetaData, String, Table, Text,
                        create_engine, insert, select)
from sqlalchemy.exc import IntegrityError

metadata = MetaData()

challenges = Table(
    "auth_challenges", metadata,
    Column("nonce_b64", String(64), primary_key=True),
    Column("account_id", String(64), nullable=False),
    Column("expires_at", BigInteger, nullable=False),
    Column("used", Boolean, nullable=False, default=False),
)

sessions = Table(
    "sessions", metadata,
    Column("token_sha256", String(64), primary_key=True),
    Column("account_id", String(64), nullable=False),
    Column("expires_at", BigInteger, nullable=False),
)

drafts = Table(
    "drafts", metadata,
    Column("draft_id", String(40), primary_key=True),
    Column("created_by", String(64), nullable=False),
    Column("created_at", BigInteger, nullable=False),
    Column("template_id", String(64), nullable=False),
    Column("spec_json", Text, nullable=False),
    Column("spec_hash", String(64), nullable=False),
    Column("input_hash", String(64), nullable=False),
    Column("work_hash", String(64), nullable=False),
    Column("canary_commitment", String(64), nullable=False),
    Column("canary_bytes", LargeBinary, nullable=False),  # SECRET until the job is final
    Column("input_rows", Integer, nullable=False),
    Column("work_rows", Integer, nullable=False),
    Column("files_deleted", Boolean, nullable=False, default=False),
)

jobs = Table(
    "jobs", metadata,
    Column("job_id", BigInteger, primary_key=True),
    Column("draft_id", String(40), nullable=False),
    Column("registered_at", BigInteger, nullable=False),
    Column("final_seen_at", BigInteger),
    Column("revealed_tx", String(64)),
)

submissions = Table(
    "submissions", metadata,
    Column("job_id", BigInteger, primary_key=True),
    Column("seq", Integer, primary_key=True),
    Column("output_hash", String(64), nullable=False),
    Column("uploaded_at", BigInteger, nullable=False),
    Column("state", String(16), nullable=False),  # pending | evaluated | sent | stale | expired
    Column("verdict", String(4)),
    Column("report_hash", String(64)),
    Column("report_json", Text),
    Column("verdict_tx", String(64)),
    Column("tries", Integer, nullable=False, default=0),
    Column("last_error", Text),
)


# What the provider says produced each submission (model, service, completion ids). A separate table so
# existing databases gain it via create_all without a migration. Unverified unless `verified` says so.
submission_provenance = Table(
    "submission_provenance", metadata,
    Column("job_id", BigInteger, primary_key=True),
    Column("seq", Integer, primary_key=True),
    Column("provenance_json", Text, nullable=False),
    Column("recorded_at", BigInteger, nullable=False),
)

# The evaluator's independent check of the provider's attestation evidence (see attest.py).
# status: verified | not_verified | retrying ; detail_json holds the public summary or the reason code.
provenance_checks = Table(
    "provenance_checks", metadata,
    Column("job_id", BigInteger, primary_key=True),
    Column("seq", Integer, primary_key=True),
    Column("status", String(16), nullable=False),
    Column("detail_json", Text, nullable=False),
    Column("tries", Integer, nullable=False, default=0),
    Column("checked_at", BigInteger, nullable=False),
)


# Which contract this database belongs to. Job ids restart at 0 on every new contract, so a database
# pointed at another one would mix up two different jobs with the same number.
deployment = Table(
    "deployment", metadata,
    Column("contract_id", String(64), primary_key=True),
)


class WrongContract(RuntimeError):
    pass


def bind_contract(engine, contract_id: str) -> None:
    """Tie an empty database to `contract_id`, or refuse one that already belongs to another."""
    try:
        _bind(engine, contract_id)
    except IntegrityError:  # the API and the worker started together on an empty database
        _bind(engine, contract_id)


def _bind(engine, contract_id: str) -> None:
    with engine.begin() as c:
        rows = [r.contract_id for r in c.execute(select(deployment)).all()]
        if rows == [contract_id]:
            return
        if rows or c.execute(select(jobs.c.job_id).limit(1)).first():
            raise WrongContract(f"this database holds jobs of {rows[0] if rows else 'an earlier contract'}, not {contract_id}; "
                                "set DATABASE_URL and STORAGE_DIR to new locations")
        c.execute(insert(deployment).values(contract_id=contract_id))


def make_engine(url: str):
    if url.startswith("sqlite:///"):
        import os
        path = url[len("sqlite:///"):]
        if path and path != ":memory:":
            os.makedirs(os.path.dirname(os.path.abspath(path)), exist_ok=True)
        engine = create_engine(url, connect_args={"check_same_thread": False})
    else:
        engine = create_engine(url, pool_pre_ping=True)
    metadata.create_all(engine)
    return engine
