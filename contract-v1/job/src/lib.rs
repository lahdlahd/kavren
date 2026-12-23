//! KAVREN v1 job contract: one account, one job, one escrow.
//!
//! The account has no access keys and its code is fixed by hash. The escrow has exactly
//! two exits, both fixed when the job is created:
//!   - `claim`:  to the job's provider, only after a PASS from the job's evaluator;
//!   - `refund`: back to the owner's budget at the hub, only when a refund condition holds.
//! Anyone may trigger either exit. The caller never receives anything.
//!
//! Work, verdicts and reveals arrive through the hub, because a function-call key works on
//! one contract only. The hub passes on who called it; this contract decides if they may.
//! Its arguments are borsh, not JSON: publishing this code costs 10 NEAR per 100 KB, and a
//! JSON parser would more than double it. Results, events and `get_job` are still JSON.
//!
//! Time (UNIX seconds, boundaries never overlap):
//!   submit allowed      iff now <  deadline
//!   deadline refund     iff now >= deadline
//!   verdict allowed     iff now <  submitted_at + eval_window_secs
//!   evaluator-timeout   iff now >= submitted_at + eval_window_secs

use kavren_v1_types::{is_hash, job_account_name, now, JobStatus, JobTerms, Verdict};
use near_sdk::{borsh, env, near, require, AccountId, Gas, NearToken, PanicOnDefault, Promise, PromiseError};

pub const MAX_REVEAL_BYTES: usize = 16 * 1024;

const GAS_HUB_REFUNDED: Gas = Gas::from_tgas(10);
const GAS_CALLBACK: Gas = Gas::from_tgas(5);

#[near(serializers = [json, borsh])]
#[derive(Clone, Debug, PartialEq)]
pub struct VerdictRecord {
    pub seq: u32,
    pub verdict: Verdict,
    pub output_hash: String,
    pub report_hash: String,
    pub at: u64,
}

/// What `get_job` returns. `terms` is flattened, so the shape matches v0's `get_job`.
#[near(serializers = [json])]
pub struct JobView {
    pub hub_id: AccountId,
    #[serde(flatten)]
    pub terms: JobTerms,
    pub attempts_used: u8,
    pub submission_seq: u32,
    pub current_output_hash: Option<String>,
    pub submitted_at: Option<u64>,
    pub status: JobStatus,
    pub verdicts: Vec<VerdictRecord>,
    pub canaries_revealed: bool,
}

#[near(event_json(standard = "kavren"))]
pub enum Event {
    #[event_version("2.0.0")]
    WorkSubmitted { job_id: u64, seq: u32, output_hash: String },
    #[event_version("2.0.0")]
    VerdictSubmitted { job_id: u64, seq: u32, verdict: Verdict, output_hash: String, report_hash: String },
    #[event_version("2.0.0")]
    JobPaid { job_id: u64, provider_id: AccountId, amount: near_sdk::json_types::U128 },
    #[event_version("2.0.0")]
    JobRefunded { job_id: u64, reason: String, amount: near_sdk::json_types::U128 },
    /// The transfer didn't go through; the money is still here and the step can be repeated.
    #[event_version("2.0.0")]
    TransferFailed { job_id: u64, back_to: JobStatus },
    #[event_version("2.0.0")]
    CanariesRevealed { job_id: u64, canary_commitment: String },
}

#[near(contract_state)]
#[derive(PanicOnDefault)]
pub struct JobAccount {
    hub_id: AccountId,
    terms: JobTerms,
    attempts_used: u8,
    submission_seq: u32,
    current_output_hash: Option<String>,
    submitted_at: Option<u64>,
    status: JobStatus,
    verdicts: Vec<VerdictRecord>,
    canaries_revealed: bool,
}

#[near]
impl JobAccount {
    /// Called by the hub in the same batch that creates this account and funds it.
    /// The name check ties the account to the hub that created it.
    #[init]
    pub fn new(#[serializer(borsh)] terms: JobTerms) -> Self {
        let hub_id = env::predecessor_account_id();
        require!(env::current_account_id().as_str() == job_account_name(terms.job_id, &hub_id), "only the hub that owns this name");
        require!(env::account_balance().as_yoctonear() > terms.amount.0, "job account is not funded");
        Self {
            hub_id,
            terms,
            attempts_used: 0,
            submission_seq: 0,
            current_output_hash: None,
            submitted_at: None,
            status: JobStatus::Open,
            verdicts: vec![],
            canaries_revealed: false,
        }
    }

    // ------------------------------------------------------- forwarded by the hub

    pub fn submit_work(&mut self, #[serializer(borsh)] caller: AccountId, #[serializer(borsh)] output_hash: String) -> u32 {
        self.only_hub();
        require!(caller == self.terms.provider_id, "only the job's provider");
        require!(is_hash(&output_hash), "output_hash must be 64 lowercase hex");
        require!(self.status == JobStatus::Open, "job not open");
        let t = now();
        require!(t < self.terms.deadline, "deadline passed");
        require!(self.attempts_used < self.terms.max_attempts, "no attempts left");
        self.submission_seq += 1;
        self.current_output_hash = Some(output_hash.clone());
        self.submitted_at = Some(t);
        self.status = JobStatus::Submitted;
        Event::WorkSubmitted { job_id: self.terms.job_id, seq: self.submission_seq, output_hash }.emit();
        self.submission_seq
    }

    /// Returns the new status, so the hub can close the job in its own books.
    pub fn submit_verdict(
        &mut self,
        #[serializer(borsh)] caller: AccountId,
        #[serializer(borsh)] seq: u32,
        #[serializer(borsh)] output_hash: String,
        #[serializer(borsh)] verdict: Verdict,
        #[serializer(borsh)] report_hash: String,
    ) -> JobStatus {
        self.only_hub();
        require!(caller == self.terms.evaluator_id, "only the job's evaluator");
        require!(is_hash(&report_hash), "report_hash must be 64 lowercase hex");
        require!(self.status == JobStatus::Submitted, "no submission awaiting a verdict");
        require!(seq == self.submission_seq, "stale or unknown submission seq");
        require!(Some(&output_hash) == self.current_output_hash.as_ref(), "output_hash does not match current submission");
        let t = now();
        require!(t < self.window_end(), "evaluation window closed");
        match verdict {
            Verdict::Pass => self.status = JobStatus::Passed,
            Verdict::Fail => {
                self.attempts_used += 1;
                self.status = JobStatus::Open;
            }
        }
        self.verdicts.push(VerdictRecord { seq, verdict, output_hash: output_hash.clone(), report_hash: report_hash.clone(), at: t });
        Event::VerdictSubmitted { job_id: self.terms.job_id, seq, verdict, output_hash, report_hash }.emit();
        self.status
    }

    /// Open the canary commitment once the job can no longer be worked on. The blob is
    /// checked against the commitment and not stored (it stays public in the transaction).
    pub fn reveal_canaries(&mut self, #[serializer(borsh)] caller: AccountId, #[serializer(borsh)] blob: Vec<u8>) {
        self.only_hub();
        require!(caller == self.terms.evaluator_id, "only the job's evaluator");
        require!(self.status.is_passed() || self.status == JobStatus::Refunded, "job not final");
        require!(!self.canaries_revealed, "already revealed");
        require!(blob.len() <= MAX_REVEAL_BYTES, "reveal too large");
        require!(hash_matches(&env::sha256(&blob), &self.terms.canary_commitment), "reveal does not match commitment");
        self.canaries_revealed = true;
        Event::CanariesRevealed { job_id: self.terms.job_id, canary_commitment: self.terms.canary_commitment.clone() }.emit();
    }

    // ------------------------------------------------------- open to anyone

    /// Pay the provider after a PASS. Whoever calls, the money goes to the provider.
    pub fn claim(&mut self) -> Promise {
        require!(self.status == JobStatus::Passed, "nothing to claim");
        self.status = JobStatus::Paying;
        Promise::new(self.terms.provider_id.clone())
            .transfer(NearToken::from_yoctonear(self.terms.amount.0))
            .then(Promise::new(env::current_account_id()).function_call("on_paid", vec![], NearToken::from_near(0), GAS_CALLBACK))
    }

    /// Return the escrow to the owner's budget once a refund condition holds.
    pub fn refund(&mut self) -> Promise {
        let t = now();
        let reason = match self.status {
            JobStatus::Open if t >= self.terms.deadline => "deadline_passed",
            JobStatus::Open if self.attempts_used >= self.terms.max_attempts => "attempts_exhausted",
            JobStatus::Submitted if t >= self.window_end() => "evaluator_timeout",
            _ => env::panic_str("no refund condition holds"),
        };
        let was = self.status;
        self.status = JobStatus::Refunding;
        Promise::new(self.hub_id.clone())
            .function_call(
                "job_refunded",
                refund_args(self.terms.job_id),
                NearToken::from_yoctonear(self.terms.amount.0),
                GAS_HUB_REFUNDED,
            )
            .then(Promise::new(env::current_account_id()).function_call(
                "on_refunded",
                borsh::to_vec(&(was, reason)).unwrap_or_else(|_| env::panic_str("args")),
                NearToken::from_near(0),
                GAS_CALLBACK,
            ))
    }

    // ------------------------------------------------------- callbacks

    #[private]
    pub fn on_paid(&mut self) -> bool {
        require!(self.status == JobStatus::Paying, "no payment in flight");
        let ok = transfer_succeeded();
        if ok {
            self.status = JobStatus::Paid;
            Event::JobPaid { job_id: self.terms.job_id, provider_id: self.terms.provider_id.clone(), amount: self.terms.amount }.emit();
        } else {
            self.back_to(JobStatus::Passed);
        }
        ok
    }

    #[private]
    pub fn on_refunded(&mut self, #[serializer(borsh)] was: JobStatus, #[serializer(borsh)] reason: String) -> bool {
        require!(self.status == JobStatus::Refunding, "no refund in flight");
        let ok = transfer_succeeded();
        if ok {
            self.status = JobStatus::Refunded;
            Event::JobRefunded { job_id: self.terms.job_id, reason, amount: self.terms.amount }.emit();
        } else {
            self.back_to(was);
        }
        ok
    }

    // ------------------------------------------------------- views

    pub fn get_status(&self) -> JobStatus {
        self.status
    }

    pub fn get_job(&self) -> JobView {
        JobView {
            hub_id: self.hub_id.clone(),
            terms: self.terms.clone(),
            attempts_used: self.attempts_used,
            submission_seq: self.submission_seq,
            current_output_hash: self.current_output_hash.clone(),
            submitted_at: self.submitted_at,
            status: self.status,
            verdicts: self.verdicts.clone(),
            canaries_revealed: self.canaries_revealed,
        }
    }

    // ------------------------------------------------------- internal

    fn only_hub(&self) {
        require!(env::predecessor_account_id() == self.hub_id, "only through the hub");
    }

    fn window_end(&self) -> u64 {
        self.submitted_at.unwrap_or_else(|| env::panic_str("nothing submitted")) + self.terms.eval_window_secs
    }

    fn back_to(&mut self, status: JobStatus) {
        self.status = status;
        Event::TransferFailed { job_id: self.terms.job_id, back_to: status }.emit();
    }
}

/// Only an explicit failure counts as "the money came back". Anything else means it left,
/// so an unexpected result can never lead to a second transfer.
fn transfer_succeeded() -> bool {
    require!(env::promise_results_count() == 1, "expected one promise result");
    !matches!(env::promise_result_checked(0, 64), Err(PromiseError::Failed))
}

/// `{"job_id":N}`: the hub takes JSON arguments.
fn refund_args(job_id: u64) -> Vec<u8> {
    let mut s = String::from("{\"job_id\":");
    s.push_str(&job_id.to_string());
    s.push('}');
    s.into_bytes()
}

fn hash_matches(hash: &[u8], hex: &str) -> bool {
    const H: &[u8; 16] = b"0123456789abcdef";
    let hex = hex.as_bytes();
    hex.len() == hash.len() * 2
        && hash.iter().enumerate().all(|(i, b)| hex[2 * i] == H[(b >> 4) as usize] && hex[2 * i + 1] == H[(b & 0xf) as usize])
}
