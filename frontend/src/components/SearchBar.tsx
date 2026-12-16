import { useEffect, useRef, useState } from "react";
import { Search, X } from "lucide-react";

type Props = {
  initial: string;
  onSubmit: (q: string) => void;
  busy: boolean;
};

export default function SearchBar({ initial, onSubmit, busy }: Props) {
  const [value, setValue] = useState(initial);
  const inputRef = useRef<HTMLInputElement>(null);

  useEffect(() => setValue(initial), [initial]);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "/" && document.activeElement !== inputRef.current) {
        event.preventDefault();
        inputRef.current?.focus();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  return (
    <form
      className="relative"
      onSubmit={(event) => {
        event.preventDefault();
        onSubmit(value.trim());
      }}
    >
      <Search className="pointer-events-none absolute top-1/2 left-4 size-4 -translate-y-1/2 text-neutral-500" />
      <input
        ref={inputRef}
        type="search"
        value={value}
        autoFocus
        spellCheck={false}
        onChange={(event) => setValue(event.target.value)}
        placeholder="Search indexed titles…  (/)"
        className="w-full rounded-xl border border-white/10 bg-ink-900/80 py-3.5 pr-24 pl-11
                   text-[15px] text-neutral-100 placeholder:text-neutral-500
                   focus:border-accent/50 focus:ring-2 focus:ring-accent/20 focus:outline-none"
      />
      <div className="absolute top-1/2 right-2 flex -translate-y-1/2 items-center gap-1">
        {value && (
          <button
            type="button"
            onClick={() => {
              setValue("");
              onSubmit("");
              inputRef.current?.focus();
            }}
            className="rounded-md p-1.5 text-neutral-500 hover:bg-white/5 hover:text-neutral-300"
            aria-label="Clear"
          >
            <X className="size-4" />
          </button>
        )}
        <button
          type="submit"
          disabled={busy}
          className="rounded-lg bg-accent/15 px-3 py-1.5 text-xs font-medium text-accent
                     ring-1 ring-accent/30 transition hover:bg-accent/25 disabled:opacity-50"
        >
          {busy ? "…" : "Search"}
        </button>
      </div>
    </form>
  );
}
