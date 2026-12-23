// SPDX-License-Identifier: AGPL-3.0-or-later

use std::time::Instant;

use sqlx::{Connection as _, PgConnection, PgPool, SqlitePool};

use crate::db::DbError;

include!(concat!(env!("OUT_DIR"), "/embedded_db.rs"));

const PG_MIGRATION_LOCK_KEY: i64 = 0x676f_6c69_6e6b_7301;

/// Specification of full schema bootstrap SQL and incremental migrations.
#[derive(Debug, Clone, Copy)]
pub struct MigrationSpec<'a> {
    pub full_schema: &'a str,
    pub migrations: &'a [(&'a str, &'a str)],
    pub latest_version: &'a str,
}

/// Returns the embedded SQLite migration specification generated at build time.
pub fn embedded_sqlite_spec() -> MigrationSpec<'static> {
    MigrationSpec {
        full_schema: SQLITE_FULL_SCHEMA,
        migrations: SQLITE_MIGRATIONS,
        latest_version: LATEST_VERSION,
    }
}

/// Returns the embedded PostgreSQL migration specification generated at build time.
pub fn embedded_postgres_spec() -> MigrationSpec<'static> {
    MigrationSpec {
        full_schema: POSTGRES_FULL_SCHEMA,
        migrations: POSTGRES_MIGRATIONS,
        latest_version: LATEST_VERSION,
    }
}

fn elapsed_ms(start: Instant) -> i32 {
    i32::try_from(start.elapsed().as_millis()).unwrap_or(i32::MAX)
}

/// Runs schema bootstrap or pending incremental migrations on a SQLite pool.
pub async fn run_sqlite_migrations(
    pool: &SqlitePool,
    spec: &MigrationSpec<'_>,
) -> Result<(), DbError> {
    let table_exists: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'schema_migration'",
    )
    .fetch_one(pool)
    .await?;

    let needs_bootstrap = if table_exists == 0 {
        true
    } else {
        let row_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM schema_migration")
            .fetch_one(pool)
            .await?;
        row_count == 0
    };

    if needs_bootstrap {
        let start = Instant::now();
        let mut tx = pool.begin().await?;
        sqlx::raw_sql(spec.full_schema).execute(&mut *tx).await?;
        sqlx::query(
            "INSERT INTO schema_migration (version, execution_time_ms, success) VALUES (?, ?, ?)",
        )
        .bind(spec.latest_version)
        .bind(elapsed_ms(start))
        .bind(true)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        return Ok(());
    }

    if let Some(failed_version) = sqlx::query_scalar::<_, String>(
        "SELECT version FROM schema_migration WHERE success = 0 ORDER BY version ASC LIMIT 1",
    )
    .fetch_optional(pool)
    .await?
    {
        return Err(DbError::Migration(format!(
            "previous migration '{}' failed; manual intervention required before restarting",
            failed_version.trim()
        )));
    }

    let max_version = sqlx::query_scalar::<_, Option<String>>(
        "SELECT MAX(version) FROM schema_migration",
    )
    .fetch_one(pool)
    .await?
    .unwrap_or_default();
    let max_version = max_version.trim();

    if max_version > spec.latest_version {
        return Err(DbError::Migration(format!(
            "database schema version '{}' is newer than binary version '{}'",
            max_version, spec.latest_version
        )));
    }

    for &(version, sql) in spec.migrations {
        if version <= max_version {
            continue;
        }

        let start = Instant::now();
        let mut tx = pool.begin().await?;
        match sqlx::raw_sql(sql).execute(&mut *tx).await {
            Ok(_) => {
                sqlx::query(
                    "INSERT INTO schema_migration (version, execution_time_ms, success) VALUES (?, ?, ?)",
                )
                .bind(version)
                .bind(elapsed_ms(start))
                .bind(true)
                .execute(&mut *tx)
                .await?;
                tx.commit().await?;
            }
            Err(err) => {
                let duration_ms = elapsed_ms(start);
                let _ = tx.rollback().await;
                let _ = sqlx::query(
                    "INSERT INTO schema_migration (version, execution_time_ms, success) VALUES (?, ?, ?)",
                )
                .bind(version)
                .bind(duration_ms)
                .bind(false)
                .execute(pool)
                .await;
                return Err(DbError::Migration(format!(
                    "migration '{version}' failed: {err}"
                )));
            }
        }
    }

    Ok(())
}

/// Runs schema bootstrap or pending incremental migrations on a PostgreSQL pool under an advisory lock.
pub async fn run_postgres_migrations(
    pool: &PgPool,
    spec: &MigrationSpec<'_>,
) -> Result<(), DbError> {
    let mut conn = pool.acquire().await?;

    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(PG_MIGRATION_LOCK_KEY)
        .execute(&mut *conn)
        .await?;

    let result = run_postgres_migrations_locked(&mut conn, spec).await;

    let unlock_result = sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(PG_MIGRATION_LOCK_KEY)
        .execute(&mut *conn)
        .await;

    if unlock_result.is_err() {
        let _ = conn.close().await;
    }

    match result {
        Ok(()) => {
            unlock_result?;
            Ok(())
        }
        Err(err) => Err(err),
    }
}

async fn run_postgres_migrations_locked(
    conn: &mut PgConnection,
    spec: &MigrationSpec<'_>,
) -> Result<(), DbError> {
    let table_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM information_schema.tables WHERE table_schema = 'golinks' AND table_name = 'schema_migration')",
    )
    .fetch_one(&mut *conn)
    .await?;

    let needs_bootstrap = if !table_exists {
        true
    } else {
        let row_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM golinks.schema_migration")
            .fetch_one(&mut *conn)
            .await?;
        row_count == 0
    };

    if needs_bootstrap {
        let start = Instant::now();
        let mut tx = conn.begin().await?;
        sqlx::raw_sql(spec.full_schema).execute(&mut *tx).await?;
        sqlx::query(
            "INSERT INTO golinks.schema_migration (version, execution_time_ms, success) VALUES ($1, $2, TRUE)",
        )
        .bind(spec.latest_version)
        .bind(elapsed_ms(start))
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        return Ok(());
    }

    if let Some(failed_version) = sqlx::query_scalar::<_, String>(
        "SELECT version FROM golinks.schema_migration WHERE success = FALSE ORDER BY version ASC LIMIT 1",
    )
    .fetch_optional(&mut *conn)
    .await?
    {
        return Err(DbError::Migration(format!(
            "previous migration '{}' failed; manual intervention required before restarting",
            failed_version.trim()
        )));
    }

    let max_version = sqlx::query_scalar::<_, Option<String>>(
        "SELECT MAX(version) FROM golinks.schema_migration",
    )
    .fetch_one(&mut *conn)
    .await?
    .unwrap_or_default();
    let max_version = max_version.trim();

    if max_version > spec.latest_version {
        return Err(DbError::Migration(format!(
            "database schema version '{}' is newer than binary version '{}'",
            max_version, spec.latest_version
        )));
    }

    for &(version, sql) in spec.migrations {
        if version <= max_version {
            continue;
        }

        let start = Instant::now();
        let mut tx = conn.begin().await?;
        match sqlx::raw_sql(sql).execute(&mut *tx).await {
            Ok(_) => {
                sqlx::query(
                    "INSERT INTO golinks.schema_migration (version, execution_time_ms, success) VALUES ($1, $2, TRUE)",
                )
                .bind(version)
                .bind(elapsed_ms(start))
                .execute(&mut *tx)
                .await?;
                tx.commit().await?;
            }
            Err(err) => {
                let duration_ms = elapsed_ms(start);
                let _ = tx.rollback().await;
                let _ = sqlx::query(
                    "INSERT INTO golinks.schema_migration (version, execution_time_ms, success) VALUES ($1, $2, FALSE)",
                )
                .bind(version)
                .bind(duration_ms)
                .execute(&mut *conn)
                .await;
                return Err(DbError::Migration(format!(
                    "migration '{version}' failed: {err}"
                )));
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::config::DbConfig;
    use crate::db::Database;
    use sqlx::Row;

    #[tokio::test]
    async fn fresh_sqlite_creates_parent_dir_and_runs_full_schema() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("nested").join("sub").join("golinks.db");
        let parent_dir = db_path.parent().unwrap();
        assert!(!parent_dir.exists());

        let db = Database::connect(&DbConfig::Sqlite {
            path: db_path.to_string_lossy().into_owned(),
        })
        .await
        .unwrap();

        assert!(parent_dir.is_dir());
        db.run_migrations().await.unwrap();

        let pool = db.sqlite_pool();

        let rows = sqlx::query("SELECT version, success FROM schema_migration ORDER BY version")
            .fetch_all(pool)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].get::<String, _>("version").trim(), "v0000008");
        assert!(rows[0].get::<bool, _>("success"));

        for table in [
            "users",
            "links",
            "tags",
            "link_tags",
            "link_grams",
            "user_config",
        ] {
            let count: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?",
            )
            .bind(table)
            .fetch_one(pool)
            .await
            .unwrap();
            assert_eq!(count, 1, "expected table '{table}' to exist");
        }

        let fk: i64 = sqlx::query_scalar("PRAGMA foreign_keys")
            .fetch_one(pool)
            .await
            .unwrap();
        assert_eq!(fk, 1);
    }

    #[tokio::test]
    async fn idempotent_restart_does_not_reapply_or_fail() {
        let db = Database::connect(&DbConfig::Sqlite {
            path: ":memory:".to_string(),
        })
        .await
        .unwrap();

        db.run_migrations().await.unwrap();
        db.run_migrations().await.unwrap();

        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM schema_migration")
            .fetch_one(db.sqlite_pool())
            .await
            .unwrap();
        assert_eq!(count, 1);
    }

    #[tokio::test]
    async fn empty_schema_migration_table_triggers_full_schema_init() {
        let db = Database::connect(&DbConfig::Sqlite {
            path: ":memory:".to_string(),
        })
        .await
        .unwrap();
        let pool = db.sqlite_pool();

        sqlx::raw_sql(
            "CREATE TABLE schema_migration (
                version CHAR(8) PRIMARY KEY,
                installed_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
                execution_time_ms INTEGER,
                success BOOLEAN NOT NULL DEFAULT 1
            );",
        )
        .execute(pool)
        .await
        .unwrap();

        let spec = embedded_sqlite_spec();
        run_sqlite_migrations(pool, &spec).await.unwrap();

        let rows = sqlx::query("SELECT version, success FROM schema_migration")
            .fetch_all(pool)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].get::<String, _>("version").trim(),
            spec.latest_version
        );
        assert!(rows[0].get::<bool, _>("success"));

        let users_exists: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'users'",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        assert_eq!(users_exists, 1);
    }

    #[tokio::test]
    async fn applies_pending_migrations_in_order() {
        let db = Database::connect(&DbConfig::Sqlite {
            path: ":memory:".to_string(),
        })
        .await
        .unwrap();
        let pool = db.sqlite_pool();

        db.run_migrations().await.unwrap();

        let base = embedded_sqlite_spec();
        let synthetic_spec = MigrationSpec {
            full_schema: base.full_schema,
            migrations: &[
                (
                    "v0000009",
                    "CREATE TABLE audit_log (id INTEGER PRIMARY KEY, note TEXT NOT NULL);",
                ),
                (
                    "v0000010",
                    "ALTER TABLE audit_log ADD COLUMN created_by TEXT NOT NULL DEFAULT 'system';",
                ),
            ],
            latest_version: "v0000010",
        };

        run_sqlite_migrations(pool, &synthetic_spec).await.unwrap();

        // Verify v0000009 ran before v0000010 by using both the table and the added column.
        sqlx::query("INSERT INTO audit_log (note, created_by) VALUES (?, ?)")
            .bind("migrated")
            .bind("tester")
            .execute(pool)
            .await
            .unwrap();

        let rows = sqlx::query(
            "SELECT version, execution_time_ms, success FROM schema_migration ORDER BY version",
        )
        .fetch_all(pool)
        .await
        .unwrap();
        assert_eq!(rows.len(), 3);

        let expected = ["v0000008", "v0000009", "v0000010"];
        for (row, exp_ver) in rows.iter().zip(expected.iter()) {
            assert_eq!(row.get::<String, _>("version").trim(), *exp_ver);
            assert!(row.get::<i64, _>("execution_time_ms") >= 0);
            assert!(row.get::<bool, _>("success"));
        }
    }

    #[tokio::test]
    async fn failed_migration_rolls_back_records_failure_and_blocks_next_startup() {
        let db = Database::connect(&DbConfig::Sqlite {
            path: ":memory:".to_string(),
        })
        .await
        .unwrap();
        let pool = db.sqlite_pool();

        db.run_migrations().await.unwrap();

        let base = embedded_sqlite_spec();
        let failing_spec = MigrationSpec {
            full_schema: base.full_schema,
            migrations: &[
                (
                    "v0000009",
                    "CREATE TABLE should_rollback (id INTEGER PRIMARY KEY); THIS IS INVALID SQL;",
                ),
                (
                    "v0000010",
                    "CREATE TABLE should_not_run (id INTEGER PRIMARY KEY);",
                ),
            ],
            latest_version: "v0000010",
        };

        let err = run_sqlite_migrations(pool, &failing_spec)
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("v0000009"),
            "unexpected error: {err}"
        );

        let rolled_back_table: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'should_rollback'",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        assert_eq!(rolled_back_table, 0);

        let failed_row =
            sqlx::query("SELECT success FROM schema_migration WHERE version = 'v0000009'")
                .fetch_one(pool)
                .await
                .unwrap();
        assert!(!failed_row.get::<bool, _>("success"));

        // Subsequent startup with fixed migrations must still fail immediately.
        let fixed_spec = MigrationSpec {
            full_schema: base.full_schema,
            migrations: &[
                (
                    "v0000009",
                    "CREATE TABLE should_rollback (id INTEGER PRIMARY KEY);",
                ),
                (
                    "v0000010",
                    "CREATE TABLE should_not_run (id INTEGER PRIMARY KEY);",
                ),
            ],
            latest_version: "v0000010",
        };

        let err2 = run_sqlite_migrations(pool, &fixed_spec).await.unwrap_err();
        assert!(
            err2.to_string().contains("v0000009"),
            "unexpected error: {err2}"
        );

        for table in ["should_rollback", "should_not_run"] {
            let count: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?",
            )
            .bind(table)
            .fetch_one(pool)
            .await
            .unwrap();
            assert_eq!(count, 0, "table '{table}' should not have been created");
        }
    }

    #[tokio::test]
    async fn rejects_database_newer_than_binary() {
        let db = Database::connect(&DbConfig::Sqlite {
            path: ":memory:".to_string(),
        })
        .await
        .unwrap();
        let pool = db.sqlite_pool();

        db.run_migrations().await.unwrap();

        sqlx::query(
            "INSERT INTO schema_migration (version, execution_time_ms, success) VALUES ('v0000099', 0, 1)",
        )
        .execute(pool)
        .await
        .unwrap();

        let err = db.run_migrations().await.unwrap_err();
        let msg = err.to_string().to_lowercase();
        assert!(
            msg.contains("newer"),
            "expected error mentioning newer schema version, got: {err}"
        );
    }

    #[tokio::test]
    async fn upgrades_v0000002_sqlite_database_to_v0000003_preserving_links() {
        let db = Database::connect(&DbConfig::Sqlite {
            path: ":memory:".to_string(),
        })
        .await
        .unwrap();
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
            INSERT INTO schema_migration (version, execution_time_ms, success) VALUES ('v0000002', 0, 1);
            INSERT INTO users (user_name, user_secret) VALUES ('alice', 'secret');
            INSERT INTO links (user_id, link_keyword, link_target) VALUES (1, 'docs', 'https://docs.example.com');",
        )
        .execute(pool)
        .await
        .unwrap();

        db.run_migrations().await.unwrap();

        let versions: Vec<String> =
            sqlx::query_scalar("SELECT version FROM schema_migration ORDER BY version")
                .fetch_all(pool)
                .await
                .unwrap();
        assert_eq!(
            versions,
            vec![
                "v0000002",
                "v0000003",
                "v0000004",
                "v0000005",
                "v0000006",
                "v0000007",
                "v0000008",
            ]
        );

        let existing_target: String =
            sqlx::query_scalar("SELECT link_target FROM links WHERE link_keyword = 'docs'")
                .fetch_one(pool)
                .await
                .unwrap();
        assert_eq!(existing_target, "https://docs.example.com");

        let grams: Vec<String> =
            sqlx::query_scalar("SELECT gram FROM link_grams WHERE link_id = 1 ORDER BY gram")
                .fetch_all(pool)
                .await
                .unwrap();
        assert_eq!(grams, vec!["cs", "do", "oc"]);

        sqlx::query("INSERT INTO tags (user_id, tag_name) VALUES (1, 'work')")
            .execute(pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO link_tags (link_id, tag_id) VALUES (1, 1)")
            .execute(pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO user_config (user_id, fallback_search_url, fallback_suggestions_url) VALUES (1, 'https://search.example.com/?q=%s', 'https://suggest.example.com/?q=%s')",
        )
        .execute(pool)
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn upgrades_v0000007_sqlite_database_to_v0000008_detecting_parametrized_and_preserving_relations() {
        let db = Database::connect(&DbConfig::Sqlite {
            path: ":memory:".to_string(),
        })
        .await
        .unwrap();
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
                access_secret VARCHAR(64),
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
            CREATE TABLE link_grams (
                user_id INTEGER NOT NULL REFERENCES users(user_id) ON DELETE CASCADE,
                link_id INTEGER NOT NULL REFERENCES links(link_id) ON DELETE CASCADE,
                gram VARCHAR(2) NOT NULL,
                PRIMARY KEY (link_id, gram)
            );
            INSERT INTO schema_migration (version, execution_time_ms, success) VALUES ('v0000007', 0, 1);
            INSERT INTO users (user_name, user_secret) VALUES ('alice', 'secret');
            INSERT INTO links (user_id, link_keyword, link_target) VALUES (1, 'docs', 'https://docs.example.com');
            INSERT INTO links (user_id, link_keyword, link_target) VALUES (1, 'gh', 'https://github.com/search?q=%s');
            INSERT INTO tags (user_id, tag_name) VALUES (1, 'work');
            INSERT INTO link_tags (link_id, tag_id) VALUES (1, 1);
            INSERT INTO link_grams (user_id, link_id, gram) VALUES (1, 1, 'do'), (1, 1, 'oc'), (1, 1, 'cs'), (1, 2, 'gh');",
        )
        .execute(pool)
        .await
        .unwrap();

        db.run_migrations().await.unwrap();

        let rows: Vec<(String, String, bool)> = sqlx::query_as(
            "SELECT link_keyword, link_target, is_parametrized FROM links ORDER BY link_keyword",
        )
        .fetch_all(pool)
        .await
        .unwrap();
        assert_eq!(
            rows,
            vec![
                ("docs".to_string(), "https://docs.example.com".to_string(), false),
                ("gh".to_string(), "https://github.com/search?q=%s".to_string(), true),
            ]
        );

        // Verify link_tags and link_grams survived table rebuild with PRAGMA foreign_keys = ON.
        let tag_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM link_tags WHERE link_id = 1")
            .fetch_one(pool)
            .await
            .unwrap();
        assert_eq!(tag_count, 1);

        let gram_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM link_grams")
            .fetch_one(pool)
            .await
            .unwrap();
        assert_eq!(gram_count, 4);

        // Verify same keyword with opposite is_parametrized is now allowed.
        sqlx::query(
            "INSERT INTO links (user_id, link_keyword, link_target, is_parametrized) VALUES (1, 'gh', 'https://github.com', 0)",
        )
        .execute(pool)
        .await
        .unwrap();

        // Duplicate (user_id, link_keyword, is_parametrized) must still fail.
        let dup = sqlx::query(
            "INSERT INTO links (user_id, link_keyword, link_target, is_parametrized) VALUES (1, 'gh', 'https://github.com/other', 0)",
        )
        .execute(pool)
        .await;
        assert!(dup.is_err());
    }

    #[test]
    fn embedded_postgres_schema_contains_golinks_schema_and_tables() {
        let spec = embedded_postgres_spec();
        assert_eq!(spec.latest_version, "v0000008");
        assert!(spec.full_schema.contains("is_parametrized BOOLEAN NOT NULL"));
        assert!(spec
            .full_schema
            .contains("UNIQUE (user_id, link_keyword, is_parametrized)"));
        assert!(spec
            .full_schema
            .contains("CREATE SCHEMA IF NOT EXISTS golinks"));
        assert!(spec.full_schema.contains("golinks.schema_migration"));
        assert!(spec.full_schema.contains("golinks.users"));
        assert!(spec.full_schema.contains("user_name VARCHAR(255)"));
        assert!(spec.full_schema.contains("golinks.links"));
        assert!(spec.full_schema.contains("golinks.tags"));
        assert!(spec.full_schema.contains("golinks.link_tags"));
        assert!(spec.full_schema.contains("golinks.link_grams"));
        assert!(spec.full_schema.contains("golinks.user_config"));
    }
}
