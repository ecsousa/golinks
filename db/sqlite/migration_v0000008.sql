CREATE TABLE links_new (
    link_id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id INTEGER NOT NULL REFERENCES users(user_id) ON DELETE CASCADE,
    link_keyword VARCHAR(32) NOT NULL,
    link_target VARCHAR(512) NOT NULL,
    is_parametrized BOOLEAN NOT NULL,
    created_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
    CONSTRAINT uq_links_user_keyword_parametrized UNIQUE (user_id, link_keyword, is_parametrized)
);

INSERT INTO links_new (link_id, user_id, link_keyword, link_target, is_parametrized, created_on, updated_on)
SELECT
    link_id,
    user_id,
    link_keyword,
    link_target,
    CASE WHEN INSTR(link_target, '%s') > 0 THEN 1 ELSE 0 END,
    created_on,
    updated_on
FROM links;

CREATE TEMP TABLE _mig_v0000008_link_tags AS
SELECT link_id, tag_id FROM link_tags;

CREATE TEMP TABLE _mig_v0000008_link_grams AS
SELECT user_id, link_id, gram FROM link_grams;

DROP TABLE link_tags;
DROP TABLE link_grams;
DROP TABLE links;

ALTER TABLE links_new RENAME TO links;

CREATE TABLE link_tags (
    link_id INTEGER NOT NULL REFERENCES links(link_id) ON DELETE CASCADE,
    tag_id INTEGER NOT NULL REFERENCES tags(tag_id) ON DELETE CASCADE,
    PRIMARY KEY (link_id, tag_id)
);

CREATE INDEX IF NOT EXISTS idx_link_tags_tag_id ON link_tags(tag_id);

CREATE TABLE link_grams (
    user_id INTEGER NOT NULL REFERENCES users(user_id) ON DELETE CASCADE,
    link_id INTEGER NOT NULL REFERENCES links(link_id) ON DELETE CASCADE,
    gram VARCHAR(2) NOT NULL,
    PRIMARY KEY (link_id, gram)
);

CREATE INDEX IF NOT EXISTS idx_link_grams_user_gram ON link_grams(user_id, gram);

INSERT INTO link_tags (link_id, tag_id)
SELECT link_id, tag_id FROM _mig_v0000008_link_tags;

INSERT INTO link_grams (user_id, link_id, gram)
SELECT user_id, link_id, gram FROM _mig_v0000008_link_grams;

DROP TABLE _mig_v0000008_link_tags;
DROP TABLE _mig_v0000008_link_grams;
