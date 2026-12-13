//! Offline detached evidence across native writer failure, restart and migration.
#![forbid(unsafe_code)]
use aifina_client_bridge::api::*;
use aifina_core::{OrgId, TenantCtx, TenantId};
use aifina_store_sqlite::{
    adapters::apply_data_plane_migrations,
    rusqlite::{self, Connection},
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
};
use aifina_testkit::signature_claims_scenario::{Res as TestRes, *};
use std::sync::Arc;
#[path = "support/encrypted_connection.rs"]
mod encrypted_connection;
#[expect(unused_macros, reason = "Use typed ports to retain complete receipts")]
#[path = "support/journal_host.rs"]
mod journal_host;
use encrypted_connection::with_encrypted_conn;
#[path = "../../aifina-testkit/tests/support/signature_claims.rs"]
mod driver;
#[expect(dead_code, reason = "Only ordered FK verification is needed")]
#[path = "support/tax_predecessor.rs"]
mod prior;
use driver::Host;
const PASSWORD: &str = "StoreTesting#2026!";

fn read(db: &Connection, c: &TenantCtx) -> Res<Vec<Evidence>> {
    Ok(db
        .prepare(EVIDENCE)?
        .query_map([c.org_id.as_str(), ENV], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
            ))
        })?
        .collect::<rusqlite::Result<_>>()?)
}
fn catalog(db: &Connection) -> Res<Vec<String>> {
    prior::keys(db, TABLES, EDGES)?;
    assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
    assert_eq!(
        db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))?,
        "ok"
    );
    let mut result = Vec::new();
    for t in TABLES {
        let mut stmt=db.prepare("SELECT name||'|'||type||'|'||[notnull]||'|'||pk||'|'||coalesce(dflt_value,'') FROM pragma_table_info(?1)
           UNION ALL SELECT sql FROM sqlite_schema WHERE tbl_name=?1 AND type='index' AND sql IS NOT NULL
           UNION ALL SELECT [table]||'|'||seq||'|'||[from]||'|'||[to] FROM pragma_foreign_key_list(?1) ORDER BY 1")?;
        result.extend(
            stmt.query_map([t], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?,
        );
    }
    Ok(result)
}
fn org(db: &Connection, c: &TenantCtx) -> Res {
    db.execute("INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at) VALUES('cur_01J00000000000000000000745','USD','840',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING",[])?;
    db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Company','ZZ','USD','LEGAL_ENTITY',1,'ACTIVE','{}')",(c.org_id.as_str(),c.tenant_id.as_str()))?;
    Ok(())
}

#[tokio::test]
async fn populated_encrypted_predecessor() -> Res {
    let (root, _, _, _, init) = journal_host::initialize().await?;
    let c = init.core.settlement_ports().3?;
    let key = zeroize::Zeroizing::new([53; 32]);
    let open = || {
        SqliteLifecycleHost::open(
            root.path().join("prior.db"),
            &key,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
            0,
        )
    };
    let clean = {
        let tx = init
            .core
            .settlement_ports()
            .0
            .begin_immediate_write()
            .await?;
        catalog(tx.conn()?)?
    };
    let host = open()?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    // Load the table definitions only. The production migrator owns the protected journal triggers.
    let (tables, _) =
        include_str!("../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql")
            .split_once("DROP INDEX IF EXISTS ext_identity_link_uq;")
            .ok_or("baseline tables")?;
    db.execute_batch(&predecessor(tables, false)?)?;
    assert!(
        !db.prepare("SELECT 1 FROM sqlite_schema WHERE name='doc_ukep_challenge'")?
            .exists([])?
    );
    org(db, &c)?;
    db.execute_batch(&seed(&c, false, "[]"))?;
    db.execute_batch(&history(&c, false))?;
    evidence(read(db, &c)?, false, true)?;
    tx.commit()?;
    host.suspend_or_shutdown(true).await?;
    drop(host);
    for _ in 0..2 {
        let host = open()?;
        let tx = host.begin_immediate_write().await?;
        apply_data_plane_migrations(tx.conn()?)?;
        assert_eq!(catalog(tx.conn()?)?, clean);
        evidence(read(tx.conn()?, &c)?, false, true)?;
        for (id, code) in [
            (
                "doc_01J0000000000000000000032I",
                rusqlite::ffi::SQLITE_CONSTRAINT_CHECK,
            ),
            (
                "doc_01J00000000000000000000327",
                rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY,
            ),
        ] {
            let err = tx
                .conn()?
                .execute(
                    "UPDATE local_cades_enhance_queue SET signature_id=?2 WHERE org_id=?1",
                    (c.org_id.as_str(), id),
                )
                .err()
                .ok_or("invalid reference accepted")?;
            assert_eq!(err.sqlite_error().map(|e| e.extended_code), Some(code));
        }
        tx.commit()?;
        host.suspend_or_shutdown(true).await?;
    }
    shutdown_graceful(&init.core, 5000).await?;
    Ok(())
}

async fn fixture(db: &SqliteLifecycleHost, sql: &str) -> Res {
    let tx = db.begin_immediate_write().await?;
    tx.conn()?.execute_batch(sql)?;
    tx.commit()?;
    Ok(())
}

async fn exercise(race: bool) -> Res {
    let (root, dir, seal, org_id, init) = journal_host::initialize().await?;
    let mut core = init.core;
    let reopen = async |old| {
        shutdown_graceful(&old, 5000).await?;
        drop(old);
        open_local_core(
            dir.clone(),
            org_id.to_string(),
            "in_memory_empty_test".into(),
            KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
            seal.clone(),
        )
        .await
    };
    macro_rules! ports {
        ($db:ident,$h:ident) => {
            let ($db, bus, q, c) = core.settlement_ports();
            let $h = Host {
                ctx: c?,
                bus,
                query: &q,
                cas: core.statement_custody(),
                root: root.path(),
                services: Arc::default(),
            };
        };
    }
    let call = {
        ports!(db, h);
        let refs = provision(&h.ctx, h.cas, h.root).await?;
        let tx = db.begin_immediate_write().await?;
        org(tx.conn()?, &h.ctx)?;
        tx.conn()?.execute_batch(&seed(&h.ctx, false, &refs))?;
        tx.commit()?;
        let call = h.challenge().await?;
        if race {
            h.changed(&call, &refs, async |sql: String| fixture(db, &sql).await)
                .await?;
            fixture(db,"CREATE TEMP TRIGGER halt BEFORE INSERT ON local_cades_enhance_queue BEGIN SELECT RAISE(ABORT,'interrupted'); END").await?;
            h.interrupted(&call).await?;
        }
        call
    };
    if race {
        core = reopen(core).await?;
    }
    let (claim, ids) = {
        ports!(db, h);
        if race {
            fixture(db,"CREATE TEMP TRIGGER halt BEFORE UPDATE ON local_cades_enhance_queue BEGIN SELECT RAISE(ABORT,'interrupted'); END").await?;
        }
        let claim = h.claim(call, race).await?;
        let tx = db.begin_immediate_write().await?;
        assert_eq!(
            tx.conn()?.query_row(
                "SELECT count(*) FROM doc_mchd_cache WHERE org_id=?1",
                [org_id.as_str()],
                |r| r.get::<_, i64>(0)
            )?,
            0
        );
        (claim, evidence(read(tx.conn()?, &h.ctx)?, false, false)?)
    };
    core = reopen(core).await?;
    let done = {
        ports!(db, h);
        let tx = db.begin_immediate_write().await?;
        assert_eq!(evidence(read(tx.conn()?, &h.ctx)?, false, false)?, ids);
        tx.commit()?;
        h.recover(claim, race).await?
    };
    core = reopen(core).await?;
    {
        ports!(db, h);
        h.finish(&done).await?;
        if race {
            for sibling in [true, false] {
                let mut other = h.ctx.clone();
                other.org_id = OrgId::generate();
                if !sibling {
                    other.tenant_id = TenantId::generate();
                }
                let tx = db.begin_immediate_write().await?;
                org(tx.conn()?, &other)?;
                tx.commit()?;
                h.isolated(&other).await?;
            }
            let mut foreign = h.ctx.clone();
            foreign.tenant_id = TenantId::generate();
            problem(
                h.signatures(&foreign).await,
                403,
                "aifina.authz.access_denied",
            )?;
            h.validation(async || {
                let tx = db.begin_immediate_write().await?;
                Ok(tx.conn()?.query_row(COUNTS, [org_id.as_str(), ENV], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })?)
            })
            .await?;
        }
        let tx = db.begin_immediate_write().await?;
        assert_eq!(evidence(read(tx.conn()?, &h.ctx)?, true, false)?, ids);
        catalog(tx.conn()?)?;
    }
    shutdown_graceful(&core, 5000).await?;
    Ok(())
}

#[tokio::test]
async fn serial_and_contended_claims_survive_reopen() -> Res {
    exercise(false).await?;
    exercise(true).await
}
