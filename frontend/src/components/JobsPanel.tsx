import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { DownloadCloud, Loader2, Play, RefreshCw, Square } from "lucide-react";
import { cancelJob, fetchAutoStatus, startJob } from "../lib/api";
import { formatCount, formatEta, formatRate } from "../lib/format";
import type { CrawlProgress, JobState } from "../lib/types";

type Props = { jobs: JobState | undefined };

const buttonClass =
  "flex items-center justify-center gap-1.5 rounded-lg border border-white/10 bg-white/5 " +
  "px-2 py-1.5 text-[11px] font-medium text-neutral-300 transition " +
  "hover:border-white/20 hover:bg-white/10 disabled:cursor-not-allowed disabled:opacity-40";

const stopButtonClass =
  "flex items-center gap-1 rounded-md border border-red-400/30 bg-red-500/10 " +
  "px-1.5 py-0.5 text-[10px] font-medium text-red-300 transition " +
  "hover:bg-red-500/20 disabled:opacity-40";

function CrawlProgressView({ progress }: { progress: Partial<CrawlProgress> }) {
  if (typeof progress.pages !== "number") return null;

  const pages = progress.pages;
  const target = progress.target_pages ?? null;
  const indefinite = progress.indefinite ?? target === null;
  const pending = progress.frontier_pending ?? 0;
  const eta = progress.eta_s ?? null;
  const percent =
    target != null && target > 0 ? Math.min(100, (pages / target) * 100) : null;

  let etaText: string;
  if (indefinite) {
    if (pending === 0) {
      etaText = "frontier empty · waiting";
    } else if (eta == null) {
      etaText = "drain ETA estimating…";
    } else {
      etaText = `drain ETA ~${formatEta(eta)}`;
    }
  } else if (eta == null) {
    etaText = pages === 0 ? "ETA estimating…" : "ETA —";
  } else {
    etaText = `ETA ${formatEta(eta)}`;
  }

  return (
    <div className="mt-1.5 space-y-1">
      <div className="flex items-center justify-between gap-2 font-mono text-[10px] text-neutral-400">
        <span>
          {indefinite
            ? `${formatCount(pages)} pages · ∞`
            : `${formatCount(pages)} / ${formatCount(target)} pages`}
        </span>
        <span className="text-neutral-600">{formatRate(progress.pages_per_minute)}</span>
      </div>

      {percent !== null && (
        <div className="h-1 overflow-hidden rounded-full bg-white/8">
          <div
            className="h-full rounded-full bg-accent/70 transition-[width] duration-300"
            style={{ width: `${percent}%` }}
          />
        </div>
      )}

      <div className="flex items-center justify-between gap-2 text-[10px]">
        <span className={indefinite ? "text-amber-300/80" : "text-accent"}>
          {etaText}
        </span>
        {indefinite && (
          <span className="font-mono text-neutral-600">
            {formatCount(pending)} pending
          </span>
        )}
      </div>

      {(progress.admitted ?? 0) > 0 && (
        <p className="font-mono text-[10px] text-neutral-600">
          +{formatCount(progress.admitted)} admitted
          {progress.errors ? ` · ${progress.errors} errors` : ""}
        </p>
      )}
    </div>
  );
}

export default function JobsPanel({ jobs }: Props) {
  const [pages, setPages] = useState(20);
  const [indefinite, setIndefinite] = useState(false);
  const [allChannels, setAllChannels] = useState(false);
  const queryClient = useQueryClient();

  const auto = useQuery({
    queryKey: ["auto"],
    queryFn: fetchAutoStatus,
    refetchInterval: 2_000,
  });
  const autoActive =
    auto.data?.status === "running" || auto.data?.status === "pausing";
  const active = jobs?.active ?? (jobs?.current ? [jobs.current] : []);
  const running = new Set(active.map((job) => job.name));
  const last = jobs?.last;

  const refresh = () => {
    queryClient.invalidateQueries({ queryKey: ["jobs"] });
    queryClient.invalidateQueries({ queryKey: ["stats"] });
  };

  const start = useMutation({
    mutationFn: (name: "crawl" | "embed" | "refresh") =>
      startJob(
        name,
        name === "crawl"
          ? { pages: indefinite ? 0 : pages }
          : name === "embed"
            ? { batches: 20 }
            : { all: allChannels },
      ),
    onSuccess: refresh,
  });

  const cancel = useMutation({
    mutationFn: (name: string) => cancelJob(name),
    onSuccess: refresh,
  });

  const error = start.error ?? cancel.error;

  return (
    <details className="panel p-3">
      <summary className="cursor-pointer text-xs font-semibold tracking-wide text-neutral-400 uppercase select-none">
        Advanced jobs
      </summary>

      <div className="mt-2 mb-2 flex flex-wrap items-center gap-x-3 gap-y-1.5">
        <div className="flex items-center gap-2">
          <label htmlFor="crawl-pages" className="text-[11px] text-neutral-500">
            pages
          </label>
          <input
            id="crawl-pages"
            type="number"
            min={1}
            max={5000}
            disabled={indefinite}
            value={indefinite ? "" : pages}
            placeholder="∞"
            onChange={(event) => setPages(Number(event.target.value) || 1)}
            className="w-16 rounded-md border border-white/10 bg-ink-950 px-2 py-1 font-mono
                       text-xs text-neutral-200 placeholder:text-neutral-600
                       focus:border-accent/40 focus:outline-none disabled:opacity-40"
          />
        </div>
        <label
          className="flex cursor-pointer items-center gap-1.5 text-[11px] text-neutral-400
                     select-none"
          title="No page budget: keep crawling until the frontier is exhausted or you press stop"
        >
          <input
            type="checkbox"
            checked={indefinite}
            onChange={(event) => setIndefinite(event.target.checked)}
            className="size-3 accent-accent"
          />
          <span className="font-mono text-neutral-300">∞</span>
          indefinite
        </label>
        <label
          className="flex cursor-pointer items-center gap-1.5 text-[11px] text-neutral-400
                     select-none"
          title="RSS refresh: rehit every recorded channel now, ignoring the stale window and limit"
        >
          <input
            type="checkbox"
            checked={allChannels}
            onChange={(event) => setAllChannels(event.target.checked)}
            className="size-3 accent-accent"
          />
          all channels
        </label>
      </div>

      <div className="grid grid-cols-3 gap-1.5">
        <button
          className={buttonClass}
          disabled={running.has("crawl") || autoActive}
          onClick={() => start.mutate("crawl")}
        >
          <Play className="size-3" /> {indefinite ? "crawl ∞" : "crawl"}
        </button>
        <button
          className={buttonClass}
          disabled={running.has("embed") || autoActive}
          onClick={() => start.mutate("embed")}
        >
          <DownloadCloud className="size-3" /> embed
        </button>
        <button
          className={buttonClass}
          disabled={running.has("refresh")}
          onClick={() => start.mutate("refresh")}
        >
          <RefreshCw className="size-3" /> rss
        </button>
      </div>

      {autoActive && (
        <p className="mt-2 text-[10px] leading-relaxed text-neutral-500">
          Auto Crawl is running. Pause it before starting manual crawl or embed jobs.
        </p>
      )}

      {error && (
        <p className="mt-2 text-[11px] text-red-300">
          {error instanceof Error ? error.message : "request failed"}
        </p>
      )}

      {active.length > 0 ? (
        <div className="mt-2.5 space-y-1.5">
          {active.map((job) => (
            <div
              key={job.name}
              className="rounded-lg border border-white/8 bg-ink-950/60 px-2 py-1.5"
            >
              <div className="flex items-center gap-1.5 text-[11px]">
                <Loader2 className="size-3 animate-spin text-accent" />
                <span className="text-accent">{job.name}</span>
                <span className="ml-auto font-mono text-neutral-500">
                  {job.elapsed_s.toFixed(0)}s
                </span>
                <button
                  type="button"
                  onClick={() => cancel.mutate(job.name)}
                  disabled={cancel.isPending}
                  title={`Stop ${job.name}`}
                  className={stopButtonClass}
                >
                  <Square className="size-2.5 fill-current" />
                  {cancel.isPending && cancel.variables === job.name
                    ? "stopping…"
                    : "stop"}
                </button>
              </div>

              {job.name === "crawl" && (
                <CrawlProgressView progress={job.progress ?? {}} />
              )}
            </div>
          ))}
        </div>
      ) : (
        last && (
          <div className="mt-2.5 rounded-lg border border-white/8 bg-ink-950/60 px-2 py-1.5">
            <div className="flex items-center gap-1.5 text-[11px]">
              <span
                className={
                  last.status === "error"
                    ? "text-red-300"
                    : last.status === "cancelled"
                      ? "text-amber-300"
                      : "text-emerald-300"
                }
              >
                {last.name} {last.status}
              </span>
              <span className="ml-auto font-mono text-neutral-600">
                {last.elapsed_s.toFixed(0)}s
              </span>
            </div>
            {last.result && (
              <p className="mt-1 font-mono text-[10px] break-all text-neutral-500">
                {JSON.stringify(last.result)}
              </p>
            )}
            {last.error && (
              <p className="mt-1 text-[10px] break-words text-red-300">
                {last.error}
              </p>
            )}
          </div>
        )
      )}

      <p className="mt-2 text-[10px] leading-relaxed text-neutral-600">
        Manual one-shot jobs for debugging. Auto Crawl is the primary pipeline
        and blocks manual crawl/embed while it is running.
      </p>
    </details>
  );
}
