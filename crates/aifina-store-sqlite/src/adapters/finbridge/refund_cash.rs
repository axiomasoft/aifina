//! A refund reverses historical net cash. Assess the resulting turnover under the dated filing unit.
use super::{
    settlement::{Advance, document, unique},
    *,
};
use aifina_bridges::finbridge::{DatedAmount, PostingPlan};
use aifina_core::{BusinessDate, JournalEntryId, Money, TaxId, canonicalize_jcs_string};
use aifina_tax::{
    adapters::{dispatch::PackHost, events, records::TaxContext},
    domain::pack::{Manifest, PackData},
    ports::CountryTaxPackRunner,
};
use serde::Deserialize;
use serde_json::{Value, json};

impl<D: JournalTx> FinBridgeStore<D> {
    pub(super) async fn refund_cash(
        &mut self,
        ctx: &TenantCtx,
        p: &PostingPlan,
        a: &Advance,
        entry: &JournalEntryId,
        income: &DatedAmount,
        now: i64,
    ) -> Result<()> {
        let date = income.date;
        let year = i64::from(date.inner().year());
        let delta = p
            .lot
            .as_ref()
            .ok_or_else(|| invalid("missing historical refund delta"))?;
        self.db.lock(ctx.org_id.as_str(), a.unit.as_str()).await?;
        let row = unique(
            self.rows(
                include_str!("../../../sql/finbridge/refund_cash_assessment.sql"),
                [
                    a.unit.as_str().into(),
                    document(p)?.as_str().into(),
                    a.item.as_str().into(),
                    format!("{year:04}-01-01").into(),
                    format!("{:04}-01-01", year - 1).into(),
                    now.into(),
                    (-delta.gross.minor).into(),
                    (-delta.vat.minor).into(),
                    format!("{year:04}-12-31").into(),
                ],
            )
            .await?,
            "signed refund filing policy",
        )?;
        let ccy = income.amount.currency;
        let money = |s: &str| Money::new(s.parse().map_err(invalid)?, ccy).map_err(invalid);
        let turnover = |key: &str| {
            money(&row[key])?
                .checked_add(income.amount)
                .map_err(invalid)
        };
        let ytd = turnover("ytd")?;
        let live = turnover("live")?;
        let prior = row.get("prior").map(|v| money(v)).transpose()?;
        let data: PackData = serde_json::from_str(&row["pack_data_jcs"]).map_err(invalid)?;
        let manifest: Manifest = serde_json::from_str(&row["manifest_jcs"]).map_err(invalid)?;
        let settings: Value = serde_json::from_str(&row["settings"]).map_err(invalid)?;
        let installed = crate::engines::usn::mode(&row["regime"])
            .ok_or_else(|| invalid("refund requires simplified filing unit"))?;
        let current = crate::engines::usn::assessment_mode(&row["mode"], installed);
        let choice = if current == "EXEMPT_145" {
            settings["usnVatElection"].as_str().unwrap_or(current)
        } else {
            current
        };
        let batch = json!({"operation":"ASSESS","event_date":date,"current_vat_mode":current,"chosen_vat_mode":choice,
            "cash_receipt":Money::zero(ccy),"ytd_before_receipt":ytd,"prior_year_income":prior,
            "headcount":settings["headcount"],"residual_assets":settings["residualAssets"],"catalog_attrs":data.catalog_attrs});
        let module = self.db.module(ctx.org_id.as_str(), &row["pack"]).await?;
        let digest = manifest
            .wasm_module_sha256
            .ok_or_else(|| invalid("missing USN component digest"))?;
        let mut runner = aifina_tax_host::CountryPackHost.component(
            &module,
            &digest,
            ctx.org_id.as_str(),
            now,
        )?;
        let output = runner.run_period_procedure(
            "RU_USN_THRESHOLD_EVAL",
            &canonicalize_jcs_string(&batch).map_err(invalid)?,
        )?;
        #[derive(Deserialize)]
        struct Delta {
            metadata: String,
        }
        #[derive(Deserialize)]
        struct Assessment {
            vat_mode: String,
            effective_from: BusinessDate,
            ytd_income_ex_vat: Money,
        }
        let [result]: [Delta; 1] = serde_json::from_str(&output).map_err(invalid)?;
        let assessment: Assessment = serde_json::from_str(&result.metadata).map_err(invalid)?;
        if assessment.ytd_income_ex_vat != ytd {
            return Err(invalid("refund turnover differs from signed assessment"));
        }
        let event = events::commit(
            &mut self.db,
            ctx,
            &TaxContext {
                filing_unit_id: a.unit.clone(),
                source_doc_id: document(p)?.clone(),
            },
            &format!("{}:tax", p.source_fact_ref),
            Some(&row["window"]),
            now,
        )
        .await?;
        self.write(
            include_str!("../../../sql/finbridge/refund_cash_book.sql"),
            [
                TaxId::generate().to_string().into(),
                entry.as_str().into(),
                year.into(),
                i64::from((date.inner().month() - 1) / 3 + 1).into(),
                row["number"].as_str().into(),
                income.amount.minor.into(),
                assessment.vat_mode.into(),
                assessment.effective_from.to_string().into(),
                ytd.minor.into(),
                event.aggregate_id.as_str().into(),
            ],
        )
        .await?;
        self.write("UPDATE tax_threshold_state SET gross_amount_minor=$5,status=CASE WHEN $5>threshold_minor THEN 'BREACHED' ELSE 'BELOW' END,breached_at_ms=CASE WHEN $5>threshold_minor THEN COALESCE(breached_at_ms,$6) ELSE NULL END WHERE org_id=$2 AND filing_unit_id=$3 AND window_key=$4 AND EXISTS(SELECT 1 FROM tax_filing_unit u WHERE u.org_id=$2 AND u.tenant_id=$1 AND u.id=$3)",
            [a.unit.as_str().into(),row["window"].as_str().into(),live.minor.into(),now.into()]).await
    }
}
