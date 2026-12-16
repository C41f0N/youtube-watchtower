import type { SearchDebug, SearchHit } from "../lib/types";
import ResultCard from "./ResultCard";

type Props = {
  hits: SearchHit[];
  debug?: SearchDebug;
  query: string;
  onSelect: (hit: SearchHit) => void;
};

export default function ResultList({ hits, debug, query, onSelect }: Props) {
  if (!hits.length) {
    return (
      <div className="panel mt-6 px-6 py-12 text-center">
        <p className="text-sm text-neutral-400">
          Nothing indexed matches <span className="font-medium text-neutral-200">“{query}”</span>.
        </p>
        <p className="mt-2 text-xs text-neutral-600">
          The crawl only knows what it has already seen. Seed a channel on the left
          and let it run.
        </p>
      </div>
    );
  }

  return (
    <div className="mt-5">
      <div className="mb-2 flex items-center justify-between px-1">
        <p className="text-xs text-neutral-500">
          {hits.length} result{hits.length === 1 ? "" : "s"}
        </p>
        {debug && (
          <p className="font-mono text-[11px] text-neutral-600">
            dense {debug.dense} · trigram {debug.trigram} · fused {debug.fused} ·{" "}
            {(debug.timings_ms.total ?? 0).toFixed(0)}ms
          </p>
        )}
      </div>
      <ul className="space-y-2">
        {hits.map((hit, index) => (
          <ResultCard
            key={hit.video_id}
            hit={hit}
            rank={index + 1}
            onSelect={onSelect}
          />
        ))}
      </ul>
    </div>
  );
}
