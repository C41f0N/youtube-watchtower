"""Lexical layer: trigram scoring and the FTS5 candidate path."""

from __future__ import annotations

import pytest

from app import repo
from app.db import Database
from app.index import trigram
from app.index.embedder import HashingEmbedder
from app.index.rerank import NoopReranker
from app.index.search import SearchEngine, SearchFilters
from app.index.vectors import VectorStore
from app.logging import load_schema_sql
from app.models import Candidate


def test_trigrams_are_padded_per_word():
    assert trigram.trigrams("ab") == {"  a", " ab", "ab "}
    assert trigram.trigrams("") == set()


def test_similarity_is_jaccard_over_trigrams():
    assert trigram.similarity("rick astley", "rick astley") == pytest.approx(1.0)
    assert trigram.similarity("rick astley", "rick") < 0.6
    assert trigram.similarity("", "anything") == 0.0


def test_similarity_is_script_agnostic():
    # No stemming, no tokenizer: CJK and Cyrillic work by construction.
    assert trigram.similarity("東京の天気", "東京の天気予報") > 0.4
    assert trigram.similarity("Путин", "Путина") > 0.5
    assert trigram.similarity("東京", "Путин") == 0.0


def test_fts_query_requires_three_characters():
    assert trigram.fts_query("ab") is None
    assert trigram.fts_query("a b c") is None
    assert trigram.fts_query("entropy") == '"entropy"'
    assert trigram.fts_query("rick astley") == '"rick" OR "astley"'


def test_fts_query_drops_quotes_and_short_tokens():
    """FTS5 operators cannot leak through: tokenising strips every metacharacter."""
    assert trigram.fts_query('say "hello"') == '"say" OR "hello"'
    assert trigram.fts_query('"*" NEAR(entropy)') == '"NEAR" OR "entropy"'


def test_rank_filters_by_threshold_and_respects_limit():
    rows = [
        ("a", "rick astley never gonna give you up"),
        ("b", "rick astley cover"),
        ("c", "unrelated cooking video"),
    ]
    ranked = trigram.rank("rick astley", rows, threshold=0.2)
    # Both contain the whole query (score 1.0); the shorter title wins the tie.
    assert [video_id for video_id, _ in ranked] == ["b", "a"]
    assert ranked[0][1] == pytest.approx(1.0)
    assert "c" not in [video_id for video_id, _ in ranked]

    limited = trigram.rank("rick astley", rows, threshold=0.2, limit=1)
    assert [video_id for video_id, _ in limited] == ["b"]

    # A long title is no longer punished for being long.
    long_title = trigram.rank("rick astley", [(("d"), "rick astley " + "x " * 200)])
    assert long_title == [("d", pytest.approx(1.0))]


@pytest.fixture
async def engine_env():
    db = Database(":memory:")
    await db.connect()
    await db.apply_schema(load_schema_sql())
    store = VectorStore(db, dim=512)
    await store.ensure_collection()
    embedder = HashingEmbedder(dim=512)
    engine = SearchEngine(
        settings=_settings(),
        db=db,
        store=store,
        embedder=embedder,
        reranker=NoopReranker(),
    )
    yield db, store, embedder, engine
    await store.close()
    await db.close()


def _settings():
    from app.config import Settings

    return Settings(db_path=":memory:")


async def _index(db, store, embedder, rows):
    candidates = [
        Candidate(video_id=video_id, title=title, channel_id="UCx", channel_title="Chan")
        for video_id, title in rows
    ]
    await repo.save_indexed_videos(db, candidates)
    vectors = await embedder.embed([row.title for row in candidates])
    await store.upsert(
        [
            (row.video_id, vector, {"lang": "en", "channel_id": "UCx"})
            for row, vector in zip(candidates, vectors, strict=False)
        ]
    )


async def test_hybrid_search_finds_exact_title(engine_env):
    db, store, embedder, engine = engine_env
    await _index(
        db,
        store,
        embedder,
        [
            ("official001", "Rick Astley - Never Gonna Give You Up (Official Video)"),
            ("cover00001", "Never Gonna Give You Up - acoustic cover"),
            ("cooking001", "How to bake sourdough bread at home"),
        ],
    )
    hits = await engine.search("never gonna give you up")
    assert hits
    assert hits[0].video_id in {"official001", "cover00001"}
    assert hits[0].trigram_score > 0.0


async def test_search_has_no_lexical_match_for_unrelated_query(engine_env):
    """The dev embedder always returns *something* (hash collisions); the
    lexical layer must be the part that stays honest."""
    db, store, embedder, engine = engine_env
    await _index(db, store, embedder, [("cooking001", "How to bake sourdough bread")])
    hits = await engine.search("quantum chromodynamics")
    assert all(hit.trigram_score == 0.0 for hit in hits)


async def test_search_with_short_query_uses_dense_only(engine_env):
    """Two-character queries cannot form a trigram; they must not crash."""
    db, store, embedder, engine = engine_env
    await _index(db, store, embedder, [("ja00000001", "東京の天気予報")])
    hits = await engine.search("東")  # no exception, dense-only path
    assert isinstance(hits, list)


async def test_search_respects_language_filter(engine_env):
    db, store, embedder, engine = engine_env
    await _index(db, store, embedder, [("de00000001", "Kants kategorischer Imperativ")])
    hits = await engine.search(
        "kategorischer imperativ", filters=SearchFilters(lang="ja")
    )
    assert hits == []


async def test_search_debug_reports_stage_counts(engine_env):
    from app.index.search import SearchDebug

    db, store, embedder, engine = engine_env
    await _index(db, store, embedder, [("dbg0000001", "entropy and information theory")])
    debug = SearchDebug()
    await engine.search("entropy", debug=debug)
    assert debug.fused >= 1
    assert "total" in debug.timings_ms


async def test_fts_candidates_survive_title_update(engine_env):
    db, store, embedder, engine = engine_env
    await _index(db, store, embedder, [("upd0000001", "original title about entropy")])
    assert await engine.search("original title") != []

    await db.execute(
        "UPDATE videos SET title = ? WHERE video_id = ?",
        ("replaced with something else", "upd0000001"),
    )
    stale = await engine.search("original title")
    assert all(hit.trigram_score == 0.0 for hit in stale)

    fresh = await engine.search("replaced something")
    assert any(hit.trigram_score > 0.0 for hit in fresh)
