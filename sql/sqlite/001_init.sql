-- YouTube Watchtower — SQLite schema (single user, single file).
--
-- Conventions:
--   * every timestamp is unix seconds (INTEGER)
--   * every array / object is JSON text
--   * descriptions are zlib-compressed UTF-8 BLOBs (they dominate row size
--     and are only ever read for the ~50 rerank candidates)
--   * seed centroids are float32 BLOBs (512 * 4 bytes)

CREATE TABLE IF NOT EXISTS channels (
  channel_id     TEXT PRIMARY KEY,
  name           TEXT,
  last_rss_poll  INTEGER,
  rss_cursor     INTEGER,
  backfilled     INTEGER NOT NULL DEFAULT 0,
  created_at     INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS videos (
  video_id          TEXT PRIMARY KEY,
  url               TEXT NOT NULL,
  title             TEXT NOT NULL,
  description       BLOB,
  hashtags          TEXT NOT NULL DEFAULT '[]',
  chapter_titles    TEXT NOT NULL DEFAULT '[]',
  indexed_text      TEXT,
  channel_id        TEXT REFERENCES channels(channel_id),
  channel_title     TEXT,
  published_at      INTEGER,
  published_approx  INTEGER NOT NULL DEFAULT 0,
  duration_s        INTEGER,
  lang              TEXT,
  category          TEXT,
  default_lang      TEXT,
  view_count        INTEGER,
  is_short          INTEGER NOT NULL DEFAULT 0,
  indexed_at        INTEGER,
  expanded_at       INTEGER,
  extracted_by      TEXT,
  embed_model       TEXT,
  embed_ver         INTEGER,
  embed_text_hash   TEXT,
  first_seen_at     INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS videos_channel_idx    ON videos (channel_id);
CREATE INDEX IF NOT EXISTS videos_published_idx  ON videos (published_at DESC);
CREATE INDEX IF NOT EXISTS videos_lang_idx       ON videos (lang);
CREATE INDEX IF NOT EXISTS videos_unexpanded_idx ON videos (expanded_at) WHERE expanded_at IS NULL;

CREATE TABLE IF NOT EXISTS edges (
  parent_id  TEXT NOT NULL,
  child_id   TEXT NOT NULL,
  source     TEXT NOT NULL,
  weight     REAL NOT NULL DEFAULT 1.0,
  created_at INTEGER NOT NULL,
  PRIMARY KEY (parent_id, child_id, source)
);

CREATE INDEX IF NOT EXISTS edges_child_idx ON edges (child_id);

CREATE TABLE IF NOT EXISTS seeds (
  id         TEXT PRIMARY KEY,
  kind       TEXT NOT NULL CHECK (kind IN ('channel', 'video')),
  value      TEXT NOT NULL,
  centroid   BLOB,
  weights    TEXT NOT NULL DEFAULT '{}',
  status     TEXT NOT NULL DEFAULT 'active',
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS frontier (
  video_id      TEXT PRIMARY KEY,
  seed_id       TEXT REFERENCES seeds(id) ON DELETE CASCADE,
  depth         INTEGER NOT NULL DEFAULT 0,
  parent_id     TEXT,
  priority      REAL NOT NULL,
  status        TEXT NOT NULL DEFAULT 'pending',
  lease_until   INTEGER,
  attempts      INTEGER NOT NULL DEFAULT 0,
  reject_reason TEXT,
  created_at    INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS frontier_pending_idx ON frontier (status, priority DESC);
CREATE INDEX IF NOT EXISTS frontier_lease_idx   ON frontier (lease_until) WHERE status = 'leased';
CREATE INDEX IF NOT EXISTS frontier_seed_idx    ON frontier (seed_id);

CREATE TABLE IF NOT EXISTS embed_queue (
  video_id    TEXT PRIMARY KEY REFERENCES videos(video_id) ON DELETE CASCADE,
  enqueued_at INTEGER NOT NULL,
  attempts    INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX IF NOT EXISTS embed_queue_age_idx ON embed_queue (enqueued_at);

-- Vector layer.
--
-- No vector database: one int8 row per embedded video, read into a numpy
-- mirror and scanned in-process (app/index/vectors.py). The four filter
-- columns are duplicated here on purpose so a filtered search never has to
-- join back to `videos` mid-scan.
CREATE TABLE IF NOT EXISTS vectors (
  video_id     TEXT PRIMARY KEY REFERENCES videos(video_id) ON DELETE CASCADE,
  vec          BLOB NOT NULL,
  lang         TEXT,
  channel_id   TEXT,
  published_at INTEGER,
  duration_s   INTEGER,
  is_short     INTEGER NOT NULL DEFAULT 0,
  updated_at   INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS vectors_lang_idx ON vectors (lang);

-- Lexical layer.
--
-- pg_trgm is gone. FTS5 with the trigram tokenizer is the language-agnostic
-- equivalent: it indexes overlapping 3-grams, so it matches substrings in any
-- script without per-language segmentation. Ranking is done in Python
-- (app/index/trigram.py) because FTS5's bm25 over trigram tokens rewards
-- repetition rather than set overlap.
CREATE VIRTUAL TABLE IF NOT EXISTS videos_fts USING fts5(
  title,
  content='videos',
  content_rowid='rowid',
  tokenize='trigram'
);

CREATE TRIGGER IF NOT EXISTS videos_ai AFTER INSERT ON videos BEGIN
  INSERT INTO videos_fts (rowid, title) VALUES (new.rowid, new.title);
END;

CREATE TRIGGER IF NOT EXISTS videos_ad AFTER DELETE ON videos BEGIN
  INSERT INTO videos_fts (videos_fts, rowid, title) VALUES ('delete', old.rowid, old.title);
END;

CREATE TRIGGER IF NOT EXISTS videos_au AFTER UPDATE OF title ON videos BEGIN
  INSERT INTO videos_fts (videos_fts, rowid, title) VALUES ('delete', old.rowid, old.title);
  INSERT INTO videos_fts (rowid, title) VALUES (new.rowid, new.title);
END;

PRAGMA user_version = 1;
