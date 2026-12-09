use super::*;
use aifina_bridges::finbridge::{AppliedReceipt, ValidatedFact, VatRule};
use aifina_core::canonicalize_jcs_string;
use serde::Deserialize;

#[derive(Deserialize)]
struct Header<'a> {
    #[serde(rename = "factType")]
    kind: &'a str,
    schema: &'a str,
}
impl<D: TaxStorePort> FinBridgeStore<D> {
    /// Seal the receipt under the original delivery position, retaining all accepted advance hints.
    pub async fn insert_receipt(
        &mut self,
        stream: &str,
        fact: &ValidatedFact,
        receipt: &AppliedReceipt,
        group: &str,
        received_ms: i64,
    ) -> Result<()> {
        let f = fact.details();
        if fact.org_id() != &self.scope.org_id
            || fact.economic_content_sha256() != receipt.economic_digest
        {
            return Err(invalid("receipt owner or economic digest mismatch"));
        }
        let raw = std::str::from_utf8(fact.canonical_bytes()).map_err(invalid)?;
        let header: Header<'_> = serde_json::from_str(raw).map_err(invalid)?;
        let hints = receipt.advance_vat_hints.iter().collect::<Vec<_>>();
        self.write(
            include_str!("../../../sql/finbridge/insert_receipt.sql"),
            [
                id()?.into(),
                stream.into(),
                f.cursor_seq.into(),
                f.source_fact_ref.as_str().into(),
                receipt.economic_digest.as_str().into(),
                f.spec_revision.as_str().into(),
                header.kind.into(),
                header.schema.into(),
                raw.into(),
                f.money.currency.as_str().into(),
                group.into(),
                received_ms.into(),
                canonicalize_jcs_string(&receipt.vat_rule.pinned)
                    .map_err(invalid)?
                    .into(),
                canonicalize_jcs_string(&receipt.vat_rule.hint_codes)
                    .map_err(invalid)?
                    .into(),
                canonicalize_jcs_string(&hints).map_err(invalid)?.into(),
                f.installation_ref.as_str().into(),
                f.environment.as_str().into(),
                f.seller_ref.as_str().into(),
            ],
        )
        .await
    }
    /// Historical rule and advance-specific accepted hints, independent of remaining lots.
    pub async fn receipt(&mut self, reference: &str) -> Result<Option<AppliedReceipt>> {
        let rows = self
            .rows(
                include_str!("../../../sql/finbridge/read_receipt.sql"),
                [reference.into()],
            )
            .await?;
        rows.first()
            .map(|r| {
                let hints: Vec<_> =
                    serde_json::from_str(&r["advance_vat_hints_jcs"]).map_err(invalid)?;
                Ok(AppliedReceipt {
                    economic_digest: r["economic_content_sha256"].clone(),
                    vat_rule: VatRule {
                        pinned: serde_json::from_str(&r["vat_rule_jcs"]).map_err(invalid)?,
                        hint_codes: serde_json::from_str(&r["hint_codes_jcs"]).map_err(invalid)?,
                    },
                    advance_vat_hints: hints.into_iter().collect(),
                })
            })
            .transpose()
    }
    /// Record a sealed journal line and its actual group and open item at the effect cutoff.
    pub async fn record_line(
        &mut self,
        reference: &str,
        line: &str,
        fx: Option<&str>,
        cursor: i64,
        version: i64,
    ) -> Result<()> {
        self.write(
            include_str!("../../../sql/finbridge/record_line.sql"),
            [
                id()?.into(),
                reference.into(),
                line.into(),
                cursor.into(),
                version.into(),
                fx.unwrap_or_default().into(),
            ],
        )
        .await
    }
    /// Actual posted groups and lines visible through a historical effects version.
    pub async fn provenance(
        &mut self,
        reference: &str,
        cursor: i64,
        version: i64,
    ) -> Result<Vec<Row>> {
        self.rows(
            include_str!("../../../sql/finbridge/read_provenance.sql"),
            [reference.into(), cursor.into(), version.into()],
        )
        .await
    }
}
