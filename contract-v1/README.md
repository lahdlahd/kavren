# KAVREN v1 contracts (mainnet release 1)

**Status: tested on NEAR testnet, reviewed internally ([review](../docs/V1_SECURITY_REVIEW.md)), not audited, not on mainnet.** The API, agents and site in this branch use these contracts. The live testnet contract is still `../contract`, unchanged.

| Contract | Account | Holds |
|---|---|---|
| **Hub** (`hub/`) | `v1.<name>` | Owners' budgets and rules. Creates jobs. The one door agents use |
| **Job** (`job/`) | `j<id>.v1.<name>`, one per job | That job's escrow, terms, verdicts and final record |

A job account has no access keys, and its code is fixed by hash. The escrow has two exits, both fixed when the job is created: the job's provider, after a PASS from the job's evaluator, or the owner's budget, when a refund condition holds. **Anyone can trigger either exit, and the caller never receives anything.**

## What changed from the testnet contract

| | Testnet contract | v1 |
|---|---|---|
| Escrow | One shared account | One account per job |
| Admin | Can choose the evaluator for all new jobs | **None.** The owner's policy names the evaluator |
| Limits | Admin can change them | Constants: 5 NEAR per job, 100 NEAR held in total |
| Spending rules | Per job, open jobs | Also a cap per UTC day (`max_per_day`), counting payments and job fees |
| Emergency | None | A guardian can stop new jobs and deposits, once and for good. Nothing else |
| Payment | `withdraw()` pays everything owed | `claim(job_id)` pays one job |
| Policy updates | Could use storage nobody had paid for | Largest size paid for up front |
| Failed transfers | Not handled | Money goes back to where it was, and the step can be repeated |

## Calls

| Hub method | Who | Notes |
|---|---|---|
| `fund_budget`, `update_policy`, `revoke_agent`, `withdraw_budget` | owner | full-access key (deposit or 1 yocto) |
| `create_job` | the budget's agent | function-call key. Resolves to the job id, or `null` if the account couldn't be created (the money is back in the budget) |
| `submit_work` | the job's provider | function-call key |
| `submit_verdict`, `reveal_canaries` | the job's evaluator | function-call key |
| `claim`, `refund_job` | **anyone** | also callable directly on the job account, without the hub |
| `sync_job` | **anyone** | repairs the hub's books if the report after a PASS was missed. The evaluator does this automatically |
| `stop_new_jobs` | guardian | 1 yocto, one way |

The hub's calls to a job carry borsh arguments, not JSON. That keeps a JSON parser out of the job contract, whose size sets the publishing cost (73 KB, about 7.3 NEAR). Results, events and views are JSON everywhere.

Agents call the hub, not the job, because a function-call key works on one contract only. The hub passes on who called, and the job decides whether they may.

`get_job` on the job account returns the same fields as the testnet contract's `get_job`. New statuses: `Paying`, `Paid`, `Refunding`. As before, `Passed` means **released**, not paid.

## When a step fails midway

| Step that fails | Result |
|---|---|
| Creating the job account | Payment and job storage return to the budget; the day's spending is restored |
| Paying the provider | Job goes back to `Passed`; claim again |
| Returning a refund | Job goes back to `Open` or `Submitted`; refund again |
| Telling the hub about a PASS | The provider can still claim; anyone calls `sync_job` |
| Paying out a budget withdrawal | The budget is restored |

## Known limits

- **The evaluator is still trusted.** A dishonest evaluator working with an allowed provider could pass bad work. The loss is bounded by that budget's rules, including the daily cap.
- **An owner could name an evaluator they control.** The contract can't detect that, so the provider agent refuses any evaluator not listed in its `ACCEPTED_EVALUATORS`. Other providers must do the same.
- **If the evaluator goes silent for 30 minutes, the buyer can refund,** even if the work was good.
- **The 100 NEAR limit is first come, first served.** Someone could fill it with their own money and block new deposits. They'd gain nothing and could be waited out, and running jobs aren't affected.
- **Around midnight UTC,** an agent can spend one day's cap and then the next.
- **Storage for finished jobs isn't returned** (about 0.023 NEAR with a 1 KB spec). It keeps the public record alive.
- **Once the hub's keys are deleted, nothing can be fixed.** A bug means stopping new jobs and moving to a v2.

## Tests

```
./build.sh                                   # needs wasm-opt: npm i -g binaryen@134.0.0
cd sim-tests && KAVREN_V1_WASM=../target/near cargo test -- --nocapture
```

- **`sim-tests/`** runs the compiled contracts in NEAR's own virtual machine, across separate accounts, and compares the books with real balances. It covers every rule, failed steps, 150 races in random order, every gas amount from 1 to 100 TGas, the largest sizes allowed, and 40 random histories.
- **`../agents/tests/test_real_contracts.py`** runs the real agents, API and evaluator against these compiled contracts, including the attack gallery, through `sim-tests`' `sim-server`.
- **`sandbox-tests/`** runs on a real local NEAR node with real access keys and a hub whose keys have been deleted. It runs in CI.
- **Planted bugs:** 27 deliberate bugs were added one at a time (skipped checks, double payments, open callbacks, undercharged storage), and the simulator suite failed on every one. The first run missed four, and tests were added for them.
