//! Exercise the NOLOGIN relay role on a dedicated test pool.
#![forbid(unsafe_code)]

use sqlx::{PgPool, postgres::PgPoolOptions};

pub(crate) async fn pool(admin_url: &str) -> Result<PgPool, sqlx::Error> {
    PgPoolOptions::new()
        .max_connections(2)
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE aifina_sdk_outbox_relay")
                    .execute(conn)
                    .await?;
                Ok(())
            })
        })
        .connect(admin_url)
        .await
}
