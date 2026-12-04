CREATE TABLE IF NOT EXISTS golinks.user_config (
    user_id INTEGER PRIMARY KEY REFERENCES golinks.users(user_id) ON DELETE CASCADE,
    fallback_search_url VARCHAR(512),
    updated_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP
);
