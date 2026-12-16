import pytest

from app.index.embedder import HashingEmbedder, cosine, ewma, mean_vector, truncate_and_normalize
from app.index.search import rrf_fuse


def test_hashing_embedder_is_deterministic():
    embedder = HashingEmbedder(dim=64)
    import asyncio

    a = asyncio.run(embedder.embed(["hello world"]))[0]
    b = asyncio.run(embedder.embed(["hello world"]))[0]
    assert a == b
    assert len(a) == 64


def test_hashing_embedder_is_similar_for_similar_text():
    embedder = HashingEmbedder(dim=128)
    import asyncio

    vectors = asyncio.run(
        embedder.embed(["lofi hip hop radio", "lofi hip hop beats", "quantum field theory"])
    )
    assert cosine(vectors[0], vectors[1]) > cosine(vectors[0], vectors[2])


def test_hashing_embedder_handles_empty():
    embedder = HashingEmbedder(dim=32)
    import asyncio

    vector = asyncio.run(embedder.embed([""]))[0]
    assert vector == [0.0] * 32


def test_embed_text_hash_changes_with_text():
    embedder = HashingEmbedder(dim=32)
    assert embedder.embed_text_hash("a") != embedder.embed_text_hash("b")


def test_truncate_and_normalize():
    vector = truncate_and_normalize([3.0, 4.0, 12.0], 2)
    assert pytest.approx(vector, abs=1e-6) == [0.6, 0.8]


def test_truncate_pads_short_vectors():
    vector = truncate_and_normalize([1.0], 3)
    assert pytest.approx(vector, abs=1e-6) == [1.0, 0.0, 0.0]


def test_mean_vector_is_normalized():
    vector = mean_vector([[1.0, 0.0], [0.0, 1.0]])
    assert pytest.approx(sum(v * v for v in vector), abs=1e-5) == 1.0


def test_ewma_moves_towards_new_vector():
    start = [1.0, 0.0]
    moved = ewma(start, [0.0, 1.0], alpha=0.5)
    assert moved[0] < start[0]
    assert moved[1] > 0.0


def test_rrf_prefers_items_high_in_both_lists():
    fused = rrf_fuse([["a", "b", "c"], ["b", "c", "a"]])
    assert fused["b"] > fused["c"]
    assert max(fused, key=fused.get) == "b"


def test_rrf_handles_empty_lists():
    assert rrf_fuse([]) == {}
    assert rrf_fuse([[], []]) == {}
