"""Create a throwaway "stranger" for the attack gallery (testnet only).

    .venv/bin/python scripts/new_stranger.py

The stranger is an implicit NEAR account: its name is its public key, and it exists as soon as
someone sends it NEAR. It holds a full-access key to ITSELF only, so it can attack every contract
the way any outsider could. The key goes to ~/.kavren/v2/stranger.env (mode 0600) and is never
printed. Never send it anything but a little testnet NEAR.
"""
from __future__ import annotations

import os
import sys
from pathlib import Path

import base58
from nacl.signing import SigningKey


def main() -> None:
    d = Path(os.environ.get("KAVREN_KEY_DIR", "~/.kavren/v2")).expanduser()
    d.mkdir(mode=0o700, parents=True, exist_ok=True)
    out = d / "stranger.env"
    if out.exists():
        sys.exit(f"{out} already exists; refusing to overwrite it")
    sk = SigningKey.generate()
    pk = bytes(sk.verify_key)
    with os.fdopen(os.open(out, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), "w") as f:
        f.write(f"STRANGER_ACCOUNT_ID={pk.hex()}\nSTRANGER_PRIVATE_KEY=ed25519:{base58.b58encode(bytes(sk) + pk).decode()}\n")
    payer = os.environ.get("KAVREN_PARENT_ACCOUNT", "lahd-kavren.testnet")
    print(f"Private key saved to {out} (mode 0600). It was NOT printed.\n\nStranger account: {pk.hex()}\n")
    print("Run this in Windows PowerShell to give it 0.5 testnet NEAR:\n")
    print(f"near tokens {payer} send-near {pk.hex()} '0.5 NEAR' network-config testnet sign-with-keychain send")


if __name__ == "__main__":
    main()
