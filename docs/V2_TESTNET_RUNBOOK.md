# The fixed hub on testnet: runbook

The first hub, `v1.lahd-kavren.testnet`, is locked, so the fixes from [V1_SECURITY_REVIEW.md](V1_SECURITY_REVIEW.md) go on a new one: **`v2.lahd-kavren.testnet`**. The job code is the one already published. Testnet tokens only.

"v1" in file names is the contract design; `v2` is only the name of this account. This hub has its own keys (`~/.kavren/v2`) and data (`~/.kavren-v2-testnet`), because an agent's key works on one hub only. **PowerShell** is the only place `near` runs; everything else is **WSL**, from `~/kavren-next`.

## A. Get the file and the NEAR

1. On GitHub, open the green CI run for this commit and download **kavren-release-files**. Unzip it into Downloads. It holds the hub and job files and `SHA256SUMS.txt`.
2. `sha256sum /mnt/c/Users/USER/Downloads/kavren-release-files/*.wasm` → the same values as `SHA256SUMS.txt` and the CI summary.
3. Take the unused budgets back from the old hub (PowerShell):
   ```
   near contract call-function as-transaction v1.lahd-kavren.testnet withdraw_budget base64-args 'eyJhZ2VudF9pZCI6ImJ1eWVyLWFnZW50LmxhaGQta2F2cmVuLnRlc3RuZXQiLCJhbW91bnQiOiIzMjAwMDAwMDAwMDAwMDAwMDAwMDAwMDAifQ==' prepaid-gas '100.0 Tgas' attached-deposit '1 yoctoNEAR' sign-as lahd-kavren.testnet network-config testnet sign-with-keychain send
   ```
   ```
   near contract call-function as-transaction v1.lahd-kavren.testnet withdraw_budget base64-args 'eyJhZ2VudF9pZCI6ImNsYXVkZS1idXllci5sYWhkLWthdnJlbi50ZXN0bmV0IiwiYW1vdW50IjoiMjAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwIn0=' prepaid-gas '100.0 Tgas' attached-deposit '1 yoctoNEAR' sign-as lahd-kavren.testnet network-config testnet sign-with-keychain send
   ```
4. Faucet: 5 NEAR to `lahd-kavren.testnet` (https://docs.near.org/getting-started/faucet).

## B. Deploy (PowerShell)

5. ```
   near account create-account fund-myself v2.lahd-kavren.testnet '3 NEAR' autogenerate-new-keypair --signature-scheme ed25519 save-to-keychain sign-as lahd-kavren.testnet network-config testnet sign-with-keychain send
   ```
6. With the hub file from step 1 in place of `HUB_FILE`:
   ```
   near contract deploy v2.lahd-kavren.testnet use-file "$env:USERPROFILE\Downloads\kavren-release-files\HUB_FILE" with-init-call new base64-args eyJndWFyZGlhbiI6ImxhaGQta2F2cmVuLnRlc3RuZXQiLCJqb2JfY29kZV9oYXNoIjoiSHN1M3RweDRTWEZCREh4QUJ6UFJzUXg4dU5kdUtWSmk1bUJQanBLb3piZWEifQ== prepaid-gas '30.0 Tgas' attached-deposit '0 NEAR' network-config testnet sign-with-keychain send
   ```

## C. Keys and site (WSL)

7. `scripts/v1_testnet.sh setup` (rebuilds the site for the new hub)
8. For each of `evaluator`, `provider-agent`, `buyer-agent`, `claude-buyer`: `.venv/bin/python scripts/new_agent_key.py <role>`, then the command it prints, in PowerShell.
9. `cp -p ~/.kavren/v1/stranger.env ~/.kavren/v2/` (the outsider account still has test NEAR)
10. `.venv/bin/python scripts/v1_check.py <hub file> /mnt/c/Users/USER/Downloads/kavren-job-v1.wasm` → `ALL GOOD`. The job file is the one already on testnet, not the new one from step 1.

## D. Tests

Start `scripts/v1_testnet.sh serve`, and fund the two budgets in the owner console as before.

| Test | How | Look for |
|---|---|---|
| Normal job | provider and buyer running, a CSV in `~/kavren-v2-demo/inbox` | `paid`, `accepted`; **Spent today shows about 0.264, not 0.24** (the first fix, live) |
| Attack gallery | `scripts/attack_gallery.py`, then `scripts/verify_attacks.py` | 39/39, all transactions match |
| Budget rules | `BUYER_OWNER_ACCOUNT_ID=lahd-kavren.testnet .venv/bin/python scripts/budget_rules_drill.py` | all five enforced |
| Deadline refund | `BUYER_OWNER_ACCOUNT_ID=lahd-kavren.testnet .venv/bin/python scripts/deadline_refund_drill.py` | `DEADLINE REFUND OK` |
| Evaluator warning | http://localhost:8000/health | `evaluator_fees_left_near` has a number |
| Claude through MCP | same connection as before | quote shows price, fee and total |

Not repeated, because the code behind them didn't change: fail-then-retry, the silent evaluator and file deletion.

## E. Before mainnet

- The mainnet files are the ones CI builds in the official container. They are new files, so **the job code also has to be published again** (about 7.3 NEAR, already in the mainnet estimate).
- The lock rehearsal passed on the first hub. Lock this one too once its tests pass.
