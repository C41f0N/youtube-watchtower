import type { SearchHit } from "../lib/types";
import { formatDuration, formatRelative } from "../lib/format";
import Thumbnail from "./Thumbnail";

type Props = {
  hit: SearchHit;
  rank: number;
  onSelect: (hit: SearchHit) => void;
};

function Metric({ label, value }: { label: string; value: string }) {
  return (
    <span className="flex items-baseline gap-1">
      <span className="text-neutral-500">{label}</span>
      <span className="font-mono text-neutral-300">{value}</span>
    </span>
  );
}

export default function ResultCard({ hit, rank, onSelect }: Props) {
  const lexical = hit.rerank_score ?? hit.score;

  return (
    <li
      className="group relative rounded-xl border border-white/8 bg-ink-900/50 p-3
                 transition hover:border-white/15 hover:bg-ink-900/80 sm:p-4"
    >
      <div className="flex gap-3 sm:gap-4">
        <span className="mt-1 w-5 shrink-0 text-right font-mono text-xs text-neutral-600">
          {rank}
        </span>

        <button
          type="button"
          onClick={() => onSelect(hit)}
          aria-label={`Open details for ${hit.title}`}
          className="flex min-w-0 flex-1 cursor-pointer gap-3 text-left focus:outline-none
                     sm:gap-4"
        >
          <span className="relative aspect-video w-28 shrink-0 self-start overflow-hidden rounded-lg border border-white/8 bg-ink-950 sm:w-40">
            <Thumbnail
              videoId={hit.video_id}
              alt=""
              quality="mq"
              className="h-full w-full object-cover"
            />
            {hit.duration_s != null && hit.duration_s > 0 && (
              <span
                className="absolute right-1 bottom-1 rounded bg-black/80 px-1 py-0.5
                           font-mono text-[10px] leading-none text-neutral-200"
              >
                {formatDuration(hit.duration_s)}
              </span>
            )}
          </span>

          <span className="min-w-0 flex-1">
            <span
              className="line-clamp-2 text-[15px] leading-snug font-medium text-neutral-100
                         decoration-accent/40 underline-offset-2 group-hover:underline"
            >
              {hit.title}
            </span>

            <span className="mt-1.5 flex flex-wrap items-center gap-x-2 gap-y-1 text-xs text-neutral-500">
              <span className="text-neutral-400">
                {hit.channel_title ?? "unknown channel"}
              </span>
              <span aria-hidden>·</span>
              <span>{formatRelative(hit.published_at)}</span>
              <span aria-hidden>·</span>
              <span className="font-mono">{formatDuration(hit.duration_s)}</span>
              {hit.lang && <span className="chip">{hit.lang}</span>}
              {hit.is_short && <span className="chip">short</span>}
            </span>

            <span className="mt-2 flex flex-wrap items-center gap-x-4 gap-y-1 text-[11px]">
              <Metric label="score" value={lexical.toFixed(3)} />
              <Metric label="dense" value={hit.dense_score.toFixed(3)} />
              <Metric label="trigram" value={hit.trigram_score.toFixed(3)} />
              {hit.rerank_score !== null && (
                <Metric label="rerank" value={hit.rerank_score.toFixed(3)} />
              )}
              {hit.graph_score > 0 && (
                <Metric label="graph" value={hit.graph_score.toFixed(2)} />
              )}
            </span>
          </span>
        </button>

        <a
          href={`https://www.youtube.com/watch?v=${hit.video_id}`}
          target="_blank"
          rel="noreferrer noopener"
          title="Open on YouTube"
          onClick={(event) => event.stopPropagation()}
          className="self-start rounded-md border border-white/10 px-2 py-1 font-mono text-[10px]
                     text-neutral-500 opacity-0 transition group-hover:opacity-100 hover:text-neutral-200
                     focus:opacity-100"
        >
          {hit.video_id} ↗
        </a>
      </div>
    </li>
  );
}
