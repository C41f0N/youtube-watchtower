from __future__ import annotations

import asyncio
import json
from collections.abc import AsyncIterator, Sequence
from contextlib import asynccontextmanager
from pathlib import Path
from typing import Any

import aiosqlite


def _decode_json_list(value: Any) -> list:
    if value is None:
        return []
    if isinstance(value, list):
        return value
    try:
        parsed = json.loads(value)
    except (TypeError, ValueError):
        return []
    return parsed if isinstance(parsed, list) else []


class Database:
    """One SQLite file, one process-local connection, one writer.

    The whole application is single-user, so serialising access is a feature:
    every write is a short transaction and there is no lock ordering to get
    wrong. WAL is still enabled so a second process (the CLI running a crawl
    while the API serves reads) does not block on the first.
    """

    def __init__(self, path: str, *, busy_timeout_ms: int = 5000) -> None:
        self.path = path
        self._busy_timeout_ms = busy_timeout_ms
        self._conn: aiosqlite.Connection | None = None
        self._lock = asyncio.Lock()

    async def connect(self) -> None:
        if self._conn is not None:
            return
        if self.path != ":memory:":
            Path(self.path).parent.mkdir(parents=True, exist_ok=True)
        conn = await aiosqlite.connect(self.path)
        conn.row_factory = aiosqlite.Row
        await conn.execute("PRAGMA journal_mode=WAL")
        await conn.execute("PRAGMA synchronous=NORMAL")
        await conn.execute(f"PRAGMA busy_timeout={int(self._busy_timeout_ms)}")
        await conn.execute("PRAGMA foreign_keys=ON")
        await conn.execute("PRAGMA temp_store=MEMORY")
        await conn.execute("PRAGMA cache_size=-64000")
        await conn.execute("PRAGMA mmap_size=268435456")
        await conn.commit()
        self._conn = conn

    async def close(self) -> None:
        if self._conn is not None:
            await self._conn.close()
            self._conn = None

    @property
    def conn(self) -> aiosqlite.Connection:
        if self._conn is None:
            raise RuntimeError("Database.connect() was not called")
        return self._conn

    # --- statement helpers -------------------------------------------------

    async def _settle(self) -> None:
        """Commit a write that went through a fetch helper.

        aiosqlite opens an implicit transaction on the first DML statement and
        only commits when asked. A plain `SELECT` leaves `in_transaction` false,
        so this is a no-op for reads — but `INSERT ... RETURNING` (frontier
        admission, leases) is a write and must not be left dangling, or the next
        process sees nothing.
        """
        if self.conn.in_transaction:
            await self.conn.commit()

    async def fetch(self, query: str, params: Sequence[Any] = ()) -> list[aiosqlite.Row]:
        async with self._lock:
            cursor = await self.conn.execute(query, params)
            try:
                rows = list(await cursor.fetchall())
            finally:
                await cursor.close()
            await self._settle()
            return rows

    async def fetchrow(self, query: str, params: Sequence[Any] = ()) -> aiosqlite.Row | None:
        async with self._lock:
            cursor = await self.conn.execute(query, params)
            try:
                row = await cursor.fetchone()
            finally:
                await cursor.close()
            await self._settle()
            return row

    async def fetchval(self, query: str, params: Sequence[Any] = ()) -> Any:
        row = await self.fetchrow(query, params)
        return row[0] if row is not None else None

    async def execute(self, query: str, params: Sequence[Any] = ()) -> None:
        async with self._lock:
            await self.conn.execute(query, params)
            await self.conn.commit()

    async def executemany(self, query: str, rows: Sequence[Sequence[Any]]) -> None:
        if not rows:
            return
        async with self._lock:
            await self.conn.executemany(query, rows)
            await self.conn.commit()

    @asynccontextmanager
    async def transaction(self) -> AsyncIterator[aiosqlite.Connection]:
        """One writer at a time, explicit BEGIN so reads inside see the write."""
        async with self._lock:
            await self.conn.execute("BEGIN IMMEDIATE")
            try:
                yield self.conn
            except Exception:
                await self.conn.rollback()
                raise
            else:
                await self.conn.commit()

    async def apply_schema(self, sql: str) -> None:
        async with self._lock:
            await self.conn.executescript(sql)
            await self.conn.commit()

    async def user_version(self) -> int:
        return int(await self.fetchval("PRAGMA user_version") or 0)

    async def health(self) -> dict[str, Any]:
        row = await self.fetchrow(
            "SELECT sqlite_version() AS version, strftime('%Y-%m-%dT%H:%M:%SZ','now') AS now"
        )
        return {
            "ok": True,
            "engine": "sqlite",
            "version": row["version"] if row else None,
            "now": row["now"] if row else None,
            "path": self.path,
        }


def json_dumps(value: Any) -> str:
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"))


def decode_json_list(value: Any) -> list:
    return _decode_json_list(value)


async def gather_limited(coros: list, limit: int) -> list:
    sem = asyncio.Semaphore(limit)

    async def run(coro):
        async with sem:
            return await coro

    return await asyncio.gather(*(run(c) for c in coros), return_exceptions=True)
