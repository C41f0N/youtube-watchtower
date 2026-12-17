"""Read-only graph projection for the UI.

The graph view shows everything the crawler has traversed from its seeds:
videos, the recommendation edges between them, and synthetic links from each
seed to its root videos (frontier rows without a parent). The database stores
one owner seed per video in `frontier`, so convergence is derived: a video is
shared by two seeds when both can reach it from their own roots along directed
recommendation edges.

No descriptions or vectors are read here. Output is already shaped for the
frontend graph model (channel key fallback, normalised crawl state, ISO dates).
"""

from __future__ import annotations

import re
from collections import defaultdict, deque
from datetime import UTC, datetime
from typing import Any

from app.db import Database

_CHANNEL_URL_RE = re.compile(r"/channel/([A-Za-z0-9_-]+)")

_STATE_BY_STATUS = {
    "done": "expanded",
    "pending": "queued",
    "leased": "queued",
    "rejected": "rejected",
}


def _iso_timestamp(value: Any) -> str | None:
    if value is None:
        return None
    return datetime.fromtimestamp(int(value), tz=UTC).isoformat()


def _channel_key(channel_id: str | None, channel_title: str | None) -> str:
    if channel_id and channel_id.strip():
        return channel_id.strip()
    title = (channel_title or "").strip()
    return f"title:{title}" if title else "unknown"


def _seed_channel_id(value: str) -> str | None:
    value = value.strip()
    match = _CHANNEL_URL_RE.search(value)
    if match:
        return match.group(1)
    if value.startswith("UC") and 8 <= len(value) <= 64 and "/" not in value:
        return value
    return None


def _seed_label(
    seed: dict[str, Any],
    *,
    video_titles: dict[str, str],
    channel_names: dict[str, str],
) -> str:
    value = str(seed["value"])
    if seed["kind"] == "video":
        return video_titles.get(value) or value
    channel_id = _seed_channel_id(value)
    if channel_id:
        return channel_names.get(channel_id) or channel_id
    return value


async def build_graph(db: Database) -> dict[str, Any]:
    """Build the complete traversed-graph payload for one request."""
    seed_rows = await db.fetch(
        """
        SELECT id, kind, value, status, channel_only
        FROM seeds
        ORDER BY created_at ASC, id ASC
        """
    )
    video_rows = await db.fetch(
        """
        SELECT v.video_id, v.title, v.channel_id, v.channel_title,
               v.published_at, v.duration_s, v.lang, v.is_short,
               f.seed_id, f.depth, f.status AS frontier_status
        FROM videos v
        LEFT JOIN frontier f ON f.video_id = v.video_id
        ORDER BY v.video_id
        """
    )
    edge_rows = await db.fetch(
        """
        SELECT parent_id, child_id, source, weight
        FROM edges
        ORDER BY parent_id, child_id, source
        """
    )
    channel_rows = await db.fetch("SELECT channel_id, name FROM channels")

    channel_names: dict[str, str] = {}
    for row in channel_rows:
        name = (row["name"] or "").strip()
        if row["channel_id"] and name:
            channel_names[row["channel_id"]] = name
    for row in video_rows:
        channel_id = row["channel_id"]
        title = (row["channel_title"] or "").strip()
        if channel_id and title and channel_id not in channel_names:
            channel_names[channel_id] = title

    video_titles = {row["video_id"]: row["title"] for row in video_rows}
    seeds = [
        {
            "id": row["id"],
            "kind": row["kind"],
            "value": row["value"],
            "label": _seed_label(
                dict(row), video_titles=video_titles, channel_names=channel_names
            ),
            "status": row["status"],
            "channel_only": bool(row["channel_only"]),
            "roots": [],
        }
        for row in seed_rows
    ]
    seed_by_id = {seed["id"]: seed for seed in seeds}
    seed_order = {seed["id"]: index for index, seed in enumerate(seeds)}

    root_rows = await db.fetch(
        """
        SELECT seed_id, video_id
        FROM frontier
        WHERE parent_id IS NULL
        ORDER BY seed_id, depth, video_id
        """
    )
    node_ids = {row["video_id"] for row in video_rows}
    for row in root_rows:
        seed = seed_by_id.get(row["seed_id"])
        if seed is not None and row["video_id"] in node_ids:
            seed["roots"].append(row["video_id"])

    adjacency: dict[str, list[str]] = defaultdict(list)
    edges: list[dict[str, Any]] = []
    for row in edge_rows:
        parent_id, child_id = row["parent_id"], row["child_id"]
        if parent_id not in node_ids or child_id not in node_ids:
            continue
        edges.append(
            {
                "from": parent_id,
                "to": child_id,
                "source": row["source"],
                "weight": float(row["weight"]),
            }
        )
        adjacency[parent_id].append(child_id)

    # Reachability from each seed's roots over directed recommendation edges.
    # Current graphs are a few thousand nodes and a handful of seeds, so a
    # plain BFS per seed is far cheaper than maintaining a closure table.
    reach_by_seed: dict[str, set[str]] = {}
    for seed in seeds:
        reached: set[str] = set()
        queue: deque[str] = deque()
        for video_id in seed["roots"]:
            if video_id not in reached:
                reached.add(video_id)
                queue.append(video_id)
        while queue:
            current = queue.popleft()
            for child_id in adjacency.get(current, ()):
                if child_id not in reached:
                    reached.add(child_id)
                    queue.append(child_id)
        reach_by_seed[seed["id"]] = reached

    reachable_by: dict[str, list[str]] = defaultdict(list)
    for seed in seeds:
        for video_id in reach_by_seed[seed["id"]]:
            reachable_by[video_id].append(seed["id"])

    seed_links: list[dict[str, Any]] = []
    for index, first in enumerate(seeds):
        first_reach = reach_by_seed[first["id"]]
        for second in seeds[index + 1 :]:
            shared = len(first_reach & reach_by_seed[second["id"]])
            if shared:
                seed_links.append(
                    {"a": first["id"], "b": second["id"], "shared": shared}
                )

    nodes: list[dict[str, Any]] = []
    channel_keys: set[str] = set()
    for row in video_rows:
        video_id = row["video_id"]
        channel_id = row["channel_id"]
        channel_title = (row["channel_title"] or "").strip() or channel_names.get(
            channel_id or "", ""
        )
        key = _channel_key(channel_id, channel_title)
        channel_keys.add(key)
        frontier_status = row["frontier_status"]
        state = _STATE_BY_STATUS.get(frontier_status or "", "untracked")
        reach_ids = sorted(
            reachable_by.get(video_id, ()), key=lambda seed_id: seed_order[seed_id]
        )
        nodes.append(
            {
                "id": video_id,
                "title": row["title"],
                "channel_key": key,
                "channel_id": channel_id,
                "channel_title": channel_title or "unknown channel",
                "published_at": _iso_timestamp(row["published_at"]),
                "duration_s": row["duration_s"],
                "lang": row["lang"],
                "is_short": bool(row["is_short"]),
                "seed_id": row["seed_id"],
                "state": state,
                "depth": row["depth"],
                "reach_seed_ids": reach_ids,
            }
        )

    return {
        "stats": {
            "videos": len(nodes),
            "edges": len(edges),
            "channels": len(channel_keys),
            "seeds": len(seeds),
        },
        "seeds": seeds,
        "nodes": nodes,
        "edges": edges,
        "seed_links": seed_links,
    }


__all__ = ["build_graph"]
