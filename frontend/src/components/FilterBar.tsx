import type { Query } from "../lib/query";

type Props = {
  value: Query;
  onChange: (next: Query) => void;
};

const LANGS = [
  ["", "any language"],
  ["en", "English"],
  ["ja", "日本語"],
  ["de", "Deutsch"],
  ["fr", "Français"],
  ["es", "Español"],
  ["pt", "Português"],
  ["ru", "Русский"],
  ["ko", "한국어"],
  ["zh", "中文"],
  ["hi", "हिन्दी"],
  ["ar", "العربية"],
];

const RECENCY = [
  [0, "any time"],
  [7, "last week"],
  [30, "last month"],
  [365, "last year"],
];

const DURATIONS = [
  [0, "any length"],
  [240, "> 4 min"],
  [1200, "> 20 min"],
];

const selectClass =
  "rounded-lg border border-white/10 bg-ink-900/80 px-2.5 py-1.5 text-xs text-neutral-300 " +
  "focus:border-accent/40 focus:outline-none";

export default function FilterBar({ value, onChange }: Props) {
  return (
    <div className="flex flex-wrap items-center gap-2">
      <select
        className={selectClass}
        value={value.lang}
        onChange={(event) => onChange({ ...value, lang: event.target.value })}
      >
        {LANGS.map(([code, label]) => (
          <option key={code} value={code}>
            {label}
          </option>
        ))}
      </select>

      <select
        className={selectClass}
        value={value.days}
        onChange={(event) => onChange({ ...value, days: Number(event.target.value) })}
      >
        {RECENCY.map(([days, label]) => (
          <option key={days} value={days}>
            {label}
          </option>
        ))}
      </select>

      <select
        className={selectClass}
        value={value.minDuration}
        onChange={(event) =>
          onChange({ ...value, minDuration: Number(event.target.value) })
        }
      >
        {DURATIONS.map(([seconds, label]) => (
          <option key={seconds} value={seconds}>
            {label}
          </option>
        ))}
      </select>

      <label className="flex cursor-pointer items-center gap-1.5 rounded-lg border border-white/10
                        bg-ink-900/80 px-2.5 py-1.5 text-xs text-neutral-300">
        <input
          type="checkbox"
          checked={value.hideShorts}
          onChange={(event) => onChange({ ...value, hideShorts: event.target.checked })}
          className="size-3 accent-[oklch(0.78_0.15_190)]"
        />
        hide shorts
      </label>
    </div>
  );
}
