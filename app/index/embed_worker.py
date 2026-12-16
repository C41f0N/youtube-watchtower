"""Embedding worker.

Runs as a separate process from the crawler. The crawl loop must never block on
model inference: at 21 titles per fetch, crawl throughput can outrun a CPU
embedder, and the queue is what makes that backpressure visible instead of
turning into latency.
"""

from __future__ import annotations

import asyncio
import logging

from app import repo
from app.config import Settings
from app.db import Database
from app.extract.lang import guess_lang
from app.extract.title_text import build_indexed_text
from app.index.embedder import Embedder
from app.index.vectors import VectorStore

log = logging.getLogger(__name__)


def _payload(row: dict, text) -> dict:
    published = row.get("published_at")
    return {
        key: value
        for key, value in {
            "video_id": row["video_id"],
            "title": row["title"],
            "url": row["url"],
            "channel_id": row.get("channel_id"),
            "channel_title": row.get("channel_title"),
            "published_at": int(published.timestamp()) if published else None,
            "duration_s": row.get("duration_s"),
            "lang": row.get("lang"),
            "is_short": bool(row.get("is_short")),
            "hashtags": list(text.hashtags),
        }.items()
        if value is not None
    }


async def drain_once(
    settings: Settings,
    db: Database,
    store: VectorStore,
    embedder: Embedder,
    *,
    batch: int = 64,
) -> dict:
    rows = await repo.claim_embed_batch(db, limit=batch)
    if not rows:
        return {"claimed": 0, "embedded": 0, "skipped": 0}

    # Claiming deletes the rows from the queue, so anything that has not been
    # marked embedded by the end of this function must be put back. Otherwise
    # a crash or a "stop" button in the UI loses those videos from the index
    # silently (they stay title-only and never get a vector).
    remaining = [row["video_id"] for row in rows]
    try:
        prepared: list[tuple[dict, object]] = []
        skipped = 0
        for row in rows:
            text = build_indexed_text(
                row["title"],
                row.get("description"),
                channel_title=row.get("channel_title"),
            )
            if not row.get("lang"):
                # Backfilled rows arrive straight from RSS / yt-dlp with no
                # language and would otherwise never be filterable.
                row["lang"] = guess_lang(
                    f"{row['title']} {row.get('description') or ''}"
                )
            if row.get("embed_text_hash") == embedder.embed_text_hash(text.text):
                await repo.set_video_lang(db, row["video_id"], row.get("lang"))
                await repo.mark_embedded(
                    db,
                    row["video_id"],
                    model=embedder.name,
                    version=settings.embed_version,
                    text_hash=row["embed_text_hash"],
                )
                remaining.remove(row["video_id"])
                skipped += 1
                continue
            prepared.append((row, text))

        if not prepared:
            return {"claimed": len(rows), "embedded": 0, "skipped": skipped}

        vectors = await embedder.embed([text.text for _, text in prepared])

        items = [
            (row["video_id"], vector, _payload(row, text))
            for (row, text), vector in zip(prepared, vectors, strict=False)
        ]
        await store.upsert(items)

        for (row, text), vector in zip(prepared, vectors, strict=False):
            await repo.update_index_fields(
                db,
                row["video_id"],
                lang=row.get("lang"),
                hashtags=text.hashtags,
                chapter_titles=text.chapter_titles,
            )
            await repo.mark_embedded(
                db,
                row["video_id"],
                model=embedder.name,
                version=settings.embed_version,
                text_hash=embedder.embed_text_hash(text.text),
            )
            remaining.remove(row["video_id"])

        log.info("embedded %d, skipped %d", len(prepared), skipped)
        return {"claimed": len(rows), "embedded": len(prepared), "skipped": skipped}
    except BaseException:
        # Covers cancellation (stop button / Ctrl-C) as well as any failure
        # between claim and mark. Re-upserting an already-written vector on the
        # next pass is idempotent, so over-enqueuing is the safe direction.
        if remaining:
            await repo.enqueue_embed(db, remaining)
        raise


async def run(
    settings: Settings,
    db: Database,
    store: VectorStore,
    embedder: Embedder,
    *,
    max_batches: int | None = None,
    idle_sleep: float = 1.0,
) -> dict:
    batches = 0
    total = 0
    while max_batches is None or batches < max_batches:
        result = await drain_once(settings, db, store, embedder)
        batches += 1
        total += result["embedded"]
        if result["claimed"] == 0:
            if max_batches is None:
                await asyncio.sleep(idle_sleep)
                batches -= 1
                continue
            break
    return {"batches": batches, "embedded": total}


__all__ = ["drain_once", "run"]
