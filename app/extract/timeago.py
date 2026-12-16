"""Parse YouTube's relative timestamps into approximate absolute ones.

Related-video shelves only expose strings like "3 months ago". The focused
crawler needs *some* recency signal, so we anchor the string to fetch time.
The result is flagged `published_approx=True` and corrected to an exact value
when the video is actually expanded.
"""

from __future__ import annotations

import re
from datetime import UTC, datetime, timedelta

_UNIT_SECONDS = {
    "second": 1,
    "minute": 60,
    "hour": 3600,
    "day": 86400,
    "week": 604800,
    "month": 2629800,   # 30.4375 days
    "year": 31557600,   # 365.25 days
}

_REL_RE = re.compile(
    r"(?:(?P<prefix>streamed|premiered|uploaded|published)\s+)?"
    r"(?P<num>\d+|an?|one)\s*"
    r"(?P<unit>second|minute|hour|day|week|month|year)s?\s+ago",
    re.IGNORECASE,
)

_WORD_NUMBERS = {"a": 1, "an": 1, "one": 1}

# Compact form used in the newer lockup metadata: "6d ago", "2h ago", "3mo ago".
_COMPACT_RE = re.compile(
    r"(?P<num>\d+)\s*(?P<unit>mo|[smhdwy])\s+ago", re.IGNORECASE
)
_COMPACT_UNITS = {
    "s": "second",
    "m": "minute",
    "h": "hour",
    "d": "day",
    "w": "week",
    "mo": "month",
    "y": "year",
}


def parse_relative(value: str | None, *, now: datetime | None = None) -> datetime | None:
    if not value:
        return None
    match = _REL_RE.search(value)
    if match:
        now = now or datetime.now(UTC)
        raw_num = match.group("num").lower()
        amount = _WORD_NUMBERS.get(raw_num)
        if amount is None:
            try:
                amount = int(raw_num)
            except ValueError:
                return None
        unit = match.group("unit").lower()
        delta = timedelta(seconds=_UNIT_SECONDS[unit] * amount)
        return now - delta

    compact = _COMPACT_RE.search(value)
    if not compact:
        return None
    now = now or datetime.now(UTC)
    unit = _COMPACT_UNITS[compact.group("unit").lower()]
    delta = timedelta(seconds=_UNIT_SECONDS[unit] * int(compact.group("num")))
    return now - delta


def parse_absolute(value: str | None) -> datetime | None:
    """Accept the handful of absolute formats YouTube emits."""
    if not value:
        return None
    text = value.strip()
    # `dateText` is often "Premiered Mar 5, 2024" / "Streamed 12 Apr 2023".
    for prefix in ("premiered ", "streamed ", "uploaded ", "published ", "started "):
        if text.casefold().startswith(prefix):
            text = text[len(prefix) :].strip()
            break
    if text.casefold().endswith(" views"):
        text = text[: -len(" views")].strip()
    for fmt in (
        "%Y-%m-%d",
        "%Y-%m-%dT%H:%M:%S%z",
        "%Y-%m-%dT%H:%M:%SZ",
        "%b %d, %Y",
        "%d %b %Y",
        "%B %d, %Y",
        "%d %B %Y",
    ):
        try:
            parsed = datetime.strptime(text, fmt)
        except ValueError:
            continue
        if parsed.tzinfo is None:
            parsed = parsed.replace(tzinfo=UTC)
        return parsed
    return None


def parse_any(value: str | None, *, now: datetime | None = None) -> tuple[datetime | None, bool]:
    """Return (timestamp, is_approximate)."""
    exact = parse_absolute(value)
    if exact is not None:
        return exact, False
    approx = parse_relative(value, now=now)
    if approx is not None:
        return approx, True
    return None, False
