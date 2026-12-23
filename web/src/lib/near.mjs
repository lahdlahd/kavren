// Reading the KAVREN contracts straight from NEAR RPC, in the browser.
// No server of ours sits between the page and the chain.
// Budgets come from the hub; each job is read from its own account, j<id>.<hub>.

export const DEFAULT_TESTNET_RPCS = [
  "https://rpc.testnet.fastnear.com",
  "https://test.rpc.fastnear.com",
  "https://near-testnet.drpc.org",
  "https://rpc.testnet.near.org",
];

export const DEFAULT_MAINNET_RPCS = [
  "https://rpc.mainnet.fastnear.com",
  "https://near.drpc.org",
  "https://rpc.intea.rs",
];

/** The default RPC list for the network the contract is on. */
export const defaultRpcs = (contractId) => (contractId.endsWith(".near") ? DEFAULT_MAINNET_RPCS : DEFAULT_TESTNET_RPCS);

export const jobAccount = (id, hub) => `j${Number(id)}.${hub}`;

/** A PASS is recorded. "Passed" is released but not collected; only "Paid" means paid. */
export const isPassed = (status) => status === "Passed" || status === "Paying" || status === "Paid";
/** Nothing more can happen to the work. "Refunding" isn't final: a refund that bounces is undone. */
export const isFinal = (status) => isPassed(status) || status === "Refunded";

const YOCTO = 10n ** 24n;

/** "1234500000000000000000000" -> "1.2345" (trailing zeros trimmed, at most `digits` decimals). */
export function yoctoToNear(yocto, digits = 4) {
  const v = BigInt(yocto);
  const neg = v < 0n;
  const a = neg ? -v : v;
  const whole = a / YOCTO;
  let frac = (a % YOCTO).toString().padStart(24, "0").slice(0, digits).replace(/0+$/, "");
  return `${neg ? "-" : ""}${whole}${frac ? "." + frac : ""}`;
}

/** Exact decimal NEAR string -> yocto string. Throws on bad input or more than 24 decimals. */
export function nearToYocto(near) {
  const s = String(near).trim();
  if (!/^\d+(\.\d+)?$/.test(s)) throw new Error("Enter an amount like 0.5 or 2");
  const [w, f = ""] = s.split(".");
  if (f.length > 24) throw new Error("At most 24 decimal places");
  return (BigInt(w) * YOCTO + BigInt((f + "0".repeat(24)).slice(0, 24))).toString();
}

export function shortHash(h, n = 8) {
  return h && h.length > 2 * n + 1 ? `${h.slice(0, n)}…${h.slice(-4)}` : h || "";
}

/** Seconds since epoch -> "4 Nov 2026, 12:32:05 UTC". */
export function fmtTime(secs) {
  if (secs == null) return "—";
  const d = new Date(Number(secs) * 1000);
  const m = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"][d.getUTCMonth()];
  const p = (x) => String(x).padStart(2, "0");
  return `${d.getUTCDate()} ${m} ${d.getUTCFullYear()}, ${p(d.getUTCHours())}:${p(d.getUTCMinutes())}:${p(d.getUTCSeconds())} UTC`;
}

export function fmtDuration(secs) {
  const s = Math.max(0, Math.round(secs));
  if (s < 90) return `${s} s`;
  if (s < 5400) return `${Math.round(s / 60)} min`;
  if (s < 172800) return `${Math.round(s / 3600)} h`;
  return `${Math.round(s / 86400)} days`;
}

function b64(str) {
  return typeof btoa === "function" ? btoa(str) : Buffer.from(str, "binary").toString("base64");
}

/** A tiny RPC client with failover across providers. `fetchImpl` is injectable for tests. */
export function makeChain({ contractId, rpcs = defaultRpcs(contractId), fetchImpl = globalThis.fetch }) {
  let i = 0;
  async function post(body) {
    let last;
    for (let attempt = 0; attempt < rpcs.length * 2; attempt++) {
      const url = rpcs[i % rpcs.length];
      try {
        const r = await fetchImpl(url, {
          method: "POST",
          headers: { "content-type": "application/json" },
          body: JSON.stringify({ jsonrpc: "2.0", id: "kavren-web", ...body }),
        });
        if (r.status === 429 || r.status >= 500) throw new Error(`${url} answered ${r.status}`);
        const j = await r.json();
        if (j.error && /TIMEOUT|UNAVAILABLE|INTERNAL/i.test(JSON.stringify(j.error))) throw new Error(JSON.stringify(j.error));
        return j;
      } catch (e) {
        last = e;
        i++;
      }
    }
    throw new Error(`No NEAR RPC provider answered: ${last && last.message}`);
  }
  async function view(method, args = {}, account = contractId) {
    const j = await post({
      method: "query",
      params: {
        request_type: "call_function", finality: "optimistic", account_id: account,
        method_name: method, args_base64: b64(JSON.stringify(args)),
      },
    });
    const err = j.error ? JSON.stringify(j.error) : j.result && j.result.error;
    if (err) {
      const e = new Error(err);
      e.unknownAccount = /UNKNOWN_ACCOUNT|does not exist while viewing/.test(err);
      throw e;
    }
    const bytes = Uint8Array.from(j.result.result);
    return JSON.parse(new TextDecoder().decode(bytes));
  }
  return {
    view,
    /** The job's own record, or null when it has no account (never created). */
    getJob: (id) => view("get_job", {}, jobAccount(id, contractId)).catch((e) => { if (e.unknownAccount) return null; throw e; }),
    getJobRef: (id) => view("get_job_ref", { job_id: Number(id) }),
    getJobCount: () => view("get_job_count"),
    getBudget: (owner_id, agent_id) => view("get_budget", { owner_id, agent_id }),
    getLimits: () => view("get_limits"),
    getTotals: () => view("get_totals"),
    isStopped: () => view("is_stopped"),
  };
}

/** The newest job that has an account, looking back past any that couldn't be created. */
export async function latestJob(chain, lookBack = 10) {
  const n = await chain.getJobCount();
  for (let id = n - 1; id >= 0 && id >= n - lookBack; id--) {
    const j = await chain.getJob(id);
    if (j) return j;
  }
  return null;
}

export async function sha256Hex(bytes) {
  const d = await crypto.subtle.digest("SHA-256", bytes);
  return [...new Uint8Array(d)].map((b) => b.toString(16).padStart(2, "0")).join("");
}
