//! Quarter close against the real SQLite repository and signed country component.
use super::transaction::Transaction;
use crate::engines::usn::command;
use aifina_core::*;
use aifina_ledger::{
    domain::{coa::BookScope, month_close::CloseRunStatus},
    ports::month_close::{MonthCloseRepository, MonthCloseRunRecord},
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use aifina_tax_host::CountryPackHost;
use aifina_testkit::{usn_scenario, vat_scenario::fixtures};

#[tokio::test]
async fn asset_wiring_smoke_paid_quarters() -> Result<(), Box<dyn std::error::Error>> {
    let org = OrgId::generate();
    let ctx = TenantCtx {
        tenant_id: TenantId::generate(),
        org_id: org.clone(),
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        active_role_id: "standalone_owner".into(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        correlation_id: CommandReceiptId::generate(),
        policy_epoch: 1,
        staff_epoch: 1,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let conn = Connection::open_in_memory()?;
    conn.execute_batch("PRAGMA foreign_keys=ON; BEGIN IMMEDIATE;")?;
    for table in aifina_schema_gen::baseline_table_specs() {
        conn.execute_batch(&aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(
            &table,
        )?)?;
    }
    crate::adapters::journal::apply_journal_migration(&conn)?;
    crate::adapters::settlement::apply_settlement_migration(&conn)?;
    let now = jiff::Timestamp::now();
    let rel = fixtures::build_ru_vat_release(now.as_second())?;
    conn.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",params![org.as_str(),ctx.tenant_id.as_str()])?;
    conn.execute_batch(&fixtures::seed_ru_vat_sql(&org, &rel, false)?)?;
    crate::licensing::apply_sqlite_licensing_migrations(&conn).map_err(|e| e.detail)?;
    let signing = aifina_testkit::license::test_signing_key();
    let mut keys = aifina_licensing::TrustedKeyRing::empty();
    keys.insert("axioma-lic-ed25519-2026-q4", signing.verifying_key());
    let store = crate::licensing::SqliteEntitlementStore::try_new(
        crate::licensing::SqliteLicensingConfig {
            verifying_keys: keys,
            custom_schema_json: None,
            local_instance_id: None,
            local_hw_traits: None,
        },
    )
    .map_err(|e| e.detail)?;
    let signed: Value = serde_json::from_str(&aifina_testkit::license::signed_license(&signing)?)?;
    store
        .activate_axlic_on_conn(
            &conn,
            &ctx,
            &canonicalize_jcs_string(&signed["envelope"])?,
            now.as_second(),
        )
        .map_err(|e| format!("{e:?}"))?;
    let (seed, _) = usn_scenario::seed(&org)?;
    conn.execute_batch(&seed.replace("GOODS_RESALE", "FA_QUARTERLY_SHARE"))?;
    let now = jiff::Timestamp::now();
    let call = async |key: &str, body: Value| -> Result<Value, Box<dyn std::error::Error>> {
        let raw = command(
            &mut Transaction(&conn),
            &CountryPackHost,
            &ctx,
            key,
            &canonicalize_jcs_string(&body)?,
            &format!(
                "{key}-{}",
                body.get("sourceDocId")
                    .or_else(|| body.get("sourceLineId"))
                    .unwrap_or(&Value::Null)
            ),
            now.as_millisecond(),
        )
        .await
        .map_err(|e| format!("{key}: {}", e.detail))?;
        Ok(serde_json::from_str(&raw)?)
    };
    call("tax.install_pack", rel.request).await?;
    let fu=call("tax.provision_filing_unit",json!({"packCode":"pack.ru.vat.2026","preset":"ru_usn_vat_5","period":"2026-Q1","start":"2026-02-01","end":"2026-03-31"})).await?;
    let unit = fu["aggregateId"].as_str().ok_or("missing filing unit")?;
    for (q, start, end) in [
        ("Q2", "04-01", "06-30"),
        ("Q3", "07-01", "09-30"),
        ("Q4", "10-01", "12-31"),
    ] {
        conn.execute("INSERT INTO tax_period_lock(org_id,id,filing_unit_id,reporting_period,period_start,period_end,lock_status,pack_sha256,rule_snapshot_hash) SELECT org_id,?1,filing_unit_id,?2,?3,?4,'OPEN',pack_sha256,rule_snapshot_hash FROM tax_period_lock WHERE org_id=?5 AND filing_unit_id=?6 AND reporting_period='2026-Q1'",params![TaxId::generate().as_str(),format!("2026-{q}"),format!("2026-{start}"),format!("2026-{end}"),org.as_str(),unit])?;
    }
    let asset = AssetId::generate();
    let zero = json!({"minor":"0","currency":"RUB"});
    for kind in ["RECEIPT", "SUPPLIER_PAY"] {
        let (doc,line,entry):(String,String,String)=conn.query_row("SELECT d.id,l.id,j.id FROM doc_header d JOIN doc_line l ON l.org_id=d.org_id AND l.document_id=d.id JOIN fin_journal_entry j ON j.org_id=d.org_id AND j.document_id=d.id WHERE d.org_id=?1 AND d.doc_type=?2 AND j.book_code='RSBU'",params![org.as_str(),kind],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
        if kind == "RECEIPT" {
            for code in ["01", "08.04"] {
                let acc = AccountId::generate();
                conn.execute("INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on) VALUES(?1,?2,1,?3,'SHARED','active','RUB','2026-01-01')",params![org.as_str(),acc.as_str(),code])?;
                conn.execute("INSERT INTO fin_account_version(org_id,id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at) VALUES(?1,?2,1,?3,?4,'balance','active',TRUE,'{}','/','2026-01-01',1)",params![org.as_str(),PrefixedUlid::generate("acv")?.as_str(),acc.as_str(),code])?;
            }
            let payload = json!({"assetId":asset,"sourceLineIds":[line],"assetClass":"FIXED","effectiveOn":"2026-05-01","estimate":{"salvage":zero,"lifeMonths":40,"method":"LINEAR"},"lowValueLimit":zero,"nuLifeMonths":40,"nuAmortBonusBps":0});
            aifina_assets::adapters::sql::command(
                &mut Transaction(&conn),
                &ctx,
                "assets.commission",
                &canonicalize_jcs_string(&payload)?,
                now.as_millisecond(),
            )
            .await
            .map_err(|e| e.detail)?;
        }
        let event = call("tax.commit", json!({"filingUnitId":unit,"sourceDocId":doc})).await?;
        call("tax.usn.record_lot_event",json!({"filingUnitId":unit,"sourceEntryId":entry,"sourceLineId":line,"taxEventId":event["aggregateId"]})).await?;
    }
    let mut repo = crate::adapters::settlement::SqliteSettlementRepository::new(
        &conn,
        &ctx,
        now.as_millisecond(),
        String::new(),
        "quarter-close",
    );
    assert!(
        repo.lock_and_load_active_close_run(BookScope::Rsbu, "2026-06")
            .await
            .map_err(|e| e.detail)?
            .is_none()
    );
    let charges_before_admit: i64 = conn.query_row(
        "SELECT count(*) FROM fa_depreciation_entry WHERE org_id=?1 AND asset_id=?2",
        params![org.as_str(), asset.as_str()],
        |r| r.get(0),
    )?;
    assert_eq!(charges_before_admit, 0);
    let shares_before_admit: i64 = conn.query_row(
        "SELECT count(*) FROM ru_usn_kudir_entry WHERE org_id=?1 AND entry_category='FA_QUARTERLY_SHARE'",
        params![org.as_str()],
        |r| r.get(0),
    )?;
    assert_eq!(shares_before_admit, 0);
    for (idx, month) in ["2026-06", "2026-09", "2026-12", "2026-12"]
        .into_iter()
        .enumerate()
    {
        repo.admit_close_run(&MonthCloseRunRecord {
            id: PrefixedUlid::generate("mcr")?,
            book_code: BookScope::Rsbu,
            posting_period: month.to_owned(),
            is_year_reformation: false,
            license_admission_epoch: 1,
            input_fingerprint: format!("{:064x}", idx + 1),
            superseded_run_id: None,
            precheck_36_report_jcs: "{}".to_owned(),
            pbu18_rounded_terms_count: 0,
            pbu18_identity_residual_minor: 0,
            status: CloseRunStatus::Running,
            started_at: now.as_millisecond(),
            completed_at: None,
        })
        .await
        .map_err(|e| e.detail)?;
    }
    let charges: i64 = conn.query_row(
        "SELECT count(*) FROM fa_depreciation_entry WHERE org_id=?1 AND asset_id=?2",
        params![org.as_str(), asset.as_str()],
        |r| r.get(0),
    )?;
    assert_eq!(charges, 3);
    let shares=conn.prepare("SELECT expense_gr5_minor FROM ru_usn_kudir_entry WHERE org_id=?1 AND entry_category='FA_QUARTERLY_SHARE' ORDER BY operation_date")?.query_map([org.as_str()],|r|r.get::<_,i64>(0))?.collect::<Result<Vec<_>,_>>()?;
    assert_eq!(shares, [2_033_334, 2_033_333, 2_033_333]);
    assert_eq!(shares.iter().sum::<i64>(), 6_100_000);
    conn.execute_batch("COMMIT")?;
    Ok(())
}
