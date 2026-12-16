"""Deterministic extraction of cheap, high-signal fields from a description.

No model inference. Everything here is regex and string work, which is the
point: chapter titles and hashtags carry most of a description's topical
signal, and they cost nothing to pull out.
"""

from __future__ import annotations

import re
import unicodedata

from app.models import IndexedText

HASHTAG_RE = re.compile(r"#([\w\u00c0-\u024f\u0370-\u03ff\u0400-\u04ff\u0590-\u05ff"
                        r"\u0600-\u06ff\u0900-\u097f\u3040-\u30ff\u4e00-\u9fff"
                        r"\uac00-\ud7af]{1,64})", re.UNICODE)

# 1:23 / 1:23:45, optionally bracketed, dash-separated, or prefixed with a bullet
CHAPTER_RE = re.compile(
    r"^\s*[-–—•*(\[]?\s*"
    r"(?P<h>\d{1,2}):(?P<m>[0-5]\d)(?::(?P<s>[0-5]\d))?"
    r"\s*[)\]–—-]?\s*(?P<label>\S.*)$"
)

URL_RE = re.compile(r"https?://\S+", re.IGNORECASE)
BARE_URL_RE = re.compile(r"^(?:www\.)?[\w-]+\.(?:com|net|org|io|co|ly|me|gg|tv|link)\S*$",
                         re.IGNORECASE)

MAX_TITLE_CHARS = 160
MAX_TAG_CHARS = 80
MAX_CHAPTERS = 24
MAX_TEXT_CHARS = 512
MAX_INDEX_TOKENS_CHARS = 400


def extract_hashtags(*texts: str | None, limit: int = 20) -> list[str]:
    """Return tags in first-seen order, preserving the casing of first use."""
    seen: dict[str, None] = {}
    for text in texts:
        if not text:
            continue
        for match in HASHTAG_RE.finditer(text):
            tag = match.group(1).strip()
            if not tag or len(tag) > MAX_TAG_CHARS:
                continue
            key = tag.casefold()
            if key in seen:
                continue
            seen[key] = tag
            if len(seen) >= limit:
                return list(seen.values())
    return list(seen.values())


def extract_chapter_titles(description: str | None, limit: int = MAX_CHAPTERS) -> list[str]:
    if not description:
        return []
    out: list[str] = []
    seen: set[str] = set()
    for raw_line in description.splitlines():
        line = raw_line.strip()
        if not line or len(line) > 200:
            continue
        match = CHAPTER_RE.match(line)
        if not match:
            continue
        label = URL_RE.sub("", match.group("label")).strip(" -–—:|")
        if not label or len(label) < 2:
            continue
        key = label.casefold()
        if key in seen:
            continue
        seen.add(key)
        out.append(label[:MAX_TAG_CHARS])
        if len(out) >= limit:
            break
    return out


def _is_noise_line(line: str) -> bool:
    stripped = line.strip()
    if not stripped:
        return True
    if URL_RE.fullmatch(stripped) or BARE_URL_RE.match(stripped):
        return True
    if CHAPTER_RE.match(stripped):
        return True
    if set(stripped) <= set("#-–—=*_ \t"):
        return True
    return stripped.casefold().startswith(("subscribe", "follow me", "patreon", "sponsor"))


def first_meaningful_lines(description: str | None, count: int = 2) -> list[str]:
    if not description:
        return []
    out: list[str] = []
    for raw_line in description.splitlines():
        if _is_noise_line(raw_line):
            continue
        line = URL_RE.sub("", raw_line).strip()
        if not line:
            continue
        out.append(line[:MAX_TITLE_CHARS])
        if len(out) >= count:
            break
    return out


def normalize_ws(text: str) -> str:
    """NFKC + whitespace collapse. Keeps non-Latin scripts intact."""
    return " ".join(unicodedata.normalize("NFKC", text).split())


def build_indexed_text(
    title: str,
    description: str | None = None,
    *,
    channel_title: str | None = None,
    extra_hashtags: list[str] | None = None,
) -> IndexedText:
    """title + hashtags + chapter titles + first description lines.

    Order matters: the embedding model sees the title first, and truncation
    (if it ever happens) hurts the tail rather than the head.
    """
    title = normalize_ws(title)[:MAX_TITLE_CHARS]

    hashtags = extract_hashtags(title, description)
    if extra_hashtags:
        for tag in extra_hashtags:
            key = tag.casefold()
            if key not in {h.casefold() for h in hashtags}:
                hashtags.append(tag)

    chapters = extract_chapter_titles(description)
    lead = first_meaningful_lines(description, count=2)

    parts = [title]
    if hashtags:
        parts.append(" ".join(f"#{tag}" for tag in hashtags))
    if chapters:
        parts.append(" ".join(chapters))
    if lead:
        parts.append(" ".join(lead))
    if channel_title:
        parts.append(normalize_ws(channel_title))

    text = normalize_ws(" ".join(p for p in parts if p))
    return IndexedText(
        text=text[:MAX_TEXT_CHARS],
        hashtags=hashtags,
        chapter_titles=chapters,
    )


def normalize_title_for_dedupe(title: str) -> str:
    """Cheap exact-duplicate key: casefolded, punctuation-stripped, alnum only."""
    folded = unicodedata.normalize("NFKC", title).casefold()
    kept = "".join(ch if ch.isalnum() else " " for ch in folded)
    return " ".join(kept.split())
