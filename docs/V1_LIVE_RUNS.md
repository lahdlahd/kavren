# v1 on NEAR testnet: what was run

23–24 December 2026, following [V1_TESTNET_RUNBOOK.md](V1_TESTNET_RUNBOOK.md). Times are Lagos (UTC+1). Everything here is testnet: no real money.

**Not done yet:** the emergency stop on testnet, an outside security review, and mainnet. The API, evaluator and agents ran on one laptop, not on a public host, and one person controlled every account.

## Deployment

| Step | Transaction |
|---|---|
| Job code published as a global contract, code hash `Hsu3tpx4SXFBDHxABzPRsQx8uNduKVJi5mBPjpKozbea` | [HnrkpW81…](https://testnet.nearblocks.io/txns/HnrkpW81Fm5ZuKdRW37DeBWR1LWbhj9wPwiWzV5KBPZj) |
| Hub account [`v1.lahd-kavren.testnet`](https://testnet.nearblocks.io/address/v1.lahd-kavren.testnet) created | [H2GwXbWN…](https://testnet.nearblocks.io/txns/H2GwXbWNH3QYkfG1uDwTJWysFFPPNjYgwQ52fPH3uscc) |
| Hub deployed and initialised in one transaction, code hash `J67dZhZRX7nK3Cbe42cJ7fH6GgHRqJEb1NjGTVPrSDKC` | [2qHNPCE1…](https://testnet.nearblocks.io/txns/2qHNPCE1KA71DosKwE2HRd1ZP7tw9nWr4L6Gyy9R7GkF) |
| Hub's only key deleted (24 Dec, after job 7) | on the [hub's page](https://testnet.nearblocks.io/address/v1.lahd-kavren.testnet) |

`scripts/v1_check.py` compared the chain with the two files before the first job and again after the lock: code, limits, guardian and the scope of all four agent keys matched. After the lock it found no key on the hub.

## Jobs

Each job has its own account; its page lists every transaction. The price was 0.24 NEAR each time. Input: the 20-row `fixtures/contacts/input.csv`.

| Job | What it showed | Result |
|---|---|---|
| [`j0`](https://testnet.nearblocks.io/address/j0.v1.lahd-kavren.testnet) | Buyer and provider agents, no human step after the file was dropped in | PASS on the first submission. Hired 21:12:38 ([HYMVsczT…](https://testnet.nearblocks.io/txns/HYMVsczT2DdFVfSsKW5dguyRQCdvCmEuWh44uJVNLidN)), submitted 21:13:51 ([5455emg1…](https://testnet.nearblocks.io/txns/5455emg11RC3KFzVzo9k2fxGGkLmjHTV5QpTe7BQVR9q)), accepted by the buyer after its own re-check 21:14:15, paid 21:14:29 ([HFdwwJr2…](https://testnet.nearblocks.io/txns/HFdwwJr2nSLpFCF6mxwFsmFf6QKKp527qQWbPyY3yYbp)) |
| [`j1`](https://testnet.nearblocks.io/address/j1.v1.lahd-kavren.testnet) | A file with rows missing, then the real provider | FAIL with the money still locked ([EVM2oSiQ…](https://testnet.nearblocks.io/txns/EVM2oSiQtfEHuTP7ck9UTM6h7M9WSZoqrzzK1o5eVwSh)), then PASS and paid |
| [`j2`](https://testnet.nearblocks.io/address/j2.v1.lahd-kavren.testnet), [`j3`](https://testnet.nearblocks.io/address/j3.v1.lahd-kavren.testnet), [`j4`](https://testnet.nearblocks.io/address/j4.v1.lahd-kavren.testnet) | Attack gallery: a cheating provider and an outsider | 39 of 39 checks as promised; see [ATTACKS.md](ATTACKS.md). Jobs 2 and 3 refunded, job 4 (honest, then attacked) paid |
| [`j5`](https://testnet.nearblocks.io/address/j5.v1.lahd-kavren.testnet) | Nobody works on it | Early refund refused ([CiEPV45s…](https://testnet.nearblocks.io/txns/CiEPV45s7JwFpoXRZ2VoRYR3QT5v2FeoGCBPKbdpWoog)), late submission refused ([7qV5Bvk4…](https://testnet.nearblocks.io/txns/7qV5Bvk41PArWRkK5RvdpZbeQ4zpMgMwNUYx8d8UxBWe)), refunded after the deadline ([Yxt8TJes…](https://testnet.nearblocks.io/txns/Yxt8TJes1vswc1iA6u6GqCp2LQTMEs4TCAjE3aPVN7e)) |
| [`j6`](https://testnet.nearblocks.io/address/j6.v1.lahd-kavren.testnet) | Good work, but the evaluator is switched off | Early refund refused, refunded after 30 minutes ([5m5V1nLy…](https://testnet.nearblocks.io/txns/5m5V1nLympdsJeeRbCauw7J6b9tpwtrtiGDJfW7ePhvg)). The provider was not paid: that is a known limit |
| [`j7`](https://testnet.nearblocks.io/address/j7.v1.lahd-kavren.testnet) | Claude Desktop hires through MCP with its own account and budget | Quoted, hired, waited, re-checked and accepted by itself; paid |
| [`j8`](https://testnet.nearblocks.io/address/j8.v1.lahd-kavren.testnet) | A normal job after the hub's key was deleted | PASS, re-checked by the buyer, paid |

## The owner's rules

`scripts/budget_rules_drill.py`, 24 December. Each call broke exactly one rule and was refused on-chain.

| Rule | Transaction |
|---|---|
| Most per job | [5MaouZ5e…](https://testnet.nearblocks.io/txns/5MaouZ5edUA228JmyYt5WvAnv5GHY2c3r7xz1Y97cXQJ) |
| Allowed providers | [2Jdj1h5j…](https://testnet.nearblocks.io/txns/2Jdj1h5j6Z14vstrkpEurDcKRwuJPVvCC7ebkcofFzjK) |
| Allowed job types | [AQBTv5o6…](https://testnet.nearblocks.io/txns/AQBTv5o6GR5ytLg9eq1x4KKfRuzKvxv2FPY7HMQLrC9r) |
| Most per day | [AYQyW164…](https://testnet.nearblocks.io/txns/AYQyW164KdVC6yJjTQMFS9TCrVW9vXRMrGGkrHGu4PKw) |
| Expiry | [3eiSfXhc…](https://testnet.nearblocks.io/txns/3eiSfXhcsJWrb6Bvix71XnBGc3K7JUfQvyN3x5W7zhMv) |

The owner funded and withdrew budgets with a real wallet (Meteor) in the owner console.

## Deleting private files

With the waiting time set to 0 days instead of 7, the service deleted all 4 stored files and the backup that held them. This shows that deletion works, not that 7 days have passed.

## Found while testing, and fixed on this branch

None of these needed a contract change.

- **No backup was ever made if the service restarted at least once a day.** The first one now comes a minute after start-up when the newest is a day old or missing.
- **With 0 days' retention, the replacement backup deleted itself** and the clean-up step reported an error.
- **The tools quoted the price without the job fee** (about 0.024 NEAR of on-chain storage per job, not refunded). Claude noticed the difference and couldn't explain it. The quote now shows the fee and the total.
- **The owner console kept the amount in the box after a deposit,** which led to a double deposit into the wrong budget. The money was withdrawn again. The box is now cleared.
- **The deletion drill counted files after the service had already deleted them.** It now counts, and makes a backup, first.
