-- Seed mode: channel-only seeds index and expand just the seeded channel.
-- Existing databases are at user_version = 1 and pick this up via
-- `app.logging.migrate` (ALTER TABLE is not if-not-exists).
ALTER TABLE seeds ADD COLUMN channel_only INTEGER NOT NULL DEFAULT 0;

PRAGMA user_version = 2;
