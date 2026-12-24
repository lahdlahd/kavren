# v1 contracts: internal security review

24 December 2026. Reviewed: `contract-v1/hub`, `contract-v1/job`, `contract-v1/types` as deployed on testnet (hub `J67dZhZR…`, job `Hsu3tpx4…`), all 1,068 lines.

**This is not an audit.** It was done by Claude, which also wrote the contracts, so it can share its own blind spots. An outside review is still needed before the limits are raised.

Every suspicion was tested against the compiled contracts; the tests are in `contract-v1/sim-tests/tests/review.rs`.

## Result

No way was found to steal money, pay twice, or send money to anyone but the job's provider or the owner's budget. Two weaknesses in the hub should be fixed before mainnet. The job contract needs no change.

| # | Finding | Severity | Status |
|---|---|---|---|
| 1 | The daily cap ignored storage fees | **High** | Fixed and tested in the simulator; going to a new testnet hub |
| 2 | No way back for a job whose creation report is lost | Medium (not reachable today) | Fixed and tested in the simulator; going to a new testnet hub |
| 3 | The contract files can't be rebuilt byte for byte on another computer | High for trust | CI now builds in NEAR's official container, twice, and compares |
| 4 | The evaluator's key runs out after about 400 calls, and nothing warns | Medium | `/health` and the log now warn below 0.05 NEAR |
| 5 | The guardian is the project's main account | Low | Decision for mainnet |

### 1. The daily cap ignored storage fees

Each job takes its price plus a storage fee from the budget. The cap counted only the price, and there is no smallest price. Someone holding a stolen agent key could open jobs worth almost nothing and burn the budget on fees. In the simulator, a 10 NEAR budget with a 2 NEAR daily cap lost 9.96 NEAR in one day, or in about 20 minutes when 100 jobs may run at once. The money goes to storage, not to the attacker, and can't be recovered. The simulator doesn't count the agent key's own fee allowance (0.25 NEAR by default), which would slow this down but isn't a rule the owner sets.

**Fix:** the cap counts everything that leaves the budget. The same attack now stops at 1.98 NEAR.

### 2. A lost creation report

After creating a job account, the hub waits for a report before marking the job active. If that report failed, the job's money could never come back: the hub refused both work and refunds for it. The report uses about a tenth of the gas it is given, so this can't be triggered today. But the hub can never be changed once locked, and network costs can change.

**Fix:** the hub accepts a refund from such a job after its deadline. Tested with the report lost, and with it arriving during or after the refund.

### 3. Rebuilding the files

A build in a different folder gave different files, because the compiler writes folder names into them. Nobody else can yet confirm that the deployed code comes from this source. **Fix:** the `release-files` job in CI builds both contracts in NEAR's official container, pinned by digest, from two different folders, and fails if the files differ. Only those files go to mainnet.

### 4. The evaluator's key

It was given 0.25 NEAR for fees. Ten evaluator calls in the live attack gallery cost 0.0057 NEAR, so it lasts about 400 calls, or roughly 200 jobs. When it runs out the evaluator goes silent, and providers who did good work aren't paid. **Fix:** the evaluator checks every 10 minutes what it can still spend. `/health` shows it, and both `/health` and the log warn below 0.05 NEAR.

### 5. The guardian

The guardian can only stop new jobs and deposits, but its key should not be the same everyday key that holds funds. On mainnet, use a separate account.

## Checked and found sound

- Money leaves a job only to its provider or to the owner's budget, whoever calls.
- Double payment, double refund, and races between verdict, payment, refund and sync, in random order.
- Forged verdicts, forged callbacks, fake job accounts, and re-initialising either contract.
- Transfers that bounce, and calls starved of gas (1 to 100 TGas).
- Storage charged against storage used, at the largest sizes allowed.
- The deployer can't take over jobs by creating `j<id>` accounts early: such a job isn't created and its money returns.

## Accepted, and stated publicly

- The evaluator is trusted. A silent one lets the buyer refund good work after 30 minutes.
- Anyone can fill the 100 NEAR limit with their own money and block new deposits for a while.
- If a transfer bounced and the job's own callback also failed, that job's money would stay in its account. This needs the callback to use ten times today's gas.
- After the lock, nothing can be fixed. A bug means stopping new jobs and moving to a new hub.
