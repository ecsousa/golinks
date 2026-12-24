ALTER TABLE golinks.links
    ADD COLUMN IF NOT EXISTS is_parametrized BOOLEAN NOT NULL DEFAULT FALSE;

UPDATE golinks.links
SET is_parametrized = (POSITION('%s' IN link_target) > 0);

ALTER TABLE golinks.links
    ALTER COLUMN is_parametrized DROP DEFAULT;

ALTER TABLE golinks.links
    DROP CONSTRAINT IF EXISTS uq_links_user_keyword;

ALTER TABLE golinks.links
    ADD CONSTRAINT uq_links_user_keyword_parametrized UNIQUE (user_id, link_keyword, is_parametrized);
