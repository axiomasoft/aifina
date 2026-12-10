use super::*;
use aifina_bridges::finbridge::{AppliedReceipt, PostingPlan, ValidatedFact};
use aifina_core::{JournalEntryId, TaxId, canonicalize_jcs_string};
use aifina_ledger::domain::coa::BookScope;
use aifina_pack_ru_connector::{
    usn::{self, SelectedCash},
    vat::rounded_advance::{RegisteredAdvance, RoundedAdvanceCapture},
};
use serde_json::json;

pub(super) fn statutory_entry(group: &SealedGroup) -> Result<&JournalEntryId> {
    group
        .posting
        .entries
        .iter()
        .zip(&group.identities)
        .find(|(entry, _)| entry.book_code == BookScope::Rsbu)
        .map(|(_, identity)| &identity.id)
        .ok_or_else(|| invalid("missing sealed statutory entry"))
}

impl<D: JournalTx> FinBridgeStore<D> {
    pub(super) async fn capture(
        &mut self,
        ctx: &TenantCtx,
        fact: &ValidatedFact,
        plan: &PostingPlan,
        cash: &SealedGroup,
        extra: Option<&SealedGroup>,
        now: i64,
    ) -> Result<RegisteredAdvance> {
        let lot = plan
            .lot
            .as_ref()
            .ok_or_else(|| invalid("missing capture lot"))?;
        let doc = plan
            .dimensions
            .legal_document
            .as_ref()
            .ok_or_else(|| invalid("missing capture document"))?;
        let contract = plan
            .dimensions
            .contract
            .as_ref()
            .ok_or_else(|| invalid("missing advance contract"))?;
        let item = PrefixedUlid::generate("oit").map_err(invalid)?;
        let rule = &plan.vat_rule.pinned;
        let rounding = serde_json::to_value(rule.rounding).map_err(invalid)?;
        let cash_entry = statutory_entry(cash)?;
        let vat_entry = (lot.vat.minor != 0)
            .then(|| statutory_entry(extra.unwrap_or(cash)))
            .transpose()?;
        let args = [
            item.as_str().into(),
            doc.as_str().into(),
            plan.dimensions.buyer.as_str().into(),
            contract.as_str().into(),
            cash_entry.as_str().into(),
            vat_entry.map_or("", JournalEntryId::as_str).into(),
            plan.posting_date.to_string().into(),
            lot.gross.currency.as_str().into(),
            lot.gross.minor.into(),
            lot.vat.minor.into(),
            rule.rate.num().into(),
            rule.rate.den().into(),
            rounding
                .as_str()
                .ok_or_else(|| invalid("invalid rounding"))?
                .into(),
            now.into(),
            format!("{}/{}", rule.rate.num(), rule.rate.den()).into(),
        ];
        self.write(
            include_str!("../../../sql/finbridge/open_advance.sql"),
            args,
        )
        .await?;
        let rows = self
            .rows(
                include_str!("../../../sql/finbridge/capture_unit.sql"),
                [
                    doc.as_str().into(),
                    rule.rule_version_id.as_str().into(),
                    now.into(),
                ],
            )
            .await?;
        let [row] = rows.as_slice() else {
            return Err(invalid("missing or ambiguous filing unit for capture"));
        };
        let unit = TaxId::parse(&row["unit"]).map_err(invalid)?;
        if row["regime"].starts_with("ru_usn_") != plan.income.is_some() {
            return Err(invalid("income plan differs from installed filing regime"));
        }
        let receipt = AppliedReceipt::from(plan);
        let source_key = &plan.source_fact_ref;
        let cash_event = if let Some(income) = &plan.income {
            let selected = SelectedCash {
                filing_unit: unit.clone(),
                document: doc.clone(),
                group: cash.id.clone(),
                entry: cash_entry.clone(),
                settlement_channel: fact
                    .details()
                    .settlement_channel
                    .clone()
                    .ok_or_else(|| invalid("missing capture channel"))?,
                bank_date: income.date,
                income: income.amount,
                // The cash API checks the filing period's complete quote hash; the
                // receipt retains the distinct ledger projection of this rule version.
                policy: aifina_ledger::domain::periods::statutory_policy::PinnedTaxRate {
                    rule_snapshot_hash: row["rule_snapshot_hash"].clone(),
                    ..rule.clone()
                },
            };
            let raw = usn::commit_selected_cash(
                &mut self.db,
                &aifina_tax_host::CountryPackHost,
                ctx,
                &selected,
                &format!("{source_key}:tax"),
                now,
                D::STANDALONE,
            )
            .await?;
            #[derive(serde::Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct CashEvent {
                aggregate_id: TaxId,
            }
            Some(
                serde_json::from_str::<CashEvent>(&raw)
                    .map_err(invalid)?
                    .aggregate_id,
            )
        } else {
            None
        };
        let body = json!({"filingUnitId":unit,"sourceDocId":doc,"buyerPartyId":plan.dimensions.buyer,"contractId":contract,
            "openItemId":item,"invoiceKind":"ADVANCE_ASCHF","number":row["number"],"kvoCode":plan.vat_entry.as_ref().ok_or_else(||invalid("missing VAT plan"))?.kvo});
        let registered: RegisteredAdvance = if vat_entry.is_some() && cash_event.is_none() {
            let raw = self
                .db
                .vat(ctx, "ru.vat.advance.open", &body, source_key, now)
                .await?
                .ok_or_else(|| invalid("missing advance VAT receipt"))?;
            serde_json::from_str(&raw).map_err(invalid)?
        } else {
            let register = AdvanceRegister {
                capture: RoundedAdvanceCapture {
                    fact,
                    receipt: &receipt,
                    unit: &unit,
                    item: &item,
                    group: &cash.id,
                    entry: cash_entry,
                },
                document: doc,
                positive_request: vat_entry
                    .map(|_| canonicalize_jcs_string(&body))
                    .transpose()
                    .map_err(invalid)?,
                cash_event,
            };
            self.db.register_advance(ctx, &register, now).await?
        };
        if registered.source_entry_id != *vat_entry.unwrap_or(cash_entry) {
            return Err(invalid("advance register linked a different journal entry"));
        }
        Ok(registered)
    }
}

impl<D: JournalTx> FinBridgeStore<D> {
    /// Resolve the original source chain from the receipt, even after the active pack changes.
    pub(super) async fn verify_capture(
        &mut self,
        fact: &ValidatedFact,
        receipt: &AppliedReceipt,
    ) -> Result<RegisteredAdvance> {
        use aifina_pack_ru_connector::vat::codec::rate_code_from_rule;
        use aifina_tax::{
            adapters::records::TaxContext,
            domain::{
                entry_kind::EntryKind,
                pack::PackData,
                quote::{Quote, Rule, rule_hash},
            },
        };
        let f = fact.details();
        let gross = f.ledger_money().map_err(invalid)?;
        let pin = &receipt.vat_rule.pinned;
        let vat = aifina_core::Money::new(
            aifina_core::apply_rational_rate(gross.minor, pin.rate, pin.rounding)
                .map_err(invalid)?,
            gross.currency,
        )
        .map_err(invalid)?;
        let rows = self
            .rows(
                include_str!("../../../sql/finbridge/verify_advance_source.sql"),
                [
                    f.source_fact_ref.as_str().into(),
                    pin.rule_version_id.as_str().into(),
                    gross.currency.as_str().into(),
                    gross.minor.into(),
                    vat.minor.into(),
                    f.economic_date.to_string().into(),
                    canonicalize_jcs_string(pin).map_err(invalid)?.into(),
                    fact.economic_content_sha256().into(),
                    aifina_pack_ru_connector::vat::vat_books_1137_service::vat_period_for_date(
                        f.economic_date,
                    )
                    .into(),
                ],
            )
            .await?;
        let [r] = rows.as_slice() else {
            return Err(invalid("missing or ambiguous registered advance chain"));
        };
        let (input, _, rules, quote): (
            TaxContext,
            serde::de::IgnoredAny,
            BTreeMap<TaxId, Rule>,
            Quote,
        ) = serde_json::from_str(&r["context_snapshot_jcs"]).map_err(invalid)?;
        let pack: PackData = serde_json::from_str(&r["pack_data_jcs"]).map_err(invalid)?;
        let installed: Rule = serde_json::from_str(&r["rule_jcs"]).map_err(invalid)?;
        let code = &installed.rule_code;
        let num = installed.rate_num;
        let den = installed.rate_den;
        let rate_code = rate_code_from_rule(Some((code, num, den)))?;
        let [leg] = quote.legs.as_slice() else {
            return Err(invalid("expected one matched advance quote leg"));
        };
        let historical = rules
            .get(&leg.rule_id)
            .ok_or_else(|| invalid("missing matched historical rule"))?;
        let signed = pack.rules.iter().filter(|rule| {
            rule.valid_from <= f.economic_date && rule.valid_to.is_none_or(|d| d > f.economic_date)
        });
        if super::snapshot::decode_rate(r, code, f.economic_date)? != *pin
            || r["tax_code"] != *code
            || installed.entry_kind != EntryKind::TaxAdvance
            || code != &format!("ru.vat.{num}_{den}.advance")
            || (num, den, installed.rounding_mode) != (pin.rate.num(), pin.rate.den(), pin.rounding)
            || r["vat_rate_code"] != rate_code
            || !receipt
                .vat_rule
                .hint_codes
                .contains(&format!("VAT_{num}_{den}"))
            || rule_hash([historical])? != rule_hash([&installed])?
            || rule_hash(signed)? != quote.rule_snapshot_hash
            || rule_hash(rules.values())? != quote.rule_snapshot_hash
            || r["rule_snapshot_hash"] != quote.rule_snapshot_hash
            || input.source_doc_id.as_str() != r["source_doc_id"]
            || input.filing_unit_id.as_str() != r["filing_unit_id"]
            || quote.basis.amount != gross
            || quote.basis.reporting_amount != gross
            || leg.rule_id.as_str() != pin.rule_version_id.as_str()
            || leg.entry_kind != EntryKind::TaxAdvance
            || leg.base != gross
            || leg.reporting_base != gross
            || leg.tax != vat
            || leg.reporting_tax != vat
        {
            return Err(invalid(
                "committed advance quote differs from historical capture policy",
            ));
        }
        Ok(RegisteredAdvance {
            invoice_id: TaxId::parse(&r["invoice"]).map_err(invalid)?,
            tax_event_id: TaxId::parse(&r["event"]).map_err(invalid)?,
            source_entry_id: JournalEntryId::parse(&r["source_entry_id"]).map_err(invalid)?,
            sales_book_row_id: TaxId::parse(&r["sales"]).map_err(invalid)?,
            advance_ledger_id: TaxId::parse(&r["ledger"]).map_err(invalid)?,
        })
    }
}
