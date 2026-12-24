CREATE TABLE IF NOT EXISTS schema_migration (
    version CHAR(8) PRIMARY KEY,
    installed_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
    execution_time_ms INTEGER,
    success BOOLEAN NOT NULL DEFAULT 1
);

CREATE TABLE IF NOT EXISTS users (
    user_id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_name VARCHAR(255) NOT NULL UNIQUE,
    user_secret VARCHAR(64) NOT NULL,
    access_secret VARCHAR(64),
    created_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_users_access_secret_unique ON users(access_secret);

CREATE TABLE IF NOT EXISTS links (
    link_id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id INTEGER NOT NULL REFERENCES users(user_id) ON DELETE CASCADE,
    link_keyword VARCHAR(32) NOT NULL,
    link_target VARCHAR(512) NOT NULL,
    is_parametrized BOOLEAN NOT NULL,
    created_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
    CONSTRAINT uq_links_user_keyword_parametrized UNIQUE (user_id, link_keyword, is_parametrized)
);

CREATE TABLE IF NOT EXISTS tags (
    tag_id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id INTEGER NOT NULL REFERENCES users(user_id) ON DELETE CASCADE,
    tag_name VARCHAR(32) NOT NULL,
    created_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
    CONSTRAINT uq_tags_user_name UNIQUE (user_id, tag_name)
);

CREATE TABLE IF NOT EXISTS link_tags (
    link_id INTEGER NOT NULL REFERENCES links(link_id) ON DELETE CASCADE,
    tag_id INTEGER NOT NULL REFERENCES tags(tag_id) ON DELETE CASCADE,
    PRIMARY KEY (link_id, tag_id)
);

CREATE INDEX IF NOT EXISTS idx_link_tags_tag_id ON link_tags(tag_id);

CREATE TABLE IF NOT EXISTS link_grams (
    user_id INTEGER NOT NULL REFERENCES users(user_id) ON DELETE CASCADE,
    link_id INTEGER NOT NULL REFERENCES links(link_id) ON DELETE CASCADE,
    gram VARCHAR(2) NOT NULL,
    PRIMARY KEY (link_id, gram)
);

CREATE INDEX IF NOT EXISTS idx_link_grams_user_gram ON link_grams(user_id, gram);

CREATE TABLE IF NOT EXISTS user_config (
    user_id INTEGER PRIMARY KEY REFERENCES users(user_id) ON DELETE CASCADE,
    fallback_search_url VARCHAR(512),
    fallback_suggestions_url VARCHAR(512),
    updated_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP
);
