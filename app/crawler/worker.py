"""One expansion = one `next` fetch = up to 21 indexed titles.

Order matters here:

  1. expand (network)
  2. persist the parent
  3. build indexed text for parent + candidates
  4. embed the whole batch in one pass  <- the only expensive step
  5. score/gate candidates *before* upserting, so the near-duplicate lookup
     does not just find the candidate itself
  6. upsert vectors + bookkeeping
  7. record edges, update the seed centroid
"""

from __future__ import annotations

import logging
from dataclasses import replace
from datetime import datetime

from app import repo
from app.config import Settings
from app.crawler.scoring import (
    Gates,
    ScoreInputs,
    Weights,
    gate_candidate,
    score_candidate,
)
from app.db import Database
from app.extract.lang import guess_lang
from app.extract.title_text import build_indexed_text
from app.extractors.router import ExtractorRouter
from app.index.embedder import Embedder
from app.index.vectors import VectorStore
from app.models import Candidate, ExpandedVideo, FrontierItem

log = logging.getLogger(__name__)


class CrawlerWorker:
    def __init__(
        self,
        settings: Settings,
        db: Database,
        store: VectorStore,
        embedder: Embedder,
        router: ExtractorRouter,
    ) -> None:
        self.settings = settings
        self.db = db
        self.store = store
        self.embedder = embedder
        self.router = router
        theta_min = settings.theta_min
        if embedder.name == "hashing":
            # The dev embedder has no semantic geometry: cosine between an
            # in-domain candidate and the seed centroid is noise around 0.1.
            # Running the drift gate on that rejects the entire crawl after the
            # first page, so it is switched off explicitly rather than silently
            # producing a dead frontier.
            theta_min = 0.0
            log.warning(
                "drift gate disabled: embedder=%s has no semantic signal; "
                "install the [embed] extra for production crawling",
                embedder.name,
            )
        self.gates = Gates(
            theta_min=theta_min,
            depth_max=settings.depth_max,
            channel_cap=settings.channel_cap,
        )

    async def process(self, item: FrontierItem) -> dict:
        stats = {
            "video_id": item.video_id,
            "candidates": 0,
            "admitted": 0,
            "rejected": 0,
            "indexed": 0,
            "error": None,
        }
        try:
            video = await self.router.expand(item.video_id)
        except Exception as exc:  # noqa: BLE001 - any extractor failure is a retry
            status = await repo.frontier_fail(self.db, item.video_id)
            log.warning("frontier_fail -> %s", status)
            stats["error"] = f"{type(exc).__name__}: {exc}"
            log.warning("expand failed %s -> %s", item.video_id, stats["error"])
            return stats

        try:
            await self._persist(video, item, stats)
            await repo.frontier_complete(self.db, item.video_id)
        except Exception as exc:
            await repo.frontier_fail(self.db, item.video_id)
            stats["error"] = f"{type(exc).__name__}: {exc}"
            log.exception("persist failed for %s", item.video_id)
        return stats

    async def _persist(self, video: ExpandedVideo, item: FrontierItem, stats: dict) -> None:
        await repo.upsert_channel(self.db, video.channel_id, video.channel_title)
        await repo.save_expanded_video(self.db, video)

        seed = await repo.get_seed(self.db, item.seed_id) if item.seed_id else None
        weights = Weights.from_dict(seed.weights if seed else None)
        centroid = seed.centroid if seed else None
        channel_only = bool(seed and seed.channel_only)

        # --- build texts ---------------------------------------------------
        parent_text = build_indexed_text(
            video.title,
            video.description,
            channel_title=video.channel_title,
        )
        parent_lang = guess_lang(f"{video.title} {video.description or ''}")

        # Only real video ids; mixes are not indexable.
        candidates = [c for c in video.related if not c.video_id.startswith("mix:")]

        # A channel-only seed is scoped to the parent's channel: drop other
        # channels before embedding/upserting anything, so they never enter
        # the index or the frontier at all. (Them being fetched transiently
        # from the `next` response is unavoidable; being persisted is not.)
        if channel_only:
            kept = [c for c in candidates if _same_channel(c, video)]
            stats["skipped_other_channel"] = len(candidates) - len(kept)
            candidates = kept
        stats["candidates"] = len(candidates)

        candidate_texts = [
            build_indexed_text(c.title, None, channel_title=c.channel_title)
            for c in candidates
        ]

        # --- one embedding pass for the whole fetch ------------------------
        texts = [parent_text.text] + [t.text for t in candidate_texts]
        vectors = await self.embedder.embed(texts)
        parent_vector = vectors[0]
        candidate_vectors = vectors[1:]

        # --- score before upsert so nearest-neighbour is not self ----------
        parent_fanout = await self._fanout(video.video_id)
        accepted: list[tuple[Candidate, float, list[float]]] = []
        gates = self.gates
        if channel_only:
            # The channel-cap gate exists to stop one channel swallowing a
            # topical crawl. In a single-channel seed every candidate is that
            # channel, so enforcing it would reject everything.
            gates = replace(self.gates, channel_cap=1.0)

        for candidate, vector in zip(candidates, candidate_vectors, strict=False):
            same_channel = _same_channel(candidate, video)
            fit_sim = 1.0 if not centroid else _cos(vector, centroid)

            same_channel_count, total_pending = await repo.frontier_channel_ratio(
                self.db,
                item.seed_id,
                candidate.channel_id,
                candidate.channel_title,
            )
            ok, reason = gate_candidate(
                fit_sim=fit_sim,
                depth=item.depth + 1,
                same_channel_count=same_channel_count,
                total_pending=total_pending,
                gates=gates,
            )
            if not ok:
                stats["rejected"] += 1
                log.debug("reject %s: %s (fit=%.3f)", candidate.video_id, reason, fit_sim)
                continue

            dup_sim = await self._nearest_similarity(vector)
            breakdown = score_candidate(
                ScoreInputs(
                    fit_sim=fit_sim,
                    parent_sim=_cos(vector, parent_vector),
                    same_channel=same_channel,
                    published_at=candidate.published_at,
                    view_count=candidate.view_count,
                    dup_sim=dup_sim,
                    depth=item.depth + 1,
                    parent_fanout=parent_fanout,
                ),
                weights,
            )
            accepted.append((candidate, breakdown.total, vector))

        # --- index everything (title-only records stay searchable) ---------
        indexed = await self._index_batch(
            video, parent_text, parent_lang, parent_vector,
            candidates, candidate_texts, candidate_vectors,
            stats,
        )
        stats["indexed"] = indexed

        # --- record edges ---------------------------------------------------
        await repo.insert_edges(self.db, video.video_id, candidates)

        # --- admit to frontier ---------------------------------------------
        for candidate, priority, _ in accepted:
            admitted = await repo.frontier_admit(
                self.db,
                video_id=candidate.video_id,
                seed_id=item.seed_id,
                depth=item.depth + 1,
                parent_id=video.video_id,
                priority=priority,
            )
            if admitted:
                stats["admitted"] += 1

        # --- centroid update ------------------------------------------------
        if item.seed_id and seed is not None:
            from app.index.embedder import ewma, mean_vector

            fresh_vectors = [parent_vector] + [v for _, _, v in accepted]
            blended = mean_vector(fresh_vectors)
            updated = ewma(seed.centroid, blended, alpha=0.05)
            await repo.update_seed_centroid(self.db, item.seed_id, updated)

    async def _index_batch(
        self,
        video: ExpandedVideo,
        parent_text,
        parent_lang: str,
        parent_vector: list[float],
        candidates: list[Candidate],
        candidate_texts,
        candidate_vectors: list[list[float]],
        stats: dict,
    ) -> int:
        items: list[tuple[str, list[float], dict]] = []

        # Candidate rows must exist before the index-field updates below.
        await repo.save_indexed_videos(self.db, candidates)

        items.append(
            (
                video.video_id,
                parent_vector,
                _payload(
                    video_id=video.video_id,
                    title=video.title,
                    url=video.url,
                    channel_id=video.channel_id,
                    channel_title=video.channel_title,
                    published_at=video.published_at,
                    duration_s=video.duration_s,
                    lang=parent_lang,
                    is_short=video.is_short,
                ),
            )
        )
        await repo.update_index_fields(
            self.db,
            video.video_id,
            lang=parent_lang,
            hashtags=parent_text.hashtags,
            chapter_titles=parent_text.chapter_titles,
        )
        await repo.mark_embedded(
            self.db,
            video.video_id,
            model=self.embedder.name,
            version=self.settings.embed_version,
            text_hash=self.embedder.embed_text_hash(parent_text.text),
        )

        for candidate, text, vector in zip(
            candidates, candidate_texts, candidate_vectors, strict=False
        ):
            lang = guess_lang(candidate.title)
            items.append(
                (
                    candidate.video_id,
                    vector,
                    _payload(
                        video_id=candidate.video_id,
                        title=candidate.title,
                        url=candidate.url,
                        channel_id=candidate.channel_id,
                        channel_title=candidate.channel_title,
                        published_at=candidate.published_at,
                        duration_s=candidate.duration_s,
                        lang=lang,
                        is_short=candidate.is_short,
                    ),
                )
            )
            await repo.update_index_fields(
                self.db,
                candidate.video_id,
                lang=lang,
                hashtags=text.hashtags,
                chapter_titles=text.chapter_titles,
            )
            await repo.mark_embedded(
                self.db,
                candidate.video_id,
                model=self.embedder.name,
                version=self.settings.embed_version,
                text_hash=self.embedder.embed_text_hash(text.text),
            )

        return await self.store.upsert(items)

    async def _fanout(self, video_id: str) -> int:
        return int(
            await self.db.fetchval(
                "SELECT count(*) FROM edges WHERE parent_id = ?", (video_id,)
            )
            or 0
        )

    async def _nearest_similarity(self, vector: list[float]) -> float:
        try:
            hits = await self.store.search(vector, limit=1)
        except Exception:  # noqa: BLE001 - dup signal is optional
            return 0.0
        if not hits:
            return 0.0
        return max(0.0, float(hits[0][1]))


def _same_channel(candidate: Candidate, video: ExpandedVideo) -> bool:
    if candidate.channel_id and video.channel_id:
        return candidate.channel_id == video.channel_id
    if candidate.channel_title and video.channel_title:
        return candidate.channel_title.casefold() == video.channel_title.casefold()
    return False


def _cos(a: list[float], b: list[float]) -> float:
    from app.index.embedder import cosine

    return cosine(a, b)


def _payload(
    *,
    video_id: str,
    title: str,
    url: str,
    channel_id: str | None,
    channel_title: str | None,
    published_at: datetime | None,
    duration_s: int | None,
    lang: str | None,
    is_short: bool,
) -> dict:
    return {
        key: value
        for key, value in {
            "video_id": video_id,
            "title": title,
            "url": url,
            "channel_id": channel_id,
            "channel_title": channel_title,
            "published_at": int(published_at.timestamp()) if published_at else None,
            "duration_s": duration_s,
            "lang": lang,
            "is_short": is_short,
        }.items()
        if value is not None
    }


__all__ = ["CrawlerWorker"]
