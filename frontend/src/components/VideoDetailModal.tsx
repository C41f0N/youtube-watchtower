import { useEffect, type ReactNode } from "react";
import { ExternalLink, Loader2, X } from "lucide-react";
import type { SearchHit, VideoDetail } from "../lib/types";
import {
  formatCount,
  formatDate,
  formatDuration,
  formatRelative,
} from "../lib/format";
import Thumbnail from "./Thumbnail";

type Props = {
  videoId: string;
  hit?: SearchHit;
  detail?: VideoDetail;
  loading: boolean;
  error: unknown;
  onClose: () => void;
};

function Field({ label, value }: { label: string; value: ReactNode }) {
  return (
    <div className="min-w-0">
      <dt className="text-[10px] tracking-wide text-neutral-600 uppercase">{label}</dt>
      <dd className="mt-0.5 text-xs text-neutral-300">{value}</dd>
    </div>
  );
}

export default function VideoDetailModal({
  videoId,
  hit,
  detail,
  loading,
  error,
  onClose,
}: Props) {
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    const previous = document.body.style.overflow;
    document.body.style.overflow = "hidden";
    return () => {
      window.removeEventListener("keydown", onKey);
      document.body.style.overflow = previous;
    };
  }, [onClose]);

  const title = detail?.title ?? hit?.title ?? videoId;
  const url =
    detail?.url ?? hit?.url ?? `https://www.youtube.com/watch?v=${videoId}`;
  const channel = detail?.channel_title ?? hit?.channel_title ?? null;
  const publishedAt = detail?.published_at ?? hit?.published_at ?? null;
  const publishedApprox = detail?.published_approx ?? false;
  const duration = detail?.duration_s ?? hit?.duration_s ?? null;
  const lang = detail?.lang ?? hit?.lang ?? null;
  const isShort = detail?.is_short ?? hit?.is_short ?? false;
  const hashtags = detail?.hashtags ?? [];
  const chapters = detail?.chapter_titles ?? [];
  const description = detail?.description ?? null;

  return (
    <div
      className="fixed inset-0 z-50 flex items-start justify-center overflow-y-auto bg-black/70 p-4 backdrop-blur-sm sm:items-center sm:p-6"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) onClose();
      }}
    >
      <div
        role="dialog"
        aria-modal="true"
        aria-label={title}
        className="panel relative my-auto flex max-h-[90vh] w-full max-w-2xl flex-col overflow-hidden
                   border-white/10 bg-ink-900 shadow-2xl"
      >
        <button
          type="button"
          onClick={onClose}
          aria-label="Close"
          className="absolute top-3 right-3 z-10 rounded-lg border border-white/10
                     bg-black/50 p-1.5 text-neutral-300 backdrop-blur transition
                     hover:bg-black/70 hover:text-white"
        >
          <X className="size-4" />
        </button>

        <div className="relative aspect-video w-full shrink-0 overflow-hidden bg-ink-950">
          <Thumbnail
            videoId={videoId}
            alt={title}
            quality="max"
            priority
            className="h-full w-full object-cover"
          />
        </div>

        <div className="min-h-0 flex-1 overflow-y-auto p-5">
          <h2 className="pr-8 text-base leading-snug font-semibold text-neutral-100">
            {title}
          </h2>

          <div className="mt-2 flex flex-wrap items-center gap-x-2 gap-y-1 text-xs text-neutral-500">
            <span className="text-neutral-300">{channel ?? "unknown channel"}</span>
            <span aria-hidden>·</span>
            <span>
              uploaded{" "}
              <span className="text-neutral-300">{formatDate(publishedAt)}</span>
              {publishedAt && !publishedApprox && (
                <span className="text-neutral-600">
                  {" "}
                  ({formatRelative(publishedAt)})
                </span>
              )}
            </span>
            {publishedApprox && <span className="chip">approx. date</span>}
          </div>

          <dl className="mt-4 grid grid-cols-2 gap-x-4 gap-y-3 rounded-lg border border-white/8 bg-ink-950/50 px-3 py-2.5 sm:grid-cols-4">
            <Field
              label="uploaded"
              value={
                publishedAt ? (
                  <>
                    {formatDate(publishedAt)}
                    {publishedApprox && (
                      <span className="ml-1 text-[10px] text-neutral-600">approx.</span>
                    )}
                  </>
                ) : (
                  "unknown"
                )
              }
            />
            <Field label="length" value={formatDuration(duration)} />
            <Field
              label="views"
              value={
                detail?.view_count != null
                  ? formatCount(detail.view_count)
                  : "—"
              }
            />
            <Field label="language" value={lang ?? "—"} />
          </dl>

          {(hashtags.length > 0 || isShort || detail?.category) && (
            <div className="mt-3 flex flex-wrap items-center gap-1.5">
              {isShort && <span className="chip">short</span>}
              {detail?.category && <span className="chip">{detail.category}</span>}
              {hashtags.map((tag) => (
                <span key={tag} className="chip">
                  {tag.startsWith("#") ? tag : `#${tag}`}
                </span>
              ))}
            </div>
          )}

          <section className="mt-5 border-t border-white/8 pt-4">
            <h3 className="text-[11px] font-semibold tracking-wide text-neutral-400 uppercase">
              Description
            </h3>
            {loading && !detail ? (
              <p className="mt-2 flex items-center gap-2 text-xs text-neutral-500">
                <Loader2 className="size-3 animate-spin" /> loading description…
              </p>
            ) : error && !detail ? (
              <p className="mt-2 text-xs text-red-300">
                {error instanceof Error ? error.message : "failed to load video"}
              </p>
            ) : description ? (
              <p className="mt-2 text-[13px] leading-relaxed break-words whitespace-pre-wrap text-neutral-300">
                {description}
              </p>
            ) : (
              <p className="mt-2 text-xs text-neutral-600">
                No description stored for this video.
              </p>
            )}
          </section>

          {chapters.length > 0 && (
            <section className="mt-5 border-t border-white/8 pt-4">
              <h3 className="text-[11px] font-semibold tracking-wide text-neutral-400 uppercase">
                Chapters
              </h3>
              <ol className="mt-2 space-y-1 text-xs text-neutral-400">
                {chapters.map((chapter, index) => (
                  <li key={`${index}-${chapter}`} className="flex gap-2">
                    <span className="w-5 shrink-0 text-right font-mono text-neutral-600">
                      {index + 1}
                    </span>
                    <span>{chapter}</span>
                  </li>
                ))}
              </ol>
            </section>
          )}
        </div>

        <div className="flex shrink-0 items-center justify-between gap-3 border-t border-white/8 bg-ink-950/40 px-5 py-3">
          <p className="min-w-0 truncate font-mono text-[10px] text-neutral-600">
            {videoId}
            {detail?.extracted_by ? ` · ${detail.extracted_by}` : ""}
            {detail?.expanded_at ? " · expanded" : " · indexed only"}
          </p>
          <a
            href={url}
            target="_blank"
            rel="noreferrer noopener"
            className="flex shrink-0 items-center gap-1.5 rounded-lg border border-accent/30
                       bg-accent/10 px-2.5 py-1.5 text-[11px] font-medium text-accent
                       transition hover:bg-accent/20"
          >
            Watch on YouTube <ExternalLink className="size-3" />
          </a>
        </div>
      </div>
    </div>
  );
}
