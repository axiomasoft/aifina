use super::{fixtures::*, *};
use crate::{
    adapters::{coa, journal, settlement, tax},
    local_vault_cas_adapter::LocalVaultCasAdapter,
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
};
#[tokio::test]
async fn kitchen_custody_and_inventory() -> std::result::Result<(), Error> {
    let dir = tempfile::tempdir()?;
    let host = SqliteLifecycleHost::open(
        dir.path().join("local.db"),
        &[7; 32].into(),
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?;
    let cas = LocalVaultCasAdapter::new(dir.path(), [8; 32].into())?;
    let ctx: TenantCtx = serde_json::from_value(
        json!({"tenantId":"ten_01J00000000000000000000001","orgId":ORG,"actorId":"usr_01J00000000000000000000001","actorKind":"service","sessionId":aifina_core::SessionId::generate(),"activeRoleId":"chief_accountant","policyEpoch":1,"staffEpoch":1,"correlationId":aifina_core::CommandReceiptId::generate(),"readSensitive":true,"visibleDirectionIds":"*"}),
    )?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    for t in aifina_schema_gen::baseline_table_specs() {
        db.execute_batch(&aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(&t)?)?;
    }
    tax::migrate(db)?;
    db.execute_batch(include_str!(
        "../../../../aifina-api/tests/fixtures/sibling/identities.sql"
    ))?;
    coa::apply_coa_dimensions_migration(db)?;
    journal::apply_journal_migration(db)?;
    settlement::apply_settlement_migration(db)?;
    seed(db, "6000000")?;
    tx.commit()?;
    let run = async |key, v: Value| -> std::result::Result<CommandReceipt, Error> {
        let mut ctx = ctx.clone();
        ctx.correlation_id = aifina_core::CommandReceiptId::generate();
        let a = Admission::verify(&ctx, "pos".into(), key, &v, &cas).await?;
        let tx = host.begin_immediate_write().await?;
        let cmd = CommandEnvelope {
            command_key: key.into(),
            idempotency_key: ctx.correlation_id.to_string(),
            payload: v,
        };
        let r = local_write(&tx, &ctx, &cmd, &a, 1800000000000)?;
        tx.commit()?;
        Ok(r)
    };
    let r = run(SHIFT, custody(&cas, &ctx.org_id, shift()).await?).await?;
    let mut doc = json!({"schema":"resto.kitchen_consumption.v1","economicDate":"2026-06-14","shiftPartId":r.data["parts"][0]["reportId"],"externalDocRef":"issue","warehouseId":"cst_00000000000000000000000001","lines":[{"itemId":"cst_00000000000000000000000002","qtyMicro":"1000000"}]});
    let zero_kitchen = json!({"schema":"resto.kitchen_consumption.v1","economicDate":"2026-06-14","shiftPartId":r.data["parts"][0]["reportId"],"externalDocRef":"issue-zero","warehouseId":"cst_00000000000000000000000001","lines":[{"itemId":"cst_00000000000000000000000002","qtyMicro":"0"}]});
    assert!(
        run(KITCHEN, custody(&cas, &ctx.org_id, zero_kitchen).await?)
            .await
            .is_err()
    );
    let foreign = custody(&cas, &aifina_core::OrgId::generate(), doc.clone()).await?;
    assert!(run(KITCHEN, foreign).await.is_err());
    let valid = custody(&cas, &ctx.org_id, doc.clone()).await?;
    assert_eq!(run(KITCHEN, valid.clone()).await?.status_code, 202);
    let digest = field(&valid, "originalDocRef")?.trim_start_matches("vault://sha256/");
    std::fs::write(cas.encrypted_blob_path(&ctx.org_id, digest), b"damaged")?;
    assert!(run(KITCHEN, valid).await.is_err());
    doc["schema"] = json!("resto.inventory_sheet.finalized.v1");
    doc["fairValue"] = json!({"minor":"80000","currency":"RUB"});
    doc["lines"] = json!([{"itemId":"cst_00000000000000000000000002","qtyMicro":"1000000"},{"itemId":"cst_00000000000000000000000002","qtyMicro":"0"}]);
    for (k, v) in [
        ("period", "2026-06"),
        ("custodian", "chef"),
        ("comparisonGroup", "fruit"),
        ("externalDocRef", "count"),
    ] {
        doc[k] = json!(v)
    }
    let sheet = custody(&cas, &ctx.org_id, doc.clone()).await?;
    let mut neg_doc = doc;
    neg_doc["externalDocRef"] = json!("count-neg");
    neg_doc["lines"] = json!([{"itemId":"cst_00000000000000000000000002","qtyMicro":"-1"}]);
    assert!(
        run(INVENTORY, custody(&cas, &ctx.org_id, neg_doc).await?)
            .await
            .is_err()
    );
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let pending:i64=db.query_row("SELECT count(*) FROM resto_kitchen_consumption_doc WHERE valuation_status='PENDING_VALUATION' AND cost_minor IS NULL AND journal_id IS NULL AND lines_jcs->0->>'qtyMicro'='1000000'",[],|r|r.get(0))?;
    assert_eq!(pending, 1);
    let val = json!({"shortage":{"minor":"105000","currency":"RUB"},"normBasis":{"minor":"25000","currency":"RUB"},"norm":"documented_allowance","employeeLiable":false,"shortageGroup":["2026-06","chef","fruit"],"valuationRef":"stock-ledger"});
    db.execute("INSERT INTO fin_statutory_policy_version(org_id,id,valid_from,recorded_at,policy_jcs) SELECT org_id,?1,'2026-06-14',2,json_set(policy_jcs,'$.catering.inventoryValuations',json_object(?2,json(?3))) FROM fin_statutory_policy_version WHERE org_id=?4",rusqlite::params![ExtensionId::generate().as_str(),field(&sheet,"originalDocRef")?,val.to_string(),ORG])?;
    tx.commit()?;
    let r = run(INVENTORY, sheet.clone()).await?;
    assert_eq!(
        run(INVENTORY, sheet).await?.cmd_receipt_id,
        r.cmd_receipt_id
    );
    let tx = host.begin_immediate_write().await?;
    let amounts: (i64, i64, i64, i64, i64) = tx.conn()?.query_row(
        include_str!("fixtures/inventory.sql"),
        [field(&r.data, "journalId")?],
        |r| r.try_into(),
    )?;
    assert_eq!(amounts, (80000, 0, 25000, 25000, 0));
    assert_eq!(
        tx.conn()?
            .query_row("SELECT count(*) FROM fin_posting_group", [], |r| r
                .get::<_, i64>(0))?,
        2
    );
    let st_missing = tax::query(
        tx.conn()?,
        &ctx,
        STATUS,
        &json!({"externalDocRef":"missing"}),
        1800000000000,
    );
    assert_eq!(st_missing.err().map(|p| p.status), Some(404));
    let st_pending = tax::query(
        tx.conn()?,
        &ctx,
        STATUS,
        &json!({"externalDocRef":"issue"}),
        1800000000000,
    )?;
    assert_eq!(st_pending.data["status"], "PENDING_VALUATION");
    assert!(st_pending.data["journalId"].is_null());
    let st_posted = tax::query(
        tx.conn()?,
        &ctx,
        STATUS,
        &json!({"externalDocRef":"count"}),
        1800000000000,
    )?;
    assert_eq!(st_posted.data["status"], "POSTED");
    assert_eq!(
        st_posted.data["cost"],
        json!({"minor":"105000","currency":"RUB"})
    );
    Ok(())
}
