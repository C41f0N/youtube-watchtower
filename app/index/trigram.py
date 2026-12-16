"""Trigram similarity, in Python.

`pg_trgm` is gone with Postgres. FTS5's trigram tokenizer can find candidate
rows, but its `bm25()` ranks by repeated tokens rather than set overlap, which
is a different signal. Computing pg_trgm's actual formula
(`|A ∩ B| / |A ∪ B|` over padded trigrams) in Python keeps the lexical score
comparable to what the retrieval blend was tuned against.
"""

from __future__ import annotations

import re

_WORD_RE = re.compile(r"\w+", re.UNICODE)


def trigrams(text: str) -> set[str]:
    """Padded 3-grams, one word at a time, as pg_trgm builds them."""
    out: set[str] = set()
    for word in _WORD_RE.findall(text.casefold()):
        padded = f"  {word} "
        for index in range(len(padded) - 2):
            out.add(padded[index : index + 3])
    return out


def similarity(left: str, right: str) -> float:
    a = trigrams(left)
    b = trigrams(right)
    if not a or not b:
        return 0.0
    shared = len(a & b)
    if not shared:
        return 0.0
    return shared / (len(a) + len(b) - shared)


def query_tokens(query: str, *, min_length: int = 3) -> list[str]:
    """FTS5 trigram needs >= 3 characters to produce any token at all."""
    return [token for token in _WORD_RE.findall(query) if len(token) >= min_length]


def fts_query(query: str, *, min_length: int = 3) -> str | None:
    """`tok1 OR tok2` — every token quoted, so no FTS5 syntax leaks through."""
    tokens = query_tokens(query, min_length=min_length)
    if not tokens:
        return None
    return " OR ".join('"' + token.replace('"', '""') + '"' for token in tokens)


def rank(
    query: str,
    rows: list[tuple[str, str]],
    *,
    threshold: float = 0.3,
    limit: int = 300,
) -> list[tuple[str, float]]:
    """Score (video_id, title) rows against the query, best first.

    Scoring is *containment* (`|A ∩ B| / |A|`, the trigram analogue of
    `word_similarity`), not plain Jaccard. Queries are short and titles are
    long, so Jaccard systematically punishes the long title that actually
    contains every query trigram — "rick astley never gonna give you up" would
    lose to "rick astley cover". Containment asks the question that matters:
    how much of what the user typed is in this title.

    Ties (the common case, since most matching titles contain the whole query)
    break toward the shorter title, which is the more focused match.
    """
    if not rows:
        return []
    query_trigrams = trigrams(query)
    if not query_trigrams:
        return []

    scored: list[tuple[str, float, int]] = []
    denominator = len(query_trigrams)
    for video_id, title in rows:
        title = title or ""
        title_trigrams = trigrams(title)
        if not title_trigrams:
            continue
        shared = len(query_trigrams & title_trigrams)
        if not shared:
            continue
        score = shared / denominator
        if score < threshold:
            continue
        scored.append((video_id, score, len(title)))

    scored.sort(key=lambda item: (-item[1], item[2]))
    return [(video_id, score) for video_id, score, _ in scored[:limit]]


__all__ = ["fts_query", "query_tokens", "rank", "similarity", "trigrams"]
