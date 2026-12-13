//! Encrypted native intake with scanner, catalog and EDO recovery.
#![forbid(unsafe_code)]
use aifina_client_bridge::api::*;
use aifina_core::{OrgId, TenantCtx, TenantId};
use aifina_store_sqlite::{
    adapters::apply_data_plane_migrations, engines::ocr, rusqlite::Connection,
};
use aifina_testkit::{
    document_scenario::Call,
    edo_delivery_scenario::Res,
    license::{signed_license, test_signing_key},
    ocr_attachment_scenario::*,
    ocr_intake_scenario::*,
};
#[expect(
    dead_code,
    reason = "Use the fixed organization constructor for the economic fingerprint"
)]
#[macro_use]
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "../../aifina-testkit/tests/support/ocr_intake.rs"]
mod intake;
use journal_host::*;
type Core = flutter_rust_bridge::RustOpaqueNom<AifinaLocalCore>;

fn schema(db: &Connection) -> Res<Vec<String>> {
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
      FROM sqlite_schema t, pragma_foreign_key_list(t.name) f WHERE t.type='table'
      AND t.name IN ('doc_supplier_item_map','doc_primary_dedup_idx') GROUP BY t.name,f.id ORDER BY 1")?
        .query_map([],|r|r.get::<_,String>(0))?.collect::<Result<Vec<_>,_>>()?;
    assert_eq!(
        keys,
        [
            "doc_primary_dedup_idx:currency_code>ref_currency:code",
            "doc_primary_dedup_idx:org_id,id>doc_primary_header:org_id,id",
            "doc_primary_dedup_idx:org_id,supplier_party_id>party_party:org_id,id",
            "doc_primary_dedup_idx:org_id>core_organization:id",
            "doc_supplier_item_map:org_id,supplier_party_id>party_party:org_id,id",
            "doc_supplier_item_map:org_id>core_organization:id"
        ]
    );
    Ok(db.prepare("SELECT sql FROM sqlite_schema WHERE tbl_name IN ('doc_supplier_item_map','doc_primary_dedup_idx') AND sql IS NOT NULL ORDER BY name")?.query_map([],|r|r.get(0))?.collect::<Result<_,_>>()?)
}

fn effects(db: &Connection, org: &str) -> Res<[i64; 8]> {
    Ok(db.query_row(EFFECTS, [org], |r| {
        Ok([
            r.get(0)?,
            r.get(1)?,
            r.get(2)?,
            r.get(3)?,
            r.get(4)?,
            r.get(5)?,
            r.get(6)?,
            r.get(7)?,
        ])
    })?)
}

async fn reopen(core: Core, dir: &str, seal: &str) -> Res<Core> {
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    Ok(open_local_core(
        dir.into(),
        ORG.into(),
        "in_memory_empty_test".into(),
        KeystoreUnlockCredential::master_password("StoreTesting#2026!".into(), false),
        seal.into(),
    )
    .await?)
}

fn populate(db: &Connection, c: &TenantCtx) -> Res {
    db.execute_batch(
        seed(c)
            .split_once("INSERT INTO party_party")
            .ok_or("seed")?
            .0,
    )?;
    db.execute_batch(&catalog(c)?)?;
    Ok(())
}

#[tokio::test]
async fn encrypted_scanner_recovery() -> Res {
    if intake::parent("encrypted_scanner_recovery")? {
        return Ok(());
    }
    let root = &ocr::receipt_root()?;
    let (_tmp, dir, seal, _, init) = initialize_for(OrgId::parse(ORG)?).await?;
    let core = init.core;
    let ctx = core.settlement_ports().3?;
    let (schema_before, mut failures, call, staged) = {
        let (host, bus, reads, _) = core.settlement_ports();
        let case = Case {
            ctx: &ctx,
            cas: core.statement_custody(),
            bus,
            reads: &reads,
            root,
        };
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        let clean = schema(db)?;
        db.execute_batch("DROP TABLE doc_primary_dedup_idx")?;
        populate(db, &ctx)?;
        tx.commit()?;
        let (scan, failed) = case.receipts().await?;
        intake::staging(&case).await?;
        let staged = send(bus, &ctx, &scan).await?;
        case.projection(&staged, true).await?;
        for _ in 0..2 {
            let tx = host.begin_immediate_write().await?;
            let db = tx.conn()?;
            apply_data_plane_migrations(db)?;
            assert_eq!(schema(db)?, clean);
            assert_eq!(effects(db, ORG)?, [0, 0, 0, 1, 1, 0, 0, 0]);
            tx.commit()?;
            case.replay(&scan, &staged).await?;
        }
        for tenant_id in [ctx.tenant_id.clone(), TenantId::generate()] {
            let other = TenantCtx {
                tenant_id,
                org_id: OrgId::generate(),
                ..ctx.clone()
            };
            let tx = host.begin_immediate_write().await?;
            populate(tx.conn()?, &other)?;
            tx.commit()?;
            let license = Call::new(
                "lic.envelope.override",
                "license-foreign",
                serde_json::from_str(&signed_license(&test_signing_key())?)?,
            );
            send(bus, &other, &license).await?;
            Case {
                ctx: &other,
                ..case
            }
            .isolation(aggregate(&staged)?)
            .await?;
            let tx = host.begin_immediate_write().await?;
            let db = tx.conn()?;
            assert_eq!(
                effects(db, other.org_id.as_str())?,
                [0, 0, 0, 1, 1, 0, 0, 0]
            );
            let error=db.execute("INSERT INTO doc_primary_dedup_idx(org_id,id,supplier_party_id,document_number,document_date,currency_code,gross_minor,line_count,original_source,deal_fingerprint_sha256)
              VALUES(?1,?2,?3,'775','2026-04-16','RUB',24400000,1,'SCAN',?4)",[other.org_id.as_str(),&doc(1),PAID,HASH]).err().ok_or("foreign document accepted")?;
            assert_eq!(error.sqlite_error().map(|e| e.extended_code), Some(787));
            tx.commit()?;
        }
        let call = case.aliases(&scan).await?;
        let tx = host.begin_immediate_write().await?;
        assert_eq!(effects(tx.conn()?, ORG)?, [0, 0, 0, 1, 1, 0, 0, 0]);
        tx.conn()?.execute_batch("CREATE TEMP TRIGGER stop_attach AFTER INSERT ON doc_attachment BEGIN SELECT RAISE(ABORT,'cut'); END;")?;
        tx.commit()?;
        denied(
            send(bus, &ctx, &call).await,
            500,
            "aifina.tax.storage_error",
        )?;
        (clean, failed, call, staged)
    };
    let core = reopen(core, &dir, &seal).await?;
    let lost = {
        let tx = core.settlement_ports().0.begin_immediate_write().await?;
        assert_eq!(effects(tx.conn()?, ORG)?, [0, 0, 0, 1, 1, 0, 0, 0]);
        tx.commit()?;
        send(core.settlement_ports().1, &ctx, &call).await?
    };
    assert!(!lost.idempotency_replayed);
    assert_eq!(aggregate(&lost)?, aggregate(&staged)?);
    let core = reopen(core, &dir, &seal).await?;
    let attached = {
        let (_, bus, reads, _) = core.settlement_ports();
        let case = Case {
            ctx: &ctx,
            cas: core.statement_custody(),
            bus,
            reads: &reads,
            root,
        };
        case.replay(&call, &lost).await?;
        case.documents(&mut failures).await?;
        intake::compete(&case, &core.edo_store(), &call).await?
    };
    let core = reopen(core, &dir, &seal).await?;
    failures.verify(core.statement_custody(), &ctx).await?;
    let (host, bus, reads, _) = core.settlement_ports();
    Case {
        ctx: &ctx,
        cas: core.statement_custody(),
        bus,
        reads: &reads,
        root,
    }
    .replay(&call, &lost)
    .await?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    assert_eq!(schema(db)?, schema_before);
    let rows = db
        .prepare(ORIGINALS)?
        .query_map([ORG], |r| r.try_into())?
        .collect::<Result<_, _>>()?;
    intake::outcomes(rows, attached);
    let count = 1 + i64::from(attached);
    let drafts = count + i64::from(pdf_runtime());
    assert_eq!(
        effects(db, ORG)?,
        [3, count, count, drafts, drafts, 0, 0, 0]
    );
    let item:String=db.query_row("SELECT json_extract(ocr_result,'$.itemId') FROM doc_attachment WHERE org_id=?1 AND draft_id=?2 AND sha256=?3",[ORG,aggregate(&lost)?,DIGEST],|r|r.get(0))?;
    assert_eq!(item, "sku_01J00000000000000000000001");
    tx.commit()?;
    let dispatch = callbacks!(dispatch, core, ctx.org_id);
    let result: Result<_, String> = dispatch(call).await;
    assert_eq!(result?, (aggregate(&lost)?.to_owned(), true));
    shutdown_graceful(&core, 5000).await?;
    Ok(())
}
