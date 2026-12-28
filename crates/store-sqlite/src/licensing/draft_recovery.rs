use super::*;
use crate::{
    adapters::payroll::calendar_smoke::{Error, fixture},
    licensing::apply_sqlite_licensing_migrations,
};

#[tokio::test]
async fn soft_eviction_drafts_survive_reopen_and_replay_once() -> Result<(), Error> {
    use crate::standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile};
    let (dir, host, c) = fixture().await?;
    let tx = host.begin_immediate_write().await?;
    apply_sqlite_licensing_migrations(tx.conn()?)?;
    let raw = r#"{"z":2,"a":1}"#;
    autosave(&tx, &c, "edit", raw, 1, 900)?;
    assert_eq!(
        autosave(&tx, &c, "edit", "{}", 1, 900)
            .expect_err("content conflict")
            .status,
        409
    );
    assert_eq!(
        autosave(&tx, &c, "new", raw, 1, 901)
            .expect_err("expired")
            .code,
        "DRAFT_GRACE_EXPIRED"
    );
    tx.commit()?;
    drop(host);
    let host = SqliteLifecycleHost::open(
        dir.path().join("db/payroll.db"),
        &[7; 32].into(),
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?;
    let tx = host.begin_immediate_write().await?;
    apply_sqlite_licensing_migrations(tx.conn()?)?;
    let fk: String =
        tx.conn()?
            .query_row("PRAGMA foreign_key_list(client_draft_outbox)", [], |r| {
                r.get(2)
            })?;
    assert_eq!(fk, "core_organization");
    let mut other = c.clone();
    other.tenant_id = aifina_core::TenantId::generate();
    assert_eq!(replay(&tx, &other, "edit", 901)?, None);
    assert_eq!(
        replay(&tx, &c, "edit", 901)?.as_deref(),
        Some(r#"{"a":1,"z":2}"#)
    );
    autosave(&tx, &c, "edit", raw, 1, 900)?;
    assert_eq!(replay(&tx, &c, "edit", 902)?, None);
    tx.commit()?;
    Ok(())
}
