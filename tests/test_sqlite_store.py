"""Storage layer tests: schema, repo encoding, frontier, vectors.

These run entirely against `:memory:` — no files, no services, no network.
"""

from __future__ import annotations

from datetime import UTC, datetime, timedelta

import numpy as np
import pytest

from app import repo
from app.db import Database
from app.index.vectors import VectorStore, quantize
from app.logging import load_schema_sql
from app.models import Candidate, ExpandedVideo


@pytest.fixture
async def db():
    database = Database(":memory:")
    await database.connect()
    await database.apply_schema(load_schema_sql())
    yield database
    await database.close()


def candidate(video_id: str, **kwargs) -> Candidate:
    return Candidate(
        video_id=video_id,
        title=kwargs.pop("title", f"title {video_id}"),
        channel_id=kwargs.pop("channel_id", "UCchannel000000000000001"),
        channel_title=kwargs.pop("channel_title", "Chan"),
        **kwargs,
    )


async def test_bulk_insert_dedupes_and_returns_only_new_ids(db):
    batch = [candidate("vid00000001"), candidate("vid00000002")]
    first = await repo.save_indexed_videos(db, batch)
    assert first == ["vid00000001", "vid00000002"]

    second = await repo.save_indexed_videos(db, batch + [candidate("vid00000003")])
    assert second == ["vid00000003"]

    counts = await repo.video_counts(db)
    assert counts["total"] == 3
    assert counts["indexed_only"] == 3
    assert counts["channels"] == 1


async def test_rows_decode_to_python_types(db):
    await repo.upsert_channel(db, "UCchannel000000000000001", "Chan")
    video = ExpandedVideo(
        video_id="vid00000009",
        title="Kant",
        description="line one\nline two\n\n" + "x" * 400,
        channel_id="UCchannel000000000000001",
        channel_title="Chan",
        published_at=datetime(2026, 1, 2, tzinfo=UTC),
        duration_s=90,
        is_short=True,
        view_count=12,
    )
    await repo.save_expanded_video(db, video)

    row = await repo.get_video(db, "vid00000009")
    assert isinstance(row["published_at"], datetime)
    assert row["published_at"] == datetime(2026, 1, 2, tzinfo=UTC)
    assert row["is_short"] is True
    assert isinstance(row["description"], str)
    assert row["description"].startswith("line one\nline two")
    assert len(row["description"]) == len(video.description)
    assert row["hashtags"] == []


async def test_expanded_upsert_keeps_approximate_date_when_confirmed(db):
    await repo.save_indexed_videos(db, [candidate("vid00000004", published_at=None)])
    approximate = await repo.get_video(db, "vid00000004")
    assert approximate["published_approx"] is True
    assert approximate["published_at"] is None

    await repo.save_expanded_video(
        db,
        ExpandedVideo(
            video_id="vid00000004",
            title="t",
            published_at=datetime(2025, 5, 1, tzinfo=UTC),
            published_approx=False,
        ),
    )
    confirmed = await repo.get_video(db, "vid00000004")
    assert confirmed["published_approx"] is False
    assert confirmed["expanded_at"] is not None


async def test_update_index_fields_roundtrips_json_arrays(db):
    await repo.save_indexed_videos(db, [candidate("vid00000005")])
    await repo.update_index_fields(
        db,
        "vid00000005",
        lang="ja",
        hashtags=["#a", "#b"],
        chapter_titles=["Intro", "本編"],
    )
    row = await repo.get_video(db, "vid00000005")
    assert row["lang"] == "ja"
    assert row["hashtags"] == ["#a", "#b"]
    assert row["chapter_titles"] == ["Intro", "本編"]


async def test_embed_queue_claim_is_atomic_and_ordered(db):
    ids = await repo.save_indexed_videos(db, [candidate(f"vid0000001{i}") for i in range(5)])
    await repo.enqueue_embed(db, ids)

    first = await repo.claim_embed_batch(db, limit=3)
    assert len(first) == 3
    second = await repo.claim_embed_batch(db, limit=3)
    assert len(second) == 2
    assert await repo.claim_embed_batch(db, limit=3) == []

    await repo.mark_embedded(
        db,
        first[0]["video_id"],
        model="hashing",
        version=1,
        text_hash="deadbeef",
    )
    row = await repo.get_video(db, first[0]["video_id"])
    assert row["embed_model"] == "hashing"
    assert row["embed_text_hash"] == "deadbeef"


async def test_claim_embed_batch_decodes_description(db):
    ids = await repo.save_indexed_videos(db, [candidate("vid00000020")])
    await repo.save_expanded_video(
        db,
        ExpandedVideo(
            video_id="vid00000020",
            title="t",
            description="a" * 5000,
            channel_title="Chan",
        ),
    )
    await repo.enqueue_embed(db, ids)
    rows = await repo.claim_embed_batch(db)
    assert len(rows) == 1
    assert len(rows[0]["description"]) == 5000


async def test_frontier_lease_is_priority_ordered_and_leases(db):
    seed_id = await repo.create_seed(db, kind="video", value="vid00000000")
    await repo.frontier_admit(
        db, video_id="low", seed_id=seed_id, depth=1, parent_id=None, priority=0.1
    )
    await repo.frontier_admit(
        db, video_id="high", seed_id=seed_id, depth=1, parent_id=None, priority=0.9
    )

    leased = await repo.frontier_lease(db, limit=1, floor=0.05, lease_seconds=60)
    assert [item.video_id for item in leased] == ["high"]
    assert (await repo.frontier_stats(db))["by_status"] == {"leased": 1, "pending": 1}

    # Re-leasing must skip the leased row.
    again = await repo.frontier_lease(db, limit=5, floor=0.05, lease_seconds=60)
    assert [item.video_id for item in again] == ["low"]


async def test_frontier_admit_keeps_max_priority_and_ignores_done(db):
    seed_id = await repo.create_seed(db, kind="video", value="vid00000000")
    await repo.frontier_admit(
        db, video_id="v", seed_id=seed_id, depth=1, parent_id=None, priority=0.2
    )
    await repo.frontier_admit(
        db, video_id="v", seed_id=seed_id, depth=1, parent_id=None, priority=0.5
    )
    row = await db.fetchrow("SELECT priority FROM frontier WHERE video_id = 'v'")
    assert row["priority"] == pytest.approx(0.5)

    await repo.frontier_complete(db, "v")
    assert not await repo.frontier_admit(
        db, video_id="v", seed_id=seed_id, depth=1, parent_id=None, priority=0.9
    )


async def test_frontier_fail_rejects_after_max_attempts(db):
    seed_id = await repo.create_seed(db, kind="video", value="vid00000000")
    await repo.frontier_admit(
        db, video_id="bad", seed_id=seed_id, depth=1, parent_id=None, priority=0.5
    )
    statuses = [await repo.frontier_fail(db, "bad", max_attempts=2) for _ in range(3)]
    assert statuses == ["pending", "rejected", "rejected"]
    assert (await repo.frontier_stats(db))["by_status"] == {"rejected": 1}


async def test_frontier_reclaim_expired_returns_count(db):
    seed_id = await repo.create_seed(db, kind="video", value="vid00000000")
    await repo.frontier_admit(
        db, video_id="lease", seed_id=seed_id, depth=1, parent_id=None, priority=0.5
    )
    await repo.frontier_lease(db, limit=1, floor=0.0, lease_seconds=-10)
    assert await repo.frontier_reclaim_expired(db) == 1
    assert (await repo.frontier_stats(db))["pending"] == 1


async def test_channel_ratio_matches_id_or_title(db):
    seed_id = await repo.create_seed(db, kind="video", value="vid00000000")
    await repo.save_indexed_videos(
        db,
        [
            candidate("a1", channel_id="UCx", channel_title="X"),
            candidate("a2", channel_id="UCx", channel_title="X"),
            candidate("b1", channel_id=None, channel_title="Y"),
        ],
    )
    for video_id in ("a1", "a2", "b1"):
        await repo.frontier_admit(
            db, video_id=video_id, seed_id=seed_id, depth=1, parent_id=None, priority=0.5
        )

    same, total = await repo.frontier_channel_ratio(db, seed_id, "UCx", "X")
    assert (same, total) == (2, 3)

    # No id on the candidate: fall back to the channel name.
    same, total = await repo.frontier_channel_ratio(db, seed_id, None, "Y")
    assert (same, total) == (1, 3)


async def test_seed_centroid_roundtrips_as_float32(db):
    seed_id = await repo.create_seed(db, kind="video", value="vid00000000")
    vector = [0.5, -0.25, 0.125]
    await repo.update_seed_centroid(db, seed_id, vector)
    seed = await repo.get_seed(db, seed_id)
    assert seed is not None
    assert np.allclose(seed.centroid, vector, atol=1e-6)
    assert seed.weights["fit"] == 1.0


async def test_edges_ignore_mix_ids_and_duplicates(db):
    candidates = [
        candidate("edge1"),
        Candidate(video_id="mix:abc", title="Mix", source="radio"),
        candidate("edge1", source="related"),
    ]
    await repo.insert_edges(db, "parent", candidates)
    assert await repo.edge_count(db) == 1


async def test_list_seeds_counts_frontier_by_status(db):
    seed_id = await repo.create_seed(db, kind="video", value="vid00000000")
    for video_id, status in (("p1", "pending"), ("p2", "pending"), ("d1", "done")):
        await repo.frontier_admit(
            db, video_id=video_id, seed_id=seed_id, depth=0, parent_id=None, priority=0.5
        )
        if status != "pending":
            await db.execute(
                "UPDATE frontier SET status = ? WHERE video_id = ?", (status, video_id)
            )
    seeds = await repo.list_seeds(db)
    assert seeds[0]["pending"] == 2
    assert seeds[0]["done"] == 1
    assert seeds[0]["has_centroid"] is False


# --- vectors ---------------------------------------------------------------


async def test_vector_upsert_and_search_orders_by_cosine(db):
    ids = await repo.save_indexed_videos(
        db, [candidate(f"vec0000000{i}") for i in range(3)]
    )
    store = VectorStore(db, dim=8)
    await store.ensure_collection()
    await store.upsert(
        [
            (ids[0], [1, 0, 0, 0, 0, 0, 0, 0], {"lang": "en"}),
            (ids[1], [0.9, 0.1, 0, 0, 0, 0, 0, 0], {"lang": "en"}),
            (ids[2], [0, 0, 1, 0, 0, 0, 0, 0], {"lang": "de"}),
        ]
    )
    hits = await store.search([1, 0, 0, 0, 0, 0, 0, 0], limit=3)
    assert [hit[0] for hit in hits] == [ids[0], ids[1], ids[2]]
    assert hits[0][1] > hits[1][1] > 0

    filtered = await store.search([1, 0, 0, 0, 0, 0, 0, 0], limit=3, lang="de")
    assert [hit[0] for hit in filtered] == [ids[2]]


async def test_vector_search_filters_on_duration_and_shorts(db):
    ids = await repo.save_indexed_videos(
        db, [candidate(f"vec0000010{i}") for i in range(3)]
    )
    store = VectorStore(db, dim=4)
    await store.ensure_collection()
    await store.upsert(
        [
            (ids[0], [1, 0, 0, 0], {"duration_s": 30, "is_short": True}),
            (ids[1], [1, 0, 0, 0], {"duration_s": 600, "is_short": False}),
            (ids[2], [1, 0, 0, 0], {"duration_s": None, "is_short": False}),
        ]
    )
    hits = await store.search([1, 0, 0, 0], limit=5, hide_shorts=True)
    assert {hit[0] for hit in hits} == {ids[1], ids[2]}

    hits = await store.search(
        [1, 0, 0, 0], limit=5, published_after=1, published_before=2
    )
    assert hits == []


async def test_vector_upsert_overwrites_in_place(db):
    ids = await repo.save_indexed_videos(db, [candidate("vec00000200")])
    store = VectorStore(db, dim=4)
    await store.ensure_collection()
    await store.upsert([(ids[0], [1, 0, 0, 0], {})])
    await store.upsert([(ids[0], [0, 1, 0, 0], {"lang": "fr"})])

    assert (await store.stats())["vectors"] == 1
    hits = await store.search([0, 1, 0, 0], limit=1)
    assert hits[0][0] == ids[0]
    assert hits[0][1] > 0.99


async def test_vector_mirror_survives_reload(db):
    ids = await repo.save_indexed_videos(db, [candidate("vec00000300")])
    store = VectorStore(db, dim=4)
    await store.ensure_collection()
    await store.upsert([(ids[0], [0, 0, 1, 0], {"lang": "es"})])

    fresh = VectorStore(db, dim=4)
    await fresh.ensure_collection()
    hits = await fresh.search([0, 0, 1, 0], limit=1)
    assert hits[0][0] == ids[0]
    assert hits[0][2]["lang"] == "es"


def test_quantize_normalises_and_clamps():
    quantised = quantize([3.0, 4.0, 0.0])
    assert quantised.dtype == np.int8
    assert quantised.tolist() == [76, 102, 0]  # 127 * (3/5, 4/5)
    assert quantize([0.0, 0.0, 0.0]).tolist() == [0, 0, 0]


async def test_timestamps_are_epoch_and_ordered(db):
    await repo.save_indexed_videos(db, [candidate("ts1")])
    row = await repo.get_video(db, "ts1")
    assert row["first_seen_at"] > datetime(2020, 1, 1, tzinfo=UTC)
    assert row["first_seen_at"] < datetime.now(UTC) + timedelta(minutes=1)


async def test_writes_through_fetchrow_commit_to_disk(tmp_path):
    """A second connection must see rows written via INSERT ... RETURNING."""
    path = str(tmp_path / "durable.db")
    first = Database(path)
    await first.connect()
    await first.apply_schema(load_schema_sql())

    seed_id = await repo.create_seed(first, kind="video", value="vid00000000")
    assert await repo.frontier_admit(
        first, video_id="durable01", seed_id=seed_id, depth=0, parent_id=None, priority=1.0
    )
    await first.close()

    second = Database(path)
    await second.connect()
    try:
        stats = await repo.frontier_stats(second)
        assert stats["pending"] == 1
        assert stats["top_priority"] == pytest.approx(1.0)
    finally:
        await second.close()


async def test_embed_requeues_batch_when_embedding_is_cancelled(db):
    """Claiming deletes from embed_queue; a cancelled batch must go back."""
    import asyncio

    from app.config import Settings
    from app.index.embed_worker import drain_once

    store = VectorStore(db, dim=4)
    await store.ensure_collection()
    ids = await repo.save_indexed_videos(
        db, [candidate("emb0000001"), candidate("emb0000002")]
    )
    await repo.enqueue_embed(db, ids)

    class Cancelling:
        name = "canceller"
        dim = 4

        async def embed(self, texts):
            raise asyncio.CancelledError

        def embed_text_hash(self, text):
            return "h"

    with pytest.raises(asyncio.CancelledError):
        await drain_once(
            Settings(db_path=":memory:", embed_dim=4, embed_provider="hashing"),
            db,
            store,
            Cancelling(),
        )

    assert await db.fetchval("SELECT count(*) FROM embed_queue") == 2
    assert await db.fetchval("SELECT count(*) FROM vectors") == 0
    row = await repo.get_video(db, "emb0000001")
    assert row["embed_model"] is None


async def test_frontier_release_returns_only_own_leases(db):
    seed_id = await repo.create_seed(db, kind="video", value="vid00000000")
    for video_id in ("rel1", "rel2", "rel3"):
        await repo.frontier_admit(
            db, video_id=video_id, seed_id=seed_id, depth=0, parent_id=None, priority=0.9
        )
    leased = await repo.frontier_lease(db, limit=3, floor=0.0, lease_seconds=90)
    assert {item.video_id for item in leased} == {"rel1", "rel2", "rel3"}
    await repo.frontier_complete(db, "rel3")

    released = await repo.frontier_release(db, ["rel1", "rel2", "rel3"])
    assert released == 2

    stats = await repo.frontier_stats(db)
    assert stats["by_status"] == {"pending": 2, "done": 1}


async def test_crawl_does_not_close_a_shared_router(db):
    """The API reuses one extractor router across jobs; crawl must not close it."""
    from app.config import Settings
    from app.crawler.scheduler import crawl
    from app.index.embedder import HashingEmbedder

    class FakeRouter:
        closed = False

        async def expand(self, video_id):  # pragma: no cover - frontier empty
            raise AssertionError("no frontier rows to expand")

        async def close(self):
            FakeRouter.closed = True

    store = VectorStore(db, dim=8)
    await store.ensure_collection()
    router = FakeRouter()
    result = await crawl(
        Settings(db_path=":memory:"),
        db,
        store,
        HashingEmbedder(dim=8),
        router,
        max_pages=1,
    )
    assert result["pages"] == 0
    assert router.closed is False
