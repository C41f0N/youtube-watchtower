"""HTTP surface: one process serves /api and the built SPA."""

from __future__ import annotations

import pytest
from fastapi.testclient import TestClient

from app.config import get_settings
from app.db import Database
from app.logging import load_schema_sql


@pytest.fixture
def client(tmp_path, monkeypatch):
    monkeypatch.setenv("WATCHTOWER_DB_PATH", str(tmp_path / "api.db"))
    monkeypatch.setenv("WATCHTOWER_EMBED_PROVIDER", "hashing")
    monkeypatch.setenv("WATCHTOWER_EMBED_DIM", "64")
    monkeypatch.setenv("WATCHTOWER_RERANK_PROVIDER", "none")
    get_settings.cache_clear()

    async def init() -> None:
        db = Database(str(tmp_path / "api.db"))
        await db.connect()
        await db.apply_schema(load_schema_sql())
        await db.close()

    import asyncio

    asyncio.run(init())

    from app.api.main import create_app

    app = create_app()
    with TestClient(app) as test_client:
        yield test_client
    get_settings.cache_clear()


def test_health_reports_sqlite_and_inline_vectors(client):
    body = client.get("/api/health").json()
    assert body["ok"] is True
    assert body["db"]["engine"] == "sqlite"
    assert body["index"]["engine"] == "sqlite-int8"
    assert body["index"]["vectors"] == 0


def test_seed_video_then_search_roundtrip(client):
    created = client.post(
        "/api/seeds", json={"kind": "video", "value": "dQw4w9WgXcQ"}
    )
    assert created.status_code == 200
    assert created.json()["admitted"] == 1

    stats = client.get("/api/stats").json()
    assert stats["frontier"]["pending"] == 1
    assert stats["seeds"][0]["value"] == "dQw4w9WgXcQ"

    # Index one row directly (the crawler itself needs the network).
    from app import repo

    async def add():
        db = Database(get_settings().db_path)
        await db.connect()
        await repo.save_indexed_videos(
            db,
            [repo.Candidate(video_id="v1", title="Rick Astley - Never Gonna Give You Up")],
        )
        await db.close()

    import asyncio

    asyncio.run(add())

    # Lexical matches work immediately; only the dense side waits for the
    # embedding worker. A title-only record is searchable by exact terms.
    hit = client.post("/api/search", json={"q": "rick astley"}).json()
    assert hit["count"] == 1
    result = hit["results"][0]
    assert result["trigram_score"] > 0.0
    assert result["dense_score"] == 0.0


def test_unknown_api_path_is_404_not_the_spa(client):
    assert client.get("/api/does-not-exist").status_code == 404


def test_frontend_entrypoint_is_served(client):
    response = client.get("/")
    assert response.status_code == 200
    assert response.headers["content-type"].startswith("text/html")


def test_embed_job_runs_and_is_recorded(client):
    response = client.post("/api/jobs/embed?batches=1")
    assert response.status_code == 200
    assert response.json()["name"] == "embed"

    import time

    deadline = time.time() + 2.0
    snapshot = client.get("/api/jobs").json()
    while snapshot["busy"] and time.time() < deadline:
        time.sleep(0.02)
        snapshot = client.get("/api/jobs").json()
    assert snapshot["busy"] is False
    assert snapshot["last"]["name"] == "embed"


def test_cancel_when_idle_is_a_noop(client):
    response = client.post("/api/jobs/cancel")
    assert response.status_code == 200
    body = response.json()
    assert body["cancelled"] is False
    assert body["busy"] is False


def test_different_jobs_run_concurrently_and_same_name_is_rejected():
    """Jobs are keyed by name: crawl + embed overlap, a second crawl is a 409."""
    import asyncio

    from app.api.jobs import JobRunner

    async def scenario():
        runner = JobRunner()
        crawl_gate = asyncio.Event()
        embed_gate = asyncio.Event()

        async def slow(gate, name):
            await gate.wait()
            return {"name": name}

        crawl = runner.start("crawl", lambda: slow(crawl_gate, "crawl"))
        embed = runner.start("embed", lambda: slow(embed_gate, "embed"))
        assert runner.busy
        assert {job["name"] for job in runner.snapshot()["active"]} == {
            "crawl",
            "embed",
        }
        with pytest.raises(RuntimeError, match="job already running: crawl"):
            runner.start("crawl", lambda: slow(crawl_gate, "crawl"))

        crawl_gate.set()
        await runner._tasks["crawl"]
        assert crawl.status == "done"
        assert runner.is_running("crawl") is False
        assert runner.is_running("embed") is True
        assert runner.busy is True

        # The same kind can be started again once its previous run finished.
        second = runner.start("crawl", lambda: slow(embed_gate, "crawl-2"))
        embed_task = runner._tasks["embed"]
        second_task = runner._tasks["crawl"]
        embed_gate.set()
        await embed_task
        await second_task
        assert embed.status == "done"
        assert second.status == "done"
        assert runner.busy is False

    asyncio.run(scenario())


def test_cancel_stops_running_job_and_records_cancelled():
    import asyncio

    from app.api.jobs import JobRunner

    async def scenario():
        runner = JobRunner()
        started = asyncio.Event()

        async def forever():
            started.set()
            await asyncio.sleep(3600)

        job = runner.start("crawl", forever, {"pages": 500})
        await started.wait()
        assert runner.busy

        assert await runner.cancel() is True
        assert job.status == "cancelled"
        assert runner.busy is False
        assert runner.snapshot()["last"]["status"] == "cancelled"

        # Nothing to cancel the second time, and the runner is free again.
        assert await runner.cancel() is False
        job2 = runner.start("embed", forever)
        assert job2.status == "running"
        await runner.shutdown()

    asyncio.run(scenario())


def test_cancel_by_name_leaves_other_jobs_running():
    import asyncio

    from app.api.jobs import JobRunner

    async def scenario():
        runner = JobRunner()
        crawl_started = asyncio.Event()
        embed_started = asyncio.Event()

        async def forever(event: asyncio.Event):
            event.set()
            await asyncio.sleep(3600)

        crawl = runner.start("crawl", lambda: forever(crawl_started))
        embed = runner.start("embed", lambda: forever(embed_started))
        await crawl_started.wait()
        await embed_started.wait()

        assert await runner.cancel("embed") is True
        assert embed.status == "cancelled"
        assert crawl.status == "running"
        assert runner.is_running("crawl") is True
        assert runner.is_running("embed") is False
        assert runner.snapshot()["last"]["name"] == "embed"

        # An unknown or already-stopped name is a no-op.
        assert await runner.cancel("refresh") is False
        assert await runner.cancel("embed") is False
        assert runner.is_running("crawl") is True

        await runner.shutdown()
        assert crawl.status == "cancelled"
        assert runner.busy is False

    asyncio.run(scenario())


def test_video_detail_returns_description_and_upload_date(client):
    """The detail view reads the full stored row, incl. decompressed description."""
    from app import repo
    from app.config import get_settings
    from app.db import Database
    from app.storage import compress_text

    async def add():
        db = Database(get_settings().db_path)
        await db.connect()
        await repo.save_indexed_videos(
            db,
            [repo.Candidate(video_id="dQw4w9WgXcQ", title="Rick Astley - Never Gonna Give You Up")],
        )
        await db.execute(
            """
            UPDATE videos
            SET description = ?, published_at = ?, published_approx = 0,
                channel_title = ?, view_count = ?
            WHERE video_id = ?
            """,
            (
                compress_text("Line one\nLine two"),
                1256428800,
                "Rick Astley",
                1000,
                "dQw4w9WgXcQ",
            ),
        )
        await db.close()

    import asyncio

    asyncio.run(add())

    response = client.get("/api/videos/dQw4w9WgXcQ")
    assert response.status_code == 200
    body = response.json()
    assert body["description"] == "Line one\nLine two"
    assert body["published_at"].startswith("2009-10-25")
    assert body["published_approx"] is False
    assert body["channel_title"] == "Rick Astley"
    assert body["view_count"] == 1000

    assert client.get("/api/videos/missing").status_code == 404


def test_channel_only_rejected_for_video_seed(client):
    response = client.post(
        "/api/seeds",
        json={"kind": "video", "value": "dQw4w9WgXcQ", "channel_only": True},
    )
    assert response.status_code == 400
    assert "channel_only" in response.json()["detail"]


def test_crawl_job_accepts_indefinite_and_reports_progress(client):
    import time

    bad = client.post("/api/jobs/crawl?pages=-1")
    assert bad.status_code == 422

    started = client.post("/api/jobs/crawl?pages=0").json()
    assert started["name"] == "crawl"
    assert started["params"] == {"pages": 0, "indefinite": True}

    deadline = time.time() + 3.0
    snapshot = client.get("/api/jobs").json()
    while time.time() < deadline:
        progress = (snapshot.get("current") or {}).get("progress") or {}
        if progress.get("indefinite") is True:
            break
        time.sleep(0.02)
        snapshot = client.get("/api/jobs").json()
    progress = snapshot["current"]["progress"]
    assert progress["indefinite"] is True
    assert progress["target_pages"] is None
    assert progress["pages"] == 0
    assert progress["eta_s"] is None

    cancelled = client.post("/api/jobs/cancel").json()
    assert cancelled["cancelled"] is True
    assert cancelled["last"]["status"] == "cancelled"
    assert cancelled["last"]["progress"]["indefinite"] is True


def test_crawl_and_embed_run_side_by_side_via_api(client):
    """An embed job starts while a crawl is running; only a duplicate name is 409."""
    crawl = client.post("/api/jobs/crawl?pages=0")
    assert crawl.status_code == 200

    embed = client.post("/api/jobs/embed?batches=1")
    assert embed.status_code == 200
    assert embed.json()["name"] == "embed"

    again = client.post("/api/jobs/crawl?pages=0")
    assert again.status_code == 409

    snapshot = client.get("/api/jobs").json()
    assert snapshot["busy"] is True
    assert any(job["name"] == "crawl" for job in snapshot["active"])

    stopped = client.post("/api/jobs/cancel?name=crawl").json()
    assert stopped["cancelled"] is True
    assert stopped["jobs"]["crawl"]["running"] is None
    assert stopped["jobs"]["crawl"]["last"]["status"] == "cancelled"
    assert all(job["name"] != "crawl" for job in stopped["active"])


def test_fixed_crawl_job_reports_target_progress(client):
    response = client.post("/api/jobs/crawl?pages=2")
    assert response.status_code == 200

    import time

    deadline = time.time() + 2.0
    snapshot = client.get("/api/jobs").json()
    while snapshot["busy"] and time.time() < deadline:
        time.sleep(0.02)
        snapshot = client.get("/api/jobs").json()
    assert snapshot["busy"] is False
    last = snapshot["last"]
    assert last["name"] == "crawl"
    assert last["result"]["pages"] == 0
    assert last["progress"]["target_pages"] == 2
    assert last["progress"]["indefinite"] is False


def test_search_and_detail_enqueue_missing_upload_dates(client, monkeypatch):
    from app import repo
    from app.config import get_settings
    from app.db import Database
    from app.index.date_fill import DateFiller

    async def add():
        db = Database(get_settings().db_path)
        await db.connect()
        await repo.save_expanded_video(
            db,
            repo.ExpandedVideo(
                video_id="lazyfill0001",
                title="Zebra upload date missing",
                description="needs lazy date",
            ),
        )
        await db.close()

    import asyncio

    asyncio.run(add())

    queued: list[str] = []

    def fake_enqueue(self, video_ids):
        queued.extend(video_ids)
        return len(video_ids)

    monkeypatch.setattr(DateFiller, "enqueue", fake_enqueue)

    search = client.post("/api/search", json={"q": "zebra upload"}).json()
    assert search["count"] == 1
    assert search["results"][0]["published_at"] is None
    assert "lazyfill0001" in queued

    queued.clear()
    detail = client.get("/api/videos/lazyfill0001")
    assert detail.status_code == 200
    assert detail.json()["published_at"] is None
    assert queued == ["lazyfill0001"]

    # Dated rows never trigger date fill.
    queued.clear()
    from datetime import UTC, datetime

    async def set_date():
        db = Database(get_settings().db_path)
        await db.connect()
        from app import repo as repo_mod

        await repo_mod.set_video_published_at_if_missing(
            db, "lazyfill0001", datetime(2025, 2, 1, tzinfo=UTC)
        )
        await db.close()

    asyncio.run(set_date())
    client.get("/api/videos/lazyfill0001")
    assert queued == []


def test_graph_endpoint_returns_seeds_nodes_edges_and_links(client):
    assert client.get("/api/graph").json()["stats"]["videos"] == 0

    from app.config import get_settings
    from app.db import Database

    async def add():
        db = Database(get_settings().db_path)
        await db.connect()
        await db.execute(
            "INSERT INTO seeds (id, kind, value, status, created_at) VALUES (?, ?, ?, 'active', 1)",
            ("seed-1", "video", "g1"),
        )
        await db.execute(
            """
            INSERT INTO videos (
                video_id, url, title, channel_title, first_seen_at
            ) VALUES ('g1', 'https://www.youtube.com/watch?v=g1', 'Graph root',
                      'Graph Channel', 1)
            """
        )
        await db.execute(
            """
            INSERT INTO frontier (video_id, seed_id, depth, priority, status, created_at)
            VALUES ('g1', 'seed-1', 0, 1.0, 'done', 1)
            """
        )
        await db.close()

    import asyncio

    asyncio.run(add())
    body = client.get("/api/graph").json()
    assert body["stats"] == {"videos": 1, "edges": 0, "channels": 1, "seeds": 1}
    assert body["seeds"][0]["roots"] == ["g1"]
    assert body["nodes"][0]["state"] == "expanded"
    assert body["nodes"][0]["channel_key"] == "title:Graph Channel"
    assert body["seed_links"] == []


def test_refresh_all_option_is_wired_in_cli_and_api(client, monkeypatch):
    from app.cli import build_parser

    args = build_parser().parse_args(["refresh", "--all"])
    assert args.all_channels is True

    calls = []

    async def fake_refresh(settings, db, store, embedder, **kwargs):
        calls.append(kwargs)
        return {"channels": 1, "new": 0, "all_channels": kwargs["all_channels"]}

    monkeypatch.setattr("app.refresh.refresh_once", fake_refresh)
    response = client.post("/api/jobs/refresh?all=true")
    assert response.status_code == 200
    assert response.json()["params"] == {"limit": None, "all_channels": True}

    import time

    deadline = time.time() + 2.0
    snapshot = client.get("/api/jobs").json()
    while snapshot["busy"] and time.time() < deadline:
        time.sleep(0.02)
        snapshot = client.get("/api/jobs").json()
    assert calls and calls[0]["all_channels"] is True
    assert calls[0]["limit"] is None
