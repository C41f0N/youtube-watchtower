import type {
  GraphData,
  JobState,
  SearchRequest,
  SearchResponse,
  Seed,
  Stats,
  VideoDetail,
} from "./types";

export class ApiError extends Error {
  status: number;

  constructor(message: string, status: number) {
    super(message);
    this.status = status;
    this.name = "ApiError";
  }
}

async function request<T>(path: string, init?: RequestInit): Promise<T> {
  const response = await fetch(`/api${path}`, {
    headers: { "Content-Type": "application/json" },
    ...init,
  });

  if (!response.ok) {
    let detail = response.statusText;
    try {
      const body = (await response.json()) as { detail?: unknown };
      if (typeof body.detail === "string") detail = body.detail;
    } catch {
      // A non-JSON error body is fine; keep the status text.
    }
    throw new ApiError(detail || `HTTP ${response.status}`, response.status);
  }

  return (await response.json()) as T;
}

export function searchVideos(body: SearchRequest): Promise<SearchResponse> {
  return request<SearchResponse>("/search", {
    method: "POST",
    body: JSON.stringify(body),
  });
}

export function fetchStats(): Promise<Stats> {
  return request<Stats>("/stats");
}

export function fetchVideo(videoId: string): Promise<VideoDetail> {
  return request<VideoDetail>(`/videos/${encodeURIComponent(videoId)}`);
}

export function fetchGraph(): Promise<GraphData> {
  return request<GraphData>("/graph");
}

export function fetchJobs(): Promise<JobState> {
  return request<JobState>("/jobs");
}

export function createSeed(
  kind: "channel" | "video",
  value: string,
  backfillLimit?: number,
  channelOnly = false,
): Promise<{
  seed_id: string;
  reused: boolean;
  admitted: number;
  indexed: number;
  channel_only: boolean;
}> {
  return request("/seeds", {
    method: "POST",
    body: JSON.stringify({
      kind,
      value,
      backfill_limit: backfillLimit ?? null,
      channel_only: kind === "channel" ? channelOnly : false,
    }),
  });
}

export function seedList(): Promise<{ seeds: Seed[] }> {
  return request<{ seeds: Seed[] }>("/seeds");
}

type JobName = "crawl" | "embed" | "refresh";

export function cancelJob(
  name?: string,
): Promise<JobState & { cancelled: boolean }> {
  const suffix = name ? `?name=${encodeURIComponent(name)}` : "";
  return request<JobState & { cancelled: boolean }>(`/jobs/cancel${suffix}`, {
    method: "POST",
  });
}

export function startJob(
  name: JobName,
  params: { pages?: number; batches?: number; all?: boolean } = {},
): Promise<unknown> {
  const query = new URLSearchParams();
  if (name === "crawl") query.set("pages", String(params.pages ?? 20));
  if (name === "embed") query.set("batches", String(params.batches ?? 20));
  if (name === "refresh" && params.all) query.set("all", "true");
  const suffix = query.toString() ? `?${query}` : "";
  return request(`/jobs/${name}${suffix}`, { method: "POST" });
}
