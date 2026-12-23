export const DEFAULT_TESTNET_RPCS: string[];
export const DEFAULT_MAINNET_RPCS: string[];
export function defaultRpcs(contractId: string): string[];
export function jobAccount(id: number, hub: string): string;
export function isPassed(status: JobStatus): boolean;
export function isFinal(status: JobStatus): boolean;
export type JobStatus = "Open" | "Submitted" | "Passed" | "Paying" | "Paid" | "Refunding" | "Refunded";
export type Phase = "Creating" | "Active" | "Passed" | "Refunded" | "NotCreated";
export function yoctoToNear(yocto: string | bigint, digits?: number): string;
export function nearToYocto(near: string): string;
export function shortHash(h: string | null | undefined, n?: number): string;
export function fmtTime(secs: number | null | undefined): string;
export function fmtDuration(secs: number): string;
export interface Verdict { seq: number; verdict: "PASS" | "FAIL"; output_hash: string; report_hash: string; at: number }
export interface Job {
  hub_id: string;
  job_id: number; owner_id: string; buyer_agent: string; provider_id: string; evaluator_id: string; amount: string;
  template_id: string; spec_json: string; draft_id: string; input_hash: string; work_hash: string; canary_commitment: string;
  created_at: number; deadline: number; max_attempts: number; attempts_used: number; eval_window_secs: number;
  submission_seq: number; current_output_hash: string | null; submitted_at: number | null;
  status: JobStatus; verdicts: Verdict[]; canaries_revealed: boolean;
}
export interface Policy {
  max_per_job: string; max_per_day: string; evaluator_id: string; max_open_jobs: number; allowed_templates: string[]; allowed_providers: string[];
  max_deadline_secs: number; max_attempts: number; expires_at: number;
}
export interface Budget { owner_id: string; agent_id: string; balance: string; open_jobs: number; spend_day: number; spent_today: string; revoked: boolean; policy: Policy }
export interface JobRef { job_id: number; account_id: string; owner_id: string; agent_id: string; provider_id: string; amount: string; phase: Phase }
export interface Limits { max_job_amount: string; max_total_held: string; eval_window_secs: number; min_deadline_secs: number; max_deadline_secs: number; max_attempts: number }
export interface Totals { deposited: string; withdrawn: string; budgets: string; escrow: string; released: string; storage: string }
export interface Chain {
  view(method: string, args?: object, account?: string): Promise<unknown>;
  getJob(id: number): Promise<Job | null>;
  getBudget(owner: string, agent: string): Promise<Budget | null>;
  getJobRef(id: number): Promise<JobRef | null>;
  getJobCount(): Promise<number>;
  getLimits(): Promise<Limits>;
  getTotals(): Promise<Totals>;
  isStopped(): Promise<boolean>;
}
export function makeChain(o: { contractId: string; rpcs?: string[]; fetchImpl?: typeof fetch }): Chain;
export function latestJob(chain: Pick<Chain, "getJob" | "getJobCount">, lookBack?: number): Promise<Job | null>;
export function sha256Hex(bytes: ArrayBuffer | Uint8Array): Promise<string>;
