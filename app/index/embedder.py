from __future__ import annotations

import asyncio
import hashlib
import math
import os
import re
import threading
import unicodedata
from collections.abc import Sequence
from pathlib import Path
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
            import torch
            from sentence_transformers import SentenceTransformer
        except ImportError as exc:  # pragma: no cover - optional dependency
            raise RuntimeError(
                "sentence-transformers is not installed. "
                "Install with: pip install '.[embed-st]'"
            ) from exc
        # The checkpoint is fp16. On CPU that runs the whole graph in emulated
        # half precision (~25x slower: 0.2 vs 5 titles/s on a 4-core i5), so
        # force fp32 unless a GPU is actually available.
        model_kwargs = None if torch.cuda.is_available() else {"dtype": torch.float32}
        self._model = SentenceTransformer(
            self.model_name, trust_remote_code=True, model_kwargs=model_kwargs
        )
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


class OnnxEmbedder:
    """Production embedder: gte-multilingual-base, int8 ONNX Runtime.

    Same 768d model / 512d Matryoshka truncation as the sentence-transformers
    path, but the weights are ~340 MB instead of ~1.2 GB fp32 and there is no
    torch process overhead. On a 4-core CPU this keeps RSS around 0.7-0.9 GB
    (versus ~2.3 GB with torch) and runs queries in ~30 ms.

    The exported graph already emits a pooled, L2-normalised
    `sentence_embedding` (GTE's CLS-token pooling is baked in), so the only
    post-processing needed is the same 512d truncate + renormalise the previous
    embedder applied.
    """

    def __init__(
        self,
        model_name: str = "onnx-community/gte-multilingual-base",
        dim: int = 512,
        batch_size: int = 32,
        version: int = 1,
        *,
        threads: int | None = None,
        max_length: int = 512,
    ) -> None:
        self.name = f"onnx:{model_name}"
        self.model_name = model_name
        self.dim = dim
        self.batch_size = batch_size
        self.version = version
        self.max_length = max_length
        self.threads = threads or min(4, os.cpu_count() or 1)
        self._session = None
        self._tokenizer = None
        self._load_lock = threading.Lock()

    def _resolve_model_dir(self) -> str:
        local = Path(self.model_name).expanduser()
        if local.is_dir():
            return str(local)

        from huggingface_hub import snapshot_download
        from huggingface_hub.errors import LocalEntryNotFoundError

        patterns = [
            "onnx/model_int8.onnx",
            "config.json",
            "tokenizer.json",
            "tokenizer_config.json",
            "special_tokens_map.json",
        ]
        try:
            return snapshot_download(
                self.model_name,
                allow_patterns=patterns,
                local_files_only=True,
            )
        except LocalEntryNotFoundError:
            return snapshot_download(self.model_name, allow_patterns=patterns)

    def _load(self):
        if self._session is not None and self._tokenizer is not None:
            return self._session, self._tokenizer
        with self._load_lock:
            if self._session is not None and self._tokenizer is not None:
                return self._session, self._tokenizer
            return self._load_locked()

    def _load_locked(self):
        try:
            import onnxruntime as ort
            from tokenizers import Tokenizer
        except ImportError as exc:  # pragma: no cover - optional dependency
            raise RuntimeError(
                "onnxruntime/tokenizers is not installed. "
                "Install with: pip install '.[embed]'"
            ) from exc

        root = Path(self._resolve_model_dir())
        onnx_path = root / "onnx" / "model_int8.onnx"
        if not onnx_path.is_file():
            raise RuntimeError(f"int8 ONNX model not found at {onnx_path}")

        tokenizer = Tokenizer.from_file(str(root / "tokenizer.json"))
        tokenizer.enable_truncation(max_length=self.max_length)

        options = ort.SessionOptions()
        # The default CPU arena keeps freed allocations around (~hundreds of MB
        # at batch 32). We are throughput-bound on one model, not sawtooth.
        options.enable_cpu_mem_arena = False
        options.intra_op_num_threads = self.threads
        options.inter_op_num_threads = 1
        session = ort.InferenceSession(
            str(onnx_path),
            sess_options=options,
            providers=["CPUExecutionProvider"],
        )
        self._session = session
        self._tokenizer = tokenizer
        return session, tokenizer

    async def embed(self, texts: Sequence[str]) -> list[list[float]]:
        if not texts:
            return []
        return await asyncio.to_thread(self._embed_sync, list(texts))

    def _embed_sync(self, texts: list[str]) -> list[list[float]]:
        session, tokenizer = self._load()
        encoded = tokenizer.encode_batch(texts)
        # Group by length before padding: one 512-token title in a mixed batch
        # otherwise makes ONNX compute 31 copies of padding. Outputs are put
        # back in caller order.
        order = sorted(range(len(encoded)), key=lambda i: len(encoded[i].ids))
        out: list[list[float]] = [[] for _ in texts]
        for start in range(0, len(order), self.batch_size):
            chunk = order[start : start + self.batch_size]
            width = max(len(encoded[i].ids) for i in chunk)
            input_ids = np.ones((len(chunk), width), dtype=np.int64)  # <pad> = 1
            attention_mask = np.zeros((len(chunk), width), dtype=np.int64)
            for row, index in enumerate(chunk):
                ids = encoded[index].ids
                input_ids[row, : len(ids)] = ids
                attention_mask[row, : len(ids)] = 1
            (vectors,) = session.run(
                ["sentence_embedding"],
                {"input_ids": input_ids, "attention_mask": attention_mask},
            )
            for row, index in enumerate(chunk):
                out[index] = truncate_and_normalize(vectors[row], self.dim)
        return out

    def embed_text_hash(self, text: str) -> str:
        payload = f"{self.name}:{self.version}:{self.dim}:{text}".encode()
        return hashlib.sha256(payload).hexdigest()[:32]


def get_embedder(
    provider: str,
    *,
    model: str | None = None,
    dim: int = 512,
    batch_size: int = 32,
    version: int = 1,
) -> Embedder:
    if provider == "hashing":
        return HashingEmbedder(dim=dim)
    if provider in ("onnx", "onnx-int8"):
        return OnnxEmbedder(
            model_name=model or "onnx-community/gte-multilingual-base",
            dim=dim,
            batch_size=batch_size,
            version=version,
        )
    if provider in ("sentence-transformers", "st"):
        return SentenceTransformerEmbedder(
            model_name=model or "Alibaba-NLP/gte-multilingual-base",
            dim=dim,
            batch_size=batch_size,
            version=version,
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
    "OnnxEmbedder",
    "SentenceTransformerEmbedder",
    "cosine",
    "ewma",
    "get_embedder",
    "mean_vector",
    "truncate_and_normalize",
]
