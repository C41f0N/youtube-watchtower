"""yt-dlp back-catalog enumeration.

`--flat-playlist` walks an entire channel without downloading anything: IDs,
titles, durations. This is the only way to get a full history (RSS caps at 15,
InnerTube paginates and is fragile). Run once per channel seed.
"""

from __future__ import annotations

import asyncio
import json
import logging
import shutil

from app.extractors.base import ExtractorError

log = logging.getLogger(__name__)


def available() -> bool:
    return shutil.which("yt-dlp") is not None


def _channel_url(value: str) -> str:
    """Always target the uploads tab.

    A bare channel URL resolves to the home tab, whose flat entries are
    sectioned playlists rather than videos — the classic "why did yt-dlp only
    return 11 items" trap.
    """
    if value.startswith("http"):
        return value
    if value.startswith("UC") and len(value) == 24:
        return f"https://www.youtube.com/channel/{value}/videos"
    if value.startswith("@"):
        return f"https://www.youtube.com/{value}/videos"
    return f"https://www.youtube.com/@{value}/videos"


class YtDlpExtractor:
    name = "ytdlp"

    def __init__(self, *, timeout: float = 120.0, limit: int | None = None) -> None:
        self.timeout = timeout
        self.limit = limit

    async def close(self) -> None:  # parity with the other extractors
        return None

    async def channel_videos(self, channel: str) -> list[dict]:
        if not available():
            raise ExtractorError("yt-dlp is not installed")

        url = _channel_url(channel)
        args = [
            "yt-dlp",
            "--flat-playlist",
            "--dump-single-json",
            "--no-warnings",
            "--ignore-errors",
            "--extractor-args",
            "youtubetab:approximate_date",
        ]
        if self.limit:
            args += ["--playlist-end", str(self.limit)]
        args.append(url)

        process = await asyncio.create_subprocess_exec(
            *args,
            stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.PIPE,
        )
        try:
            stdout, stderr = await asyncio.wait_for(
                process.communicate(), timeout=self.timeout
            )
        except TimeoutError:
            process.kill()
            await process.wait()
            raise ExtractorError("yt-dlp timed out")

        if process.returncode != 0 and not stdout:
            message = stderr.decode("utf-8", "replace").strip()[:500]
            raise ExtractorError(f"yt-dlp failed: {message}")

        try:
            payload = json.loads(stdout.decode("utf-8", "replace"))
        except json.JSONDecodeError as exc:
            raise ExtractorError("yt-dlp produced invalid JSON") from exc

        entries = payload.get("entries") or []
        channel_id = payload.get("channel_id") or payload.get("id")
        channel_title = payload.get("channel") or payload.get("title")

        out: list[dict] = []
        for entry in entries:
            if not isinstance(entry, dict):
                continue
            video_id = entry.get("id")
            title = entry.get("title")
            if not video_id or not title or video_id.startswith("UC"):
                continue
            out.append(
                {
                    "video_id": video_id,
                    "title": title.strip(),
                    "description": None,
                    "channel_id": entry.get("channel_id") or channel_id,
                    "channel_title": entry.get("channel") or channel_title,
                    "duration_s": entry.get("duration"),
                    "view_count": entry.get("view_count"),
                    "published_approx": True,
                }
            )
        return out


__all__ = ["YtDlpExtractor", "available"]
