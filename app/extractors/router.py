"""Extractor router with automatic fallback.

Mirrors FreeTube's dual-backend design: assume the primary path breaks
regularly, keep a second one, and track health so breakage is visible instead
of silent. InnerTube is primary because it is lighter — Piped's /streams calls
the `player` endpoint (stream URLs, PO tokens) when we only need metadata.
"""

from __future__ import annotations

import logging
from dataclasses import dataclass, field

from app.extractors.base import Extractor, ExtractorBlocked, ExtractorError
from app.extractors.innertube import InnerTubeExtractor
from app.extractors.piped import PipedExtractor
from app.models import ExpandedVideo

log = logging.getLogger(__name__)


@dataclass
class ExtractorHealth:
    name: str
    ok: int = 0
    failed: int = 0
    consecutive_failures: int = 0
    last_error: str | None = None
    degraded: bool = False

    def record_ok(self) -> None:
        self.ok += 1
        self.consecutive_failures = 0
        self.degraded = False

    def record_failure(self, error: str, threshold: int = 3) -> None:
        self.failed += 1
        self.consecutive_failures += 1
        self.last_error = error
        if self.consecutive_failures >= threshold:
            self.degraded = True

    def as_dict(self) -> dict:
        total = self.ok + self.failed
        return {
            "name": self.name,
            "ok": self.ok,
            "failed": self.failed,
            "error_rate": round(self.failed / total, 3) if total else 0.0,
            "consecutive_failures": self.consecutive_failures,
            "degraded": self.degraded,
            "last_error": self.last_error,
        }


@dataclass
class ExtractorRouter:
    primary: Extractor
    fallback: Extractor | None = None
    _health: dict[str, ExtractorHealth] = field(default_factory=dict)

    def __post_init__(self) -> None:
        self._health[self.primary.name] = ExtractorHealth(self.primary.name)
        if self.fallback is not None:
            self._health[self.fallback.name] = ExtractorHealth(self.fallback.name)

    @classmethod
    def build(
        cls,
        *,
        hl: str = "en",
        gl: str = "US",
        min_interval: float = 1.0,
        timeout: float = 20.0,
        piped_url: str = "",
    ) -> ExtractorRouter:
        primary = InnerTubeExtractor(
            hl=hl, gl=gl, min_interval=min_interval, timeout=timeout
        )
        fallback = (
            PipedExtractor(piped_url, min_interval=min_interval, timeout=timeout)
            if piped_url
            else None
        )
        return cls(primary=primary, fallback=fallback)

    async def expand(self, video_id: str) -> ExpandedVideo:
        try:
            video = await self.primary.expand(video_id)
            self._health[self.primary.name].record_ok()
            return video
        except (ExtractorError, ExtractorBlocked) as exc:
            health = self._health[self.primary.name]
            health.record_failure(str(exc))
            log.warning("%s failed on %s: %s", self.primary.name, video_id, exc)
            if self.fallback is None:
                raise
            if health.degraded:
                log.warning("%s degraded, using %s", self.primary.name, self.fallback.name)

        try:
            video = await self.fallback.expand(video_id)
            self._health[self.fallback.name].record_ok()
            return video
        except (ExtractorError, ExtractorBlocked) as exc:
            self._health[self.fallback.name].record_failure(str(exc))
            log.error("%s fallback also failed on %s: %s", self.fallback.name, video_id, exc)
            raise

    def health(self) -> list[dict]:
        return [h.as_dict() for h in self._health.values()]

    async def close(self) -> None:
        await self.primary.close()
        if self.fallback is not None:
            await self.fallback.close()


__all__ = ["ExtractorHealth", "ExtractorRouter"]
