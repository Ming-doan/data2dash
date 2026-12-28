use std::time::Duration;

use sqlx::{PgPool, migrate::MigrateError, postgres::PgPoolOptions};

pub async fn connect(url: &str) -> Result<PgPool, sqlx::Error> {
    PgPoolOptions::new()
        .acquire_timeout(Duration::from_secs(5))
        .connect(url)
        .await
}

pub async fn migrate(db: &PgPool) -> Result<(), MigrateError> {
    let mut migrator = sqlx::migrate!();
    // After a rollback, the previous version must start on a database that a newer one changed.
    migrator.set_ignore_missing(true);
    migrator.run(db).await
}
