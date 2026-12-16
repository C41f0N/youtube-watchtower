from __future__ import annotations

from dataclasses import dataclass, field
from datetime import datetime


@dataclass(slots=True)
class Candidate:
    """A video discovered from an edge, before it is expanded."""

    video_id: str
    title: str
    channel_id: str | None = None
    channel_title: str | None = None
    duration_s: int | None = None
    published_at: datetime | None = None
    published_approx: bool = True
    view_count: int | None = None
    is_short: bool = False
    source: str = "related"
    weight: float = 1.0

    @property
    def url(self) -> str:
        return f"https://www.youtube.com/watch?v={self.video_id}"


@dataclass(slots=True)
class ExpandedVideo:
    """Full record produced by expanding a video page."""

    video_id: str
    title: str
    description: str | None = None
    channel_id: str | None = None
    channel_title: str | None = None
    published_at: datetime | None = None
    published_approx: bool = False
    duration_s: int | None = None
    lang: str | None = None
    category: str | None = None
    default_lang: str | None = None
    view_count: int | None = None
    is_short: bool = False
    extracted_by: str = "innertube"
    related: list[Candidate] = field(default_factory=list)

    @property
    def url(self) -> str:
        return f"https://www.youtube.com/watch?v={self.video_id}"


@dataclass(slots=True)
class IndexedText:
    text: str
    hashtags: list[str]
    chapter_titles: list[str]


@dataclass(slots=True)
class SeedRecord:
    id: str
    kind: str
    value: str
    centroid: list[float] | None
    weights: dict
    status: str
    channel_only: bool = False


@dataclass(slots=True)
class FrontierItem:
    video_id: str
    seed_id: str | None
    depth: int
    parent_id: str | None
    priority: float


@dataclass(slots=True)
class SearchHit:
    video_id: str
    title: str
    url: str
    channel_id: str | None
    channel_title: str | None
    published_at: datetime | None
    duration_s: int | None
    lang: str | None
    is_short: bool
    score: float
    dense_score: float = 0.0
    trigram_score: float = 0.0
    rerank_score: float | None = None
    graph_score: float = 0.0
