# v1 on testnet: runbook

> History: this is the first hub, now locked. The scripts now default to its successor: see [V2_TESTNET_RUNBOOK.md](V2_TESTNET_RUNBOOK.md). To use them on this hub, set `KAVREN_CONTRACT_ID=v1.lahd-kavren.testnet`, `KAVREN_KEY_DIR=~/.kavren/v1` and `KAVREN_DATA_DIR=~/.kavren-v1-testnet`.

**Run on 23–24 December 2026, except steps 24 and 25** (the emergency stop, which would end this hub as a demo). Results: [V1_LIVE_RUNS.md](V1_LIVE_RUNS.md).

Everything here uses test tokens. The live site, `main` and the earlier contract are not touched: v1 runs from its own folder (`~/kavren-next`), with its own keys (`~/.kavren/v1`) and data (`~/.kavren-v1-testnet`).

**PowerShell** = Windows PowerShell, the only place `near` runs. **WSL** = Ubuntu. Do one step at a time and check the result before the next.

Files in `Downloads`:

| File | SHA-256 | On-chain code hash |
|---|---|---|
| `kavren-job-v1.wasm` | `fac4e25faf898527ed8ad4f1147adc4477fa55b853776529a9c80962e611f113` | `Hsu3tpx4SXFBDHxABzPRsQx8uNduKVJi5mBPjpKozbea` |
| `kavren-hub-v1.wasm` | `fde6142dab90085f771b0ce181a60e949cab0a8535e0ce5b3b9c1e4ff433b287` | `J67dZhZRX7nK3Cbe42cJ7fH6GgHRqJEb1NjGTVPrSDKC` |

## A. Prepare (WSL)

1. `git worktree add ~/kavren-next next` (from `~/kavren`)
2. `cd ~/kavren-next && scripts/v1_testnet.sh setup` → ends with `setup done`
3. `sha256sum /mnt/c/Users/USER/Downloads/kavren-*-v1.wasm` → the two hashes above

## B. Deploy (PowerShell)

4. **Publish the job code** (about 7.3 NEAR, not refundable):
   ```
   near contract deploy-as-global use-file "$env:USERPROFILE\Downloads\kavren-job-v1.wasm" as-global-hash lahd-kavren.testnet network-config testnet sign-with-keychain send
   ```
5. **Create the hub's account** (3 NEAR):
   ```
   near account create-account fund-myself v1.lahd-kavren.testnet '3 NEAR' autogenerate-new-keypair --signature-scheme ed25519 save-to-keychain sign-as lahd-kavren.testnet network-config testnet sign-with-keychain send
   ```
6. **Deploy and initialise the hub in one transaction:**
   ```
   near contract deploy v1.lahd-kavren.testnet use-file "$env:USERPROFILE\Downloads\kavren-hub-v1.wasm" with-init-call new base64-args eyJndWFyZGlhbiI6ImxhaGQta2F2cmVuLnRlc3RuZXQiLCJqb2JfY29kZV9oYXNoIjoiSHN1M3RweDRTWEZCREh4QUJ6UFJzUXg4dU5kdUtWSmk1bUJQanBLb3piZWEifQ== prepaid-gas '30.0 Tgas' attached-deposit '0 NEAR' network-config testnet sign-with-keychain send
   ```
   The encoded text is `{"guardian":"lahd-kavren.testnet","job_code_hash":"Hsu3tpx4SXFBDHxABzPRsQx8uNduKVJi5mBPjpKozbea"}`.

## C. Keys (WSL makes each one, PowerShell attaches it)

7. For each of `evaluator`, `provider-agent`, `buyer-agent`, `claude-buyer`: run `.venv/bin/python scripts/new_agent_key.py <role>` in WSL, then the command it prints in PowerShell.
8. **Check everything** (WSL):
   ```
   .venv/bin/python scripts/v1_check.py /mnt/c/Users/USER/Downloads/kavren-hub-v1.wasm /mnt/c/Users/USER/Downloads/kavren-job-v1.wasm
   ```
   → `ALL GOOD`. Don't go on otherwise.

## D. Run it (WSL, one tab each)

9. `scripts/v1_testnet.sh serve`, then open http://localhost:8000
10. **Fund the budget** in the owner console with Meteor: agent `buyer-agent.lahd-kavren.testnet`, 1 NEAR per job, 2 per day, 2 jobs at once, provider `provider-agent.lahd-kavren.testnet`, evaluator `evaluator.lahd-kavren.testnet`, `contacts-v1`, 24 hours, 3 attempts. Add **1.5 NEAR**.
11. `scripts/v1_testnet.sh provider` and `scripts/v1_testnet.sh buyer`

## E. Tests

| # | Test | How | Needs |
|---|---|---|---|
| 12 | Normal job | `mkdir -p ~/kavren-v1-demo/inbox && cp fixtures/contacts/input.csv ~/kavren-v1-demo/inbox/first.csv` → provider log says `paid` | serve, provider, buyer |
| 13 | Fail, retry, pass | `.venv/bin/python scripts/v1_drills.py retry` | serve; provider stopped until told; buyer stopped |
| 14 | Attack gallery (39 checks) | `.venv/bin/python scripts/new_stranger.py`, fund it, then `.venv/bin/python scripts/attack_gallery.py`, then `.venv/bin/python scripts/verify_attacks.py` | serve; provider and buyer stopped |
| 15 | Budget rules and daily cap | `BUYER_OWNER_ACCOUNT_ID=lahd-kavren.testnet .venv/bin/python scripts/budget_rules_drill.py` | at least one job today |
| 16 | Deadline refund | `BUYER_OWNER_ACCOUNT_ID=lahd-kavren.testnet .venv/bin/python scripts/deadline_refund_drill.py` | serve; provider stopped |
| 17 | Silent evaluator refund | `.venv/bin/python scripts/v1_drills.py timeout` | `api-only` instead of serve; provider stopped |
| 18 | Claude hires through MCP | see `AGENTS.md` | serve, provider |
| 19 | File deletion | `.venv/bin/python scripts/v1_drills.py deletion`, then `scripts/v1_testnet.sh serve-delete-now` when it says so | serve stopped; every job finished |

The daily cap in step 10 may stop later tests. If one says "max_per_day reached", raise the cap in the owner console. The deletion test shortens the 7-day waiting time to zero: it shows that deletion works, not that 7 days have passed.

## F. Mainnet lock rehearsal (last, permanent)

20. List the hub's keys (PowerShell): `near account list-keys v1.lahd-kavren.testnet network-config testnet now`
21. Delete every key listed: `near account delete-keys v1.lahd-kavren.testnet public-keys <key> network-config testnet sign-with-keychain send`
22. `scripts/v1_check.py … --locked` → `nobody holds a key to the hub`, `ALL GOOD`
23. Run one normal job again (step 12): it must still work.
24. Pull the stop switch (PowerShell):
    ```
    near contract call-function as-transaction v1.lahd-kavren.testnet stop_new_jobs json-args '{}' prepaid-gas '30.0 Tgas' attached-deposit '1 yoctoNEAR' sign-as lahd-kavren.testnet network-config testnet sign-with-keychain send
    ```
25. A new job must be refused, and the owner console must still let you withdraw the budget.
