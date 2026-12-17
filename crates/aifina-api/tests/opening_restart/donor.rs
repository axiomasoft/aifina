//! Reviewed cutover fixture shared by both production hosts.
use super::projection::Check;
use aifina_core::{OrgId, PrefixedUlid, canonicalize_jcs_string, jcs_sha256_hex};
use aifina_migration::posting::seven_subledgers_seeder::Subledger;
use aifina_testkit::{document_scenario::Call, vat_scenario::fixtures::*};
use serde_json::{Value, json};
use std::fmt::Write;

pub(super) const RUN: &str = "mig_01J00000000000000000000010";
const BATCH: &str = "imp_01J00000000000000000000011";
const INVOICE: &str = "tax_01J00000000000000000000012";
pub(super) fn money(n: i64) -> Value {
    json!({"currency":"RUB","minor":n.to_string()})
}

pub(super) fn seed(
    org: &OrgId,
    rel: &aifina_testkit::tax_bundle::Release,
    postgres: bool,
) -> Check<String> {
    let mut sql = seed_ru_vat_sql(org, rel, postgres)?;
    let presets: Value =
        serde_json::from_str(include_str!("../../../../packs/ru/desktop_onboarding.json"))?;
    let accounts = presets.get("accounts").ok_or("missing desktop accounts")?;
    let settings = canonicalize_jcs_string(&json!({"accounts":accounts}))?;
    writeln!(
        sql,
        "UPDATE core_organization SET settings='{}' WHERE id='{org}';",
        settings.replace('\'', "''")
    )?;
    let shipment = "'S-2026-1',1000,'2026-04-20'";
    assert_eq!(sql.matches(shipment).count(), 1);
    Ok(sql.replace(shipment, "'S-2026-1',1000,'2026-01-19'"))
}

pub(super) async fn provision(
    write: impl AsyncFn(Call) -> Result<(String, bool), String>,
    request: Value,
) -> Check<(String, String)> {
    for (tag, profile) in [
        (
            "statutory",
            include_str!("../../../../packs/ru/data/coa/rsbu_94n_baseline.jcs.json"),
        ),
        (
            "management",
            include_str!("../../../aifina-ledger/assets/coa/mgmt_baseline.jcs.json"),
        ),
    ] {
        write(Call::new(
            "coa.profile.bootstrap",
            tag,
            json!({"profileJcs":profile,"currency":"RUB","effectiveOn":"2024-01-01"}),
        ))
        .await?;
    }
    write(Call::new("tax.install_pack", "opening-release", request)).await?;
    let (unit,_)=write(Call::new("tax.provision_filing_unit","opening-unit",json!({
        "packCode":"pack.ru.vat.2026","preset":"ru_osno_vat_22","period":"2026-Q1","start":"2025-10-01","end":"2026-03-31"
    }))).await?;
    let (event, _) = write(Call::new(
        "tax.commit",
        "opening-advance",
        json!({"filingUnitId":unit,"sourceDocId":DOC_ADV_2025}),
    ))
    .await?;
    Ok((unit, event))
}

pub(super) fn shipment(unit: &str) -> Call {
    Call::new(
        "ru.vat.advance.clear",
        "shipment",
        json!({
            "filingUnitId":unit,"sourceDocId":DOC_SHP_2026,"buyerPartyId":BUYER_PARTY,"contractId":BUYER_CONTRACT,
            "shipmentSfNo":"SHIP-19","salesKvo":"01","advanceDeductionKvo":"22",
            "clearedAdvances":[{"advanceInvoiceId":INVOICE,"clearVat":money(2_000_000)}]
        }),
    )
}

pub(super) fn package(org: &OrgId, unit: &str, event: &str, pg: bool) -> Check<(String, Value)> {
    let event = aifina_core::TaxId::parse(event)?;
    let bytes = if pg { "decode('01','hex')" } else { "X'01'" };
    let hash = "a".repeat(64);
    let mut sql=format!("
        INSERT INTO ru_vat_invoice(id,org_id,tax_event_id,direction,invoice_kind,number,invoice_date,counterparty_id,currency_code,net_minor,vat_minor,gross_minor,created_at_ms)
        VALUES('{INVOICE}','{org}','{event}','ISSUED','ADVANCE_ASCHF','AV-15','2025-12-15','{BUYER_PARTY}','RUB',10000000,2000000,12000000,1);
        INSERT INTO cst_record(org_id,id,is_sandbox,entity_key,data_json,created_at,updated_at) VALUES
        ('{org}','whs_01J00000000000000000000013',FALSE,'warehouse','{{}}',1,1),
        ('{org}','itm_01J00000000000000000000014',FALSE,'item','{{}}',1,1);
        INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path) VALUES ('{org}','dir_01J00000000000000000000015',1,'Sales','Sales',TRUE,'/');
        INSERT INTO hr_pii_vault(org_id,id,subject_id,snils_hmac_sha256_hex,statutory_archive_ciphertext,updated_at)
        VALUES('{org}','vlt_01J00000000000000000000016','sub_01J00000000000000000000017','{hash}',{bytes},1);
        INSERT INTO hr_person(org_id,id,hr_pii_vault_id,snils_blind_idx,created_at) VALUES ('{org}','per_01J00000000000000000000018','vlt_01J00000000000000000000016','{hash}',1);
        INSERT INTO hr_employment(org_id,id,person_id,direction_id,employment_kind,hired_on,created_at)
        VALUES('{org}','emp_01J00000000000000000000019','per_01J00000000000000000000018','dir_01J00000000000000000000015','PRIMARY_TD','2025-01-01',1);");
    let status: std::collections::BTreeMap<_, _> =
        Subledger::ALL.map(|s| (s.role(), "EXTRACTED")).into();
    let profile = canonicalize_jcs_string(&(
        "ACCOUNTING_SINGLE",
        json!({"configuration":"BP 3.0"}),
        status,
    ))?;
    writeln!(
        sql,
        "INSERT INTO imp_batch(id,org_id,created_at,source,status,total_rows,donor_profile_jcs) VALUES('{BATCH}','{org}',1,'afmig','STAGED',14,'{profile}');"
    )?;
    let mut mappings = json!({});
    let mut rows = vec![];
    for (code, debit, credit, class) in [
        ("62.02", 0, 12_000_000, "CurrentLiability"),
        ("76.АВ", 2_000_000, 0, "CurrentAsset"),
        ("41.01", 3_000_000, 0, "CurrentAsset"),
        ("01", 5_000_000, 0, "NoncurrentAsset"),
        ("70", 0, 1_000_000, "CurrentLiability"),
        ("84", 0, 87_000_000, "Equity"),
        ("52", 90_000_000, 0, "CurrentAsset"),
        ("000.BAL", 0, 0, ""),
        ("51", 0, 0, ""),
    ] {
        let id = PrefixedUlid::generate("acc")?;
        let ver = PrefixedUlid::generate("acv")?;
        writeln!(sql,"INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on) VALUES('{org}','{id}',1,'{code}','SHARED','active','RUB','2025-01-01');
        INSERT INTO fin_account_version(org_id,id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at)
        VALUES('{org}','{ver}',1,'{id}','{code}','balance','active',TRUE,'{{}}','/','2025-01-01',1);")?;
        if class.is_empty() {
            continue;
        }
        mappings[code] = json!({"target":code,"sourceClass":class,"targetClass":class});
        rows.push((PrefixedUlid::generate("imr")?,json!({"role":"CONTROL_OSV","account":code,"analytical":false,"balances":{"closing":[money(debit),money(credit)]}})));
    }
    mappings["52"]["historicFx"] = json!({"closing":[{"minor":"1000000","currency":"USD"},{"minor":"0","currency":"USD"}],
        "rounding":"HALF_UP","quote":{"rateRef":"closing","currencyFrom":"USD","currencyTo":"RUB","rateDate":"2025-12-31","rateNano":90000000000_i64,"unitScale":1,"eFx":2,"eFunc":2,"source":"donor"}});
    let mut seeds = json!({});
    for (index,(role,(account,dr,cr,detail))) in Subledger::ALL.into_iter().zip([
        ("62.02",0,12000000,json!({"kind":"settlement","party":BUYER_PARTY,"contract":BUYER_CONTRACT,"document":DOC_ADV_2025})),
        ("76.АВ",2000000,0,json!({"kind":"advance_vat","invoice":INVOICE,"party":BUYER_PARTY})),
        ("41.01",3000000,0,json!({"kind":"inventory","warehouse":"whs_01J00000000000000000000013","item":"itm_01J00000000000000000000014","quantity":"5000000"})),
        ("41.01",3000000,0,json!({"kind":"paid_lot","filing_unit":unit,"lot":PrefixedUlid::from_parts("imr",1,0,2)?,"item":"itm_01J00000000000000000000014","quantity":"5000000","paid":money(1450000),"input_vat":money(500000)})),
        ("01",5000000,0,json!({"kind":"fixed_asset","asset":"ast_01J00000000000000000000020","life_months":48,"salvage":money(100000)})),
        ("70",0,1000000,json!({"kind":"payroll","employment":"emp_01J00000000000000000000019","month":"2025-12-01"})),
        ("84",0,87000000,json!({"kind":"tax_ytd","metric":"opening_equity"}))
    ]).enumerate(){
        let id=PrefixedUlid::from_parts("imr",1,0,u64::try_from(index)?)?;
        seeds[role.role()]=json!([{"rowId":id,"account":account,"debit":money(dr),"credit":money(cr),"detail":detail}]);
        rows.push((id,json!({"role":role.role(),"amount":money(dr.max(cr))})));
    }
    for (id, raw) in rows {
        writeln!(
            sql,
            "INSERT INTO imp_row(org_id,id,created_at,batch_id,raw,dedup_hash,is_sensitive) VALUES('{org}','{id}',1,'{BATCH}','{}','{}',FALSE);",
            canonicalize_jcs_string(&raw)?,
            jcs_sha256_hex(&raw)?
        )?;
    }
    Ok((
        sql,
        json!({"runId":RUN,"batchId":BATCH,"donorId":"don_01J00000000000000000000021","currency":"RUB","cutoffDate":"2026-01-01","mappings":mappings,"seeds":seeds}),
    ))
}
