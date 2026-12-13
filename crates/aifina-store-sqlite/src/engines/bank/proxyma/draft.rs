//! Shared draft validation for the worker and the interactive port.
use super::*;

pub(super) fn decode_draft(
    response: &EgressResponse,
) -> Result<BankDraftUploadReceipt, ProblemDetails> {
    let receipt = decode(response)?;
    validate_receipt(&receipt)?;
    Ok(receipt)
}

impl Connector<'_> {
    pub(super) async fn upload(
        &self,
        proof: &HumanActorProof,
        order: &ValidatedPaymentOrder58n,
    ) -> Result<EgressResponse, ProblemDetails> {
        verify_order(self.ctx, proof, self.evidence, order, self.now / 1000)?;
        let Operation::Draft {
            order: reserved,
            form_jcs,
        } = &self.work.operation
        else {
            return Err(upstream());
        };
        if **reserved != *order || self.work.job.as_str() != order.order_id.as_str() {
            return Err(upstream());
        }
        let status = self.profile()?.draft_status();
        let url = self.draft_url()?;
        let bytes =
            aifina_treasury::payments::draft_only_enforcer::DraftOnlyEgressEnforcer::prepare(
                url.path(),
                form_jcs.as_bytes(),
                status,
            )
            .map_err(|_| upstream())?;
        let data: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| upstream())?;
        if serde_json::from_value::<ValidatedPaymentOrder58n>(data.clone())
            .map_err(|_| upstream())?
            != *order
        {
            return Err(upstream());
        }
        self.call("draft.upload", &data).await
    }
}
