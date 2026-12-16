//! Idempotent `PENDING_VALUATION -> POSTED` transition and conflict tests on SQLite3MC.
use super::{
    Error, ORG, REGION, RUB, custody, prepare_catering_region, prepare_release, seed_with_archives,
    shift,
};
use aifina_core::{CommandReceiptId, Money, SessionId, TenantCtx};
use aifina_ports::{CommandEnvelope, CommandReceipt};
use aifina_store_sqlite::{
    adapters::{
        catering::{Admission, INVENTORY, KITCHEN, SHIFT, STATUS, VALUATE, local_write},
        coa, journal, settlement, tax,
    },
    local_vault_cas_adapter::LocalVaultCasAdapter,
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
};
use serde_json::{Value, json};

#[tokio::test]
async fn pending_valuation_to_posted_idempotent_and_conflict() -> Result<(), Error> {
    let dir = tempfile::tempdir()?;
    let host = SqliteLifecycleHost::open(
        dir.path().join("calendar_val.db"),
        &[7; 32].into(),
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?;
    let cas = LocalVaultCasAdapter::new(dir.path().join("cas"), [8; 32].into())?;
    let ctx: TenantCtx = serde_json::from_value(json!({
        "tenantId": "ten_01J00000000000000000000001", "orgId": ORG,
        "actorId": "usr_01J00000000000000000000001", "actorKind": "service",
        "sessionId": SessionId::generate(), "activeRoleId": "chief_accountant",
        "policyEpoch": 1, "staffEpoch": 1, "correlationId": CommandReceiptId::generate(),
        "readSensitive": true, "visibleDirectionIds": "*"
    }))?;
    let base = prepare_release("2026.10.0", vec![])?;
    let (manifest, _) = base.parse()?;
    let overlay = prepare_catering_region(
        &manifest,
        REGION,
        2025,
        Money::new(6000000, RUB)?,
        "published",
    )?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    for t in aifina_schema_gen::baseline_table_specs() {
        db.execute_batch(&aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(&t)?)?;
    }
    tax::migrate(db)?;
    db.execute_batch(include_str!(
        "../../../aifina-api/tests/fixtures/sibling/identities.sql"
    ))?;
    coa::apply_coa_dimensions_migration(db)?;
    journal::apply_journal_migration(db)?;
    settlement::apply_settlement_migration(db)?;
    seed_with_archives(db, &base, &overlay, "6000000")?;
    db.execute_batch("WITH extra(code,idx) AS (VALUES ('90.02.1',901),('91.02',902)), books(book,off) AS (VALUES ('RSBU',0),('MGMT',10)) INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on) SELECT 'org_01J00000000000000000000001','acc_'||printf('%026d',idx+off),1,code,book,'active_passive','RUB','2025-01-01' FROM extra,books; INSERT INTO fin_account_version(org_id,id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at,is_tax_tracked_nu) SELECT org_id,'acv_'||substr(id,5),1,id,code,'balance',kind,1,'{}','/','2025-01-01',1,book_scope='RSBU' FROM fin_account WHERE code IN ('90.02.1','91.02');")?;
    tx.commit()?;
    let dispatch = async |key: &'static str,
                          idem: &str,
                          payload: Value|
           -> Result<CommandReceipt, aifina_core::ProblemDetails> {
        let mut c = ctx.clone();
        c.correlation_id = CommandReceiptId::generate();
        let adm = Admission::verify(&c, "pos".into(), key, &payload, &cas).await?;
        let unavail = |e: aifina_store_sqlite::standalone_db_opener::SqliteOpenError| {
            aifina_core::ProblemDetails::from_code("aifina.store.unavailable", e.to_string())
        };
        let tx = host.begin_immediate_write().await.map_err(unavail)?;
        let env = CommandEnvelope {
            command_key: key.into(),
            idempotency_key: idem.into(),
            payload,
        };
        let receipt = local_write(&tx, &c, &env, &adm, 1_800_000_000_000)?;
        tx.commit().map_err(unavail)?;
        Ok(receipt)
    };
    let expect_conflict = async |idem: &str, payload: Value| -> Result<(), Error> {
        let err = dispatch(VALUATE, idem, payload)
            .await
            .err()
            .ok_or(format!("expected 409 for {idem}"))?;
        assert_eq!(
            (err.status, err.code.as_str()),
            (409, "aifina.idempotency.fingerprint_mismatch")
        );
        Ok(())
    };
    let doc_status = async |ext_ref: &str| -> Result<(Option<String>, Option<String>, i64), Error> {
        let tx = host.begin_immediate_write().await?;
        let st = tax::query(
            tx.conn()?,
            &ctx,
            STATUS,
            &json!({"externalDocRef": ext_ref}),
            1_800_000_000_000,
        )?;
        let seals: i64 = tx
            .conn()?
            .query_row("SELECT count(*) FROM fin_entry_seal", [], |r| r.get(0))?;
        Ok((
            st.data["status"].as_str().map(str::to_owned),
            st.data["journalId"].as_str().map(str::to_owned),
            seals,
        ))
    };
    let s = dispatch(SHIFT, "shift-1", custody(&cas, &ctx.org_id, shift()).await?).await?;
    let part_id = s.data["parts"][0]["reportId"].as_str().ok_or("part")?;
    let lines = json!([{"itemId":"cst_00000000000000000000000002","qtyMicro":"1000000"}]);
    let kdoc = custody(&cas, &ctx.org_id, json!({"schema":"resto.kitchen_consumption.v1","economicDate":"2026-06-14","shiftPartId":part_id,"externalDocRef":"issue-cal","warehouseId":"cst_00000000000000000000000001","lines":lines})).await?;
    let pending = dispatch(KITCHEN, "k-1", kdoc.clone()).await?;
    assert_eq!(
        (pending.status_code, pending.data["status"].as_str()),
        (202, Some("PENDING_VALUATION"))
    );
    let val = json!({"schema":"resto.stock_valuation.v1","externalDocRef":"issue-cal","eventKind":"resto.kitchen_consumption.v1","originalDocRef":kdoc["originalDocRef"],"lines":lines,"valuationRef":"mov_cal_1","cost":{"minor":"12500","currency":"RUB"},"purchased":false});
    let mut bad = val.clone();
    bad["lines"] = json!([{"itemId":"cst_00000000000000000000000002","qtyMicro":"2000000"}]);
    expect_conflict("v-bad-lines", bad).await?;
    let posted = dispatch(VALUATE, "v-1", val.clone()).await?;
    assert_eq!(
        (
            posted.status_code,
            posted.idempotency_replayed,
            posted.data["status"].as_str()
        ),
        (200, false, Some("POSTED"))
    );
    let jid = posted.data["journalId"]
        .as_str()
        .ok_or("journalId")?
        .to_owned();
    for idem in ["v-1", "v-2"] {
        let r = dispatch(VALUATE, idem, val.clone()).await?;
        assert_eq!(
            (r.idempotency_replayed, r.data["journalId"].as_str()),
            (true, Some(jid.as_str()))
        );
    }
    let mut bad_sum = val.clone();
    bad_sum["cost"] = json!({"minor":"12501","currency":"RUB"});
    expect_conflict("v-sum", bad_sum).await?;
    let mut bad_cat = val;
    bad_cat["purchased"] = json!(true);
    expect_conflict("v-cat", bad_cat).await?;
    let idoc = custody(&cas, &ctx.org_id, json!({"schema":"resto.inventory_sheet.finalized.v1","economicDate":"2026-06-14","shiftPartId":part_id,"externalDocRef":"inv-cal","warehouseId":"cst_00000000000000000000000001","fairValue":{"minor":"80000","currency":"RUB"},"period":"2026-06","custodian":"chef","comparisonGroup":"fruit","lines":[{"itemId":"cst_00000000000000000000000002","qtyMicro":"0"}]})).await?;
    let inv_orig = idoc["originalDocRef"].clone();
    assert_eq!(dispatch(INVENTORY, "inv-1", idoc).await?.status_code, 202);
    let (_, _, seals_before) = doc_status("inv-cal").await?;
    let ival = json!({"schema":"resto.stock_valuation.v1","externalDocRef":"inv-cal","eventKind":"resto.inventory_sheet.finalized.v1","originalDocRef":inv_orig,"valuationRef":"inv-ledger-1","shortage":{"minor":"105000","currency":"RUB"},"normBasis":{"minor":"25000","currency":"RUB"},"norm":"documented_allowance","employeeLiable":false,"shortageGroup":["2026-06","chef","fruit"],"fairValue":{"minor":"80000","currency":"RUB"},"period":"2026-06","custodian":"chef","comparisonGroup":"fruit"});
    let mut bad_surplus = ival.clone();
    bad_surplus["fairValue"] = json!({"minor":"80001","currency":"RUB"});
    expect_conflict("iv-surplus", bad_surplus).await?;
    let mut bad_group = ival.clone();
    bad_group["comparisonGroup"] = json!("veg");
    expect_conflict("iv-group", bad_group).await?;
    assert_eq!(
        doc_status("inv-cal").await?,
        (Some("PENDING_VALUATION".into()), None, seals_before)
    );
    let iposted = dispatch(VALUATE, "iv-1", ival.clone()).await?;
    let ijid = iposted.data["journalId"]
        .as_str()
        .ok_or("inv journalId")?
        .to_owned();
    assert_eq!(
        dispatch(VALUATE, "iv-2", ival.clone()).await?.data["journalId"],
        ijid
    );
    let mut ival_minimal = ival.clone();
    for k in ["fairValue", "period", "custodian", "comparisonGroup"] {
        ival_minimal.as_object_mut().ok_or("obj")?.remove(k);
    }
    assert_eq!(
        dispatch(VALUATE, "iv-min", ival_minimal).await?.data["journalId"],
        ijid
    );
    let mut ibad = ival.clone();
    ibad["shortage"] = json!({"minor":"105001","currency":"RUB"});
    expect_conflict("iv-bad", ibad).await?;
    let mut bad_nu = ival;
    bad_nu["normBasis"] = json!({"minor":"25001","currency":"RUB"});
    expect_conflict("iv-nu", bad_nu).await?;
    for (ext, exp) in [("issue-cal", jid.as_str()), ("inv-cal", ijid.as_str())] {
        let (st, j, _) = doc_status(ext).await?;
        assert_eq!((st.as_deref(), j.as_deref()), (Some("POSTED"), Some(exp)));
    }
    let tx = host.begin_immediate_write().await?;
    let amounts: (i64, i64, i64, i64, i64) = tx.conn()?.query_row(
        include_str!("../../src/adapters/catering/fixtures/inventory.sql"),
        [ijid.as_str()],
        |r| r.try_into(),
    )?;
    assert_eq!(amounts, (80000, 0, 25000, 25000, 0));
    Ok(())
}
