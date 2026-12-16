import { useEffect, useState } from "react";
import { ImageOff } from "lucide-react";

type Quality = "mq" | "hq" | "max";

type Props = {
  videoId: string;
  alt: string;
  quality?: Quality;
  priority?: boolean;
  className?: string;
};

// Fetched by the browser straight from YouTube's image CDN. Nothing here —
// or in the backend — downloads, proxies, caches or persists a thumbnail.
const SOURCES: Record<Quality, string[]> = {
  mq: ["mqdefault", "hqdefault", "default"],
  hq: ["hqdefault", "mqdefault", "default"],
  max: ["maxresdefault", "sddefault", "hqdefault", "mqdefault"],
};

type Status = "loading" | "ready" | "failed";

export default function Thumbnail({
  videoId,
  alt,
  quality = "mq",
  priority = false,
  className = "",
}: Props) {
  const names = SOURCES[quality];
  const [index, setIndex] = useState(0);
  const [status, setStatus] = useState<Status>("loading");

  useEffect(() => {
    setIndex(0);
    setStatus("loading");
  }, [videoId, quality]);

  if (status === "failed") {
    return (
      <span
        className={`flex items-center justify-center bg-ink-950 text-neutral-700 ${className}`}
        aria-label="Thumbnail unavailable"
      >
        <ImageOff className="size-5" strokeWidth={1.5} />
      </span>
    );
  }

  const src = `https://i.ytimg.com/vi/${videoId}/${names[index] ?? "hqdefault"}.jpg`;

  return (
    <>
      {status === "loading" && (
        <span
          className="absolute inset-0 animate-pulse bg-ink-850"
          aria-hidden
        />
      )}
      {/* Never display:none while loading: a lazy <img> that is not laid out
          (or sits in a hidden subtree) never enters the viewport and so never
          starts fetching. Fade it in instead. */}
      <img
        src={src}
        alt={alt}
        loading={priority ? "eager" : "lazy"}
        decoding="async"
        draggable={false}
        referrerPolicy="no-referrer"
        onLoad={() => setStatus("ready")}
        onError={() => {
          if (index + 1 < names.length) {
            setIndex(index + 1);
          } else {
            setStatus("failed");
          }
        }}
        className={`${status === "ready" ? "opacity-100" : "opacity-0"} transition-opacity duration-150 ${className}`}
      />
    </>
  );
}
