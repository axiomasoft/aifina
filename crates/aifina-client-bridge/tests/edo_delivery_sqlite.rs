//! EDO worker recovery on a real encrypted native host.
#![cfg(test)]
#![forbid(unsafe_code)]
use aifina_client_bridge::api::*;
use aifina_core::{OrgId, TenantCtx, TenantId, canonicalize_jcs_string};
use aifina_store_sqlite::{
    adapters::{apply_data_plane_migrations, tax},
    engines::edo_commands::{Change, EdoWorkStore},
    rusqlite::Connection,
};
use aifina_testkit::edo_delivery_scenario::*;
use serde_json::json;
#[macro_use]
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "../../aifina-testkit/tests/support/edo_delivery.rs"]
mod delivery;
use delivery::{Ports, Suite};
#[cfg(feature = "pack-ru")]
#[path = "edo_delivery_sqlite/shelf.rs"]
mod shelf;

fn seed(db: &Connection, ctx: &TenantCtx) -> Res {
    db.execute("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,tenant_account_id,placement_epoch,write_fence_state,settings)
            VALUES (?1,1000,'Test','ZZ','USD','LEGAL_ENTITY',?2,1,'ACTIVE','{}')",[ctx.org_id.as_str(),ctx.tenant_id.as_str()])?;
    Ok(())
}
fn read(db: &Connection, sql: &str, org: &OrgId) -> Res<Vec<String>> {
    Ok(db
        .prepare(sql)?
        .query_map([org.as_str()], |r| r.get(0))?
        .collect::<Result<_, _>>()?)
}
fn catalog(db: &Connection) -> Res<Vec<String>> {
    assert_eq!(
        db.query_row("PRAGMA foreign_keys", [], |r| r.get::<_, i64>(0))?,
        1
    );
    assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
    assert_eq!(
        db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))?,
        "ok"
    );
    let keys=db.prepare("SELECT t.name||':'||group_concat(f.[from],',' ORDER BY f.seq)||'>'||f.[table]||':'||group_concat(f.[to],',' ORDER BY f.seq)
      FROM sqlite_schema t, pragma_foreign_key_list(t.name) f WHERE t.type='table' AND t.name GLOB 'doc_edo_*' GROUP BY t.name,f.id ORDER BY 1")?
        .query_map([],|r|r.get::<_,String>(0))?.collect::<Result<Vec<_>,_>>()?;
    assert_eq!(keys, PARENTS);
    Ok(db.prepare("SELECT sql FROM sqlite_schema WHERE tbl_name GLOB 'doc_edo_*' AND type IN ('table','index') AND sql IS NOT NULL ORDER BY name")?.query_map([],|r|r.get(0))?.collect::<Result<_,_>>()?)
}
#[tokio::test]
async fn populated_linked_mailbox_upgrade() -> Res {
    let (_root, dir, seal, org, init) = journal_host::initialize().await?;
    let host = init.core.settlement_ports().0;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    seed(db, &init.core.settlement_ports().3?)?;
    db.execute("INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
        VALUES('cur_01J00000000000000000000081','USD','840',2,'HALF_UP','HALF_UP',1000) ON CONFLICT(code) DO NOTHING",[])?;
    let clean = catalog(db)?;
    db.execute_batch(&predecessor(false)?)?;
    db.execute_batch(&history(&org))?;
    assert_eq!(read(db, HISTORY, &org)?, [PRIOR]);
    tx.commit()?;
    for _ in 0..2 {
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        apply_data_plane_migrations(db)?;
        assert_eq!(catalog(db)?, clean);
        assert_eq!(read(db, HISTORY, &org)?, [PRIOR]);
        tx.commit()?;
    }
    shutdown_graceful(&init.core, 5000).await?;
    drop(init);
    let reopened = open_local_core(
        dir,
        org.to_string(),
        "in_memory_empty_test".into(),
        KeystoreUnlockCredential::master_password("StoreTesting#2026!".into(), false),
        seal,
    )
    .await?;
    let tx = reopened
        .settlement_ports()
        .0
        .begin_immediate_write()
        .await?;
    assert_eq!(catalog(tx.conn()?)?, clean);
    assert_eq!(read(tx.conn()?, HISTORY, &org)?, [PRIOR]);
    tx.commit()?;
    shutdown_graceful(&reopened, 5000).await?;
    Ok(())
}
async fn isolation(
    core: &flutter_rust_bridge::RustOpaqueNom<AifinaLocalCore>,
    owner: &TenantCtx,
) -> Res {
    let (host, _, _, _) = core.settlement_ports();
    let store = core.edo_store();
    let key = sync("SABY", 0).idempotency;
    let before = host.begin_immediate_write().await?;
    let db = before.conn()?;
    let saved = read(db, CURSORS, &owner.org_id)?;
    let data = read(db, ROWS, &owner.org_id)?;
    let owner_id: String = db.query_row(
        "SELECT id FROM doc_edo_envelope WHERE org_id=?1 AND box_id='box' AND entity_id='title0'",
        [owner.org_id.as_str()],
        |r| r.get(0),
    )?;
    before.commit()?;
    for tenant in [owner.tenant_id.clone(), TenantId::generate()] {
        let mut other = owner.clone();
        other.org_id = OrgId::generate();
        other.correlation_id = aifina_core::CommandReceiptId::generate();
        other.tenant_id = tenant;
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        seed(db, &other)?;
        let c = sync("SABY", 200);
        tax::command(db, &other, c.key, &c.body, &c.idempotency, 1000)?;
        assert_eq!(
            tax::query(db, &other, "edo.envelopes", &json!({}), 1000)?.data,
            json!([])
        );
        let bad = tax::command(
            db,
            &other,
            "edo.envelope.universal_message",
            &json!({"envelopeId":owner_id,"code":"US1999"}),
            "foreign-reply-key",
            1000,
        )
        .expect_err("foreign mailbox");
        assert_eq!(
            (bad.status, bad.code.as_str()),
            (404, "aifina.edo.not_found")
        );
        assert_eq!(read(db, PENDING, &other.org_id)?, [c.idempotency.as_str()]);
        tx.commit()?;
        assert!(
            store
                .apply(&other, &c.idempotency, Change::Load)
                .await?
                .is_some()
        );
        assert!(
            store
                .apply(
                    &other,
                    &key,
                    Change::Finish {
                        expected: None,
                        next: Some("alien".into()),
                        events: vec![],
                        more: false
                    }
                )
                .await?
                .is_none()
        );
        let err = dispatch_command(core, journal_host::envelope(&other.org_id, c)?)
            .await
            .expect_err("external org");
        assert_eq!(
            (err.status, err.code.as_str()),
            (403, "aifina.auth.org_mismatch")
        );
    }
    let mut invalid = owner.clone();
    invalid.tenant_id = TenantId::generate();
    let err = store
        .apply(&invalid, &key, Change::Load)
        .await
        .err()
        .ok_or("tenant mismatch")?;
    assert_eq!(
        (err.status, err.code.as_str()),
        (403, "aifina.authz.access_denied")
    );
    let tx = host.begin_immediate_write().await?;
    assert_eq!(read(tx.conn()?, CURSORS, &owner.org_id)?, saved);
    assert_eq!(read(tx.conn()?, ROWS, &owner.org_id)?, data);
    catalog(tx.conn()?)?;
    tx.commit()?;
    Ok(())
}
#[tokio::test]
async fn mailbox_delivery_survives_native_restarts() -> Res {
    let (root, dir, seal, org, init) = journal_host::initialize().await?;
    let mut core = init.core;
    let mut suite = Suite::default();
    for step in 0..=7 {
        {
            let (host, bus, _, ctx) = core.settlement_ports();
            let ctx = ctx?;
            if step == 0 {
                let tx = host.begin_immediate_write().await?;
                seed(tx.conn()?, &ctx)?;
                tx.commit()?;
            }
            if step == 2 {
                let tx = host.begin_immediate_write().await?;
                tx.conn()?.execute_batch("CREATE TEMP TRIGGER cut AFTER UPDATE ON doc_edo_delivery WHEN NEW.state='DONE' BEGIN SELECT RAISE(ABORT,'delivery cut'); END;")?;
                tx.commit()?;
            }
            let ports = Ports {
                ctx: &ctx,
                bus,
                store: &core.edo_store(),
                cas: core.statement_custody(),
                root: root.path(),
            };
            suite
                .step(
                    step,
                    ports,
                    callbacks!(query, core),
                    async |sql: &'static str| {
                        let tx = host.begin_immediate_write().await?;
                        let rows = read(tx.conn()?, sql, &org)?;
                        tx.commit()?;
                        Ok(rows)
                    },
                )
                .await?;
            if step == 7 {
                isolation(&core, &ctx).await?;
            }
        }
        shutdown_graceful(&core, 5000).await?;
        drop(core);
        if step == 7 {
            break;
        }
        core = open_local_core(
            dir.clone(),
            org.to_string(),
            "in_memory_empty_test".into(),
            KeystoreUnlockCredential::master_password("StoreTesting#2026!".into(), false),
            seal.clone(),
        )
        .await?;
    }
    Ok(())
}
