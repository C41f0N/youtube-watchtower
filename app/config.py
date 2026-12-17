from __future__ import annotations

from functools import lru_cache

from pydantic_settings import BaseSettings, SettingsConfigDict


class Settings(BaseSettings):
    model_config = SettingsConfigDict(
        env_prefix="WATCHTOWER_", env_file=".env", extra="ignore"
    )

    # Storage — one file, no server.
    db_path: str = "data/watchtower.db"
    sqlite_busy_timeout_ms: int = 5000

    # Embeddings
    embed_provider: str = "hashing"  # hashing | onnx | sentence-transformers
    embed_model: str = "onnx-community/gte-multilingual-base"
    embed_dim: int = 512
    embed_batch: int = 32
    embed_version: int = 1

    # Reranker
    rerank_provider: str = "none"  # none | cross-encoder
    rerank_model: str = "cross-encoder/mmarco-mMiniLMv2-L12-H384-v1"
    rerank_candidates: int = 50
    rerank_max_chars: int = 256

    # Extractor
    hl: str = "en"
    gl: str = "US"
    piped_url: str = ""
    fetch_timeout: float = 20.0
    min_request_interval: float = 1.0

    # Crawler
    crawl_concurrency: int = 2
    frontier_batch: int = 20
    lease_seconds: int = 90
    theta_min: float = 0.35
    depth_max: int = 8
    channel_cap: float = 0.25
    priority_floor: float = 0.05

    # Retrieval
    dense_limit: int = 100
    dense_min_score: float = 0.0
    lexical_limit: int = 300
    trigram_threshold: float = 0.30
    rrf_k: int = 60
    graph_boost: float = 0.02


@lru_cache
def get_settings() -> Settings:
    return Settings()
