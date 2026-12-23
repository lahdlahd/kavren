import type { Limits, Policy } from "./near.mjs";
export interface PolicyForm { maxPerJob: string; maxPerDay: string; evaluator: string; maxOpenJobs: string; templates: string; providers: string; maxDeadlineHours: string; maxAttempts: string; expiresAt: string }
export const EMPTY_FORM: PolicyForm;
export function policyToForm(p: Policy): PolicyForm;
export function formToPolicy(f: PolicyForm, limits: Limits | null, nowSecs: number, parties?: string[]): { policy?: Policy; errors?: Partial<Record<keyof PolicyForm, string>> };
