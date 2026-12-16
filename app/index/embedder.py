from __future__ import annotations

import asyncio
import hashlib
import math
import re
import unicodedata
from collections.abc import Sequence
from typing import Protocol

import numpy as np

_TOKEN_RE = re.compile(r"[\w\u00c0-\u024f\u0370-\u03ff\u0400-\u04ff\u0590-\u05ff"
                       r"\u0600-\u06ff\u0900-\u097f\u3040-\u30ff\u4e00-\u9fff"
                       r"\uac00-\ud7af]+", re.UNICODE)


class Embedder(Protocol):
    name: str
    dim: int

    async def embed(self, texts: Sequence[str]) -> list[list[float]]: ...

    def embed_text_hash(self, text: str) -> str: ...


def _hash_to_index(token: str, dim: int) -> int:
    digest = hashlib.blake2b(token.encode("utf-8"), digest_size=8).digest()
    return int.from_bytes(digest, "big") % dim


def normalize_vector(vector: np.ndarray) -> np.ndarray:
    norm = float(np.linalg.norm(vector))
    if norm == 0.0:
        return vector
    return vector / norm


def truncate_and_normalize(vector: Sequence[float], dim: int) -> list[float]:
    """Matryoshka truncation: keep the first `dim` components, renormalize."""
    arr = np.asarray(vector, dtype=np.float32)
    if arr.size < dim:
        padded = np.zeros(dim, dtype=np.float32)
        padded[: arr.size] = arr
        arr = padded
    else:
        arr = arr[:dim]
    return normalize_vector(arr).tolist()


class HashingEmbedder:
    """Deterministic lexical embedding with no model download.

    Used for development, tests, and CI. It is genuinely useful for exact-term
    matching but has none of a transformer's semantic or cross-lingual
    behaviour — do not ship it as the production embedder.
    """

    name = "hashing"

    def __init__(self, dim: int = 512) -> None:
        self.dim = dim

    async def embed(self, texts: Sequence[str]) -> list[list[float]]:
        return [self._embed_one(text) for text in texts]

    def _embed_one(self, text: str) -> list[float]:
        vector = np.zeros(self.dim, dtype=np.float32)
        normalized = unicodedata.normalize("NFKC", text).casefold()
        tokens = _TOKEN_RE.findall(normalized)
        if not tokens:
            return vector.tolist()

        for token in tokens:
            vector[_hash_to_index(token, self.dim)] += 1.0
            for n in (3, 4):
                if len(token) < n:
                    continue
                for i in range(len(token) - n + 1):
                    gram = token[i : i + n]
                    vector[_hash_to_index(gram, self.dim)] += 0.35

        return normalize_vector(vector).tolist()

    def embed_text_hash(self, text: str) -> str:
        payload = f"{self.name}:{self.dim}:{text}".encode()
        return hashlib.sha256(payload).hexdigest()[:32]


class SentenceTransformerEmbedder:
    """Production embedder. gte-multilingual-base (768d) truncated to 512d.

    The forward pass is the entire cost of indexing, so batching matters more
    than anything else on CPU: at batch 1 the model is memory-bandwidth bound
    reloading ~305 MB of weights per call.
    """

    def __init__(
        self,
        model_name: str = "Alibaba-NLP/gte-multilingual-base",
        dim: int = 512,
        batch_size: int = 32,
        version: int = 1,
    ) -> None:
        self.name = f"st:{model_name}"
        self.model_name = model_name
        self.dim = dim
        self.batch_size = batch_size
        self.version = version
        self._model = None

    def _load(self):
        if self._model is not None:
            return self._model
        try:
            from sentence_transformers import SentenceTransformer
        except ImportError as exc:  # pragma: no cover - optional dependency
            raise RuntimeError(
                "sentence-transformers is not installed. "
                "Install with: pip install '.[embed]'"
            ) from exc
        self._model = SentenceTransformer(self.model_name, trust_remote_code=True)
        return self._model

    async def embed(self, texts: Sequence[str]) -> list[list[float]]:
        if not texts:
            return []
        return await asyncio.to_thread(self._embed_sync, list(texts))

    def _embed_sync(self, texts: list[str]) -> list[list[float]]:
        model = self._load()
        vectors = model.encode(
            texts,
            batch_size=self.batch_size,
            normalize_embeddings=True,
            convert_to_numpy=True,
            show_progress_bar=False,
        )
        return [truncate_and_normalize(v, self.dim) for v in vectors]

    def embed_text_hash(self, text: str) -> str:
        payload = f"{self.name}:{self.version}:{self.dim}:{text}".encode()
        return hashlib.sha256(payload).hexdigest()[:32]


def get_embedder(
    provider: str,
    *,
    model: str = "Alibaba-NLP/gte-multilingual-base",
    dim: int = 512,
    batch_size: int = 32,
    version: int = 1,
) -> Embedder:
    if provider == "hashing":
        return HashingEmbedder(dim=dim)
    if provider in ("sentence-transformers", "st"):
        return SentenceTransformerEmbedder(
            model_name=model, dim=dim, batch_size=batch_size, version=version
        )
    raise ValueError(f"unknown embed provider: {provider}")


def cosine(a: Sequence[float], b: Sequence[float]) -> float:
    va = np.asarray(a, dtype=np.float32)
    vb = np.asarray(b, dtype=np.float32)
    denom = float(np.linalg.norm(va) * np.linalg.norm(vb))
    if denom == 0.0:
        return 0.0
    return float(np.dot(va, vb) / denom)


def mean_vector(vectors: Sequence[Sequence[float]]) -> list[float]:
    if not vectors:
        raise ValueError("mean_vector requires at least one vector")
    stacked = np.asarray(vectors, dtype=np.float32)
    return normalize_vector(stacked.mean(axis=0)).tolist()


def ewma(old: Sequence[float] | None, new: Sequence[float], alpha: float = 0.03) -> list[float]:
    if old is None or not old:
        return normalize_vector(np.asarray(new, dtype=np.float32)).tolist()
    old_arr = np.asarray(old, dtype=np.float32)
    new_arr = np.asarray(new, dtype=np.float32)
    blended = (1.0 - alpha) * old_arr + alpha * new_arr
    return normalize_vector(blended).tolist()


def l2_norm(vector: Sequence[float]) -> float:
    return math.sqrt(sum(float(x) * float(x) for x in vector))


__all__ = [
    "Embedder",
    "HashingEmbedder",
    "SentenceTransformerEmbedder",
    "cosine",
    "ewma",
    "get_embedder",
    "mean_vector",
    "truncate_and_normalize",
]
