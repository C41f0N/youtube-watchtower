import { useEffect, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Check,
  DownloadCloud,
  FolderInput,
  Loader2,
  Radar,
  RefreshCw,
  Rocket,
  Sprout,
  X,
} from "lucide-react";
import {
  cancelModelDownload,
  createSeed,
  downloadModel,
  fetchSetupState,
  finishSetup,
  importModel,
  onWatchtowerEvent,
  refreshModelStatus,
  seedList,
} from "../lib/api";
import { formatCount, formatEta } from "../lib/format";
import type { ModelStatus } from "../lib/types";

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 MB";
  const mb = bytes / 1024 / 1024;
  return mb >= 1024 ? `${(mb / 1024).toFixed(2)} GB` : `${mb.toFixed(1)} MB`;
}

const inputClass =
  "w-full rounded-lg border border-white/10 bg-ink-950 px-2.5 py-1.5 font-mono text-xs " +
  "text-neutral-200 placeholder:text-neutral-600 focus:border-accent/40 focus:outline-none";

function StepNumber({ n, done }: { n: number; done: boolean }) {
  return (
    <span
      className={`flex size-6 shrink-0 items-center justify-center rounded-full font-mono text-[11px] ring-1 ${
        done
          ? "bg-emerald-400/15 text-emerald-300 ring-emerald-400/30"
          : "bg-white/5 text-neutral-400 ring-white/10"
      }`}
    >
      {done ? <Check className="size-3.5" /> : n}
    </span>
  );
}

function ModelStep({
  model,
  onChanged,
}: {
  model: ModelStatus;
  onChanged: () => void;
}) {
  const [folder, setFolder] = useState("");
  const download = useMutation({
    mutationFn: downloadModel,
    onSuccess: onChanged,
  });
  const cancel = useMutation({
    mutationFn: cancelModelDownload,
    onSuccess: onChanged,
  });
  const recheck = useMutation({
    mutationFn: refreshModelStatus,
    onSuccess: onChanged,
  });
  const importFolder = useMutation({
    mutationFn: () => importModel(folder.trim()),
    onSuccess: onChanged,
  });
  const busy = model.state === "downloading" || model.state === "verifying";
  const error = download.error ?? cancel.error ?? recheck.error ?? importFolder.error;

  return (
    <section className="rounded-xl border border-white/8 bg-ink-900/50 p-4">
      <div className="flex items-start gap-3">
        <StepNumber n={1} done={model.ready} />
        <div className="min-w-0 flex-1">
          <h2 className="text-sm font-semibold text-neutral-100">
            Download the embedding model
          </h2>
          <p className="mt-1 text-[11px] leading-relaxed text-neutral-500">
            ~357 MB, downloaded once and verified against pinned SHA-256 hashes.
            It lives in your app-data folder and is never bundled into the app.
          </p>

          <div className="mt-3 rounded-lg border border-white/8 bg-ink-950/60 p-3">
            <div className="flex items-center justify-between gap-2">
              <span className="font-mono text-[11px] text-neutral-300">
                {model.state === "ready"
                  ? "verified"
                  : model.state === "downloading"
                    ? "downloading"
                    : model.state === "verifying"
                      ? "verifying"
                      : model.state}
              </span>
              <span className="font-mono text-[10px] text-neutral-600">
                {formatBytes(model.downloaded_bytes)} / {formatBytes(model.total_bytes)}
              </span>
            </div>
            <div className="mt-2 h-1.5 overflow-hidden rounded-full bg-white/8">
              <div
                className="h-full rounded-full bg-accent/70 transition-[width] duration-300"
                style={{ width: `${Math.max(0, Math.min(100, model.percent))}%` }}
              />
            </div>
            <div className="mt-1.5 flex items-center justify-between gap-2 font-mono text-[10px] text-neutral-600">
              <span>
                {model.speed_bps > 1
                  ? `${formatBytes(model.speed_bps)}/s`
                  : busy
                    ? "starting…"
                    : "—"}
              </span>
              <span>{model.eta_s != null ? `ETA ${formatEta(model.eta_s)}` : ""}</span>
            </div>
            {model.current_file && (
              <p className="mt-1 truncate font-mono text-[10px] text-neutral-600">
                {model.current_file}
              </p>
            )}
            <p className="mt-1 truncate font-mono text-[9px] text-neutral-700">
              {model.root}
            </p>
          </div>

          <div className="mt-3 flex flex-wrap gap-1.5">
            {model.ready ? (
              <span className="flex items-center gap-1.5 rounded-lg bg-emerald-400/10 px-2.5 py-1.5 text-[11px] text-emerald-300 ring-1 ring-emerald-400/25">
                <Check className="size-3" /> model ready
              </span>
            ) : busy ? (
              <button
                type="button"
                onClick={() => cancel.mutate()}
                disabled={cancel.isPending}
                className="flex items-center gap-1.5 rounded-lg border border-red-400/30 bg-red-500/10 px-2.5 py-1.5 text-[11px] text-red-300 transition hover:bg-red-500/20 disabled:opacity-40"
              >
                <X className="size-3" /> cancel download
              </button>
            ) : (
              <>
                <button
                  type="button"
                  onClick={() => download.mutate()}
                  disabled={download.isPending}
                  className="flex items-center gap-1.5 rounded-lg bg-accent/15 px-2.5 py-1.5 text-[11px] font-medium text-accent ring-1 ring-accent/30 transition hover:bg-accent/25 disabled:opacity-40"
                >
                  {download.isPending ? (
                    <Loader2 className="size-3 animate-spin" />
                  ) : (
                    <DownloadCloud className="size-3" />
                  )}
                  download
                </button>
                <button
                  type="button"
                  onClick={() => recheck.mutate()}
                  disabled={recheck.isPending}
                  className="flex items-center gap-1.5 rounded-lg border border-white/10 bg-white/5 px-2.5 py-1.5 text-[11px] text-neutral-300 transition hover:bg-white/10 disabled:opacity-40"
                >
                  <RefreshCw className="size-3" /> re-check
                </button>
              </>
            )}
          </div>

          {!model.ready && !busy && (
            <details className="mt-3">
              <summary className="cursor-pointer text-[11px] text-neutral-500 select-none">
                Offline install from a local model folder
              </summary>
              <div className="mt-2 flex gap-1.5">
                <input
                  className={inputClass}
                  value={folder}
                  onChange={(event) => setFolder(event.target.value)}
                  placeholder="/path/to/gte-multilingual-base"
                  spellCheck={false}
                />
                <button
                  type="button"
                  disabled={!folder.trim() || importFolder.isPending}
                  onClick={() => importFolder.mutate()}
                  className="flex shrink-0 items-center gap-1 rounded-lg border border-white/10 bg-white/5 px-2 text-[11px] text-neutral-300 transition hover:bg-white/10 disabled:opacity-40"
                >
                  <FolderInput className="size-3" /> import
                </button>
              </div>
              <p className="mt-1 text-[10px] text-neutral-600">
                The folder must contain onnx/model_int8.onnx, tokenizer.json and
                the model config files.
              </p>
            </details>
          )}

          {model.error && (
            <p className="mt-2 break-words text-[10px] leading-relaxed text-red-300">
              {model.error}
            </p>
          )}
          {error && (
            <p className="mt-2 break-words text-[10px] leading-relaxed text-red-300">
              {error instanceof Error ? error.message : "model setup failed"}
            </p>
          )}
        </div>
      </div>
    </section>
  );
}

function SeedStep({
  hasExisting,
  onSeeded,
}: {
  hasExisting: boolean;
  onSeeded: () => void;
}) {
  const [kind, setKind] = useState<"channel" | "video">("channel");
  const [value, setValue] = useState("");
  const [limit, setLimit] = useState(50);
  const [channelOnly, setChannelOnly] = useState(false);
  const [done, setDone] = useState(false);

  const seed = useMutation({
    mutationFn: () =>
      createSeed(
        kind,
        value.trim(),
        kind === "channel" ? limit : undefined,
        kind === "channel" && channelOnly,
      ),
    onSuccess: () => {
      setDone(true);
      setValue("");
      onSeeded();
    },
  });

  return (
    <section className="rounded-xl border border-white/8 bg-ink-900/50 p-4">
      <div className="flex items-start gap-3">
        <StepNumber n={2} done={done || hasExisting} />
        <div className="min-w-0 flex-1">
          <h2 className="text-sm font-semibold text-neutral-100">
            Seed the recommendation graph
          </h2>
          <p className="mt-1 text-[11px] leading-relaxed text-neutral-500">
            Start from a channel handle/ID or a single video. The seed is saved
            now; Auto Crawl bootstraps it when you start or resume.
          </p>

          {hasExisting && (
            <p className="mt-2 rounded-lg border border-emerald-400/15 bg-emerald-400/5 px-2.5 py-1.5 text-[10px] text-emerald-300/90">
              This database already has seeds, so this step is optional.
            </p>
          )}

          <form
            className="mt-3 space-y-2"
            onSubmit={(event) => {
              event.preventDefault();
              if (value.trim()) seed.mutate();
            }}
          >
            <div className="flex gap-1 rounded-lg border border-white/10 bg-ink-950 p-0.5">
              {(["channel", "video"] as const).map((option) => (
                <button
                  key={option}
                  type="button"
                  onClick={() => setKind(option)}
                  className={`flex-1 rounded-md px-2 py-1 text-[11px] font-medium transition ${
                    kind === option
                      ? "bg-white/10 text-neutral-100"
                      : "text-neutral-500 hover:text-neutral-300"
                  }`}
                >
                  {option}
                </button>
              ))}
            </div>
            <input
              className={inputClass}
              value={value}
              onChange={(event) => setValue(event.target.value)}
              placeholder={kind === "channel" ? "@handle or UC…" : "video id or URL"}
              spellCheck={false}
            />

            {kind === "channel" && (
              <details className="rounded-lg border border-white/8 bg-ink-950/50 px-2.5 py-2">
                <summary className="cursor-pointer text-[11px] text-neutral-500 select-none">
                  advanced seed options
                </summary>
                <div className="mt-2 space-y-2">
                  <div className="flex items-center gap-2">
                    <label className="shrink-0 text-[11px] text-neutral-500">
                      backfill
                    </label>
                    <input
                      className={inputClass}
                      type="number"
                      min={1}
                      max={5000}
                      value={limit}
                      onChange={(event) => setLimit(Number(event.target.value) || 1)}
                    />
                    <span className="shrink-0 text-[10px] text-neutral-600">clips</span>
                  </div>
                  <label className="flex cursor-pointer items-start gap-2 select-none">
                    <input
                      type="checkbox"
                      checked={channelOnly}
                      onChange={(event) => setChannelOnly(event.target.checked)}
                      className="mt-0.5 size-3 shrink-0 accent-accent"
                    />
                    <span className="text-[10px] leading-relaxed text-neutral-500">
                      Only this channel: drop recommendations into other channels.
                    </span>
                  </label>
                </div>
              </details>
            )}

            <button
              type="submit"
              disabled={!value.trim() || seed.isPending}
              className="flex w-full items-center justify-center gap-1.5 rounded-lg bg-accent/15 py-1.5 text-[11px] font-medium text-accent ring-1 ring-accent/30 transition hover:bg-accent/25 disabled:opacity-40"
            >
              {seed.isPending ? (
                <Loader2 className="size-3 animate-spin" />
              ) : (
                <Sprout className="size-3" />
              )}
              {seed.isPending ? "saving seed…" : "save seed"}
            </button>
          </form>

          {done && (
            <p className="mt-2 flex items-center gap-1.5 text-[11px] text-emerald-300">
              <Check className="size-3" /> seed saved; bootstrap is queued.
            </p>
          )}
          {seed.isError && (
            <p className="mt-2 text-[11px] text-red-300">
              {seed.error instanceof Error ? seed.error.message : "seed failed"}
            </p>
          )}
        </div>
      </div>
    </section>
  );
}

export default function SetupScreen() {
  const queryClient = useQueryClient();
  const [startNow, setStartNow] = useState(true);
  const [seeded, setSeeded] = useState(false);
  const setup = useQuery({
    queryKey: ["setup"],
    queryFn: fetchSetupState,
    refetchInterval: 1_500,
  });
  const seeds = useQuery({ queryKey: ["seeds"], queryFn: seedList });
  const alreadySetup = setup.data?.setup_complete ?? false;
  const finish = useMutation({
    mutationFn: () =>
      finishSetup(alreadySetup ? setup.data?.desired_state === "running" : startNow),
    onSuccess: () => {
      queryClient.invalidateQueries();
    },
  });

  useEffect(() => {
    let dispose: (() => void) | undefined;
    let cancelled = false;
    void onWatchtowerEvent<ModelStatus>("model", (model) => {
      queryClient.setQueryData(["setup"], (old: typeof setup.data) =>
        old ? { ...old, model } : old,
      );
      queryClient.setQueryData(["model"], model);
    }).then((unlisten) => {
      if (cancelled) unlisten();
      else dispose = unlisten;
    });
    return () => {
      cancelled = true;
      dispose?.();
    };
  }, [queryClient]);

  const refresh = () => {
    queryClient.invalidateQueries({ queryKey: ["setup"] });
    queryClient.invalidateQueries({ queryKey: ["seeds"] });
    queryClient.invalidateQueries({ queryKey: ["model"] });
  };

  const model = setup.data?.model;
  const hasExisting = (seeds.data?.seeds.length ?? 0) > 0;
  const canFinish = !!model?.ready && (alreadySetup || seeded || hasExisting);
  const error = setup.error ?? finish.error;

  return (
    <div className="min-h-screen px-4 py-10">
      <div className="mx-auto max-w-2xl">
        <div className="mb-6 flex items-center gap-2.5">
          <Radar className="size-6 text-accent" strokeWidth={1.5} />
          <div>
            <h1 className="text-lg font-semibold tracking-tight text-neutral-100">
              Watchtower setup
            </h1>
            <p className="text-[11px] text-neutral-500">
              One-time model download, then seed the graph. Everything stays local.
            </p>
          </div>
        </div>

        {setup.isLoading ? (
          <div className="panel flex items-center gap-2 px-4 py-8 text-xs text-neutral-400">
            <Loader2 className="size-4 animate-spin text-accent" /> checking setup…
          </div>
        ) : (
          <div className="space-y-3">
            {model && <ModelStep model={model} onChanged={refresh} />}
            {!alreadySetup && (
              <>
            <SeedStep
              hasExisting={hasExisting}
              onSeeded={() => {
                setSeeded(true);
                refresh();
              }}
            />

            <section className="rounded-xl border border-white/8 bg-ink-900/50 p-4">
              <div className="flex items-start gap-3">
                <StepNumber n={3} done={false} />
                <div className="min-w-0 flex-1">
                  <h2 className="text-sm font-semibold text-neutral-100">
                    Start the app
                  </h2>
                  <label className="mt-2 flex cursor-pointer items-start gap-2 select-none">
                    <input
                      type="checkbox"
                      checked={startNow}
                      onChange={(event) => setStartNow(event.target.checked)}
                      className="mt-0.5 size-3 shrink-0 accent-accent"
                    />
                    <span className="text-[11px] leading-relaxed text-neutral-400">
                      Start Auto Crawl immediately after setup. Uncheck to open
                      paused and start later from the main panel.
                    </span>
                  </label>

                  <button
                    type="button"
                    disabled={!canFinish || finish.isPending}
                    onClick={() => finish.mutate()}
                    className="mt-3 flex w-full items-center justify-center gap-1.5 rounded-lg bg-accent/15 py-2 text-[12px] font-medium text-accent ring-1 ring-accent/30 transition hover:bg-accent/25 disabled:cursor-not-allowed disabled:opacity-40"
                  >
                    {finish.isPending ? (
                      <Loader2 className="size-3.5 animate-spin" />
                    ) : (
                      <Rocket className="size-3.5" />
                    )}
                    {finish.isPending ? "starting…" : "enter Watchtower"}
                  </button>
                  {!canFinish && (
                    <p className="mt-2 text-[10px] leading-relaxed text-neutral-600">
                      Verify the model and save at least one seed (or use an
                      existing database) to continue.
                    </p>
                  )}
                </div>
              </div>
            </section>
              </>
            )}
            {alreadySetup && (
              <section className="rounded-xl border border-white/8 bg-ink-900/50 p-4">
                <h2 className="text-sm font-semibold text-neutral-100">
                  Restore the embedding model
                </h2>
                <p className="mt-1 text-[11px] leading-relaxed text-neutral-500">
                  Your existing graph and Auto Crawl state are preserved. Once the
                  model is verified, the app restores the last Auto Crawl state
                  ({setup.data?.desired_state ?? "paused"}).
                </p>
                <button
                  type="button"
                  disabled={!canFinish || finish.isPending}
                  onClick={() => finish.mutate()}
                  className="mt-3 flex w-full items-center justify-center gap-1.5 rounded-lg bg-accent/15 py-2 text-[12px] font-medium text-accent ring-1 ring-accent/30 transition hover:bg-accent/25 disabled:cursor-not-allowed disabled:opacity-40"
                >
                  {finish.isPending ? (
                    <Loader2 className="size-3.5 animate-spin" />
                  ) : (
                    <Rocket className="size-3.5" />
                  )}
                  {finish.isPending ? "restoring…" : "continue to Watchtower"}
                </button>
              </section>
            )}
          </div>
        )}

        {error && (
          <p className="mt-4 rounded-lg border border-red-500/20 bg-red-500/5 px-3 py-2 text-[11px] text-red-300">
            {error instanceof Error ? error.message : "setup failed"}
          </p>
        )}

        <p className="mt-6 text-center text-[10px] leading-relaxed text-neutral-600">
          Scraping YouTube breaks its terms of service. Keep the request rate low
          and the data local. Estimated model download: {formatCount(357)} MB.
        </p>
      </div>
    </div>
  );
}
