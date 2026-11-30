# "Did you mean?" Suggestions Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add a server-backed, DB-indexed "Did you mean?" section (up to 3 typo/partial matches) on the New Link page (`/edit/:keyword`) for missed golink lookups, preserving any `%s` query parameter without cluttering `/#/edit/<keyword>`.

**Architecture:** Store lowercase 2-character bigrams per link in a `link_grams(user_id, link_id, gram)` table (SQLite + PostgreSQL via `migration_v0000004.sql`) so `GET /?action=suggestLinks&keyword=<kw>` fetches only top overlapping candidates from the DB before Rust ranks them with Damerau-Levenshtein + prefix/substring scoring. On a redirect miss, `handle_redirect` passes any `%s` parameter via a short-lived `golinks_pending_query` cookie (base64url JSON) that `EditLink` consumes and clears on load while keeping the URL at `/#/edit/<keyword>`.

**Tech Stack:** Rust (Axum, Tokio, SQLx for SQLite & PostgreSQL, `base64`, `serde_json`), React 18 + Vite (`vite-plugin-singlefile`).

**Spec:** [docs/superpowers/specs/2026-11-29-did-you-mean-design.md](file:///C:/workspace/golinks/docs/superpowers/specs/2026-11-29-did-you-mean-design.md)

## Global Constraints

- All backend API endpoints live on `/` differentiated by `?action=...`; top-level `/<keyword>` paths belong exclusively to go-links (except `/favicon.ico`).
- Browser URL on miss remains `/#/edit/<keyword>` with no query parameters or extra path segments.
- Matching SQLite and PostgreSQL schemas (`db/sqlite/full_schema.sql`, `db/postgres/full_schema.sql`) and incremental migrations (`migration_v0000004.sql`); PostgreSQL objects live in the `golinks` schema.
- All queries and suggestions are strictly scoped by `user_id` for multi-user isolation.
- Security headers (`Referrer-Policy: no-referrer`, `Cache-Control: no-store`, `X-Content-Type-Options: nosniff`) remain on every response; `golinks_pending_query` honors `GOLINKS_SECURE_COOKIE`.
- Use only generic placeholders (`example.com`, `google`, `docs`, `notes`, etc.) in code, tests, and docs; zero compiler warnings in both `cargo build` and `cargo test`.

## Review Focus

- **Stale `golinks_pending_query` cookie leaking across misses:** A miss with no parameter must clear `golinks_pending_query`, and `EditLink` must verify the cookie's `key` matches `routeKeyword` and expire the cookie immediately on read (covered in Task 3 & Task 4).
- **Multi-user isolation in `suggestLinks`:** User B missing `/gogle` must never see User A's `google` link or grams (covered in Task 2 & Task 3).
- **Special characters / spaces / `=` / `;` in `%s` parameters:** Base64url-encoded JSON cookie must round-trip parameters like `c%2B%2B%20docs` or `a=1;b=2` without breaking cookie parsing, and clicking a suggestion must redirect with identical `%s` encoding (covered in Task 3 & Task 4).
- **Link rename and deletion keeping `link_grams` in sync:** Renaming or deleting a link must remove old bigrams and insert new ones inside the transaction / `ON DELETE CASCADE` so stale keywords are never suggested (covered in Task 2).
- **1-char queries and SQL `LIKE` wildcard characters (`%`, `_`):** Single-character queries and 0-overlap fallbacks must escape `%`, `_`, and `\` so literal wildcards don't match every link (covered in Task 2).

---

## File Structure

- **Create `src/similarity.rs`** — Bigram extraction (`extract_bigrams`), Damerau-Levenshtein distance (`damerau_levenshtein`), and candidate ranking (`rank_suggestions`) returning `Vec<SuggestedLink>`.
- **Modify `db/sqlite/full_schema.sql` & `db/postgres/full_schema.sql`** — Add `link_grams` table and `idx_link_grams_user_gram` index.
- **Create `db/sqlite/migration_v0000004.sql` & `db/postgres/migration_v0000004.sql`** — Create `link_grams` + index and backfill existing `links` via `WITH RECURSIVE`.
- **Modify `src/db/mod.rs`** — Maintain `link_grams` inside `save_link` transactions; add `find_similar_link_candidates(user_id, query, limit)`.
- **Modify `src/main.rs`** — Register `mod similarity;`, add `GET /?action=suggestLinks&keyword=<kw>`, and set/clear `golinks_pending_query` on miss in `handle_redirect`.
- **Modify `frontend/src/api.js`** — Add `suggestLinks(keyword)`.
- **Modify `frontend/src/components/EditLink.jsx` & `frontend/src/styles.css`** — Consume/clear `golinks_pending_query`, fetch suggestions on missed `/edit/:keyword`, render "Did you mean?" card above New Link card, redirect on click.
- **Modify `AGENTS.md`, `MEMORY.md`, `README.md`** — Document new schema table/migration, endpoint, cookie, and UX.

---

### Task 1: Similarity Scoring & Bigram Extraction (`src/similarity.rs`)

**Files:**
- Create: `src/similarity.rs`
- Modify: `src/main.rs:1-4` (add `mod similarity;`)

**Interfaces:**
- Consumes: none
- Produces:
  - `#[derive(Debug, Clone, PartialEq, Eq, Serialize)] pub struct SuggestedLink { pub key: String, pub target: String }`
  - `pub fn extract_bigrams(keyword: &str) -> Vec<String>`
  - `pub fn damerau_levenshtein(a: &str, b: &str) -> usize`
  - `pub fn rank_suggestions(query: &str, candidates: Vec<(String, String)>, limit: usize) -> Vec<SuggestedLink>`

- [ ] **Step 1: Wire `mod similarity;` in `src/main.rs` and write failing unit tests in `src/similarity.rs`**

Add `mod similarity;` to `src/main.rs` and create `src/similarity.rs` with stubbed functions and these unit tests:
```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_bigrams_lowercases_deduplicates_and_handles_short_strings() {
        assert_eq!(extract_bigrams(""), Vec::<String>::new());
        assert_eq!(extract_bigrams("a"), Vec::<String>::new());
        assert_eq!(extract_bigrams("Go"), vec!["go"]);
        assert_eq!(extract_bigrams("banana"), vec!["an", "ba", "na"]);
        assert_eq!(extract_bigrams("Google"), vec!["gl", "go", "le", "og", "oo"]);
    }

    #[test]
    fn damerau_levenshtein_counts_transpositions_as_one_edit() {
        assert_eq!(damerau_levenshtein("google", "google"), 0);
        assert_eq!(damerau_levenshtein("gogle", "google"), 1);
        assert_eq!(damerau_levenshtein("googel", "google"), 1);
        assert_eq!(damerau_levenshtein("gthub", "github"), 1);
        assert_eq!(damerau_levenshtein("abc", "xyz"), 3);
    }

    #[test]
    fn rank_suggestions_matches_typos_and_partials_caps_at_three_and_filters_unrelated() {
        let candidates = vec![
            ("google".into(), "https://example.com/google".into()),
            ("gdocs".into(), "https://example.com/gdocs".into()),
            ("gmail".into(), "https://example.com/gmail".into()),
            ("docs".into(), "https://example.com/docs".into()),
            ("api-docs".into(), "https://example.com/api-docs".into()),
            ("work-docs".into(), "https://example.com/work-docs".into()),
            ("notes".into(), "https://example.com/notes".into()),
            ("calendar".into(), "https://example.com/calendar".into()),
        ];

        // Typo match
        let typo = rank_suggestions("gogle", candidates.clone(), 3);
        assert_eq!(typo.first().map(|s| s.key.as_str()), Some("google"));
        assert!(!typo.iter().any(|s| s.key == "calendar"));
        assert!(!typo.iter().any(|s| s.key == "notes"));

        // Partial prefix/substring match, capped at 3
        let partial = rank_suggestions("doc", candidates.clone(), 3);
        assert_eq!(partial.len(), 3);
        assert_eq!(partial[0].key, "docs");
        assert!(partial.iter().all(|s| s.key.contains("doc")));

        // Exact match excluded (case-insensitive)
        let exact = rank_suggestions("GOOGLE", candidates.clone(), 3);
        assert!(!exact.iter().any(|s| s.key == "google"));

        // Completely unrelated query returns empty
        let none = rank_suggestions("zzzzqqq", candidates, 3);
        assert!(none.is_empty());
    }
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test similarity::tests`
Expected: FAIL (stubbed functions return empty / 0).

- [ ] **Step 3: Implement `extract_bigrams`, `damerau_levenshtein`, and `rank_suggestions` in `src/similarity.rs`**

Implementation approach:
- `extract_bigrams`: lowercase `keyword` into `Vec<char>`, collect adjacent 2-char windows into a `BTreeSet<String>`, return `Vec<String>`.
- `damerau_levenshtein`: standard Optimal String Alignment (OSA) DP over `Vec<char>` where substitution/insertion/deletion/adjacent-transposition each cost 1.
- `rank_suggestions`:
  - Trim & lowercase `query`; if empty or `limit == 0`, return empty.
  - For each `(key, target)`, lowercase `key` as `cand`:
    - Skip if `cand == q` (exact case-insensitive match).
    - Compute `dist = damerau_levenshtein(&q, &cand)` and `max_len = q.chars().count().max(cand.chars().count())`.
    - Base typo score: `edit_sim = 1.0 - (dist as f64 / max_len as f64)`.
    - Partial match score:
      - Prefix match (`cand.starts_with(&q)` or `q.starts_with(&cand)`): score `0.85 + 0.14 * (min_len / max_len)`.
      - Substring match (`cand.contains(&q)` or (`cand.len() >= 2 && q.contains(&cand)`)): score `0.72 + 0.12 * (min_len / max_len)`.
      - Otherwise: `edit_sim`.
    - Take `score = partial_score.max(edit_sim)`.
    - Accept if `score >= 0.55` (for `q.chars().count() == 1`, require prefix or substring match so single characters don't accidentally pass via edit ratio on 2-char unrelated keys).
  - Sort descending by `score`, then ascending by `dist`, then ascending by `key`, and truncate to `limit`.

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test similarity::tests`
Expected: PASS (all 3 tests green, zero warnings).

- [ ] **Step 5: Commit**

```bash
git add src/similarity.rs src/main.rs
git commit -m "feat: add similarity bigram extraction and ranking module"
```

---

### Task 2: Database `link_grams` Schema, Migration `v0000004`, Maintenance & Candidate Lookup

**Files:**
- Modify: `db/sqlite/full_schema.sql`
- Modify: `db/postgres/full_schema.sql`
- Create: `db/sqlite/migration_v0000004.sql`
- Create: `db/postgres/migration_v0000004.sql`
- Modify: `src/db/mod.rs:475-625` (update `save_link` + add `find_similar_link_candidates` + tests)

**Interfaces:**
- Consumes: `crate::similarity::extract_bigrams`
- Produces: `Database::find_similar_link_candidates(&self, user_id: i32, query: &str, limit: usize) -> Result<Vec<(String, String)>, DbError>`

- [ ] **Step 1: Add `link_grams` DDL to `full_schema.sql` and create `migration_v0000004.sql` for both SQLite and PostgreSQL**

- In `db/sqlite/full_schema.sql` and `db/sqlite/migration_v0000004.sql`, define:
  - `CREATE TABLE IF NOT EXISTS link_grams (user_id INTEGER NOT NULL REFERENCES users(user_id) ON DELETE CASCADE, link_id INTEGER NOT NULL REFERENCES links(link_id) ON DELETE CASCADE, gram VARCHAR(2) NOT NULL, PRIMARY KEY (link_id, gram));`
  - `CREATE INDEX IF NOT EXISTS idx_link_grams_user_gram ON link_grams(user_id, gram);`
  - In `db/sqlite/migration_v0000004.sql` only, append the `WITH RECURSIVE` backfill using `LENGTH(link_keyword) >= 2`, `LOWER(link_keyword)`, `SUBSTR(kw, pos, 2)`, and `INSERT OR IGNORE INTO link_grams`.
- In `db/postgres/full_schema.sql` and `db/postgres/migration_v0000004.sql`, define the matching `golinks.link_grams` table and `idx_link_grams_user_gram` index, and in `db/postgres/migration_v0000004.sql` append the `WITH RECURSIVE` backfill using `CHAR_LENGTH(link_keyword) >= 2`, `LOWER(link_keyword)`, `SUBSTR(kw, pos, 2)`, and `ON CONFLICT (link_id, gram) DO NOTHING`.

- [ ] **Step 2: Write failing DB tests in `src/db/mod.rs`**

Add tests in `src/db/mod.rs` covering:
1. `save_link_maintains_link_grams_on_create_rename_and_delete` — creates `google`, verifies `find_similar_link_candidates(user_id, "gogle", 25)` returns `google`; renames `google` → `search`, verifies `gogle` no longer returns `google` and `serch` returns `search`; deletes `search`, verifies `serch` returns empty.
2. `find_similar_link_candidates_isolates_users_and_escapes_like_wildcards` — User A owns `google`, User B owns `notes`; User B querying `gogle` gets empty; querying `%` or `_` (1-char `LIKE` fallback) does not match `google` or `notes`; querying `g` (1-char `LIKE` fallback) returns `google` for User A.
3. `migration_v0000004_backfills_link_grams_for_existing_links` — initializes a SQLite DB up through `v0000003`, inserts a user + links (`google`, `docs`, `a`), runs `run_sqlite_migrations` with the full embedded spec, and verifies `find_similar_link_candidates` finds `google` for `gogle` and `docs` for `doc`.

- [ ] **Step 3: Run DB tests to verify they fail**

Run: `cargo test db::tests`
Expected: FAIL (`find_similar_link_candidates` not defined).

- [ ] **Step 4: Maintain `link_grams` in `save_link` and implement `find_similar_link_candidates` in `src/db/mod.rs`**

- Inside `save_link` (both SQLite and PostgreSQL branches, within the existing transaction after obtaining `link_id`):
  - `DELETE FROM link_grams WHERE link_id = ?` (`$1` in Postgres).
  - For each `gram` in `crate::similarity::extract_bigrams(key)`:
    - `INSERT INTO link_grams (user_id, link_id, gram) VALUES (?, ?, ?) ON CONFLICT (link_id, gram) DO NOTHING` (`$1, $2, $3` in Postgres).
- Implement `Database::find_similar_link_candidates(&self, user_id: i32, query: &str, limit: usize) -> Result<Vec<(String, String)>, DbError>`:
  - Trim `query`; if empty or `limit == 0`, return `Ok(Vec::new())`.
  - Compute `grams = crate::similarity::extract_bigrams(trimmed)`.
  - If `!grams.is_empty()`:
    - Build a parameterized query via `sqlx::QueryBuilder` selecting `l.link_keyword, l.link_target` from `link_grams g INNER JOIN links l ON l.link_id = g.link_id WHERE g.user_id = <user_id> AND g.gram IN (<grams...>) GROUP BY l.link_id, l.link_keyword, l.link_target ORDER BY COUNT(*) DESC, l.link_keyword ASC LIMIT <limit>`.
    - If non-empty, return those rows.
    - If empty AND `trimmed.chars().count() == 2` (2-char typo with 0 shared bigrams, e.g. `ax` → `ab`): fall through to the escaped `LIKE` fallback on the first character.
  - For 1-char queries (or the 2-char 0-overlap fallback):
    - Escape `\`, `%`, `_` in the lowercase search fragment, construct `%{escaped}%`, and query `SELECT link_keyword, link_target FROM links WHERE user_id = ? AND LOWER(link_keyword) LIKE ? ESCAPE '\' ORDER BY link_keyword ASC LIMIT ?` (`$1, $2, $3` in Postgres).

- [ ] **Step 5: Run DB and migration tests to verify they pass**

Run: `cargo test db::`
Expected: PASS (all existing and new DB/migration tests pass, zero warnings).

- [ ] **Step 6: Commit**

```bash
git add db/sqlite/full_schema.sql db/postgres/full_schema.sql db/sqlite/migration_v0000004.sql db/postgres/migration_v0000004.sql src/db/mod.rs
git commit -m "feat: add link_grams table, v0000004 migration, and DB candidate lookup"
```

---

### Task 3: Backend `suggestLinks` Endpoint & `golinks_pending_query` Cookie (`src/main.rs`)

**Files:**
- Modify: `src/main.rs:63-72` (`RootQuery`), `src/main.rs:353-404` (`handle_root_get`), `src/main.rs:527-596` (`handle_redirect`), and integration tests in `src/main.rs`.

**Interfaces:**
- Consumes:
  - `Database::find_similar_link_candidates(&self, user_id: i32, query: &str, limit: usize) -> Result<Vec<(String, String)>, DbError>`
  - `similarity::rank_suggestions(query: &str, candidates: Vec<(String, String)>, limit: usize) -> Vec<SuggestedLink>`
- Produces:
  - HTTP `GET /?action=suggestLinks&keyword=<kw>` → `200 OK` JSON `{ "suggestions": [ { "key": "...", "target": "..." }, ... ] }` (with refreshed `golinks_auth` cookie; `401` JSON with `oidcEnabled` when unauthenticated).
  - Cookie `golinks_pending_query` set on miss when `rest_raw` is non-empty: base64url (no pad) of `{"key":"<link_key>","rest":"<rest_raw>"}`, attributes `SameSite=Lax; Path=/; Max-Age=60` (+ `; Secure` when `state.secure_cookie` is true); cleared (`Max-Age=0`) on miss when `rest_raw` is empty (or when encoded payload exceeds 2048 bytes).

- [ ] **Step 1: Write failing HTTP integration tests in `src/main.rs`**

Add integration tests in `src/main.rs`:
1. `suggest_links_requires_auth_and_returns_top_three_for_current_user` — unauthenticated `GET /?action=suggestLinks&keyword=gogle` returns `401` with `oidcEnabled`; authenticated returns `200` with refreshed `golinks_auth`, up to 3 suggestions (`google` first), excludes exact match, returns `[]` for unrelated query, and isolates users (User B does not see User A's links).
2. `redirect_miss_sets_pending_query_cookie_with_param_and_clears_without_param` —
   - Request `/gogle%20c%2B%2B%20docs` (miss with special chars) → `302` to `/#/edit/gogle` (no query string in `Location`), `Set-Cookie` contains `golinks_pending_query=<b64>; SameSite=Lax; Path=/; Max-Age=60` (and `; Secure` when `secure_cookie` is true, omitted when false), decoding `<b64>` yields `{"key":"gogle","rest":"c%2B%2B%20docs"}`.
   - Request `/gogle` (miss without param) → `302` to `/#/edit/gogle`, `Set-Cookie` contains `golinks_pending_query=; SameSite=Lax; Path=/; Max-Age=0`.

- [ ] **Step 2: Run the new tests to verify they fail**

Run: `cargo test suggest_links_requires_auth redirect_miss_sets_pending_query`
Expected: FAIL (`Unknown action` / missing `golinks_pending_query` cookie).

- [ ] **Step 3: Implement `suggestLinks` and `golinks_pending_query` cookie helpers in `src/main.rs`**

- Add `keyword: Option<String>` to `RootQuery`.
- Add constants/helpers:
  - `const PENDING_QUERY_COOKIE_NAME: &str = "golinks_pending_query";`
  - `const PENDING_QUERY_TTL_SECS: u64 = 60;`
  - `const MAX_PENDING_QUERY_COOKIE_BYTES: usize = 2048;`
  - `build_pending_query_cookie(key: &str, rest_raw: &str, secure: bool) -> HeaderValue` (encodes `{"key": key, "rest": rest_raw}` with `URL_SAFE_NO_PAD`; if encoded length exceeds `MAX_PENDING_QUERY_COOKIE_BYTES`, returns `build_clear_pending_query_cookie(secure)`).
  - `build_clear_pending_query_cookie(secure: bool) -> HeaderValue` (`golinks_pending_query=; SameSite=Lax; Path=/; Max-Age=0[; Secure]`).
- In `handle_root_get`, add `Some("suggestLinks")` arm:
  - Authenticate session via `authenticate_session(&state, &headers).await`; return `unauthorized_json(&state)` on `Ok(None)`.
  - Read `keyword = query.keyword.as_deref().unwrap_or("").trim()`.
  - If `keyword.is_empty()`, return `200 OK` `{ "suggestions": [] }` with refreshed `golinks_auth`.
  - Call `state.db.find_similar_link_candidates(user.user_id, keyword, 25).await`, then `similarity::rank_suggestions(keyword, candidates, 3)`.
  - Return `200 OK` `Json(json!({ "suggestions": suggestions }))` with refreshed `golinks_auth`.
- In `handle_redirect` on `Ok(None)`:
  - Keep `Location: /#/edit/{encoded_key}` unchanged.
  - Append `build_pending_query_cookie(link_key.as_ref(), rest_raw, state.secure_cookie)` if `!rest_raw.is_empty()`, else `build_clear_pending_query_cookie(state.secure_cookie)`.

- [ ] **Step 4: Run all Rust tests to verify they pass**

Run: `cargo test`
Expected: PASS (all tests green, zero compiler warnings).

- [ ] **Step 5: Commit**

```bash
git add src/main.rs
git commit -m "feat: add suggestLinks API and pending query cookie on redirect miss"
```

---

### Task 4: Frontend "Did you mean?" UI & Pending Query Handoff

**Files:**
- Modify: `frontend/src/api.js`
- Modify: `frontend/src/components/EditLink.jsx`
- Modify: `frontend/src/styles.css`

**Interfaces:**
- Consumes:
  - `GET /?action=suggestLinks&keyword=<encoded>` returning `{ suggestions: [{ key, target }] }`
  - Cookie `golinks_pending_query` containing URL-safe base64 JSON `{"key":"...","rest":"..."}`
- Produces:
  - `suggestLinks(keyword)` exported from `frontend/src/api.js`
  - "Did you mean?" card rendered above the New Link card in `EditLink.jsx` when `!isExisting && routeKeyword && suggestions.length > 0`

- [ ] **Step 1: Add `suggestLinks(keyword)` to `frontend/src/api.js`**

Export `async function suggestLinks(keyword)` calling `GET /?action=suggestLinks&keyword=${encodeURIComponent(keyword)}` with `credentials: 'same-origin'` and `Accept: 'application/json'`. Throw `UnauthorizedError(data.oidcEnabled)` on `401`, throw `Error` on other non-OK statuses, and return `Array.isArray(data.suggestions) ? data.suggestions : []`.

- [ ] **Step 2: Update `frontend/src/components/EditLink.jsx` to consume `golinks_pending_query`, fetch suggestions, and render "Did you mean?"**

- Add small helpers in `EditLink.jsx`:
  - `readAndClearPendingQuery(expectedKey)`: parses `document.cookie` for `golinks_pending_query`, expires it (`document.cookie = 'golinks_pending_query=; Path=/; Max-Age=0; SameSite=Lax'`), decodes base64url UTF-8 JSON (`atob` + `Uint8Array` + `TextDecoder`), and returns `parsed.rest` only if `parsed.key === expectedKey && typeof parsed.rest === 'string' && parsed.rest.length > 0`, otherwise `''`.
  - `safeDecodeQuery(raw)`: `decodeURIComponent(raw)` wrapped in `try/catch` (falls back to `raw`).
- In `EditLink`:
  - Track `suggestions` (`[]`) and `pendingRestRaw` (`''`) in state.
  - In `useEffect` keyed on `[routeKeyword, isExisting, onUnauthorized]`:
    - If `isExisting || !routeKeyword`: reset `suggestions` to `[]` and `pendingRestRaw` to `''`, return.
    - Set `pendingRestRaw(readAndClearPendingQuery(routeKeyword))`.
    - Fetch `suggestLinks(routeKeyword)` with a `cancelled` flag; on `UnauthorizedError` call `onUnauthorized(err.oidcEnabled)`; on other errors set `suggestions` to `[]` silently so the New Link form stays usable.
  - On clicking a suggestion `item`:
    - Build destination: `const encodedKey = encodeURIComponent(item.key); const dest = pendingRestRaw ? \`/${encodedKey}%20${pendingRestRaw}\` : \`/${encodedKey}\`;`
    - Navigate via `window.location.assign(dest)`.
  - When `!isExisting && routeKeyword && suggestions.length > 0`, render `<div className="card suggestions-card">` right above `<div className="card edit-card">`:
    - Heading: `<h2>Did you mean?</h2>`
    - If `pendingRestRaw`: `<p className="muted suggestions-query">Redirecting with query: <code>{safeDecodeQuery(pendingRestRaw)}</code></p>`
    - List of `<button type="button" className="suggestion-item">` rows showing `<span className="suggestion-key">{item.key}</span>` and `<span className="suggestion-target">{item.target}</span>`.

- [ ] **Step 3: Style the "Did you mean?" card in `frontend/src/styles.css`**

Add `.suggestions-card`, `.suggestions-card h2`, `.suggestions-query`, `.suggestions-list`, `.suggestion-item`, `.suggestion-key`, `.suggestion-target` using existing CSS variables (`--surface`, `--border`, `--bg`, `--hover`, `--primary`, `--muted`, `--text`) so both light and dark modes match the rest of the app cleanly.

- [ ] **Step 4: Build the frontend single-file bundle**

Run: `npm --prefix frontend run build`
Expected: PASS — produces `frontend/dist/index.html` with zero errors.

- [ ] **Step 5: Commit**

```bash
git add frontend/src/api.js frontend/src/components/EditLink.jsx frontend/src/styles.css
git commit -m "feat: render Did you mean suggestions and preserve query param on miss"
```

---

### Task 5: Documentation Updates & Full Verification

**Files:**
- Modify: `AGENTS.md`
- Modify: `MEMORY.md`
- Modify: `README.md`

- [ ] **Step 1: Update `AGENTS.md`, `MEMORY.md`, and `README.md`**

- `AGENTS.md`: document `src/similarity.rs`, `link_grams` + `migration_v0000004.sql`, `?action=suggestLinks`, and `golinks_pending_query` cookie behavior.
- `MEMORY.md`: update schema/migration list, module list, API endpoints, and feature notes to stay in sync.
- `README.md`: briefly document the "Did you mean?" suggestions on missed keywords and `%s` parameter preservation.

- [ ] **Step 2: Run full build and test verification**

Run:
- `cargo build`
- `cargo test`
- `npm --prefix frontend run build`

Expected: All three exit 0 with zero compiler warnings and all tests passing.

- [ ] **Step 3: Commit**

```bash
git add AGENTS.md MEMORY.md README.md
git commit -m "docs: document Did you mean suggestions and link_grams migration"
```
