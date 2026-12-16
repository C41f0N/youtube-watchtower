"""Self-hosted Piped fallback extractor.

Piped runs NewPipeExtractor behind a JSON API, so it inherits NewPipe's
maintenance of YouTube's churn. We only consume it over HTTP, which keeps
AGPL/GPL away from our code.

Deploy with `docker run -p 8080:8080 team-piped/piped-backend` (or the
upstream compose) and point WATCHTOWER_PIPED_URL at it. Never use a public
instance: they are rate-limited and frequently blocked.
"""

from __future__ import annotations

import logging
from datetime import UTC, datetime
from typing import Any

from app.extract.timeago import parse_absolute
from app.extractors.base import (
    Candidate,
    ExpandedVideo,
    ExtractorError,
    RateLimiter,
    fetch_json,
    make_client,
    parse_count,
    parse_seconds,
)

log = logging.getLogger(__name__)


def _channel_id(uploader_url: str | None) -> str | None:
    if not uploader_url:
        return None
    marker = "/channel/"
    if marker in uploader_url:
        return uploader_url.split(marker, 1)[1].split("/")[0].split("?")[0] or None
    return None


def _video_id(url: str | None) -> str | None:
    if not url:
        return None
    if "v=" in url:
        return url.split("v=", 1)[1].split("&")[0]
    return None


class PipedExtractor:
    name = "piped"

    def __init__(
        self,
        base_url: str,
        *,
        min_interval: float = 1.0,
        timeout: float = 20.0,
    ) -> None:
        self.base_url = base_url.rstrip("/")
        self.limiter = RateLimiter(min_interval=min_interval)
        self.client = make_client(timeout)

    async def close(self) -> None:
        await self.client.aclose()

    async def expand(self, video_id: str) -> ExpandedVideo:
        payload = await fetch_json(
            self.client,
            "GET",
            f"{self.base_url}/streams/{video_id}",
            limiter=self.limiter,
        )
        return self.parse(video_id, payload)

    def parse(self, video_id: str, payload: dict[str, Any]) -> ExpandedVideo:
        title = payload.get("title")
        if not title:
            raise ExtractorError("piped response has no title")

        published = parse_absolute(payload.get("uploadDate"))
        related: list[Candidate] = []
        for item in payload.get("relatedStreams") or []:
            if not isinstance(item, dict):
                continue
            child_id = _video_id(item.get("url"))
            child_title = item.get("title")
            if not child_id or not child_title:
                continue
            uploaded = item.get("uploaded")
            child_published = (
                datetime.fromtimestamp(uploaded, tz=UTC)
                if isinstance(uploaded, (int, float)) and uploaded > 0
                else None
            )
            related.append(
                Candidate(
                    video_id=child_id,
                    title=child_title.strip(),
                    channel_id=_channel_id(item.get("uploaderUrl")),
                    channel_title=item.get("uploaderName"),
                    duration_s=parse_seconds(
                        str(item["duration"]) if item.get("duration") is not None else None
                    ),
                    published_at=child_published,
                    published_approx=child_published is None,
                    view_count=parse_count(
                        str(item["views"]) if item.get("views") is not None else None
                    ),
                    is_short=bool(item.get("isShort")),
                    source="related",
                )
            )

        return ExpandedVideo(
            video_id=video_id,
            title=title.strip(),
            description=payload.get("description"),
            channel_id=_channel_id(payload.get("uploaderUrl")),
            channel_title=payload.get("uploader"),
            published_at=published,
            published_approx=published is None,
            duration_s=parse_seconds(
                str(payload["duration"]) if payload.get("duration") is not None else None
            ),
            view_count=parse_count(
                str(payload["views"]) if payload.get("views") is not None else None
            ),
            is_short=bool(payload.get("isShort")),
            extracted_by=self.name,
            related=related,
        )


__all__ = ["PipedExtractor"]
