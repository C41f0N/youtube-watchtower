import type { Stats } from "../lib/types";
import { formatCount } from "../lib/format";

type Props = { stats: Stats | undefined; loading: boolean };

function Row({ label, value, tone }: { label: string; value: string; tone?: string }) {
  return (
    <div className="flex items-baseline justify-between gap-2 py-1">
      <span className="text-[11px] tracking-wide text-neutral-500 uppercase">{label}</span>
      <span className={`font-mono text-sm ${tone ?? "text-neutral-200"}`}>{value}</span>
    </div>
  );
}

export default function StatsGrid({ stats, loading }: Props) {
  const videos = stats?.videos;
  const index = stats?.index;

  return (
    <section className="panel p-3">
      <header className="mb-1 flex items-center justify-between">
        <h2 className="text-xs font-semibold tracking-wide text-neutral-300 uppercase">
          Corpus
        </h2>
        {loading && <span className="text-[10px] text-neutral-600">syncing…</span>}
      </header>

      <div className="divide-y divide-white/5">
        <Row label="videos" value={formatCount(videos?.total)} />
        <Row label="expanded" value={formatCount(videos?.expanded)} />
        <Row
          label="frontier"
          value={formatCount(stats?.frontier.pending)}
          tone="text-accent"
        />
        <Row label="vectors" value={formatCount(index?.vectors)} />
        <Row label="edges" value={formatCount(stats?.edges)} />
        <Row label="channels" value={formatCount(videos?.channels)} />
        <Row
          label="embed queue"
          value={formatCount(videos?.embed_queue)}
          tone={
            (videos?.embed_queue ?? 0) > 0 ? "text-amber-300" : "text-neutral-400"
          }
        />
      </div>

      {index && !index.ok && (
        <p className="mt-2 rounded-md bg-red-500/10 px-2 py-1 text-[11px] text-red-300">
          vector index: {index.error}
        </p>
      )}
    </section>
  );
}
