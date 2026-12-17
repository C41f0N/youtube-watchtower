"""Command line entry points.

    watchtower init-db
    watchtower seed --kind channel --value UCxxxx
    watchtower crawl --max-pages 50
    watchtower embed --max-batches 10
    watchtower refresh
    watchtower search "kant categorical imperative" --debug
    watchtower stats
"""

from __future__ import annotations

import argparse
import asyncio
import json
import sys

from app.config import get_settings
from app.db import Database
from app.logging import describe, migrate, setup_logging


async def _components(*, with_router: bool = False):
    from app.index.embedder import get_embedder
    from app.index.vectors import VectorStore

    settings = get_settings()
    db = Database(settings.db_path, busy_timeout_ms=settings.sqlite_busy_timeout_ms)
    await db.connect()
    store = VectorStore(db, dim=settings.embed_dim)
    await store.ensure_collection()
    embedder = get_embedder(
        settings.embed_provider,
        model=settings.embed_model,
        dim=settings.embed_dim,
        batch_size=settings.embed_batch,
        version=settings.embed_version,
    )
    router = None
    if with_router:
        from app.extractors.router import ExtractorRouter

        router = ExtractorRouter.build(
            hl=settings.hl,
            gl=settings.gl,
            min_interval=settings.min_request_interval,
            timeout=settings.fetch_timeout,
            piped_url=settings.piped_url,
        )
    return settings, db, store, embedder, router


async def cmd_init_db(args: argparse.Namespace) -> int:
    settings = get_settings()
    db = Database(settings.db_path, busy_timeout_ms=settings.sqlite_busy_timeout_ms)
    await db.connect()
    try:
        applied = await migrate(db)
        print(
            "schema applied: " + ", ".join(str(v) for v in applied)
            if applied
            else "schema up to date"
        )
    finally:
        await db.close()
    return 0


async def cmd_seed(args: argparse.Namespace) -> int:
    from app.crawler.scheduler import bootstrap_seed

    settings, db, store, embedder, _ = await _components()
    try:
        result = await bootstrap_seed(
            db,
            settings,
            store,
            embedder,
            kind=args.kind,
            value=args.value,
            backfill_limit=args.backfill_limit,
            channel_only=getattr(args, "channel_only", False),
        )
    finally:
        await store.close()
        await db.close()
    print(json.dumps(result, indent=2, default=str))
    return 0


async def cmd_crawl(args: argparse.Namespace) -> int:
    from app.crawler.scheduler import crawl

    settings, db, store, embedder, router = await _components(with_router=True)
    try:
        result = await crawl(
            settings,
            db,
            store,
            embedder,
            router,
            max_pages=None if args.indefinite else args.max_pages,
            indefinite=args.indefinite,
        )
    finally:
        await router.close()
        await store.close()
        await db.close()
    print(json.dumps(result, indent=2))
    return 0


async def cmd_embed(args: argparse.Namespace) -> int:
    from app.index.embed_worker import run

    settings, db, store, embedder, _ = await _components()
    try:
        result = await run(
            settings, db, store, embedder, max_batches=args.max_batches
        )
    finally:
        await store.close()
        await db.close()
    print(json.dumps(result, indent=2))
    return 0


async def cmd_refresh(args: argparse.Namespace) -> int:
    from app.refresh import refresh_once

    settings, db, store, embedder, _ = await _components()
    try:
        result = await refresh_once(
            settings,
            db,
            store,
            embedder,
            limit=None if args.all_channels else args.limit,
            stale_minutes=0 if args.all_channels else args.stale_minutes,
            all_channels=args.all_channels,
        )
    finally:
        await store.close()
        await db.close()
    print(json.dumps(result, indent=2))
    return 0


async def cmd_search(args: argparse.Namespace) -> int:
    from app.index.rerank import get_reranker
    from app.index.search import SearchDebug, SearchEngine, SearchFilters

    settings, db, store, embedder, _ = await _components()
    reranker = get_reranker(
        settings.rerank_provider,
        model=settings.rerank_model,
        max_chars=settings.rerank_max_chars,
    )
    engine = SearchEngine(settings, db, store, embedder, reranker)
    debug = SearchDebug() if args.debug else None
    try:
        hits = await engine.search(
            args.query,
            limit=args.limit,
            filters=SearchFilters(lang=args.lang, hide_shorts=args.hide_shorts),
            debug=debug,
        )
    finally:
        await store.close()
        await db.close()

    if args.json:
        print(json.dumps([
            {
                "video_id": h.video_id,
                "title": h.title,
                "channel": h.channel_title,
                "lang": h.lang,
                "score": round(h.score, 4),
                "dense": round(h.dense_score, 4),
                "trigram": round(h.trigram_score, 4),
                "rerank": round(h.rerank_score, 4) if h.rerank_score is not None else None,
                "url": h.url,
            }
            for h in hits
        ], indent=2, ensure_ascii=False))
    else:
        for index, hit in enumerate(hits, 1):
            published = hit.published_at.strftime("%Y-%m-%d") if hit.published_at else "????-??-??"
            print(f"{index:2d}. [{hit.score:.4f}] {hit.title}")
            print(f"    {hit.channel_title or '?'} · {published} · {hit.lang or '?'} · {hit.url}")
    if debug is not None:
        print(
            f"\ndense={debug.dense} trigram={debug.trigram} fused={debug.fused} "
            f"reranked={debug.reranked}",
            file=sys.stderr,
        )
        print(
            "timings_ms=" + json.dumps({k: round(v, 1) for k, v in debug.timings_ms.items()}),
            file=sys.stderr,
        )
    return 0


async def cmd_backfill_lang(args: argparse.Namespace) -> int:
    from app import repo
    from app.extract.lang import guess_lang

    _, db, store, _, _ = await _components()
    updated = 0
    try:
        rows = await db.fetch(
            "SELECT video_id, title, description FROM videos WHERE lang IS NULL"
        )
        for row in rows:
            lang = guess_lang(f"{row['title']} {row['description'] or ''}")
            await repo.set_video_lang(db, row["video_id"], lang)
            updated += 1
    finally:
        await store.close()
        await db.close()
    print(json.dumps({"languages_set": updated}, indent=2))
    return 0


async def cmd_stats(args: argparse.Namespace) -> int:
    from app import repo

    _, db, store, _, _ = await _components()
    try:
        payload = {
            "videos": await repo.video_counts(db),
            "edges": await repo.edge_count(db),
            "frontier": await repo.frontier_stats(db),
            "index": await store.stats(),
            "seeds": await repo.list_seeds(db),
        }
    finally:
        await store.close()
        await db.close()
    print(json.dumps(payload, indent=2, default=str))
    return 0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(prog="watchtower")
    parser.add_argument("--verbose", action="store_true")
    sub = parser.add_subparsers(dest="command", required=True)

    sub.add_parser("init-db", help="apply the SQL schema")

    seed = sub.add_parser("seed", help="create a seed and populate the frontier")
    seed.add_argument("--kind", choices=["channel", "video"], required=True)
    seed.add_argument("--value", required=True, help="channel id, handle, or video id")
    seed.add_argument("--backfill-limit", type=int, default=None)
    seed.add_argument(
        "--channel-only",
        action="store_true",
        help="channel seeds: stay inside this channel, drop other channels' candidates",
    )

    crawl = sub.add_parser("crawl", help="run the frontier crawler")
    crawl.add_argument("--max-pages", type=int, default=None)
    crawl.add_argument(
        "--indefinite",
        action="store_true",
        help="no page budget; keep running (waiting when frontier is empty) until stopped",
    )

    embed = sub.add_parser("embed", help="drain the embedding queue")
    embed.add_argument("--max-batches", type=int, default=None)

    refresh = sub.add_parser("refresh", help="poll RSS for new uploads")
    refresh.add_argument("--limit", type=int, default=50)
    refresh.add_argument("--stale-minutes", type=int, default=15)
    refresh.add_argument(
        "--all",
        dest="all_channels",
        action="store_true",
        help="rehit every recorded channel now (ignore stale window and limit)",
    )

    search = sub.add_parser("search", help="hybrid search")
    search.add_argument("query")
    search.add_argument("--limit", type=int, default=20)
    search.add_argument("--lang", default=None)
    search.add_argument("--hide-shorts", action="store_true")
    search.add_argument("--debug", action="store_true")
    search.add_argument("--json", action="store_true")

    sub.add_parser("stats", help="dump counts and index stats")
    sub.add_parser("backfill-lang", help="guess language for rows where it is null")
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    setup_logging("DEBUG" if args.verbose else "INFO")
    print(describe(get_settings()), file=sys.stderr)

    handlers = {
        "init-db": cmd_init_db,
        "seed": cmd_seed,
        "crawl": cmd_crawl,
        "embed": cmd_embed,
        "refresh": cmd_refresh,
        "search": cmd_search,
        "stats": cmd_stats,
        "backfill-lang": cmd_backfill_lang,
    }
    return asyncio.run(handlers[args.command](args))


if __name__ == "__main__":
    raise SystemExit(main())
