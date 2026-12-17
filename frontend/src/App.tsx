import { useEffect } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { keepPreviousData } from "@tanstack/react-query";
import { Network, Radar, Search } from "lucide-react";
import SearchBar from "./components/SearchBar";
import FilterBar from "./components/FilterBar";
import ResultList from "./components/ResultList";
import GraphView from "./components/GraphView";
import StatsGrid from "./components/StatsGrid";
import JobsPanel from "./components/JobsPanel";
import AutoCrawlPanel from "./components/AutoCrawlPanel";
import SetupScreen from "./components/SetupScreen";
import SeedForm from "./components/SeedForm";
import VideoDetailModal from "./components/VideoDetailModal";
import {
  fetchJobs,
  fetchSetupState,
  fetchStats,
  fetchVideo,
  onWatchtowerEvent,
  searchVideos,
} from "./lib/api";
import { isoDaysAgo } from "./lib/format";
import type { AutoState, JobState, ModelStatus, Stats } from "./lib/types";
import { useUrlQuery } from "./lib/query";

function EmptyState() {
  return (
    <div className="panel mt-6 px-8 py-14 text-center">
      <Radar className="mx-auto size-8 text-neutral-700" strokeWidth={1.5} />
      <h2 className="mt-4 text-sm font-medium text-neutral-300">
        Index first, search after
      </h2>
      <p className="mx-auto mt-2 max-w-md text-xs leading-relaxed text-neutral-500">
        Watchtower crawls the recommendation graph from a channel or a video,
        indexes titles only (plus hashtags, chapters and the first two description
        lines), and searches them with dense + trigram retrieval fused by rank.
      </p>
      <p className="mx-auto mt-3 max-w-md text-xs leading-relaxed text-neutral-600">
        Start with a seed on the left, run the pipeline until the frontier is
        empty, then search. Nothing here is queried from YouTube at search time —
        results are only as good as the crawl.
      </p>
    </div>
  );
}

export default function App() {
  const [query, setQuery] = useUrlQuery();
  const queryClient = useQueryClient();

  const setup = useQuery({
    queryKey: ["setup"],
    queryFn: fetchSetupState,
    refetchInterval: (q) =>
      q.state.data && !q.state.data.setup_complete ? 1_500 : false,
  });

  useEffect(() => {
    let disposed = false;
    const unsubscribers: Array<() => void> = [];
    const subscribe = async () => {
      const jobsOff = await onWatchtowerEvent<JobState>("jobs", (jobs) =>
        queryClient.setQueryData(["jobs"], jobs),
      );
      if (disposed) jobsOff();
      else unsubscribers.push(jobsOff);

      const autoOff = await onWatchtowerEvent<AutoState>("auto", (auto) =>
        queryClient.setQueryData(["auto"], auto),
      );
      if (disposed) autoOff();
      else unsubscribers.push(autoOff);

      const modelOff = await onWatchtowerEvent<ModelStatus>("model", (model) => {
        queryClient.setQueryData(["model"], model);
        queryClient.setQueryData(["setup"], (old: typeof setup.data | undefined) =>
          old ? { ...old, model } : old,
        );
      });
      if (disposed) modelOff();
      else unsubscribers.push(modelOff);

      const statsOff = await onWatchtowerEvent<Stats>("stats", (live) =>
        queryClient.setQueryData(["stats"], live),
      );
      if (disposed) statsOff();
      else unsubscribers.push(statsOff);
    };
    void subscribe();
    return () => {
      disposed = true;
      for (const off of unsubscribers) off();
    };
  }, [queryClient]);

  const stats = useQuery({
    queryKey: ["stats"],
    queryFn: fetchStats,
    refetchInterval: 5_000,
  });

  const jobs = useQuery({
    queryKey: ["jobs"],
    queryFn: fetchJobs,
    // Faster while a job is running so the elapsed counter actually moves.
    refetchInterval: (query) => (query.state.data?.busy ? 1_000 : 4_000),
  });

  const video = useQuery({
    queryKey: ["video", query.v],
    queryFn: () => fetchVideo(query.v),
    enabled: query.v.length > 0,
  });

  const search = useQuery({
    queryKey: ["search", query],
    queryFn: () =>
      searchVideos({
        q: query.q,
        limit: 30,
        lang: query.lang || undefined,
        min_duration: query.minDuration || undefined,
        hide_shorts: query.hideShorts || undefined,
        after: isoDaysAgo(query.days),
        debug: true,
      }),
    enabled: query.q.length > 0,
    placeholderData: keepPreviousData,
  });

  if (setup.isLoading) {
    return (
      <div className="flex min-h-screen items-center justify-center">
        <p className="font-mono text-xs text-neutral-600">opening watchtower…</p>
      </div>
    );
  }

  if (setup.data && (!setup.data.setup_complete || !setup.data.model.ready)) {
    return <SetupScreen />;
  }

  return (
    <div className="min-h-screen">
      <div className="mx-auto flex max-w-[1400px] flex-col gap-6 px-4 py-6 lg:flex-row lg:px-8">
        <aside className="w-full shrink-0 space-y-3 lg:sticky lg:top-6 lg:h-fit lg:w-[310px]">
          <div className="flex items-baseline gap-2 px-1">
            <h1 className="text-lg font-semibold tracking-tight text-neutral-100">
              Watchtower
            </h1>
            <span className="font-mono text-[10px] text-neutral-600">
              sqlite · int8
            </span>
          </div>

          <AutoCrawlPanel />
          <StatsGrid stats={stats.data} loading={stats.isFetching} />
          <SeedForm />
          <JobsPanel jobs={jobs.data} />

          <p className="px-1 text-[10px] leading-relaxed text-neutral-600">
            Single user, one machine, CPU only. Scraping YouTube breaks its terms
            of service — keep the request rate low and the data local.
          </p>
        </aside>

        <main className="min-w-0 flex-1">
          <div className="mb-3 flex items-center gap-1 rounded-lg border border-white/10 bg-ink-900/60 p-0.5 w-fit">
            <button
              type="button"
              aria-pressed={query.view === "search"}
              onClick={() => setQuery({ ...query, view: "search" })}
              className={`flex items-center gap-1.5 rounded-md px-3 py-1.5 text-[11px] font-medium transition ${
                query.view === "search"
                  ? "bg-white/10 text-neutral-100"
                  : "text-neutral-500 hover:text-neutral-300"
              }`}
            >
              <Search className="size-3.5" />
              Search
            </button>
            <button
              type="button"
              aria-pressed={query.view === "graph"}
              onClick={() => setQuery({ ...query, view: "graph" })}
              className={`flex items-center gap-1.5 rounded-md px-3 py-1.5 text-[11px] font-medium transition ${
                query.view === "graph"
                  ? "bg-white/10 text-neutral-100"
                  : "text-neutral-500 hover:text-neutral-300"
              }`}
            >
              <Network className="size-3.5" />
              Graph
            </button>
          </div>

          {query.view === "graph" ? (
            <GraphView
              onOpenVideo={(videoId) => setQuery({ ...query, v: videoId })}
            />
          ) : (
            <>
              <div className="space-y-3">
                <SearchBar
                  initial={query.q}
                  busy={search.isFetching}
                  onSubmit={(q) => setQuery({ ...query, q })}
                />
                <FilterBar value={query} onChange={setQuery} />
              </div>

              {search.isError && (
                <div className="mt-4 rounded-lg border border-red-500/20 bg-red-500/5 px-4 py-3 text-xs text-red-300">
                  {search.error instanceof Error ? search.error.message : "search failed"}
                </div>
              )}

              {query.q ? (
                <ResultList
                  hits={search.data?.results ?? []}
                  debug={search.data?.debug}
                  query={query.q}
                  onSelect={(hit) => setQuery({ ...query, v: hit.video_id })}
                />
              ) : (
                <EmptyState />
              )}
            </>
          )}
        </main>
      </div>

      {query.v && (
        <VideoDetailModal
          videoId={query.v}
          hit={search.data?.results.find((hit) => hit.video_id === query.v)}
          detail={video.data}
          loading={video.isFetching}
          error={video.error}
          onClose={() => setQuery({ ...query, v: "" })}
        />
      )}
    </div>
  );
}
