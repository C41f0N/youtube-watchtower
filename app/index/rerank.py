from __future__ import annotations

import asyncio
import logging
from collections.abc import Sequence
from typing import Protocol

log = logging.getLogger(__name__)


class Reranker(Protocol):
    name: str

    async def rerank(
        self, query: str, documents: Sequence[tuple[str, str]]
    ) -> dict[str, float]: ...


class NoopReranker:
    name = "none"

    async def rerank(
        self, query: str, documents: Sequence[tuple[str, str]]
    ) -> dict[str, float]:
        return {}


class CrossEncoderReranker:
    """Cross-encoder over stored descriptions.

    This is where description signal is recovered: the description is stored
    unembedded and read only for the ~50 candidates that matter for a query.
    Cheap on a per-query basis, impossible at 100M-document index time.
    """

    def __init__(
        self,
        model_name: str = "cross-encoder/mmarco-mMiniLMv2-L12-H384-v1",
        *,
        max_chars: int = 256,
    ) -> None:
        self.name = f"ce:{model_name}"
        self.model_name = model_name
        self.max_chars = max_chars
        self._model = None

    def _load(self):
        if self._model is not None:
            return self._model
        try:
            from sentence_transformers import CrossEncoder
        except ImportError as exc:  # pragma: no cover - optional dependency
            raise RuntimeError(
                "sentence-transformers is not installed. "
                "Install with: pip install '.[embed-st]'"
            ) from exc
        self._model = CrossEncoder(self.model_name)
        return self._model

    async def rerank(
        self, query: str, documents: Sequence[tuple[str, str]]
    ) -> dict[str, float]:
        if not documents:
            return {}
        return await asyncio.to_thread(self._rerank_sync, query, list(documents))

    def _rerank_sync(self, query: str, documents: list[tuple[str, str]]) -> dict[str, float]:
        model = self._load()
        pairs = [(query, text[: self.max_chars]) for _, text in documents]
        scores = model.predict(pairs, show_progress_bar=False)
        return {
            video_id: float(score)
            for (video_id, _), score in zip(documents, scores, strict=False)
        }


def get_reranker(provider: str, *, model: str, max_chars: int = 256) -> Reranker:
    if provider in ("none", "", None):
        return NoopReranker()
    if provider in ("cross-encoder", "ce"):
        return CrossEncoderReranker(model, max_chars=max_chars)
    raise ValueError(f"unknown rerank provider: {provider}")


__all__ = ["CrossEncoderReranker", "NoopReranker", "Reranker", "get_reranker"]
