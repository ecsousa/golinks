// SPDX-License-Identifier: AGPL-3.0-or-later

pub mod config;
pub mod migrations;

use std::collections::HashMap;
use std::fmt;
use std::path::Path;

use serde::Serialize;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
use sqlx::{PgPool, Postgres, QueryBuilder, Sqlite, SqlitePool};

use crate::auth;
use crate::db::config::DbConfig;
use crate::similarity;

/// Database and migration error type.
#[derive(Debug)]
pub enum DbError {
    Sqlx(sqlx::Error),
    Migration(String),
    Io(String),
}

impl fmt::Display for DbError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sqlx(err) => write!(f, "database error: {err}"),
            Self::Migration(msg) => write!(f, "migration error: {msg}"),
            Self::Io(msg) => write!(f, "database I/O error: {msg}"),
        }
    }
}

impl std::error::Error for DbError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Sqlx(err) => Some(err),
            Self::Migration(_) | Self::Io(_) => None,
        }
    }
}

impl From<sqlx::Error> for DbError {
    fn from(err: sqlx::Error) -> Self {
        Self::Sqlx(err)
    }
}

/// User record stored in the `users` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User {
    pub user_id: i32,
    #[cfg_attr(not(test), allow(dead_code))]
    pub user_name: String,
    pub user_secret: String,
}

/// Returns `true` when `target` contains a `%s` parameter placeholder.
pub fn is_target_parametrized(target: &str) -> bool {
    target.contains("%s")
}

/// Link entry with its keyword, target URL, and sorted tags.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LinkEntry {
    pub key: String,
    pub target: String,
    pub tags: Vec<String>,
}

/// Complete per-user links list and sorted list of all tags belonging to the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LinksPayload {
    pub links: Vec<LinkEntry>,
    pub tags: Vec<String>,
}

/// Outcome of creating or updating a link for a user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveLinkResult {
    Saved(LinksPayload),
    Conflict,
    Ambiguous,
}

/// Outcome of deleting a link for a user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeleteLinkResult {
    Deleted(LinksPayload),
    NotFound,
    Ambiguous,
}

/// Per-user configuration persisted in `user_config`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UserConfig {
    pub fallback_search_url: Option<String>,
    pub fallback_suggestions_url: Option<String>,
}

fn user_from_row((user_id, user_name, user_secret): (i32, String, String)) -> User {
    User {
        user_id,
        user_name,
        user_secret,
    }
}

fn escape_like_pattern(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

#[derive(Clone)]
pub(crate) enum Backend {
    Sqlite(SqlitePool),
    Postgres(PgPool),
}

/// Active database connection pool wrapper supporting SQLite and PostgreSQL.
#[derive(Clone)]
pub struct Database {
    pub(crate) backend: Backend,
}

impl Database {
    /// Connects to the configured database backend.
    pub async fn connect(config: &DbConfig) -> Result<Self, DbError> {
        match config {
            DbConfig::Sqlite { path } => {
                let is_memory = path == ":memory:";
                if !is_memory {
                    if let Some(parent) = Path::new(path).parent() {
                        if !parent.as_os_str().is_empty() {
                            std::fs::create_dir_all(parent).map_err(|err| {
                                DbError::Io(format!(
                                    "failed to create sqlite directory '{}': {err}",
                                    parent.display()
                                ))
                            })?;
                        }
                    }
                }

                let mut options = SqliteConnectOptions::new()
                    .filename(path)
                    .create_if_missing(true)
                    .foreign_keys(true);
                if !is_memory {
                    options = options.journal_mode(SqliteJournalMode::Wal);
                }

                let max_connections = if is_memory { 1 } else { 5 };
                let pool = SqlitePoolOptions::new()
                    .max_connections(max_connections)
                    .connect_with(options)
                    .await?;

                Ok(Self {
                    backend: Backend::Sqlite(pool),
                })
            }
            DbConfig::Postgresql {
                host,
                port,
                database,
                username,
                password,
            } => {
                let options = PgConnectOptions::new()
                    .host(host)
                    .port(*port)
                    .database(database)
                    .username(username)
                    .password(password)
                    .options([("search_path", "golinks")]);

                let pool = PgPoolOptions::new()
                    .max_connections(10)
                    .connect_with(options)
                    .await?;

                Ok(Self {
                    backend: Backend::Postgres(pool),
                })
            }
        }
    }

    /// Runs embedded schema initialization or incremental migrations for the active backend.
    pub async fn run_migrations(&self) -> Result<(), DbError> {
        match &self.backend {
            Backend::Sqlite(pool) => {
                migrations::run_sqlite_migrations(pool, &migrations::embedded_sqlite_spec()).await
            }
            Backend::Postgres(pool) => {
                migrations::run_postgres_migrations(pool, &migrations::embedded_postgres_spec())
                    .await
            }
        }
    }

    /// Creates a user if absent, or updates `user_secret` if it changed.
    pub async fn sync_user(&self, user_name: &str, user_secret: &str) -> Result<User, DbError> {
        let existing = match self.get_user_by_name(user_name).await? {
            Some(user) => user,
            None => {
                let inserted = match &self.backend {
                    Backend::Sqlite(pool) => {
                        sqlx::query_as::<_, (i32, String, String)>(
                            "INSERT INTO users (user_name, user_secret) VALUES (?, ?) \
                             ON CONFLICT (user_name) DO NOTHING \
                             RETURNING user_id, user_name, user_secret",
                        )
                        .bind(user_name)
                        .bind(user_secret)
                        .fetch_optional(pool)
                        .await?
                    }
                    Backend::Postgres(pool) => {
                        sqlx::query_as::<_, (i32, String, String)>(
                            "INSERT INTO users (user_name, user_secret) VALUES ($1, $2) \
                             ON CONFLICT (user_name) DO NOTHING \
                             RETURNING user_id, user_name, user_secret",
                        )
                        .bind(user_name)
                        .bind(user_secret)
                        .fetch_optional(pool)
                        .await?
                    }
                };
                if let Some(row) = inserted {
                    return Ok(user_from_row(row));
                }
                self.get_user_by_name(user_name)
                    .await?
                    .ok_or_else(|| DbError::Sqlx(sqlx::Error::RowNotFound))?
            }
        };

        if auth::constant_time_eq(&existing.user_secret, user_secret) {
            return Ok(existing);
        }

        let row = match &self.backend {
            Backend::Sqlite(pool) => {
                sqlx::query_as::<_, (i32, String, String)>(
                    "UPDATE users SET user_secret = ?, updated_on = CURRENT_TIMESTAMP \
                     WHERE user_id = ? \
                     RETURNING user_id, user_name, user_secret",
                )
                .bind(user_secret)
                .bind(existing.user_id)
                .fetch_one(pool)
                .await?
            }
            Backend::Postgres(pool) => {
                sqlx::query_as::<_, (i32, String, String)>(
                    "UPDATE users SET user_secret = $1, updated_on = CURRENT_TIMESTAMP \
                     WHERE user_id = $2 \
                     RETURNING user_id, user_name, user_secret",
                )
                .bind(user_secret)
                .bind(existing.user_id)
                .fetch_one(pool)
                .await?
            }
        };
        Ok(user_from_row(row))
    }

    /// Returns an existing user (preserving any non-empty `user_secret`), rotates `user_secret`
    /// if the existing row has an empty secret, or creates a new user with `new_secret`.
    pub async fn get_or_create_user(
        &self,
        user_name: &str,
        new_secret: &str,
    ) -> Result<User, DbError> {
        let existing = match self.get_user_by_name(user_name).await? {
            Some(user) => user,
            None => {
                let inserted = match &self.backend {
                    Backend::Sqlite(pool) => {
                        sqlx::query_as::<_, (i32, String, String)>(
                            "INSERT INTO users (user_name, user_secret) VALUES (?, ?) \
                             ON CONFLICT (user_name) DO NOTHING \
                             RETURNING user_id, user_name, user_secret",
                        )
                        .bind(user_name)
                        .bind(new_secret)
                        .fetch_optional(pool)
                        .await?
                    }
                    Backend::Postgres(pool) => {
                        sqlx::query_as::<_, (i32, String, String)>(
                            "INSERT INTO users (user_name, user_secret) VALUES ($1, $2) \
                             ON CONFLICT (user_name) DO NOTHING \
                             RETURNING user_id, user_name, user_secret",
                        )
                        .bind(user_name)
                        .bind(new_secret)
                        .fetch_optional(pool)
                        .await?
                    }
                };
                if let Some(row) = inserted {
                    return Ok(user_from_row(row));
                }
                self.get_user_by_name(user_name)
                    .await?
                    .ok_or_else(|| DbError::Sqlx(sqlx::Error::RowNotFound))?
            }
        };

        if !existing.user_secret.trim().is_empty() {
            return Ok(existing);
        }

        let updated = match &self.backend {
            Backend::Sqlite(pool) => {
                sqlx::query_as::<_, (i32, String, String)>(
                    "UPDATE users SET user_secret = ?, updated_on = CURRENT_TIMESTAMP \
                     WHERE user_id = ? AND TRIM(user_secret) = '' \
                     RETURNING user_id, user_name, user_secret",
                )
                .bind(new_secret)
                .bind(existing.user_id)
                .fetch_optional(pool)
                .await?
            }
            Backend::Postgres(pool) => {
                sqlx::query_as::<_, (i32, String, String)>(
                    "UPDATE users SET user_secret = $1, updated_on = CURRENT_TIMESTAMP \
                     WHERE user_id = $2 AND TRIM(user_secret) = '' \
                     RETURNING user_id, user_name, user_secret",
                )
                .bind(new_secret)
                .bind(existing.user_id)
                .fetch_optional(pool)
                .await?
            }
        };
        if let Some(row) = updated {
            return Ok(user_from_row(row));
        }

        self.get_user_by_id(existing.user_id)
            .await?
            .ok_or_else(|| DbError::Sqlx(sqlx::Error::RowNotFound))
    }

    /// Fetches a user by primary key `user_id`.
    pub async fn get_user_by_id(&self, user_id: i32) -> Result<Option<User>, DbError> {
        let row = match &self.backend {
            Backend::Sqlite(pool) => {
                sqlx::query_as::<_, (i32, String, String)>(
                    "SELECT user_id, user_name, user_secret FROM users WHERE user_id = ?",
                )
                .bind(user_id)
                .fetch_optional(pool)
                .await?
            }
            Backend::Postgres(pool) => {
                sqlx::query_as::<_, (i32, String, String)>(
                    "SELECT user_id, user_name, user_secret FROM users WHERE user_id = $1",
                )
                .bind(user_id)
                .fetch_optional(pool)
                .await?
            }
        };
        Ok(row.map(user_from_row))
    }

    /// Fetches a user by unique `user_name`.
    pub async fn get_user_by_name(&self, user_name: &str) -> Result<Option<User>, DbError> {
        let row = match &self.backend {
            Backend::Sqlite(pool) => {
                sqlx::query_as::<_, (i32, String, String)>(
                    "SELECT user_id, user_name, user_secret FROM users WHERE user_name = ?",
                )
                .bind(user_name)
                .fetch_optional(pool)
                .await?
            }
            Backend::Postgres(pool) => {
                sqlx::query_as::<_, (i32, String, String)>(
                    "SELECT user_id, user_name, user_secret FROM users WHERE user_name = $1",
                )
                .bind(user_name)
                .fetch_optional(pool)
                .await?
            }
        };
        Ok(row.map(user_from_row))
    }

    /// Returns the user's non-empty `access_secret`, generating and persisting a unique
    /// 64-character hex random token on first access (or if cleared to NULL/empty).
    pub async fn ensure_user_access_secret(&self, user_id: i32) -> Result<String, DbError> {
        let fetch_current = || async {
            let row = match &self.backend {
                Backend::Sqlite(pool) => {
                    sqlx::query_scalar::<_, Option<String>>(
                        "SELECT access_secret FROM users WHERE user_id = ?",
                    )
                    .bind(user_id)
                    .fetch_optional(pool)
                    .await?
                }
                Backend::Postgres(pool) => {
                    sqlx::query_scalar::<_, Option<String>>(
                        "SELECT access_secret FROM users WHERE user_id = $1",
                    )
                    .bind(user_id)
                    .fetch_optional(pool)
                    .await?
                }
            };
            match row {
                Some(Some(s)) if !s.trim().is_empty() => Ok(Some(s)),
                Some(_) => Ok(None),
                None => Err(DbError::Sqlx(sqlx::Error::RowNotFound)),
            }
        };

        if let Some(existing) = fetch_current().await? {
            return Ok(existing);
        }

        for _ in 0..5 {
            let candidate = auth::generate_random_user_secret();
            let update_res = match &self.backend {
                Backend::Sqlite(pool) => {
                    sqlx::query_scalar::<_, String>(
                        "UPDATE users SET access_secret = ?, updated_on = CURRENT_TIMESTAMP \
                         WHERE user_id = ? AND (access_secret IS NULL OR TRIM(access_secret) = '') \
                         RETURNING access_secret",
                    )
                    .bind(&candidate)
                    .bind(user_id)
                    .fetch_optional(pool)
                    .await
                }
                Backend::Postgres(pool) => {
                    sqlx::query_scalar::<_, String>(
                        "UPDATE users SET access_secret = $1, updated_on = CURRENT_TIMESTAMP \
                         WHERE user_id = $2 AND (access_secret IS NULL OR TRIM(access_secret) = '') \
                         RETURNING access_secret",
                    )
                    .bind(&candidate)
                    .bind(user_id)
                    .fetch_optional(pool)
                    .await
                }
            };

            match update_res {
                Ok(Some(saved)) => return Ok(saved),
                Ok(None) => {
                    if let Some(existing) = fetch_current().await? {
                        return Ok(existing);
                    }
                }
                Err(sqlx::Error::Database(db_err)) if db_err.is_unique_violation() => continue,
                Err(err) => return Err(DbError::Sqlx(err)),
            }
        }

        Err(DbError::Migration(
            "failed to generate unique access_secret after retries".to_string(),
        ))
    }

    /// Fetches a user by unique `access_secret` using constant-time verification.
    pub async fn get_user_by_access_secret(&self, secret: &str) -> Result<Option<User>, DbError> {
        if secret.trim().is_empty() {
            return Ok(None);
        }
        let row = match &self.backend {
            Backend::Sqlite(pool) => {
                sqlx::query_as::<_, (i32, String, String, Option<String>)>(
                    "SELECT user_id, user_name, user_secret, access_secret FROM users WHERE access_secret = ?",
                )
                .bind(secret)
                .fetch_optional(pool)
                .await?
            }
            Backend::Postgres(pool) => {
                sqlx::query_as::<_, (i32, String, String, Option<String>)>(
                    "SELECT user_id, user_name, user_secret, access_secret FROM users WHERE access_secret = $1",
                )
                .bind(secret)
                .fetch_optional(pool)
                .await?
            }
        };

        Ok(match row {
            Some((user_id, user_name, user_secret, Some(stored)))
                if auth::constant_time_eq(&stored, secret) =>
            {
                Some(User {
                    user_id,
                    user_name,
                    user_secret,
                })
            }
            _ => None,
        })
    }

    /// Lists all links and tags belonging to `user_id`, ordered alphabetically
    /// (non-parametrized before parametrized for matching keywords).
    pub async fn list_links(&self, user_id: i32) -> Result<LinksPayload, DbError> {
        let (link_rows, link_tag_rows, all_tags) = match &self.backend {
            Backend::Sqlite(pool) => {
                let link_rows = sqlx::query_as::<_, (i32, String, String)>(
                    "SELECT link_id, link_keyword, link_target FROM links \
                     WHERE user_id = ? ORDER BY link_keyword ASC, is_parametrized ASC",
                )
                .bind(user_id)
                .fetch_all(pool)
                .await?;

                let link_tag_rows = sqlx::query_as::<_, (i32, String)>(
                    "SELECT lt.link_id, t.tag_name \
                     FROM link_tags lt \
                     INNER JOIN tags t ON t.tag_id = lt.tag_id \
                     WHERE t.user_id = ? \
                     ORDER BY t.tag_name ASC",
                )
                .bind(user_id)
                .fetch_all(pool)
                .await?;

                let all_tags = sqlx::query_scalar::<_, String>(
                    "SELECT tag_name FROM tags WHERE user_id = ? ORDER BY tag_name ASC",
                )
                .bind(user_id)
                .fetch_all(pool)
                .await?;

                (link_rows, link_tag_rows, all_tags)
            }
            Backend::Postgres(pool) => {
                let link_rows = sqlx::query_as::<_, (i32, String, String)>(
                    "SELECT link_id, link_keyword, link_target FROM links \
                     WHERE user_id = $1 ORDER BY link_keyword ASC, is_parametrized ASC",
                )
                .bind(user_id)
                .fetch_all(pool)
                .await?;

                let link_tag_rows = sqlx::query_as::<_, (i32, String)>(
                    "SELECT lt.link_id, t.tag_name \
                     FROM link_tags lt \
                     INNER JOIN tags t ON t.tag_id = lt.tag_id \
                     WHERE t.user_id = $1 \
                     ORDER BY t.tag_name ASC",
                )
                .bind(user_id)
                .fetch_all(pool)
                .await?;

                let all_tags = sqlx::query_scalar::<_, String>(
                    "SELECT tag_name FROM tags WHERE user_id = $1 ORDER BY tag_name ASC",
                )
                .bind(user_id)
                .fetch_all(pool)
                .await?;

                (link_rows, link_tag_rows, all_tags)
            }
        };

        let mut tags_by_link_id: HashMap<i32, Vec<String>> = HashMap::new();
        for (link_id, tag_name) in link_tag_rows {
            tags_by_link_id.entry(link_id).or_default().push(tag_name);
        }

        let links = link_rows
            .into_iter()
            .map(|(link_id, key, target)| {
                let tags = tags_by_link_id.remove(&link_id).unwrap_or_default();
                LinkEntry { key, target, tags }
            })
            .collect();

        Ok(LinksPayload {
            links,
            tags: all_tags,
        })
    }

    /// Looks up a single link target for `user_id`, `keyword`, and `is_parametrized`.
    pub async fn get_link_target(
        &self,
        user_id: i32,
        keyword: &str,
        is_parametrized: bool,
    ) -> Result<Option<String>, DbError> {
        let target = match &self.backend {
            Backend::Sqlite(pool) => {
                sqlx::query_scalar::<_, String>(
                    "SELECT link_target FROM links \
                     WHERE user_id = ? AND link_keyword = ? AND is_parametrized = ?",
                )
                .bind(user_id)
                .bind(keyword)
                .bind(is_parametrized)
                .fetch_optional(pool)
                .await?
            }
            Backend::Postgres(pool) => {
                sqlx::query_scalar::<_, String>(
                    "SELECT link_target FROM links \
                     WHERE user_id = $1 AND link_keyword = $2 AND is_parametrized = $3",
                )
                .bind(user_id)
                .bind(keyword)
                .bind(is_parametrized)
                .fetch_optional(pool)
                .await?
            }
        };
        Ok(target)
    }

    /// Atomically creates, updates, or renames a link and replaces its tags for `user_id`,
    /// auto-deleting any tags no longer referenced by any link of `user_id`.
    /// `is_parametrized` is derived automatically from whether `target` contains `%s`.
    /// Returns `SaveLinkResult::Conflict` when creating or moving a link would collide with an
    /// existing `(user_id, key, is_parametrized)` entry, and `SaveLinkResult::Ambiguous` when
    /// `original_key` has both variants and `original_target` is omitted.
    pub async fn save_link(
        &self,
        user_id: i32,
        original_key: Option<&str>,
        original_target: Option<&str>,
        key: &str,
        target: &str,
        tags: &[String],
    ) -> Result<SaveLinkResult, DbError> {
        let is_parametrized = is_target_parametrized(target);
        let normalized_key = key.trim().to_lowercase();
        let key = normalized_key.as_str();
        let orig_key = original_key.map(str::trim).filter(|s| !s.is_empty());
        let orig_target = original_target.map(str::trim).filter(|s| !s.is_empty());

        match &self.backend {
            Backend::Sqlite(pool) => {
                let mut tx = pool.begin().await?;
                let (rename_from, check_conflict) = if let Some(ok) = orig_key {
                    let orig_is_param = if let Some(ot) = orig_target {
                        Some(is_target_parametrized(ot))
                    } else {
                        let variants: Vec<bool> = sqlx::query_scalar(
                            "SELECT is_parametrized FROM links WHERE user_id = ? AND link_keyword = ?",
                        )
                        .bind(user_id)
                        .bind(ok)
                        .fetch_all(&mut *tx)
                        .await?;
                        if variants.len() > 1 {
                            return Ok(SaveLinkResult::Ambiguous);
                        }
                        variants.into_iter().next()
                    };
                    match orig_is_param {
                        Some(oip) if ok != key || oip != is_parametrized => {
                            (Some((ok, oip)), true)
                        }
                        Some(_) => (None, false),
                        None => (None, true),
                    }
                } else {
                    (None, true)
                };

                let link_id: i32 = if check_conflict {
                    let inserted: Option<i32> = sqlx::query_scalar(
                        "INSERT INTO links (user_id, link_keyword, link_target, is_parametrized) \
                         VALUES (?, ?, ?, ?) \
                         ON CONFLICT (user_id, link_keyword, is_parametrized) DO NOTHING \
                         RETURNING link_id",
                    )
                    .bind(user_id)
                    .bind(key)
                    .bind(target)
                    .bind(is_parametrized)
                    .fetch_optional(&mut *tx)
                    .await?;
                    let Some(id) = inserted else {
                        return Ok(SaveLinkResult::Conflict);
                    };
                    if let Some((orig, orig_is_param)) = rename_from {
                        sqlx::query(
                            "DELETE FROM links \
                             WHERE user_id = ? AND link_keyword = ? AND is_parametrized = ?",
                        )
                        .bind(user_id)
                        .bind(orig)
                        .bind(orig_is_param)
                        .execute(&mut *tx)
                        .await?;
                    }
                    id
                } else {
                    sqlx::query_scalar(
                        "INSERT INTO links (user_id, link_keyword, link_target, is_parametrized) \
                         VALUES (?, ?, ?, ?) \
                         ON CONFLICT (user_id, link_keyword, is_parametrized) \
                         DO UPDATE SET link_target = EXCLUDED.link_target, updated_on = CURRENT_TIMESTAMP \
                         RETURNING link_id",
                    )
                    .bind(user_id)
                    .bind(key)
                    .bind(target)
                    .bind(is_parametrized)
                    .fetch_one(&mut *tx)
                    .await?
                };

                sqlx::query("DELETE FROM link_tags WHERE link_id = ?")
                    .bind(link_id)
                    .execute(&mut *tx)
                    .await?;

                sqlx::query("DELETE FROM link_grams WHERE link_id = ?")
                    .bind(link_id)
                    .execute(&mut *tx)
                    .await?;

                for gram in similarity::extract_bigrams(key) {
                    sqlx::query(
                        "INSERT INTO link_grams (user_id, link_id, gram) VALUES (?, ?, ?) \
                         ON CONFLICT (link_id, gram) DO NOTHING",
                    )
                    .bind(user_id)
                    .bind(link_id)
                    .bind(gram)
                    .execute(&mut *tx)
                    .await?;
                }

                for tag_name in tags {
                    sqlx::query(
                        "INSERT INTO tags (user_id, tag_name) VALUES (?, ?) \
                         ON CONFLICT (user_id, tag_name) DO NOTHING",
                    )
                    .bind(user_id)
                    .bind(tag_name)
                    .execute(&mut *tx)
                    .await?;

                    let tag_id: i32 = sqlx::query_scalar(
                        "SELECT tag_id FROM tags WHERE user_id = ? AND tag_name = ?",
                    )
                    .bind(user_id)
                    .bind(tag_name)
                    .fetch_one(&mut *tx)
                    .await?;

                    sqlx::query(
                        "INSERT INTO link_tags (link_id, tag_id) VALUES (?, ?) \
                         ON CONFLICT (link_id, tag_id) DO NOTHING",
                    )
                    .bind(link_id)
                    .bind(tag_id)
                    .execute(&mut *tx)
                    .await?;
                }

                sqlx::query(
                    "DELETE FROM tags \
                     WHERE user_id = ? \
                       AND NOT EXISTS (SELECT 1 FROM link_tags WHERE link_tags.tag_id = tags.tag_id)",
                )
                .bind(user_id)
                .execute(&mut *tx)
                .await?;

                tx.commit().await?;
            }
            Backend::Postgres(pool) => {
                let mut tx = pool.begin().await?;
                let (rename_from, check_conflict) = if let Some(ok) = orig_key {
                    let orig_is_param = if let Some(ot) = orig_target {
                        Some(is_target_parametrized(ot))
                    } else {
                        let variants: Vec<bool> = sqlx::query_scalar(
                            "SELECT is_parametrized FROM links WHERE user_id = $1 AND link_keyword = $2",
                        )
                        .bind(user_id)
                        .bind(ok)
                        .fetch_all(&mut *tx)
                        .await?;
                        if variants.len() > 1 {
                            return Ok(SaveLinkResult::Ambiguous);
                        }
                        variants.into_iter().next()
                    };
                    match orig_is_param {
                        Some(oip) if ok != key || oip != is_parametrized => {
                            (Some((ok, oip)), true)
                        }
                        Some(_) => (None, false),
                        None => (None, true),
                    }
                } else {
                    (None, true)
                };

                let link_id: i32 = if check_conflict {
                    let inserted: Option<i32> = sqlx::query_scalar(
                        "INSERT INTO links (user_id, link_keyword, link_target, is_parametrized) \
                         VALUES ($1, $2, $3, $4) \
                         ON CONFLICT (user_id, link_keyword, is_parametrized) DO NOTHING \
                         RETURNING link_id",
                    )
                    .bind(user_id)
                    .bind(key)
                    .bind(target)
                    .bind(is_parametrized)
                    .fetch_optional(&mut *tx)
                    .await?;
                    let Some(id) = inserted else {
                        return Ok(SaveLinkResult::Conflict);
                    };
                    if let Some((orig, orig_is_param)) = rename_from {
                        sqlx::query(
                            "DELETE FROM links \
                             WHERE user_id = $1 AND link_keyword = $2 AND is_parametrized = $3",
                        )
                        .bind(user_id)
                        .bind(orig)
                        .bind(orig_is_param)
                        .execute(&mut *tx)
                        .await?;
                    }
                    id
                } else {
                    sqlx::query_scalar(
                        "INSERT INTO links (user_id, link_keyword, link_target, is_parametrized) \
                         VALUES ($1, $2, $3, $4) \
                         ON CONFLICT (user_id, link_keyword, is_parametrized) \
                         DO UPDATE SET link_target = EXCLUDED.link_target, updated_on = CURRENT_TIMESTAMP \
                         RETURNING link_id",
                    )
                    .bind(user_id)
                    .bind(key)
                    .bind(target)
                    .bind(is_parametrized)
                    .fetch_one(&mut *tx)
                    .await?
                };

                sqlx::query("DELETE FROM link_tags WHERE link_id = $1")
                    .bind(link_id)
                    .execute(&mut *tx)
                    .await?;

                sqlx::query("DELETE FROM link_grams WHERE link_id = $1")
                    .bind(link_id)
                    .execute(&mut *tx)
                    .await?;

                for gram in similarity::extract_bigrams(key) {
                    sqlx::query(
                        "INSERT INTO link_grams (user_id, link_id, gram) VALUES ($1, $2, $3) \
                         ON CONFLICT (link_id, gram) DO NOTHING",
                    )
                    .bind(user_id)
                    .bind(link_id)
                    .bind(gram)
                    .execute(&mut *tx)
                    .await?;
                }

                for tag_name in tags {
                    sqlx::query(
                        "INSERT INTO tags (user_id, tag_name) VALUES ($1, $2) \
                         ON CONFLICT (user_id, tag_name) DO NOTHING",
                    )
                    .bind(user_id)
                    .bind(tag_name)
                    .execute(&mut *tx)
                    .await?;

                    let tag_id: i32 = sqlx::query_scalar(
                        "SELECT tag_id FROM tags WHERE user_id = $1 AND tag_name = $2",
                    )
                    .bind(user_id)
                    .bind(tag_name)
                    .fetch_one(&mut *tx)
                    .await?;

                    sqlx::query(
                        "INSERT INTO link_tags (link_id, tag_id) VALUES ($1, $2) \
                         ON CONFLICT (link_id, tag_id) DO NOTHING",
                    )
                    .bind(link_id)
                    .bind(tag_id)
                    .execute(&mut *tx)
                    .await?;
                }

                sqlx::query(
                    "DELETE FROM tags \
                     WHERE user_id = $1 \
                       AND NOT EXISTS (SELECT 1 FROM link_tags WHERE link_tags.tag_id = tags.tag_id)",
                )
                .bind(user_id)
                .execute(&mut *tx)
                .await?;

                tx.commit().await?;
            }
        }

        Ok(SaveLinkResult::Saved(self.list_links(user_id).await?))
    }

    /// Deletes a link for `user_id` by `keyword` (and optional exact `target` to disambiguate
    /// parametrized vs non-parametrized variants) and prunes any newly unused tags for `user_id`.
    pub async fn delete_link(
        &self,
        user_id: i32,
        keyword: &str,
        target: Option<&str>,
    ) -> Result<DeleteLinkResult, DbError> {
        let exact_target = target.map(str::trim).filter(|t| !t.is_empty());

        let rows_affected = match &self.backend {
            Backend::Sqlite(pool) => {
                let mut tx = pool.begin().await?;
                let affected = if let Some(target_url) = exact_target {
                    sqlx::query(
                        "DELETE FROM links \
                         WHERE user_id = ? AND link_keyword = ? AND link_target = ?",
                    )
                    .bind(user_id)
                    .bind(keyword)
                    .bind(target_url)
                    .execute(&mut *tx)
                    .await?
                    .rows_affected()
                } else {
                    let count: i64 = sqlx::query_scalar(
                        "SELECT COUNT(*) FROM links WHERE user_id = ? AND link_keyword = ?",
                    )
                    .bind(user_id)
                    .bind(keyword)
                    .fetch_one(&mut *tx)
                    .await?;
                    if count > 1 {
                        return Ok(DeleteLinkResult::Ambiguous);
                    }
                    sqlx::query("DELETE FROM links WHERE user_id = ? AND link_keyword = ?")
                        .bind(user_id)
                        .bind(keyword)
                        .execute(&mut *tx)
                        .await?
                        .rows_affected()
                };
                if affected > 0 {
                    sqlx::query(
                        "DELETE FROM tags \
                         WHERE user_id = ? \
                           AND NOT EXISTS (SELECT 1 FROM link_tags WHERE link_tags.tag_id = tags.tag_id)",
                    )
                    .bind(user_id)
                    .execute(&mut *tx)
                    .await?;
                }
                tx.commit().await?;
                affected
            }
            Backend::Postgres(pool) => {
                let mut tx = pool.begin().await?;
                let affected = if let Some(target_url) = exact_target {
                    sqlx::query(
                        "DELETE FROM links \
                         WHERE user_id = $1 AND link_keyword = $2 AND link_target = $3",
                    )
                    .bind(user_id)
                    .bind(keyword)
                    .bind(target_url)
                    .execute(&mut *tx)
                    .await?
                    .rows_affected()
                } else {
                    let count: i64 = sqlx::query_scalar(
                        "SELECT COUNT(*) FROM links WHERE user_id = $1 AND link_keyword = $2",
                    )
                    .bind(user_id)
                    .bind(keyword)
                    .fetch_one(&mut *tx)
                    .await?;
                    if count > 1 {
                        return Ok(DeleteLinkResult::Ambiguous);
                    }
                    sqlx::query("DELETE FROM links WHERE user_id = $1 AND link_keyword = $2")
                        .bind(user_id)
                        .bind(keyword)
                        .execute(&mut *tx)
                        .await?
                        .rows_affected()
                };
                if affected > 0 {
                    sqlx::query(
                        "DELETE FROM tags \
                         WHERE user_id = $1 \
                           AND NOT EXISTS (SELECT 1 FROM link_tags WHERE link_tags.tag_id = tags.tag_id)",
                    )
                    .bind(user_id)
                    .execute(&mut *tx)
                    .await?;
                }
                tx.commit().await?;
                affected
            }
        };

        if rows_affected == 0 {
            return Ok(DeleteLinkResult::NotFound);
        }

        Ok(DeleteLinkResult::Deleted(self.list_links(user_id).await?))
    }

    /// Returns up to `limit` candidate `(link_keyword, link_target)` pairs for `user_id`
    /// that share bigrams with `query` (or match via escaped `LIKE` for 1-char / 0-overlap 2-char queries).
    pub async fn find_similar_link_candidates(
        &self,
        user_id: i32,
        query: &str,
        limit: usize,
    ) -> Result<Vec<(String, String)>, DbError> {
        let trimmed = query.trim();
        if trimmed.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }

        let limit_i64 = i64::try_from(limit).unwrap_or(i64::MAX);
        let grams = similarity::extract_bigrams(trimmed);

        if !grams.is_empty() {
            let rows = match &self.backend {
                Backend::Sqlite(pool) => {
                    let mut qb: QueryBuilder<'_, Sqlite> = QueryBuilder::new(
                        "SELECT l.link_keyword, l.link_target \
                         FROM link_grams g \
                         INNER JOIN links l ON l.link_id = g.link_id \
                         WHERE g.user_id = ",
                    );
                    qb.push_bind(user_id);
                    qb.push(" AND g.gram IN (");
                    let mut separated = qb.separated(", ");
                    for gram in &grams {
                        separated.push_bind(gram);
                    }
                    separated.push_unseparated(
                        ") GROUP BY l.link_id, l.link_keyword, l.link_target, l.is_parametrized \
                         ORDER BY COUNT(*) DESC, l.link_keyword ASC, l.is_parametrized ASC LIMIT ",
                    );
                    qb.push_bind(limit_i64);
                    qb.build_query_as::<(String, String)>()
                        .fetch_all(pool)
                        .await?
                }
                Backend::Postgres(pool) => {
                    let mut qb: QueryBuilder<'_, Postgres> = QueryBuilder::new(
                        "SELECT l.link_keyword, l.link_target \
                         FROM link_grams g \
                         INNER JOIN links l ON l.link_id = g.link_id \
                         WHERE g.user_id = ",
                    );
                    qb.push_bind(user_id);
                    qb.push(" AND g.gram IN (");
                    let mut separated = qb.separated(", ");
                    for gram in &grams {
                        separated.push_bind(gram);
                    }
                    separated.push_unseparated(
                        ") GROUP BY l.link_id, l.link_keyword, l.link_target, l.is_parametrized \
                         ORDER BY COUNT(*) DESC, l.link_keyword ASC, l.is_parametrized ASC LIMIT ",
                    );
                    qb.push_bind(limit_i64);
                    qb.build_query_as::<(String, String)>()
                        .fetch_all(pool)
                        .await?
                }
            };

            if !rows.is_empty() || trimmed.chars().count() > 2 {
                return Ok(rows);
            }
        }

        let fallback_fragment = if trimmed.chars().count() == 2 {
            trimmed
                .to_lowercase()
                .chars()
                .next()
                .map(|c| c.to_string())
                .unwrap_or_default()
        } else {
            trimmed.to_lowercase()
        };

        let escaped = escape_like_pattern(&fallback_fragment);
        let pattern = format!("%{escaped}%");

        let rows = match &self.backend {
            Backend::Sqlite(pool) => {
                sqlx::query_as::<_, (String, String)>(
                    "SELECT link_keyword, link_target FROM links \
                     WHERE user_id = ? AND LOWER(link_keyword) LIKE ? ESCAPE '\\' \
                     ORDER BY link_keyword ASC, is_parametrized ASC LIMIT ?",
                )
                .bind(user_id)
                .bind(&pattern)
                .bind(limit_i64)
                .fetch_all(pool)
                .await?
            }
            Backend::Postgres(pool) => {
                sqlx::query_as::<_, (String, String)>(
                    "SELECT link_keyword, link_target FROM links \
                     WHERE user_id = $1 AND LOWER(link_keyword) LIKE $2 ESCAPE '\\' \
                     ORDER BY link_keyword ASC, is_parametrized ASC LIMIT $3",
                )
                .bind(user_id)
                .bind(&pattern)
                .bind(limit_i64)
                .fetch_all(pool)
                .await?
            }
        };

        Ok(rows)
    }

    /// Returns the persisted per-user configuration, or defaults if none has been saved.
    pub async fn get_user_config(&self, user_id: i32) -> Result<UserConfig, DbError> {
        let row = match &self.backend {
            Backend::Sqlite(pool) => {
                sqlx::query_as::<_, (Option<String>, Option<String>)>(
                    "SELECT fallback_search_url, fallback_suggestions_url FROM user_config WHERE user_id = ?",
                )
                .bind(user_id)
                .fetch_optional(pool)
                .await?
            }
            Backend::Postgres(pool) => {
                sqlx::query_as::<_, (Option<String>, Option<String>)>(
                    "SELECT fallback_search_url, fallback_suggestions_url FROM user_config WHERE user_id = $1",
                )
                .bind(user_id)
                .fetch_optional(pool)
                .await?
            }
        };

        Ok(match row {
            Some((fallback_search_url, fallback_suggestions_url)) => UserConfig {
                fallback_search_url,
                fallback_suggestions_url,
            },
            None => UserConfig::default(),
        })
    }

    /// Upserts per-user configuration in `user_config`.
    pub async fn save_user_config(
        &self,
        user_id: i32,
        fallback_search_url: Option<&str>,
        fallback_suggestions_url: Option<&str>,
    ) -> Result<UserConfig, DbError> {
        match &self.backend {
            Backend::Sqlite(pool) => {
                sqlx::query(
                    "INSERT INTO user_config (user_id, fallback_search_url, fallback_suggestions_url, updated_on) \
                     VALUES (?, ?, ?, CURRENT_TIMESTAMP) \
                     ON CONFLICT (user_id) DO UPDATE SET \
                         fallback_search_url = excluded.fallback_search_url, \
                         fallback_suggestions_url = excluded.fallback_suggestions_url, \
                         updated_on = CURRENT_TIMESTAMP",
                )
                .bind(user_id)
                .bind(fallback_search_url)
                .bind(fallback_suggestions_url)
                .execute(pool)
                .await?;
            }
            Backend::Postgres(pool) => {
                sqlx::query(
                    "INSERT INTO user_config (user_id, fallback_search_url, fallback_suggestions_url, updated_on) \
                     VALUES ($1, $2, $3, CURRENT_TIMESTAMP) \
                     ON CONFLICT (user_id) DO UPDATE SET \
                         fallback_search_url = EXCLUDED.fallback_search_url, \
                         fallback_suggestions_url = EXCLUDED.fallback_suggestions_url, \
                         updated_on = CURRENT_TIMESTAMP",
                )
                .bind(user_id)
                .bind(fallback_search_url)
                .bind(fallback_suggestions_url)
                .execute(pool)
                .await?;
            }
        }

        Ok(UserConfig {
            fallback_search_url: fallback_search_url.map(str::to_owned),
            fallback_suggestions_url: fallback_suggestions_url.map(str::to_owned),
        })
    }

    #[cfg(test)]
    pub(crate) fn sqlite_pool(&self) -> &SqlitePool {
        match &self.backend {
            Backend::Sqlite(pool) => pool,
            Backend::Postgres(_) => panic!("expected SQLite backend"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::auth::derive_auth_token;

    async fn setup_memory_db() -> Database {
        let db = Database::connect(&DbConfig::Sqlite {
            path: ":memory:".to_string(),
        })
        .await
        .expect("connect to in-memory sqlite");
        db.run_migrations().await.expect("run migrations");
        db
    }

    #[tokio::test]
    async fn sync_user_creates_preserves_and_updates_secret() {
        let db = setup_memory_db().await;
        let secret1 = derive_auth_token("initial-secret");
        let secret2 = derive_auth_token("rotated-secret");

        let created = db
            .sync_user("golinks", &secret1)
            .await
            .expect("create user");
        assert!(created.user_id > 0);
        assert_eq!(created.user_name, "golinks");
        assert_eq!(created.user_secret, secret1);

        let preserved = db
            .sync_user("golinks", &secret1)
            .await
            .expect("preserve user");
        assert_eq!(preserved, created);

        let updated = db
            .sync_user("golinks", &secret2)
            .await
            .expect("update user secret");
        assert_eq!(updated.user_id, created.user_id);
        assert_eq!(updated.user_name, "golinks");
        assert_eq!(updated.user_secret, secret2);

        let by_id = db
            .get_user_by_id(created.user_id)
            .await
            .expect("get_user_by_id");
        assert_eq!(by_id, Some(updated.clone()));

        let by_name = db
            .get_user_by_name("golinks")
            .await
            .expect("get_user_by_name");
        assert_eq!(by_name, Some(updated));

        assert_eq!(
            db.get_user_by_id(created.user_id + 999)
                .await
                .expect("missing user by id"),
            None
        );
        assert_eq!(
            db.get_user_by_name("nobody")
                .await
                .expect("missing user by name"),
            None
        );
    }

    #[tokio::test]
    async fn sync_user_handles_concurrent_startup_insert() {
        let dir = tempfile::tempdir().expect("create temp dir");
        let db_path = dir.path().join("concurrent_sync_user.db");
        let db = Database::connect(&DbConfig::Sqlite {
            path: db_path.to_string_lossy().into_owned(),
        })
        .await
        .expect("connect to file-backed sqlite");
        db.run_migrations().await.expect("run migrations");

        let secret = derive_auth_token("concurrent-secret");
        let (r1, r2, r3, r4) = tokio::join!(
            db.sync_user("golinks", &secret),
            db.sync_user("golinks", &secret),
            db.sync_user("golinks", &secret),
            db.sync_user("golinks", &secret),
        );

        let u1 = r1.expect("concurrent sync_user 1");
        let u2 = r2.expect("concurrent sync_user 2");
        let u3 = r3.expect("concurrent sync_user 3");
        let u4 = r4.expect("concurrent sync_user 4");

        assert!(u1.user_id > 0);
        assert_eq!(u1, u2);
        assert_eq!(u1, u3);
        assert_eq!(u1, u4);
        assert_eq!(u1.user_name, "golinks");
        assert_eq!(u1.user_secret, secret);

        let user_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE user_name = ?")
            .bind("golinks")
            .fetch_one(db.sqlite_pool())
            .await
            .expect("count users");
        assert_eq!(user_count, 1);
    }

    #[tokio::test]
    async fn get_or_create_user_preserves_secret_rotates_empty_supports_255_chars_and_concurrency() {
        let dir = tempfile::tempdir().expect("create temp dir");
        let db_path = dir.path().join("get_or_create_user.db");
        let db = Database::connect(&DbConfig::Sqlite {
            path: db_path.to_string_lossy().into_owned(),
        })
        .await
        .expect("connect to sqlite");
        db.run_migrations().await.expect("run migrations");

        let long_name = "u".repeat(255);
        let secret_a = "a".repeat(64);
        let secret_b = "b".repeat(64);
        let secret_c = "c".repeat(64);

        let created = db
            .get_or_create_user(&long_name, &secret_a)
            .await
            .expect("create 255-char user");
        assert_eq!(created.user_name, long_name);
        assert_eq!(created.user_secret, secret_a);

        // Existing non-empty secret must be preserved.
        let preserved = db
            .get_or_create_user(&long_name, &secret_b)
            .await
            .expect("preserve existing secret");
        assert_eq!(preserved, created);

        // Clearing user_secret to empty forces rotation on next login.
        sqlx::query("UPDATE users SET user_secret = '' WHERE user_id = ?")
            .bind(created.user_id)
            .execute(db.sqlite_pool())
            .await
            .expect("clear user_secret");
        let rotated = db
            .get_or_create_user(&long_name, &secret_c)
            .await
            .expect("rotate empty secret");
        assert_eq!(rotated.user_id, created.user_id);
        assert_eq!(rotated.user_secret, secret_c);

        // Concurrent first-time creation must converge on a single row and secret.
        let s1 = "1".repeat(64);
        let s2 = "2".repeat(64);
        let s3 = "3".repeat(64);
        let s4 = "4".repeat(64);
        let (r1, r2, r3, r4) = tokio::join!(
            db.get_or_create_user("alice", &s1),
            db.get_or_create_user("alice", &s2),
            db.get_or_create_user("alice", &s3),
            db.get_or_create_user("alice", &s4),
        );
        let u1 = r1.expect("concurrent get_or_create 1");
        let u2 = r2.expect("concurrent get_or_create 2");
        let u3 = r3.expect("concurrent get_or_create 3");
        let u4 = r4.expect("concurrent get_or_create 4");
        assert_eq!(u1, u2);
        assert_eq!(u1, u3);
        assert_eq!(u1, u4);
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE user_name = ?")
            .bind("alice")
            .fetch_one(db.sqlite_pool())
            .await
            .expect("count alice");
        assert_eq!(count, 1);
    }

    #[tokio::test]
    async fn save_rename_overwrite_and_delete_links() {
        let db = setup_memory_db().await;
        let secret = derive_auth_token("test-secret");
        let user = db.sync_user("golinks", &secret).await.expect("sync user");
        let uid = user.user_id;

        let SaveLinkResult::Saved(payload) = db
            .save_link(uid, None, None, "Docs", "https://docs.example.com", &[])
            .await
            .expect("insert docs")
        else {
            panic!("expected saved docs");
        };
        assert_eq!(
            payload,
            LinksPayload {
                links: vec![LinkEntry {
                    key: "docs".to_string(),
                    target: "https://docs.example.com".to_string(),
                    tags: vec![],
                }],
                tags: vec![],
            }
        );

        let SaveLinkResult::Saved(payload) = db
            .save_link(uid, None, None, "gh", "https://github.com/%s", &[])
            .await
            .expect("insert gh")
        else {
            panic!("expected saved gh");
        };
        assert_eq!(
            payload.links,
            vec![
                LinkEntry {
                    key: "docs".to_string(),
                    target: "https://docs.example.com".to_string(),
                    tags: vec![],
                },
                LinkEntry {
                    key: "gh".to_string(),
                    target: "https://github.com/%s".to_string(),
                    tags: vec![],
                },
            ]
        );

        // Creating a duplicate (same keyword and parameter mode) returns Conflict.
        assert_eq!(
            db.save_link(uid, None, None, "docs", "https://other-docs.example.com", &[])
                .await
                .expect("duplicate docs"),
            SaveLinkResult::Conflict
        );

        // Renaming "gh" (parametrized) onto existing static "docs" returns Conflict and leaves both intact.
        assert_eq!(
            db.save_link(
                uid,
                Some("gh"),
                Some("https://github.com/%s"),
                "docs",
                "https://new-docs.example.com",
                &[],
            )
            .await
            .expect("rename gh onto existing static docs"),
            SaveLinkResult::Conflict
        );
        assert_eq!(
            db.get_link_target(uid, "docs", false)
                .await
                .expect("get docs target"),
            Some("https://docs.example.com".to_string())
        );
        assert_eq!(
            db.get_link_target(uid, "gh", true)
                .await
                .expect("get gh target"),
            Some("https://github.com/%s".to_string())
        );

        // Renaming "gh" to unused static keyword "newdocs" succeeds and removes "gh".
        let SaveLinkResult::Saved(payload) = db
            .save_link(
                uid,
                Some("gh"),
                Some("https://github.com/%s"),
                "newdocs",
                "https://new-docs.example.com",
                &[],
            )
            .await
            .expect("rename gh to newdocs")
        else {
            panic!("expected saved newdocs");
        };
        assert_eq!(
            payload.links,
            vec![
                LinkEntry {
                    key: "docs".to_string(),
                    target: "https://docs.example.com".to_string(),
                    tags: vec![],
                },
                LinkEntry {
                    key: "newdocs".to_string(),
                    target: "https://new-docs.example.com".to_string(),
                    tags: vec![],
                },
            ]
        );
        assert_eq!(
            db.get_link_target(uid, "gh", true)
                .await
                .expect("get gh target"),
            None
        );

        // Deleting with wrong target returns NotFound and leaves link intact.
        assert_eq!(
            db.delete_link(uid, "docs", Some("https://wrong.invalid"))
                .await
                .expect("delete docs wrong target"),
            DeleteLinkResult::NotFound
        );
        assert_eq!(
            db.get_link_target(uid, "docs", false)
                .await
                .expect("docs still present"),
            Some("https://docs.example.com".to_string())
        );

        assert_eq!(
            db.delete_link(uid, "missing", None)
                .await
                .expect("delete missing"),
            DeleteLinkResult::NotFound
        );

        assert_eq!(
            db.delete_link(uid, "docs", Some("https://docs.example.com"))
                .await
                .expect("delete docs"),
            DeleteLinkResult::Deleted(LinksPayload {
                links: vec![LinkEntry {
                    key: "newdocs".to_string(),
                    target: "https://new-docs.example.com".to_string(),
                    tags: vec![],
                }],
                tags: vec![],
            })
        );
        assert_eq!(
            db.delete_link(uid, "newdocs", Some("https://new-docs.example.com"))
                .await
                .expect("delete newdocs"),
            DeleteLinkResult::Deleted(LinksPayload {
                links: vec![],
                tags: vec![],
            })
        );
        assert_eq!(
            db.list_links(uid).await.expect("list empty"),
            LinksPayload {
                links: vec![],
                tags: vec![],
            }
        );
    }

    #[tokio::test]
    async fn allows_same_keyword_parametrized_and_non_parametrized_independently() {
        let db = setup_memory_db().await;
        let user = db
            .sync_user("golinks", &derive_auth_token("dual-secret"))
            .await
            .expect("sync user");
        let uid = user.user_id;

        db.save_link(
            uid,
            None,
            None,
            "gh",
            "https://github.com",
            &["code".to_string()],
        )
        .await
        .expect("insert static gh");

        let SaveLinkResult::Saved(payload) = db
            .save_link(
                uid,
                None,
                None,
                "gh",
                "https://github.com/search?q=%s",
                &["search".to_string()],
            )
            .await
            .expect("insert parametrized gh")
        else {
            panic!("expected saved parametrized gh");
        };

        assert_eq!(
            payload.links,
            vec![
                LinkEntry {
                    key: "gh".to_string(),
                    target: "https://github.com".to_string(),
                    tags: vec!["code".to_string()],
                },
                LinkEntry {
                    key: "gh".to_string(),
                    target: "https://github.com/search?q=%s".to_string(),
                    tags: vec!["search".to_string()],
                },
            ]
        );
        assert_eq!(
            db.get_link_target(uid, "gh", false).await.unwrap(),
            Some("https://github.com".to_string())
        );
        assert_eq!(
            db.get_link_target(uid, "gh", true).await.unwrap(),
            Some("https://github.com/search?q=%s".to_string())
        );

        // Updating static gh does not touch parametrized gh.
        let SaveLinkResult::Saved(updated) = db
            .save_link(
                uid,
                Some("gh"),
                Some("https://github.com"),
                "gh",
                "https://github.com/dashboard",
                &["code".to_string()],
            )
            .await
            .expect("update static gh")
        else {
            panic!("expected saved static gh");
        };
        assert_eq!(updated.links.len(), 2);

        // Editing static gh to add %s when parametrized gh already exists returns Conflict and preserves both.
        assert_eq!(
            db.save_link(
                uid,
                Some("gh"),
                Some("https://github.com/dashboard"),
                "gh",
                "https://github.com/pulls?q=%s",
                &["code".to_string()],
            )
            .await
            .expect("conflict toggling %s"),
            SaveLinkResult::Conflict
        );
        assert_eq!(
            db.get_link_target(uid, "gh", false).await.unwrap(),
            Some("https://github.com/dashboard".to_string())
        );
        assert_eq!(
            db.get_link_target(uid, "gh", true).await.unwrap(),
            Some("https://github.com/search?q=%s".to_string())
        );

        // Updating without originalTarget when both variants exist returns Ambiguous.
        assert_eq!(
            db.save_link(
                uid,
                Some("gh"),
                None,
                "gh",
                "https://github.com/other",
                &[],
            )
            .await
            .expect("ambiguous save"),
            SaveLinkResult::Ambiguous
        );

        // Deleting without target is ambiguous when both variants exist.
        assert_eq!(
            db.delete_link(uid, "gh", None).await.unwrap(),
            DeleteLinkResult::Ambiguous
        );

        // Deleting static gh leaves parametrized gh intact and prunes unused "code" tag.
        let after_del = db
            .delete_link(uid, "gh", Some("https://github.com/dashboard"))
            .await
            .unwrap();
        assert_eq!(
            after_del,
            DeleteLinkResult::Deleted(LinksPayload {
                links: vec![LinkEntry {
                    key: "gh".to_string(),
                    target: "https://github.com/search?q=%s".to_string(),
                    tags: vec!["search".to_string()],
                }],
                tags: vec!["search".to_string()],
            })
        );

        // With only parametrized gh left, saving without originalTarget and removing %s
        // cleanly converts it without leaving an orphan.
        let SaveLinkResult::Saved(converted) = db
            .save_link(
                uid,
                Some("gh"),
                None,
                "gh",
                "https://github.com/home",
                &["home".to_string()],
            )
            .await
            .expect("convert sole variant without originalTarget")
        else {
            panic!("expected converted gh");
        };
        assert_eq!(
            converted.links,
            vec![LinkEntry {
                key: "gh".to_string(),
                target: "https://github.com/home".to_string(),
                tags: vec!["home".to_string()],
            }]
        );
    }

    #[tokio::test]
    async fn save_update_rename_and_auto_delete_unused_tags() {
        let db = setup_memory_db().await;
        let user = db
            .sync_user("golinks", &derive_auth_token("tag-secret"))
            .await
            .expect("sync user");
        let uid = user.user_id;

        let SaveLinkResult::Saved(p1) = db
            .save_link(
                uid,
                None,
                None,
                "docs",
                "https://docs.example.com",
                &["work".to_string(), "docs".to_string()],
            )
            .await
            .expect("insert docs with tags")
        else {
            panic!("expected saved p1");
        };
        assert_eq!(p1.links[0].tags, vec!["docs", "work"]);
        assert_eq!(p1.tags, vec!["docs", "work"]);

        let SaveLinkResult::Saved(p2) = db
            .save_link(
                uid,
                None,
                None,
                "gh",
                "https://github.com/%s",
                &["tools".to_string(), "work".to_string()],
            )
            .await
            .expect("insert gh with tags")
        else {
            panic!("expected saved p2");
        };
        assert_eq!(p2.links[1].tags, vec!["tools", "work"]);
        assert_eq!(p2.tags, vec!["docs", "tools", "work"]);

        // Removing "docs" tag from "docs" link auto-deletes unused "docs" tag.
        let SaveLinkResult::Saved(p3) = db
            .save_link(
                uid,
                Some("docs"),
                Some("https://docs.example.com"),
                "docs",
                "https://docs.example.com",
                &["work".to_string()],
            )
            .await
            .expect("update docs tags")
        else {
            panic!("expected saved p3");
        };
        assert_eq!(p3.links[0].tags, vec!["work"]);
        assert_eq!(p3.tags, vec!["tools", "work"]);

        // Renaming "gh" to new key "eng" replaces tags and auto-deletes unused "tools".
        let SaveLinkResult::Saved(p4) = db
            .save_link(
                uid,
                Some("gh"),
                Some("https://github.com/%s"),
                "eng",
                "https://eng.example.com",
                &["eng".to_string()],
            )
            .await
            .expect("rename gh to eng with new tag")
        else {
            panic!("expected saved p4");
        };
        assert_eq!(p4.links.len(), 2);
        assert_eq!(p4.tags, vec!["eng", "work"]);

        // Deleting both links auto-deletes remaining tags.
        let DeleteLinkResult::Deleted(_) = db
            .delete_link(uid, "docs", Some("https://docs.example.com"))
            .await
            .expect("delete docs")
        else {
            panic!("expected deleted docs");
        };
        let DeleteLinkResult::Deleted(p5) = db
            .delete_link(uid, "eng", Some("https://eng.example.com"))
            .await
            .expect("delete eng")
        else {
            panic!("expected deleted eng");
        };
        assert!(p5.links.is_empty());
        assert!(p5.tags.is_empty());
    }

    #[tokio::test]
    async fn multi_user_link_isolation() {
        let db = setup_memory_db().await;
        let alice = db
            .sync_user("alice", &derive_auth_token("alice-secret"))
            .await
            .expect("sync alice");
        let bob = db
            .sync_user("bob", &derive_auth_token("bob-secret"))
            .await
            .expect("sync bob");
        assert_ne!(alice.user_id, bob.user_id);

        db.save_link(
            alice.user_id,
            None,
            None,
            "docs",
            "https://alice.example.com/docs",
            &["work".to_string(), "shared".to_string()],
        )
        .await
        .expect("insert alice docs");
        db.save_link(
            bob.user_id,
            None,
            None,
            "docs",
            "https://bob.example.com/docs",
            &["work".to_string(), "shared".to_string()],
        )
        .await
        .expect("insert bob docs");

        assert_eq!(
            db.list_links(alice.user_id).await.expect("list alice"),
            LinksPayload {
                links: vec![LinkEntry {
                    key: "docs".to_string(),
                    target: "https://alice.example.com/docs".to_string(),
                    tags: vec!["shared".to_string(), "work".to_string()],
                }],
                tags: vec!["shared".to_string(), "work".to_string()],
            }
        );
        assert_eq!(
            db.list_links(bob.user_id).await.expect("list bob"),
            LinksPayload {
                links: vec![LinkEntry {
                    key: "docs".to_string(),
                    target: "https://bob.example.com/docs".to_string(),
                    tags: vec!["shared".to_string(), "work".to_string()],
                }],
                tags: vec!["shared".to_string(), "work".to_string()],
            }
        );

        assert_eq!(
            db.get_link_target(alice.user_id, "docs", false)
                .await
                .expect("get alice docs"),
            Some("https://alice.example.com/docs".to_string())
        );
        assert_eq!(
            db.get_link_target(bob.user_id, "docs", false)
                .await
                .expect("get bob docs"),
            Some("https://bob.example.com/docs".to_string())
        );

        // Alice updates & renames her link; Bob's link and tags must remain untouched.
        db.save_link(
            alice.user_id,
            Some("docs"),
            Some("https://alice.example.com/docs"),
            "notes",
            "https://alice.example.com/notes",
            &[],
        )
        .await
        .expect("rename alice docs -> notes");

        let alice_after = db
            .list_links(alice.user_id)
            .await
            .expect("list alice after rename");
        assert_eq!(
            alice_after,
            LinksPayload {
                links: vec![LinkEntry {
                    key: "notes".to_string(),
                    target: "https://alice.example.com/notes".to_string(),
                    tags: vec![],
                }],
                tags: vec![],
            }
        );
        let bob_after = db
            .list_links(bob.user_id)
            .await
            .expect("list bob after alice rename");
        assert_eq!(
            bob_after,
            LinksPayload {
                links: vec![LinkEntry {
                    key: "docs".to_string(),
                    target: "https://bob.example.com/docs".to_string(),
                    tags: vec!["shared".to_string(), "work".to_string()],
                }],
                tags: vec!["shared".to_string(), "work".to_string()],
            }
        );

        // Alice deletes her link; Bob's link and tags must still be untouched.
        assert_eq!(
            db.delete_link(alice.user_id, "notes", None)
                .await
                .expect("delete alice notes"),
            DeleteLinkResult::Deleted(LinksPayload {
                links: vec![],
                tags: vec![],
            })
        );
        assert_eq!(
            db.delete_link(alice.user_id, "docs", None)
                .await
                .expect("delete alice missing docs"),
            DeleteLinkResult::NotFound
        );
        assert_eq!(
            db.get_link_target(bob.user_id, "docs", false)
                .await
                .expect("bob docs still present"),
            Some("https://bob.example.com/docs".to_string())
        );
    }

    #[tokio::test]
    async fn save_link_maintains_link_grams_on_create_rename_and_delete() {
        let db = setup_memory_db().await;
        let user = db
            .sync_user("alice", &derive_auth_token("alice-secret"))
            .await
            .expect("sync alice");

        db.save_link(
            user.user_id,
            None,
            None,
            "google",
            "https://example.com/google",
            &[],
        )
        .await
        .expect("save google");

        let candidates = db
            .find_similar_link_candidates(user.user_id, "gogle", 25)
            .await
            .expect("find gogle candidates");
        assert!(candidates.iter().any(|(k, _)| k == "google"));

        // Rename google -> search; old bigrams must be replaced.
        db.save_link(
            user.user_id,
            Some("google"),
            Some("https://example.com/google"),
            "search",
            "https://example.com/search",
            &[],
        )
        .await
        .expect("rename google to search");

        let old_candidates = db
            .find_similar_link_candidates(user.user_id, "gogle", 25)
            .await
            .expect("find gogle after rename");
        assert!(!old_candidates.iter().any(|(k, _)| k == "google"));

        let new_candidates = db
            .find_similar_link_candidates(user.user_id, "serch", 25)
            .await
            .expect("find serch after rename");
        assert!(new_candidates.iter().any(|(k, _)| k == "search"));

        // Delete search; ON DELETE CASCADE must clear link_grams.
        db.delete_link(user.user_id, "search", None)
            .await
            .expect("delete search");
        let after_delete = db
            .find_similar_link_candidates(user.user_id, "serch", 25)
            .await
            .expect("find serch after delete");
        assert!(after_delete.is_empty());
    }

    #[tokio::test]
    async fn find_similar_link_candidates_isolates_users_and_escapes_like_wildcards() {
        let db = setup_memory_db().await;
        let alice = db
            .sync_user("alice", &derive_auth_token("alice-secret"))
            .await
            .expect("sync alice");
        let bob = db
            .sync_user("bob", &derive_auth_token("bob-secret"))
            .await
            .expect("sync bob");

        db.save_link(
            alice.user_id,
            None,
            None,
            "google",
            "https://alice.example.com/google",
            &[],
        )
        .await
        .expect("save alice google");
        db.save_link(
            bob.user_id,
            None,
            None,
            "notes",
            "https://bob.example.com/notes",
            &[],
        )
        .await
        .expect("save bob notes");

        // Multi-user isolation
        let bob_for_gogle = db
            .find_similar_link_candidates(bob.user_id, "gogle", 25)
            .await
            .expect("bob gogle");
        assert!(bob_for_gogle.is_empty());

        // Escaped SQL LIKE wildcards on 1-char queries must not match unrelated links
        let pct = db
            .find_similar_link_candidates(alice.user_id, "%", 25)
            .await
            .expect("alice %");
        assert!(pct.is_empty());
        let underscore = db
            .find_similar_link_candidates(alice.user_id, "_", 25)
            .await
            .expect("alice _");
        assert!(underscore.is_empty());

        // 1-char query matches via escaped LIKE fallback
        let single_char = db
            .find_similar_link_candidates(alice.user_id, "g", 25)
            .await
            .expect("alice g");
        assert!(single_char.iter().any(|(k, _)| k == "google"));
    }

    #[tokio::test]
    async fn migration_v0000004_backfills_link_grams_for_existing_links() {
        let db = Database::connect(&DbConfig::Sqlite {
            path: ":memory:".to_string(),
        })
        .await
        .expect("connect sqlite");
        let pool = db.sqlite_pool();

        sqlx::raw_sql(
            "CREATE TABLE schema_migration (
                version CHAR(8) PRIMARY KEY,
                installed_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
                execution_time_ms INTEGER,
                success BOOLEAN NOT NULL DEFAULT 1
            );
            CREATE TABLE users (
                user_id INTEGER PRIMARY KEY AUTOINCREMENT,
                user_name VARCHAR(255) NOT NULL UNIQUE,
                user_secret VARCHAR(64) NOT NULL,
                created_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
                updated_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP
            );
            CREATE TABLE links (
                link_id INTEGER PRIMARY KEY AUTOINCREMENT,
                user_id INTEGER NOT NULL REFERENCES users(user_id) ON DELETE CASCADE,
                link_keyword VARCHAR(32) NOT NULL,
                link_target VARCHAR(512) NOT NULL,
                created_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
                updated_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
                CONSTRAINT uq_links_user_keyword UNIQUE (user_id, link_keyword)
            );
            CREATE TABLE tags (
                tag_id INTEGER PRIMARY KEY AUTOINCREMENT,
                user_id INTEGER NOT NULL REFERENCES users(user_id) ON DELETE CASCADE,
                tag_name VARCHAR(32) NOT NULL,
                created_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
                CONSTRAINT uq_tags_user_name UNIQUE (user_id, tag_name)
            );
            CREATE TABLE link_tags (
                link_id INTEGER NOT NULL REFERENCES links(link_id) ON DELETE CASCADE,
                tag_id INTEGER NOT NULL REFERENCES tags(tag_id) ON DELETE CASCADE,
                PRIMARY KEY (link_id, tag_id)
            );
            INSERT INTO schema_migration (version, execution_time_ms, success) VALUES ('v0000003', 0, 1);
            INSERT INTO users (user_name, user_secret) VALUES ('alice', 'secret');
            INSERT INTO links (user_id, link_keyword, link_target) VALUES (1, 'Google', 'https://example.com/google');
            INSERT INTO links (user_id, link_keyword, link_target) VALUES (1, 'docs', 'https://example.com/docs');
            INSERT INTO links (user_id, link_keyword, link_target) VALUES (1, 'a', 'https://example.com/a');",
        )
        .execute(pool)
        .await
        .expect("seed v0000003 db");

        db.run_migrations().await.expect("upgrade to v0000004");

        let gogle = db
            .find_similar_link_candidates(1, "gogle", 25)
            .await
            .expect("gogle after backfill");
        assert!(gogle.iter().any(|(k, _)| k == "Google"));

        let doc = db
            .find_similar_link_candidates(1, "doc", 25)
            .await
            .expect("doc after backfill");
        assert!(doc.iter().any(|(k, _)| k == "docs"));
    }

    #[tokio::test]
    async fn optional_postgres_end_to_end() {
        let Ok(host) = std::env::var("GOLINKS_TEST_PG_HOST") else {
            return;
        };
        if host.trim().is_empty() {
            return;
        }

        let port = std::env::var("GOLINKS_TEST_PG_PORT")
            .ok()
            .and_then(|v| v.trim().parse::<u16>().ok())
            .unwrap_or(5432);
        let database = std::env::var("GOLINKS_TEST_PG_NAME")
            .or_else(|_| std::env::var("GOLINKS_TEST_PG_DATABASE"))
            .unwrap_or_else(|_| "golinks".to_string());
        let username = std::env::var("GOLINKS_TEST_PG_USERNAME")
            .unwrap_or_else(|_| "golinks".to_string());
        let password = std::env::var("GOLINKS_TEST_PG_PASSWORD").unwrap_or_default();

        let db = Database::connect(&DbConfig::Postgresql {
            host,
            port,
            database,
            username,
            password,
        })
        .await
        .expect("connect to postgres");
        db.run_migrations().await.expect("run postgres migrations");

        let user = db
            .sync_user("pg_e2e_user", &derive_auth_token("pg-e2e-secret"))
            .await
            .expect("sync postgres user");
        assert!(user.user_id > 0);

        let SaveLinkResult::Saved(payload) = db
            .save_link(
                user.user_id,
                None,
                None,
                "docs",
                "https://docs.example.com",
                &["work".to_string()],
            )
            .await
            .expect("save postgres link")
        else {
            panic!("expected saved postgres link");
        };
        assert_eq!(
            payload.links.iter().find(|e| e.key == "docs"),
            Some(&LinkEntry {
                key: "docs".to_string(),
                target: "https://docs.example.com".to_string(),
                tags: vec!["work".to_string()],
            })
        );
        assert_eq!(payload.tags, vec!["work".to_string()]);

        assert_eq!(
            db.get_link_target(user.user_id, "docs", false)
                .await
                .expect("get postgres link target"),
            Some("https://docs.example.com".to_string())
        );

        let DeleteLinkResult::Deleted(remaining) = db
            .delete_link(user.user_id, "docs", Some("https://docs.example.com"))
            .await
            .expect("delete postgres link")
        else {
            panic!("expected deleted row");
        };
        assert!(!remaining.links.iter().any(|e| e.key == "docs"));
        assert!(remaining.tags.is_empty());
    }

    #[tokio::test]
    async fn user_config_defaults_empty_and_persists_per_user() {
        let db = setup_memory_db().await;
        let alice = db
            .sync_user("alice", &derive_auth_token("alice-secret"))
            .await
            .expect("create alice");
        let bob = db
            .sync_user("bob", &derive_auth_token("bob-secret"))
            .await
            .expect("create bob");

        assert_eq!(
            db.get_user_config(alice.user_id).await.unwrap(),
            UserConfig::default()
        );
        assert_eq!(
            db.get_user_config(bob.user_id).await.unwrap(),
            UserConfig::default()
        );

        let saved = db
            .save_user_config(alice.user_id, Some("https://search.example.com/?q=%s"), None)
            .await
            .unwrap();
        assert_eq!(
            saved,
            UserConfig {
                fallback_search_url: Some("https://search.example.com/?q=%s".to_string()),
                fallback_suggestions_url: None,
            }
        );
        assert_eq!(db.get_user_config(alice.user_id).await.unwrap(), saved);
        assert_eq!(
            db.get_user_config(bob.user_id).await.unwrap(),
            UserConfig::default()
        );

        let updated = db
            .save_user_config(
                alice.user_id,
                Some("https://other.example.com/search?q=%s"),
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            updated,
            UserConfig {
                fallback_search_url: Some("https://other.example.com/search?q=%s".to_string()),
                fallback_suggestions_url: None,
            }
        );
        assert_eq!(db.get_user_config(alice.user_id).await.unwrap(), updated);

        let cleared = db.save_user_config(alice.user_id, None, None).await.unwrap();
        assert_eq!(cleared, UserConfig::default());
        assert_eq!(db.get_user_config(alice.user_id).await.unwrap(), cleared);
    }

    #[tokio::test]
    async fn user_config_persists_fallback_suggestions_url_and_isolates_users() {
        let db = setup_memory_db().await;
        let u1 = db
            .sync_user("alice", &derive_auth_token("alice-secret"))
            .await
            .expect("create alice");
        let u2 = db
            .sync_user("bob", &derive_auth_token("bob-secret"))
            .await
            .expect("create bob");

        let initial = db.get_user_config(u1.user_id).await.unwrap();
        assert_eq!(initial.fallback_search_url, None);
        assert_eq!(initial.fallback_suggestions_url, None);

        let saved = db
            .save_user_config(
                u1.user_id,
                Some("https://search.example.com/?q=%s"),
                Some("https://suggest.example.com/?q=%s"),
            )
            .await
            .unwrap();
        assert_eq!(
            saved,
            UserConfig {
                fallback_search_url: Some("https://search.example.com/?q=%s".to_string()),
                fallback_suggestions_url: Some("https://suggest.example.com/?q=%s".to_string()),
            }
        );
        assert_eq!(db.get_user_config(u1.user_id).await.unwrap(), saved);
        assert_eq!(
            db.get_user_config(u2.user_id).await.unwrap(),
            UserConfig::default()
        );

        let cleared_suggestions = db
            .save_user_config(u1.user_id, Some("https://search.example.com/?q=%s"), None)
            .await
            .unwrap();
        assert_eq!(
            cleared_suggestions,
            UserConfig {
                fallback_search_url: Some("https://search.example.com/?q=%s".to_string()),
                fallback_suggestions_url: None,
            }
        );
        assert_eq!(
            db.get_user_config(u1.user_id).await.unwrap(),
            cleared_suggestions
        );
    }

    #[tokio::test]
    async fn user_access_secret_generates_uniquely_handles_concurrency_and_rotates_when_cleared() {
        let db = setup_memory_db().await;
        let alice = db
            .sync_user("alice", &derive_auth_token("alice-secret"))
            .await
            .expect("create alice");
        let bob = db
            .sync_user("bob", &derive_auth_token("bob-secret"))
            .await
            .expect("create bob");
        let carol = db
            .sync_user("carol", &derive_auth_token("carol-secret"))
            .await
            .expect("create carol");

        let alice_secret = db
            .ensure_user_access_secret(alice.user_id)
            .await
            .expect("generate alice access_secret");
        assert_eq!(alice_secret.len(), 64);
        assert!(alice_secret.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(
            db.ensure_user_access_secret(alice.user_id).await.unwrap(),
            alice_secret
        );

        let bob_secret = db
            .ensure_user_access_secret(bob.user_id)
            .await
            .expect("generate bob access_secret");
        assert_eq!(bob_secret.len(), 64);
        assert_ne!(alice_secret, bob_secret);

        let (c1, c2) = tokio::join!(
            db.ensure_user_access_secret(carol.user_id),
            db.ensure_user_access_secret(carol.user_id),
        );
        let c1 = c1.unwrap();
        let c2 = c2.unwrap();
        assert_eq!(c1.len(), 64);
        assert_eq!(c1, c2);

        assert_eq!(
            db.get_user_by_access_secret(&alice_secret).await.unwrap(),
            Some(alice.clone())
        );
        assert_eq!(
            db.get_user_by_access_secret(&bob_secret).await.unwrap(),
            Some(bob.clone())
        );
        assert_eq!(db.get_user_by_access_secret("").await.unwrap(), None);
        assert_eq!(db.get_user_by_access_secret("   ").await.unwrap(), None);
        assert_eq!(
            db.get_user_by_access_secret("unknown-secret").await.unwrap(),
            None
        );

        // Clearing access_secret to NULL or '' causes regeneration and invalidates the old token.
        sqlx::query("UPDATE users SET access_secret = NULL WHERE user_id = ?")
            .bind(alice.user_id)
            .execute(db.sqlite_pool())
            .await
            .unwrap();
        assert_eq!(
            db.get_user_by_access_secret(&alice_secret).await.unwrap(),
            None
        );
        let rotated = db
            .ensure_user_access_secret(alice.user_id)
            .await
            .expect("rotate alice access_secret");
        assert_eq!(rotated.len(), 64);
        assert_ne!(rotated, alice_secret);
        assert_eq!(
            db.get_user_by_access_secret(&rotated).await.unwrap(),
            Some(alice)
        );
    }
}
