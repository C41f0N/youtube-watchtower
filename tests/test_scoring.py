from datetime import UTC, datetime, timedelta

from app.crawler.scoring import (
    Gates,
    ScoreInputs,
    fanout_factor,
    freshness,
    gate_candidate,
    mmr_select,
    popularity,
    score_candidate,
)

NOW = datetime(2026, 6, 1, tzinfo=UTC)


def test_freshness_decays():
    recent = freshness(NOW - timedelta(days=1), tau_days=365, now=NOW)
    old = freshness(NOW - timedelta(days=365), tau_days=365, now=NOW)
    assert 0.0 < old < recent <= 1.0


def test_freshness_without_date():
    assert freshness(None, tau_days=365, now=NOW) == 0.0


def test_popularity_is_monotonic_and_bounded():
    assert popularity(None) == 0.0
    assert popularity(10) < popularity(1000)
    assert popularity(10**12) < 1.5


def test_fanout_penalises_prolific_parents():
    assert fanout_factor(0) == 1.0
    assert fanout_factor(100) < fanout_factor(1)


def test_score_rewards_fit_and_penalises_duplicates():
    good = score_candidate(
        ScoreInputs(
            fit_sim=0.9,
            parent_sim=0.8,
            same_channel=True,
            published_at=NOW,
            view_count=100_000,
            dup_sim=0.1,
            depth=1,
        ),
        now=NOW,
    )
    near_dup = score_candidate(
        ScoreInputs(
            fit_sim=0.9,
            parent_sim=0.8,
            same_channel=True,
            published_at=NOW,
            view_count=100_000,
            dup_sim=0.99,
            depth=1,
        ),
        now=NOW,
    )
    assert good.total > near_dup.total
    assert near_dup.dup < 0


def test_depth_penalty():
    shallow = score_candidate(
        ScoreInputs(0.5, 0.5, False, None, None, 0.0, depth=1), now=NOW
    )
    deep = score_candidate(
        ScoreInputs(0.5, 0.5, False, None, None, 0.0, depth=8), now=NOW
    )
    assert shallow.total > deep.total


def test_gate_rejects_drift():
    ok, reason = gate_candidate(fit_sim=0.1, depth=1, same_channel_count=0, total_pending=0)
    assert not ok and reason == "drift"


def test_gate_rejects_depth():
    ok, reason = gate_candidate(fit_sim=0.9, depth=9, same_channel_count=0, total_pending=0)
    assert not ok and reason == "depth"


def test_gate_channel_cap_only_after_warmup():
    gates = Gates(channel_cap=0.25, channel_cap_min_sample=50)
    ok, _ = gate_candidate(
        fit_sim=0.9, depth=1, same_channel_count=5, total_pending=10, gates=gates
    )
    assert ok  # below the warm-up sample, cap not enforced

    ok, reason = gate_candidate(
        fit_sim=0.9, depth=1, same_channel_count=40, total_pending=100, gates=gates
    )
    assert not ok and reason == "channel_cap"


def test_gate_accepts_good_candidate():
    ok, reason = gate_candidate(
        fit_sim=0.8, depth=2, same_channel_count=0, total_pending=100
    )
    assert ok and reason is None


def test_mmr_prefers_diversity():
    scores = {"a": 1.0, "b": 0.99, "c": 0.5}
    embeddings = {
        "a": [1.0, 0.0],
        "b": [0.999, 0.001],   # near-duplicate of a
        "c": [0.0, 1.0],       # orthogonal, genuinely different
    }
    picked = mmr_select(scores, embeddings, k=2, lam=0.9)
    assert picked[0] == "a"
    assert picked[1] == "c"


def test_mmr_returns_everything_when_k_exceeds_size():
    picked = mmr_select({"a": 1.0}, {"a": [1.0]}, k=5)
    assert picked == ["a"]


def test_onnx_embedder_factory_is_lazy_and_names_model():
    from app.index.embedder import OnnxEmbedder, get_embedder

    embedder = get_embedder("onnx", dim=8, version=1)
    assert isinstance(embedder, OnnxEmbedder)
    assert embedder.name == "onnx:onnx-community/gte-multilingual-base"
    assert embedder.dim == 8
    assert embedder._session is None
    assert embedder.embed_text_hash("title") != get_embedder(
        "hashing", dim=8
    ).embed_text_hash("title")


def test_drift_gate_is_disabled_for_the_hashing_embedder():
    """The dev embedder has no semantic geometry, so the gate would reject
    everything after page one. It is switched off explicitly, not silently."""
    from app.config import Settings
    from app.crawler.worker import CrawlerWorker
    from app.index.embedder import HashingEmbedder, SentenceTransformerEmbedder

    settings = Settings(db_path=":memory:", theta_min=0.35)

    hashing = CrawlerWorker(
        settings, db=None, store=None, embedder=HashingEmbedder(dim=8), router=None
    )
    assert hashing.gates.theta_min == 0.0

    semantic = CrawlerWorker(
        settings,
        db=None,
        store=None,
        embedder=SentenceTransformerEmbedder(dim=8),
        router=None,
    )
    assert semantic.gates.theta_min == 0.35
