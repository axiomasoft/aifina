use sqlx::PgPool;

pub fn leak_sql(_pool: &PgPool) {}
