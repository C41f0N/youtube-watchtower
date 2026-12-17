import { useState } from "react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Plus, Sprout } from "lucide-react";
import { createSeed } from "../lib/api";

const inputClass =
  "w-full rounded-lg border border-white/10 bg-ink-950 px-2.5 py-1.5 font-mono text-xs " +
  "text-neutral-200 placeholder:text-neutral-600 focus:border-accent/40 focus:outline-none";

export default function SeedForm() {
  const [kind, setKind] = useState<"channel" | "video">("channel");
  const [value, setValue] = useState("");
  const [limit, setLimit] = useState(50);
  const [channelOnly, setChannelOnly] = useState(false);
  const queryClient = useQueryClient();

  const seed = useMutation({
    mutationFn: () =>
      createSeed(
        kind,
        value.trim(),
        kind === "channel" ? limit : undefined,
        kind === "channel" && channelOnly,
      ),
    onSuccess: () => {
      setValue("");
      queryClient.invalidateQueries({ queryKey: ["stats"] });
      queryClient.invalidateQueries({ queryKey: ["jobs"] });
      queryClient.invalidateQueries({ queryKey: ["auto"] });
      queryClient.invalidateQueries({ queryKey: ["seeds"] });
    },
  });

  return (
    <section className="panel p-3">
      <h2 className="mb-2 flex items-center gap-1.5 text-xs font-semibold tracking-wide
                     text-neutral-300 uppercase">
        <Sprout className="size-3.5 text-accent" /> Seed a crawl
      </h2>

      <form
        className="space-y-2"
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
          placeholder={kind === "channel" ? "@handle or UC…" : "video id"}
          spellCheck={false}
        />

        {kind === "channel" && (
          <>
            <div className="flex items-center gap-2">
              <label className="text-[11px] shrink-0 text-neutral-500">backfill</label>
              <input
                className={inputClass}
                type="number"
                min={1}
                max={5000}
                value={limit}
                onChange={(event) => setLimit(Number(event.target.value) || 1)}
              />
              <span className="text-[10px] shrink-0 text-neutral-600">clips</span>
            </div>

            <label
              className="flex cursor-pointer items-start gap-2 rounded-lg border border-white/8
                         bg-ink-950/50 px-2 py-1.5 select-none"
            >
              <input
                type="checkbox"
                checked={channelOnly}
                onChange={(event) => setChannelOnly(event.target.checked)}
                className="mt-0.5 size-3 shrink-0 accent-accent"
              />
              <span className="min-w-0">
                <span className="block text-[11px] text-neutral-300">
                  Only this channel
                </span>
                <span className="mt-0.5 block text-[10px] leading-relaxed text-neutral-600">
                  {channelOnly
                    ? "Crawl stays inside this channel: other channels' recommendations are dropped, not indexed or admitted."
                    : "Off: the crawl also follows recommendations into other channels."}
                </span>
              </span>
            </label>
          </>
        )}

        <button
          type="submit"
          disabled={!value.trim() || seed.isPending}
          className="flex w-full items-center justify-center gap-1.5 rounded-lg bg-accent/15
                     py-1.5 text-[11px] font-medium text-accent ring-1 ring-accent/30
                     transition hover:bg-accent/25 disabled:opacity-40"
        >
          <Plus className="size-3" />
          {seed.isPending ? "seeding…" : "seed"}
        </button>
      </form>

      {seed.isSuccess && (
        <p className="mt-2 text-[11px] text-emerald-300">
          {seed.data.reused ? "seed reused" : "seed created"} ·{" "}
          {seed.data.pending_bootstrap
            ? "bootstrap queued until Auto Crawl runs"
            : `${seed.data.admitted} queued · ${seed.data.indexed} indexed`}
          {seed.data.channel_only ? " · channel only" : ""}
          {seed.data.bootstrap_error ? ` · ${seed.data.bootstrap_error}` : ""}
        </p>
      )}
      {seed.isError && (
        <p className="mt-2 text-[11px] text-red-300">
          {seed.error instanceof Error ? seed.error.message : "seed failed"}
        </p>
      )}

      <p className="mt-2 text-[10px] leading-relaxed text-neutral-600">
        Channel seeds pull the back-catalogue with yt-dlp. By default the crawl
        then expands along recommendations; tick “only this channel” to keep the
        output to that one channel.
      </p>
    </section>
  );
}
