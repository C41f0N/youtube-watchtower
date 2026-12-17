import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Activity,
  AlertTriangle,
  Loader2,
  Pause,
  Play,
  Radio,
} from "lucide-react";
import {
  fetchAutoStatus,
  fetchModelStatus,
  pauseAutoCrawl,
  startAutoCrawl,
} from "../lib/api";
import { formatCount, formatEta, formatRate } from "../lib/format";

const STATE_LABEL: Record<string, string> = {
  idle: "idle",
  running: "running",
  pausing: "pausing…",
  paused: "paused",
  error: "error",
};

const STATE_COLOR: Record<string, string> = {
  idle: "text-neutral-500",
  running: "text-emerald-300",
  pausing: "text-amber-300",
  paused: "text-neutral-300",
  error: "text-red-300",
};

function Counter({ label, value }: { label: string; value: string }) {
  return (
    <div className="rounded-lg border border-white/6 bg-ink-950/55 px-2 py-1.5">
      <div className="font-mono text-[11px] text-neutral-200">{value}</div>
      <div className="mt-0.5 text-[9px] tracking-wide text-neutral-600 uppercase">
        {label}
      </div>
    </div>
  );
}

export default function AutoCrawlPanel() {
  const queryClient = useQueryClient();
  const auto = useQuery({
    queryKey: ["auto"],
    queryFn: fetchAutoStatus,
    refetchInterval: (query) =>
      query.state.data?.status === "running" || query.state.data?.status === "pausing"
        ? 1_000
        : 3_000,
  });
  const model = useQuery({
    queryKey: ["model"],
    queryFn: fetchModelStatus,
    refetchInterval: 3_000,
  });

  const refresh = () => {
    queryClient.invalidateQueries({ queryKey: ["auto"] });
    queryClient.invalidateQueries({ queryKey: ["stats"] });
    queryClient.invalidateQueries({ queryKey: ["jobs"] });
    queryClient.invalidateQueries({ queryKey: ["model"] });
  };

  const start = useMutation({ mutationFn: startAutoCrawl, onSuccess: refresh });
  const pause = useMutation({ mutationFn: pauseAutoCrawl, onSuccess: refresh });
  const state = auto.data;
  const status = state?.status ?? "idle";
  const active = status === "running" || status === "pausing";
  const error = start.error ?? pause.error;
  const modelReady = model.data?.ready ?? false;

  return (
    <section className="panel p-3">
      <div className="mb-2 flex items-center justify-between gap-2">
        <h2 className="flex items-center gap-1.5 text-xs font-semibold tracking-wide text-neutral-300 uppercase">
          <Radio className="size-3.5 text-accent" /> Auto Crawl
        </h2>
        <span className={`font-mono text-[10px] ${STATE_COLOR[status] ?? "text-neutral-400"}`}>
          {STATE_LABEL[status] ?? status}
        </span>
      </div>

      <button
        type="button"
        disabled={status === "pausing" || start.isPending || pause.isPending || (!active && !modelReady)}
        onClick={() => (active ? pause.mutate() : start.mutate())}
        className={`flex w-full items-center justify-center gap-1.5 rounded-lg py-1.5 text-[11px] font-medium ring-1 transition disabled:cursor-not-allowed disabled:opacity-40 ${
          active
            ? "bg-amber-400/10 text-amber-200 ring-amber-300/25 hover:bg-amber-400/20"
            : "bg-accent/15 text-accent ring-accent/30 hover:bg-accent/25"
        }`}
      >
        {start.isPending || pause.isPending ? (
          <Loader2 className="size-3 animate-spin" />
        ) : active ? (
          <Pause className="size-3" />
        ) : (
          <Play className="size-3" />
        )}
        {status === "pausing"
          ? "pausing…"
          : active
            ? "pause"
            : status === "paused"
              ? "resume"
              : "start"}
      </button>

      {!modelReady && (
        <p className="mt-2 flex items-start gap-1.5 text-[10px] leading-relaxed text-amber-300/90">
          <AlertTriangle className="mt-0.5 size-3 shrink-0" />
          Embedding model not verified. Download it in setup before starting.
        </p>
      )}

      <div className="mt-2 grid grid-cols-3 gap-1.5">
        <Counter label="pages" value={formatCount(state?.pages_crawled ?? 0)} />
        <Counter label="indexed" value={formatCount(state?.videos_indexed ?? 0)} />
        <Counter label="pending" value={formatCount(state?.frontier_pending ?? 0)} />
        <Counter label="embed q" value={formatCount(state?.embed_queue ?? 0)} />
        <Counter label="embedded" value={formatCount(state?.embeddings_completed ?? 0)} />
        <Counter label="rate" value={formatRate(state?.pages_per_minute ?? 0)} />
      </div>

      <div className="mt-2 flex items-center justify-between gap-2 font-mono text-[10px] text-neutral-600">
        <span>
          {active
            ? state?.eta_s != null
              ? `drain ETA ~${formatEta(state.eta_s)}`
              : "drain ETA estimating…"
            : `session ${formatEta(state?.session_elapsed_s ?? 0)}`}
        </span>
        <span>{(state?.pending_seeds?.length ?? 0) > 0 ? `${state?.pending_seeds.length} seed queued` : "no page cap"}</span>
      </div>

      {(state?.last_error || error) && (
        <p className="mt-2 break-words text-[10px] leading-relaxed text-red-300">
          {error instanceof Error ? error.message : state?.last_error}
        </p>
      )}

      <p className="mt-2 flex items-start gap-1.5 text-[10px] leading-relaxed text-neutral-600">
        <Activity className="mt-0.5 size-3 shrink-0" />
        Crawl and embedding run together indefinitely. Seeds added while paused
        queue until resume; seeds added while running bootstrap immediately.
      </p>
    </section>
  );
}
