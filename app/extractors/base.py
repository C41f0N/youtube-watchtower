from __future__ import annotations

import asyncio
import random
import re
import time
from typing import Any, Protocol

import httpx

from app.models import Candidate, ExpandedVideo


class ExtractorError(RuntimeError):
    pass


class ExtractorBlocked(ExtractorError):
    """YouTube served a bot check, a consent wall, or an error page."""


class Extractor(Protocol):
    name: str

    async def expand(self, video_id: str) -> ExpandedVideo: ...

    async def close(self) -> None: ...


class RateLimiter:
    """Global minimum interval plus jitter. Crude, but it is what keeps a
    single residential IP alive."""

    def __init__(self, min_interval: float = 1.0, jitter: float = 0.35) -> None:
        self._min_interval = min_interval
        self._jitter = jitter
        self._lock = asyncio.Lock()
        self._next_at = 0.0

    async def wait(self) -> None:
        async with self._lock:
            now = time.monotonic()
            delay = max(0.0, self._next_at - now)
            if delay:
                await asyncio.sleep(delay)
            self._next_at = time.monotonic() + self._min_interval + random.uniform(0, self._jitter)


CONSENT_COOKIE = "CONSENT=YES+cb; SOCS=CAI"

DEFAULT_HEADERS = {
    "Accept-Language": "en-US,en;q=0.9",
    "User-Agent": (
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 "
        "(KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36"
    ),
    "Cookie": CONSENT_COOKIE,
}


def make_client(timeout: float = 20.0) -> httpx.AsyncClient:
    return httpx.AsyncClient(
        timeout=httpx.Timeout(timeout),
        headers=DEFAULT_HEADERS,
        follow_redirects=True,
        http2=False,
    )


async def fetch_json(
    client: httpx.AsyncClient,
    method: str,
    url: str,
    *,
    limiter: RateLimiter | None = None,
    **kwargs: Any,
) -> dict[str, Any]:
    if limiter is not None:
        await limiter.wait()

    response = await client.request(method, url, **kwargs)
    if response.status_code in (429, 403):
        raise ExtractorBlocked(f"{response.status_code} from {url}")
    if response.status_code >= 400:
        raise ExtractorError(f"{response.status_code} from {url}")

    final_host = response.url.host or ""
    if "consent." in final_host:
        raise ExtractorBlocked("redirected to consent wall")

    content_type = response.headers.get("content-type", "")
    if "json" not in content_type:
        raise ExtractorError(f"expected JSON, got {content_type or 'unknown'} from {url}")

    try:
        payload = response.json()
    except ValueError as exc:
        raise ExtractorError(f"invalid JSON from {url}") from exc

    if not isinstance(payload, dict):
        raise ExtractorError(f"unexpected JSON root from {url}")
    return payload


# --- parsing helpers shared by extractors -----------------------------------

def runs_text(node: Any) -> str | None:
    """YouTube text nodes are either {simpleText} or {runs:[{text}]}."""
    if isinstance(node, str):
        return node or None
    if not isinstance(node, dict):
        return None
    if isinstance(node.get("simpleText"), str):
        return node["simpleText"]
    runs = node.get("runs")
    if isinstance(runs, list):
        joined = "".join(r.get("text", "") for r in runs if isinstance(r, dict))
        return joined or None
    if isinstance(node.get("content"), str):
        return node["content"]
    return None


def parse_duration(value: str | None) -> int | None:
    if not value:
        return None
    text = value.strip()
    if not text or ":" not in text:
        return None
    try:
        parts = [int(p) for p in text.split(":")]
    except ValueError:
        return None
    seconds = 0
    for part in parts:
        seconds = seconds * 60 + part
    return seconds


_WORD_MULTIPLIERS = {
    "k": 1_000,
    "thousand": 1_000,
    "m": 1_000_000,
    "mm": 1_000_000,
    "mil": 1_000_000,
    "million": 1_000_000,
    "bn": 1_000_000_000,
    "b": 1_000_000_000,
    "billion": 1_000_000_000,
}
_COUNT_TOKEN_RE = re.compile(r"^([\d.,]+)([a-z]*)$")


def parse_count(value: str | None) -> int | None:
    """Accept `1,234 views`, `1.2M views`, and `14 million views`.

    The third form only appears in accessibility labels, but those labels are
    the only view signal the newer lockup renderer exposes.
    """
    if not value:
        return None
    text = value.replace(",", "").replace("\u00a0", " ").replace(" ", " ").strip()
    lowered = re.sub(r"\bviews?\b", "", text.casefold()).strip()
    if not lowered or lowered.split()[0] in {"no", "none"}:
        return None

    tokens = lowered.split()
    for index, token in enumerate(tokens):
        match = _COUNT_TOKEN_RE.match(token)
        if not match:
            continue
        try:
            base = float(match.group(1))
        except ValueError:
            continue
        suffix = match.group(2)
        if not suffix and index + 1 < len(tokens):
            suffix = tokens[index + 1]
        multiplier = _WORD_MULTIPLIERS.get(suffix.rstrip("."), 1)
        return int(base * multiplier)
    return None


def deep_get(node: Any, *path: str | int) -> Any:
    current = node
    for key in path:
        if isinstance(key, int):
            if not isinstance(current, list) or key >= len(current):
                return None
            current = current[key]
        else:
            if not isinstance(current, dict):
                return None
            current = current.get(key)
        if current is None:
            return None
    return current


def parse_seconds(value: str | None) -> int | None:
    """`videoDetails.lengthSeconds` is a plain integer string, not mm:ss."""
    if not value:
        return None
    text = value.strip()
    if text.isdigit():
        return int(text)
    return parse_duration(text)


def first_dict(items: Any, key: str) -> dict[str, Any] | None:
    if not isinstance(items, list):
        return None
    for item in items:
        if isinstance(item, dict) and key in item:
            return item[key]
    return None


__all__ = [
    "Candidate",
    "ExpandedVideo",
    "Extractor",
    "ExtractorBlocked",
    "ExtractorError",
    "RateLimiter",
    "deep_get",
    "fetch_json",
    "first_dict",
    "make_client",
    "parse_count",
    "parse_duration",
    "runs_text",
]
