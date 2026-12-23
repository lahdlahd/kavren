"use client";
import { NETWORK, chain } from "@/lib/config";
import { latestJob } from "@/lib/near.mjs";
import { sealFor } from "@/lib/timeline.mjs";
import { Seal } from "./Seal";
import { useAsync } from "./useJob";

export function LatestSeal() {
  const s = useAsync(() => latestJob(chain), []);
  if (s.state === "loading") return <p className="muted small" aria-live="polite">Reading the latest job from NEAR…</p>;
  if (s.state === "error") return <p className="muted small">Couldn&apos;t reach NEAR {NETWORK}: {s.message}</p>;
  if (!s.value) return <p className="muted small">No jobs on this contract yet.</p>;
  const j = s.value;
  return (
    <a className="seal-link" href={`/job/?id=${j.job_id}`}>
      <Seal seal={sealFor(j, Date.now() / 1000)} stamp />
      <small>Latest job on {NETWORK}: job {j.job_id}. Open its proof page</small>
    </a>
  );
}
