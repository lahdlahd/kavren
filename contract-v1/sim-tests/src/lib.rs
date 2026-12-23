//! A small multi-account NEAR runtime around the real virtual machine.
//!
//! Follows nearcore's rules for what matters here: a receipt's actions succeed or revert
//! together; a failed receipt's deposits go back to its predecessor in a separate later
//! receipt; callbacks wait for the receipts they depend on; an account must hold enough
//! balance for the storage it uses.

use near_parameters::{RuntimeConfig, RuntimeConfigStore};
use near_primitives_core::account::AccountContract;
use near_primitives_core::hash::CryptoHash;
use near_primitives_core::types::{Balance, Gas};
use near_primitives_core::version::PROTOCOL_VERSION;
use near_vm_runner::logic::mocks::mock_external::{MockAction, MockedExternal};
use near_vm_runner::logic::types::{GlobalContractIdentifier, PromiseResult, ReturnData};
use near_vm_runner::logic::VMContext;
use near_vm_runner::{Contract, ContractCode, MockContractRuntimeCache};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

pub const NEAR: u128 = 1_000_000_000_000_000_000_000_000;
pub const TGAS: u64 = 1_000_000_000_000;
pub const BYTE: u128 = 10_000_000_000_000_000_000;

#[derive(Clone, Default)]
pub struct Account {
    pub balance: u128,
    pub storage: HashMap<Vec<u8>, Vec<u8>>,
    pub usage: u64,
    pub code: Option<CryptoHash>,
}

#[derive(Clone, Debug)]
pub enum Act {
    Create,
    Transfer(u128),
    UseCode(CryptoHash),
    Call { method: String, args: Vec<u8>, deposit: u128, gas: u64 },
}

#[derive(Clone, Debug)]
struct Receipt {
    id: u64,
    predecessor: String,
    signer: String,
    receiver: String,
    actions: Vec<Act>,
    waits: Vec<u64>,
}

/// One executed receipt.
#[derive(Clone, Debug)]
pub struct Exec {
    pub receiver: String,
    /// The method, or "transfer" / "refund" for plain transfers.
    pub what: String,
    pub error: Option<String>,
    pub logs: Vec<String>,
    pub prepaid: u64,
    pub used: u64,
    pub burnt: u64,
}

#[derive(Debug)]
pub struct Tx {
    /// The transaction's final result, following returned promises.
    pub result: Result<Vec<u8>, String>,
    pub execs: Vec<Exec>,
}

impl Tx {
    pub fn json(&self) -> Value {
        match &self.result {
            Ok(v) if v.is_empty() => Value::Null,
            Ok(v) => serde_json::from_slice(v).unwrap(),
            Err(e) => panic!("transaction failed: {e}\n{:#?}", self.execs),
        }
    }
    pub fn err(&self) -> String {
        assert!(self.result.is_err(), "expected a failure, got {:?}", self.result);
        self.execs.iter().filter_map(|e| e.error.clone()).collect::<Vec<_>>().join(" | ")
    }
    pub fn burnt(&self) -> u64 {
        self.execs.iter().map(|e| e.burnt).sum()
    }
    pub fn events(&self) -> String {
        self.execs.iter().flat_map(|e| e.logs.clone()).collect::<Vec<_>>().join("\n")
    }
}

/// Make the next matching receipt fail, as if it had run out of gas.
#[derive(Clone, Debug)]
pub struct Fault {
    pub receiver: String,
    pub what: String,
}

enum Slot {
    Done(Result<Vec<u8>, String>),
    Follow(u64),
}

struct Code(Arc<ContractCode>);
impl Contract for Code {
    fn hash(&self) -> CryptoHash {
        *self.0.hash()
    }
    fn get_code(&self) -> Option<Arc<ContractCode>> {
        Some(self.0.clone())
    }
}

pub struct World {
    pub accounts: BTreeMap<String, Account>,
    pub codes: HashMap<CryptoHash, Arc<ContractCode>>,
    pub now: u64,
    pub faults: Vec<Fault>,
    /// Choose the next ready receipt at random instead of in order.
    pub shuffle: Option<u64>,
    /// Balance refunds that had nowhere to go (burnt by the network).
    pub lost: u128,
    queue: Vec<Receipt>,
    slots: HashMap<u64, Slot>,
    execs: Vec<Exec>,
    next: u64,
    cfg: Arc<RuntimeConfig>,
    cache: MockContractRuntimeCache,
}

impl World {
    pub fn new(now: u64) -> Self {
        World {
            accounts: BTreeMap::new(),
            codes: HashMap::new(),
            now,
            faults: vec![],
            shuffle: None,
            lost: 0,
            queue: vec![],
            slots: HashMap::new(),
            execs: vec![],
            next: 0,
            cfg: RuntimeConfigStore::new(None).get_config(PROTOCOL_VERSION).clone(),
            cache: MockContractRuntimeCache::default(),
        }
    }

    pub fn account(&mut self, id: &str, balance: u128) {
        self.accounts.insert(id.into(), Account { balance, usage: 182, ..Default::default() });
    }

    pub fn publish(&mut self, wasm: Vec<u8>) -> CryptoHash {
        let code = ContractCode::new(wasm, None);
        let hash = *code.hash();
        self.codes.insert(hash, Arc::new(code));
        hash
    }

    /// Deploy a published code to an existing account, charging it for the full code size.
    pub fn deploy(&mut self, id: &str, hash: CryptoHash) {
        let len = self.codes[&hash].code().len() as u64;
        let a = self.accounts.get_mut(id).unwrap();
        a.code = Some(hash);
        a.usage += len;
    }

    pub fn total(&self) -> u128 {
        let held: u128 = self.accounts.values().map(|a| a.balance).sum();
        let flying: u128 = self.queue.iter().flat_map(|r| &r.actions).map(deposit_of).sum();
        held + flying + self.lost
    }

    pub fn idle(&self) -> bool {
        self.queue.is_empty()
    }

    // ------------------------------------------------------------ transactions

    /// Queue a call without running it.
    pub fn send(&mut self, from: &str, to: &str, method: &str, args: Value, deposit: u128, tgas: u64) -> u64 {
        let a = self.accounts.get_mut(from).unwrap();
        a.balance = a.balance.checked_sub(deposit).expect("signer balance");
        let act = Act::Call { method: method.into(), args: args.to_string().into_bytes(), deposit, gas: tgas * TGAS };
        self.push(from, from, to, vec![act], vec![])
    }

    pub fn call(&mut self, from: &str, to: &str, method: &str, args: Value, deposit: u128) -> Tx {
        self.call_gas(from, to, method, args, deposit, 100)
    }

    pub fn call_gas(&mut self, from: &str, to: &str, method: &str, args: Value, deposit: u128, tgas: u64) -> Tx {
        let start = self.execs.len();
        let id = self.send(from, to, method, args, deposit, tgas);
        self.drain();
        Tx { result: self.result(id).expect("unresolved"), execs: self.execs[start..].to_vec() }
    }

    /// Call `method` as the callback of a promise the caller controls, as an attacker's
    /// contract could: the callee sees `outcome` as the promise's result.
    pub fn call_as_callback(&mut self, from: &str, to: &str, method: &str, args: Value, outcome: Result<&str, ()>) -> Tx {
        let start = self.execs.len();
        self.next += 1;
        let forged = self.next;
        self.slots.insert(forged, Slot::Done(outcome.map(|v| v.as_bytes().to_vec()).map_err(|_| "forged".into())));
        let act = Act::Call { method: method.into(), args: args.to_string().into_bytes(), deposit: 0, gas: 100 * TGAS };
        let id = self.push(from, from, to, vec![act], vec![forged]);
        self.drain();
        Tx { result: self.result(id).expect("unresolved"), execs: self.execs[start..].to_vec() }
    }

    /// A call with raw argument bytes (the job contract takes borsh, not JSON).
    pub fn call_raw(&mut self, from: &str, to: &str, method: &str, args: Vec<u8>) -> Tx {
        let start = self.execs.len();
        let act = Act::Call { method: method.into(), args, deposit: 0, gas: 100 * TGAS };
        let id = self.push(from, from, to, vec![act], vec![]);
        self.drain();
        Tx { result: self.result(id).expect("unresolved"), execs: self.execs[start..].to_vec() }
    }

    pub fn view(&mut self, to: &str, method: &str, args: Value) -> Value {
        let mut acc = self.accounts.get(to).unwrap_or_else(|| panic!("no account {to}")).clone();
        let (r, _) = self.vm(&mut acc, to, "viewer", "viewer", method, args.to_string().as_bytes(), 0, 300 * TGAS, &Vec::new().into(), true);
        let Ran::Value(v) = r.unwrap_or_else(|e| panic!("view {method}: {e}")) else { panic!("view returned a promise") };
        if v.is_empty() { Value::Null } else { serde_json::from_slice(&v).unwrap() }
    }

    pub fn drain(&mut self) {
        while self.step() {}
        assert!(self.queue.is_empty(), "receipts stuck: {:?}", self.queue);
    }

    /// Run one ready receipt. False when nothing can run.
    pub fn step(&mut self) -> bool {
        let ready: Vec<usize> =
            (0..self.queue.len()).filter(|&i| self.queue[i].waits.iter().all(|w| self.result(*w).is_some())).collect();
        if ready.is_empty() {
            return false;
        }
        let pick = match &mut self.shuffle {
            Some(seed) => ready[(rand(seed) % ready.len() as u64) as usize],
            None => ready[0],
        };
        let r = self.queue.remove(pick);
        self.execute(r);
        true
    }

    pub fn result(&self, id: u64) -> Option<Result<Vec<u8>, String>> {
        match self.slots.get(&id)? {
            Slot::Done(r) => Some(r.clone()),
            Slot::Follow(n) => self.result(*n),
        }
    }

    // ------------------------------------------------------------ runtime

    fn push(&mut self, predecessor: &str, signer: &str, receiver: &str, actions: Vec<Act>, waits: Vec<u64>) -> u64 {
        self.next += 1;
        let id = self.next;
        self.queue.push(Receipt { id, predecessor: predecessor.into(), signer: signer.into(), receiver: receiver.into(), actions, waits });
        id
    }

    fn execute(&mut self, r: Receipt) {
        let is_refund = r.predecessor == "system";
        let mut what = if is_refund { "refund".to_string() } else { "transfer".to_string() };
        for a in &r.actions {
            if let Act::Call { method, .. } = a {
                what = method.clone();
            }
        }
        let mut ex = Exec { receiver: r.receiver.clone(), what: what.clone(), error: None, logs: vec![], prepaid: 0, used: 0, burnt: 0 };
        let fault = self.faults.iter().position(|f| f.receiver == r.receiver && f.what == what);
        let outcome = match fault {
            Some(i) => {
                self.faults.remove(i);
                Err("injected failure".to_string())
            }
            None => self.apply(&r, &mut ex),
        };
        match outcome {
            Ok((acc, ran, log)) => {
                self.accounts.insert(r.receiver.clone(), acc);
                let ids = self.spawn(&r, log);
                let slot = match ran {
                    Ran::Value(v) => Slot::Done(Ok(v)),
                    Ran::Promise(i) => Slot::Follow(ids[&i]),
                };
                self.slots.insert(r.id, slot);
            }
            Err(e) => {
                let back: u128 = r.actions.iter().map(deposit_of).sum();
                if is_refund {
                    self.lost += back;
                } else if back > 0 {
                    self.push("system", "system", &r.predecessor, vec![Act::Transfer(back)], vec![]);
                }
                ex.error = Some(e.clone());
                self.slots.insert(r.id, Slot::Done(Err(e)));
            }
        }
        self.execs.push(ex);
    }

    fn apply(&mut self, r: &Receipt, ex: &mut Exec) -> Result<(Account, Ran, Vec<MockAction>), String> {
        let mut acc = self.accounts.get(&r.receiver).cloned();
        let mut ran = Ran::Value(vec![]);
        let mut log = vec![];
        let results: Arc<[PromiseResult]> = r
            .waits
            .iter()
            .map(|w| match self.result(*w).unwrap() {
                Ok(v) => PromiseResult::Successful(v.into()),
                Err(_) => PromiseResult::Failed,
            })
            .collect::<Vec<_>>()
            .into();
        for a in &r.actions {
            if let Act::Create = a {
                if acc.is_some() {
                    return Err("AccountAlreadyExists".into());
                }
                let parent = r.receiver.split_once('.').map(|x| x.1);
                if parent != Some(r.predecessor.as_str()) {
                    return Err("CreateAccountNotAllowed".into());
                }
                acc = Some(Account { usage: 100, ..Default::default() });
                continue;
            }
            let acc = acc.as_mut().ok_or("AccountDoesNotExist")?;
            match a {
                Act::Create => unreachable!(),
                Act::Transfer(n) => acc.balance += n,
                Act::UseCode(h) => {
                    if !self.codes.contains_key(h) {
                        return Err("GlobalContractDoesNotExist".into());
                    }
                    acc.code = Some(*h);
                    acc.usage += 32;
                }
                Act::Call { method, args, deposit, gas } => {
                    let (res, info) = self.vm(acc, &r.receiver, &r.predecessor, &r.signer, method, args, *deposit, *gas, &results, false);
                    ex.prepaid += gas;
                    ex.used += info.used;
                    ex.burnt += info.burnt;
                    ran = res?;
                    ex.logs.extend(info.logs);
                    log = info.actions;
                }
            }
        }
        let acc = acc.ok_or("AccountDoesNotExist")?;
        let need = if acc.usage <= 770 { 0 } else { acc.usage as u128 * BYTE };
        if acc.balance < need {
            return Err(format!("LackBalanceForState: {} short", need - acc.balance));
        }
        Ok((acc, ran, log))
    }

    #[allow(clippy::too_many_arguments)]
    fn vm(
        &self, acc: &mut Account, id: &str, pred: &str, signer: &str, method: &str, args: &[u8], deposit: u128, gas: u64,
        results: &Arc<[PromiseResult]>, view: bool,
    ) -> (Result<Ran, String>, Info) {
        let mut info = Info::default();
        let Some(hash) = acc.code else { return (Err("CodeDoesNotExist".into()), info) };
        let cfg = self.cfg.wasm_config.clone();
        let ctx = VMContext {
            current_account_id: id.parse().unwrap(),
            signer_account_id: signer.parse().unwrap(),
            signer_account_pk: vec![0; 33],
            predecessor_account_id: pred.parse().unwrap(),
            refund_to_account_id: pred.parse().unwrap(),
            input: args.to_vec().into(),
            promise_results: results.clone(),
            block_height: 1,
            block_timestamp: self.now * 1_000_000_000,
            epoch_height: 1,
            account_balance: Balance::from_yoctonear(acc.balance),
            account_locked_balance: Balance::ZERO,
            storage_usage: acc.usage,
            account_contract: AccountContract::None,
            attached_deposit: Balance::from_yoctonear(deposit),
            prepaid_gas: Gas::from_gas(gas),
            random_seed: vec![0; 32],
            view_config: view.then(|| near_primitives_core::config::ViewConfig { max_gas_burnt: Gas::from_gas(300 * TGAS) }),
            output_data_receivers: vec![],
        };
        let mut ext = MockedExternal::new();
        ext.fake_trie = std::mem::take(&mut acc.storage);
        let counter = ctx.make_gas_counter(&cfg);
        let prepared = near_vm_runner::prepare(&Code(self.codes[&hash].clone()), cfg, Some(&self.cache), counter, method);
        let out = near_vm_runner::run(prepared, &mut ext, &ctx, self.cfg.fees.clone()).expect("vm");
        info.used = out.used_gas.as_gas();
        info.burnt = out.burnt_gas.as_gas();
        if let Some(e) = out.aborted {
            return (Err(format!("{e:?}")), info);
        }
        info.logs = out.logs;
        info.actions = ext.action_log;
        acc.storage = ext.fake_trie;
        acc.usage = out.storage_usage;
        acc.balance = out.balance.as_yoctonear();
        let ran = match out.return_data {
            ReturnData::Value(v) => Ran::Value(v),
            ReturnData::ReceiptIndex(i) => Ran::Promise(i),
            ReturnData::None => Ran::Value(vec![]),
        };
        (Ok(ran), info)
    }

    fn spawn(&mut self, r: &Receipt, log: Vec<MockAction>) -> HashMap<u64, u64> {
        let mut ids = HashMap::new();
        for (i, a) in log.iter().enumerate() {
            let MockAction::CreateReceipt { receipt_indices, receiver_id } = a else { continue };
            let mut acts = vec![];
            for b in &log {
                match b {
                    MockAction::CreateAccount { receipt_index } if *receipt_index == i as u64 => acts.push(Act::Create),
                    MockAction::Transfer { receipt_index, deposit } if *receipt_index == i as u64 => {
                        acts.push(Act::Transfer(deposit.as_yoctonear()))
                    }
                    MockAction::UseGlobalContract { receipt_index, contract_id } if *receipt_index == i as u64 => {
                        let GlobalContractIdentifier::CodeHash(h) = contract_id else { panic!("by hash only") };
                        acts.push(Act::UseCode(*h));
                    }
                    MockAction::FunctionCallWeight { receipt_index, method_name, args, attached_deposit, prepaid_gas, .. }
                        if *receipt_index == i as u64 =>
                    {
                        acts.push(Act::Call {
                            method: String::from_utf8(method_name.clone()).unwrap(),
                            args: args.clone(),
                            deposit: attached_deposit.as_yoctonear(),
                            gas: prepaid_gas.as_gas(),
                        })
                    }
                    MockAction::CreateReceipt { .. }
                    | MockAction::CreateAccount { .. }
                    | MockAction::Transfer { .. }
                    | MockAction::UseGlobalContract { .. }
                    | MockAction::FunctionCallWeight { .. } => {}
                    other => panic!("the contracts used an action they shouldn't: {other:?}"),
                }
            }
            let waits = receipt_indices.iter().map(|x| ids[x]).collect();
            let id = self.push(&r.receiver, &r.signer, receiver_id.as_str(), acts, waits);
            ids.insert(i as u64, id);
        }
        ids
    }
}

enum Ran {
    Value(Vec<u8>),
    Promise(u64),
}

#[derive(Default)]
struct Info {
    used: u64,
    burnt: u64,
    logs: Vec<String>,
    actions: Vec<MockAction>,
}

fn deposit_of(a: &Act) -> u128 {
    match a {
        Act::Transfer(n) => *n,
        Act::Call { deposit, .. } => *deposit,
        _ => 0,
    }
}

/// xorshift; deterministic from its seed.
pub fn rand(seed: &mut u64) -> u64 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    *seed
}
