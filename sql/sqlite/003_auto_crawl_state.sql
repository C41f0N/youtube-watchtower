-- Auto Crawl persisted desired state and deferred seed bootstraps.
CREATE TABLE IF NOT EXISTS auto_crawl_state (
  id             INTEGER PRIMARY KEY CHECK (id = 1),
  desired_state  TEXT NOT NULL DEFAULT 'paused',
  setup_complete INTEGER NOT NULL DEFAULT 0,
  updated_at     INTEGER NOT NULL DEFAULT 0
);

-- Existing Python databases already have seeds/videos; treat them as set up
-- so upgrading does not force the fresh-install onboarding again.
INSERT OR IGNORE INTO auto_crawl_state (id, desired_state, setup_complete, updated_at)
VALUES (
  1,
  'paused',
  CASE WHEN EXISTS (SELECT 1 FROM seeds) OR EXISTS (SELECT 1 FROM videos) THEN 1 ELSE 0 END,
  0
);

CREATE TABLE IF NOT EXISTS auto_crawl_pending_seeds (
  seed_id    TEXT PRIMARY KEY REFERENCES seeds(id) ON DELETE CASCADE,
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS app_meta (
  key   TEXT PRIMARY KEY,
  value TEXT NOT NULL
);

PRAGMA user_version = 3;
