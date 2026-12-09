//! Exercise the renderer and MCP entry points over an unlocked encrypted store.
use super::journal_host::{envelope, initialize};
use crate::api::{dispatch_command, fetch_ui_schema_v2, query_metadata};
use aifina_core::{CommandReceiptId, JournalEntryId, canonicalize_jcs_string};
use aifina_testkit::{
    document_scenario::Call,
    journal_fixture::{
        CASH_VERSION, JournalFixture, RECEIVABLE_VERSION, cash_and_receivable_accounts,
    },
    vat_scenario::fixtures,
};
use serde_json::{Value, json};

#[tokio::test]
async fn copilot_native_views_and_mcp_smoke() -> Result<(), Box<dyn std::error::Error>> {
    let (_root, _db, _seal, org, init) = initialize().await?;
    let ctx = init
        .core
        .engine
        .local_tenant_context(CommandReceiptId::generate())?;
    let release = fixtures::build_ru_vat_release(jiff::Timestamp::now().as_second())?;
    let tx = init.core.engine.host.begin_immediate_write().await?;
    tx.conn()?.execute("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",[org.as_str()])?;
    tx.conn()?
        .execute_batch(&fixtures::seed_ru_vat_sql(&org, &release, false)?)?;
    tx.conn()?
        .execute_batch(&cash_and_receivable_accounts(org.as_str(), "RUB"))?;
    tx.commit()?;
    let write = async |call| {
        Ok::<_, Box<dyn std::error::Error>>(
            dispatch_command(&init.core, envelope(&org, call)?).await?,
        )
    };
    let read = async |key: &str, filters: Value| -> Result<Value, Box<dyn std::error::Error>> {
        let raw =
            query_metadata(&init.core, key.into(), canonicalize_jcs_string(&filters)?).await?;
        let data = serde_json::from_str(&raw)?;
        assert_eq!(raw, canonicalize_jcs_string(&data)?);
        Ok(data)
    };
    write(Call::new(
        "tax.install_pack",
        "copilot-rules",
        release.request,
    ))
    .await?;
    let money = |n: i64| json!({"currency":"RUB","minor":n.to_string()});
    let zero = money(0);
    let rec = json!({"ledgerMinor":zero,"controlMinor":zero});
    let signed: Value = serde_json::from_slice(include_bytes!(
        "../../../../../../packs/ru/atcp/rules/month_close_mc16_mc26_cel.json"
    ))?;
    let mut tax = json!({});
    for k in signed["required_facts"].as_array().ok_or("pack facts")? {
        tax[k.as_str().ok_or("fact name")?] = if signed["monetary_facts"]
            .as_array()
            .ok_or("money facts")?
            .contains(k)
        {
            zero.clone()
        } else {
            json!(0)
        };
    }
    tax["agent_tax_due"] = money(1);
    let period = json!({"postingPeriod":"2026-03","bookCode":"RSBU"});
    let mut input = period.clone();
    input["stageData"] = json!({"copilot":{"packSha256":release.digest,"tax":{"period":tax},
        "ledger":{"offBalanceImbalanceMinor":zero,"invertedLiabilities":0,"acquiringAgeDays":0,"suspenseBalanceMinor":zero,"unmappedLines":0,"cashLimitExcessMinor":zero,"openItems":rec,"payroll":rec,"doubtfulDebt":rec,"supplierAdvanceDays":0,"overdueStaffAdvances":0,"debtAgeDays":0},
        "statements":{"missingDepreciation":0,"incompleteLeases":0,"commissionedCapexDays":0,"fxExceptions":0,"missingAccruals":0,"openCostAccounts":0,"openResultAccounts":0,"pendingAnnualTransfer":false,"identityResidualMinor":zero,"bridgeResidualMinor":zero,"pnlLines":[],"annualExceptions":0}
    }});
    write(Call::new(
        "ledger.month_close.inputs.set",
        "copilot-facts",
        input,
    ))
    .await?;
    let findings = read("analytics.month_close_findings", period).await?;
    assert_eq!(findings["checksEvaluated"], 36);
    assert_eq!(findings["passed"], false);
    assert!(
        findings["rows"]
            .as_array()
            .ok_or("findings")?
            .iter()
            .any(|r| r["rule_code"] == "MC-26")
    );
    for key in ["analytics.month_close_copilot", "analytics.cfo_whatif"] {
        let screen: Value =
            serde_json::from_str(&fetch_ui_schema_v2(&init.core, key.into()).await?)?;
        assert_eq!(screen["schemaId"], key);
    }
    let entry = JournalEntryId::generate();
    let fixture = JournalFixture::new(
        org.as_str(),
        ctx.actor_id.as_str(),
        entry.as_str(),
        "2026-03-06",
        CASH_VERSION,
        RECEIVABLE_VERSION,
    );
    write(Call::new(
        "ledger.post_manual_memo",
        "copilot-baseline",
        serde_json::to_value(fixture.posting()?)?,
    ))
    .await?;
    let filters = json!({"currency":"RUB","period":{"start":"2026-03-01","end":"2026-03-31"},"bookCode":"MGMT"});
    let baseline = read("reports.osv", filters.clone()).await?;
    let debit = &baseline["rows"][0]["accountId"];
    let credit = &baseline["rows"][1]["accountId"];
    let scenario = json!({"kind":"hireStaff","debit":debit,"credit":credit,"months":2,"staff":3,"monthlyWage":money(100)});
    let mut projected = filters.clone();
    projected["scenario"] = scenario.clone();
    let result = read("analytics.whatif_projection", projected).await?;
    assert_eq!(result["rows"][0]["before"], money(10000));
    assert_eq!(result["rows"][0]["after"], money(10600));
    assert_eq!(result["rows"][1]["after"], money(-10600));
    assert_eq!(result["rows"][0]["narrative"][1]["amount"], money(10600));
    let mut tax = filters.clone();
    tax["scenario"] = json!({"kind":"taxRegime","debit":debit,"credit":credit,"basis":money(1005),
    "current":"standard","projected":"alternate","regimes":{
        "standard":{"rate":{"num":1,"den":10},"rounding":"HALF_EVEN"},
        "alternate":{"rate":{"num":1,"den":5},"rounding":"FLOOR"}
    }});
    let matrix = read("analytics.whatif_tax_matrix", tax.clone()).await?;
    assert_eq!(
        matrix["rows"],
        json!([{"regime":"alternate","tax":money(201)},{"regime":"standard","tax":money(100)}])
    );
    tax["scenario"]["credit"] = json!(aifina_core::AccountId::generate());
    let refused = query_metadata(
        &init.core,
        "analytics.whatif_projection".into(),
        canonicalize_jcs_string(&tax)?,
    )
    .await
    .expect_err("unknown scenario account");
    assert_eq!(refused.status, 422);
    assert_eq!(read("reports.osv", filters).await?, baseline);
    let rpc = json!({"jsonrpc":"2.0","id":13,"method":"tools/call","params":{"name":"aifina_skd_close_simulate_what_if","arguments":{"period":"2026-03","scenario":scenario}}});
    let reply = read("/mcp/v1", rpc.clone()).await?;
    let text = reply["result"]["content"][0]["text"]
        .as_str()
        .ok_or_else(|| format!("missing projection: {reply}"))?;
    let data: Value = serde_json::from_str(text)?;
    assert_eq!(data["rows"][0]["after"], money(10600));
    assert_eq!(read("/mcp/v1", rpc).await?, reply);
    Ok(())
}
