//! Shared Dual-DB restart contract for `MonthCloseDAG` (`Stage 0..11`), 3-channel PBU 18/02,
//! Stage 6V VAT 170 proportion, December year reformation, and `M1 HR Lite` (`configs/payroll`).

use serde_json::{Value, json};

use crate::document_scenario::Call;
use crate::month_close_fixtures::new_id;
pub use crate::month_close_fixtures::{close_policy_json, e2e05_stage_data};

const STATUTORY_COA: &str =
    include_str!("../../../../../packs/ru/data/coa/rsbu_94n_baseline.jcs.json");

/// Identifiers retained across full host restart and verified via `SemanticQuery`.
pub struct MonthCloseScenario {
    /// Active direction ID.
    pub direction_id: String,
    /// Active article ID.
    pub article_id: String,
    /// First `SUCCEEDED` run ID (later `SUPERSEDED` after payroll change).
    pub first_run_id: String,
    /// Active `SUCCEEDED` run ID for `2026-03` after re-close.
    pub second_run_id: String,
    /// Active December reformation run ID for `2026-12`.
    pub dec_run_id: String,
    /// Replayable close command and its first receipt ID.
    pub replay_call: Call,
    /// Receipt ID of `replay_call`.
    pub replay_receipt: String,
    /// Deduplicated person ID (`hr_person`).
    pub person_id: String,
    /// Vault ID (`hr_pii_vault`).
    pub vault_id: String,
    /// Primary employment ID (`hr_employment`).
    pub primary_emp_id: String,
}

/// Runs full MonthCloseDAG + 3-channel PBU 18 + M1 HR Lite + ZUP import scenario on PG or SQLite.
pub async fn exercise_month_close_and_payroll(
    mut dispatch: impl AsyncFnMut(Call) -> Result<(String, bool), String>,
    mut query: impl AsyncFnMut(&str, Value) -> Result<Value, String>,
) -> Result<MonthCloseScenario, String> {
    dispatch(Call::new(
        "coa.profile.bootstrap",
        "mc-coa-bootstrap",
        json!({"profileJcs": STATUTORY_COA, "currency": "RUB", "effectiveOn": "2024-01-01"}),
    ))
    .await?;
    let dir = new_id("dir")?;
    let art = new_id("art")?;
    dispatch(Call::new(
        "org.direction.create",
        "mc-dir",
        json!({"id": dir, "name": "Operations"}),
    ))
    .await?;
    dispatch(Call::new(
        "org.article.create",
        "mc-art",
        json!({"id": art, "name": "CloseOps", "articleKind": "PNL_REV", "nuDeductibleMode": "DEDUCTIBLE_100", "isSensitive": false}),
    ))
    .await?;
    dispatch(Call::new(
        "ledger.month_close.policy.configure",
        "mc-policy",
        json!({"effectiveOn": "2026-03-31", "policy": close_policy_json()}),
    ))
    .await?;
    dispatch(Call::new(
        "ledger.month_close.inputs.set",
        "mc-inputs-mar",
        json!({"bookCode": "RSBU", "postingPeriod": "2026-03", "stageData": e2e05_stage_data(&dir, &art, false)?}),
    ))
    .await?;

    // 1. Read-only preflight returns MC-01..MC-36 with 0 DB writes.
    let pre = query(
        "fin.month_close_preflight",
        json!({"bookCode": "RSBU", "postingPeriod": "2026-03"}),
    )
    .await?;
    assert_eq!(pre["passed"], json!(true));
    assert_eq!(pre["checksEvaluated"], json!(36));
    assert_eq!(pre["findings"].as_array().map(Vec::len), Some(0));

    // 2. Fresh month close (`2026-03`), then repeat with new key -> O(1) NoopAlreadyCurrent.
    let run1_call = Call::new(
        "ledger.month_close.run",
        "mc-run-mar-1",
        json!({"bookCode": "RSBU", "postingPeriod": "2026-03", "functionalCurrency": "RUB"}),
    );
    let _ = dispatch(run1_call).await?;
    let runs_after_1 = query(
        "fin.month_close_run",
        json!({"bookCode": "RSBU", "postingPeriod": "2026-03"}),
    )
    .await?;
    let r1_arr = runs_after_1["runs"].as_array().ok_or("missing runs")?;
    assert_eq!(r1_arr.len(), 1);
    assert_eq!(r1_arr[0]["status"], json!("SUCCEEDED"));
    assert_eq!(r1_arr[0]["pbu18IdentityResidualMinor"], json!(0));
    let first_run_id = r1_arr[0]["id"]
        .as_str()
        .ok_or("missing run1 id")?
        .to_owned();

    // Repeat with new idempotency key on unchanged fingerprint -> still 1 run!
    dispatch(Call::new(
        "ledger.month_close.run",
        "mc-run-mar-noop",
        json!({"bookCode": "RSBU", "postingPeriod": "2026-03", "functionalCurrency": "RUB"}),
    ))
    .await?;
    let runs_noop = query(
        "fin.month_close_run",
        json!({"bookCode": "RSBU", "postingPeriod": "2026-03"}),
    )
    .await?;
    assert_eq!(runs_noop["runs"].as_array().map(Vec::len), Some(1));

    // 3. M1 HR Lite: staffing slot (1.5 FTE), primary + concurrent hire -> 1 person, 2 employments, 2 EFS-1.
    let slot_rec = dispatch(Call::new(
        "hr.staffing_slot.create",
        "hr-slot-1",
        json!({"directionId": dir, "positionTitle": "Engineer", "okzCode5": "25120", "fteLimitBps": 15000, "baseSalaryMinor": 100000}),
    ))
    .await?;
    let _ = slot_rec;
    dispatch(Call::new(
        "hr.order.hire",
        "hr-hire-primary",
        json!({
            "signedEventId": "ORD-HIRE-001", "snilsRaw": "112-233-445 95",
            "fullNamePii": "Ivanov Ivan", "operationalContactPii": "+79990001122",
            "directionId": dir, "employmentKind": "PRIMARY_TD", "fteFractionBps": 10000,
            "hiredOn": "2026-02-01"
        }),
    ))
    .await?;
    dispatch(Call::new(
        "hr.order.hire",
        "hr-hire-concurrent",
        json!({
            "signedEventId": "ORD-HIRE-002", "snilsRaw": "11223344595",
            "fullNamePii": "Ivanov Ivan",
            "directionId": dir, "employmentKind": "INTERNAL_CONCURRENT", "fteFractionBps": 5000,
            "hiredOn": "2026-02-02"
        }),
    ))
    .await?;
    let persons = query("hr.person.read", json!({})).await?;
    let p_arr = persons["persons"].as_array().ok_or("missing persons")?;
    assert_eq!(p_arr.len(), 1, "same SNILS must deduplicate to 1 hr_person");
    let person_id = p_arr[0]["id"]
        .as_str()
        .ok_or("missing person id")?
        .to_owned();
    let vault_id = p_arr[0]["hrPiiVaultId"]
        .as_str()
        .ok_or("missing vault id")?
        .to_owned();
    let emps = query("hr.employment.list", json!({"personId": person_id})).await?;
    let e_arr = emps["employments"]
        .as_array()
        .ok_or("missing employments")?;
    assert_eq!(
        e_arr.len(),
        2,
        "primary + concurrent must create 2 employments"
    );
    let primary_emp_id = e_arr[0]["id"].as_str().ok_or("missing emp id")?.to_owned();
    let efs = query("hr.efs1.outbox", json!({})).await?;
    assert_eq!(efs["events"].as_array().map(Vec::len), Some(2));

    // Post payroll in open February (`2026-02`) -> changes YTD FOT & register digest for `2026-03`!
    dispatch(Call::new(
        "payroll.run.post",
        "pay-feb-1",
        json!({
            "personId": person_id, "employmentId": primary_emp_id,
            "inPeriodMonth": "2026-02", "forPeriodMonth": "2026-02",
            "forStartDate": "2026-02-01", "forEndDate": "2026-02-28",
            "kind": "SALARY_PRORATED", "currency": "RUB", "costAccountCode": "20.01",
            "salaryInput": {
                "monthlySalaryMinor": 100000, "scheduledUnits": 20,
                "workedUnitsFirstHalf": 8, "workedUnitsTotal": 18, "rounding": "HALF_UP"
            },
            "pitWithheldMinor": 11700, "contribMinor": 27000, "articleId": art
        }),
    ))
    .await?;

    // ZUP reflection import in open January (`2026-01`) + idempotent retry + digest conflict!
    let zup_body = json!({
        "sourceSystem": "1C_ZUP_31", "documentRef": "ZUP-2026-01", "documentVersion": 1,
        "periodMonth": "2026-01", "occurredOn": "2026-01-31", "currency": "RUB",
        "lines": [{
            "personId": person_id, "employmentId": primary_emp_id,
            "costAccountCode": "26", "wageMinor": 90000,
            "socialContribMinor": 27000, "traumaContribMinor": 180, "pitWithheldMinor": 11700,
            "directionId": dir, "articleId": art
        }]
    });
    dispatch(Call::new(
        "payroll.zup.import_reflection",
        "zup-imp-1",
        zup_body.clone(),
    ))
    .await?;
    // Second call with NEW key & identical payload -> idempotent (0 duplicates)!
    dispatch(Call::new(
        "payroll.zup.import_reflection",
        "zup-imp-2",
        zup_body,
    ))
    .await?;
    // Opposing source conflict in 2026-02 (already has local M1 Lite) -> rejected!
    let conflict_zup = dispatch(Call::new(
        "payroll.zup.import_reflection",
        "zup-conflict-feb",
        json!({
            "sourceSystem": "1C_ZUP_31", "documentRef": "ZUP-2026-02", "documentVersion": 1,
            "periodMonth": "2026-02", "occurredOn": "2026-02-28", "currency": "RUB",
            "lines": [{
                "personId": person_id, "employmentId": primary_emp_id,
                "costAccountCode": "26", "wageMinor": 50000
            }]
        }),
    ))
    .await;
    assert!(
        conflict_zup.is_err(),
        "double reflection in 2026-02 must fail"
    );

    // 4. Re-close `2026-03` after payroll changed YTD FOT -> supersedes run1 via batch Red Storno!
    let replay_call = Call::new(
        "ledger.month_close.run",
        "mc-run-mar-reclose",
        json!({"bookCode": "RSBU", "postingPeriod": "2026-03", "functionalCurrency": "RUB"}),
    );
    let (replay_receipt, _) = dispatch(replay_call.clone()).await?;
    let runs_after_2 = query(
        "fin.month_close_run",
        json!({"bookCode": "RSBU", "postingPeriod": "2026-03"}),
    )
    .await?;
    let r2_arr = runs_after_2["runs"]
        .as_array()
        .ok_or("missing runs after reclose")?;
    assert_eq!(r2_arr.len(), 2);
    assert_eq!(r2_arr[0]["status"], json!("SUPERSEDED"));
    assert_eq!(r2_arr[1]["status"], json!("SUCCEEDED"));
    assert_eq!(r2_arr[1]["supersededRunId"], json!(first_run_id));
    let second_run_id = r2_arr[1]["id"]
        .as_str()
        .ok_or("missing run2 id")?
        .to_owned();

    // 5. December close without reformation, then WITH reformation -> new run with Stage 11!
    dispatch(Call::new(
        "ledger.month_close.inputs.set",
        "mc-inputs-dec",
        json!({"bookCode": "RSBU", "postingPeriod": "2026-12", "stageData": e2e05_stage_data(&dir, &art, true)?}),
    ))
    .await?;
    dispatch(Call::new(
        "ledger.month_close.run",
        "mc-run-dec-plain",
        json!({"bookCode": "RSBU", "postingPeriod": "2026-12", "functionalCurrency": "RUB", "isYearReformation": false}),
    ))
    .await?;
    dispatch(Call::new(
        "ledger.month_close.run",
        "mc-run-dec-reform",
        json!({"bookCode": "RSBU", "postingPeriod": "2026-12", "functionalCurrency": "RUB", "isYearReformation": true}),
    ))
    .await?;
    let dec_runs = query(
        "fin.month_close_run",
        json!({"bookCode": "RSBU", "postingPeriod": "2026-12"}),
    )
    .await?;
    let d_arr = dec_runs["runs"].as_array().ok_or("missing dec runs")?;
    assert_eq!(d_arr.len(), 2);
    assert_eq!(d_arr[0]["status"], json!("SUPERSEDED"));
    assert_eq!(d_arr[1]["status"], json!("SUCCEEDED"));
    assert_eq!(d_arr[1]["isYearReformation"], json!(true));
    let dec_run_id = d_arr[1]["id"]
        .as_str()
        .ok_or("missing dec run id")?
        .to_owned();

    Ok(MonthCloseScenario {
        direction_id: dir,
        article_id: art,
        first_run_id,
        second_run_id,
        dec_run_id,
        replay_call,
        replay_receipt,
        person_id,
        vault_id,
        primary_emp_id,
    })
}

impl MonthCloseScenario {
    /// Verifies durable persistence, WORM snapshots, idempotency replay, JCS conflict,
    /// sticky payroll aggregation, and audited PII vault reveal AFTER full host restart.
    pub async fn verify_after_restart(
        &self,
        mut dispatch: impl AsyncFnMut(Call) -> Result<(String, bool), String>,
        mut query: impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    ) -> Result<(), String> {
        // 1. Both superseded and active runs & WORM snapshots survive restart!
        let runs = query(
            "fin.month_close_run",
            json!({"bookCode": "RSBU", "postingPeriod": "2026-03"}),
        )
        .await?;
        let r_arr = runs["runs"].as_array().ok_or("missing runs post-restart")?;
        assert_eq!(r_arr.len(), 2);
        assert_eq!(r_arr[0]["id"], json!(self.first_run_id));
        assert_eq!(r_arr[0]["status"], json!("SUPERSEDED"));
        assert_eq!(r_arr[1]["id"], json!(self.second_run_id));
        assert_eq!(r_arr[1]["status"], json!("SUCCEEDED"));

        let vat = query(
            "fin.vat_170_proportion",
            json!({"closeRunId": self.second_run_id}),
        )
        .await?;
        let vs = vat["snapshots"].as_array().ok_or("missing vat snaps")?;
        assert_eq!(vs.len(), 1);
        assert_eq!(vs[0]["barrier5pctPassed"], json!(false));
        assert_eq!(vs[0]["deductible6802Minor"], json!(80_000));
        assert_eq!(vs[0]["capitalizedCostMinor"], json!(20_000));

        let bals = query(
            "fin.deferred_tax_balance",
            json!({"closeRunId": self.second_run_id}),
        )
        .await?;
        let bs = bals["balances"]
            .as_array()
            .ok_or("missing deferred balances")?;
        assert_eq!(
            bs.len(),
            3,
            "3 PBU 18 channels (pnl_99, oci_83, equity_84) must persist"
        );
        let items = query(
            "fin.deferred_tax_items",
            json!({"closeRunId": self.second_run_id}),
        )
        .await?;
        assert_eq!(items["items"].as_array().map(Vec::len), Some(3));

        // 2. Idempotency replay returns identical receipt; conflicting JCS fails!
        assert_eq!(
            dispatch(self.replay_call.clone()).await?,
            (self.replay_receipt.clone(), true)
        );
        let mut conflict = self.replay_call.clone();
        conflict.body["auditReason"] = json!("tampered-after-restart");
        assert!(dispatch(conflict).await.is_err());

        // 3. HR & Payroll survive restart, sticky summary enforces k>=3 rollup, vault reveal audits!
        let reg = query("payroll.register.read", json!({"inPeriodMonth": "2026-02"})).await?;
        assert_eq!(reg["rows"].as_array().map(Vec::len), Some(1));
        assert_eq!(reg["rows"][0]["amountMinor"], json!(90_000));
        assert_eq!(reg["rows"][0]["isSensitiveEntry"], json!(true));

        let sum = query("payroll.summary.read", json!({"inPeriodMonth": "2026-02"})).await?;
        let bkts = sum["buckets"].as_array().ok_or("missing summary buckets")?;
        assert_eq!(bkts.len(), 1);
        assert_eq!(
            bkts[0]["rolledUp"],
            json!(true),
            "k=1 < 3 must roll up to company-wide 26"
        );
        assert_eq!(bkts[0]["directionId"], Value::Null);

        let rev = query("hr.pii_vault.reveal", json!({"vaultId": self.vault_id})).await?;
        assert!(rev["auditId"].as_str().is_some());
        assert!(rev["statutoryCiphertextLen"].as_i64().unwrap_or(0) > 0);
        Ok(())
    }
}
