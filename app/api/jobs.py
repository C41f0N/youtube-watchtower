"""Background jobs, at most one per kind.

Crawling and embedding are long-running and must not block a request, but this
is a single-user tool: a queue is overkill. Jobs are keyed by name, so a crawl
and an embed can run at the same time — the crawl expands the graph and the
embedder drains backfilled rows from the queue — while starting a second job
of the same kind is a 409. The two write through the same serialised SQLite
connection, so there is no lock ordering to get wrong.

The crawler and embedder still work as standalone processes (`watchtower crawl`,
`watchtower embed`). This exists so the UI does not require two terminals, not
to replace them — a CLI crawl is the right thing for a multi-hour run because it
survives a browser refresh.

A running job can be stopped by name (or all of them at once). Cancellation is
cooperative at the asyncio level: the task is cancelled, in-flight work unwinds,
and the scheduler returns every frontier row this run still held to the pending
pool, so a restart is immediate and does not wait out `lease_seconds`. "Stop" is
not rollback — titles already fetched and indexed stay indexed, and an embed
batch that was claimed but not finished goes back onto the embed queue
(re-embedding is idempotent).
"""

from __future__ import annotations

import asyncio
import logging
import time
from collections.abc import Awaitable, Callable
from dataclasses import dataclass, field
from datetime import UTC, datetime
from typing import Any

log = logging.getLogger(__name__)


@dataclass(slots=True)
class Job:
    name: str
    started_at: float
    params: dict[str, Any] = field(default_factory=dict)
    status: str = "running"  # running | done | error | cancelled
    result: dict[str, Any] | None = None
    error: str | None = None
    finished_at: float | None = None
    progress: dict[str, Any] = field(default_factory=dict)

    def as_dict(self) -> dict[str, Any]:
        elapsed = (self.finished_at or time.time()) - self.started_at
        return {
            "name": self.name,
            "status": self.status,
            "params": self.params,
            "progress": dict(self.progress),
            "result": self.result,
            "error": self.error,
            "started_at": datetime.fromtimestamp(
                self.started_at, tz=UTC
            ).isoformat(),
            "finished_at": datetime.fromtimestamp(
                self.finished_at, tz=UTC
            ).isoformat()
            if self.finished_at
            else None,
            "elapsed_s": round(elapsed, 1),
        }


class JobRunner:
    def __init__(self) -> None:
        self._active: dict[str, Job] = {}
        self._last: dict[str, Job] = {}
        self._tasks: dict[str, asyncio.Task] = {}

    @property
    def busy(self) -> bool:
        return bool(self._active)

    def is_running(self, name: str) -> bool:
        return name in self._active

    def start(
        self,
        name: str,
        factory: Callable[[], Awaitable[dict[str, Any]]],
        params: dict[str, Any] | None = None,
        *,
        progress: dict[str, Any] | None = None,
    ) -> Job:
        if name in self._active:
            raise RuntimeError(f"job already running: {name}")
        job = Job(
            name=name,
            started_at=time.time(),
            params=params or {},
            progress=progress if progress is not None else {},
        )
        self._active[name] = job
        self._tasks[name] = asyncio.create_task(self._run(job, factory))
        return job

    async def _run(self, job: Job, factory: Callable[[], Awaitable[dict]]) -> None:
        try:
            job.result = await factory()
            job.status = "done"
        except asyncio.CancelledError:
            job.status = "cancelled"
            log.info("job %s cancelled", job.name)
            raise
        except Exception as exc:
            log.exception("job %s failed", job.name)
            job.status = "error"
            job.error = f"{type(exc).__name__}: {exc}"
        finally:
            job.finished_at = time.time()
            self._last[job.name] = job
            if self._active.get(job.name) is job:
                del self._active[job.name]
            self._tasks.pop(job.name, None)

    def snapshot(self) -> dict[str, Any]:
        active = sorted(self._active.values(), key=lambda job: job.started_at)
        last = self._latest_last()
        names = list(dict.fromkeys([*self._active, *self._last]))
        return {
            "busy": bool(active),
            # `current` stays for older clients: the newest running job.
            "current": active[-1].as_dict() if active else None,
            "active": [job.as_dict() for job in active],
            "last": last.as_dict() if last else None,
            "jobs": {
                name: {
                    "running": (
                        self._active[name].as_dict() if name in self._active else None
                    ),
                    "last": (
                        self._last[name].as_dict() if name in self._last else None
                    ),
                }
                for name in names
            },
        }

    def _latest_last(self) -> Job | None:
        if not self._last:
            return None
        return max(
            self._last.values(),
            key=lambda job: job.finished_at or job.started_at,
        )

    async def cancel(self, name: str | None = None) -> bool:
        """Stop one running job, or all of them. True if anything was cancelled."""
        if name is None:
            tasks = list(self._tasks.items())
        else:
            task = self._tasks.get(name)
            tasks = [(name, task)] if task is not None and not task.done() else []

        tasks = [(key, task) for key, task in tasks if not task.done()]
        if not tasks:
            return False

        for _, task in tasks:
            task.cancel()
        for key, task in tasks:
            try:
                await task
            except asyncio.CancelledError:
                pass
            except Exception as exc:  # noqa: BLE001 - a broken job still counts as stopped
                log.debug("cancelled job %s raised: %s", key, exc)
        return True

    async def shutdown(self) -> None:
        await self.cancel()


__all__ = ["Job", "JobRunner"]
