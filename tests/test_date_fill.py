"""Lazy upload-date fill: queue dedupe, DB + vector mirror patching."""

from __future__ import annotations

import asyncio
from datetime import UTC, datetime

import pytest

from app import repo
from app.config import Settings
from app.db import Database
from app.index.date_fill import DateFiller
from app.index.vectors import VectorStore
from app.logging import load_schema_sql
from app.models import Candidate, ExpandedVideo
from app.refresh import refresh_once
from app.storage import to_ts


@pytest.fixture
async def db():
    database = Database(":memory:")
    await database.connect()
    await database.apply_schema(load_schema_sql())
    yield database
    await database.close()


async def _wait_for(predicate, timeout: float = 2.0) -> None:
    deadline = asyncio.get_running_loop().time() + timeout
    while not predicate():
        if asyncio.get_running_loop().time() > deadline:
            raise AssertionError("timed out waiting for date filler")
        await asyncio.sleep(0.01)


class FakeRouter:
    def __init__(self, result=None, *, error: Exception | None = None) -> None:
        self.result = result
        self.error = error
        self.calls: list[str] = []

    async def expand(self, video_id: str) -> ExpandedVideo:
        self.calls.append(video_id)
        if self.error is not None:
            raise self.error
        assert self.result is not None
        return self.result


async def test_date_fill_updates_videos_vectors_and_ram_mirror(db):
    published = datetime(2025, 1, 2, tzinfo=UTC)
    video_id = "missingdate1"
    await repo.save_indexed_videos(
        db, [Candidate(video_id=video_id, title="Title only", channel_id="UC1")]
    )
    store = VectorStore(db, dim=4)
    await store.ensure_collection()
    await store.upsert(
        [
            (
                video_id,
                [1.0, 0.0, 0.0, 0.0],
                {
                    "lang": "en",
                    "channel_id": "UC1",
                    "published_at": None,
                    "duration_s": 10,
                    "is_short": False,
                },
            )
        ]
    )
    assert await db.fetchval("SELECT published_at FROM vectors WHERE video_id = ?", (video_id,)) is None

    router = FakeRouter(
        ExpandedVideo(
            video_id=video_id,
            title="Title only",
            published_at=published,
            published_approx=False,
        )
    )
    filler = DateFiller(db, store, router)
    filler.start()
    try:
        assert filler.enqueue([video_id]) == 1
        await _wait_for(lambda: filler.filled == 1)
        assert router.calls == [video_id]

        row = await repo.get_video(db, video_id)
        assert row["published_at"] == published
        assert row["published_approx"] is False
        assert await db.fetchval(
            "SELECT published_at FROM vectors WHERE video_id = ?", (video_id,)
        ) == to_ts(published)
        assert int(store._published[store._slot[video_id]]) == to_ts(published)
    finally:
        await filler.close()


async def test_date_fill_dedupes_inflight_and_negative_caches_failures(db):
    await repo.save_indexed_videos(
        db, [Candidate(video_id="nodate1", title="No date", channel_id="UC1")]
    )
    store = VectorStore(db, dim=4)
    await store.ensure_collection()

    router = FakeRouter(error=RuntimeError("blocked"))
    filler = DateFiller(db, store, router, negative_ttl_s=3600)
    filler.start()
    try:
        # Two enqueues before the worker runs only queue the id once.
        assert filler.enqueue(["nodate1"]) == 1
        assert filler.enqueue(["nodate1"]) == 0
        await _wait_for(lambda: filler.failed == 1)
        assert router.calls == ["nodate1"]

        # Failure is cached: repeated searches do not re-hit InnerTube.
        assert filler.enqueue(["nodate1"]) == 0
        await asyncio.sleep(0.02)
        assert router.calls == ["nodate1"]
    finally:
        await filler.close()


async def test_date_fill_does_not_overwrite_existing_date(db):
    existing = datetime(2024, 6, 1, tzinfo=UTC)
    await repo.save_indexed_videos(
        db,
        [
            Candidate(
                video_id="hasdate1",
                title="Dated",
                channel_id="UC1",
                published_at=existing,
                published_approx=False,
            )
        ],
    )
    changed = await repo.set_video_published_at_if_missing(
        db, "hasdate1", datetime(2025, 1, 1, tzinfo=UTC)
    )
    assert changed is False
    row = await repo.get_video(db, "hasdate1")
    assert row["published_at"] == existing


async def test_get_channels_for_refresh_all_and_limit(db):
    for index in range(3):
        await repo.upsert_channel(db, f"UC{index}", f"Channel {index}")
    await repo.mark_channel_polled(db, "UC0", None)

    limited = await repo.get_channels_for_refresh(db, limit=1, stale_minutes=60)
    assert [c["channel_id"] for c in limited] == ["UC1"]

    everything = await repo.get_channels_for_refresh(
        db, all_channels=True, limit=None, stale_minutes=60
    )
    assert {c["channel_id"] for c in everything} == {"UC0", "UC1", "UC2"}


async def test_refresh_once_all_passes_all_channels_and_no_limit(monkeypatch, db):
    captured = {}

    async def fake_get_channels(db_, **kwargs):
        captured.update(kwargs)
        return []

    monkeypatch.setattr(repo, "get_channels_for_refresh", fake_get_channels)
    result = await refresh_once(
        Settings(db_path=":memory:"),
        db,
        None,
        None,
        limit=50,
        stale_minutes=15,
        all_channels=True,
    )
    assert captured == {"limit": None, "stale_minutes": 15, "all_channels": True}
    assert result == {"channels": 0, "new": 0}
