-- Provider-owned asynchronous media jobs. Task metadata is durable in SQLite;
-- large bytes live in private host-managed files addressed only by opaque storage_key.
CREATE TABLE IF NOT EXISTS provider_media_tasks (
  task_id TEXT PRIMARY KEY,
  provider_id TEXT NOT NULL,
  account_id TEXT NOT NULL,
  media_kind TEXT NOT NULL CHECK (media_kind IN ('image', 'video')),
  status TEXT NOT NULL CHECK (status IN
    ('queued', 'submitting', 'processing', 'cancel_pending', 'completed', 'failed', 'canceled')),
  request_json TEXT NOT NULL,
  request_digest TEXT NOT NULL,
  idempotency_key TEXT,
  upstream_task_id TEXT,
  resource_id TEXT,
  error_code TEXT,
  error_message TEXT,
  cancel_requested INTEGER NOT NULL DEFAULT 0 CHECK (cancel_requested IN (0, 1)),
  poll_attempts INTEGER NOT NULL DEFAULT 0 CHECK (poll_attempts >= 0),
  revision INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  expires_at INTEGER
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_provider_media_tasks_idempotency
  ON provider_media_tasks(provider_id, account_id, idempotency_key)
  WHERE idempotency_key IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_provider_media_tasks_recovery
  ON provider_media_tasks(status, updated_at)
  WHERE status IN ('queued', 'submitting', 'processing', 'cancel_pending');
CREATE INDEX IF NOT EXISTS idx_provider_media_tasks_account
  ON provider_media_tasks(provider_id, account_id, created_at DESC);

CREATE TABLE IF NOT EXISTS provider_media_resources (
  resource_id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL REFERENCES provider_media_tasks(task_id) ON DELETE CASCADE,
  media_kind TEXT NOT NULL CHECK (media_kind IN ('image', 'video')),
  mime_type TEXT NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('writing', 'sealed', 'failed')),
  storage_key TEXT NOT NULL UNIQUE,
  max_bytes INTEGER NOT NULL CHECK (max_bytes > 0),
  byte_length INTEGER,
  sha256 TEXT,
  next_offset INTEGER NOT NULL DEFAULT 0 CHECK (next_offset >= 0),
  revision INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  expires_at INTEGER,
  CHECK (
    (media_kind = 'video' AND mime_type IN ('video/mp4', 'video/webm'))
    OR (media_kind = 'image' AND mime_type IN ('image/png', 'image/jpeg', 'image/webp'))
  ),
  CHECK (
    (state = 'sealed' AND byte_length IS NOT NULL AND byte_length = next_offset
      AND sha256 IS NOT NULL AND length(sha256) = 64)
    OR state <> 'sealed'
  )
);
CREATE INDEX IF NOT EXISTS idx_provider_media_resources_task
  ON provider_media_resources(task_id);
