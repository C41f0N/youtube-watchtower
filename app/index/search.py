"""Hybrid retrieval.

dense (semantic, cross-lingual) + trigram (exact/entity, language-agnostic)
-> reciprocal rank fusion -> cross-encoder rerank -> graph boost -> top-k.

The lexical layer is FTS5 + Python trigram scoring, not BM25. BM25 needs
correct tokenization per language (CJK segmentation, per-language stemming),
which is weeks of work across 100 languages. Trigram overlap is
language-agnostic and lives in the same SQLite file as everything else.
"""

from __future__ import annotations

import logging
import time
from dataclasses import dataclass, field
from datetime import datetime

from app.config import Settings
from app.db import Database
from app.index import trigram
from app.index.embedder import Embedder
from app.index.rerank import Reranker
from app.index.vectors import VectorStore
from app.models import SearchHit
from app.storage import to_ts

log = logging.getLogger(__name__)


@dataclass(slots=True)
class SearchFilters:
    lang: str | None = None
    channel_id: str | None = None
    after: datetime | None = None
    before: datetime | None = None
    min_duration: int | None = None
    hide_shorts: bool = False


@dataclass(slots=True)
class SearchDebug:
    dense: int = 0
    trigram: int = 0
    fused: int = 0
    reranked: int = 0
    timings_ms: dict[str, float] = field(default_factory=dict)


def rrf_fuse(rankings: list[list[str]], *, k: int = 60) -> dict[str, float]:
    """Reciprocal rank fusion. Robust to incomparable score scales."""
    scores: dict[str, float] = {}
    for ranking in rankings:
        for rank, video_id in enumerate(ranking):
            scores[video_id] = scores.get(video_id, 0.0) + 1.0 / (k + rank + 1)
    return scores


class SearchEngine:
    def __init__(
        self,
        settings: Settings,
        db: Database,
        store: VectorStore,
        embedder: Embedder,
        reranker: Reranker,
    ) -> None:
        self.settings = settings
        self.db = db
        self.store = store
        self.embedder = embedder
        self.reranker = reranker

    async def search(
        self,
        query: str,
        *,
        limit: int = 20,
        filters: SearchFilters | None = None,
        debug: SearchDebug | None = None,
    ) -> list[SearchHit]:
        filters = filters or SearchFilters()
        debug = debug or SearchDebug()
        query = query.strip()
        if not query:
            return []

        started = time.perf_counter()

        # 1. dense
        query_vector = (await self.embedder.embed([query]))[0]
        dense_hits = await self.store.search(
            query_vector,
            limit=self.settings.dense_limit,
            lang=filters.lang,
            channel_id=filters.channel_id,
            published_after=to_ts(filters.after),
            published_before=to_ts(filters.before),
            min_duration=filters.min_duration,
            hide_shorts=filters.hide_shorts,
        )
        # A zero cosine is "no shared signal", not a weak match. Keeping those
        # ties turns RRF rank order into noise.
        dense_hits = [
            hit for hit in dense_hits if hit[1] > self.settings.dense_min_score
        ]
        dense_ids = [video_id for video_id, _, _ in dense_hits]
        dense_scores = {video_id: score for video_id, score, _ in dense_hits}
        debug.dense = len(dense_ids)
        debug.timings_ms["dense"] = (time.perf_counter() - started) * 1000

        # 2. lexical
        lexical_started = time.perf_counter()
        lexical_rows = await self._lexical_candidates(query, filters)
        lexical_ids = [video_id for video_id, _ in lexical_rows]
        lexical_scores = {video_id: score for video_id, score in lexical_rows}
        debug.trigram = len(lexical_ids)
        debug.timings_ms["lexical"] = (time.perf_counter() - lexical_started) * 1000

        # 3. fuse
        fused = rrf_fuse([dense_ids, lexical_ids], k=self.settings.rrf_k)
        debug.fused = len(fused)
        if not fused:
            return []

        candidate_ids = sorted(fused, key=fused.get, reverse=True)[
            : max(limit * 4, self.settings.rerank_candidates)
        ]

        # 4. hydrate
        rows = await self._hydrate(candidate_ids)
        if not rows:
            return []

        # 5. rerank (reads the stored description, which is never embedded)
        rerank_started = time.perf_counter()
        rerank_limit = min(len(rows), max(self.settings.rerank_candidates, limit))
        rerank_pool = sorted(
            rows, key=lambda row: fused.get(row["video_id"], 0.0), reverse=True
        )[:rerank_limit]
        rerank_scores = await self.reranker.rerank(
            query,
            [(row["video_id"], _rerank_text(row)) for row in rerank_pool],
        )
        debug.reranked = len(rerank_scores)
        debug.timings_ms["rerank"] = (time.perf_counter() - rerank_started) * 1000

        # 6. graph boost
        graph_scores = await self._graph_scores([row["video_id"] for row in rows])

        hits: list[SearchHit] = []
        for row in rows:
            video_id = row["video_id"]
            base = fused.get(video_id, 0.0)
            rerank_score = rerank_scores.get(video_id)
            score = rerank_score if rerank_score is not None else base
            # Scale-free graph boost: rerank logits and RRF scores are on
            # totally different scales, so an absolute bump would be
            # meaningless for one of them.
            score += self.settings.graph_boost * graph_scores.get(video_id, 0.0) * abs(score)
            hits.append(
                SearchHit(
                    video_id=video_id,
                    title=row["title"],
                    url=row["url"],
                    channel_id=row["channel_id"],
                    channel_title=row["channel_title"],
                    published_at=row["published_at"],
                    duration_s=row["duration_s"],
                    lang=row["lang"],
                    is_short=row["is_short"],
                    score=score,
                    dense_score=dense_scores.get(video_id, 0.0),
                    trigram_score=lexical_scores.get(video_id, 0.0),
                    rerank_score=rerank_score,
                    graph_score=graph_scores.get(video_id, 0.0),
                )
            )

        hits.sort(key=lambda hit: hit.score, reverse=True)
        debug.timings_ms["total"] = (time.perf_counter() - started) * 1000
        return hits[:limit]

    async def _lexical_candidates(
        self, query: str, filters: SearchFilters
    ) -> list[tuple[str, float]]:
        match = trigram.fts_query(query)
        if match is None:
            return []

        conditions = ["videos_fts MATCH ?"]
        args: list = [match]
        if filters.lang:
            conditions.append("v.lang = ?")
            args.append(filters.lang)
        if filters.channel_id:
            conditions.append("v.channel_id = ?")
            args.append(filters.channel_id)
        after = to_ts(filters.after)
        if after is not None:
            conditions.append("v.published_at >= ?")
            args.append(after)
        before = to_ts(filters.before)
        if before is not None:
            conditions.append("v.published_at <= ?")
            args.append(before)
        if filters.min_duration:
            conditions.append("v.duration_s >= ?")
            args.append(filters.min_duration)
        if filters.hide_shorts:
            conditions.append("v.is_short = 0")

        args.append(max(self.settings.lexical_limit * 2, 100))
        sql = f"""
            SELECT v.video_id, v.title
            FROM videos_fts
            JOIN videos v ON v.rowid = videos_fts.rowid
            WHERE {' AND '.join(conditions)}
            ORDER BY bm25(videos_fts)
            LIMIT ?
        """

        try:
            rows = await self.db.fetch(sql, tuple(args))
        except Exception as exc:  # noqa: BLE001 - FTS syntax must never 500 a search
            log.warning("fts query failed (%s); falling back to LIKE", exc)
            rows = await self._like_candidates(query, filters)
            if not rows:
                return []
            return trigram.rank(
                query,
                [(row["video_id"], row["title"]) for row in rows],
                threshold=self.settings.trigram_threshold,
                limit=self.settings.lexical_limit,
            )

        return trigram.rank(
            query,
            [(row["video_id"], row["title"]) for row in rows],
            threshold=self.settings.trigram_threshold,
            limit=self.settings.lexical_limit,
        )

    async def _like_candidates(self, query: str, filters: SearchFilters):
        token = trigram.query_tokens(query)[0] if trigram.query_tokens(query) else query
        conditions = ["title LIKE ?"]
        args: list = [f"%{token}%"]
        if filters.lang:
            conditions.append("lang = ?")
            args.append(filters.lang)
        if filters.hide_shorts:
            conditions.append("is_short = 0")
        args.append(self.settings.lexical_limit)
        return await self.db.fetch(
            f"SELECT video_id, title FROM videos WHERE {' AND '.join(conditions)} LIMIT ?",
            tuple(args),
        )

    async def _hydrate(self, video_ids: list[str]) -> list[dict]:
        if not video_ids:
            return []
        from app.repo import decode_rows
        from app.storage import encode_json

        rows = await self.db.fetch(
            """
            SELECT video_id, title, url, channel_id, channel_title,
                   published_at, duration_s, lang, is_short, description
            FROM videos
            WHERE video_id IN (SELECT value FROM json_each(?))
            """,
            (encode_json(video_ids),),
        )
        return decode_rows(rows)

    async def _graph_scores(self, video_ids: list[str]) -> dict[str, float]:
        if not video_ids:
            return {}
        from app.storage import encode_json

        rows = await self.db.fetch(
            """
            SELECT child_id, count(*) AS incoming
            FROM edges
            WHERE child_id IN (SELECT value FROM json_each(?))
            GROUP BY child_id
            """,
            (encode_json(video_ids),),
        )
        if not rows:
            return {}
        peak = max(float(row["incoming"]) for row in rows) or 1.0
        return {row["child_id"]: float(row["incoming"]) / peak for row in rows}


def _rerank_text(row: dict) -> str:
    parts = [row["title"] or ""]
    description = row.get("description")
    if description:
        parts.append(description)
    return "\n".join(parts)


__all__ = ["SearchDebug", "SearchEngine", "SearchFilters", "rrf_fuse"]
