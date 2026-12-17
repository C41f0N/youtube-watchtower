-- Preserve per-seed bootstrap options across a paused Auto Crawl session.
ALTER TABLE auto_crawl_pending_seeds ADD COLUMN backfill_limit INTEGER;

PRAGMA user_version = 4;
