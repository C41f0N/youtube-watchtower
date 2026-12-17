import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import {
  Loader2,
  Maximize2,
  RefreshCw,
  RotateCw,
  X,
} from "lucide-react";
import { fetchGraph } from "../lib/api";
import {
  buildGraphModel,
  computeVisibility,
  duplicateSeedLabels,
  pairKey,
  STATE_LABELS,
  type GraphMode,
  type PairRef,
} from "../lib/graph";
import { formatCount, formatDate } from "../lib/format";
import type { GraphNode, GraphState, VideoDetail } from "../lib/types";
import GraphCanvas, { type GraphCanvasHandle } from "./GraphCanvas";

type Props = {
  onOpenVideo: (videoId: string) => void;
  detail?: VideoDetail;
};

const MODES: Array<{ value: GraphMode; label: string; hint: string }> = [
  {
    value: "videos",
    label: "Videos",
    hint: "All indexed videos, seed root links and recommendation edges.",
  },
  {
    value: "hubs",
    label: "Videos + channels",
    hint: "Videos plus a channel node connected to each of its videos.",
  },
  {
    value: "channels",
    label: "Channels only",
    hint: "Collapse every channel to one node, aggregating all its videos.",
  },
];

const STATE_DOT: Record<GraphState, string> = {
  expanded: "#34d399",
  queued: "#fbbf24",
  rejected: "#fb7185",
  untracked: "#64748b",
};

const STATE_ORDER: GraphState[] = ["expanded", "queued", "rejected", "untracked"];

function truncate(text: string, max: number): string {
  if (text.length <= max) return text;
  return `${text.slice(0, max - 1)}…`;
}

function seedVideoLabel(video: GraphNode): string {
  return video.title || video.id;
}

function ChannelInspector({
  modelChannelLabel,
  videos,
  totalVideos,
  visibleCount,
  onOpenVideo,
  onClose,
}: {
  modelChannelLabel: string;
  videos: GraphNode[];
  totalVideos: number;
  visibleCount: number;
  onOpenVideo: (videoId: string) => void;
  onClose: () => void;
}) {
  const sorted = useMemo(() => {
    const stateRank: Record<GraphState, number> = {
      expanded: 0,
      queued: 1,
      rejected: 2,
      untracked: 3,
    };
    return [...videos].sort((a, b) => {
      const rank = stateRank[a.state] - stateRank[b.state];
      if (rank !== 0) return rank;
      return a.title.localeCompare(b.title);
    });
  }, [videos]);
  const shown = sorted.slice(0, 70);

  return (
    <aside className="absolute top-3 right-3 bottom-3 z-10 flex w-[min(22rem,calc(100%-1.5rem))] flex-col overflow-hidden rounded-xl border border-white/12 bg-ink-950/92 shadow-2xl backdrop-blur">
      <header className="flex shrink-0 items-start justify-between gap-2 border-b border-white/8 px-3 py-2.5">
        <div className="min-w-0">
          <h2 className="truncate text-sm font-semibold text-neutral-100">
            {modelChannelLabel}
          </h2>
          <p className="mt-0.5 font-mono text-[10px] text-neutral-500">
            {formatCount(visibleCount)} visible · {formatCount(totalVideos)} videos
          </p>
        </div>
        <button
          type="button"
          onClick={onClose}
          aria-label="Close channel inspector"
          className="rounded-md border border-white/10 p-1 text-neutral-400 transition hover:bg-white/10 hover:text-neutral-100"
        >
          <X className="size-3.5" />
        </button>
      </header>
      <div className="min-h-0 flex-1 overflow-y-auto p-1.5">
        {shown.length === 0 ? (
          <p className="px-2 py-4 text-xs text-neutral-500">
            No videos in this channel match the current filters.
          </p>
        ) : (
          <ul className="space-y-0.5">
            {shown.map((video) => (
              <li key={video.id}>
                <button
                  type="button"
                  onClick={() => onOpenVideo(video.id)}
                  className="flex w-full items-start gap-2 rounded-lg px-2 py-1.5 text-left transition hover:bg-white/6"
                >
                  <span
                    className="mt-1.5 inline-block size-1.5 shrink-0 rounded-full"
                    style={{ backgroundColor: STATE_DOT[video.state] }}
                    title={STATE_LABELS[video.state]}
                  />
                  <span className="min-w-0 flex-1">
                    <span className="line-clamp-2 block text-[11px] leading-snug text-neutral-300">
                      {seedVideoLabel(video)}
                    </span>
                    <span className="mt-0.5 flex flex-wrap items-center gap-x-1.5 font-mono text-[9px] text-neutral-600">
                      <span>{STATE_LABELS[video.state]}</span>
                      <span>·</span>
                      <span>{formatDate(video.published_at)}</span>
                      {video.lang && (
                        <>
                          <span>·</span>
                          <span>{video.lang}</span>
                        </>
                      )}
                    </span>
                  </span>
                </button>
              </li>
            ))}
          </ul>
        )}
        {sorted.length > shown.length && (
          <p className="px-2 py-2 text-[10px] text-neutral-600">
            Showing {shown.length} of {sorted.length} matching videos. Use the
            filter chips or search view for the rest.
          </p>
        )}
      </div>
    </aside>
  );
}

function SeedInspector({
  seedId,
  seedLabel,
  seedValue,
  seedKind,
  seedRoots,
  ownedVideos,
  channelOnly,
  onClose,
}: {
  seedId: string;
  seedLabel: string;
  seedValue: string;
  seedKind: string;
  seedRoots: number;
  ownedVideos: number;
  channelOnly: boolean;
  onClose: () => void;
}) {
  return (
    <aside className="absolute top-3 right-3 z-10 w-[min(21rem,calc(100%-1.5rem))] rounded-xl border border-white/12 bg-ink-950/92 p-3 shadow-2xl backdrop-blur">
      <div className="flex items-start justify-between gap-2">
        <div className="min-w-0">
          <h2 className="truncate text-sm font-semibold text-neutral-100">
            {seedLabel}
          </h2>
          <p className="mt-0.5 font-mono text-[10px] text-neutral-600">
            seed {seedId.slice(0, 8)}
          </p>
        </div>
        <button
          type="button"
          onClick={onClose}
          aria-label="Close seed inspector"
          className="rounded-md border border-white/10 p-1 text-neutral-400 transition hover:bg-white/10 hover:text-neutral-100"
        >
          <X className="size-3.5" />
        </button>
      </div>
      <dl className="mt-3 space-y-1.5 text-[11px]">
        <div className="flex gap-2">
          <dt className="w-16 shrink-0 text-neutral-600">kind</dt>
          <dd className="text-neutral-300">{seedKind}</dd>
        </div>
        <div className="flex gap-2">
          <dt className="w-16 shrink-0 text-neutral-600">value</dt>
          <dd className="font-mono break-all text-neutral-400">{seedValue}</dd>
        </div>
        <div className="flex gap-2">
          <dt className="w-16 shrink-0 text-neutral-600">root videos</dt>
          <dd className="font-mono text-neutral-300">{formatCount(seedRoots)}</dd>
        </div>
        <div className="flex gap-2">
          <dt className="w-16 shrink-0 text-neutral-600">owned</dt>
          <dd className="font-mono text-neutral-300">
            {formatCount(ownedVideos)} indexed
          </dd>
        </div>
        {channelOnly && (
          <div className="flex gap-2">
            <dt className="w-16 shrink-0 text-neutral-600">scope</dt>
            <dd className="text-accent">this channel only</dd>
          </div>
        )}
      </dl>
    </aside>
  );
}

export default function GraphView({ onOpenVideo, detail }: Props) {
  const [mode, setMode] = useState<GraphMode>("videos");
  const [hiddenSeeds, setHiddenSeeds] = useState<Set<string>>(new Set());
  const [hiddenStates, setHiddenStates] = useState<Set<GraphState>>(new Set());
  const [hideIsolated, setHideIsolated] = useState(false);
  const [showSeedLinks, setShowSeedLinks] = useState(true);
  const [activePairKey, setActivePairKey] = useState<string | null>(null);
  const [selectedNodeId, setSelectedNodeId] = useState<string | null>(null);
  const [selectedChannelKey, setSelectedChannelKey] = useState<string | null>(null);
  const [selectedSeedId, setSelectedSeedId] = useState<string | null>(null);
  const [layoutBusy, setLayoutBusy] = useState(false);
  const canvasRef = useRef<GraphCanvasHandle>(null);

  const graphQuery = useQuery({
    queryKey: ["graph"],
    queryFn: fetchGraph,
    staleTime: 60_000,
    refetchOnWindowFocus: false,
  });

  const data = graphQuery.data;
  const model = useMemo(
    () => (data ? buildGraphModel(data, mode) : null),
    [data, mode],
  );
  const visibility = useMemo(
    () =>
      model
        ? computeVisibility(model, {
            hiddenSeeds,
            hiddenStates,
            hideIsolated,
            showSeedLinks,
            activePairKey,
          })
        : null,
    [
      model,
      hiddenSeeds,
      hiddenStates,
      hideIsolated,
      showSeedLinks,
      activePairKey,
    ],
  );

  useEffect(() => {
    setSelectedNodeId(null);
    setSelectedChannelKey(null);
    setSelectedSeedId(null);
  }, [mode]);

  useEffect(() => {
    if (!model || !detail?.video_id || !detail.published_at) return;
    if (model.mode === "channels") return;
    if (!model.graph.hasNode(detail.video_id)) return;
    model.graph.setNodeAttribute(
      detail.video_id,
      "publishedAt",
      detail.published_at,
    );
  }, [detail?.video_id, detail?.published_at, model]);

  const duplicateLabels = useMemo(
    () => (data ? duplicateSeedLabels(data.seeds) : new Set<string>()),
    [data],
  );
  const seedName = useCallback(
    (seedId: string): string => {
      const seed = data?.seeds.find((item) => item.id === seedId);
      if (!seed) return seedId.slice(0, 8);
      const base = truncate(seed.label, 20);
      if (!duplicateLabels.has(seed.label)) return base;
      const duplicates = data?.seeds.filter((item) => item.label === seed.label) ?? [];
      const index = duplicates.findIndex((item) => item.id === seed.id) + 1;
      return `${base} #${index}`;
    },
    [data, duplicateLabels],
  );

  const stateCounts = useMemo(() => {
    const counts: Record<GraphState, number> = {
      expanded: 0,
      queued: 0,
      rejected: 0,
      untracked: 0,
    };
    for (const node of data?.nodes ?? []) counts[node.state] += 1;
    return counts;
  }, [data]);

  const handleSelectNode = useCallback(
    (nodeId: string | null) => {
      if (!model) return;
      if (nodeId === null) {
        setSelectedNodeId(null);
        setSelectedChannelKey(null);
        setSelectedSeedId(null);
        return;
      }
      const attrs = model.graph.getNodeAttributes(nodeId) as Record<string, unknown>;
      const kind = attrs.kind as string;
      if (kind === "video") {
        setSelectedNodeId(nodeId);
        setSelectedChannelKey(null);
        setSelectedSeedId(null);
        onOpenVideo(attrs.videoId as string);
        return;
      }
      if (kind === "channel" || kind === "channelHub") {
        setSelectedNodeId(nodeId);
        setSelectedChannelKey(attrs.channelKey as string);
        setSelectedSeedId(null);
        return;
      }
      if (kind === "seed") {
        setSelectedNodeId(nodeId);
        setSelectedChannelKey(null);
        setSelectedSeedId(attrs.seedId as string);
      }
    },
    [model, onOpenVideo],
  );

  const channelVideos = useMemo(() => {
    if (!model || !selectedChannelKey) return [];
    return model.videosByChannel.get(selectedChannelKey) ?? [];
  }, [model, selectedChannelKey]);
  const visibleChannelVideos = useMemo(() => {
    if (!visibility) return [];
    return channelVideos.filter((video) => visibility.visibleVideoIds.has(video.id));
  }, [channelVideos, visibility]);

  const selectedSeed = selectedSeedId
    ? (model?.seedById.get(selectedSeedId) ?? null)
    : null;

  const toggleSeed = (seedId: string) => {
    setHiddenSeeds((previous) => {
      const next = new Set(previous);
      if (next.has(seedId)) next.delete(seedId);
      else next.add(seedId);
      return next;
    });
  };

  const toggleState = (state: GraphState) => {
    setHiddenStates((previous) => {
      const next = new Set(previous);
      if (next.has(state)) next.delete(state);
      else next.add(state);
      return next;
    });
  };

  const activePair: PairRef | null =
    activePairKey && data
      ? (() => {
          const link = data.seed_links.find(
            (item) => pairKey(item.a, item.b) === activePairKey,
          );
          return link ? { key: activePairKey, a: link.a, b: link.b } : null;
        })()
      : null;

  const loading = graphQuery.isPending && !data;
  const error = graphQuery.error;

  if (loading) {
    return (
      <div className="panel flex h-[min(72vh,780px)] min-h-[520px] flex-col items-center justify-center gap-2 text-xs text-neutral-500">
        <Loader2 className="size-4 animate-spin text-accent" />
        building the graph projection…
      </div>
    );
  }

  if (error && !data) {
    return (
      <div className="panel flex h-80 flex-col items-center justify-center gap-3 px-4 text-center">
        <p className="text-xs text-red-300">
          {error instanceof Error ? error.message : "failed to load graph"}
        </p>
        <button
          type="button"
          onClick={() => void graphQuery.refetch()}
          className="rounded-lg border border-white/10 px-2.5 py-1.5 text-[11px] text-neutral-300 hover:bg-white/10"
        >
          retry
        </button>
      </div>
    );
  }

  if (!model || !visibility || !data) return null;

  const totalVideos = data.stats.videos;
  const visibleChannels =
    mode === "channels" ? visibility.visibleChannelKeys.size : model.videosByChannel.size;
  const inspectorOpen = selectedChannelKey !== null || selectedSeedId !== null;

  return (
    <section className="panel overflow-hidden">
      <div className="space-y-2.5 border-b border-white/8 p-3">
        <div className="flex flex-wrap items-center gap-2">
          <div className="flex gap-1 rounded-lg border border-white/10 bg-ink-950 p-0.5">
            {MODES.map((item) => (
              <button
                key={item.value}
                type="button"
                title={item.hint}
                aria-pressed={mode === item.value}
                onClick={() => setMode(item.value)}
                className={`rounded-md px-2.5 py-1 text-[11px] font-medium transition ${
                  mode === item.value
                    ? "bg-white/10 text-neutral-100"
                    : "text-neutral-500 hover:text-neutral-300"
                }`}
              >
                {item.label}
              </button>
            ))}
          </div>

          <span className="font-mono text-[10px] text-neutral-500">
            {formatCount(visibility.visibleVideoCount)} / {formatCount(totalVideos)}{" "}
            videos
            <span className="text-neutral-700"> · </span>
            {formatCount(visibility.visibleNodeCount)} nodes
            <span className="text-neutral-700"> · </span>
            {formatCount(visibility.visibleEdgeCount)} edges
            {mode === "channels" && (
              <>
                <span className="text-neutral-700"> · </span>
                {formatCount(visibleChannels)} channels
              </>
            )}
          </span>

          <div className="ml-auto flex items-center gap-1.5">
            <button
              type="button"
              onClick={() => canvasRef.current?.fit()}
              title="Fit the whole graph in view"
              className="flex items-center gap-1 rounded-lg border border-white/10 bg-white/5 px-2 py-1 text-[10px] font-medium text-neutral-300 transition hover:bg-white/10"
            >
              <Maximize2 className="size-3" /> fit
            </button>
            <button
              type="button"
              onClick={() => canvasRef.current?.reheat()}
              disabled={layoutBusy}
              title="Run more layout iterations from the current positions"
              className="flex items-center gap-1 rounded-lg border border-white/10 bg-white/5 px-2 py-1 text-[10px] font-medium text-neutral-300 transition hover:bg-white/10 disabled:cursor-not-allowed disabled:opacity-40"
            >
              {layoutBusy ? (
                <Loader2 className="size-3 animate-spin" />
              ) : (
                <RefreshCw className="size-3" />
              )}
              reheat
            </button>
            <button
              type="button"
              onClick={() => void graphQuery.refetch()}
              disabled={graphQuery.isFetching}
              title="Reload graph data from SQLite"
              className="flex items-center gap-1 rounded-lg border border-white/10 bg-white/5 px-2 py-1 text-[10px] font-medium text-neutral-300 transition hover:bg-white/10 disabled:cursor-not-allowed disabled:opacity-40"
            >
              <RotateCw
                className={`size-3 ${graphQuery.isFetching ? "animate-spin" : ""}`}
              />
              reload
            </button>
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
          <div className="flex flex-wrap items-center gap-1.5">
            <span className="text-[10px] tracking-wide text-neutral-600 uppercase">
              seeds
            </span>
            {data.seeds.map((seed) => {
              const hidden = hiddenSeeds.has(seed.id);
              const color = model.seedColors.get(seed.id) ?? "#94a3b8";
              const owned = model.seedVideoCounts.get(seed.id) ?? 0;
              return (
                <button
                  key={seed.id}
                  type="button"
                  onClick={() => toggleSeed(seed.id)}
                  aria-pressed={!hidden}
                  title={`${seed.label} · ${seed.kind} · ${seed.roots.length} roots · ${owned} videos`}
                  className={`flex items-center gap-1 rounded-md border px-1.5 py-0.5 text-[10px] transition ${
                    hidden
                      ? "border-white/5 text-neutral-600 line-through opacity-50"
                      : "border-white/10 bg-white/5 text-neutral-300 hover:bg-white/10"
                  }`}
                >
                  <span
                    className="inline-block size-1.5 rounded-full"
                    style={{ backgroundColor: hidden ? "#4b5563" : color }}
                  />
                  <span className="max-w-32 truncate">{seedName(seed.id)}</span>
                  <span className="font-mono text-[9px] text-neutral-500">
                    {formatCount(owned)}
                  </span>
                </button>
              );
            })}
            {hiddenSeeds.size > 0 && (
              <button
                type="button"
                onClick={() => setHiddenSeeds(new Set())}
                className="rounded-md px-1.5 py-0.5 text-[10px] text-accent hover:underline"
              >
                all
              </button>
            )}
          </div>

          <div className="flex flex-wrap items-center gap-1.5">
            <span className="text-[10px] tracking-wide text-neutral-600 uppercase">
              crawl state
            </span>
            {STATE_ORDER.map((state) => {
              const hidden = hiddenStates.has(state);
              return (
                <button
                  key={state}
                  type="button"
                  onClick={() => toggleState(state)}
                  aria-pressed={!hidden}
                  title={`Toggle ${state} videos`}
                  className={`flex items-center gap-1 rounded-md border px-1.5 py-0.5 text-[10px] transition ${
                    hidden
                      ? "border-white/5 text-neutral-600 line-through opacity-50"
                      : "border-white/10 bg-white/5 text-neutral-300 hover:bg-white/10"
                  }`}
                >
                  <span
                    className="inline-block size-1.5 rounded-full"
                    style={{
                      backgroundColor: hidden ? "#4b5563" : STATE_DOT[state],
                    }}
                  />
                  {STATE_LABELS[state]}
                  <span className="font-mono text-[9px] text-neutral-500">
                    {formatCount(stateCounts[state])}
                  </span>
                </button>
              );
            })}
          </div>

          <div className="flex flex-wrap items-center gap-3">
            <label
              className="flex cursor-pointer items-center gap-1.5 text-[10px] text-neutral-400 select-none"
              title="Hide videos with no recommendation edge"
            >
              <input
                type="checkbox"
                checked={hideIsolated}
                onChange={(event) => setHideIsolated(event.target.checked)}
                className="size-3 accent-accent"
              />
              hide isolated ({formatCount(model.isolatedVideos.size)})
            </label>
            <label
              className="flex cursor-pointer items-center gap-1.5 text-[10px] text-neutral-400 select-none"
              title="Links between two seeds when both can reach the same video"
            >
              <input
                type="checkbox"
                checked={showSeedLinks}
                onChange={(event) => setShowSeedLinks(event.target.checked)}
                className="size-3 accent-accent"
              />
              seed convergence
            </label>
          </div>
        </div>

        {showSeedLinks && visibility.pairStats.length > 0 && (
          <div className="flex flex-wrap items-center gap-1.5 border-t border-white/5 pt-2">
            <span className="text-[10px] tracking-wide text-neutral-600 uppercase">
              converged seeds
            </span>
            {[...visibility.pairStats]
              .sort((a, b) => b.shared - a.shared || b.visibleShared - a.visibleShared)
              .map((pair) => {
                const selected = activePairKey === pair.key;
                const disabled = pair.visibleShared === 0;
                return (
                  <button
                    key={pair.key}
                    type="button"
                    disabled={disabled}
                    onClick={() =>
                      setActivePairKey((previous) =>
                        previous === pair.key ? null : pair.key,
                      )
                    }
                    title={`${seedName(pair.a)} ↔ ${seedName(pair.b)}: ${pair.visibleShared} visible shared videos (${pair.shared} total)`}
                    className={`flex items-center gap-1 rounded-md border px-1.5 py-0.5 text-[10px] transition ${
                      selected
                        ? "border-accent/50 bg-accent/15 text-accent"
                        : disabled
                          ? "border-white/5 text-neutral-700"
                          : "border-white/8 bg-white/[0.03] text-neutral-400 hover:bg-white/8 hover:text-neutral-200"
                    }`}
                  >
                    <span
                      className="inline-block size-1.5 rounded-full"
                      style={{
                        backgroundColor: model.seedColors.get(pair.a) ?? "#94a3b8",
                      }}
                    />
                    <span className="max-w-24 truncate">{seedName(pair.a)}</span>
                    <span className="text-neutral-600">↔</span>
                    <span
                      className="inline-block size-1.5 rounded-full"
                      style={{
                        backgroundColor: model.seedColors.get(pair.b) ?? "#94a3b8",
                      }}
                    />
                    <span className="max-w-24 truncate">{seedName(pair.b)}</span>
                    <span className="font-mono text-[9px]">
                      {pair.visibleShared === pair.shared
                        ? formatCount(pair.shared)
                        : `${formatCount(pair.visibleShared)}/${formatCount(pair.shared)}`}
                    </span>
                  </button>
                );
              })}
            {activePair && (
              <button
                type="button"
                onClick={() => setActivePairKey(null)}
                className="px-1 text-[10px] text-accent hover:underline"
              >
                clear
              </button>
            )}
          </div>
        )}
      </div>

      <div className="relative h-[min(72vh,780px)] min-h-[520px] w-full bg-ink-950/35">
        <GraphCanvas
          ref={canvasRef}
          model={model}
          visibility={visibility}
          selectedNodeId={selectedNodeId}
          onSelectNode={handleSelectNode}
          onLayoutBusy={setLayoutBusy}
        />

        {selectedChannelKey && (
          <ChannelInspector
            modelChannelLabel={
              model.channelLabels.get(selectedChannelKey) ?? selectedChannelKey
            }
            videos={visibleChannelVideos}
            totalVideos={channelVideos.length}
            visibleCount={visibleChannelVideos.length}
            onOpenVideo={onOpenVideo}
            onClose={() => {
              setSelectedChannelKey(null);
              setSelectedNodeId(null);
            }}
          />
        )}

        {!inspectorOpen && selectedSeed && (
          <SeedInspector
            seedId={selectedSeed.id}
            seedLabel={selectedSeed.label}
            seedValue={selectedSeed.value}
            seedKind={selectedSeed.kind}
            seedRoots={selectedSeed.roots.length}
            ownedVideos={model.seedVideoCounts.get(selectedSeed.id) ?? 0}
            channelOnly={selectedSeed.channel_only}
            onClose={() => {
              setSelectedSeedId(null);
              setSelectedNodeId(null);
            }}
          />
        )}

        {mode === "videos" && !layoutBusy && !inspectorOpen && (
          <p className="pointer-events-none absolute right-3 bottom-3 z-10 max-w-xs text-right font-mono text-[10px] leading-relaxed text-neutral-600">
            nodes color = seed origin · links = seed roots &amp; recs
            <br />
            click a video for details · click a seed to inspect
          </p>
        )}
      </div>
    </section>
  );
}
