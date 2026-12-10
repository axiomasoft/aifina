use super::*;
use aifina_bridges::finbridge::{AppliedReceipt, ValidatedFact, VatRule};
use aifina_core::canonicalize_jcs_string;
use aifina_ledger::domain::journal::sealed::SealedGroup;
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
        self.insert_receipt_with_groups(stream, fact, receipt, group, &[], received_ms)
            .await
    }

    /// Store the primary and any further journal results from this fact's posting transaction.
    pub(super) async fn insert_receipt_with_groups(
        &mut self,
        stream: &str,
        fact: &ValidatedFact,
        receipt: &AppliedReceipt,
        primary: &str,
        additional: &[SealedGroup],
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
                primary.into(),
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
        .await?;
        self.register_group(fact, primary).await?;
        for posting in additional {
            self.bind_posting_group(fact, posting).await?;
        }
        Ok(())
    }

    /// The posting adapter supplies the group from its local journal result in this UoW.
    pub(super) async fn bind_posting_group(
        &mut self,
        fact: &ValidatedFact,
        posting: &SealedGroup,
    ) -> Result<()> {
        self.register_group(fact, posting.id.as_str()).await
    }

    async fn register_group(&mut self, fact: &ValidatedFact, group: &str) -> Result<()> {
        if fact.org_id() != &self.scope.org_id {
            return Err(invalid("posting group owner outside transaction scope"));
        }
        let reference = fact.details().source_fact_ref.as_str();
        self.db.lock(self.scope.org_id.as_str(), group).await?;
        let row = self
            .rows(
                include_str!("../../../sql/finbridge/sealed_group_owner.sql"),
                [
                    reference.into(),
                    group.into(),
                    fact.economic_content_sha256().into(),
                ],
            )
            .await?
            .pop()
            .ok_or_else(|| invalid("missing scoped receipt or sealed group"))?;
        match row.get("source_fact_ref") {
            Some(owner) if owner == reference => Ok(()),
            Some(_) => Err(invalid("posting group already belongs to another fact")),
            None => self.write(
                "INSERT INTO finbridge_fact_posting_group (tenant_id, org_id, id, source_fact_ref, posting_group_id)
                 VALUES ($1, $2, $3, $4, $5)",
                [id()?.into(), reference.into(), group.into()],
            ).await,
        }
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
