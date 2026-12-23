use near_sdk::{env, near, Promise};

#[near(contract_state)]
#[derive(Default)]
pub struct Publisher {}

#[near]
impl Publisher {
    /// The call's raw arguments are the wasm.
    pub fn publish() -> Promise {
        Promise::new(env::current_account_id()).deploy_global_contract(env::input().unwrap())
    }
}
