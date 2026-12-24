#!/usr/bin/env bash
# Run KAVREN v1 on this computer against testnet. Run it from the repo folder, in WSL.
#
#   scripts/v1_testnet.sh setup             once: install everything and build the site
#   scripts/v1_testnet.sh serve             website + API + evaluator, at http://localhost:8000
#   scripts/v1_testnet.sh api-only          the same without the evaluator (for the timeout drill)
#   scripts/v1_testnet.sh serve-delete-now  the same, deleting private files as soon as a job ends (for the deletion drill)
#   scripts/v1_testnet.sh provider          the provider agent
#   scripts/v1_testnet.sh buyer             the buyer agent (drop CSV files into ~/kavren-v2-demo/inbox)
#
# Keys are read from ~/.kavren/v2/*.env. Data lives in ~/.kavren-v2-testnet, apart from everything else.
set -euo pipefail
cd "$(dirname "$0")/.."
HUB="${KAVREN_CONTRACT_ID:-v2.lahd-kavren.testnet}"
case "$HUB" in *.testnet) ;; *) echo "refusing: $HUB is not on testnet" >&2; exit 1 ;; esac
export KAVREN_KEY_DIR="${KAVREN_KEY_DIR:-$HOME/.kavren/v2}"
KEYS="$KAVREN_KEY_DIR"
DATA="${KAVREN_DATA_DIR:-$HOME/.kavren-v2-testnet}"
PY=.venv/bin/python
export KAVREN_API_URL="${KAVREN_API_URL:-http://127.0.0.1:8000}"

service_env() {
  mkdir -p "$DATA" && chmod 700 "$DATA"
  set -a
  . "$KEYS/evaluator.env"
  [ -f "$HOME/.kavren/evaluator-near-ai.env" ] && . "$HOME/.kavren/evaluator-near-ai.env"
  KAVREN_CONTRACT_ID="$HUB" DATABASE_URL="sqlite:///$DATA/kavren.db" STORAGE_DIR="$DATA/files" BACKUP_DIR="$DATA/backups"
  AUTH_RECIPIENT=kavren-api WEB_DIR="$PWD/web/out" HOST=127.0.0.1 PORT=8000 FILE_RETENTION_DAYS="${1:-7}"
  set +a
  [ -d web/out ] || echo "note: web/out is missing, so there is no website (run setup)"
}

case "${1:-}" in
  setup)
    python3 -m venv .venv
    .venv/bin/pip install -q -e kavren_core -e api -e agents
    if command -v npm >/dev/null && [ "$(node -p 'process.versions.node.split(".")[0]')" -ge 20 ]; then
      (cd web && npm ci --no-audit --no-fund --silent && NEXT_PUBLIC_API_URL=same-origin NEXT_PUBLIC_CONTRACT_ID="$HUB" npm run build >/dev/null)
      echo "website built"
    else
      echo "Node.js 20 or newer isn't installed here, so the website wasn't built"
    fi
    echo "setup done"
    ;;
  serve) service_env; exec $PY -m kavren_api.supervise ;;
  serve-delete-now) service_env 0; exec $PY -m kavren_api.supervise ;;
  api-only) service_env; exec $PY -m uvicorn kavren_api.main:create_app --factory --host 127.0.0.1 --port 8000 ;;
  provider) exec .venv/bin/kavren-provider ;;
  buyer)
    export INBOX_DIR="$HOME/kavren-v2-demo/inbox" OUTBOX_DIR="$HOME/kavren-v2-demo/outbox"
    mkdir -p "$INBOX_DIR" "$OUTBOX_DIR"
    exec .venv/bin/kavren-buyer ;;
  *) sed -n '2,13p' "$0"; exit 1 ;;
esac
