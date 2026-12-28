//! Register snapshots and the predecessor without a system timestamp on charges.
use super::*;
use aifina_core::OrgId;
use aifina_schema_gen::{DualDbDdlCompiler, asset_tables};

/// Stable business identity for serial and concurrent histories.
pub const ASSET: &str = "ast_01J00000000000000000000187";
/// Opening estimate and immutable charge reference.
pub const FIRST: &str = "rev_01J00000000000000000000187";
pub(super) const DOC: &str = "doc_01J00000000000000000000187";
const LINE: &str = "lin_01J00000000000000000000187";

/// Install the earlier charge table in an empty register, before inserting any history.
pub fn predecessor(pg: bool) -> Res<String> {
    let mut entry = asset_tables::tables()
        .into_iter()
        .find(|t| t.name == "fa_depreciation_entry")
        .ok_or("entry spec")?;
    entry.columns.retain(|c| c.name != "recorded_at");
    let ddl = if pg {
        DualDbDdlCompiler::compile_pg19(&entry)?
    } else {
        DualDbDdlCompiler::compile_sqlite_strict(&entry)?
    };
    Ok(format!("DROP TABLE fa_depreciation_entry;\n{ddl}"))
}

/// Parent key order matters even where two constraints reference the same table.
pub const PARENTS: &[&str] = &[
    "cip_cost_item_08:org_id,asset_id>fa_asset:org_id,id",
    "fa_asset:org_id>core_organization:id",
    "fa_asset_revision:org_id,asset_id,superseded_by_id>fa_asset_revision:org_id,asset_id,id",
    "fa_asset_revision:org_id,asset_id>fa_asset:org_id,id",
    "fa_asset_revision:org_id,superseded_by_id>fa_asset_revision:org_id,id",
    "fa_depreciation_entry:org_id,asset_id,revision_id>fa_asset_revision:org_id,asset_id,id",
    "fa_nu_nonlinear_pool:org_id>core_organization:id",
];

/// SQL for the prior immutable month and its capital source.
pub fn history(org: &OrgId) -> String {
    format!("INSERT INTO fa_asset(org_id,id,asset_class,currency_code) VALUES('{org}','{ASSET}','FIXED','RUB');
 INSERT INTO fa_asset_revision(org_id,id,asset_id,valid_from,recorded_at,opening_minor,salvage_minor,life_months,method,
 nu_start,nu_basis_minor,nu_life_months,nu_amort_bonus_bps)
 VALUES('{org}','{FIRST}','{ASSET}','2026-02-01',1000,120000,0,6,'LINEAR','2026-02-01',120000,6,0);
 INSERT INTO fa_depreciation_entry(org_id,id,asset_id,revision_id,period_end,bu_minor,nu_minor,closing_nbv_minor,closing_nu_minor)
 VALUES('{org}','dep_01J00000000000000000000187','{ASSET}','{FIRST}','2026-02-28',20000,20000,100000,100000);
 INSERT INTO doc_header(id,org_id,created_at,doc_type,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,draft_revision)
 VALUES('{DOC}','{org}',1000,'vat_purchase_22',1000,'2026-02-01','DRAFT','RUB',120000,26400,'manual','{{}}',1);
 INSERT INTO doc_primary_header(org_id,id,primary_kind,economic_date,doc_signed_on,accepted_on,currency_code,minor_exponent,net_minor,vat_minor,gross_minor)
 VALUES('{org}','{DOC}','UPD_503','2026-02-01','2026-02-01','2026-02-01','RUB',2,120000,26400,146400);
 INSERT INTO doc_primary_line(org_id,id,document_id,line_no,qty_scaled_11,price_scaled_11,rate_num,rate_den,rounding_mode,net_minor,vat_minor,gross_minor)
 VALUES('{org}','{LINE}','{DOC}',1,'100000000000','120000000000000',22,100,'HALF_UP',120000,26400,146400);
 UPDATE doc_header SET status='POSTED',number='CAPEX',posted_at=1000,posted_by='operator' WHERE org_id='{org}' AND id='{DOC}';
 INSERT INTO cip_cost_item_08(org_id,id,asset_id,cost_date,account_code,cost_minor,no_partial_split)
 VALUES('{org}','{LINE}','{ASSET}','2026-02-01','08.04',120000,TRUE);")
}

/// Deterministic identity and complete pre-upgrade charge contents.
pub const PRIOR: &str = "SELECT id||'|'||asset_id||'|'||revision_id||'|'||period_end||'|'||bu_minor||'|'||nu_minor||'|'||closing_nbv_minor||'|'||closing_nu_minor
 FROM fa_depreciation_entry WHERE org_id=$1 AND period_end='2026-02-28'";

/// Original business interval and valuation, excluding its later supersession markers.
pub const ORIGINAL: &str = "SELECT id||'|'||asset_id||'|'||valid_from||'|'||coalesce(valid_to,'open')||'|'||recorded_at
 ||'|'||opening_minor||'|'||salvage_minor||'|'||life_months||'|'||method||'|'||nu_start||'|'||nu_basis_minor
 ||'|'||nu_life_months||'|'||nu_amort_bonus_bps FROM fa_asset_revision
 WHERE org_id=$1 AND id='rev_01J00000000000000000000187'";

/// Boundary probes run in rolled-back transactions against the active February interval.
pub fn intervals(org: &OrgId) -> Vec<(String, &'static str)> {
    let cases = [
        ("2026-01-01", "'2026-02-01'", "adjacent"),
        ("2026-01-01", "'2026-01-01'", "invalid"),
        ("2026-01-02", "'2026-01-01'", "invalid"),
        ("2026-02-01", "'2026-02-02'", "overlap"),
        ("2026-01-01", "'2026-02-02'", "overlap"),
        ("2026-01-01", "NULL", "overlap"),
        ("2026-03-01", "NULL", "overlap"),
    ];
    cases.into_iter().map(|(start,end,kind)| {
        let sql = format!("INSERT INTO fa_asset_revision(org_id,id,asset_id,valid_from,valid_to,recorded_at,opening_minor,salvage_minor,life_months,method,
 nu_start,nu_basis_minor,nu_life_months,nu_amort_bonus_bps)
 VALUES('{org}','rev_01J00000000000000000000188','{ASSET}','{start}',{end},1100,120000,0,6,'LINEAR','2026-01-01',120000,6,0)");
        (sql, kind)
    }).collect()
}

/// Failed attempts must preserve both temporal axes, posting IDs and all side effects.
pub async fn checkpoint(h: &impl Host) -> Res<(String, Vec<String>)> {
    let mut data = Vec::new();
    for sql in [
        "SELECT id||'|'||currency_code||'|'||asset_class||'|'||coalesce(disposed_on,'')
         FROM fa_asset WHERE org_id=$1 ORDER BY id",
        "SELECT id||'|'||asset_id||'|'||valid_from||'|'||coalesce(valid_to,'')||'|'||recorded_at
         ||'|'||coalesce(superseded_by_id,'')||'|'||coalesce(superseded_at,0)||'|'||opening_minor
         ||'|'||salvage_minor||'|'||life_months||'|'||method||'|'||nu_start||'|'||nu_basis_minor
         ||'|'||nu_life_months||'|'||nu_amort_bonus_bps FROM fa_asset_revision WHERE org_id=$1 ORDER BY id",
        "SELECT id||'|'||asset_id||'|'||revision_id||'|'||period_end||'|'||bu_minor||'|'||nu_minor
         ||'|'||closing_nbv_minor||'|'||closing_nu_minor||'|'||coalesce(recorded_at,0)
         FROM fa_depreciation_entry WHERE org_id=$1 ORDER BY id",
        "SELECT id||'|'||status||'|'||input_fingerprint FROM fin_month_close_run WHERE org_id=$1 ORDER BY id",
        "SELECT id||'|'||entry_id||'|'||side||'|'||base_amount_minor||'|'||nu_amount_minor||'|'||account_version_id
         FROM fin_journal_line WHERE org_id=$1 ORDER BY id",
        "SELECT entry_id||'|'||sealed_at||'|'||sealed_by FROM fin_entry_seal WHERE org_id=$1 ORDER BY entry_id",
        "SELECT event_id||'|'||payload_jcs FROM sys_outbox WHERE org_id=$1 ORDER BY event_id",
        "SELECT id FROM ru_vat_purchase_book WHERE org_id=$1 ORDER BY id",
        "SELECT id FROM ru_vat_invoice WHERE org_id=$1 ORDER BY id",
    ] {
        data.push(h.rows(sql).await?);
    }
    // The HTTP adapter also persists released TX1 claims for rejected commands.
    let keys = h
        .rows("SELECT idempotency_key FROM cmd_receipt WHERE org_id=$1 ORDER BY idempotency_key")
        .await?;
    Ok((jcs_sha256_hex(&data)?, keys))
}

/// A caller cannot turn off the stored capital-cost restriction by declaring ordinary goods.
pub(super) fn half_claim(unit: &str) -> Call {
    Call::new(
        "ru.vat.purchase_book.claim",
        "half-input",
        json!({
            "filingUnitId":unit,"newInvoice":{"sourceDocId":DOC,"invoiceKind":"SHIPMENT_UPD1","number":"CAPEX",
            "sellerPartyId":crate::vat_scenario::fixtures::SELLER_PARTY,"noPartialSplit":false},
            "originKind":"STANDARD_PURCHASE","titleTransferDate":"2026-02-01","physicalReceiptDate":"2026-02-01",
            "sfReceivedAtMs":1774915200000_i64,"orgTzOffsetMinutes":0,"targetVatPeriod":"2026-Q1",
            "targetSheetKind":"main","claimDate":"2026-03-31","claimVat":rub_json(13200),"kvoCode":"01"}),
    )
}

/// Seed only the signed pack trust root, seller and jurisdiction from the VAT fixture.
pub fn vat_seed(org: &OrgId, release: &crate::tax_bundle::Release, pg: bool) -> Res<String> {
    let sql = crate::vat_scenario::fixtures::seed_ru_vat_sql(org, release, pg)?;
    Ok(sql
        .split_inclusive(';')
        .filter(|s| {
            s.contains("UPDATE core_organization")
                || s.contains("INSERT INTO regc_package")
                || s.contains("INSERT INTO ref_currency")
                || s.contains("INSERT INTO tax_jurisdiction")
                || s.contains("INSERT INTO party_party")
                    && s.contains(crate::vat_scenario::fixtures::SELLER_PARTY)
        })
        .collect())
}

/// Transfer the disposed carrying values to expense in the next simulated close.
/// Disposal emits the source event. The separate journal command realizes the
/// 8,000 temporary difference and the close must release the 2,000 liability.
pub(super) async fn recognize_exit(h: &impl Host, memo: &Value) -> Res {
    let mut accounts = std::collections::BTreeMap::new();
    for (book, code) in [
        ("RSBU", "91.02"),
        ("RSBU", "01.01"),
        ("MGMT", "M.OPEX"),
        ("MGMT", "M.FA"),
    ] {
        let v = h
            .get(
                "coa.account.as_of",
                json!({"code":code,"bookScope":book,
            "slice":{"validOn":"2026-12-15","knownAtMs":4_000_000_000_000_i64}}),
            )
            .await?;
        accounts.insert(code, v["id"].as_str().ok_or(code)?.to_owned());
    }
    let slots = &memo["entries"][0]["lines"][1]["leg"]["hotSlots"];
    let mut expense = crate::month_close_fixtures::primary_memo_payload(
        &accounts,
        "2026-12-15",
        "2026-Q4",
        slots["directionId"].as_str().ok_or("direction")?,
        slots["articleId"].as_str().ok_or("article")?,
        "",
        "",
        "91.02",
        "01.01",
        "M.OPEX",
        "M.FA",
        88_000,
        80_000,
        Some("TEMP_CARRYING_DIFF"),
    );
    success(
        h.send(Call::new(
            "org.identity.register",
            "exit-asset",
            json!({
                "id":"lnk_01J00000000000000000000187","externalSystem":"EXT_CRM",
                "entityKind":"FA_ASSET","externalId":"CAPEX","internalId":ASSET,"validFrom":1000
            }),
        ))
        .await,
    )?;
    let dims = json!({"dimTypeCode":"FA_ASSET","targetUlid":ASSET});
    success(
        h.send(Call::new(
            "coa.dimension_set.intern",
            "exit-dims",
            json!({"dimensions":[dims]}),
        ))
        .await,
    )?;
    let sets = h.get("coa.dimension_set.by_target", dims).await?;
    let set = sets[0].as_str().ok_or("asset dimension set")?;
    for entry in expense["entries"].as_array_mut().ok_or("entries")? {
        let leg = &mut entry["lines"][1]["leg"];
        leg["hotSlots"] = json!({});
        leg["extraDims"] = json!({"FA_ASSET":ASSET});
        entry["lines"][1]["dimensionSetId"] = json!(set);
        entry["lines"][1]["nuAmount"] = rub_json(0);
    }
    success(
        h.send(Call::new(
            "ledger.post_manual_memo",
            "exit-expense",
            expense,
        ))
        .await,
    )?;
    Ok(())
}
