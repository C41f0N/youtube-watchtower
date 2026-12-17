import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type {
  AutoState,
  GraphData,
  JobState,
  ModelStatus,
  SearchRequest,
  SearchResponse,
  Seed,
  SetupState,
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

export const isTauri =
  typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

async function call<T>(command: string, args: Record<string, unknown> = {}): Promise<T> {
  try {
    return await invoke<T>(command, args);
  } catch (error) {
    throw new ApiError(
      typeof error === "string" ? error : error instanceof Error ? error.message : "request failed",
      0,
    );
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
  if (isTauri) return call<SearchResponse>("search", { request: body });
  return request<SearchResponse>("/search", {
    method: "POST",
    body: JSON.stringify(body),
  });
}

export function fetchStats(): Promise<Stats> {
  if (isTauri) return call<Stats>("stats");
  return request<Stats>("/stats");
}

export function fetchVideo(videoId: string): Promise<VideoDetail> {
  if (isTauri) return call<VideoDetail>("get_video", { videoId });
  return request<VideoDetail>(`/videos/${encodeURIComponent(videoId)}`);
}

export function fetchGraph(): Promise<GraphData> {
  if (isTauri) return call<GraphData>("graph");
  return request<GraphData>("/graph");
}

export function fetchJobs(): Promise<JobState> {
  if (isTauri) return call<JobState>("jobs_status");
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
  pending_bootstrap?: boolean;
  bootstrap_error?: string;
}> {
  if (isTauri) {
    return call("create_seed", {
      request: {
        kind,
        value,
        backfill_limit: backfillLimit ?? null,
        channel_only: kind === "channel" ? channelOnly : false,
      },
    });
  }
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
  if (isTauri) return call<{ seeds: Seed[] }>("seed_list");
  return request<{ seeds: Seed[] }>("/seeds");
}

type JobName = "crawl" | "embed" | "refresh";

export function cancelJob(
  name?: string,
): Promise<JobState & { cancelled: boolean }> {
  if (isTauri) return call<JobState & { cancelled: boolean }>("cancel_job", { name: name ?? null });
  const suffix = name ? `?name=${encodeURIComponent(name)}` : "";
  return request<JobState & { cancelled: boolean }>(`/jobs/cancel${suffix}`, {
    method: "POST",
  });
}

export function startJob(
  name: JobName,
  params: { pages?: number; batches?: number; all?: boolean } = {},
): Promise<unknown> {
  if (isTauri) {
    return call("start_job", {
      request: {
        name,
        pages: params.pages,
        batches: params.batches,
        all: params.all ?? false,
      },
    });
  }
  const query = new URLSearchParams();
  if (name === "crawl") query.set("pages", String(params.pages ?? 20));
  if (name === "embed") query.set("batches", String(params.batches ?? 20));
  if (name === "refresh" && params.all) query.set("all", "true");
  const suffix = query.toString() ? `?${query}` : "";
  return request(`/jobs/${name}${suffix}`, { method: "POST" });
}

// --- desktop-only: Auto Crawl and model setup ------------------------------

const OFFLINE_SETUP: SetupState = {
  setup_complete: true,
  desired_state: "paused",
  model: {
    state: "ready",
    ready: true,
    root: "",
    downloaded_bytes: 0,
    total_bytes: 0,
    percent: 100,
    speed_bps: 0,
    eta_s: 0,
    current_file: null,
    error: null,
    verified_at: null,
  },
  auto: null,
};

export function fetchSetupState(): Promise<SetupState> {
  if (isTauri) return call<SetupState>("setup_state");
  return Promise.resolve(OFFLINE_SETUP);
}

export function finishSetup(start: boolean): Promise<{ setup_complete: boolean; auto: AutoState }> {
  if (isTauri) return call("finish_setup", { request: { start } });
  return Promise.resolve({
    setup_complete: true,
    auto: {
      status: "paused",
      desired_state: "paused",
      setup_complete: true,
      pages_crawled: 0,
      videos_indexed: 0,
      frontier_pending: 0,
      frontier_leased: 0,
      embed_queue: 0,
      embeddings_completed: 0,
      pages_per_minute: 0,
      elapsed_s: 0,
      session_elapsed_s: 0,
      eta_s: null,
      last_error: null,
      pending_seeds: [],
    } as AutoState,
  });
}

export function fetchAutoStatus(): Promise<AutoState> {
  if (isTauri) return call<AutoState>("auto_status");
  return Promise.resolve(OFFLINE_SETUP.auto as unknown as AutoState);
}

export function startAutoCrawl(): Promise<AutoState> {
  if (isTauri) return call<AutoState>("auto_start");
  return Promise.reject(new ApiError("Auto Crawl is only available in the desktop app", 0));
}

export function pauseAutoCrawl(): Promise<AutoState> {
  if (isTauri) return call<AutoState>("auto_pause");
  return Promise.reject(new ApiError("Auto Crawl is only available in the desktop app", 0));
}

export function fetchModelStatus(): Promise<ModelStatus> {
  if (isTauri) return call<ModelStatus>("model_status");
  return Promise.resolve(OFFLINE_SETUP.model);
}

export function refreshModelStatus(): Promise<ModelStatus> {
  if (isTauri) return call<ModelStatus>("model_refresh");
  return Promise.resolve(OFFLINE_SETUP.model);
}

export function downloadModel(): Promise<ModelStatus> {
  if (isTauri) return call<ModelStatus>("model_download");
  return Promise.reject(new ApiError("Model download is only available in the desktop app", 0));
}

export function cancelModelDownload(): Promise<ModelStatus> {
  if (isTauri) return call<ModelStatus>("model_cancel");
  return Promise.reject(new ApiError("Model download is only available in the desktop app", 0));
}

export function importModel(path: string): Promise<ModelStatus> {
  if (isTauri) return call<ModelStatus>("model_import", { path });
  return Promise.reject(new ApiError("Model import is only available in the desktop app", 0));
}

export async function onWatchtowerEvent<T>(
  event: "jobs" | "auto" | "model" | "stats",
  handler: (payload: T) => void,
): Promise<() => void> {
  if (!isTauri) return () => {};
  return listen<T>(`watchtower:${event}`, (message) => handler(message.payload));
}
