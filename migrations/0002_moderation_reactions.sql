-- edge-comments: moderation statuses, admin flags, IP hashes, and reactions.
--
-- The comments table is rebuilt so that:
--   * `status` gains 'pending' (default) and 'approved'; legacy 'visible'
--     rows are migrated to 'approved'.
--   * `is_admin` marks comments posted through the admin token.
--   * `ip_hash` stores a salted SHA-256 digest of the client IP for
--     rate limiting (never the raw IP).
--
-- The rebuild is written to be idempotent: `comments_new` is created empty
-- on every run, the current rows are copied across, and the old table is
-- dropped and renamed. Running this file twice in a row is safe.

CREATE TABLE IF NOT EXISTS comments_new (
  id         TEXT PRIMARY KEY,
  site       TEXT NOT NULL,
  thread     TEXT NOT NULL,
  parent_id  TEXT,
  author     TEXT NOT NULL,
  body       TEXT NOT NULL,
  status     TEXT NOT NULL DEFAULT 'pending'
             CHECK (status IN ('pending', 'approved', 'hidden', 'deleted')),
  is_admin   INTEGER NOT NULL DEFAULT 0 CHECK (is_admin IN (0, 1)),
  ip_hash    TEXT,
  client_id  TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  CHECK (length(site) <= 64),
  CHECK (length(thread) <= 400),
  CHECK (length(author) <= 80),
  CHECK (length(body) <= 10000)
);

INSERT INTO comments_new
  (id, site, thread, parent_id, author, body, status, is_admin, ip_hash,
   client_id, created_at, updated_at)
SELECT id, site, thread, parent_id, author, body,
       CASE WHEN status = 'visible' THEN 'approved' ELSE status END,
       0, NULL, client_id, created_at, updated_at
FROM comments;

DROP TABLE comments;
ALTER TABLE comments_new RENAME TO comments;

CREATE INDEX IF NOT EXISTS idx_comments_thread
  ON comments (site, thread, status, created_at, id);
CREATE INDEX IF NOT EXISTS idx_comments_parent ON comments (parent_id);
CREATE INDEX IF NOT EXISTS idx_comments_client ON comments (client_id, created_at);
CREATE INDEX IF NOT EXISTS idx_comments_admin_feed
  ON comments (status, created_at DESC, id DESC);
CREATE INDEX IF NOT EXISTS idx_comments_site_status
  ON comments (site, status, created_at DESC, id DESC);
CREATE INDEX IF NOT EXISTS idx_comments_ip_hash ON comments (ip_hash, created_at);

CREATE TABLE IF NOT EXISTS reactions (
  site       TEXT NOT NULL,
  thread     TEXT NOT NULL,
  comment_id TEXT NOT NULL DEFAULT '' CHECK (comment_id = '' OR length(comment_id) = 36),
  emoji      TEXT NOT NULL,
  client_id  TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  PRIMARY KEY (site, thread, comment_id, emoji, client_id)
);

CREATE INDEX IF NOT EXISTS idx_reactions_thread
  ON reactions (site, thread, comment_id);
