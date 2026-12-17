"""RSS delta refresh.

Cheapest freshness signal available: no auth, no quota, no InnerTube
fragility. Carries the entire "new uploads appear in the index" requirement.

Hard limit: 15 entries per channel, no pagination. Poll every <= 15 minutes or
high-volume channels will push uploads off the window before you see them.
"""

from __future__ import annotations

import logging

from app import repo
from app.config import Settings
from app.db import Database
from app.extractors.rss import RssExtractor
from app.index.embedder import Embedder
from app.index.vectors import VectorStore
from app.models import Candidate

log = logging.getLogger(__name__)


async def refresh_once(
    settings: Settings,
    db: Database,
    store: VectorStore,
    embedder: Embedder,
    *,
    limit: int | None = 50,
    stale_minutes: int = 15,
    all_channels: bool = False,
) -> dict:
    channels = await repo.get_channels_for_refresh(
        db,
        limit=None if all_channels else limit,
        stale_minutes=stale_minutes,
        all_channels=all_channels,
    )
    if not channels:
        return {"channels": 0, "new": 0}

    rss = RssExtractor(timeout=settings.fetch_timeout)
    total_new = 0
    try:
        for channel in channels:
            channel_id = channel["channel_id"]
            try:
                entries = await rss.channel_feed(
                    channel_id, since=channel.get("rss_cursor")
                )
            except Exception as exc:  # noqa: BLE001 - a dead channel must not stop the loop
                log.warning("rss failed for %s: %s", channel_id, exc)
                continue

            if not entries:
                await repo.mark_channel_polled(db, channel_id, channel.get("rss_cursor"))
                continue

            candidates = [
                Candidate(
                    video_id=entry["video_id"],
                    title=entry["title"],
                    channel_id=entry.get("channel_id") or channel_id,
                    channel_title=entry.get("channel_title"),
                    published_at=entry.get("published_at"),
                    published_approx=bool(entry.get("published_approx", False)),
                    view_count=entry.get("view_count"),
                    source="rss",
                )
                for entry in entries
            ]

            new_ids = await repo.save_indexed_videos(db, candidates, extracted_by="rss")
            await repo.upsert_channel(db, channel_id, candidates[0].channel_title)
            await repo.enqueue_embed(db, new_ids)
            total_new += len(new_ids)

            newest = max(
                (c.published_at for c in candidates if c.published_at),
                default=channel.get("rss_cursor"),
            )
            await repo.mark_channel_polled(db, channel_id, newest)

            # New uploads are high-quality edges: push them to the seed that
            # owns this channel, if one exists.
            seed_id = await repo.active_seed_for_channel(db, channel_id)
            if seed_id:
                fresh = set(new_ids)
                for candidate in candidates:
                    if candidate.video_id not in fresh:
                        continue
                    await repo.frontier_admit(
                        db,
                        video_id=candidate.video_id,
                        seed_id=seed_id,
                        depth=0,
                        parent_id=None,
                        priority=1.5,
                    )
    finally:
        await rss.close()

    return {"channels": len(channels), "new": total_new, "all_channels": all_channels}


__all__ = ["refresh_once"]
