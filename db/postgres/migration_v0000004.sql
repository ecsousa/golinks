CREATE TABLE IF NOT EXISTS golinks.link_grams (
    user_id INTEGER NOT NULL REFERENCES golinks.users(user_id) ON DELETE CASCADE,
    link_id INTEGER NOT NULL REFERENCES golinks.links(link_id) ON DELETE CASCADE,
    gram VARCHAR(2) NOT NULL,
    PRIMARY KEY (link_id, gram)
);

CREATE INDEX IF NOT EXISTS idx_link_grams_user_gram ON golinks.link_grams(user_id, gram);

WITH RECURSIVE positions(user_id, link_id, kw, pos) AS (
    SELECT user_id, link_id, LOWER(link_keyword), 1
    FROM golinks.links
    WHERE CHAR_LENGTH(link_keyword) >= 2
    UNION ALL
    SELECT user_id, link_id, kw, pos + 1
    FROM positions
    WHERE pos + 1 < CHAR_LENGTH(kw)
)
INSERT INTO golinks.link_grams (user_id, link_id, gram)
SELECT user_id, link_id, SUBSTR(kw, pos, 2)
FROM positions
ON CONFLICT (link_id, gram) DO NOTHING;
