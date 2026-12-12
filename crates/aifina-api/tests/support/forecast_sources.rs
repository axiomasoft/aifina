//! Identical dated facts and production journal commands on both stores.
use super::forecast_cases::{Check, DECEMBER, JULY, JUNE};
use aifina_core::{JournalEntryId, OrgId, canonicalize_jcs_string};
use aifina_ledger::domain::dimensions::{ExtraDimTypeCode, canonicalize_extra_dimensions};
use aifina_testkit::{
    document_scenario::Call,
    journal_fixture::{CASH_VERSION, JournalFixture, cash_and_receivable_accounts},
    vat_scenario::fixtures,
};
use serde_json::json;
use std::fmt::Write;

pub(super) const CASH: &str = "bnk_01J00000000000000000000001";
pub(super) const LOCKED: &str = "bnk_01J00000000000000000000002";
pub(super) const EARMARKED: &str = "bnk_01J00000000000000000000003";
pub(super) const VAT: &str = "tax_01J00000000000000000000011";
pub(super) const SECOND: &str = "tax_01J00000000000000000000012";
pub(super) const INJURY: &str = "tax_01J00000000000000000000013";
pub(super) const FIRST: &str = "tax_01J00000000000000000000014";
pub(super) const YEAR_END: &str = "tax_01J00000000000000000000015";
const DIM: &str = "dim_01J00000000000000000000001";
const LEDGER: &str = "acc_01J00000000000000000000051";

pub(super) const MONDAY_CALENDAR: &str = "INSERT INTO ref_production_calendar
(id,jurisdiction_id,created_at,valid_from,recorded_at,cal_date,day_kind,year,legal_source_id)
VALUES('cal_01J00000000000000000000030','jur_01J00000000000000000000001',1,'2026-01-01',1,
'2026-06-29','WORKING',2026,'src_01J00000000000000000000001')";

pub(super) fn sources(org: &OrgId, pg: bool) -> Check<(String, Vec<Call>)> {
    // The test publisher signs short-lived TUF metadata relative to the live host clock.
    let release = fixtures::build_ru_vat_release(jiff::Timestamp::now().as_second())?;
    let catalog = fixtures::seed_ru_vat_sql(org, &release, pg)?;
    let (base, _) = catalog
        .split_once("INSERT INTO party_party")
        .ok_or("publisher catalog")?;
    let mut sql = base.to_owned();
    let mut calls = vec![Call::new(
        "tax.install_pack",
        "forecast-catalog",
        release.request,
    )];
    let settings = canonicalize_jcs_string(
        &json!({"bankLedgerAccounts":{(CASH):LEDGER,(LOCKED):LEDGER,(EARMARKED):LEDGER}}),
    )?;
    writeln!(
        sql,
        "UPDATE core_organization SET settings='{settings}' WHERE id='{org}';"
    )?;
    sql.push_str(&cash_and_receivable_accounts(org.as_str(), "RUB"));
    writeln!(sql,"INSERT INTO ref_jurisdiction(id,created_at,valid_from,recorded_at,kind,code,path,name_i18n)
        VALUES('jur_01J00000000000000000000001',1,'2026-01-01',1,'COUNTRY','RU','/RU','{{}}');")?;
    for (n, (day, kind)) in [
        ("2026-06-28", "WEEKEND"),
        ("2026-12-30", "SHORTENED"),
        ("2026-07-05", "HOLIDAY"),
        ("2026-07-06", "WORKING"),
        ("2026-07-15", "WORKING"),
        ("2026-07-28", "WORKING"),
    ]
    .into_iter()
    .enumerate()
    {
        writeln!(sql,"INSERT INTO ref_production_calendar(id,jurisdiction_id,created_at,valid_from,recorded_at,cal_date,day_kind,year,legal_source_id)
            VALUES('cal_01J0000000000000000000000{n}','jur_01J00000000000000000000001',1,'2026-01-01',1,'{day}','{kind}',2026,'src_01J00000000000000000000001');")?;
    }
    for (n, (id, amount, link)) in [
        (CASH, 60_000_000, "NULL"),
        (LOCKED, 200_000_000, "NULL"),
        (EARMARKED, 40_000_000, "'ctr_01J00000000000000000000007'"),
    ]
    .into_iter()
    .enumerate()
    {
        let connection = format!("con_01J0000000000000000000000{n}");
        writeln!(
            sql,
            "INSERT INTO bnk_connection(org_id,id,provider_code,proxyma_secret_ref,igk_contract_id)
            VALUES('{org}','{connection}','fixture','local',{link});
            INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code)
            VALUES('{org}','{id}','{connection}','4070281000000000000{n}','044525000','RUB');"
        )?;
        for (m, day) in [JUNE, JULY, DECEMBER].into_iter().enumerate() {
            writeln!(sql,"INSERT INTO bnk_daily_balance(org_id,id,account_id,balance_date,currency_code,opening_minor,inflow_minor,outflow_minor,closing_minor,gl_closing_minor,movement_variance_minor,variance_minor,status)
                VALUES('{org}','pay_01J000000000000000000000{n}{m}','{id}','{day}','RUB',{amount},0,0,{amount},{amount},0,0,'RECONCILED');")?;
        }
    }
    writeln!(
        sql,
        r#"INSERT INTO info_register_version(org_id,id,resource_id,valid_from,recorded_at,value_json)
        VALUES('{org}','inf_01J00000000000000000000005','{CASH}','2026-01-01',1,
        '{{"art76Frozen":{{"currency":"RUB","minor":"25000000"}},"fullDebitStop":false,"irreducibleMin":{{"currency":"RUB","minor":"0"}}}}');
        INSERT INTO trs_financial_contract(org_id,id,account_id,contract_kind,side,currency_code,principal_minor,start_day,maturity_day,rate_nano,day_basis,rounding_mode)
        VALUES('{org}','ctr_01J00000000000000000000002','{LOCKED}','DEPOSIT_IRREVOCABLE','LENDER','RUB',200000000,'2026-01-01','2027-04-01',100000000,365,'HALF_UP');"#
    )?;
    // Later windows enter the register only on their own as-of dates.
    for (id, code, period, start, due, amount) in [
        (VAT, "VAT", "2026-05", JUNE, "2026-06-28", 80_000_000),
        (
            SECOND,
            "NDFL",
            "2026-06-23/30",
            JULY,
            "2026-07-05",
            20_000_000,
        ),
        (
            INJURY,
            "SFR_INJURY",
            "2026-06",
            JULY,
            "2026-07-15",
            4_000_000,
        ),
        (
            FIRST,
            "NDFL",
            "2026-07-01/22",
            JULY,
            "2026-07-28",
            80_000_000,
        ),
        (
            YEAR_END,
            "NDFL",
            "34/13",
            DECEMBER,
            "2026-12-30",
            80_000_000,
        ),
    ] {
        let recorded = aifina_core::BusinessDate::parse(start)?.to_utc_midnight_ms()?;
        writeln!(sql,"INSERT INTO tax_obligation(org_id,id,created_at,tax_code,period_key,due_on,amount_minor,status,deadline_rule_version_id)
            VALUES('{org}','{id}',{recorded},'{code}','{period}','{due}',{amount},'ACCRUED','tax_01J00000000000000000000099');")?;
    }
    let dims =
        canonicalize_extra_dimensions(&[(ExtraDimTypeCode::TaxObligation, FIRST.parse()?)].into())?
            .ok_or("linked reserve")?;
    writeln!(sql,"INSERT INTO fin_dimension_set(org_id,id,created_at,canonical_blake3_hex,dims_jcs,dim_count)
        VALUES('{org}','{DIM}',1,'{}','{}',1);
        INSERT INTO fin_dimension_set_entry(org_id,dimension_set_id,dim_type_code,target_ulid)
        VALUES('{org}','{DIM}','TAX_OBLIGATION','{FIRST}');",dims.canonical_blake3_hex,dims.dims_jcs)?;
    for (n, (code, day, amount)) in [
        ("68.90", JUNE, 15_000_000),
        ("68.90.P", JUNE, 20_000_000),
        ("68.90.R", JULY, 10_000_000),
    ]
    .into_iter()
    .enumerate()
    {
        let account = format!("acc_01J0000000000000000000008{n}");
        let version = format!("acv_01J0000000000000000000008{n}");
        writeln!(sql,"INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on)
            VALUES('{org}','{account}',1,'{code}','SHARED','active','RUB','2026-01-01');
            INSERT INTO fin_account_version(org_id,id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at)
            VALUES('{org}','{version}',1,'{account}','{code}','balance','active',TRUE,'{{}}','/','2026-01-01',1);")?;
        let entry = JournalEntryId::generate();
        let mut f = JournalFixture::new(
            org.as_str(),
            "operator",
            entry.as_str(),
            day,
            &version,
            CASH_VERSION,
        );
        f.amount = amount;
        f.statutory = true;
        let mut posting = f.posting()?;
        if code == "68.90.R" {
            for book in &mut posting.entries {
                let debit = &mut book.lines[0];
                debit.dimension_set_id = Some(DIM.parse()?);
                debit
                    .leg
                    .extra_dims
                    .insert(ExtraDimTypeCode::TaxObligation, FIRST.parse()?);
            }
        }
        calls.push(Call::new(
            "ledger.post_manual_memo",
            code,
            serde_json::to_value(posting)?,
        ));
    }
    Ok((sql, calls))
}

pub(super) const SEALS:&str="SELECT v.code,l.amount_minor,d.target_ulid
    FROM fin_journal_line l JOIN fin_account_version v ON (l.org_id,l.account_version_id)=(v.org_id,v.id)
    JOIN fin_entry_seal s ON (l.org_id,l.entry_id)=(s.org_id,s.entry_id)
    LEFT JOIN fin_dimension_set_entry d ON (l.org_id,l.dimension_set_id)=(d.org_id,d.dimension_set_id)
    AND d.dim_type_code='TAX_OBLIGATION' WHERE l.org_id=$1 AND l.book_code='RSBU' AND l.side='debit' ORDER BY v.code";
pub(super) fn sealed(rows: Vec<(String, i64, Option<String>)>) {
    assert_eq!(
        rows,
        [
            ("68.90".into(), 15_000_000, None),
            ("68.90.P".into(), 20_000_000, None),
            ("68.90.R".into(), 10_000_000, Some(FIRST.into()))
        ]
    );
}
