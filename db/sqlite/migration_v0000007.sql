ALTER TABLE users ADD COLUMN access_secret VARCHAR(64);
CREATE UNIQUE INDEX IF NOT EXISTS idx_users_access_secret_unique ON users(access_secret);
