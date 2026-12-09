//! Shared Dual-DB restart contract for `MonthCloseDAG` (`Stage 0..11`), 3-channel PBU 18/02,
//! Stage 4 payroll cap shift, Stage 6V VAT 170, December year reformation, `M1 HR Lite`,
//! raw PII receipt redaction, and L0 `Money` wire precision above `2^53`.

#[path = "month_close_verify.rs"]
mod verify;

use std::collections::BTreeMap;

use aifina_core::PartyId;
use serde_json::{Value, json};

use crate::document_scenario::Call;
use crate::month_close_fixtures::{
    close_elections_json, december_stage_data, march_stage_data, new_id, primary_memo_payload,
    rub_json,
};
pub use crate::month_close_fixtures::{
    predecessor_p36_schema, seed_month_close_tax_pack_sql, seed_p36_journal_and_fx_history_sql,
};
use verify::run_hr_and_payroll_phase;
pub use verify::{MonthCloseScenario, RAW_HIRE_PII_TOKENS};

const STATUTORY_COA: &str =
    include_str!("../../../../../packs/ru/data/coa/rsbu_94n_baseline.jcs.json");
const MANAGEMENT_COA: &str = include_str!("../../aifina-ledger/assets/coa/mgmt_baseline.jcs.json");

/// Bootstraps CoA, org dimensions, close elections, and live GL entries for `2026-03`, then runs
/// MonthCloseDAG, HR Lite, Stage 4 payroll cap re-close, and December year reformation.
pub async fn exercise_month_close_and_payroll(
    mut dispatch: impl AsyncFnMut(Call) -> Result<(String, bool), String>,
    mut query: impl AsyncFnMut(&str, Value) -> Result<Value, String>,
) -> Result<MonthCloseScenario, String> {
    // Box every driver future: the scenario awaits ~40 commands, and in debug builds each
    // inline driver future made this state machine large enough to overflow a 2 MiB
    // test-thread stack.
    let mut dispatch = async |call: Call| Box::pin(dispatch(call)).await;
    let mut query = async |name: &str, args: Value| Box::pin(query(name, args)).await;
    for (tag, profile) in [
        ("mc-coa-rsbu", STATUTORY_COA),
        ("mc-coa-mgmt", MANAGEMENT_COA),
    ] {
        dispatch(Call::new(
            "coa.profile.bootstrap",
            tag,
            json!({"profileJcs": profile, "currency": "RUB", "effectiveOn": "2024-01-01"}),
        ))
        .await?;
    }
    let (dir, art, party, contract) = (
        new_id("dir")?,
        new_id("art")?,
        PartyId::generate().to_string(),
        new_id("cnt")?,
    );
    dispatch(Call::new(
        "org.direction.create",
        "mc-dir",
        json!({"id": dir, "name": "Operations"}),
    ))
    .await?;
    dispatch(Call::new("org.article.create", "mc-art", json!({"id": art, "name": "CloseOps", "articleKind": "PNL_REV", "nuDeductibleMode": "DEDUCTIBLE_100", "isSensitive": false}))).await?;
    dispatch(Call::new(
        "party.create",
        "mc-party",
        json!({"id": party, "kind": "org", "name": "Counterparty"}),
    ))
    .await?;
    dispatch(Call::new("party.contract.create", "mc-cnt", json!({"id": contract, "partyId": party, "number": "C-1", "signedOn": "2026-01-01", "currency": "RUB", "contractKind": "SUPPLIER", "fxClauseMode": "NONE", "fxSpreadBps": 0}))).await?;

    // Reject caller-supplied rates / CoA bindings in `ledger.month_close.policy.configure`!
    assert!(
        dispatch(Call::new(
            "ledger.month_close.policy.configure",
            "mc-policy-forged",
            json!({"effectiveOn": "2026-03-31", "policy": {"profitTaxFbRate": {"num": 1, "den": 100}}}),
        ))
        .await
        .is_err(),
        "caller-supplied tax rates must be rejected"
    );
    dispatch(Call::new(
        "ledger.month_close.policy.configure",
        "mc-policy",
        json!({"effectiveOn": "2026-03-31", "elections": close_elections_json()}),
    ))
    .await?;

    // Missing stage inputs must fail closed before posting!
    assert!(
        dispatch(Call::new(
            "ledger.month_close.run",
            "mc-run-missing-inputs",
            json!({"bookCode": "RSBU", "postingPeriod": "2026-03"}),
        ))
        .await
        .is_err(),
        "missing stage inputs must fail closed"
    );
    // Resolve account version IDs and post real live GL primary documents for `2026-03`!
    let mut avs = BTreeMap::new();
    for (book, codes) in [
        (
            "RSBU",
            &[
                "62.01", "60.01", "90.01.1", "25.01", "26", "91.02", "19.04", "09", "77",
            ][..],
        ),
        (
            "MGMT",
            &["M.AR", "M.AP", "M.REV", "M.OPEX", "M.VAT_REC"][..],
        ),
    ] {
        for &code in codes {
            let av = query(
                "coa.account.as_of",
                json!({"code": code, "bookScope": book, "slice": {"validOn": "2026-03-10", "knownAtMs": 4_000_000_000_000_i64}}),
            )
            .await?;
            avs.insert(
                code,
                av["id"]
                    .as_str()
                    .ok_or(format!("missing {code}"))?
                    .to_owned(),
            );
        }
    }
    for (tag, r_dr, r_cr, m_dr, m_cr, bu, nu, tdc) in [
        (
            "gl-mar-rev",
            "62.01",
            "90.01.1",
            "M.AR",
            "M.REV",
            16_025_000,
            16_025_000,
            None,
        ),
        (
            "gl-mar-25",
            "25.01",
            "60.01",
            "M.OPEX",
            "M.AP",
            1_000_000,
            1_000_000,
            None,
        ),
        (
            "gl-mar-26",
            "26",
            "60.01",
            "M.OPEX",
            "M.AP",
            2_000_000,
            500_000,
            Some("PERM_ART270_NONDED"),
        ),
        (
            "gl-mar-hosp",
            "91.02",
            "60.01",
            "M.OPEX",
            "M.AP",
            100_000,
            0,
            Some("PERM_ART264_CAP_EXCESS"),
        ),
        (
            "gl-mar-vat",
            "19.04",
            "60.01",
            "M.VAT_REC",
            "M.AP",
            115_000,
            0,
            None,
        ),
    ] {
        let body = primary_memo_payload(
            &avs,
            "2026-03-10",
            "2026-Q1",
            &dir,
            &art,
            &party,
            &contract,
            r_dr,
            r_cr,
            m_dr,
            m_cr,
            bu,
            nu,
            tdc,
        );
        dispatch(Call::new("ledger.post_manual_memo", tag, body)).await?;
    }

    let obj_ids = [new_id("ast")?, new_id("ast")?, new_id("ast")?];
    let mut march = march_stage_data(&dir, &art, &obj_ids)?;
    march["vat170"]["directExemptCostMinor"] = rub_json(0);
    march["vat170"]["totalAggregateCostMinor"] = rub_json(0);
    march["vat170"]["zeroCostPolicyBasis"] = json!("POLICY_REVENUE_PROPORTION");
    for (tag, bad_amount) in [
        ("raw-number", json!(10_000)),
        ("bare-string", json!("10000")),
        (
            "foreign-currency",
            json!({"minor": "10000", "currency": "USD"}),
        ),
    ] {
        let mut stage = march.clone();
        stage["vat170"]["taxableOnlyVatMinor"] = bad_amount;
        assert!(
            dispatch(Call::new(
                "ledger.month_close.inputs.set",
                &format!("mc-inputs-{tag}"),
                json!({"bookCode": "RSBU", "postingPeriod": "2026-03", "stageData": stage}),
            ))
            .await
            .is_err(),
            "accepted invalid schedule amount {tag}"
        );
    }
    let mut missing = march.clone();
    missing["assets"][0]["schedulePresent"] = json!(false);
    dispatch(Call::new(
        "ledger.month_close.inputs.set",
        "mc-inputs-incomplete",
        json!({"bookCode": "RSBU", "postingPeriod": "2026-03", "stageData": missing}),
    ))
    .await?;
    let pre = query(
        "fin.month_close_preflight",
        json!({"bookCode": "RSBU", "postingPeriod": "2026-03"}),
    )
    .await?;
    let findings = pre["findings"]
        .as_array()
        .ok_or("missing preflight findings")?;
    assert_eq!(pre["passed"], false);
    assert!(
        findings
            .iter()
            .any(|f| f["ruleCode"] == "MC-34" && f["objectRef"] == march["assets"][0]["objectId"])
    );

    dispatch(Call::new(
        "ledger.month_close.inputs.set",
        "mc-inputs-mar",
        json!({"bookCode": "RSBU", "postingPeriod": "2026-03", "stageData": march}),
    ))
    .await?;

    // Mismatched caller currency must fail closed against core_organization!
    assert!(
        dispatch(Call::new(
            "ledger.month_close.run",
            "mc-run-bad-ccy",
            json!({"bookCode": "RSBU", "postingPeriod": "2026-03", "functionalCurrency": "USD"}),
        ))
        .await
        .is_err(),
        "caller currency differing from core_organization must be rejected"
    );

    let unapproved = dispatch(Call::new(
        "ledger.month_close.run",
        "mc-run-unapproved-vat",
        json!({"bookCode":"RSBU", "postingPeriod":"2026-03"}),
    ))
    .await
    .err()
    .ok_or("VAT zero-cost fallback without a policy election")?;
    assert!(
        unapproved.contains("vat170_missing_base")
            || unapproved.contains("ERR_VAT170_MISSING_BASE"),
        "{unapproved}"
    );
    let mut elections = close_elections_json();
    elections["vatFallbacks"] = json!({"revenueProportion":true});
    dispatch(Call::new(
        "ledger.month_close.policy.configure",
        "mc-policy-vat-fallback",
        json!({"effectiveOn":"2026-03-31","elections":elections}),
    ))
    .await?;

    // 1. Read-only preflight returns MC-01..MC-36 with 0 DB writes.
    let pre = query(
        "fin.month_close_preflight",
        json!({"bookCode": "RSBU", "postingPeriod": "2026-03"}),
    )
    .await?;
    assert_eq!(
        (&pre["passed"], &pre["checksEvaluated"]),
        (&json!(true), &json!(36))
    );

    // 2. Fresh month close (`2026-03`), then repeat with new key -> O(1) NoopAlreadyCurrent.
    dispatch(Call::new(
        "ledger.month_close.run",
        "mc-run-mar-1",
        json!({"bookCode": "RSBU", "postingPeriod": "2026-03"}),
    ))
    .await?;
    let runs_1 = query(
        "fin.month_close_run",
        json!({"bookCode": "RSBU", "postingPeriod": "2026-03"}),
    )
    .await?;
    let first_runs = runs_1["runs"].as_array().ok_or("missing runs")?;
    assert_eq!(first_runs.len(), 1);
    assert_eq!(first_runs[0]["status"], json!("SUCCEEDED"));
    assert_eq!(first_runs[0]["pbu18IdentityResidual"], rub_json(0));
    let first_run_id = first_runs[0]["id"]
        .as_str()
        .ok_or("missing run1 id")?
        .to_owned();

    dispatch(Call::new(
        "ledger.month_close.run",
        "mc-run-mar-noop",
        json!({"bookCode": "RSBU", "postingPeriod": "2026-03"}),
    ))
    .await?;
    assert_eq!(
        query(
            "fin.month_close_run",
            json!({"bookCode": "RSBU", "postingPeriod": "2026-03"})
        )
        .await?["runs"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );

    // 3. M1 HR Lite: staffing slot (`Money` wire), primary + concurrent hire, payroll & ZUP import.
    let hr = run_hr_and_payroll_phase(&dir, &art, &mut dispatch, &mut query).await?;

    // 4. Re-close `2026-03` after payroll shifted Stage 4 4% FOT cap -> supersedes run1 via batch Red Storno!
    let replay_call = Call::new(
        "ledger.month_close.run",
        "mc-run-mar-reclose",
        json!({"bookCode": "RSBU", "postingPeriod": "2026-03"}),
    );
    let (replay_receipt, _) = dispatch(replay_call.clone()).await?;
    let runs_2 = query(
        "fin.month_close_run",
        json!({"bookCode": "RSBU", "postingPeriod": "2026-03"}),
    )
    .await?;
    let second_runs = runs_2["runs"]
        .as_array()
        .ok_or("missing runs after reclose")?;
    assert_eq!(second_runs.len(), 2);
    assert_eq!(
        (&second_runs[0]["status"], &second_runs[1]["status"]),
        (&json!("SUPERSEDED"), &json!("SUCCEEDED"))
    );
    assert_eq!(second_runs[1]["supersededRunId"], json!(first_run_id));
    assert_eq!(second_runs[1]["pbu18IdentityResidual"], rub_json(0));
    let second_run_id = second_runs[1]["id"]
        .as_str()
        .ok_or("missing run2 id")?
        .to_owned();

    // 5. December live GL revenue (`2_000_000`) + plain close -> reformation close (`Stage 11`) + >2^53 VAT wire!
    let dec_rev = primary_memo_payload(
        &avs,
        "2026-12-15",
        "2026-Q4",
        &dir,
        &art,
        &party,
        &contract,
        "62.01",
        "90.01.1",
        "M.AR",
        "M.REV",
        2_000_000,
        2_000_000,
        None,
    );
    dispatch(Call::new("ledger.post_manual_memo", "gl-dec-rev", dec_rev)).await?;
    dispatch(Call::new(
        "ledger.month_close.inputs.set",
        "mc-inputs-dec",
        json!({"bookCode": "RSBU", "postingPeriod": "2026-12", "stageData": december_stage_data(&dir, &art, &obj_ids)}),
    ))
    .await?;
    dispatch(Call::new(
        "ledger.month_close.run",
        "mc-run-dec-plain",
        json!({"bookCode": "RSBU", "postingPeriod": "2026-12", "isYearReformation": false}),
    ))
    .await?;
    dispatch(Call::new(
        "ledger.month_close.run",
        "mc-run-dec-reform",
        json!({"bookCode": "RSBU", "postingPeriod": "2026-12", "isYearReformation": true}),
    ))
    .await?;
    let dec_runs = query(
        "fin.month_close_run",
        json!({"bookCode": "RSBU", "postingPeriod": "2026-12"}),
    )
    .await?;
    let d_arr = dec_runs["runs"].as_array().ok_or("missing dec runs")?;
    assert_eq!(d_arr.len(), 2);
    assert_eq!(
        (
            &d_arr[0]["status"],
            &d_arr[1]["status"],
            &d_arr[1]["isYearReformation"]
        ),
        (&json!("SUPERSEDED"), &json!("SUCCEEDED"), &json!(true))
    );
    let dec_run_id = d_arr[1]["id"]
        .as_str()
        .ok_or("missing dec run id")?
        .to_owned();

    Ok(MonthCloseScenario {
        direction_id: dir,
        article_id: art,
        party_id: party,
        contract_id: contract,
        account_versions: avs,
        deferred_obj_ids: obj_ids,
        first_run_id,
        second_run_id,
        dec_run_id,
        replay_call,
        replay_receipt,
        hire_replay_call: hr.hire_replay_call,
        hire_replay_receipt: hr.hire_replay_receipt,
        person_id: hr.person_id,
        vault_id: hr.vault_id,
        primary_emp_id: hr.primary_emp_id,
        first_efs1_id: hr.first_efs1_id,
    })
}
