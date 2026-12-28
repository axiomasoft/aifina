//! Post-restart verification and HR/payroll phase helpers for `month_close_scenario`.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::document_scenario::Call;
use crate::month_close_fixtures::{ABOVE_2_POW_53_MINOR, rub_json};

/// Raw HR PII values exercised in `hr.order.hire` (asserted ABSENT from receipts/outbox/journal).
pub const RAW_HIRE_PII_TOKENS: [&str; 5] = [
    "112-233-445 95",
    "11223344595",
    "500100732259",
    "Ivanov Ivan",
    "+79990001122",
];

/// Identifiers retained across full host restart and verified via `SemanticQuery`.
pub struct MonthCloseScenario {
    /// Active direction ID.
    pub direction_id: String,
    /// Active article ID.
    pub article_id: String,
    /// Active party ID.
    pub party_id: String,
    /// Active contract ID.
    pub contract_id: String,
    /// Resolved account version IDs for primary journal postings.
    pub account_versions: BTreeMap<&'static str, String>,
    /// PBU 18/02 object ULIDs carried across subsequent periods in the same org.
    pub deferred_obj_ids: [String; 3],
    /// First `SUCCEEDED` run ID (later `SUPERSEDED` after payroll cap shift).
    pub first_run_id: String,
    /// Active `SUCCEEDED` run ID for `2026-03` after re-close.
    pub second_run_id: String,
    /// Active December reformation run ID for `2026-12`.
    pub dec_run_id: String,
    /// Replayable close command and its first receipt ID.
    pub replay_call: Call,
    /// Receipt ID of `replay_call`.
    pub replay_receipt: String,
    /// Replayable `hr.order.hire` command and its first receipt ID (for redacted replay/conflict tests).
    pub hire_replay_call: Call,
    /// Receipt ID of `hire_replay_call`.
    pub hire_replay_receipt: String,
    /// Deduplicated person ID (`hr_person`).
    pub person_id: String,
    /// Vault ID (`hr_pii_vault`).
    pub vault_id: String,
    /// Primary employment ID (`hr_employment`).
    pub primary_emp_id: String,
    /// First queued EFS-1 outbox ID (`hr_efs1_outbox`).
    pub first_efs1_id: String,
}

pub(super) struct HrPayrollPhaseResult {
    pub(super) hire_replay_call: Call,
    pub(super) hire_replay_receipt: String,
    pub(super) person_id: String,
    pub(super) vault_id: String,
    pub(super) primary_emp_id: String,
    pub(super) first_efs1_id: String,
}

pub(super) async fn run_hr_and_payroll_phase(
    dir: &str,
    art: &str,
    dispatch: &mut impl AsyncFnMut(Call) -> Result<(String, bool), String>,
    query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
) -> Result<HrPayrollPhaseResult, String> {
    dispatch(Call::new(
        "hr.staffing_slot.create",
        "hr-slot-1",
        json!({"directionId": dir, "positionTitle": "Engineer", "okzCode5": "25120", "fteLimitBps": 15000, "baseSalary": rub_json(100_000)}),
    ))
    .await?;
    let hire_replay_call = Call::new(
        "hr.order.hire",
        "hr-hire-primary",
        json!({
            "signedEventId": "ORD-HIRE-001", "snilsRaw": "112-233-445 95", "innRaw": "500100732259",
            "fullNamePii": "Ivanov Ivan", "operationalContactPii": "+79990001122",
            "directionId": dir, "employmentKind": "PRIMARY_TD", "fteFractionBps": 10000, "hiredOn": "2026-02-01"
        }),
    );
    let (hire_replay_receipt, _) = dispatch(hire_replay_call.clone()).await?;
    dispatch(Call::new(
        "hr.order.hire",
        "hr-hire-concurrent",
        json!({
            "signedEventId": "ORD-HIRE-002", "snilsRaw": "11223344595",
            "fullNamePii": "Ivanov Ivan", "directionId": dir, "employmentKind": "INTERNAL_CONCURRENT",
            "fteFractionBps": 5000, "hiredOn": "2026-02-02"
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
    assert_eq!(e_arr.len(), 2);
    let primary_emp_id = e_arr[0]["id"].as_str().ok_or("missing emp id")?.to_owned();
    let efs = query("hr.efs1.outbox", json!({})).await?;
    let efs_arr = efs["events"].as_array().ok_or("missing efs1")?;
    assert_eq!(efs_arr.len(), 2);
    let first_efs1_id = efs_arr[0]["id"]
        .as_str()
        .ok_or("missing efs1 id")?
        .to_owned();

    // Post payroll in `2026-02` + ZUP reflection in `2026-01` -> increases YTD FOT by +180_000, shifting Stage 4 cap!
    dispatch(Call::new(
        "payroll.run.post",
        "pay-feb-1",
        json!({
            "personId": person_id, "employmentId": primary_emp_id,
            "inPeriodMonth": "2026-02", "forPeriodMonth": "2026-02",
            "forStartDate": "2026-02-01", "forEndDate": "2026-02-28",
            "kind": "SALARY_PRORATED", "currency": "RUB", "costAccountCode": "20.01",
            "salaryInput": {"monthlySalary": rub_json(100_000), "scheduledUnits": 20, "workedUnitsFirstHalf": 8, "workedUnitsTotal": 18, "rounding": "HALF_UP"},
            "pitWithheld": rub_json(11_700), "contrib": rub_json(27_000), "articleId": art
        }),
    ))
    .await?;
    let zup_body = json!({
        "sourceSystem": "1C_ZUP_31", "documentRef": "ZUP-2026-01", "documentVersion": 1,
        "periodMonth": "2026-01", "occurredOn": "2026-01-31", "currency": "RUB",
        "lines": [{
            "personId": person_id, "employmentId": primary_emp_id, "costAccountCode": "26",
            "wage": rub_json(90_000), "socialContrib": rub_json(27_000),
            "traumaContrib": rub_json(180), "pitWithheld": rub_json(11_700),
            "directionId": dir, "articleId": art
        }]
    });
    dispatch(Call::new(
        "payroll.zup.import_reflection",
        "zup-imp-1",
        zup_body.clone(),
    ))
    .await?;
    dispatch(Call::new(
        "payroll.zup.import_reflection",
        "zup-imp-2",
        zup_body,
    ))
    .await?;
    assert!(
        dispatch(Call::new(
            "payroll.zup.import_reflection",
            "zup-conflict-feb",
            json!({
                "sourceSystem": "1C_ZUP_31", "documentRef": "ZUP-2026-02", "documentVersion": 1,
                "periodMonth": "2026-02", "occurredOn": "2026-02-28", "currency": "RUB",
                "lines": [{"personId": person_id, "employmentId": primary_emp_id, "costAccountCode": "26", "wage": rub_json(50_000)}]
            }),
        ))
        .await
        .is_err(),
        "double reflection in 2026-02 must fail"
    );
    Ok(HrPayrollPhaseResult {
        hire_replay_call,
        hire_replay_receipt,
        person_id,
        vault_id,
        primary_emp_id,
        first_efs1_id,
    })
}

impl MonthCloseScenario {
    /// Verifies durable persistence, WORM snapshots, L0 `Money` wire (`9007199254740993`),
    /// idempotency replay & redacted HR conflict, sticky payroll rollup, and audited vault reveal AFTER restart.
    pub async fn verify_after_restart(
        &self,
        mut dispatch: impl AsyncFnMut(Call) -> Result<(String, bool), String>,
        mut query: impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    ) -> Result<(), String> {
        let runs = query(
            "fin.month_close_run",
            json!({"bookCode": "RSBU", "postingPeriod": "2026-03"}),
        )
        .await?;
        let r_arr = runs["runs"].as_array().ok_or("missing runs post-restart")?;
        assert_eq!(r_arr.len(), 2);
        assert_eq!(
            (&r_arr[0]["id"], &r_arr[0]["status"]),
            (&json!(self.first_run_id), &json!("SUPERSEDED"))
        );
        assert_eq!(
            (&r_arr[1]["id"], &r_arr[1]["status"]),
            (&json!(self.second_run_id), &json!("SUCCEEDED"))
        );
        assert_eq!(r_arr[1]["pbu18IdentityResidual"], rub_json(0));

        // March VAT 170 snapshot uses strict L0 Money wire objects.
        let vat = query(
            "fin.vat_170_proportion",
            json!({"closeRunId": self.second_run_id}),
        )
        .await?;
        let vs = vat["snapshots"].as_array().ok_or("missing vat snaps")?;
        assert_eq!(vs.len(), 1);
        assert_eq!(vs[0]["barrier5pctPassed"], json!(false));
        assert_eq!(vs[0]["totalAggregateCost"], rub_json(0));
        assert_eq!(vs[0]["deductible6802"], rub_json(80_000));
        assert_eq!(vs[0]["capitalizedCost"], rub_json(20_000));

        // December VAT 170 snapshot round-trips `9007199254740993` (> 2^53) verbatim as decimal string!
        let dec_vat = query(
            "fin.vat_170_proportion",
            json!({"closeRunId": self.dec_run_id}),
        )
        .await?;
        let dvs = dec_vat["snapshots"]
            .as_array()
            .ok_or("missing dec vat snaps")?;
        assert_eq!(dvs.len(), 1);
        assert_eq!(dvs[0]["taxableRevenue"], rub_json(ABOVE_2_POW_53_MINOR));
        assert_eq!(dvs[0]["taxableRevenue"]["minor"], json!("9007199254740993"));

        let bals = query(
            "fin.deferred_tax_balance",
            json!({"closeRunId": self.second_run_id}),
        )
        .await?;
        let balances = bals["balances"]
            .as_array()
            .ok_or("missing deferred balances")?;
        assert_eq!(balances.len(), 3);
        let mut seen_entries = std::collections::BTreeSet::new();
        for balance in balances {
            let id = balance["postedEntryId"]
                .as_str()
                .ok_or("missing deferred entry")?;
            assert!(
                seen_entries.insert(id),
                "different snapshots reference the same posting"
            );
            let journal = query("fin.journal_entry", json!({"entryId": id})).await?;
            let entry = &journal["posting"]["entries"][0];
            let lines = entry["lines"]
                .as_array()
                .ok_or("missing deferred journal lines")?;
            assert!(
                lines
                    .iter()
                    .all(|l| l["pbu18Origin"] == balance["pbu18Origin"])
            );
            let pairs = entry["pairs"]
                .as_array()
                .ok_or("missing deferred correspondences")?;
            let expected: Vec<_> = [
                ("deltaOna09", "09", "debitLineNo"),
                ("deltaOno77", "77", "creditLineNo"),
            ]
            .into_iter()
            .filter(|(field, _, _)| balance[field]["minor"] != "0")
            .collect();
            assert_eq!(pairs.len(), expected.len());
            for (pair, (field, code, endpoint)) in pairs.iter().zip(expected) {
                assert_eq!(pair["baseAmount"], balance[field]);
                let line_no = pair[endpoint]
                    .as_u64()
                    .ok_or("missing deferred line number")?;
                let line = lines
                    .get(usize::try_from(line_no - 1).map_err(|e| e.to_string())?)
                    .ok_or("missing deferred endpoint")?;
                assert_eq!(line["leg"]["accountVersionId"], self.account_versions[code]);
                assert_eq!(line["leg"]["baseAmount"], balance[field]);
            }
            if balance["pbu18Origin"] == "oci_83" {
                assert_eq!(balance["deltaOna09"], rub_json(100));
                assert_eq!(balance["deltaOno77"], rub_json(2_500_100));
                assert_eq!(pairs.len(), 2);
            }
        }
        let december = query(
            "fin.deferred_tax_balance",
            json!({"closeRunId": self.dec_run_id}),
        )
        .await?;
        let balances = december["balances"]
            .as_array()
            .ok_or("missing December balances")?;
        assert_eq!(balances.len(), 3);
        for balance in balances {
            if balance["pbu18Origin"] == "oci_83" {
                assert_eq!(balance["deltaOna09"], rub_json(-100));
                assert_eq!(balance["deltaOno77"], rub_json(-100));
                assert!(balance["postedEntryId"].is_string());
            } else {
                assert_eq!(balance["deltaOna09"], rub_json(0));
                assert_eq!(balance["deltaOno77"], rub_json(0));
                assert!(balance["postedEntryId"].is_null());
            }
        }
        let items = query(
            "fin.deferred_tax_items",
            json!({"closeRunId": self.second_run_id}),
        )
        .await?;
        assert_eq!(items["items"].as_array().map(Vec::len), Some(4));
        assert!(items["items"][0]["deferredTax"]["minor"].is_string());

        // Close command replay & conflict!
        assert_eq!(
            dispatch(self.replay_call.clone()).await?,
            (self.replay_receipt.clone(), true)
        );
        let mut mc_conflict = self.replay_call.clone();
        mc_conflict.body["auditReason"] = json!("tampered-after-restart");
        assert!(dispatch(mc_conflict).await.is_err());

        // Redacted HR hire same-payload replay succeeds; changed-payload with same key conflicts!
        assert_eq!(
            dispatch(self.hire_replay_call.clone()).await?,
            (self.hire_replay_receipt.clone(), true)
        );
        let mut hr_conflict = self.hire_replay_call.clone();
        hr_conflict.body["fullNamePii"] = json!("Petrov Petr Tampered");
        assert!(
            dispatch(hr_conflict).await.is_err(),
            "changed HR PII payload with same key must conflict"
        );

        // Payroll register & summary use L0 Money wire objects and enforce k>=3 sticky rollup!
        let reg = query("payroll.register.read", json!({"inPeriodMonth": "2026-02"})).await?;
        assert_eq!(reg["rows"].as_array().map(Vec::len), Some(1));
        assert_eq!(reg["rows"][0]["amount"], rub_json(90_000));
        assert_eq!(reg["rows"][0]["isSensitiveEntry"], json!(true));

        let sum = query("payroll.summary.read", json!({"inPeriodMonth": "2026-02"})).await?;
        let bkts = sum["buckets"].as_array().ok_or("missing summary buckets")?;
        assert_eq!(bkts.len(), 1);
        assert_eq!(bkts[0]["rolledUp"], json!(true));
        assert_eq!(bkts[0]["directionId"], Value::Null);
        assert_eq!(bkts[0]["totalGross"], rub_json(90_000));

        let rev = query("hr.pii_vault.reveal", json!({"vaultId": self.vault_id})).await?;
        assert!(rev["auditId"].as_str().is_some());
        assert!(rev["statutoryCiphertextLen"].as_i64().unwrap_or(0) > 0);
        Ok(())
    }
}
