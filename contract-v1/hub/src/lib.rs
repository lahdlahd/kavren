//! KAVREN v1 hub: owners' budgets and rules, job creation, and the single door agents use.
//!
//! Each job's escrow lives in its own account, `j<id>.<hub>`, created here with code fixed
//! by hash and no access keys (see the job contract). The hub holds only budgets.
//!
//! Trust model:
//!   - There is no admin. Limits are constants, and the owner's policy names the evaluator.
//!   - The guardian can do one thing: stop NEW jobs and deposits, permanently. It can't
//!     touch budgets, jobs or payments, and running jobs finish normally.
//!   - The hub does not check that the evaluator judged honestly. The job only accepts a
//!     verdict from its own evaluator, bound to the exact current submission.
//!
//! Job creation, verdicts and refunds span two accounts, so they take several steps. The
//! hub's books change only when the other side reports success; `sync_job` lets anyone
//! repair a missed report.

use kavren_v1_types::{is_hash, job_account_name, now, JobStatus, JobTerms, Verdict};
use near_sdk::json_types::{Base58CryptoHash, Base64VecU8, U128};
use near_sdk::serde_json::{json, Value};
use near_sdk::store::LookupMap;
use near_sdk::{
    assert_one_yocto, borsh, env, near, require, AccountId, BorshStorageKey, CryptoHash, Gas, NearToken, PanicOnDefault,
    Promise, PromiseError,
};

// ------------------------------------------------------------------ fixed limits

const NEAR: u128 = 1_000_000_000_000_000_000_000_000;

/// Largest payment for one job.
pub const MAX_JOB_AMOUNT: u128 = 5 * NEAR;
/// Most the protocol will hold at once: all budgets plus all open escrow.
pub const MAX_TOTAL_HELD: u128 = 100 * NEAR;
pub const EVAL_WINDOW_SECS: u64 = 30 * 60;
pub const MIN_DEADLINE_SECS: u64 = 10 * 60;
pub const MAX_DEADLINE_SECS: u64 = 7 * 24 * 3600;
pub const MAX_ATTEMPTS: u8 = 5;
pub const MAX_OPEN_JOBS: u32 = 100;
pub const MAX_SPEC_BYTES: usize = 2048;
pub const MAX_LIST_ITEMS: usize = 16;
pub const MAX_ID_BYTES: usize = 64;
const DAY: u64 = 24 * 3600;

/// Charged once per budget and sized for the largest policy, so that later policy updates
/// can never use storage that someone else's money pays for.
pub const BUDGET_STORAGE_BYTES: u128 = 3_000;
/// Job account: account record, code reference, state key and fixed-size fields.
const JOB_BASE_BYTES: u128 = 400;
/// Job account: one verdict record, and the current submission's hash and time.
const JOB_VERDICT_BYTES: u128 = 150;
const JOB_SUBMISSION_BYTES: u128 = 80;

const GAS_JOB_NEW: Gas = Gas::from_tgas(10);
const GAS_JOB_CALL: Gas = Gas::from_tgas(10);
const GAS_JOB_REVEAL: Gas = Gas::from_tgas(20);
const GAS_JOB_REFUND: Gas = Gas::from_tgas(40);
const GAS_JOB_CLAIM: Gas = Gas::from_tgas(20);
const GAS_CALLBACK: Gas = Gas::from_tgas(8);

// ------------------------------------------------------------------ types

#[near(serializers = [json, borsh])]
#[derive(Clone, Debug, PartialEq)]
pub struct Policy {
    pub max_per_job: U128,
    /// Most the agent may take out of the budget per UTC day: payments plus every job's
    /// storage. Refunds don't give it back.
    pub max_per_day: U128,
    pub max_open_jobs: u32,
    pub allowed_templates: Vec<String>,
    pub allowed_providers: Vec<AccountId>,
    /// Judges every job opened under this policy. Existing jobs keep the one they started with.
    pub evaluator_id: AccountId,
    pub max_deadline_secs: u64,
    pub max_attempts: u8,
    pub expires_at: u64,
}

#[near(serializers = [json, borsh])]
#[derive(Clone, Debug, PartialEq)]
pub struct Budget {
    pub owner_id: AccountId,
    pub agent_id: AccountId,
    /// Unlocked funds the agent may commit to jobs and the owner may withdraw.
    pub balance: U128,
    pub open_jobs: u32,
    /// UTC day number that `spent_today` belongs to.
    pub spend_day: u64,
    pub spent_today: U128,
    pub revoked: bool,
    pub policy: Policy,
}

/// The hub's own view of a job. The job account is the source of truth for everything else.
#[near(serializers = [json, borsh])]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// The job account is being created.
    Creating,
    /// Escrow is in the job account.
    Active,
    /// PASS recorded: the money belongs to the provider.
    Passed,
    Refunded,
    /// The account couldn't be created; everything went back to the budget.
    NotCreated,
}

#[near(serializers = [json, borsh])]
#[derive(Clone, Debug, PartialEq)]
pub struct JobRef {
    pub owner_id: AccountId,
    pub agent_id: AccountId,
    pub provider_id: AccountId,
    pub amount: U128,
    pub phase: Phase,
}

#[near(serializers = [json])]
#[derive(Clone, Debug, PartialEq)]
pub struct JobRefView {
    pub job_id: u64,
    pub account_id: AccountId,
    #[serde(flatten)]
    pub job: JobRef,
}

#[near(serializers = [json])]
pub struct CreateJobArgs {
    pub owner_id: AccountId,
    pub provider_id: AccountId,
    pub amount: U128,
    pub template_id: String,
    pub spec_json: String,
    pub draft_id: String,
    pub input_hash: String,
    pub work_hash: String,
    pub canary_commitment: String,
    pub deadline: u64,
    pub max_attempts: u8,
}

/// deposited == withdrawn + budgets + escrow + released + storage
#[near(serializers = [json, borsh])]
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Totals {
    pub deposited: U128,
    pub withdrawn: U128,
    /// Held here, unlocked.
    pub budgets: U128,
    /// Held in job accounts, not yet decided.
    pub escrow: U128,
    /// Owned by providers after a PASS (collected or not).
    pub released: U128,
    /// Storage paid for budgets and jobs, and 1-yocto confirmations.
    pub storage: U128,
}

#[near(serializers = [json])]
pub struct Limits {
    pub max_job_amount: U128,
    pub max_total_held: U128,
    pub eval_window_secs: u64,
    pub min_deadline_secs: u64,
    pub max_deadline_secs: u64,
    pub max_attempts: u8,
}

#[near(event_json(standard = "kavren"))]
pub enum Event {
    #[event_version("2.0.0")]
    BudgetFunded { owner_id: AccountId, agent_id: AccountId, amount: U128, storage_cost: U128 },
    #[event_version("2.0.0")]
    PolicyUpdated { owner_id: AccountId, agent_id: AccountId },
    #[event_version("2.0.0")]
    AgentRevoked { owner_id: AccountId, agent_id: AccountId },
    #[event_version("2.0.0")]
    BudgetWithdrawn { owner_id: AccountId, agent_id: AccountId, amount: U128 },
    #[event_version("2.0.0")]
    WithdrawalReturned { owner_id: AccountId, agent_id: AccountId, amount: U128 },
    #[event_version("2.0.0")]
    JobCreated { job_id: u64, account_id: AccountId, owner_id: AccountId, buyer_agent: AccountId, provider_id: AccountId, evaluator_id: AccountId, amount: U128, template_id: String, deadline: u64 },
    #[event_version("2.0.0")]
    JobNotCreated { job_id: u64, returned: U128 },
    #[event_version("2.0.0")]
    JobReleased { job_id: u64, provider_id: AccountId, amount: U128 },
    #[event_version("2.0.0")]
    JobReturned { job_id: u64, amount: U128 },
    #[event_version("2.0.0")]
    NewJobsStopped { guardian_id: AccountId },
}

#[derive(BorshStorageKey)]
#[near]
enum Prefix {
    Budgets,
    Jobs,
    ProviderJobs,
    ProviderJobCount,
}

// ------------------------------------------------------------------ contract

#[near(contract_state)]
#[derive(PanicOnDefault)]
pub struct Hub {
    guardian: AccountId,
    stopped: bool,
    job_code_hash: CryptoHash,
    budgets: LookupMap<(AccountId, AccountId), Budget>,
    jobs: LookupMap<u64, JobRef>,
    provider_jobs: LookupMap<(AccountId, u32), u64>,
    provider_job_count: LookupMap<AccountId, u32>,
    next_job_id: u64,
    totals: Totals,
}

fn add(a: U128, b: u128) -> U128 {
    U128(a.0.checked_add(b).unwrap_or_else(|| env::panic_str("overflow")))
}
fn sub(a: U128, b: u128) -> U128 {
    U128(a.0.checked_sub(b).unwrap_or_else(|| env::panic_str("underflow")))
}
fn args(v: Value) -> Vec<u8> {
    v.to_string().into_bytes()
}
fn storage_price(bytes: u128) -> u128 {
    bytes * env::storage_byte_cost().as_yoctonear()
}

fn validate_template_id(t: &str) {
    require!(!t.is_empty() && t.len() <= MAX_ID_BYTES, "bad template id");
    require!(t.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'), "bad template id");
}

#[near]
impl Hub {
    /// Private: must run in the same transaction that deploys the code, signed by the hub's
    /// own account, so nobody can initialise it first.
    #[init]
    #[private]
    pub fn new(guardian: AccountId, job_code_hash: Base58CryptoHash) -> Self {
        Self {
            guardian,
            stopped: false,
            job_code_hash: job_code_hash.into(),
            budgets: LookupMap::new(Prefix::Budgets),
            jobs: LookupMap::new(Prefix::Jobs),
            provider_jobs: LookupMap::new(Prefix::ProviderJobs),
            provider_job_count: LookupMap::new(Prefix::ProviderJobCount),
            next_job_id: 0,
            totals: Totals::default(),
        }
    }

    // -------------------------------------------------------------- guardian

    /// One way. Stops new jobs and new deposits. Running jobs, refunds, payments and
    /// withdrawals carry on.
    #[payable]
    pub fn stop_new_jobs(&mut self) {
        assert_one_yocto();
        require!(env::predecessor_account_id() == self.guardian, "only the guardian");
        require!(!self.stopped, "already stopped");
        self.count_one_yocto();
        self.stopped = true;
        Event::NewJobsStopped { guardian_id: self.guardian.clone() }.emit();
    }

    // -------------------------------------------------------------- owner

    /// Create or top up the (owner, agent) budget and set its policy. A new budget's
    /// storage is taken from the deposit.
    #[payable]
    pub fn fund_budget(&mut self, agent_id: AccountId, policy: Policy) {
        require!(!self.stopped, "new jobs are stopped");
        let owner = env::predecessor_account_id();
        let deposit = env::attached_deposit().as_yoctonear();
        self.validate_policy(&owner, &agent_id, &policy);

        let key = (owner.clone(), agent_id.clone());
        let storage_cost = if self.budgets.contains_key(&key) { 0 } else { storage_price(BUDGET_STORAGE_BYTES) };
        require!(deposit > storage_cost, "deposit does not cover storage");
        let credited = deposit - storage_cost;
        require!(self.totals.budgets.0 + self.totals.escrow.0 + credited <= MAX_TOTAL_HELD, "protocol limit reached");

        let budget = self.budgets.entry(key).or_insert_with(|| Budget {
            owner_id: owner.clone(),
            agent_id: agent_id.clone(),
            balance: U128(0),
            open_jobs: 0,
            spend_day: 0,
            spent_today: U128(0),
            revoked: false,
            policy: policy.clone(),
        });
        budget.policy = policy;
        budget.revoked = false;
        budget.balance = add(budget.balance, credited);
        self.totals.deposited = add(self.totals.deposited, deposit);
        self.totals.storage = add(self.totals.storage, storage_cost);
        self.totals.budgets = add(self.totals.budgets, credited);
        Event::BudgetFunded { owner_id: owner, agent_id, amount: U128(credited), storage_cost: U128(storage_cost) }.emit();
    }

    #[payable]
    pub fn update_policy(&mut self, agent_id: AccountId, policy: Policy) {
        assert_one_yocto();
        let owner = env::predecessor_account_id();
        self.validate_policy(&owner, &agent_id, &policy);
        self.budget_mut(&owner, &agent_id).policy = policy;
        self.count_one_yocto();
        Event::PolicyUpdated { owner_id: owner, agent_id }.emit();
    }

    #[payable]
    pub fn revoke_agent(&mut self, agent_id: AccountId) {
        assert_one_yocto();
        let owner = env::predecessor_account_id();
        self.budget_mut(&owner, &agent_id).revoked = true;
        self.count_one_yocto();
        Event::AgentRevoked { owner_id: owner, agent_id }.emit();
    }

    /// Send UNLOCKED budget funds to the owner. Money in jobs is out of reach.
    #[payable]
    pub fn withdraw_budget(&mut self, agent_id: AccountId, amount: U128) -> Promise {
        assert_one_yocto();
        let owner = env::predecessor_account_id();
        require!(amount.0 > 0, "amount must be > 0");
        let b = self.budget_mut(&owner, &agent_id);
        require!(b.balance.0 >= amount.0, "insufficient unlocked budget");
        b.balance = sub(b.balance, amount.0);
        self.totals.budgets = sub(self.totals.budgets, amount.0);
        self.totals.withdrawn = add(self.totals.withdrawn, amount.0);
        self.count_one_yocto();
        Event::BudgetWithdrawn { owner_id: owner.clone(), agent_id: agent_id.clone(), amount }.emit();
        Promise::new(owner.clone()).transfer(NearToken::from_yoctonear(amount.0)).then(
            self.callback("on_budget_withdrawn", json!({ "owner_id": owner, "agent_id": agent_id, "amount": amount })),
        )
    }

    // -------------------------------------------------------------- buyer agent

    /// Called by the buyer agent (function-call key, no deposit). Locks `amount` plus the
    /// job's storage from the owner's budget and creates the job account.
    /// Resolves to the job id, or null if the account couldn't be created.
    pub fn create_job(&mut self, args: CreateJobArgs) -> Promise {
        let agent = env::predecessor_account_id();
        let t = now();
        let key = (args.owner_id.clone(), agent.clone());
        let budget = self.budgets.get(&key).cloned().unwrap_or_else(|| env::panic_str("no budget for this owner and agent"));
        let p = &budget.policy;

        require!(!self.stopped, "new jobs are stopped");
        require!(!budget.revoked, "agent revoked");
        require!(t < p.expires_at, "budget expired");
        require!(budget.open_jobs < p.max_open_jobs, "max_open_jobs reached");
        require!(p.allowed_templates.contains(&args.template_id), "template not allowed by policy");
        require!(p.allowed_providers.contains(&args.provider_id), "provider not allowed by policy");
        require!(args.amount.0 > 0, "amount must be > 0");
        require!(args.amount.0 <= p.max_per_job.0.min(MAX_JOB_AMOUNT), "amount exceeds max_per_job");
        require!(args.deadline >= t + MIN_DEADLINE_SECS, "deadline too soon");
        require!(args.deadline <= t + p.max_deadline_secs, "deadline too far");
        require!(args.max_attempts >= 1 && args.max_attempts <= p.max_attempts, "max_attempts out of range");
        require!(is_hash(&args.input_hash) && is_hash(&args.work_hash) && is_hash(&args.canary_commitment), "hashes must be 64 lowercase hex");
        require!(!args.draft_id.is_empty() && args.draft_id.len() <= MAX_ID_BYTES, "bad draft_id");
        validate_spec(&args.spec_json, &args.template_id);

        let job_id = self.next_job_id;
        self.next_job_id += 1;
        let terms = JobTerms {
            job_id,
            owner_id: args.owner_id,
            buyer_agent: agent.clone(),
            provider_id: args.provider_id,
            evaluator_id: p.evaluator_id.clone(),
            amount: args.amount,
            template_id: args.template_id,
            spec_json: args.spec_json,
            draft_id: args.draft_id,
            input_hash: args.input_hash,
            work_hash: args.work_hash,
            canary_commitment: args.canary_commitment,
            created_at: t,
            deadline: args.deadline,
            max_attempts: args.max_attempts,
            eval_window_secs: EVAL_WINDOW_SECS,
        };

        // The hub's index entry is paid for whatever happens next; it's never deleted.
        let before = env::storage_usage();
        self.index_job(job_id, &terms);
        let index_cost = storage_price((env::storage_usage() - before) as u128);
        let reserve = storage_price(job_storage_bytes(&terms));
        let total = terms.amount.0 + reserve + index_cost;
        require!(budget.balance.0 >= total, "insufficient budget for amount + storage");
        // Storage counts too: otherwise an agent could burn the whole budget on tiny jobs in a day.
        let today = t / DAY;
        let spent = add(if budget.spend_day == today { budget.spent_today } else { U128(0) }, total);
        require!(spent.0 <= budget.policy.max_per_day.0, "max_per_day reached");

        let b = self.budgets.get_mut(&key).unwrap();
        b.balance = sub(b.balance, total);
        b.open_jobs += 1;
        b.spend_day = today;
        b.spent_today = spent;
        self.totals.budgets = sub(self.totals.budgets, total);
        self.totals.escrow = add(self.totals.escrow, terms.amount.0);
        self.totals.storage = add(self.totals.storage, reserve + index_cost);

        // One batch: either the account exists, funded and initialised, or nothing happened
        // and the money comes back here.
        let new_args = to_job(&terms);
        Promise::new(self.job_account(job_id))
            .create_account()
            .transfer(NearToken::from_yoctonear(terms.amount.0 + reserve))
            .use_global_contract(self.job_code_hash)
            .function_call("new", new_args, NearToken::from_near(0), GAS_JOB_NEW)
            .then(self.callback(
                "on_job_created",
                json!({ "job_id": job_id, "reserve": U128(reserve), "day": today, "evaluator_id": terms.evaluator_id, "template_id": terms.template_id, "deadline": terms.deadline }),
            ))
    }

    /// Anyone may ask for a refund; the job account decides whether a condition holds. The
    /// money returns to the owner's budget, never to the caller.
    pub fn refund_job(&mut self, job_id: u64) -> Promise {
        self.holding(job_id);
        self.call_job(job_id, "refund", vec![], GAS_JOB_REFUND)
    }

    // -------------------------------------------------------------- provider

    pub fn submit_work(&mut self, job_id: u64, output_hash: String) -> Promise {
        self.active(job_id);
        let a = to_job(&(env::predecessor_account_id(), output_hash));
        self.call_job(job_id, "submit_work", a, GAS_JOB_CALL)
    }

    /// Collect a passed job's payment. Anyone may call; the money goes to the provider.
    pub fn claim(&mut self, job_id: u64) -> Promise {
        self.job(job_id);
        self.call_job(job_id, "claim", vec![], GAS_JOB_CLAIM)
    }

    // -------------------------------------------------------------- evaluator

    pub fn submit_verdict(&mut self, job_id: u64, seq: u32, output_hash: String, verdict: Verdict, report_hash: String) -> Promise {
        self.active(job_id);
        let a = to_job(&(env::predecessor_account_id(), seq, output_hash, verdict, report_hash));
        self.call_job(job_id, "submit_verdict", a, GAS_JOB_CALL).then(self.callback("on_status", json!({ "job_id": job_id })))
    }

    pub fn reveal_canaries(&mut self, job_id: u64, blob: Base64VecU8) -> Promise {
        self.job(job_id);
        let a = to_job(&(env::predecessor_account_id(), blob.0));
        self.call_job(job_id, "reveal_canaries", a, GAS_JOB_REVEAL)
    }

    // -------------------------------------------------------------- repair

    /// Anyone: read the job account's status and bring the hub's books up to date. Only
    /// needed if the report after a PASS was missed.
    pub fn sync_job(&mut self, job_id: u64) -> Promise {
        self.active(job_id);
        self.call_job(job_id, "get_status", vec![], GAS_JOB_CALL).then(self.callback("on_status", json!({ "job_id": job_id })))
    }

    // -------------------------------------------------------------- from job accounts

    /// A job account returning its escrow. Fails, and so bounces the money back to the job,
    /// unless it's this hub's own job, still open, returning exactly its amount. `Creating`
    /// counts as open: if the report after creation was ever lost, the money still comes home.
    #[payable]
    pub fn job_refunded(&mut self, job_id: u64) {
        require!(env::predecessor_account_id() == self.job_account(job_id), "only the job's own account");
        let job = self.holding(job_id);
        require!(env::attached_deposit().as_yoctonear() == job.amount.0, "refund must equal the escrow");
        self.set_phase(job_id, Phase::Refunded);
        let b = self.budget_mut(&job.owner_id, &job.agent_id);
        b.balance = add(b.balance, job.amount.0);
        b.open_jobs -= 1;
        self.totals.escrow = sub(self.totals.escrow, job.amount.0);
        self.totals.budgets = add(self.totals.budgets, job.amount.0);
        Event::JobReturned { job_id, amount: job.amount }.emit();
    }

    // -------------------------------------------------------------- callbacks

    #[private]
    pub fn on_job_created(&mut self, job_id: u64, reserve: U128, day: u64, evaluator_id: AccountId, template_id: String, deadline: u64) -> Option<u64> {
        let job = self.job(job_id);
        require!(job.phase == Phase::Creating, "job already settled");
        if succeeded() {
            self.set_phase(job_id, Phase::Active);
            Event::JobCreated {
                job_id,
                account_id: self.job_account(job_id),
                owner_id: job.owner_id,
                buyer_agent: job.agent_id,
                provider_id: job.provider_id,
                evaluator_id,
                amount: job.amount,
                template_id,
                deadline,
            }
            .emit();
            return Some(job_id);
        }
        self.set_phase(job_id, Phase::NotCreated);
        let returned = job.amount.0 + reserve.0;
        let b = self.budget_mut(&job.owner_id, &job.agent_id);
        b.balance = add(b.balance, returned);
        b.open_jobs -= 1;
        if b.spend_day == day {
            b.spent_today = sub(b.spent_today, returned);
        }
        self.totals.escrow = sub(self.totals.escrow, job.amount.0);
        self.totals.storage = sub(self.totals.storage, reserve.0);
        self.totals.budgets = add(self.totals.budgets, returned);
        Event::JobNotCreated { job_id, returned: U128(returned) }.emit();
        None
    }

    /// After a verdict (or a sync): close the job here if the job account says PASS.
    #[private]
    pub fn on_status(&mut self, job_id: u64, #[callback_result] status: Result<JobStatus, PromiseError>) -> JobStatus {
        let status = status.unwrap_or_else(|_| env::panic_str("the job account refused the call"));
        let job = self.job(job_id);
        if status.is_passed() && job.phase == Phase::Active {
            self.set_phase(job_id, Phase::Passed);
            self.budget_mut(&job.owner_id, &job.agent_id).open_jobs -= 1;
            self.totals.escrow = sub(self.totals.escrow, job.amount.0);
            self.totals.released = add(self.totals.released, job.amount.0);
            Event::JobReleased { job_id, provider_id: job.provider_id, amount: job.amount }.emit();
        }
        status
    }

    /// If the owner's account couldn't take the money, put it back in the budget.
    #[private]
    pub fn on_budget_withdrawn(&mut self, owner_id: AccountId, agent_id: AccountId, amount: U128) -> bool {
        let ok = succeeded();
        if !ok {
            let b = self.budget_mut(&owner_id, &agent_id);
            b.balance = add(b.balance, amount.0);
            self.totals.withdrawn = sub(self.totals.withdrawn, amount.0);
            self.totals.budgets = add(self.totals.budgets, amount.0);
            Event::WithdrawalReturned { owner_id, agent_id, amount }.emit();
        }
        ok
    }

    // -------------------------------------------------------------- views

    pub fn get_guardian(&self) -> AccountId {
        self.guardian.clone()
    }
    pub fn is_stopped(&self) -> bool {
        self.stopped
    }
    pub fn get_job_code_hash(&self) -> Base58CryptoHash {
        self.job_code_hash.into()
    }
    pub fn get_limits(&self) -> Limits {
        Limits {
            max_job_amount: U128(MAX_JOB_AMOUNT),
            max_total_held: U128(MAX_TOTAL_HELD),
            eval_window_secs: EVAL_WINDOW_SECS,
            min_deadline_secs: MIN_DEADLINE_SECS,
            max_deadline_secs: MAX_DEADLINE_SECS,
            max_attempts: MAX_ATTEMPTS,
        }
    }
    pub fn get_job_count(&self) -> u64 {
        self.next_job_id
    }
    pub fn get_job_ref(&self, job_id: u64) -> Option<JobRefView> {
        self.jobs.get(&job_id).map(|j| JobRefView { job_id, account_id: self.job_account(job_id), job: j.clone() })
    }
    pub fn get_budget(&self, owner_id: AccountId, agent_id: AccountId) -> Option<Budget> {
        self.budgets.get(&(owner_id, agent_id)).cloned()
    }
    /// Oldest first; `limit` is at most 100.
    pub fn get_jobs_for_provider(&self, provider_id: AccountId, from_index: Option<u32>, limit: Option<u32>) -> Vec<JobRefView> {
        let count = self.provider_job_count.get(&provider_id).copied().unwrap_or(0);
        let from = from_index.unwrap_or(0).min(count);
        let to = from.saturating_add(limit.unwrap_or(50).min(100)).min(count);
        (from..to)
            .filter_map(|i| self.provider_jobs.get(&(provider_id.clone(), i)))
            .filter_map(|id| self.get_job_ref(*id))
            .collect()
    }
    pub fn get_provider_job_count(&self, provider_id: AccountId) -> u32 {
        self.provider_job_count.get(&provider_id).copied().unwrap_or(0)
    }
    pub fn get_totals(&self) -> Totals {
        self.totals.clone()
    }

    // -------------------------------------------------------------- internal

    fn validate_policy(&self, owner: &AccountId, agent: &AccountId, p: &Policy) {
        require!(agent != owner, "agent must differ from owner");
        require!(p.max_per_job.0 > 0 && p.max_per_job.0 <= MAX_JOB_AMOUNT, "max_per_job out of range");
        require!(p.max_per_day.0 >= p.max_per_job.0, "max_per_day below max_per_job");
        require!(p.max_open_jobs >= 1 && p.max_open_jobs <= MAX_OPEN_JOBS, "max_open_jobs out of range");
        require!(!p.allowed_templates.is_empty() && p.allowed_templates.len() <= MAX_LIST_ITEMS, "allowed_templates must list 1-16 templates");
        require!(!p.allowed_providers.is_empty() && p.allowed_providers.len() <= MAX_LIST_ITEMS, "allowed_providers must list 1-16 providers");
        for t in &p.allowed_templates {
            validate_template_id(t);
        }
        require!(!p.allowed_providers.iter().any(|x| x == agent || x == owner), "provider must be a different account");
        require!(!p.allowed_providers.contains(&p.evaluator_id), "provider cannot be the evaluator");
        require!(p.evaluator_id != *agent && p.evaluator_id != *owner, "evaluator must be a different account");
        require!(p.max_deadline_secs >= MIN_DEADLINE_SECS && p.max_deadline_secs <= MAX_DEADLINE_SECS, "max_deadline_secs out of range");
        require!(p.max_attempts >= 1 && p.max_attempts <= MAX_ATTEMPTS, "max_attempts out of range");
        require!(p.expires_at > now(), "policy already expired");
    }

    fn index_job(&mut self, job_id: u64, terms: &JobTerms) {
        let provider = &terms.provider_id;
        let n = self.provider_job_count.get(provider).copied().unwrap_or(0);
        self.provider_jobs.insert((provider.clone(), n), job_id);
        self.provider_job_count.insert(provider.clone(), n + 1);
        self.jobs.insert(
            job_id,
            JobRef {
                owner_id: terms.owner_id.clone(),
                agent_id: terms.buyer_agent.clone(),
                provider_id: provider.clone(),
                amount: terms.amount,
                phase: Phase::Creating,
            },
        );
        self.provider_jobs.flush();
        self.provider_job_count.flush();
        self.jobs.flush();
    }

    fn job(&self, job_id: u64) -> JobRef {
        self.jobs.get(&job_id).cloned().unwrap_or_else(|| env::panic_str("no such job"))
    }

    fn active(&self, job_id: u64) -> JobRef {
        let job = self.job(job_id);
        require!(job.phase == Phase::Active, "job not active");
        job
    }

    /// The job account may hold this job's escrow.
    fn holding(&self, job_id: u64) -> JobRef {
        let job = self.job(job_id);
        require!(matches!(job.phase, Phase::Active | Phase::Creating), "job not active");
        job
    }

    fn set_phase(&mut self, job_id: u64, phase: Phase) {
        self.jobs.get_mut(&job_id).unwrap().phase = phase;
    }

    fn job_account(&self, job_id: u64) -> AccountId {
        job_account_name(job_id, &env::current_account_id()).parse().unwrap_or_else(|_| env::panic_str("bad job account name"))
    }

    fn call_job(&self, job_id: u64, method: &str, args: Vec<u8>, gas: Gas) -> Promise {
        Promise::new(self.job_account(job_id)).function_call(method, args, NearToken::from_near(0), gas)
    }

    fn callback(&self, method: &str, v: Value) -> Promise {
        Promise::new(env::current_account_id()).function_call(method, args(v), NearToken::from_near(0), GAS_CALLBACK)
    }

    fn budget_mut(&mut self, owner: &AccountId, agent: &AccountId) -> &mut Budget {
        self.budgets
            .get_mut(&(owner.clone(), agent.clone()))
            .unwrap_or_else(|| env::panic_str("no budget for this owner and agent"))
    }

    fn count_one_yocto(&mut self) {
        self.totals.deposited = add(self.totals.deposited, 1);
        self.totals.storage = add(self.totals.storage, 1);
    }
}

/// Arguments for the job contract are borsh, which keeps JSON parsing (and its size) out of it.
fn to_job(args: &impl borsh::BorshSerialize) -> Vec<u8> {
    borsh::to_vec(args).unwrap_or_else(|_| env::panic_str("args"))
}

/// Everything the job account will ever store, including a verdict for every attempt.
fn job_storage_bytes(terms: &JobTerms) -> u128 {
    let fixed = borsh::to_vec(terms).unwrap_or_else(|_| env::panic_str("terms")).len() as u128;
    JOB_BASE_BYTES + fixed + JOB_SUBMISSION_BYTES + JOB_VERDICT_BYTES * terms.max_attempts as u128
}

/// Only what the protocol relies on: size, JSON object, matching template and a named
/// evaluator version. Full schema validation happens off-chain, on both sides.
fn validate_spec(spec_json: &str, template_id: &str) {
    require!(!spec_json.is_empty() && spec_json.len() <= MAX_SPEC_BYTES, "spec_json size out of range");
    let v: Value = near_sdk::serde_json::from_str(spec_json).unwrap_or_else(|_| env::panic_str("spec_json is not valid JSON"));
    require!(v.get("template_id").and_then(|x| x.as_str()) == Some(template_id), "spec template_id does not match");
    require!(v.get("evaluator_version").and_then(|x| x.as_str()).is_some(), "spec missing evaluator_version");
}

/// Only an explicit failure counts as failure (see the job contract).
fn succeeded() -> bool {
    require!(env::promise_results_count() == 1, "expected one promise result");
    !matches!(env::promise_result_checked(0, 64), Err(PromiseError::Failed))
}
