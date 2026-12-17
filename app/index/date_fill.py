"""Lazy upload-date completion.

Title-only rows from RSS, yt-dlp catalog backfills and related shelves often
arrive without a publish date. A thumbnail URL carries no timestamp, and
expanding every row up front would double crawl traffic. Instead the API
queues only rows a user actually sees in search results or video detail, and a
single background worker fills them at the extractor's shared 1 req/s pace.

The worker runs independently of the request: search and detail return
immediately with the date they have, and the next read sees the filled value.
Both copies of the date are patched — `videos.published_at` for rows/UI and
`vectors.published_at` (plus the in-RAM mirror) for `after`/`before` filters.
Failures and rows YouTube has no date for (live/upcoming) are cached briefly so
repeated views do not hammer InnerTube.
"""

from __future__ import annotations

import asyncio
import logging
import time
from collections.abc import Sequence
from datetime import datetime

from app import repo
from app.db import Database
from app.index.vectors import VectorStore
from app.storage import to_ts

log = logging.getLogger(__name__)


class DateFiller:
    def __init__(
        self,
        db: Database,
        store: VectorStore,
        router,
        *,
        negative_ttl_s: float = 600.0,
        queue_max: int = 4096,
    ) -> None:
        self.db = db
        self.store = store
        self.router = router
        self.negative_ttl_s = negative_ttl_s
        self._queue: asyncio.Queue[str] = asyncio.Queue(maxsize=queue_max)
        self._inflight: set[str] = set()
        self._failed_until: dict[str, float] = {}
        self._task: asyncio.Task | None = None
        self.filled = 0
        self.failed = 0
        self.fetched = 0

    def start(self) -> None:
        if self._task is None or self._task.done():
            self._task = asyncio.create_task(self._worker(), name="date-fill")

    async def close(self) -> None:
        if self._task is None:
            return
        self._task.cancel()
        try:
            await self._task
        except asyncio.CancelledError:
            pass
        self._task = None

    def enqueue(self, video_ids: Sequence[str]) -> int:
        """Queue unseen ids without blocking the request. Returns queued count."""
        now = time.monotonic()
        queued = 0
        for video_id in video_ids:
            if not video_id or video_id in self._inflight:
                continue
            failed_until = self._failed_until.get(video_id)
            if failed_until is not None:
                if failed_until > now:
                    continue
                self._failed_until.pop(video_id, None)
            self._inflight.add(video_id)
            try:
                self._queue.put_nowait(video_id)
            except asyncio.QueueFull:
                self._inflight.discard(video_id)
                log.warning("date fill queue full; dropping %s", video_id)
                break
            queued += 1
        return queued

    async def _worker(self) -> None:
        while True:
            video_id = await self._queue.get()
            try:
                await self._fill_one(video_id)
            except asyncio.CancelledError:
                raise
            except Exception:
                log.exception("date fill crashed for %s", video_id)
                self._mark_failed(video_id)
            finally:
                self._inflight.discard(video_id)
                self._queue.task_done()

    async def _fill_one(self, video_id: str) -> bool:
        self.fetched += 1
        try:
            expanded = await self.router.expand(video_id)
        except Exception as exc:  # noqa: BLE001 - extractor/network failure
            log.debug("date fill failed for %s: %s", video_id, exc)
            self._mark_failed(video_id)
            return False

        published_at: datetime | None = expanded.published_at
        if published_at is None:
            self._mark_failed(video_id)
            return False

        updated = await repo.set_video_published_at_if_missing(
            self.db,
            video_id,
            published_at,
            published_approx=bool(getattr(expanded, "published_approx", False)),
        )
        if not updated:
            return False

        self.store.set_published(video_id, to_ts(published_at))
        self.filled += 1
        log.debug("filled upload date for %s: %s", video_id, published_at)
        return True

    def _mark_failed(self, video_id: str) -> None:
        self.failed += 1
        self._failed_until[video_id] = time.monotonic() + self.negative_ttl_s


__all__ = ["DateFiller"]
