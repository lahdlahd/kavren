//! The simulated network over stdin/stdout, one JSON object per line, so the Python agents
//! and API can be tested against the real compiled contracts (agents/tests/test_real_contracts.py).
//!
//!   {"op":"init","now":..,"hub":"v1.x","guardian":"..","accounts":["..",..]}
//!   {"op":"call","from","to","method","args","deposit":"yocto","tgas":100}
//!        -> {"ok":bool,"value":<json|null>,"errors":[..],"logs":[..]}
//!        (or "hex":"..." instead of "args", for raw argument bytes)
//!   {"op":"view","to","method","args"}   -> {"value":..}, or {"missing":true} for no such account
//!   {"op":"time","now":..}   {"op":"balance","id":".."}   {"op":"fault","receiver","what"}

use kavren_v1_sim_tests::{Fault, World, NEAR};
use serde_json::{json, Value};
use std::io::{BufRead, Write};

fn main() {
    let dir = std::env::var("KAVREN_V1_WASM").expect("set KAVREN_V1_WASM to the folder with hub.wasm and job.wasm");
    let wasm = |n: &str| std::fs::read(format!("{dir}/{n}.wasm")).unwrap_or_else(|e| panic!("{n}.wasm: {e}"));
    let mut w = World::new(0);
    for line in std::io::stdin().lock().lines() {
        let c: Value = serde_json::from_str(&line.unwrap()).expect("bad json");
        let s = |k: &str| c[k].as_str().unwrap_or_else(|| panic!("missing {k}")).to_string();
        let out = match c["op"].as_str().unwrap() {
            "init" => {
                w = World::new(c["now"].as_u64().unwrap());
                for a in c["accounts"].as_array().unwrap() {
                    w.account(a.as_str().unwrap(), 200 * NEAR);
                }
                let hub = s("hub");
                w.account(&hub, 4 * NEAR);
                let job = w.publish(wasm("job"));
                let code = w.publish(wasm("hub"));
                w.deploy(&hub, code);
                w.call(&hub, &hub, "new", json!({ "guardian": s("guardian"), "job_code_hash": job.to_string() }), 0).json();
                json!({})
            }
            "call" => {
                let deposit = c["deposit"].as_str().unwrap_or("0").parse().unwrap();
                let t = if let Some(h) = c["hex"].as_str() {
                    let raw = (0..h.len()).step_by(2).map(|i| u8::from_str_radix(&h[i..i + 2], 16).unwrap()).collect();
                    w.call_raw(&s("from"), &s("to"), &s("method"), raw)
                } else {
                    w.call_gas(&s("from"), &s("to"), &s("method"), c["args"].clone(), deposit, c["tgas"].as_u64().unwrap_or(100))
                };
                let value = match &t.result {
                    Ok(v) if !v.is_empty() => serde_json::from_slice(v).unwrap_or(Value::Null),
                    _ => Value::Null,
                };
                json!({ "ok": t.result.is_ok(), "value": value,
                        "errors": t.execs.iter().filter_map(|e| e.error.clone()).collect::<Vec<_>>(),
                        "logs": t.execs.iter().flat_map(|e| e.logs.clone()).collect::<Vec<_>>() })
            }
            "view" => {
                if w.accounts.contains_key(&s("to")) {
                    json!({ "value": w.view(&s("to"), &s("method"), c["args"].clone()) })
                } else {
                    json!({ "missing": true })
                }
            }
            "time" => {
                w.now = c["now"].as_u64().unwrap();
                json!({})
            }
            "balance" => json!({ "value": w.accounts.get(&s("id")).map_or(0, |a| a.balance).to_string() }),
            "fault" => {
                w.faults.push(Fault { receiver: s("receiver"), what: s("what") });
                json!({})
            }
            other => panic!("unknown op {other}"),
        };
        println!("{out}");
        std::io::stdout().flush().unwrap();
    }
}
