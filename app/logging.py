from __future__ import annotations

import logging
from pathlib import Path

from app.config import Settings

SQLITE_DIR = Path(__file__).resolve().parent.parent / "sql" / "sqlite"
SCHEMA_PATH = SQLITE_DIR / "001_init.sql"


def setup_logging(level: str = "INFO") -> None:
    logging.basicConfig(
        level=getattr(logging, level.upper(), logging.INFO),
        format="%(asctime)s %(levelname)-7s %(name)s: %(message)s",
        datefmt="%H:%M:%S",
    )


def migration_files() -> list[tuple[int, Path]]:
    """Numbered `*.sql` files in `sql/sqlite/`, e.g. 001_init.sql -> 1."""
    out: list[tuple[int, Path]] = []
    for path in sorted(SQLITE_DIR.glob("*.sql")):
        prefix = path.name.split("_", 1)[0]
        if prefix.isdigit():
            out.append((int(prefix), path))
    return out


def load_schema_sql() -> str:
    """Full fresh-database schema (all migrations in order).

    Used by tests and anything that creates a new database from scratch. An
    existing database advances with `migrate()` instead, which only runs the
    files above its `PRAGMA user_version`.
    """
    return "\n\n".join(path.read_text(encoding="utf-8") for _, path in migration_files())


async def migrate(db) -> list[int]:
    """Apply numbered migrations newer than the database's user_version."""
    current = await db.user_version()
    applied: list[int] = []
    for version, path in migration_files():
        if version <= current:
            continue
        await db.apply_schema(path.read_text(encoding="utf-8"))
        await db.execute(f"PRAGMA user_version = {version}")
        current = version
        applied.append(version)
    return applied


def describe(settings: Settings) -> str:
    return (
        f"db=sqlite:{settings.db_path} "
        f"embed={settings.embed_provider}:{settings.embed_model}@{settings.embed_dim} "
        f"rerank={settings.rerank_provider}"
    )
