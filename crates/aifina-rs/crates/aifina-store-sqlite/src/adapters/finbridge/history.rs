//! Prove the stored delivery chain from genesis or the provisioned signed opening.
use super::{
    service::{Service, SignedCheckpoint, SignedDelivery},
    *,
};
use serde_json::{Value, json};

impl<D: TaxStorePort> FinBridgeStore<D> {
    pub(super) async fn check_history(
        &mut self,
        source: &Service,
        stream: &str,
        p: &StreamProgress,
    ) -> Result<()> {
        let route = source
            .checkpoint_route
            .as_ref()
            .ok_or_else(service::denied)?;
        let mut previous = 0;
        if let Some((cursor, version)) = route.opening {
            if cursor < 0 || cursor > p.processed || version < 0 || version > p.version {
                return Err(invalid("opening checkpoint outside the restored stream"));
            }
            for &currency in &route.currencies {
                let row = self
                    .reconciliation(stream, currency, cursor, version)
                    .await?
                    .ok_or_else(|| invalid("missing signed opening coverage"))?;
                let stored: Value =
                    serde_json::from_str(&row["signed_checkpoint_jcs"]).map_err(invalid)?;
                let proof: SignedCheckpoint =
                    serde_json::from_value(stored["exchange"].clone()).map_err(invalid)?;
                let (balance, exposure) = proof
                    .verify(&source.source, route)
                    .map_err(service::admission_error)?;
                if stored["tenantId"] != self.scope.tenant_id.as_str()
                    || stored["orgId"] != self.scope.org_id.as_str()
                    || stored["subscription"]
                        != json!(source.source.envelope("billium.accounting.request.v1"))
                    || (proof.cursor, proof.version, proof.currency) != (cursor, version, currency)
                    || row["authenticated"] != "1"
                    || row["delta_6201"] != "0"
                    || row["delta_6202"] != "0"
                    || row["open_ar"] != balance.open_ar.minor.to_string()
                    || row["unapplied_cash"] != balance.unapplied_cash.minor.to_string()
                    || row["exposure"] != exposure.minor.to_string()
                {
                    return Err(invalid("opening checkpoint does not cover this stream"));
                }
            }
            previous = cursor;
        }
        while previous < p.processed {
            let rows = self
                .rows(
                    include_str!("../../../sql/finbridge/history.sql"),
                    [stream.into(), previous.into(), p.processed.into()],
                )
                .await?;
            if rows.is_empty() {
                return Err(invalid("incomplete signed delivery history"));
            }
            for row in rows {
                let proof: SignedDelivery =
                    serde_json::from_str(&row["signature_evidence_jcs"]).map_err(invalid)?;
                let member = proof
                    .admit_indexed(&source.source)
                    .map_err(service::admission_error)?;
                if member.previous() != previous
                    || row["cursor"] != member.cursor().to_string()
                    || !row.contains_key("lineage")
                {
                    return Err(invalid("incomplete signed delivery lineage"));
                }
                previous = member.cursor();
            }
        }
        Ok(())
    }
}
