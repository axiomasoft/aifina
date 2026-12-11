use super::*;
use aifina_tax::ports::TaxStorePort;
pub(super) fn lock(
    tx: &mut Transaction<'_>,
    org: &str,
    id: &str,
) -> std::future::Ready<Result<(), ProblemDetails>> {
    std::future::ready(
        tx.lock(org, id)
            .now_or_never()
            .ok_or_else(|| failure("asynchronous SQLite lock"))
            .and_then(|r| r),
    )
}

#[test]
fn treasury_request_smoke_requires_writer_for_budget_lock() -> Result<(), Box<dyn std::error::Error>>
{
    use futures_util::FutureExt;
    let conn = rusqlite::Connection::open_in_memory()?;
    let mut tx = Transaction(&conn);
    assert!(
        lock(&mut tx, "org", "limit")
            .now_or_never()
            .ok_or("pending")?
            .is_err()
    );
    conn.execute_batch("BEGIN IMMEDIATE")?;
    lock(&mut tx, "org", "limit")
        .now_or_never()
        .ok_or("pending")??;
    Ok(())
}
