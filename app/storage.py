"""Value encoding for SQLite.

SQLite has no arrays, no timestamptz, and no vector type. Everything crossing
this module is converted explicitly so the rest of the application only ever
sees Python types.
"""

from __future__ import annotations

import json
import zlib
from collections.abc import Sequence
from datetime import UTC, datetime
from typing import Any

import numpy as np

# --- time -------------------------------------------------------------------

def to_ts(value: datetime | None) -> int | None:
    if value is None:
        return None
    if value.tzinfo is None:
        value = value.replace(tzinfo=UTC)
    return int(value.timestamp())


def from_ts(value: Any) -> datetime | None:
    if value is None:
        return None
    return datetime.fromtimestamp(int(value), tz=UTC)


def now_ts() -> int:
    return int(datetime.now(UTC).timestamp())


# --- json -------------------------------------------------------------------

def encode_json(value: Any) -> str:
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"))


def decode_json_list(value: Any) -> list:
    if value is None:
        return []
    if isinstance(value, list):
        return value
    try:
        parsed = json.loads(value)
    except (TypeError, ValueError):
        return []
    return parsed if isinstance(parsed, list) else []


def decode_json_object(value: Any) -> dict:
    if value is None:
        return {}
    if isinstance(value, dict):
        return value
    try:
        parsed = json.loads(value)
    except (TypeError, ValueError):
        return {}
    return parsed if isinstance(parsed, dict) else {}


# --- description ------------------------------------------------------------

def compress_text(text: str | None) -> bytes | None:
    """Descriptions dominate row size (~1.5 KB each) and are read only for
    rerank candidates, so zlib is nearly free here."""
    if text is None:
        return None
    return zlib.compress(text.encode("utf-8"), level=6)


def decompress_text(blob: Any) -> str | None:
    if blob is None:
        return None
    if isinstance(blob, str):
        return blob
    try:
        return zlib.decompress(bytes(blob)).decode("utf-8", "replace")
    except zlib.error:
        return bytes(blob).decode("utf-8", "replace")


# --- vectors ----------------------------------------------------------------

def encode_vector(vector: Sequence[float] | None) -> bytes | None:
    if vector is None:
        return None
    return np.asarray(vector, dtype=np.float32).tobytes()


def decode_vector(blob: Any) -> list[float] | None:
    if blob is None:
        return None
    if isinstance(blob, list):
        return blob
    return np.frombuffer(bytes(blob), dtype=np.float32).astype(np.float32).tolist()
