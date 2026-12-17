"""Graph projection: roots, states, channel fallback, convergence."""

from __future__ import annotations

import pytest

from app.db import Database
from app.graph import build_graph
from app.logging import load_schema_sql


@pytest.fixture
async def db():
    database = Database(":memory:")
    await database.connect()
    await database.apply_schema(load_schema_sql())
    yield database
    await database.close()


async def _seed_fixture(db: Database) -> None:
    await db.executemany(
        "INSERT INTO channels (channel_id, name, created_at) VALUES (?, ?, ?)",
        [("c1", "Channel One", 1), ("c2", "Channel Two", 2)],
    )
    await db.executemany(
        """
        INSERT INTO seeds (id, kind, value, status, created_at)
        VALUES (?, ?, ?, 'active', ?)
        """,
        [
            ("seed-a", "video", "root1", 10),
            ("seed-b", "channel", "https://www.youtube.com/channel/c2", 20),
            ("seed-c", "channel", "@empty", 30),
        ],
    )
    await db.executemany(
        """
        INSERT INTO videos (
            video_id, url, title, description, channel_id, channel_title,
            published_at, duration_s, lang, is_short, indexed_at, first_seen_at
        )
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        """,
        [
            (
                "root1",
                "https://www.youtube.com/watch?v=root1",
                "Seed video",
                b"secret description should never reach the graph",
                "c1",
                "Channel One",
                1_600_000_000,
                120,
                "en",
                0,
                1,
                1,
            ),
            (
                "r2",
                "https://www.youtube.com/watch?v=r2",
                "Second root",
                None,
                "c2",
                "Channel Two",
                None,
                60,
                "pt",
                0,
                1,
                1,
            ),
            (
                "v2",
                "https://www.youtube.com/watch?v=v2",
                "Shared video",
                None,
                "c2",
                None,
                None,
                30,
                "en",
                1,
                1,
                1,
            ),
            (
                "v3",
                "https://www.youtube.com/watch?v=v3",
                "Title-only channel",
                None,
                None,
                "Lone Creator",
                None,
                None,
                "en",
                0,
                None,
                1,
            ),
            (
                "rej1",
                "https://www.youtube.com/watch?v=rej1",
                "Rejected video",
                None,
                "c1",
                "Channel One",
                None,
                None,
                "en",
                0,
                None,
                1,
            ),
        ],
    )
    await db.executemany(
        """
        INSERT INTO frontier (
            video_id, seed_id, depth, parent_id, priority, status, created_at
        )
        VALUES (?, ?, ?, ?, 1.0, ?, 1)
        """,
        [
            ("root1", "seed-a", 0, None, "done"),
            ("r2", "seed-b", 0, None, "done"),
            ("v2", "seed-a", 1, "root1", "pending"),
            ("rej1", "seed-a", 1, "root1", "rejected"),
        ],
    )
    await db.executemany(
        """
        INSERT INTO edges (parent_id, child_id, source, weight, created_at)
        VALUES (?, ?, 'related', 1.0, 1)
        """,
        [
            ("root1", "v2"),
            ("root1", "v3"),
            ("root1", "rej1"),
            ("r2", "v2"),
        ],
    )


async def test_graph_nodes_states_roots_and_channel_fallback(db):
    await _seed_fixture(db)
    graph = await build_graph(db)

    assert graph["stats"] == {
        "videos": 5,
        "edges": 4,
        "channels": 3,
        "seeds": 3,
    }
    seeds = {seed["id"]: seed for seed in graph["seeds"]}
    assert seeds["seed-a"]["label"] == "Seed video"
    assert seeds["seed-a"]["roots"] == ["root1"]
    assert seeds["seed-b"]["label"] == "Channel Two"
    assert seeds["seed-b"]["roots"] == ["r2"]
    assert seeds["seed-c"]["label"] == "@empty"
    assert seeds["seed-c"]["roots"] == []

    nodes = {node["id"]: node for node in graph["nodes"]}
    assert nodes["root1"]["state"] == "expanded"
    assert nodes["v2"]["state"] == "queued"
    assert nodes["rej1"]["state"] == "rejected"
    assert nodes["v3"]["state"] == "untracked"
    assert nodes["v3"]["seed_id"] is None
    assert nodes["v3"]["depth"] is None
    assert nodes["v3"]["channel_key"] == "title:Lone Creator"
    assert nodes["v2"]["channel_key"] == "c2"
    assert nodes["v2"]["channel_title"] == "Channel Two"
    assert nodes["root1"]["published_at"].startswith("2020-09-13")
    assert "description" not in nodes["root1"]
    assert "secret description" not in str(graph)


async def test_graph_seed_convergence_is_reachability_intersection(db):
    await _seed_fixture(db)
    graph = await build_graph(db)

    nodes = {node["id"]: node for node in graph["nodes"]}
    assert nodes["v2"]["reach_seed_ids"] == ["seed-a", "seed-b"]
    assert nodes["root1"]["reach_seed_ids"] == ["seed-a"]
    assert nodes["r2"]["reach_seed_ids"] == ["seed-b"]
    assert nodes["v3"]["reach_seed_ids"] == ["seed-a"]

    assert [(link["a"], link["b"], link["shared"]) for link in graph["seed_links"]] == [
        ("seed-a", "seed-b", 1)
    ]


async def test_graph_filters_orphan_edges_outside_videos(db):
    await _seed_fixture(db)
    await db.execute(
        """
        INSERT INTO edges (parent_id, child_id, source, weight, created_at)
        VALUES ('root1', 'missing-video', 'related', 1.0, 1)
        """
    )
    graph = await build_graph(db)
    assert graph["stats"]["edges"] == 4
    assert all(edge["to"] != "missing-video" for edge in graph["edges"])
