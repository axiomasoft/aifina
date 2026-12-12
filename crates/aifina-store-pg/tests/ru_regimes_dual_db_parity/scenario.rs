//! One command sequence and one independent oracle for both production hosts.
use super::{Call, OrgId, TestResult, Value, json};
use aifina_core::{PrefixedUlid, TaxId};
use aifina_testkit::{
    month_close_fixtures::{
        close_elections_json, december_stage_data, primary_memo_payload, rub_json as rub,
    },
    vat_scenario::fixtures::{BUYER_CONTRACT, BUYER_PARTY},
};
use std::collections::BTreeMap;

const LOSS: &str = "ru.regimes.osno.loss_pool.record";
const SETTLE: &str = "ru.regimes.ausn.settle";
const PATENT: &str = "ru.regimes.psn.evaluate";
const CLOSE: &str = "ledger.month_close.run";
pub(super) const AUSN: &str = "tax_01J0000000000000000000000A";
pub(super) const PSN: &str = "tax_01J0000000000000000000000B";

#[derive(Debug)]
pub(super) struct Receipt {
    pub id: String,
    pub aggregate: String,
    pub replay: bool,
}

#[derive(Debug, thiserror::Error)]
#[error("{0} {1}: {2}")]
pub(super) struct Failure(pub u16, pub String, pub String);

pub(super) struct Client<W, Q> {
    pub write: W,
    pub read: Q,
}

pub(super) struct Records {
    pub unit: String,
    pub losses: [String; 2],
    pub patent: String,
    pub markup: Receipt,
    pub close: Receipt,
    pub submitted: i64,
}

fn markup(tag: &str, submit: bool) -> Call {
    Call::new(
        SETTLE,
        tag,
        json!({
            "filing_unit_id":AUSN, "period_month":"2026-03", "ausn_object":"INCOME_MINUS_EXP_20",
            "is_ausn_authorized_bank":true, "avg_headcount":3, "branches_count":0,
            "ytd_income_before_month":rub(0), "prior_loss_pool":rub(0),
            "operations":[{"amount":rub(100_000_000),"classification":"TAXABLE_INC","confirmed":true},
                          {"amount":rub(95_000_000),"classification":"TAXABLE_EXP","confirmed":true}],
            "submit_markup":submit, "submitted_on":"2026-04-07"
        }),
    )
}

fn period() -> Value {
    json!({"bookCode":"RSBU","postingPeriod":"2026-06"})
}

impl<W, Q> Client<W, Q>
where
    W: AsyncFn(Call) -> Result<Receipt, Failure>,
    Q: AsyncFn(&str, Value) -> Result<Value, String>,
{
    async fn fresh(&self, call: Call) -> TestResult<Receipt> {
        let key = call.key;
        let receipt = (self.write)(call)
            .await
            .map_err(|e| format!("{key}: {e}"))?;
        assert!(!receipt.replay, "{key}");
        Ok(receipt)
    }

    async fn reject(&self, call: Call, status: u16, code: &str) -> TestResult {
        let err = (self.write)(call).await.err().ok_or("command succeeded")?;
        assert_eq!((err.0, err.1.as_str()), (status, code), "{err}");
        Ok(())
    }

    pub(super) async fn prepare(&self, pack: &Value) -> TestResult<String> {
        for (tag, profile) in [
            (
                "statutory",
                include_str!("../../../../packs/ru/data/coa/rsbu_94n_baseline.jcs.json"),
            ),
            (
                "management",
                aifina_ledger::domain::coa::MGMT_BASELINE_PROFILE_JCS,
            ),
        ] {
            self.fresh(Call::new(
                "coa.profile.bootstrap",
                tag,
                json!({"profileJcs":profile,"currency":"RUB","effectiveOn":"2024-01-01"}),
            ))
            .await?;
        }
        self.fresh(Call::new("tax.install_pack", "install", pack.clone()))
            .await?;
        let unit = self
            .fresh(Call::new(
                "tax.provision_filing_unit",
                "unit",
                json!({"packCode":"pack.ru.vat.2026","preset":"ru_osno_vat_22",
                "period":"2026-Q2","start":"2026-04-01","end":"2026-06-30"}),
            ))
            .await?;
        TaxId::parse(&unit.aggregate)?;
        Ok(unit.aggregate)
    }

    async fn ledger_inputs(&self) -> TestResult {
        let dir = "dir_01J00000000000000000000002";
        let art = "art_01J00000000000000000000002";
        for (key, tag, body) in [
            (
                "org.direction.create",
                "direction",
                json!({"id":dir,"name":"Sales"}),
            ),
            (
                "org.article.create",
                "article",
                json!({"id":art,"name":"Revenue","articleKind":"PNL_REV","nuDeductibleMode":"DEDUCTIBLE_100","isSensitive":false}),
            ),
            (
                "ledger.month_close.policy.configure",
                "policy",
                json!({"effectiveOn":"2026-06-30","elections":close_elections_json()}),
            ),
        ] {
            self.fresh(Call::new(key, tag, body)).await?;
        }
        let mut versions = BTreeMap::new();
        for (book, code) in [
            ("RSBU", "62.01"),
            ("RSBU", "90.01.1"),
            ("MGMT", "M.AR"),
            ("MGMT", "M.REV"),
        ] {
            let av = (self.read)("coa.account.as_of", json!({
                "code":code,"bookScope":book,"slice":{"validOn":"2026-06-15","knownAtMs":4_000_000_000_000_i64}
            })).await?;
            versions.insert(code, av["id"].as_str().ok_or("account version")?.to_owned());
        }
        let memo = primary_memo_payload(
            &versions,
            "2026-06-15",
            "2026-Q2",
            dir,
            art,
            BUYER_PARTY,
            BUYER_CONTRACT,
            "62.01",
            "90.01.1",
            "M.AR",
            "M.REV",
            500_000,
            500_000,
            None,
        );
        self.fresh(Call::new("ledger.post_manual_memo", "sales", memo))
            .await?;
        let ids = [
            "ast_01J00000000000000000000001",
            "ast_01J00000000000000000000002",
            "ast_01J00000000000000000000003",
        ]
        .map(String::from);
        let mut stage = december_stage_data(dir, art, &ids);
        stage["vat170"]["taxableRevenueMinor"] = rub(500_000);
        // The loss cap offsets 250,000 of taxable profit. Recognize 62,500 deferred tax.
        let mut object = stage["deferredTaxObjects"][0].take();
        object["openingTdMinor"] = rub(0);
        object["carryingBuMinor"] = rub(250_000);
        stage["deferredTaxObjects"] = json!([object]);
        let mut inputs = period();
        inputs["stageData"] = stage;
        self.fresh(Call::new("ledger.month_close.inputs.set", "inputs", inputs))
            .await?;
        Ok(())
    }

    pub(super) async fn exercise(&self, org: &OrgId, unit: String) -> TestResult<Records> {
        let loss = |tag, year, amount| {
            Call::new(
                LOSS,
                tag,
                json!({
                    "filing_unit_id":unit,"origin_tax_year":year,"original_loss":rub(amount)
                }),
            )
        };
        self.reject(loss("zero", 2024, 0), 422, "aifina.tax.regimes_invalid")
            .await?;
        let mut missing = loss("missing", 2024, 0);
        missing.body["filing_unit_id"] = json!(TaxId::generate());
        self.reject(missing, 404, "aifina.tax.filing_unit_not_found")
            .await?;
        // Reverse insertion order distinguishes FIFO by year from insertion order.
        let newer = self.fresh(loss("newer", 2025, 200_000)).await?;
        let older = self.fresh(loss("older", 2024, 100_000)).await?;
        let losses = [older.aggregate, newer.aggregate];
        self.losses(org, &unit, &losses, false).await?;

        let patent = |tag, prior| {
            Call::new(
                PATENT,
                tag,
                json!({
                    "filing_unit_id":PSN,"patent_number":"PAT-2026","oktmo":"45000000",
                    "activity_code":"47.11","tax_year":2026,"valid_from":"2026-01-01","valid_to":"2026-12-31",
                    "potential_annual_income":rub(100_000_000),"prior_year_combined_income":rub(prior),
                    "insurance_reduction":rub(300_000)
                }),
            )
        };
        self.reject(
            patent("cap", 2_000_000_001),
            422,
            "aifina.tax.psn_cross_limit_breached",
        )
        .await?;
        let accepted = self.fresh(patent("issue", 2_000_000_000)).await?;

        let draft = self.fresh(markup("draft", false)).await?;
        let mut late = markup("late", true);
        late.body["submitted_on"] = json!("2026-04-08");
        self.reject(late, 422, "aifina.tax.ausn_markup_deadline_missed")
            .await?;
        let before = (self.read)("ru.regimes.ausn_settlement", json!({})).await?;
        let row = &before["settlements"][0];
        assert_eq!(row["status"], "DRAFT");
        assert_eq!(row["localProjectedTax"], rub(3_000_000));
        assert_eq!(row.get("markupSubmittedAt"), Some(&Value::Null));
        let sent = self.fresh(markup("submit", true)).await?;
        assert_eq!(sent.aggregate, draft.aggregate);
        let submitted = (self.read)("ru.regimes.ausn_settlement", json!({})).await?["settlements"]
            [0]["markupSubmittedAt"]
            .as_i64()
            .ok_or("missing submission time")?;
        assert!(submitted > 0);

        self.ledger_inputs().await?;
        let mut wrong = period();
        wrong["functionalCurrency"] = json!("USD");
        self.reject(
            Call::new(CLOSE, "currency", wrong),
            422,
            "aifina.ledger.currency_mismatch",
        )
        .await?;
        let close = self.fresh(Call::new(CLOSE, "close", period())).await?;
        PrefixedUlid::parse_with_prefix("mcr", &close.aggregate)?;
        let records = Records {
            unit,
            losses,
            patent: accepted.aggregate,
            markup: sent,
            close,
            submitted,
        };
        self.verify(org, &records).await?;
        Ok(records)
    }

    pub(super) async fn restart(&self, org: &OrgId, records: &Records) -> TestResult {
        self.verify(org, records).await?;
        for (call, original) in [
            (markup("submit", true), &records.markup),
            (Call::new(CLOSE, "close", period()), &records.close),
        ] {
            let replay = (self.write)(call).await?;
            assert!(replay.replay);
            assert_eq!(replay.id, original.id);
            assert_eq!(replay.aggregate, original.aggregate);
        }
        let mut duplicate = markup("duplicate", true);
        duplicate.body["is_ausn_authorized_bank"] = json!(false);
        self.reject(duplicate, 409, "aifina.tax.ausn_period_already_settled")
            .await?;
        self.verify(org, records).await
    }

    async fn losses(&self, org: &OrgId, unit: &str, ids: &[String; 2], closed: bool) -> TestResult {
        let expected = if closed {
            [
                (2024, 100_000, 100_000, 0, "EXHAUSTED"),
                (2025, 200_000, 150_000, 50_000, "OPEN"),
            ]
        } else {
            [
                (2024, 100_000, 0, 100_000, "OPEN"),
                (2025, 200_000, 0, 200_000, "OPEN"),
            ]
        };
        let rows = (self.read)("ru.regimes.loss_pool", json!({})).await?;
        assert_eq!(rows["lossPool"].as_array().map(Vec::len), Some(2));
        for (i, (year, original, used, left, status)) in expected.into_iter().enumerate() {
            let row = &rows["lossPool"][i];
            assert_eq!(row["orgId"], org.as_str());
            assert_eq!(row["filingUnitId"], unit);
            assert_eq!(row["id"], ids[i]);
            assert_eq!(row["originTaxYear"], year);
            assert_eq!(row["originalLoss"], rub(original));
            assert_eq!(row["utilizedLoss"], rub(used));
            assert_eq!(row["remainingLoss"], rub(left));
            assert_eq!(row["status"], status);
        }
        Ok(())
    }

    async fn verify(&self, org: &OrgId, r: &Records) -> TestResult {
        self.losses(org, &r.unit, &r.losses, true).await?;
        let patents = (self.read)("ru.regimes.patent_registry", json!({})).await?;
        assert_eq!(patents["patents"].as_array().map(Vec::len), Some(1));
        let p = &patents["patents"][0];
        assert_eq!(p["id"], r.patent);
        assert_eq!(p["filingUnitId"], PSN);
        assert_eq!(p["patentNumber"], "PAT-2026");
        assert_eq!(p["status"], "ACTIVE");
        assert_eq!(p["calculatedPatentTax"], rub(6_000_000));
        assert_eq!(p["pay1"], rub(2_000_000));
        assert_eq!(p["pay1DueOn"], "2026-03-31");
        assert_eq!(p["pay2"], rub(4_000_000));
        assert_eq!(p["pay2DueOn"], "2026-12-31");
        assert_eq!(p["insuranceReduction1112021"], rub(300_000));
        let settlements = (self.read)("ru.regimes.ausn_settlement", json!({})).await?;
        assert_eq!(settlements["settlements"].as_array().map(Vec::len), Some(1));
        let s = &settlements["settlements"][0];
        assert_eq!(s["id"], r.markup.aggregate);
        assert_eq!(s["filingUnitId"], AUSN);
        assert_eq!(s["status"], "MARKUP_SUBMITTED");
        assert_eq!(s["periodMonth"], "2026-03");
        assert_eq!(s["localProjectedTax"], rub(3_000_000));
        assert_eq!(s["sfrInjury"], rub(24_658));
        assert_eq!(s.get("fnsCalculatedTax"), Some(&Value::Null));
        assert_eq!(s["bankMarkupDeadlineOn"], "2026-04-07");
        assert_eq!(s["paymentDueOn"], "2026-04-25");
        assert_eq!(s["markupSubmittedAt"], r.submitted);
        let runs = (self.read)("fin.month_close_run", period()).await?;
        assert_eq!(runs["runs"].as_array().map(Vec::len), Some(1));
        let run = &runs["runs"][0];
        assert_eq!(run["id"], r.close.aggregate);
        assert_eq!(run["status"], "SUCCEEDED");
        assert_eq!(run["pbu18IdentityResidual"], rub(0));
        let stages: Vec<String> =
            serde_json::from_str(run["completedStagesJcs"].as_str().ok_or("stages")?)?;
        assert_eq!(
            &stages[12..],
            [
                "STAGE8_CURRENT_TAX",
                "STAGE9_DEFERRED_TAX",
                "STAGE10_FINALIZE"
            ]
        );
        Ok(())
    }
}
