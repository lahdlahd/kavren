// Public settings compiled into the static site. Never put secrets here.
import { defaultRpcs, makeChain } from "./near.mjs";

// The hub. The network follows from its name, so the two can never disagree.
export const CONTRACT_ID = process.env.NEXT_PUBLIC_CONTRACT_ID || "v1.lahd-kavren.testnet";
export const NETWORK: "testnet" | "mainnet" = CONTRACT_ID.endsWith(".near") ? "mainnet" : "testnet";
export const DEFAULT_AGENT = process.env.NEXT_PUBLIC_DEFAULT_AGENT || "buyer-agent.lahd-kavren.testnet";
// Who judges jobs on this service: the starting value in the owner's rules.
export const DEFAULT_EVALUATOR = process.env.NEXT_PUBLIC_EVALUATOR || "evaluator.lahd-kavren.testnet";
// "same-origin" when the site is served by the API service itself (the Render setup);
// a URL for local review; empty to leave the API out entirely.
const api = (process.env.NEXT_PUBLIC_API_URL || "").trim();
export const API_ENABLED = api !== "";
export const API_URL = api === "same-origin" ? "" : api.replace(/\/$/, "");
const custom = (process.env.NEXT_PUBLIC_RPC_URLS || "").split(",").map((s) => s.trim()).filter(Boolean);
export const RPCS: string[] = custom.length ? custom : defaultRpcs(CONTRACT_ID);
export const EXPLORER = NETWORK === "testnet" ? "https://testnet.nearblocks.io" : "https://nearblocks.io";

export const chain = makeChain({ contractId: CONTRACT_ID, rpcs: RPCS });

export const accountUrl = (a: string) => `${EXPLORER}/address/${a}`;
export const txUrl = (h: string) => `${EXPLORER}/txns/${h}`;
