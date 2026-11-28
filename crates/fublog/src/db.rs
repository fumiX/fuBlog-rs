//! Database pool and migrations.

use sqlx::{PgPool, migrate::Migrator, postgres::PgPoolOptions};

pub static MIGRATOR: Migrator = sqlx::migrate!("./migrations");

/// Name of the last migration of the TypeScript/TypeORM version of fuBlog.
/// A database containing it has exactly the schema of `0001_baseline.sql`.
const LAST_TYPEORM_MIGRATION: &str = "SnakeCaseMigration1682586239582";
const BASELINE_VERSION: i64 = 1;

pub async fn connect(database_url: &str) -> anyhow::Result<PgPool> {
    // Retry for a while, the database container may still be starting up.
    const ATTEMPTS: u32 = 15;
    let mut attempt = 1;
    let pool = loop {
        match PgPoolOptions::new().max_connections(10).connect(database_url).await {
            Ok(pool) => break pool,
            Err(e) if attempt < ATTEMPTS => {
                tracing::warn!("Database not reachable yet (attempt {attempt}/{ATTEMPTS}): {e}");
                attempt += 1;
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            }
            Err(e) => return Err(e.into()),
        }
    };
    migrate(&pool).await?;
    Ok(pool)
}

/// Brings the schema up to date (adopting a database of the TypeScript version first).
pub async fn migrate(pool: &PgPool) -> anyhow::Result<()> {
    adopt_typeorm_database(pool).await?;
    MIGRATOR.run(pool).await?;
    Ok(())
}

/// If the database was created by the TypeScript version (TypeORM), mark the
/// baseline migration as applied instead of executing it.
async fn adopt_typeorm_database(pool: &PgPool) -> anyhow::Result<()> {
    let typeorm_table_exists: bool =
        sqlx::query_scalar("SELECT to_regclass('public.migrations') IS NOT NULL").fetch_one(pool).await?;
    if !typeorm_table_exists {
        return Ok(());
    }
    let sqlx_table_exists: bool =
        sqlx::query_scalar("SELECT to_regclass('public._sqlx_migrations') IS NOT NULL").fetch_one(pool).await?;
    if sqlx_table_exists {
        let baseline_applied: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM _sqlx_migrations WHERE version = $1)")
                .bind(BASELINE_VERSION)
                .fetch_one(pool)
                .await?;
        if baseline_applied {
            return Ok(());
        }
    }

    let has_last_typeorm_migration: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM migrations WHERE name = $1)")
            .bind(LAST_TYPEORM_MIGRATION)
            .fetch_one(pool)
            .await?;
    anyhow::ensure!(
        has_last_typeorm_migration,
        "Found a TypeORM-managed database that is not at migration {LAST_TYPEORM_MIGRATION}. \
         Please upgrade it with the TypeScript version of fuBlog first."
    );

    tracing::info!("Adopting existing TypeORM database: marking baseline migration as applied");
    MIGRATOR.skip(pool, Some(BASELINE_VERSION)).await?;
    Ok(())
}
