use aifina_core::TenantCtx;
use aifina_store_sqlite::{
    adapters::metadata::apply_metadata_migration,
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
};
use std::{path::Path, sync::Arc};
use zeroize::Zeroizing;
type Error = Box<dyn std::error::Error>;

pub(crate) fn open(path: &Path) -> Result<Arc<SqliteLifecycleHost>, Error> {
    Ok(Arc::new(SqliteLifecycleHost::open(
        path,
        &Zeroizing::new([67; 32]),
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?))
}
pub(crate) async fn fixture(
    ctx: &TenantCtx,
) -> Result<(tempfile::TempDir, Arc<SqliteLifecycleHost>), Error> {
    let dir = tempfile::tempdir()?;
    let host = open(&dir.path().join("books.db"))?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    apply_metadata_migration(db)?;
    db.execute_batch(include_str!(
        "../../../aifina-store-sqlite/sql/sys_outbox.sql"
    ))?;
    db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
        VALUES(?1,?2,1,'Company','ZZ','USD','LEGAL_ENTITY',1,'ACTIVE','{}')",[ctx.org_id.as_str(),ctx.tenant_id.as_str()])?;
    tx.commit()?;
    Ok((dir, host))
}
