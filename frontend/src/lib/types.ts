export type SearchHit = {
  video_id: string;
  url: string;
  title: string;
  channel_id: string | null;
  channel_title: string | null;
  published_at: string | null;
  duration_s: number | null;
  lang: string | null;
  is_short: boolean;
  score: number;
  dense_score: number;
  trigram_score: number;
  rerank_score: number | null;
  graph_score: number;
};

export type SearchDebug = {
  dense: number;
  trigram: number;
  fused: number;
  reranked: number;
  timings_ms: Record<string, number>;
};

export type SearchResponse = {
  query: string;
  count: number;
  results: SearchHit[];
  debug?: SearchDebug;
};

export type Stats = {
  videos: {
    total: number;
    expanded: number;
    indexed_only: number;
    unindexed: number;
    channels: number;
    embed_queue: number;
  };
  edges: number;
  frontier: {
    by_status: Record<string, number>;
    pending: number;
    top_priority: number;
  };
  index: {
    ok: boolean;
    engine?: string;
    vectors?: number;
    dim?: number;
    ram_mb?: number;
    error?: string;
  };
  seeds: Seed[];
};

export type Seed = {
  id: string;
  kind: "channel" | "video";
  value: string;
  status: string;
  created_at: string;
  has_centroid: boolean;
  pending: number;
  done: number;
  rejected: number;
  channel_only?: boolean;
};

export type CrawlProgress = {
  pages: number;
  target_pages: number | null;
  indefinite: boolean;
  admitted: number;
  rejected: number;
  errors: number;
  frontier_pending: number;
  elapsed_s: number;
  pages_per_minute: number;
  eta_s: number | null;
  eta_basis: "target" | "frontier" | null;
};

export type JobState = {
  busy: boolean;
  active: JobInfo[];
  current: JobInfo | null;
  last: JobInfo | null;
  jobs?: Record<string, { running: JobInfo | null; last: JobInfo | null }>;
};

export type JobInfo = {
  name: string;
  status: "running" | "done" | "error" | "cancelled";
  params: Record<string, unknown>;
  progress: Partial<CrawlProgress>;
  result: Record<string, unknown> | null;
  error: string | null;
  started_at: string;
  finished_at: string | null;
  elapsed_s: number;
};

export type VideoDetail = {
  video_id: string;
  url: string;
  title: string;
  description: string | null;
  hashtags: string[];
  chapter_titles: string[];
  indexed_text: string | null;
  channel_id: string | null;
  channel_title: string | null;
  published_at: string | null;
  published_approx: boolean;
  duration_s: number | null;
  lang: string | null;
  category: string | null;
  default_lang: string | null;
  view_count: number | null;
  is_short: boolean;
  indexed_at: string | null;
  expanded_at: string | null;
  first_seen_at: string | null;
  extracted_by: string | null;
  embed_model: string | null;
  embed_ver: number | null;
  embed_text_hash: string | null;
};

export type SearchRequest = {
  q: string;
  limit?: number;
  lang?: string;
  min_duration?: number;
  hide_shorts?: boolean;
  after?: string;
  debug?: boolean;
};

export type GraphState = "expanded" | "queued" | "rejected" | "untracked";

export type GraphSeed = {
  id: string;
  kind: "channel" | "video";
  value: string;
  label: string;
  status: string;
  channel_only: boolean;
  roots: string[];
};

export type GraphNode = {
  id: string;
  title: string;
  channel_key: string;
  channel_id: string | null;
  channel_title: string;
  published_at: string | null;
  duration_s: number | null;
  lang: string | null;
  is_short: boolean;
  seed_id: string | null;
  state: GraphState;
  depth: number | null;
  reach_seed_ids: string[];
};

export type GraphEdge = {
  from: string;
  to: string;
  source: string;
  weight: number;
};

export type GraphSeedLink = {
  a: string;
  b: string;
  shared: number;
};

export type GraphData = {
  stats: {
    videos: number;
    edges: number;
    channels: number;
    seeds: number;
  };
  seeds: GraphSeed[];
  nodes: GraphNode[];
  edges: GraphEdge[];
  seed_links: GraphSeedLink[];
};

export type AutoState = {
  status: "idle" | "running" | "pausing" | "paused" | "error";
  desired_state: "running" | "paused";
  setup_complete: boolean;
  run_id?: number;
  pages_crawled: number;
  videos_indexed: number;
  admitted?: number;
  rejected?: number;
  errors?: number;
  frontier_pending: number;
  frontier_leased: number;
  embed_queue: number;
  embeddings_completed: number;
  pages_per_minute: number;
  elapsed_s: number;
  session_elapsed_s: number;
  eta_s: number | null;
  eta_basis?: "target" | "frontier" | null;
  started_at?: string | null;
  last_error: string | null;
  pending_seeds: string[];
  embed_high_water?: number;
  indefinite?: boolean;
  target_pages?: number | null;
  progress?: Partial<CrawlProgress>;
};

export type ModelStatus = {
  state: "missing" | "downloading" | "verifying" | "ready" | "error" | "offline";
  ready: boolean;
  root: string;
  downloaded_bytes: number;
  total_bytes: number;
  percent: number;
  speed_bps: number;
  eta_s: number | null;
  current_file: string | null;
  error: string | null;
  verified_at: number | null;
};

export type SetupState = {
  setup_complete: boolean;
  desired_state: "running" | "paused";
  model: ModelStatus;
  auto: AutoState | null;
};
