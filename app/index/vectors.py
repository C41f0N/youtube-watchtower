"""Vector store: int8 vectors in SQLite, ANN in-process with numpy.

Why not a vector database
-------------------------
Every external vector engine (Qdrant, LanceDB, sqlite-vec) buys ANN indexes at
the cost of either a daemon (Docker), a large download, or a hard scale
ceiling. This design has none of those and still answers in milliseconds at the
corpus sizes a single user actually reaches:

    N vectors  float32 RAM   int8 RAM   scan (chunked BLAS)
      100 000     205 MB      51 MB      ~15 ms
    1 000 000     2.0 GB     512 MB     ~150 ms
   10 000 000      20 GB     5.1 GB     ~1.5 s

Storage is int8 (1 byte per dimension) quantised from a normalised float32
vector. The recall loss versus float32 is well under 1% for cosine retrieval on
512-d embeddings, and it makes the whole index mmap-friendly and 4x smaller than
float32.

The ceiling is honest: past ~5M vectors the scan is no longer interactive and
this module should be swapped for an IVF/OPQ index. `search()` is the only
method with a scale problem, so that is the only thing that would change.

Layout
------
`vectors` holds one row per embedded video with the quantised vector plus the
few filter fields the query needs. RAM mirrors it as three numpy arrays so a
scan is pure BLAS with no per-row Python.
"""

from __future__ import annotations

import logging
import time
from collections.abc import Sequence
from typing import Any

import numpy as np

from app.db import Database
from app.storage import encode_json, now_ts

log = logging.getLogger(__name__)

QUANT = 127.0
_CHUNK = 65_536


def quantize(vector: Sequence[float]) -> np.ndarray:
    """Normalise, scale to int8. Returns a flat (dim,) int8 array."""
    arr = np.asarray(vector, dtype=np.float32)
    norm = float(np.linalg.norm(arr))
    if norm > 0.0:
        arr = arr / norm
    return np.clip(np.rint(arr * QUANT), -127, 127).astype(np.int8)


def dequantize(blob: bytes, dim: int) -> list[float]:
    arr = np.frombuffer(blob, dtype=np.int8).astype(np.float32) / QUANT
    return arr[:dim].tolist()


class VectorStore:
    def __init__(self, db: Database, *, dim: int) -> None:
        self.db = db
        self.dim = dim
        self._ids: list[str] = []
        self._slot: dict[str, int] = {}
        self._n = 0
        self._alloc(0)
        self._loaded = False

    def _alloc(self, capacity: int) -> None:
        """Size the mirror. Capacity grows by doubling so appends stay O(1)."""
        self._cap = capacity
        self._mat = np.zeros((capacity, self.dim), dtype=np.int8)
        self._norms = np.zeros(capacity, dtype=np.float32)
        self._lang = np.empty(capacity, dtype=object)
        self._channel = np.empty(capacity, dtype=object)
        self._published = np.zeros(capacity, dtype=np.int64)
        self._duration = np.zeros(capacity, dtype=np.int32)
        self._short = np.zeros(capacity, dtype=np.int8)

    # --- lifecycle ---------------------------------------------------------

    async def close(self) -> None:
        self._ids.clear()
        self._slot.clear()
        self._n = 0
        self._alloc(0)

    async def ensure_collection(self, *, recreate: bool = False) -> None:
        """The table comes from the schema; this only warms the RAM mirror."""
        if recreate:
            await self.db.execute("DELETE FROM vectors")
            log.warning("cleared vector table")
        await self.reload()

    async def reload(self) -> None:
        rows = await self.db.fetch(
            "SELECT video_id, vec, lang, channel_id, published_at, duration_s, is_short "
            "FROM vectors ORDER BY rowid"
        )
        usable = [
            row for row in rows if row["vec"] and len(row["vec"]) == self.dim
        ]
        count = len(usable)
        self._alloc(count)
        ids: list[str] = []
        for index, row in enumerate(usable):
            self._mat[index] = np.frombuffer(row["vec"], dtype=np.int8)
            ids.append(row["video_id"])
            self._lang[index] = row["lang"]
            self._channel[index] = row["channel_id"]
            self._published[index] = row["published_at"] or 0
            self._duration[index] = row["duration_s"] or 0
            self._short[index] = int(bool(row["is_short"]))

        self._n = count
        self._ids = ids
        self._slot = {video_id: index for index, video_id in enumerate(ids)}
        self._recompute_norms()
        self._loaded = True
        log.debug("vector mirror loaded: %d x %d", self._n, self.dim)

    def _recompute_norms(self) -> None:
        if not self._n:
            return
        block = self._mat[: self._n].astype(np.float32)
        self._norms[: self._n] = np.linalg.norm(block, axis=1)

    def _grow(self, needed: int) -> None:
        if needed <= self._cap:
            return
        new_cap = max(64, self._cap, needed)
        while new_cap < needed:
            new_cap *= 2
        old = {
            "mat": self._mat,
            "norms": self._norms,
            "lang": self._lang,
            "channel": self._channel,
            "published": self._published,
            "duration": self._duration,
            "short": self._short,
        }
        self._alloc(new_cap)
        if self._n:
            self._mat[: self._n] = old["mat"][: self._n]
            self._norms[: self._n] = old["norms"][: self._n]
            self._lang[: self._n] = old["lang"][: self._n]
            self._channel[: self._n] = old["channel"][: self._n]
            self._published[: self._n] = old["published"][: self._n]
            self._duration[: self._n] = old["duration"][: self._n]
            self._short[: self._n] = old["short"][: self._n]

    # --- writes ------------------------------------------------------------

    async def upsert(
        self,
        items: Sequence[tuple[str, Sequence[float], dict[str, Any]]],
    ) -> int:
        if not items:
            return 0
        stamp = now_ts()
        rows = [
            (
                video_id,
                quantize(vector).tobytes(),
                payload.get("lang"),
                payload.get("channel_id"),
                payload.get("published_at"),
                payload.get("duration_s"),
                int(bool(payload.get("is_short"))),
                stamp,
            )
            for video_id, vector, payload in items
        ]
        await self.db.executemany(
            """
            INSERT INTO vectors (
                video_id, vec, lang, channel_id, published_at, duration_s,
                is_short, updated_at
            )
            VALUES (?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT (video_id) DO UPDATE SET
                vec = excluded.vec,
                lang = excluded.lang,
                channel_id = excluded.channel_id,
                published_at = excluded.published_at,
                duration_s = excluded.duration_s,
                is_short = excluded.is_short,
                updated_at = excluded.updated_at
            """,
            rows,
        )
        self._apply(rows)
        return len(rows)

    def _apply(self, rows: Sequence[tuple]) -> None:
        """Mirror a write batch into RAM without a reload."""
        if not self._loaded:
            return

        needs = self._n + sum(1 for row in rows if row[0] not in self._slot)
        self._grow(needs)

        for row in rows:
            video_id = row[0]
            quantised = np.frombuffer(row[1], dtype=np.int8)
            if quantised.shape[0] != self.dim:
                continue
            slot = self._slot.get(video_id)
            if slot is None:
                slot = self._n
                self._n += 1
                self._ids.append(video_id)
                self._slot[video_id] = slot
            row_vector = quantised.astype(np.float32)
            self._mat[slot] = quantised
            self._norms[slot] = float(np.linalg.norm(row_vector)) or 1.0
            self._lang[slot] = row[2]
            self._channel[slot] = row[3]
            self._published[slot] = row[4] or 0
            self._duration[slot] = row[5] or 0
            self._short[slot] = row[6]

    def set_published(self, video_id: str, published_at: int | None) -> bool:
        """Patch the in-RAM filter mirror after a lazy upload-date fill."""
        if not self._loaded:
            return False
        slot = self._slot.get(video_id)
        if slot is None:
            return False
        self._published[slot] = int(published_at or 0)
        return True

    async def delete(self, video_ids: Sequence[str]) -> int:
        if not video_ids:
            return 0
        await self.db.execute(
            "DELETE FROM vectors WHERE video_id IN (SELECT value FROM json_each(?))",
            (encode_json(list(video_ids)),),
        )
        # A stale RAM row is harmless (hydrate drops unknown ids); a reload is
        # cheaper than maintaining tombstone arrays.
        await self.reload()
        return len(video_ids)

    # --- reads -------------------------------------------------------------

    async def search(
        self,
        vector: Sequence[float],
        *,
        limit: int = 100,
        lang: str | None = None,
        channel_id: str | None = None,
        published_after: int | None = None,
        published_before: int | None = None,
        min_duration: int | None = None,
        hide_shorts: bool = False,
    ) -> list[tuple[str, float, dict[str, Any]]]:
        if not self._loaded:
            await self.reload()
        total = self._n
        if total == 0:
            return []

        query = quantize(vector).astype(np.float32)
        query_norm = float(np.linalg.norm(query)) or 1.0

        mask = self._build_mask(
            lang, channel_id, published_after, published_before, min_duration, hide_shorts
        )
        scores = np.empty(total, dtype=np.float32)

        for start in range(0, total, _CHUNK):
            stop = min(start + _CHUNK, total)
            block = self._mat[start:stop].astype(np.float32)
            block *= 1.0 / (self._norms[start:stop, None] * query_norm)
            scores[start:stop] = block @ query

        if mask is not None:
            scores = np.where(mask, scores, -np.inf)

        keep = min(limit, total)
        top = np.argpartition(-scores, keep - 1)[:keep] if keep < total else np.arange(total)
        top = top[np.argsort(-scores[top])]

        out: list[tuple[str, float, dict[str, Any]]] = []
        for index in top:
            score = float(scores[index])
            if not np.isfinite(score):
                continue
            video_id = self._ids[int(index)]
            out.append(
                (
                    video_id,
                    score,
                    {
                        "video_id": video_id,
                        "lang": self._lang[index],
                        "channel_id": self._channel[index],
                        "published_at": int(self._published[index]) or None,
                        "duration_s": int(self._duration[index]) or None,
                        "is_short": bool(self._short[index]),
                    },
                )
            )
        return out

    def _build_mask(
        self,
        lang: str | None,
        channel_id: str | None,
        published_after: int | None,
        published_before: int | None,
        min_duration: int | None,
        hide_shorts: bool,
    ) -> np.ndarray | None:
        total = self._n
        mask: np.ndarray | None = None
        if lang:
            mask = self._lang == lang
        if channel_id:
            part = self._channel == channel_id
            mask = part if mask is None else mask & part
        if published_after is not None:
            part = self._published >= int(published_after)
            mask = part if mask is None else mask & part
        if published_before is not None:
            part = (self._published > 0) & (self._published <= int(published_before))
            mask = part if mask is None else mask & part
        if min_duration is not None:
            part = self._duration >= int(min_duration)
            mask = part if mask is None else mask & part
        if hide_shorts:
            part = self._short == 0
            mask = part if mask is None else mask & part
        if mask is None:
            return None
        # Comparisons run over the full capacity buffer, not just the live rows.
        return mask.astype(bool)[:total]

    async def stats(self) -> dict[str, Any]:
        try:
            total = int(await self.db.fetchval("SELECT count(*) FROM vectors") or 0)
        except Exception as exc:  # noqa: BLE001 - stats must never raise
            return {"ok": False, "error": str(exc)}
        started = time.perf_counter()
        if not self._loaded:
            await self.reload()
        return {
            "ok": True,
            "engine": "sqlite-int8",
            "vectors": total,
            "dim": self.dim,
            "ram_mb": round(self._n * self.dim / 1024 / 1024, 1),
            "in_ram": self._n,
            "load_ms": round((time.perf_counter() - started) * 1000, 1),
        }


__all__ = ["VectorStore", "dequantize", "quantize"]
