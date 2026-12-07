ALTER TABLE golinks.users ADD COLUMN IF NOT EXISTS access_secret VARCHAR(64);
CREATE UNIQUE INDEX IF NOT EXISTS idx_users_access_secret_unique ON golinks.users(access_secret);
