"""All SQL lives here. Every function takes the `Database` wrapper.

SQLite rules this module follows:

  * `?` placeholders, JSON text for arrays/objects, epoch ints for time
  * `json_each(?)` replaces `ANY($1::text[])`
  * `max(a, b)` is the scalar two-argument max, not the aggregate
  * rows are decoded on the way out (`decode_row`) so callers see datetimes,
    lists and bools instead of SQLite's storage types
"""

from __future__ import annotations

import logging
import uuid
from collections.abc import Sequence
from datetime import datetime
from typing import Any

from app.db import Database
from app.models import Candidate, ExpandedVideo, FrontierItem, SeedRecord
from app.storage import (
    compress_text,
    decode_json_list,
    decode_json_object,
    decode_vector,
    decompress_text,
    encode_json,
    encode_vector,
    from_ts,
    now_ts,
    to_ts,
)

log = logging.getLogger(__name__)

DEFAULT_WEIGHTS: dict[str, float] = {
    "fit": 1.0,
    "parent": 0.5,
    "channel": 0.3,
    "fresh": 0.2,
    "pop": 0.1,
    "dup": 0.8,
    "depth": 0.15,
    "tau_days": 365.0,
}

_TS_KEYS = {
    "created_at",
    "first_seen_at",
    "indexed_at",
    "expanded_at",
    "published_at",
    "last_rss_poll",
    "rss_cursor",
    "lease_until",
    "enqueued_at",
}
_BOOL_KEYS = {
    "is_short",
    "published_approx",
    "backfilled",
    "has_centroid",
    "channel_only",
}


def decode_row(row: Any) -> dict | None:
    if row is None:
        return None
    out: dict[str, Any] = {}
    # sqlite3.Row iterates values, so `.keys()` is required here.
    for key in row.keys():  # noqa: SIM118
        value = row[key]
        if key in _TS_KEYS:
            out[key] = from_ts(value)
        elif key in _BOOL_KEYS:
            out[key] = bool(value)
        elif key == "hashtags" or key == "chapter_titles":
            out[key] = decode_json_list(value)
        elif key == "weights":
            out[key] = decode_json_object(value)
        elif key == "centroid":
            out[key] = decode_vector(value)
        elif key == "description":
            out[key] = decompress_text(value)
        else:
            out[key] = value
    return out


def decode_rows(rows: Sequence[Any]) -> list[dict]:
    return [decoded for row in rows if (decoded := decode_row(row)) is not None]


def _placeholders(count: int) -> str:
    return ", ".join("?" for _ in range(count))


def _id_list(ids: Sequence[str]) -> str:
    """JSON array literal for `IN (SELECT value FROM json_each(?))`."""
    return encode_json(list(ids))


# --- channels ---------------------------------------------------------------

async def upsert_channel(
    db: Database, channel_id: str | None, name: str | None
) -> None:
    if not channel_id:
        return
    await db.execute(
        """
        INSERT INTO channels (channel_id, name, created_at)
        VALUES (?, ?, ?)
        ON CONFLICT (channel_id) DO UPDATE
        SET name = COALESCE(excluded.name, channels.name)
        """,
        (channel_id, name, now_ts()),
    )


async def get_channels_for_refresh(
    db: Database,
    *,
    limit: int | None = 100,
    stale_minutes: int = 15,
    all_channels: bool = False,
) -> list[dict]:
    cutoff = now_ts() - stale_minutes * 60
    conditions = ["channel_id IS NOT NULL"]
    args: list = []
    if not all_channels:
        conditions.append("(last_rss_poll IS NULL OR last_rss_poll < ?)")
        args.append(cutoff)
    sql = f"""
        SELECT channel_id, name, rss_cursor, last_rss_poll
        FROM channels
        WHERE {' AND '.join(conditions)}
        ORDER BY last_rss_poll IS NOT NULL, last_rss_poll ASC
    """
    if limit is not None:
        sql += " LIMIT ?"
        args.append(limit)
    rows = await db.fetch(sql, tuple(args))
    return decode_rows(rows)


async def mark_channel_polled(
    db: Database, channel_id: str, cursor: datetime | None
) -> None:
    await db.execute(
        """
        UPDATE channels
        SET last_rss_poll = ?,
            rss_cursor = max(COALESCE(rss_cursor, 0), COALESCE(?, 0))
        WHERE channel_id = ?
        """,
        (now_ts(), to_ts(cursor), channel_id),
    )


async def mark_channel_backfilled(db: Database, channel_id: str) -> None:
    await db.execute(
        "UPDATE channels SET backfilled = 1 WHERE channel_id = ?", (channel_id,)
    )


# --- videos -----------------------------------------------------------------

async def save_indexed_video(
    db: Database,
    *,
    video_id: str,
    title: str,
    url: str,
    channel_id: str | None = None,
    channel_title: str | None = None,
    published_at: datetime | None = None,
    published_approx: bool = True,
    duration_s: int | None = None,
    view_count: int | None = None,
    is_short: bool = False,
    extracted_by: str = "innertube",
) -> bool:
    """Insert a title-only record. Returns True if it was new."""
    await upsert_channel(db, channel_id, channel_title)
    row = await db.fetchrow(
        """
        INSERT INTO videos (
            video_id, url, title, channel_id, channel_title, published_at,
            published_approx, duration_s, view_count, is_short, extracted_by,
            indexed_at, first_seen_at
        )
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        ON CONFLICT (video_id) DO NOTHING
        RETURNING video_id
        """,
        (
            video_id,
            url,
            title,
            channel_id,
            channel_title,
            to_ts(published_at),
            int(published_approx),
            duration_s,
            view_count,
            int(is_short),
            extracted_by,
            now_ts(),
            now_ts(),
        ),
    )
    return row is not None


async def save_indexed_videos(
    db: Database, candidates: Sequence[Candidate], *, extracted_by: str = "innertube"
) -> list[str]:
    """Bulk title-only insert. Returns the ids that were actually new."""
    if not candidates:
        return []

    channels: dict[str, str | None] = {}
    for candidate in candidates:
        if candidate.channel_id and candidate.channel_id not in channels:
            channels[candidate.channel_id] = candidate.channel_title

    now = now_ts()
    async with db.transaction() as conn:
        if channels:
            await conn.executemany(
                """
                INSERT INTO channels (channel_id, name, created_at)
                VALUES (?, ?, ?)
                ON CONFLICT (channel_id) DO UPDATE
                SET name = COALESCE(excluded.name, channels.name)
                """,
                [(channel_id, name, now) for channel_id, name in channels.items()],
            )

        ids = [c.video_id for c in candidates]
        cursor = await conn.execute(
            "SELECT video_id FROM videos WHERE video_id IN (SELECT value FROM json_each(?))",
            (_id_list(ids),),
        )
        existing = {row[0] for row in await cursor.fetchall()}
        await cursor.close()

        new_rows = [
            (
                c.video_id,
                c.url,
                c.title,
                c.channel_id,
                c.channel_title,
                to_ts(c.published_at),
                int(c.published_approx),
                c.duration_s,
                c.view_count,
                int(c.is_short),
                extracted_by,
                now,
                now,
            )
            for c in candidates
            if c.video_id not in existing
        ]
        if new_rows:
            await conn.executemany(
                """
                INSERT INTO videos (
                    video_id, url, title, channel_id, channel_title, published_at,
                    published_approx, duration_s, view_count, is_short,
                    extracted_by, indexed_at, first_seen_at
                )
                VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                ON CONFLICT (video_id) DO NOTHING
                """,
                new_rows,
            )
    return [c.video_id for c in candidates if c.video_id not in existing]


async def save_expanded_video(db: Database, video: ExpandedVideo) -> None:
    now = now_ts()
    await db.execute(
        """
        INSERT INTO videos (
            video_id, url, title, description, channel_id, channel_title,
            published_at, published_approx, duration_s, view_count, is_short,
            extracted_by, indexed_at, expanded_at, first_seen_at
        )
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        ON CONFLICT (video_id) DO UPDATE SET
            title            = excluded.title,
            description      = COALESCE(excluded.description, videos.description),
            channel_id       = COALESCE(excluded.channel_id, videos.channel_id),
            channel_title    = COALESCE(excluded.channel_title, videos.channel_title),
            published_at     = COALESCE(excluded.published_at, videos.published_at),
            published_approx = CASE
                                 WHEN excluded.published_approx = 1
                                 THEN videos.published_approx
                                 ELSE 0
                               END,
            duration_s       = COALESCE(excluded.duration_s, videos.duration_s),
            view_count       = COALESCE(excluded.view_count, videos.view_count),
            is_short         = videos.is_short OR excluded.is_short,
            extracted_by     = excluded.extracted_by,
            indexed_at       = COALESCE(videos.indexed_at, excluded.indexed_at),
            expanded_at      = excluded.expanded_at
        """,
        (
            video.video_id,
            video.url,
            video.title,
            compress_text(video.description),
            video.channel_id,
            video.channel_title,
            to_ts(video.published_at),
            int(video.published_approx),
            video.duration_s,
            video.view_count,
            int(video.is_short),
            video.extracted_by,
            now,
            now,
            now,
        ),
    )


async def update_index_fields(
    db: Database,
    video_id: str,
    *,
    lang: str | None,
    hashtags: Sequence[str],
    chapter_titles: Sequence[str],
    indexed_text: str | None = None,
) -> None:
    await db.execute(
        """
        UPDATE videos
        SET lang = COALESCE(?, lang),
            hashtags = ?,
            chapter_titles = ?,
            indexed_text = COALESCE(?, indexed_text)
        WHERE video_id = ?
        """,
        (
            lang,
            encode_json(list(hashtags)),
            encode_json(list(chapter_titles)),
            indexed_text,
            video_id,
        ),
    )


async def set_video_lang(db: Database, video_id: str, lang: str | None) -> None:
    await db.execute(
        "UPDATE videos SET lang = COALESCE(?, lang) WHERE video_id = ?",
        (lang, video_id),
    )


async def set_video_published_at_if_missing(
    db: Database,
    video_id: str,
    published_at: datetime,
    *,
    published_approx: bool = False,
) -> bool:
    """Fill a missing upload date, mirroring it into the vector filter column.

    Existing dates are never overwritten: lazy fill is a repair for title-only
    rows from RSS / yt-dlp / related shelves, not a metadata refresh.
    """
    published_ts = to_ts(published_at)
    if published_ts is None:
        return False
    async with db.transaction() as conn:
        cursor = await conn.execute(
            """
            UPDATE videos
            SET published_at = ?, published_approx = ?
            WHERE video_id = ? AND published_at IS NULL
            RETURNING video_id
            """,
            (published_ts, int(bool(published_approx)), video_id),
        )
        row = await cursor.fetchone()
        await cursor.close()
        if row is None:
            return False
        await conn.execute(
            "UPDATE vectors SET published_at = ? WHERE video_id = ?",
            (published_ts, video_id),
        )
    return True


async def mark_embedded(
    db: Database,
    video_id: str,
    *,
    model: str,
    version: int,
    text_hash: str,
) -> None:
    async with db.transaction() as conn:
        await conn.execute(
            """
            UPDATE videos
            SET embed_model = ?, embed_ver = ?, embed_text_hash = ?
            WHERE video_id = ?
            """,
            (model, version, text_hash, video_id),
        )
        await conn.execute("DELETE FROM embed_queue WHERE video_id = ?", (video_id,))


async def enqueue_embed(db: Database, video_ids: Sequence[str]) -> None:
    if not video_ids:
        return
    now = now_ts()
    await db.executemany(
        "INSERT INTO embed_queue (video_id, enqueued_at) VALUES (?, ?) "
        "ON CONFLICT (video_id) DO NOTHING",
        [(video_id, now) for video_id in video_ids],
    )


async def claim_embed_batch(db: Database, limit: int = 64) -> list[dict]:
    async with db.transaction() as conn:
        cursor = await conn.execute(
            "SELECT video_id FROM embed_queue ORDER BY enqueued_at LIMIT ?", (limit,)
        )
        ids = [row[0] for row in await cursor.fetchall()]
        await cursor.close()
        if not ids:
            return []

        await conn.execute(
            "DELETE FROM embed_queue WHERE video_id IN "
            "(SELECT value FROM json_each(?))",
            (_id_list(ids),),
        )
        cursor = await conn.execute(
            """
            SELECT video_id, title, description, hashtags, chapter_titles,
                   channel_title, channel_id, lang, published_at, duration_s,
                   is_short, url, embed_text_hash
            FROM videos WHERE video_id IN (SELECT value FROM json_each(?))
            """,
            (_id_list(ids),),
        )
        rows = await cursor.fetchall()
        await cursor.close()
    by_id = {row["video_id"]: decode_row(row) for row in rows}
    return [by_id[video_id] for video_id in ids if video_id in by_id]


async def get_video(db: Database, video_id: str) -> dict | None:
    row = await db.fetchrow("SELECT * FROM videos WHERE video_id = ?", (video_id,))
    return decode_row(row)


async def get_videos(db: Database, video_ids: Sequence[str]) -> list[dict]:
    if not video_ids:
        return []
    rows = await db.fetch(
        "SELECT * FROM videos WHERE video_id IN (SELECT value FROM json_each(?))",
        (_id_list(video_ids),),
    )
    return decode_rows(rows)


async def video_counts(db: Database) -> dict[str, Any]:
    row = await db.fetchrow(
        """
        SELECT
            count(*)                                                  AS total,
            COALESCE(SUM(CASE WHEN expanded_at IS NOT NULL THEN 1 ELSE 0 END), 0) AS expanded,
            COALESCE(SUM(CASE WHEN expanded_at IS NULL THEN 1 ELSE 0 END), 0)     AS indexed_only,
            COALESCE(SUM(CASE WHEN indexed_at IS NULL THEN 1 ELSE 0 END), 0)      AS unindexed,
            count(DISTINCT channel_id)                                AS channels
        FROM videos
        """
    )
    queue = await db.fetchval("SELECT count(*) FROM embed_queue")
    out = dict(row) if row is not None else {}
    out["embed_queue"] = int(queue or 0)
    return out


# --- edges ------------------------------------------------------------------

async def insert_edges(
    db: Database,
    parent_id: str,
    candidates: Sequence[Candidate],
    *,
    default_source: str = "related",
) -> None:
    rows = [
        (parent_id, c.video_id, c.source or default_source, float(c.weight), now_ts())
        for c in candidates
        if c.video_id and not c.video_id.startswith("mix:")
    ]
    if not rows:
        return
    await db.executemany(
        """
        INSERT INTO edges (parent_id, child_id, source, weight, created_at)
        VALUES (?, ?, ?, ?, ?)
        ON CONFLICT DO NOTHING
        """,
        rows,
    )


async def edge_count(db: Database) -> int:
    return int(await db.fetchval("SELECT count(*) FROM edges") or 0)


# --- seeds ------------------------------------------------------------------

async def create_seed(
    db: Database,
    *,
    kind: str,
    value: str,
    weights: dict[str, float] | None = None,
    channel_only: bool = False,
) -> str:
    seed_id = str(uuid.uuid4())
    await db.execute(
        """
        INSERT INTO seeds (id, kind, value, weights, channel_only, created_at)
        VALUES (?, ?, ?, ?, ?, ?)
        """,
        (
            seed_id,
            kind,
            value,
            encode_json(weights or DEFAULT_WEIGHTS),
            int(channel_only),
            now_ts(),
        ),
    )
    return seed_id


async def get_seed(db: Database, seed_id: str) -> SeedRecord | None:
    row = await db.fetchrow("SELECT * FROM seeds WHERE id = ?", (seed_id,))
    if row is None:
        return None
    return SeedRecord(
        id=row["id"],
        kind=row["kind"],
        value=row["value"],
        centroid=decode_vector(row["centroid"]),
        weights=decode_json_object(row["weights"]) or DEFAULT_WEIGHTS,
        status=row["status"],
        channel_only=bool(row["channel_only"]),
    )


async def update_seed_centroid(
    db: Database, seed_id: str, centroid: Sequence[float]
) -> None:
    await db.execute(
        "UPDATE seeds SET centroid = ? WHERE id = ?",
        (encode_vector(centroid), seed_id),
    )


async def list_seeds(db: Database) -> list[dict]:
    rows = await db.fetch(
        """
        SELECT s.id, s.kind, s.value, s.status, s.created_at, s.channel_only,
               (s.centroid IS NOT NULL) AS has_centroid,
               COALESCE(SUM(CASE WHEN f.status = 'pending'  THEN 1 ELSE 0 END), 0) AS pending,
               COALESCE(SUM(CASE WHEN f.status = 'done'     THEN 1 ELSE 0 END), 0) AS done,
               COALESCE(SUM(CASE WHEN f.status = 'rejected' THEN 1 ELSE 0 END), 0) AS rejected
        FROM seeds s
        LEFT JOIN frontier f ON f.seed_id = s.id
        GROUP BY s.id
        ORDER BY s.created_at DESC
        """
    )
    return decode_rows(rows)


async def find_active_seed(
    db: Database,
    *,
    kind: str,
    value: str,
    channel_only: bool | None = None,
) -> str | None:
    if channel_only is None:
        return await db.fetchval(
            """
            SELECT id FROM seeds
            WHERE kind = ? AND value = ? AND status = 'active'
            ORDER BY created_at DESC
            LIMIT 1
            """,
            (kind, value),
        )
    return await db.fetchval(
        """
        SELECT id FROM seeds
        WHERE kind = ? AND value = ? AND status = 'active' AND channel_only = ?
        ORDER BY created_at DESC
        LIMIT 1
        """,
        (kind, value, int(channel_only)),
    )


async def active_seed_for_channel(db: Database, channel_id: str) -> str | None:
    return await db.fetchval(
        """
        SELECT id FROM seeds
        WHERE kind = 'channel' AND value = ? AND status = 'active'
        ORDER BY created_at DESC
        LIMIT 1
        """,
        (channel_id,),
    )


# --- frontier ---------------------------------------------------------------

async def frontier_admit(
    db: Database,
    *,
    video_id: str,
    seed_id: str | None,
    depth: int,
    parent_id: str | None,
    priority: float,
) -> bool:
    row = await db.fetchrow(
        """
        INSERT INTO frontier (video_id, seed_id, depth, parent_id, priority, created_at)
        VALUES (?, ?, ?, ?, ?, ?)
        ON CONFLICT (video_id) DO UPDATE
        SET priority = max(frontier.priority, excluded.priority)
        WHERE frontier.status IN ('pending', 'skipped')
        RETURNING video_id
        """,
        (video_id, seed_id, depth, parent_id, priority, now_ts()),
    )
    return row is not None


async def frontier_lease(
    db: Database,
    *,
    limit: int,
    floor: float,
    lease_seconds: int,
) -> list[FrontierItem]:
    now = now_ts()
    rows = await db.fetch(
        """
        UPDATE frontier
        SET status = 'leased',
            lease_until = ?,
            attempts = attempts + 1
        WHERE video_id IN (
            SELECT video_id FROM frontier
            WHERE status = 'pending' AND priority >= ?
            ORDER BY priority DESC
            LIMIT ?
        )
        RETURNING video_id, seed_id, depth, parent_id, priority
        """,
        (now + lease_seconds, floor, limit),
    )
    return [
        FrontierItem(
            video_id=row["video_id"],
            seed_id=row["seed_id"],
            depth=row["depth"],
            parent_id=row["parent_id"],
            priority=float(row["priority"]),
        )
        for row in rows
    ]


async def frontier_release(db: Database, video_ids: Sequence[str]) -> int:
    """Return leased rows to the pending pool (used when a crawl is stopped).

    Only the ids this process leased are passed in, so a concurrent process's
    leases are never touched. Rows already completed are left alone.
    """
    if not video_ids:
        return 0
    rows = await db.fetch(
        """
        UPDATE frontier
        SET status = 'pending', lease_until = NULL
        WHERE status = 'leased'
          AND video_id IN (SELECT value FROM json_each(?))
        RETURNING video_id
        """,
        (_id_list(video_ids),),
    )
    return len(rows)


async def frontier_complete(db: Database, video_id: str) -> None:
    await db.execute(
        "UPDATE frontier SET status = 'done', lease_until = NULL WHERE video_id = ?",
        (video_id,),
    )


async def frontier_reject(db: Database, video_id: str, reason: str) -> None:
    await db.execute(
        """
        UPDATE frontier
        SET status = 'rejected', reject_reason = ?, lease_until = NULL
        WHERE video_id = ?
        """,
        (reason, video_id),
    )


async def frontier_fail(db: Database, video_id: str, *, max_attempts: int = 5) -> str:
    """Retry with linear backoff, then give up.

    `attempts` is bumped here rather than only on lease: a failure is itself an
    attempt, and a row that fails before it was ever leased must still be able
    to age out instead of retrying forever.
    """
    now = now_ts()
    row = await db.fetchrow(
        """
        UPDATE frontier
        SET attempts = attempts + 1,
            status = CASE WHEN attempts + 1 >= ? THEN 'rejected' ELSE 'pending' END,
            reject_reason = CASE WHEN attempts + 1 >= ?
                                 THEN 'failed' ELSE reject_reason END,
            lease_until = CASE WHEN attempts + 1 >= ? THEN NULL
                               ELSE ? + (30 * (attempts + 1)) END
        WHERE video_id = ?
        RETURNING status
        """,
        (max_attempts, max_attempts, max_attempts, now, video_id),
    )
    return row["status"] if row is not None else "unknown"


async def frontier_reclaim_expired(db: Database) -> int:
    rows = await db.fetch(
        """
        UPDATE frontier
        SET status = 'pending', lease_until = NULL
        WHERE status = 'leased' AND lease_until IS NOT NULL AND lease_until < ?
        RETURNING video_id
        """,
        (now_ts(),),
    )
    return len(rows)


async def frontier_channel_ratio(
    db: Database,
    seed_id: str | None,
    channel_id: str | None,
    channel_title: str | None = None,
) -> tuple[int, int]:
    """How much of a seed's pending frontier belongs to one channel.

    Related-shelf candidates often carry only the channel *name*, so identity
    is matched on either key: id when present, name otherwise.
    """
    if not seed_id or (not channel_id and not channel_title):
        return 0, 0
    row = await db.fetchrow(
        """
        SELECT
            COALESCE(SUM(CASE WHEN
                (? IS NOT NULL AND v.channel_id = ?)
                OR (? IS NULL AND ? IS NOT NULL AND v.channel_title = ?)
                THEN 1 ELSE 0 END), 0) AS same_channel,
            count(*) AS total
        FROM frontier f
        JOIN videos v ON v.video_id = f.video_id
        WHERE f.seed_id = ? AND f.status IN ('pending', 'leased')
        """,
        (
            channel_id,
            channel_id,
            channel_id,
            channel_title,
            channel_title,
            seed_id,
        ),
    )
    if row is None:
        return 0, 0
    return int(row["same_channel"]), int(row["total"])


async def frontier_stats(db: Database) -> dict[str, Any]:
    rows = await db.fetch("SELECT status, count(*) AS n FROM frontier GROUP BY status")
    by_status = {row["status"]: int(row["n"]) for row in rows}
    top = await db.fetchval(
        "SELECT max(priority) FROM frontier WHERE status = 'pending'"
    )
    return {
        "by_status": by_status,
        "pending": by_status.get("pending", 0),
        "top_priority": float(top) if top is not None else 0.0,
    }


__all__ = [
    "DEFAULT_WEIGHTS",
    "active_seed_for_channel",
    "claim_embed_batch",
    "create_seed",
    "decode_row",
    "decode_rows",
    "edge_count",
    "enqueue_embed",
    "find_active_seed",
    "frontier_admit",
    "frontier_channel_ratio",
    "frontier_complete",
    "frontier_fail",
    "frontier_lease",
    "frontier_reclaim_expired",
    "frontier_reject",
    "frontier_release",
    "frontier_stats",
    "get_channels_for_refresh",
    "get_seed",
    "get_video",
    "get_videos",
    "insert_edges",
    "list_seeds",
    "mark_channel_backfilled",
    "mark_channel_polled",
    "mark_embedded",
    "save_expanded_video",
    "save_indexed_video",
    "save_indexed_videos",
    "set_video_lang",
    "set_video_published_at_if_missing",
    "update_index_fields",
    "update_seed_centroid",
    "upsert_channel",
    "video_counts",
]
