"""Focused-crawler scoring.

Pure functions only — no I/O — so the ranking policy is testable and runs are
reproducible from the frozen weights stored on the seed.

The job of this module is to answer one question: given a candidate video
discovered from an edge, how much do we want to expand it next? Two mechanisms
do the work:

  * a weighted score that orders the frontier
  * hard gates that reject candidates outright

The gates matter more than the weights. Weights decide ordering among things
you already decided to crawl; gates decide what is in scope at all.
"""

from __future__ import annotations

import math
import random
from collections.abc import Sequence
from dataclasses import dataclass
from datetime import UTC, datetime

from app.index.embedder import cosine


@dataclass(frozen=True, slots=True)
class Weights:
    fit: float = 1.0
    parent: float = 0.5
    channel: float = 0.3
    fresh: float = 0.2
    pop: float = 0.1
    dup: float = 0.8
    depth: float = 0.15
    tau_days: float = 365.0

    @classmethod
    def from_dict(cls, data: dict | None) -> Weights:
        if not data:
            return cls()
        known = {f for f in cls.__dataclass_fields__}  # type: ignore[attr-defined]
        return cls(**{k: float(v) for k, v in data.items() if k in known})


@dataclass(frozen=True, slots=True)
class Gates:
    theta_min: float = 0.35
    depth_max: int = 8
    channel_cap: float = 0.25
    channel_cap_min_sample: int = 50


@dataclass(slots=True)
class ScoreInputs:
    fit_sim: float
    parent_sim: float
    same_channel: bool
    published_at: datetime | None
    view_count: int | None
    dup_sim: float
    depth: int
    parent_fanout: int = 0


@dataclass(slots=True)
class ScoreBreakdown:
    total: float
    fit: float
    parent: float
    channel: float
    fresh: float
    pop: float
    dup: float
    depth: float


def freshness(published_at: datetime | None, *, tau_days: float, now: datetime | None = None) -> float:
    if published_at is None:
        return 0.0
    now = now or datetime.now(UTC)
    if published_at.tzinfo is None:
        published_at = published_at.replace(tzinfo=UTC)
    age_days = max(0.0, (now - published_at).total_seconds() / 86400.0)
    if tau_days <= 0:
        return 0.0
    return math.exp(-age_days / tau_days)


def popularity(view_count: int | None) -> float:
    if not view_count or view_count <= 0:
        return 0.0
    return math.log1p(view_count) / 20.0


def fanout_factor(children: int) -> float:
    """A parent that has already produced many children is less informative."""
    return 1.0 / (1.0 + math.log1p(max(0, children)))


def score_candidate(
    inputs: ScoreInputs,
    weights: Weights = Weights(),
    *,
    now: datetime | None = None,
) -> ScoreBreakdown:
    fit = weights.fit * inputs.fit_sim
    parent = weights.parent * inputs.parent_sim * fanout_factor(inputs.parent_fanout)
    channel = weights.channel * (1.0 if inputs.same_channel else 0.0)
    fresh = weights.fresh * freshness(
        inputs.published_at, tau_days=weights.tau_days, now=now
    )
    pop = weights.pop * popularity(inputs.view_count)
    dup = -weights.dup * max(0.0, inputs.dup_sim)
    depth = -weights.depth * max(0, inputs.depth)

    total = fit + parent + channel + fresh + pop + dup + depth
    return ScoreBreakdown(
        total=total,
        fit=fit,
        parent=parent,
        channel=channel,
        fresh=fresh,
        pop=pop,
        dup=dup,
        depth=depth,
    )


def gate_candidate(
    *,
    fit_sim: float,
    depth: int,
    same_channel_count: int,
    total_pending: int,
    gates: Gates = Gates(),
) -> tuple[bool, str | None]:
    """Hard scope control. Returns (accepted, reject_reason)."""
    if depth > gates.depth_max:
        return False, "depth"
    if fit_sim < gates.theta_min:
        return False, "drift"
    if (
        total_pending >= gates.channel_cap_min_sample
        and total_pending > 0
        and (same_channel_count / total_pending) > gates.channel_cap
    ):
        return False, "channel_cap"
    return True, None


def mmr_select(
    scores: dict[str, float],
    embeddings: dict[str, Sequence[float]],
    *,
    k: int,
    lam: float = 0.7,
    temperature: float = 0.0,
    rng: random.Random | None = None,
) -> list[str]:
    """Maximal marginal relevance selection.

    Argmax over a recommendation shelf walks one popular chain and produces
    hundreds of near-identical videos. Selecting from a diversified top-k is
    what makes a focused crawl accumulate a *domain* instead of re-walking a
    single path.

    `temperature > 0` switches from deterministic MMR to softmax sampling over
    the adjusted scores, which adds exploration.
    """
    if not scores:
        return []

    remaining = dict(scores)
    picked: list[str] = []
    k = min(k, len(remaining))

    while remaining and len(picked) < k:
        adjusted: dict[str, float] = {}
        for video_id, base in remaining.items():
            vector = embeddings.get(video_id)
            if vector is None or not picked:
                penalty = 0.0
            else:
                penalty = max(cosine(vector, embeddings[p]) for p in picked if p in embeddings)
            adjusted[video_id] = base - lam * penalty

        if temperature <= 0:
            best = max(adjusted, key=adjusted.get)
        else:
            rng = rng or random.Random()
            items = list(adjusted.items())
            peak = max(score for _, score in items)
            weights = [math.exp((score - peak) / temperature) for _, score in items]
            best = rng.choices([vid for vid, _ in items], weights=weights, k=1)[0]

        picked.append(best)
        remaining.pop(best, None)

    return picked


__all__ = [
    "Gates",
    "ScoreBreakdown",
    "ScoreInputs",
    "Weights",
    "fanout_factor",
    "freshness",
    "gate_candidate",
    "mmr_select",
    "popularity",
    "score_candidate",
]
