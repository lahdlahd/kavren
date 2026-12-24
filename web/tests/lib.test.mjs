import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { parseAttacks } from "../src/lib/attacks.mjs";
import { defaultRpcs, isFinal, latestJob, makeChain, nearToYocto, yoctoToNear } from "../src/lib/near.mjs";
import { EMPTY_FORM, formToPolicy, policyToForm } from "../src/lib/policy.mjs";
import { attemptsLine, buildTimeline, refundReason, sealFor } from "../src/lib/timeline.mjs";

const JOB = {
  hub_id: "v1.lahd-kavren.testnet", job_id: 7, owner_id: "lahd-kavren.testnet", buyer_agent: "buyer-agent.lahd-kavren.testnet",
  provider_id: "provider-agent.lahd-kavren.testnet", evaluator_id: "evaluator.lahd-kavren.testnet",
  amount: "240000000000000000000000", input_hash: "a".repeat(64), work_hash: "b".repeat(64),
  canary_commitment: "c".repeat(64), created_at: 1000, deadline: 4600, max_attempts: 3, attempts_used: 3,
  eval_window_secs: 1800, submission_seq: 3, current_output_hash: "d".repeat(64), submitted_at: 1500,
  status: "Refunded", canaries_revealed: true,
  verdicts: [1, 2, 3].map((s) => ({ seq: s, verdict: "FAIL", output_hash: String(s).repeat(64), report_hash: "e".repeat(64), at: 1000 + s * 60 })),
};

test("yocto <-> NEAR is exact", () => {
  assert.equal(yoctoToNear("240000000000000000000000"), "0.24");
  assert.equal(yoctoToNear("1"), "0");
  assert.equal(yoctoToNear("1", 24), "0.000000000000000000000001");
  assert.equal(nearToYocto("0.24"), "240000000000000000000000");
  assert.equal(nearToYocto("2"), "2000000000000000000000000");
  assert.throws(() => nearToYocto("1e3"));
  assert.throws(() => nearToYocto("-1"));
});

test("timeline tells the refunded attack job exactly as stored", () => {
  const ev = buildTimeline(JOB, 5000);
  assert.deepEqual(ev.map((e) => e.title), [
    "Job created by buyer-agent.lahd-kavren.testnet", "Submission 1 judged: FAIL", "Submission 2 judged: FAIL",
    "Submission 3 judged: FAIL", "Refunded", "Hidden control records revealed"]);
  assert.match(ev[0].detail, /0\.24 NEAR moved from lahd-kavren\.testnet's budget into this job's own account, j7\.v1\.lahd-kavren\.testnet/);
  assert.equal(sealFor(JOB, 5000).word, "Refunded");
});

test("seal follows status and refund conditions", () => {
  assert.equal(sealFor({ ...JOB, status: "Passed" }, 0).word, "Pass");
  assert.equal(sealFor({ ...JOB, status: "Open", attempts_used: 0 }, 2000).word, "Open");
  assert.equal(sealFor({ ...JOB, status: "Open", attempts_used: 0 }, 5000).word, "Refundable");
  const sub = buildTimeline({ ...JOB, status: "Submitted", verdicts: [] }, 1600);
  assert.match(sub.at(-1).detail, /has until 28 min from now/);
});

const LIMITS = { max_job_amount: "5000000000000000000000000", max_total_held: "100000000000000000000000000",
  eval_window_secs: 1800, min_deadline_secs: 600, max_deadline_secs: 604800, max_attempts: 5 };

test("latest job skips numbers whose account was never created", async () => {
  const chain = (n, missing = []) => ({ getJobCount: async () => n, getJob: async (id) => (missing.includes(id) ? null : { job_id: id }) });
  assert.deepEqual(await latestJob(chain(8)), { job_id: 7 });
  assert.deepEqual(await latestJob(chain(8, [7, 6])), { job_id: 5 });
  assert.equal(await latestJob(chain(0)), null);
});

test("a job is read from its own account; a missing account is null, other errors are not", async () => {
  const seen = [];
  const answer = (error) => async (_, init) => {
    seen.push(JSON.parse(init.body).params.account_id);
    return { status: 200, json: async () => ({ error }) };
  };
  const at = (error) => makeChain({ contractId: "v1.kavren.near", rpcs: ["https://x"], fetchImpl: answer(error) });
  assert.equal(await at({ cause: { name: "UNKNOWN_ACCOUNT" } }).getJob(12), null);
  assert.equal(seen[0], "j12.v1.kavren.near");
  await assert.rejects(at({ cause: { name: "CONTRACT_EXECUTION_ERROR" } }).getJob(12));
});

test("a mainnet hub never falls back to testnet RPCs", () => {
  assert.ok(defaultRpcs("v1.kavren.near").every((u) => !u.includes("testnet")));
  assert.ok(defaultRpcs("v1.lahd-kavren.testnet").every((u) => u.includes("test")));
});

test("released, paid and refunding are told apart", () => {
  const titles = (status) => buildTimeline({ ...JOB, status, verdicts: [] }, 0).map((e) => e.title);
  assert.ok(titles("Passed").includes("Released, not collected yet"));
  assert.ok(titles("Paying").includes("Released, not collected yet"));
  assert.ok(titles("Paid").includes("Paid to the provider"));
  assert.equal(sealFor({ ...JOB, status: "Paying" }, 0).line, "Accepted · released to provider");
  assert.equal(sealFor({ ...JOB, status: "Paid" }, 0).line, "Accepted · paid to provider");
  assert.equal(sealFor({ ...JOB, status: "Refunding" }, 0).word, "Refunding");
  assert.equal(isFinal("Refunding"), false);
});

test("attempts are described as failed attempts", () => {
  assert.equal(attemptsLine({ attempts_used: 0, max_attempts: 3 }), "0 failed, 3 allowed");
});

test("the policy form refuses what the contract would refuse", () => {
  const ok = { ...EMPTY_FORM, providers: "p.near", evaluator: "e.near", expiresAt: "2030-01-01" };
  const errs = (over) => Object.keys(formToPolicy({ ...ok, ...over }, LIMITS, 0, ["owner.near", "agent.near"]).errors ?? {});
  assert.deepEqual(errs({}), []);
  assert.deepEqual(errs({ maxPerJob: "5.1", maxPerDay: "6" }), ["maxPerJob"]);
  assert.deepEqual(errs({ maxPerDay: "0.5" }), ["maxPerDay"]);
  assert.deepEqual(errs({ evaluator: "p.near" }), ["evaluator"]);
  assert.deepEqual(errs({ evaluator: "owner.near" }), ["evaluator"]);
  assert.deepEqual(errs({ evaluator: "" }), ["evaluator"]);
  assert.deepEqual(errs({ providers: "agent.near" }), ["providers"]);
  assert.deepEqual(errs({ maxDeadlineHours: "169" }), ["maxDeadlineHours"]);
});

test("RPC client fails over and decodes view results", async () => {
  const seen = [];
  const fetchImpl = async (url, init) => {
    seen.push(url);
    if (url.includes("bad")) return { status: 429, json: async () => ({}) };
    const body = JSON.parse(init.body);
    const args = JSON.parse(Buffer.from(body.params.args_base64, "base64").toString());
    const out = [...Buffer.from(JSON.stringify({ job_id: args.job_id }))];
    return { status: 200, json: async () => ({ result: { result: out } }) };
  };
  const c = makeChain({ contractId: "k.testnet", rpcs: ["https://bad", "https://good"], fetchImpl });
  assert.deepEqual(await c.getJobRef(7), { job_id: 7 });
  assert.deepEqual(seen, ["https://bad", "https://good"]);
});

test("policy form round trip and validation", () => {
  const p = { max_per_job: "1000000000000000000000000", max_open_jobs: 2, allowed_templates: ["contacts-v1"], max_per_day: "3000000000000000000000000", evaluator_id: "evaluator.lahd-kavren.testnet",
    allowed_providers: ["provider-agent.lahd-kavren.testnet"], max_deadline_secs: 86400, max_attempts: 3, expires_at: 1900000000 };
  const f = policyToForm(p);
  const back = formToPolicy(f, LIMITS, 1800000000);
  assert.deepEqual(back.policy, { ...p, expires_at: Math.floor(Date.parse(`${f.expiresAt}T23:59:59Z`) / 1000) });
  const bad = formToPolicy({ ...f, maxPerJob: "abc", providers: "Not An Account!", maxAttempts: "9" }, LIMITS, 0);
  assert.deepEqual(Object.keys(bad.errors).sort(), ["maxAttempts", "maxPerJob", "providers"]);
});

test("attack report parses into 39 rows with real links", () => {
  const md = readFileSync(new URL("../../docs/ATTACKS.md", import.meta.url), "utf8");
  const a = parseAttacks(md);
  assert.equal(a.rows.length, 39);
  assert.equal(a.matched, 39);
  assert.equal(a.money.paid, "0.0000");
  assert.equal(a.rows.filter((r) => r.txs.length).length, 32);
  assert.equal(a.money.gas, "0.0349");
  assert.equal(a.rows[2].layer, "Access key (NEAR runtime)");
});

test("refund reason follows the contract's three refund conditions", () => {
  assert.match(refundReason(JOB), /All 3 attempts failed/);
  // job 1 on testnet: submitted once, never judged, refunded after the window
  const timeout = { ...JOB, attempts_used: 0, submission_seq: 1, submitted_at: 1500, verdicts: [] };
  assert.match(refundReason(timeout), /window closed without a verdict/);
  const ev = buildTimeline(timeout, 9000).map((e) => e.title);
  assert.deepEqual(ev, ["Job created by buyer-agent.lahd-kavren.testnet", "Submission 1 was never judged", "Refunded",
    "Hidden control records revealed"]);
  const deadline = { ...JOB, attempts_used: 1, submission_seq: 1, verdicts: JOB.verdicts.slice(0, 1) };
  assert.match(refundReason(deadline), /deadline passed without a PASS/);
});

test("provenance is labelled as the provider's claim unless verified", async () => {
  const { describeProvenance } = await import("../src/lib/provenance.mjs");
  const [l] = describeProvenance({ submissions: [{ seq: 1, model: "deepseek-ai/DeepSeek-V4.1-Flash-1017",
    service: "cloud-api.near.ai", plan_calls: 1, verification: "reported_by_provider" }] });
  assert.equal(l.text, "deepseek-ai/DeepSeek-V4.1-Flash-1017 on NEAR AI Cloud (cloud-api.near.ai)");
  assert.match(l.label, /Reported by the provider/);
  assert.equal(l.verified, false);
  assert.deepEqual(describeProvenance({ submissions: [] }), []);
  assert.deepEqual(describeProvenance(null), []);
});

test("a passed job is described as released, not paid", () => {
  assert.equal(sealFor({ ...JOB, status: "Passed" }, 0).line, "Accepted · released to provider");
});

test("verified provenance names what was checked, and what wasn't", async () => {
  const { describeProvenance } = await import("../src/lib/provenance.mjs");
  const [v] = describeProvenance({ submissions: [{ seq: 1, model: "m", service: "cloud-api.near.ai",
    verification: "attestation_verified", attestation: { gpu_evidence: "verified", tcb_status: "UpToDate" } }] });
  assert.equal(v.verified, true);
  assert.match(v.label, /Intel TDX and NVIDIA GPU/);
  assert.match(v.label, /software build is not pinned/);
  const [f] = describeProvenance({ submissions: [{ seq: 1, model: "m", service: null,
    verification: "reported_by_provider", attestation_note: "evidence.streamed_call" }] });
  assert.equal(f.verified, false);
  assert.match(f.label, /did not verify: evidence.streamed_call/);
});
