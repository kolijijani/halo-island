CREATE TABLE IF NOT EXISTS licenses (
  id TEXT PRIMARY KEY,
  code_hash TEXT UNIQUE NOT NULL,
  kind TEXT NOT NULL,
  days INTEGER,
  created_at INTEGER NOT NULL,
  revoked_at INTEGER,
  redeemed_at INTEGER,
  expires_at INTEGER,
  seat INTEGER NOT NULL DEFAULT 0,
  device_sha256 TEXT,
  device_name TEXT,
  last_seen_at INTEGER,
  known_devices TEXT NOT NULL DEFAULT '[]',
  note TEXT
);

CREATE INDEX IF NOT EXISTS idx_licenses_code_hash ON licenses(code_hash);
