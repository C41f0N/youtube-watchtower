"""Channel RSS refresh.

Every public channel exposes 15 recent uploads as Atom, with no auth, no quota,
and no InnerTube fragility. This is the cheapest reliable freshness signal
available and carries the entire delta-refresh requirement.

Hard limit: 15 entries, no pagination. Poll at least every 15 minutes or lose
uploads from high-volume channels.
"""

from __future__ import annotations

import logging
import xml.etree.ElementTree as ET
from datetime import UTC, datetime

from app.extract.timeago import parse_absolute
from app.extractors.base import ExtractorError, make_client

log = logging.getLogger(__name__)

ATOM = "{http://www.w3.org/2005/Atom}"
YT = "{http://www.youtube.com/xml/schemas/2015}"
MEDIA = "{http://search.yahoo.com/mrss/}"

FEED_URL = "https://www.youtube.com/feeds/videos.xml?channel_id={channel_id}"
UPLOAD_PLAYLIST_URL = "https://www.youtube.com/feeds/videos.xml?playlist_id=UULF{channel_id}"


def uploads_playlist_id(channel_id: str, *, include_shorts: bool = False) -> str:
    """UCxxxx -> UUxxxx (all) / UULFxxxx (no Shorts) / UUSHxxxx (Shorts only)."""
    if not channel_id.startswith("UC"):
        return channel_id
    suffix = channel_id[2:]
    return ("UU" if include_shorts else "UULF") + suffix


class RssExtractor:
    name = "rss"

    def __init__(self, *, timeout: float = 20.0) -> None:
        self.client = make_client(timeout)

    async def close(self) -> None:
        await self.client.aclose()

    async def channel_feed(
        self,
        channel_id: str,
        *,
        include_shorts: bool = False,
        since: datetime | None = None,
    ) -> list[dict]:
        url = FEED_URL.format(channel_id=uploads_playlist_id(channel_id, include_shorts=include_shorts))
        response = await self.client.get(url)
        if response.status_code == 404:
            # Channel may not exist under that prefix; fall back to the plain feed.
            response = await self.client.get(FEED_URL.format(channel_id=channel_id))
        if response.status_code >= 400:
            raise ExtractorError(f"RSS {response.status_code} for {channel_id}")
        return self.parse(response.text, since=since)

    def parse(self, xml_text: str, *, since: datetime | None = None) -> list[dict]:
        try:
            root = ET.fromstring(xml_text)
        except ET.ParseError as exc:
            raise ExtractorError("invalid RSS XML") from exc

        channel_title = None
        title_node = root.find(f"{ATOM}title")
        if title_node is not None and title_node.text:
            channel_title = title_node.text.strip()

        out: list[dict] = []
        for entry in root.findall(f"{ATOM}entry"):
            video_id = entry.findtext(f"{YT}videoId")
            title = entry.findtext(f"{ATOM}title")
            if not video_id or not title:
                continue
            published = parse_absolute(entry.findtext(f"{ATOM}published"))
            if since and published and published <= since:
                continue
            description = entry.findtext(f"{MEDIA}description")
            stats = entry.find(f"{MEDIA}statistics")
            views = None
            if stats is not None:
                try:
                    views = int(stats.get("views", ""))
                except ValueError:
                    views = None
            channel_id = entry.findtext(f"{YT}channelId")
            out.append(
                {
                    "video_id": video_id,
                    "title": title.strip(),
                    "description": description,
                    "channel_id": channel_id,
                    "channel_title": channel_title,
                    "published_at": published or datetime.now(UTC),
                    "published_approx": published is None,
                    "view_count": views,
                }
            )
        return out


__all__ = ["RssExtractor", "uploads_playlist_id"]
