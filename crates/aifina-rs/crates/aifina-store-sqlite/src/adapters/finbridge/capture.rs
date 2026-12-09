use super::*;
use aifina_bridges::finbridge::PostingPlan;
use aifina_core::JournalEntryId;
use aifina_ledger::domain::coa::BookScope;
use serde_json::json;

fn statutory_entry(group: &SealedGroup) -> Result<&JournalEntryId> {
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
        plan: &PostingPlan,
        cash: &SealedGroup,
        vat: &SealedGroup,
        now: i64,
    ) -> Result<()> {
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
        let args = [
            item.as_str().into(),
            doc.as_str().into(),
            plan.dimensions.buyer.as_str().into(),
            contract.as_str().into(),
            statutory_entry(cash)?.as_str().into(),
            statutory_entry(vat)?.as_str().into(),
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
        ];
        self.write(
            include_str!("../../../sql/finbridge/open_advance.sql"),
            args,
        )
        .await?;
        let rows = self
            .rows(
                include_str!("../../../sql/finbridge/capture_unit.sql"),
                [doc.as_str().into(), rule.rule_version_id.as_str().into()],
            )
            .await?;
        let [row] = rows.as_slice() else {
            return Err(invalid("missing or ambiguous filing unit for capture"));
        };
        if row["regime"].starts_with("ru_usn_") {
            return Err(invalid(
                "capture requires the statutory cash income register",
            ));
        }
        let body = json!({"filingUnitId":row["unit"],"sourceDocId":doc,"buyerPartyId":plan.dimensions.buyer,"contractId":contract,
            "openItemId":item,"invoiceKind":"ADVANCE_ASCHF","number":row["number"],"kvoCode":plan.vat_entry.as_ref().ok_or_else(||invalid("missing VAT plan"))?.kvo});
        let raw = self
            .db
            .vat(
                ctx,
                "ru.vat.advance.open",
                &body,
                &plan.source_fact_ref,
                now,
            )
            .await?
            .ok_or_else(|| invalid("missing advance VAT receipt"))?;
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Advance {
            source_entry_id: JournalEntryId,
            invoice_id: aifina_core::TaxId,
            vat_rate_code: String,
        }
        let result: Advance = serde_json::from_str(&raw).map_err(invalid)?;
        if &result.source_entry_id != statutory_entry(vat)? {
            return Err(invalid("advance register linked a different journal entry"));
        }
        let witnesses = self
            .rows(
                include_str!("../../../sql/finbridge/verify_advance_source.sql"),
                [
                    item.as_str().into(),
                    result.invoice_id.as_str().into(),
                    result.vat_rate_code.into(),
                    rule.rule_version_id.as_str().into(),
                    rule.pack_sha256.as_str().into(),
                ],
            )
            .await?;
        if witnesses.len() != 1 {
            return Err(invalid(
                "VAT register does not match the pinned rule and open item",
            ));
        }
        Ok(())
    }
}
