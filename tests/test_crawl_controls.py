"""Crawl controls: ETA progress, indefinite mode, channel-only seeds."""

from __future__ import annotations

import pytest

from app import repo
from app.config import Settings
from app.crawler.scheduler import _crawl_progress, crawl
from app.crawler.worker import CrawlerWorker
from app.db import Database
from app.index.embedder import HashingEmbedder
from app.index.vectors import VectorStore
from app.logging import SQLITE_DIR, load_schema_sql, migrate
from app.models import Candidate, ExpandedVideo, FrontierItem


async def _fresh_db() -> Database:
    db = Database(":memory:")
    await db.connect()
    await db.apply_schema(load_schema_sql())
    return db


def test_progress_fixed_target_eta():
    payload = _crawl_progress(
        pages=5,
        admitted=10,
        rejected=2,
        errors=0,
        max_pages=20,
        indefinite=False,
        frontier_pending=100,
        elapsed_s=10.0,
    )
    assert payload["pages"] == 5
    assert payload["target_pages"] == 20
    assert payload["indefinite"] is False
    assert payload["pages_per_minute"] == pytest.approx(30.0)
    # 15 pages left at 0.5 pages/s = 30 s.
    assert payload["eta_s"] == pytest.approx(30.0)
    assert payload["eta_basis"] == "target"


def test_progress_indefinite_eta_uses_pending_frontier():
    payload = _crawl_progress(
        pages=10,
        admitted=0,
        rejected=0,
        errors=0,
        max_pages=None,
        indefinite=True,
        frontier_pending=120,
        elapsed_s=20.0,
    )
    assert payload["target_pages"] is None
    assert payload["indefinite"] is True
    assert payload["pages_per_minute"] == pytest.approx(30.0)
    # 120 pending at 0.5 pages/s = 240 s.
    assert payload["eta_s"] == pytest.approx(240.0)
    assert payload["eta_basis"] == "frontier"


def test_progress_without_pages_has_no_eta():
    payload = _crawl_progress(
        pages=0,
        admitted=0,
        rejected=0,
        errors=0,
        max_pages=20,
        indefinite=False,
        frontier_pending=12,
        elapsed_s=3.0,
    )
    assert payload["pages_per_minute"] == 0.0
    assert payload["eta_s"] is None
    assert payload["eta_basis"] is None


async def test_crawl_reports_progress_on_empty_frontier():
    db = await _fresh_db()
    store = VectorStore(db, dim=16)
    await store.ensure_collection()
    progress: dict = {}

    class Router:
        async def expand(self, video_id):  # pragma: no cover - empty frontier
            raise AssertionError("nothing to expand")

        async def close(self):
            return None

    try:
        result = await crawl(
            Settings(db_path=":memory:"),
            db,
            store,
            HashingEmbedder(dim=16),
            Router(),
            max_pages=3,
            progress=progress,
        )
        assert result["pages"] == 0
        assert progress["target_pages"] == 3
        assert progress["indefinite"] is False
        assert progress["pages"] == 0
        assert progress["eta_s"] is None
    finally:
        await store.close()
        await db.close()


async def test_migrate_adds_channel_only_to_existing_db(tmp_path):
    path = str(tmp_path / "old.db")
    db = Database(path)
    await db.connect()
    try:
        await db.apply_schema((SQLITE_DIR / "001_init.sql").read_text())
        assert await db.user_version() == 1

        assert await migrate(db) == [2, 3, 4]
        columns = [row["name"] for row in await db.fetch("PRAGMA table_info(seeds)")]
        assert "channel_only" in columns
        assert await db.user_version() == 4
        # Idempotent second pass.
        assert await migrate(db) == []
    finally:
        await db.close()


async def test_channel_only_seed_flag_roundtrips_and_separates_modes():
    db = await _fresh_db()
    try:
        only = await repo.create_seed(
            db, kind="channel", value="@someone", channel_only=True
        )
        graph = await repo.create_seed(
            db, kind="channel", value="@someone", channel_only=False
        )
        assert (
            await repo.find_active_seed(
                db, kind="channel", value="@someone", channel_only=True
            )
            == only
        )
        assert (
            await repo.find_active_seed(
                db, kind="channel", value="@someone", channel_only=False
            )
            == graph
        )

        record = await repo.get_seed(db, only)
        assert record is not None and record.channel_only is True
        listed = {row["id"]: row for row in await repo.list_seeds(db)}
        assert listed[only]["channel_only"] is True
        assert listed[graph]["channel_only"] is False
    finally:
        await db.close()


async def test_channel_only_worker_drops_other_channels_before_indexing():
    db = await _fresh_db()
    store = VectorStore(db, dim=16)
    await store.ensure_collection()
    settings = Settings(db_path=":memory:")
    target = "UCtarget000000000000001"
    other = "UCother0000000000000002"

    class Router:
        async def expand(self, video_id):
            return ExpandedVideo(
                video_id=video_id,
                title="Parent video",
                channel_id=target,
                channel_title="Target Channel",
                related=[
                    Candidate(
                        video_id="same0000001",
                        title="Same channel by id",
                        channel_id=target,
                        channel_title="Target Channel",
                    ),
                    Candidate(
                        video_id="same0000002",
                        title="Same channel by name only",
                        channel_id=None,
                        channel_title="Target Channel",
                    ),
                    Candidate(
                        video_id="other000001",
                        title="Other channel by id",
                        channel_id=other,
                        channel_title="Other Channel",
                    ),
                    Candidate(
                        video_id="other000002",
                        title="Other channel by name only",
                        channel_id=None,
                        channel_title="Other Channel",
                    ),
                ],
            )

        async def close(self):
            return None

    try:
        seed_id = await repo.create_seed(
            db, kind="channel", value=target, channel_only=True
        )
        # Enough same-channel pending rows to trip the normal channel cap if it
        # were still enforced in channel-only mode.
        dummies = [
            Candidate(
                video_id=f"dummy{i:06d}",
                title=f"Dummy {i}",
                channel_id=target,
                channel_title="Target Channel",
            )
            for i in range(55)
        ]
        await repo.save_indexed_videos(db, dummies)
        for index, dummy in enumerate(dummies):
            await repo.frontier_admit(
                db,
                video_id=dummy.video_id,
                seed_id=seed_id,
                depth=0,
                parent_id=None,
                priority=0.1 + index * 0.001,
            )
        await repo.save_indexed_videos(
            db,
            [
                Candidate(
                    video_id="parent00001",
                    title="Parent video",
                    channel_id=target,
                    channel_title="Target Channel",
                )
            ],
        )
        await repo.frontier_admit(
            db,
            video_id="parent00001",
            seed_id=seed_id,
            depth=0,
            parent_id=None,
            priority=0.9,
        )

        worker = CrawlerWorker(
            settings, db, store, HashingEmbedder(dim=16), Router()
        )
        stats = await worker.process(
            FrontierItem(
                video_id="parent00001",
                seed_id=seed_id,
                depth=0,
                parent_id=None,
                priority=0.9,
            )
        )

        assert stats["admitted"] == 2
        assert stats["skipped_other_channel"] == 2
        assert await repo.get_video(db, "same0000001") is not None
        assert await repo.get_video(db, "same0000002") is not None
        assert await repo.get_video(db, "other000001") is None
        assert await repo.get_video(db, "other000002") is None

        vectors = await db.fetchval("SELECT count(*) FROM vectors")
        # Parent + 2 same-channel candidates + 55 dummy backfill rows embedded?
        # Only the parent expansion is embedded here; dummies were saved raw.
        assert vectors == 3

        pending = await db.fetch(
            "SELECT video_id FROM frontier WHERE status = 'pending'"
        )
        pending_ids = {row["video_id"] for row in pending}
        assert {"same0000001", "same0000002"} <= pending_ids
        assert "other000001" not in pending_ids
        assert "other000002" not in pending_ids
    finally:
        await store.close()
        await db.close()
