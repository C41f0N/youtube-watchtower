"""Direct InnerTube client — the primary extractor.

Only `youtubei/v1/next` is used. That endpoint returns the parent video's
metadata *and* ~20 related items, which is exactly the focused crawler's needs.
The `player` endpoint is deliberately never called: it is the most
bot-sensitive one and we do not need stream URLs, tags, or captions.
"""

from __future__ import annotations

import logging
import re
from typing import Any

import httpx

from app.extract.timeago import parse_any
from app.extractors.base import (
    Candidate,
    ExpandedVideo,
    ExtractorError,
    RateLimiter,
    deep_get,
    fetch_json,
    first_dict,
    make_client,
    parse_count,
    parse_duration,
    parse_seconds,
    runs_text,
)

log = logging.getLogger(__name__)

NEXT_URL = "https://www.youtube.com/youtubei/v1/next?prettyPrint=false"
HOME_URL = "https://www.youtube.com/"
WEB_CLIENT_NAME = "1"
FALLBACK_CLIENT_VERSION = "2.20241201.00.00"

CLIENT_VERSION_RE = re.compile(r'"INNERTUBE_CLIENT_VERSION":"([\d.]+)"')


class InnerTubeExtractor:
    name = "innertube"

    def __init__(
        self,
        *,
        hl: str = "en",
        gl: str = "US",
        min_interval: float = 1.0,
        timeout: float = 20.0,
    ) -> None:
        self.hl = hl
        self.gl = gl
        self.limiter = RateLimiter(min_interval=min_interval)
        self.client = make_client(timeout)
        self._client_version: str | None = None

    async def close(self) -> None:
        await self.client.aclose()

    async def client_version(self) -> str:
        """Extract the live web client version rather than hardcoding it.

        A stale clientVersion is the most common self-inflicted soft block, so
        we mirror what NewPipe does: read it from the page, fall back to a
        constant only if that fails.
        """
        if self._client_version:
            return self._client_version
        try:
            await self.limiter.wait()
            response = await self.client.get(HOME_URL)
            match = CLIENT_VERSION_RE.search(response.text)
            if match:
                self._client_version = match.group(1)
                log.info("innertube client version: %s", self._client_version)
                return self._client_version
        except (httpx.HTTPError, ExtractorError) as exc:
            log.warning("client version extraction failed: %s", exc)
        self._client_version = FALLBACK_CLIENT_VERSION
        return self._client_version

    def _body(self, video_id: str, client_version: str) -> dict[str, Any]:
        return {
            "context": {
                "client": {
                    "hl": self.hl,
                    "gl": self.gl,
                    "clientName": "WEB",
                    "clientVersion": client_version,
                    "originalUrl": HOME_URL,
                    "platform": "DESKTOP",
                    "utcOffsetMinutes": 0,
                },
                "request": {"internalExperimentFlags": [], "useSsl": True},
                "user": {"lockedSafetyMode": False},
            },
            "videoId": video_id,
            "contentCheckOk": True,
            "racyCheckOk": True,
        }

    async def expand(self, video_id: str) -> ExpandedVideo:
        version = await self.client_version()
        payload = await fetch_json(
            self.client,
            "POST",
            NEXT_URL,
            limiter=self.limiter,
            json=self._body(video_id, version),
            headers={
                "Content-Type": "application/json",
                "X-YouTube-Client-Name": WEB_CLIENT_NAME,
                "X-YouTube-Client-Version": version,
                "Origin": "https://www.youtube.com",
                "Referer": HOME_URL,
            },
        )
        return self.parse(video_id, payload)

    # --- parsing -----------------------------------------------------------

    def parse(self, video_id: str, payload: dict[str, Any]) -> ExpandedVideo:
        two_col = deep_get(payload, "contents", "twoColumnWatchNextResults")
        if not isinstance(two_col, dict):
            raise ExtractorError("missing twoColumnWatchNextResults")

        items = self._result_items(two_col)
        primary = first_dict(items, "videoPrimaryInfoRenderer")
        secondary = first_dict(items, "videoSecondaryInfoRenderer")

        title = runs_text(deep_get(primary, "title")) if primary else None
        if not title:
            title = runs_text(deep_get(payload, "videoDetails", "title"))
        if not title:
            # Last resort: the player overlay always carries the title, even
            # when the primary renderer moves or is A/B-tested away.
            title = runs_text(
                deep_get(
                    payload,
                    "playerOverlays",
                    "playerOverlayRenderer",
                    "videoDetails",
                    "playerOverlayVideoDetailsRenderer",
                    "title",
                )
            )

        description = None
        if secondary:
            description = (
                runs_text(deep_get(secondary, "attributedDescription", "content"))
                or runs_text(deep_get(secondary, "description"))
            )

        published, approx = (None, False)
        if primary:
            published, approx = parse_any(runs_text(deep_get(primary, "dateText")))

        view_count = parse_count(
            runs_text(deep_get(primary, "viewCount", "videoViewCountRenderer", "viewCount"))
        )

        owner = deep_get(secondary, "owner", "videoOwnerRenderer")
        channel_title = runs_text(deep_get(owner, "title"))
        channel_id = deep_get(owner, "navigationEndpoint", "browseEndpoint", "browseId")
        if not channel_title or not channel_id:
            overlay = deep_get(
                payload,
                "playerOverlays",
                "playerOverlayRenderer",
                "videoDetails",
                "playerOverlayVideoDetailsRenderer",
            )
            channel_title = channel_title or runs_text(deep_get(overlay, "subtitle"))
            channel_id = channel_id or deep_get(
                overlay, "subtitle", "runs", 0, "navigationEndpoint", "browseEndpoint", "browseId"
            )

        duration = parse_seconds(runs_text(deep_get(payload, "videoDetails", "lengthSeconds")))

        related = self._parse_related(two_col)

        return ExpandedVideo(
            video_id=video_id,
            title=(title or video_id).strip(),
            description=description,
            channel_id=channel_id,
            channel_title=channel_title,
            published_at=published,
            published_approx=approx,
            duration_s=duration,
            view_count=view_count,
            extracted_by=self.name,
            related=related,
        )

    @staticmethod
    def _result_items(two_col: dict[str, Any]) -> list[Any]:
        """`results.results` is a list in the classic shape and
        `{contents: [...]}` in the current one. Both are live at once."""
        node = deep_get(two_col, "results", "results")
        if isinstance(node, list):
            return node
        contents = deep_get(node, "contents")
        if isinstance(contents, list):
            return contents
        return []

    def _parse_related(self, two_col: dict[str, Any]) -> list[Candidate]:
        results = deep_get(two_col, "secondaryResults", "secondaryResults", "results")
        if not isinstance(results, list):
            raise ExtractorError("missing secondaryResults.results")

        out: list[Candidate] = []
        for item in results:
            if not isinstance(item, dict):
                continue
            if "compactVideoRenderer" in item:
                candidate = self._from_compact_video(item["compactVideoRenderer"])
            elif "lockupViewModel" in item:
                candidate = self._from_lockup(item["lockupViewModel"])
            elif "compactRadioRenderer" in item:
                candidate = self._from_radio(item["compactRadioRenderer"])
            elif "compactPlaylistRenderer" in item:
                candidate = None  # playlists are not videos
            else:
                candidate = None
            if candidate is not None:
                out.append(candidate)
        return out

    def _from_compact_video(self, node: dict[str, Any]) -> Candidate | None:
        video_id = node.get("videoId")
        title = runs_text(node.get("title"))
        if not video_id or not title:
            return None

        published, _ = parse_any(runs_text(node.get("publishedTimeText")))

        byline = deep_get(node, "shortBylineText", "runs")
        channel_title = None
        channel_id = None
        if isinstance(byline, list) and byline:
            first = byline[0]
            channel_title = first.get("text")
            channel_id = deep_get(
                first, "navigationEndpoint", "browseEndpoint", "browseId"
            )

        is_short = False
        overlays = node.get("thumbnailOverlays")
        if isinstance(overlays, list):
            for overlay in overlays:
                style = deep_get(overlay, "thumbnailOverlayTimeStatusRenderer", "style")
                if style == "SHORTS":
                    is_short = True
                    break

        return Candidate(
            video_id=video_id,
            title=title.strip(),
            channel_id=channel_id,
            channel_title=channel_title,
            duration_s=parse_duration(runs_text(node.get("lengthText"))),
            published_at=published,
            published_approx=True,
            view_count=parse_count(runs_text(node.get("viewCountText"))),
            is_short=is_short,
            source="related",
        )

    def _from_lockup(self, node: dict[str, Any]) -> Candidate | None:
        """Newer A/B shape: one `lockupViewModel` per related video.

        This is the shape YouTube currently serves for `next`, and it differs
        from `compactVideoRenderer` in almost every field path. Getting it
        wrong makes related lists silently come back empty — the failure mode
        NewPipe hit in mid-2025.
        """
        content_type = node.get("contentType")
        if content_type not in (None, "LOCKUP_CONTENT_TYPE_VIDEO"):
            return None
        video_id = node.get("contentId")
        meta = deep_get(node, "metadata", "lockupMetadataViewModel")
        title = runs_text(deep_get(meta, "title"))
        if not video_id or not title:
            return None

        channel_title = None
        channel_id = None
        published = None
        view_count = None

        rows = deep_get(meta, "metadata", "contentMetadataViewModel", "metadataRows")
        if isinstance(rows, list):
            for row_index, row in enumerate(rows):
                parts = deep_get(row, "metadataParts")
                if not isinstance(parts, list) or not parts:
                    continue
                if row_index == 0:
                    channel_title = runs_text(parts[0].get("text")) or channel_title
                    channel_id = (
                        deep_get(
                            parts[0], "text", "commandRuns", 0, "onTap",
                            "innertubeCommand", "browseEndpoint", "browseId",
                        )
                        or channel_id
                    )
                for part in parts:
                    label = part.get("accessibilityLabel") or runs_text(part.get("text"))
                    if not isinstance(label, str):
                        continue
                    folded = label.casefold()
                    if view_count is None and "view" in folded:
                        view_count = parse_count(label)
                    elif published is None and "ago" in folded:
                        published, _ = parse_any(label)

        duration = None
        is_short = False
        overlays = (
            deep_get(node, "contentImage", "thumbnailViewModel", "overlays")
            or deep_get(node, "contentImage", "overlays")
            or []
        )
        for overlay in overlays:
            badges = deep_get(overlay, "thumbnailBottomOverlayViewModel", "badges")
            if not isinstance(badges, list):
                continue
            for badge in badges:
                badge_text = deep_get(badge, "thumbnailBadgeViewModel", "text")
                if not isinstance(badge_text, str):
                    continue
                if badge_text.strip().upper() == "SHORTS":
                    is_short = True
                elif duration is None and ":" in badge_text:
                    duration = parse_duration(badge_text)

        return Candidate(
            video_id=video_id,
            title=title.strip(),
            channel_id=channel_id,
            channel_title=channel_title,
            duration_s=duration,
            published_at=published,
            published_approx=True,
            view_count=view_count,
            is_short=is_short,
            source="related",
        )

    def _from_radio(self, node: dict[str, Any]) -> Candidate | None:
        """Auto-generated mix. Not a video, but a strong topical cluster seed."""
        playlist_id = node.get("playlistId")
        title = runs_text(node.get("title"))
        if not playlist_id or not title:
            return None
        return Candidate(
            video_id=f"mix:{playlist_id}",
            title=title.strip(),
            published_approx=True,
            source="mix",
            weight=0.5,
        )


__all__ = ["InnerTubeExtractor"]
