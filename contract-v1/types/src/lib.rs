//! Types shared by the hub and the job contracts.

use near_sdk::json_types::U128;
use near_sdk::{env, near, AccountId};

/// Fixed terms of one job. Written once by the hub, never changed afterwards.
#[near(serializers = [json, borsh])]
#[derive(Clone, Debug, PartialEq)]
pub struct JobTerms {
    pub job_id: u64,
    pub owner_id: AccountId,
    pub buyer_agent: AccountId,
    pub provider_id: AccountId,
    pub evaluator_id: AccountId,
    pub amount: U128,
    pub template_id: String,
    pub spec_json: String,
    pub draft_id: String,
    pub input_hash: String,
    pub work_hash: String,
    pub canary_commitment: String,
    pub created_at: u64,
    pub deadline: u64,
    pub max_attempts: u8,
    pub eval_window_secs: u64,
}

/// Open -> Submitted -> Passed -> Paying -> Paid
///   ^________| FAIL
/// Open | Submitted -> Refunding -> Refunded
///
/// `Paying` and `Refunding` last only while a transfer is in flight. If the transfer
/// fails, the job goes back to the state it was in and the step can be repeated.
#[near(serializers = [json, borsh])]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobStatus {
    Open,
    Submitted,
    /// Released: the provider can collect. Not yet paid.
    Passed,
    Paying,
    Paid,
    Refunding,
    Refunded,
}

impl JobStatus {
    /// A PASS was recorded, whether or not the money has been collected yet.
    pub fn is_passed(self) -> bool {
        matches!(self, Self::Passed | Self::Paying | Self::Paid)
    }
}

#[near(serializers = [json, borsh])]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    #[serde(rename = "PASS")]
    Pass,
    #[serde(rename = "FAIL")]
    Fail,
}

/// UNIX seconds.
pub fn now() -> u64 {
    env::block_timestamp() / 1_000_000_000
}

pub fn is_hash(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The only account name a job may live at: `j<id>.<hub>`. Only the hub can create it.
pub fn job_account_name(job_id: u64, hub: &AccountId) -> String {
    let mut s = String::from("j");
    s.push_str(&job_id.to_string());
    s.push('.');
    s.push_str(hub.as_str());
    s
}
