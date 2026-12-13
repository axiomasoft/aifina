//! Encrypted native OCR writer, authorized query and EDO worker on the same ledger.
#![forbid(unsafe_code)]
use aifina_client_bridge::api::*;
use aifina_core::{OrgId, ProblemDetails, TenantCtx, TenantId};
use aifina_ports::CommandReceipt;
use aifina_store_sqlite::{
    adapters::apply_data_plane_migrations,
    engines::edo_commands::{Change, EdoWorkStore},
    rusqlite::Connection,
};
use aifina_testkit::{
    document_scenario::Call,
    edo_delivery_scenario::{Res, sync},
    ocr_attachment_scenario::*,
};
use serde_json::json;
use std::path::Path;
#[path = "ocr_attachment_sqlite/competition.rs"]
mod competition;
#[expect(
    dead_code,
    reason = "reuse fixed-org journal host without its random-org constructor"
)]
#[macro_use]
#[path = "support/journal_host.rs"]
mod journal_host;
use journal_host::*;
type Core = flutter_rust_bridge::RustOpaqueNom<AifinaLocalCore>;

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
      FROM sqlite_schema t, pragma_foreign_key_list(t.name) f WHERE t.type='table'
      AND t.name IN ('doc_primary_header','doc_primary_line','doc_supplier_item_map','doc_primary_dedup_idx') GROUP BY t.name,f.id ORDER BY 1")?
        .query_map([],|r|r.get::<_,String>(0))?.collect::<Result<Vec<_>,_>>()?;
    assert_eq!(
        keys,
        [
            "doc_primary_dedup_idx:currency_code>ref_currency:code",
            "doc_primary_dedup_idx:org_id,id>doc_primary_header:org_id,id",
            "doc_primary_dedup_idx:org_id,supplier_party_id>party_party:org_id,id",
            "doc_primary_dedup_idx:org_id>core_organization:id",
            "doc_primary_header:currency_code>ref_currency:code",
            "doc_primary_header:org_id,id>doc_header:org_id,id",
            "doc_primary_header:org_id>core_organization:id",
            "doc_primary_line:org_id,document_id>doc_primary_header:org_id,id",
            "doc_primary_line:org_id>core_organization:id",
            "doc_supplier_item_map:org_id,supplier_party_id>party_party:org_id,id",
            "doc_supplier_item_map:org_id>core_organization:id"
        ]
    );
    Ok(db.prepare("SELECT sql FROM sqlite_schema WHERE (tbl_name GLOB 'doc_primary_*' OR tbl_name='doc_supplier_item_map') AND type IN ('table','index') AND sql IS NOT NULL ORDER BY name")?.query_map([],|r|r.get(0))?.collect::<Result<_,_>>()?)
}

fn result_id(r: &CommandReceipt) -> Res<&str> {
    Ok(r.data["aggregateId"].as_str().ok_or("aggregate id")?)
}

fn denied<T>(result: Result<T, ProblemDetails>, status: u16, code: &str) -> Res {
    let err = result.err().ok_or("expected rejection")?;
    assert_eq!((err.status, err.code.as_str()), (status, code), "{err}");
    Ok(())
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

// Child environment binds the native scanner mount without process-wide unsafe set_var.
#[tokio::test]
async fn encrypted_attachment_contract() -> Res {
    if std::env::var_os("OCR_FIXTURE_CHILD").is_some() {
        return attachment_writer().await;
    }
    let root = tempfile::tempdir()?;
    let status = std::process::Command::new(std::env::current_exe()?)
        .env("AIFINA_OCR_SCAN_RECEIPTS", root.path())
        .env("OCR_FIXTURE_CHILD", "1")
        .args(["--exact", "encrypted_attachment_contract", "--nocapture"])
        .status()?;
    assert!(status.success());
    Ok(())
}

async fn attachment_writer() -> Res {
    let mount = aifina_store_sqlite::engines::ocr::receipt_root()?;
    let root = mount.as_path();
    let (_tmp, dir, seal, _, init) = initialize_for(OrgId::parse(ORG)?).await?;
    let mut core = init.core;
    let ctx = core.settlement_ports().3?;
    let (clean, staged, call) = {
        let (host, bus, _, _) = core.settlement_ports();
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        let clean = catalog(db)?;
        db.execute_batch("DROP TABLE doc_primary_dedup_idx;")?;
        db.execute_batch(&seed(&ctx))?;
        db.execute_batch(&primary(1, 775, 16, 24400000, 1, "RUB", PAID)?)?;
        tx.commit()?;
        let c = scan(
            core.statement_custody(),
            root,
            &ctx,
            "predecessor",
            PAID,
            24400000,
        )
        .await?;
        let staged = send(bus, &ctx, &c).await?;
        for _ in 0..2 {
            let tx = host.begin_immediate_write().await?;
            let db = tx.conn()?;
            apply_data_plane_migrations(db)?;
            assert_eq!(catalog(db)?, clean);
            let prior:(String,String,String,String)=db.query_row("SELECT l.id,m.item_id,d.id,json_extract(d.proposed_fields,'$.factsHash')
                FROM doc_primary_line l JOIN doc_supplier_item_map m USING(org_id) JOIN doc_draft_entry d USING(org_id)
                WHERE l.org_id=?1 AND l.document_id=?2 AND m.supplier_party_id=?3 AND d.source='OCR' AND d.journal_entry_id IS NULL",
                [ORG,&doc(1),PAID],|r|r.try_into())?;
            assert_eq!(
                prior,
                (
                    "lin_00000000000000000000000101".into(),
                    "sku_01J00000000000000000000001".into(),
                    result_id(&staged)?.into(),
                    staged.data["factsHash"].as_str().ok_or("hash")?.into()
                )
            );
            tx.commit()?;
        }
        (clean, staged, confirm(c, 1))
    };
    core = reopen(core, &dir, &seal).await?;
    {
        let (host, bus, q, _) = core.settlement_ports();
        let confirmed = send(bus, &ctx, &call).await?;
        assert_eq!(result_id(&confirmed)?, result_id(&staged)?);
        check(&draft(&q, &ctx, result_id(&staged)?).await?, PAID, false)?;
        let tx = host.begin_immediate_write().await?;
        assert_eq!(catalog(tx.conn()?)?, clean);
        let link:(String,String,String)=tx.conn()?.query_row("SELECT i.deal_fingerprint_sha256,json_extract(a.ocr_result,'$.itemId'),i.original_source
            FROM doc_primary_dedup_idx i JOIN doc_attachment a ON a.org_id=i.org_id AND a.document_id=i.id
            WHERE i.org_id=?1 AND a.draft_id=?2 AND i.id=?3 AND i.line_count=1",
            [ORG,result_id(&staged)?,&doc(1)],|r|r.try_into())?;
        assert_eq!(
            link,
            (
                HASH.into(),
                "sku_01J00000000000000000000001".into(),
                "SCAN".into()
            )
        );
        tx.commit()?;
    }
    let core = interruptions(core, root, &ctx, &dir, &seal).await?;
    competition::exercise(&core, root, &ctx).await?;
    competition::posting(&core, root, &ctx).await?;
    boundaries(&core, root, &ctx).await?;
    let fiscal = fiscal_qr(&core, root, &ctx).await?;
    let core = reopen(core, &dir, &seal).await?;
    let (host, bus, q, _) = core.settlement_ports();
    competition::verify_post(&core).await?;
    let qr = draft(&q, &ctx, &fiscal).await?;
    assert_eq!(
        qr["facts"]["amount"],
        json!({"minor":"24400000","currency":"RUB"})
    );
    assert_eq!(qr["becQuarantineHold"], false);
    let replay = send(bus, &ctx, &call).await?;
    assert!(replay.idempotency_replayed);
    assert_eq!(result_id(&replay)?, result_id(&staged)?);
    check(&draft(&q, &ctx, result_id(&staged)?).await?, PAID, false)?;
    let tx = host.begin_immediate_write().await?;
    assert_eq!(catalog(tx.conn()?)?, clean);
    tx.commit()?;
    shutdown_graceful(&core, 5000).await?;
    Ok(())
}

async fn interruptions(
    mut core: Core,
    root: &Path,
    ctx: &TenantCtx,
    dir: &str,
    seal: &str,
) -> Res<Core> {
    let c = confirm(
        scan(
            core.statement_custody(),
            root,
            ctx,
            "rollback",
            OTHER,
            24400000,
        )
        .await?,
        2,
    );
    let tx = core.settlement_ports().0.begin_immediate_write().await?;
    tx.conn()?
        .execute_batch(&primary(2, 776, 16, 24400000, 1, "RUB", OTHER)?)?;
    tx.commit()?;
    for (table, code) in [
        ("doc_draft_entry", "aifina.tax.storage_error"),
        ("doc_primary_dedup_idx", "aifina.tax.storage_error"),
        ("doc_attachment", "aifina.tax.storage_error"),
        ("sys_audit_record", "aifina.tax.storage_error"),
        ("local_cmd_receipt", "aifina.infra.sqlite_write_failed"),
    ] {
        {
            let (host, bus, _, _) = core.settlement_ports();
            let tx = host.begin_immediate_write().await?;
            tx.conn()?.execute_batch(&format!("CREATE TEMP TRIGGER cut AFTER INSERT ON {table} BEGIN SELECT RAISE(ABORT,'cut'); END;"))?;
            tx.commit()?;
            denied(send(bus, ctx, &c).await, 500, code)?;
        }
        core = reopen(core, dir, seal).await?;
        assert_eq!(counts(&core, &c).await?, [1, 1, 1, 1, 1, 0]);
    }
    let lost = send(core.settlement_ports().1, ctx, &c).await?;
    assert!(!lost.idempotency_replayed);
    core = reopen(core, dir, seal).await?;
    let (_, bus, q, _) = core.settlement_ports();
    let replay = send(bus, ctx, &c).await?;
    assert_eq!(replay.cmd_receipt_id, lost.cmd_receipt_id);
    assert!(replay.idempotency_replayed);
    assert_eq!(result_id(&replay)?, result_id(&lost)?);
    assert_eq!(counts(&core, &c).await?, [2, 2, 2, 2, 2, 1]);
    let id = result_id(&replay)?;
    check(&draft(&q, ctx, id).await?, OTHER, true)?;
    isolation(&core, root, ctx, id).await?;
    check(&draft(&q, ctx, id).await?, OTHER, true)?;
    assert_eq!(counts(&core, &c).await?, [2, 2, 2, 2, 2, 1]);
    Ok(core)
}

async fn counts(core: &Core, c: &Call) -> Res<[i64; 6]> {
    let tx = core.settlement_ports().0.begin_immediate_write().await?;
    let row = tx.conn()?.query_row(
        "SELECT
        (SELECT COUNT(*) FROM doc_draft_entry WHERE org_id=?1 AND source='OCR'),
        (SELECT COUNT(*) FROM doc_primary_dedup_idx WHERE org_id=?1),
        (SELECT COUNT(*) FROM doc_attachment WHERE org_id=?1),
        (SELECT COUNT(*) FROM sys_audit_record WHERE org_id=?1 AND action='OCR_DRAFT_STAGED'),
        (SELECT COUNT(*) FROM sys_audit_record WHERE org_id=?1 AND action='OCR_ORIGINAL_ATTACHED'),
        (SELECT COUNT(*) FROM local_cmd_receipt WHERE org_id=?1 AND idempotency_key=?2)",
        [ORG, &c.idempotency],
        |r| {
            Ok([
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ])
        },
    )?;
    tx.commit()?;
    Ok(row)
}

async fn isolation(core: &Core, root: &Path, ctx: &TenantCtx, id: &str) -> Res {
    let (host, bus, q, _) = core.settlement_ports();
    for tenant in [ctx.tenant_id.clone(), TenantId::generate()] {
        let mut foreign = ctx.clone();
        foreign.tenant_id = tenant;
        foreign.org_id = OrgId::generate();
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        db.execute_batch(&seed(&foreign))?;
        let error=db.execute("INSERT INTO doc_primary_dedup_idx(org_id,id,supplier_party_id,document_number,document_date,currency_code,gross_minor,line_count,original_source,deal_fingerprint_sha256)
           SELECT ?1,id,supplier_party_id,document_number,document_date,currency_code,gross_minor,line_count,original_source,deal_fingerprint_sha256 FROM doc_primary_dedup_idx WHERE org_id=?2 AND id=?3",
           [foreign.org_id.as_str(),ORG,&doc(2)]).expect_err("cross-org primary");
        assert_eq!(error.sqlite_error().map(|e| e.extended_code), Some(787));
        tx.commit()?;
        use aifina_testkit::license::{signed_license, test_signing_key};
        let activation = Call::new(
            "lic.envelope.override",
            "license-foreign",
            serde_json::from_str(&signed_license(&test_signing_key())?)?,
        );
        send(bus, &foreign, &activation).await?;
        let control = scan(
            core.statement_custody(),
            root,
            &foreign,
            "rollback",
            OTHER,
            24400000,
        )
        .await?;
        let own = send(bus, &foreign, &control).await?;
        let mut reassignment = scan(
            core.statement_custody(),
            root,
            &foreign,
            "rollback",
            PAID,
            24400000,
        )
        .await?;
        reassignment.idempotency.push_str("-reassign");
        denied(send(bus, &foreign, &reassignment).await, 422, INVALID)?;
        let projection = draft(&q, &foreign, result_id(&own)?).await?;
        assert_eq!(projection["orgId"], json!(foreign.org_id));
        denied(
            draft(&q, &foreign, id).await,
            404,
            "aifina.resource.not_found",
        )?;
        denied(
            send(bus, &foreign, &confirm(control, 2)).await,
            404,
            "aifina.resource.not_found",
        )?;
        let tx = host.begin_immediate_write().await?;
        let row:(i64,String)=tx.conn()?.query_row("SELECT bec_quarantine_flag,deal_fingerprint FROM doc_draft_entry WHERE org_id=?1 AND id=?2",[ORG,id],|r|r.try_into())?;
        assert_eq!(row.0, 1);
        assert_eq!(row.1, projection["facts"]["blobRef"]);
        tx.commit()?;
    }
    let mut forged = ctx.clone();
    forged.tenant_id = TenantId::generate();
    denied(
        draft(&q, &forged, id).await,
        403,
        "aifina.authz.access_denied",
    )?;
    let bad = dispatch_command(core, envelope(&OrgId::generate(), sync("SABY", 12))?)
        .await
        .expect_err("wrong native org");
    assert_eq!(
        (bad.status, bad.code.as_str()),
        (403, "aifina.auth.org_mismatch")
    );
    Ok(())
}

async fn boundaries(core: &Core, root: &Path, ctx: &TenantCtx) -> Res {
    let (host, bus, q, _) = core.settlement_ports();
    let cas = core.statement_custody();
    for (i, &(day, gross, lines, distinct)) in EXPECT.iter().enumerate() {
        let n = 100 + i * 2;
        let tx = host.begin_immediate_write().await?;
        tx.conn()?
            .execute_batch(&primary(n, n, 16, 24400000, 1, "RUB", PAID)?)?;
        tx.conn()?
            .execute_batch(&primary(n + 1, n, day, gross, lines, "RUB", PAID)?)?;
        tx.commit()?;
        let base = confirm(
            scan(cas, root, ctx, &format!("base{i}"), PAID, 24400000).await?,
            n,
        );
        send(bus, ctx, &base).await?;
        let incoming = confirm(
            scan(cas, root, ctx, &format!("candidate{i}"), PAID, gross).await?,
            n + 1,
        );
        let outcome = send(bus, ctx, &incoming).await;
        if distinct {
            let r = outcome?;
            let v = draft(&q, ctx, result_id(&r)?).await?;
            assert_eq!(
                v["facts"]["amount"],
                json!({"minor":gross.to_string(),"currency":"RUB"})
            );
        } else {
            denied(outcome, 409, DUP)?;
        }
        let tx = host.begin_immediate_write().await?;
        let count: i64 = tx.conn()?.query_row(
            "SELECT COUNT(*) FROM doc_primary_dedup_idx WHERE org_id=?1 AND document_number=?2",
            [ORG, &n.to_string()],
            |r| r.get(0),
        )?;
        assert_eq!(count, if distinct { 2 } else { 1 });
        tx.commit()?;
    }
    let old = scan(cas, root, ctx, "inactive", INACTIVE, 24400000).await?;
    denied(send(bus, ctx, &old).await, 422, INVALID)?;
    let mut mismatch = scan(cas, root, ctx, "predecessor", OTHER, 24400000).await?;
    mismatch.idempotency.push_str("-other");
    denied(send(bus, ctx, &mismatch).await, 422, INVALID)?;
    let tx = host.begin_immediate_write().await?;
    tx.conn()?
        .execute_batch(&primary(3, 777, 16, 24400000, 1, "RUB", PAID)?)?;
    tx.commit()?;
    let mut uom = confirm(scan(cas, root, ctx, "mass", PAID, 24400000).await?, 3);
    uom.body["confirmation"]["item"]["okeiGroup"] = json!("MASS");
    denied(send(bus, ctx, &uom).await, 422, INVALID)?;
    let mut unknown = confirm(scan(cas, root, ctx, "unknown", PAID, 24400000).await?, 3);
    unknown.body["confirmation"]["item"] =
        json!({"sku":"Y","rawName":"absent","okeiGroup":"COUNT"});
    denied(send(bus, ctx, &unknown).await, 422, INVALID)?;
    let wrong_amount = confirm(scan(cas, root, ctx, "amount", PAID, 24400001).await?, 3);
    denied(send(bus, ctx, &wrong_amount).await, 422, INVALID)?;
    let valid = confirm(scan(cas, root, ctx, "count", PAID, 24400000).await?, 3);
    let dispatch = callbacks!(dispatch, core, ctx.org_id);
    let result: Result<_, String> = dispatch(valid).await;
    let (id, replayed) = result?;
    assert!(!replayed);
    check(&draft(&q, ctx, &id).await?, PAID, false)?;
    Ok(())
}

async fn fiscal_qr(core: &Core, root: &Path, ctx: &TenantCtx) -> Res<String> {
    let (_, bus, q, _) = core.settlement_ports();
    let bytes = include_bytes!("../../aifina-testkit/fixtures/primary_document/fiscal_qr.png");
    let c = upload(core.statement_custody(), root, ctx, bytes, "image/png").await?;
    let file = root
        .join(ctx.tenant_id.as_str())
        .join(ORG)
        .join("636e41c5a0c610aaa850c6c6f8d16575253ad6f75f9e4cb115cbc4a50a188dd5.json");
    let receipt = std::fs::read(&file)?;
    let wrong = root
        .join(ctx.tenant_id.as_str())
        .join(OrgId::generate().as_str());
    std::fs::create_dir_all(&wrong)?;
    let wrong = wrong.join(file.file_name().ok_or("receipt name")?);
    std::fs::rename(&file, &wrong)?;
    denied(send(bus, ctx, &c).await, 422, INVALID)?;
    std::fs::remove_file(wrong)?;
    denied(send(bus, ctx, &c).await, 422, INVALID)?;
    for (version, verdict, size) in [
        (4, "CLEAN", bytes.len()),
        (5, "INFECTED", bytes.len()),
        (5, "CLEAN", bytes.len() - 1),
    ] {
        let stale = json!({"engine":"ClamAV","version":[1,5,version],"verdict":verdict,"sizeBytes":size,"mimeType":"image/png"});
        std::fs::write(&file, aifina_core::canonicalize_jcs_bytes(&stale)?)?;
        denied(send(bus, ctx, &c).await, 422, INVALID)?;
    }
    std::fs::write(&file, receipt)?;
    let r = send(bus, ctx, &c).await?;
    let id = result_id(&r)?;
    let v = draft(&q, ctx, id).await?;
    assert_eq!(v["facts"]["suppressedSpans"], 0);
    assert_eq!(
        v["facts"]["blobRef"],
        "vault://sha256/636e41c5a0c610aaa850c6c6f8d16575253ad6f75f9e4cb115cbc4a50a188dd5"
    );
    assert_eq!(
        v["facts"]["amount"],
        json!({"minor":"24400000","currency":"RUB"})
    );
    Ok(id.into())
}
