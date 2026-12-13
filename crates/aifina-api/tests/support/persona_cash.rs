//! Shared native and hosted persona scenario. The native shell uses the current UTC date.
use aifina_core::{BusinessDate, JournalEntryId, OrgId, TenantCtx, canonicalize_jcs_bytes};
use aifina_ports::SemanticQuery;
use aifina_studio::adapters::persona::resolve;
use aifina_testkit::{
    document_scenario::Call,
    journal_fixture::{CASH_VERSION, JournalFixture, cash_and_receivable_accounts},
};
use serde_json::Value;
use std::fmt::Write;

pub(super) type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;
pub(super) const OWNER: &str = "studio.owner_cockpit";
pub(super) const CHIEF: &str = "studio.chief_workbench";

pub(super) fn today() -> Check<BusinessDate> {
    Ok(jiff::Timestamp::now()
        .to_zoned(jiff::tz::TimeZone::UTC)
        .date()
        .to_string()
        .parse()?)
}

pub(super) fn facts(org: &OrgId, day: BusinessDate) -> Check<(String, Call)> {
    let prior = day.checked_add_days(-7)?;
    let recorded = day.to_utc_midnight_ms()?;
    let mut sql = cash_and_receivable_accounts(org.as_str(), "RUB");
    let version = "acv_01J00000000000000000000080";
    writeln!(
        sql,
        r#"INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on)
        VALUES('{org}','acc_01J00000000000000000000080',1,'68.90','SHARED','active','RUB','2026-01-01');
        INSERT INTO fin_account_version(org_id,id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at)
        VALUES('{org}','{version}',1,'acc_01J00000000000000000000080','68.90','balance','active',TRUE,'{{}}','/','2026-01-01',1);
        UPDATE core_organization SET settings='{{"bankLedgerAccounts":{{"bnk_01J00000000000000000000001":"acc_01J00000000000000000000051"}}}}' WHERE id='{org}';
        INSERT INTO bnk_connection(org_id,id,provider_code,proxyma_secret_ref)
        VALUES('{org}','con_01J00000000000000000000001','fixture','local');
        INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code)
        VALUES('{org}','bnk_01J00000000000000000000001','con_01J00000000000000000000001','40702810000000000001','044525000','RUB');
        INSERT INTO info_register_version(org_id,id,resource_id,valid_from,recorded_at,value_json)
        VALUES('{org}','inf_01J00000000000000000000005','bnk_01J00000000000000000000001','2026-01-01',1,
        '{{"art76Frozen":{{"currency":"RUB","minor":"0"}},"fullDebitStop":false,"irreducibleMin":{{"currency":"RUB","minor":"0"}}}}');
        INSERT INTO ref_jurisdiction(id,created_at,valid_from,recorded_at,kind,code,path,name_i18n)
        VALUES('jur_01J00000000000000000000001',1,'2026-01-01',1,'COUNTRY','RU','/RU','{{}}');"#
    )?;
    for (n, date, amount) in [(1, prior, 70), (2, day, 30)] {
        writeln!(sql,"INSERT INTO bnk_daily_balance(org_id,id,account_id,balance_date,currency_code,opening_minor,inflow_minor,outflow_minor,closing_minor,gl_closing_minor,movement_variance_minor,variance_minor,status)
        VALUES('{org}','pay_01J0000000000000000000000{n}','bnk_01J00000000000000000000001','{date}','RUB',{amount},0,0,{amount},{amount},0,0,'RECONCILED');")?;
    }
    for (n, offset, code, amount) in [
        (1, 1, "VAT", 30),
        (2, 3, "NDFL", 30),
        (3, 4, "VAT", 15),
        (4, 3, "SFR_INJURY", 10),
    ] {
        let due = day.checked_add_days(offset)?;
        if code != "SFR_INJURY" {
            writeln!(sql,"INSERT INTO ref_production_calendar(id,jurisdiction_id,created_at,valid_from,recorded_at,cal_date,day_kind,year,legal_source_id)
            VALUES('cal_01J0000000000000000000000{n}','jur_01J00000000000000000000001',1,'2026-01-01',1,'{due}','WORKING',{},'src_01J00000000000000000000001');",due.inner().year())?;
        }
        writeln!(sql,"INSERT INTO tax_obligation(org_id,id,created_at,tax_code,period_key,due_on,amount_minor,status,deadline_rule_version_id)
            VALUES('{org}','tax_01J0000000000000000000000{n}',{recorded},'{code}','2026-0{n}','{due}',{amount},'ACCRUED','tax_01J00000000000000000000099');")?;
    }
    let entry = JournalEntryId::from_parts(1, 0, 39);
    let date = day.to_string();
    let mut posting = JournalFixture::new(
        org.as_str(),
        "operator",
        entry.as_str(),
        &date,
        version,
        CASH_VERSION,
    );
    posting.amount = 39;
    posting.statutory = true;
    Ok((
        sql,
        Call::new(
            "ledger.post_manual_memo",
            "owner-credit",
            serde_json::to_value(posting.posting()?)?,
        ),
    ))
}

pub(super) fn page(raw: &[u8], key: &str) -> Check<Value> {
    let body: Value = serde_json::from_slice(raw)?;
    assert_eq!(canonicalize_jcs_bytes(&body)?, raw);
    let screen = &body["screen"];
    assert_eq!(screen["document"]["formKey"], key);
    let bindings = &screen["bindings"];
    if key == CHIEF {
        assert_eq!(bindings["page_root"]["layout"], "detail-split");
        assert!(bindings.get("free_cash").is_none());
    } else {
        assert_eq!(
            bindings
                .as_object()
                .ok_or("bindings")?
                .values()
                .filter(|v| v["kind"] == "AxfSignalData")
                .count(),
            5
        );
        let expected: serde_json::Map<String, Value> = serde_json::from_str(include_str!(
            "../../../aifina-studio/tests/fixtures/owner_shortfall.json"
        ))?;
        assert_eq!(expected.len(), 5);
        for (id, signal) in expected {
            assert_eq!(bindings[&id], signal, "{id}");
        }
    }
    Ok(body)
}

pub(super) async fn permissions(
    q: &dyn SemanticQuery,
    ctx: &TenantCtx,
    day: BusinessDate,
) -> Check {
    let mut chief = ctx.clone();
    if chief.active_role_id != "standalone_owner" {
        chief.active_role_id = "chief_accountant".into();
    }
    let workbench = resolve(q, &chief, CHIEF, "", day, |_| true).await?;
    page(&canonicalize_jcs_bytes(&workbench)?, CHIEF)?;
    for (key, ability) in [
        (OWNER, "treasury.calendar.read"),
        (OWNER, "report.mgmt.read"),
        (CHIEF, "doc.primary.read"),
    ] {
        let actor = if key == CHIEF { &chief } else { ctx };
        let error = resolve(q, actor, key, "", day, |grant| grant != ability)
            .await
            .err()
            .ok_or("missing ability allowed")?;
        assert_eq!(
            (error.status, error.code.as_str()),
            (403, "aifina.auth.permission_denied")
        );
    }
    for allowed in [true, false] {
        let result = resolve(q, ctx, OWNER, "", day, |grant| {
            allowed || grant != "bank.draft.push_signed"
        })
        .await?;
        let body = page(&canonicalize_jcs_bytes(&result)?, OWNER)?;
        let root = &body["screen"]["document"]["schemaJson"]["root"];
        let action = &root["children"][2]["actions"][0];
        if allowed {
            assert_eq!(action["actionId"], "confirm_draft");
            assert_eq!(action["requiresHumanProof"], true);
        } else {
            assert!(!root.to_string().contains("confirm_draft"));
        }
    }
    Ok(())
}
