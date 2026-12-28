//! Execute the committed reservation outside the writer. Only a winning claim can send.
use super::{Claim, DeliveryStore, Operators, Transition};
use aifina_core::{ProblemDetails, TaxId, TenantCtx};
use aifina_ports::{EgressPort, EgressRequest, EgressResponse};

pub(super) async fn dispatch(
    store: &impl DeliveryStore,
    ctx: &TenantCtx,
    id: &TaxId,
    egress: &dyn EgressPort,
    now: i64,
    claim: Claim,
    request: Option<(&Operators, EgressRequest)>,
) -> Result<Option<EgressResponse>, ProblemDetails> {
    let mut claim = claim;
    let mut request = request;
    loop {
        match claim {
            Claim::Complete => return Ok(None),
            Claim::Lookup => {
                let response = egress
                    .lookup_delivery_receipt(&ctx.org_id, id.as_str())
                    .await?
                    .ok_or_else(|| {
                        ProblemDetails::from_code(
                            "aifina.tks.ack_unresolved",
                            "delivery quarantined pending original operator acknowledgement",
                        )
                        .with_status(409)
                    })?;
                return Ok(Some(response));
            }
            Claim::Send(payload) => {
                let invalid = |detail: &str| {
                    ProblemDetails::from_code("aifina.tax.invalid_input", detail).with_status(422)
                };
                let (ops, outbound) = request
                    .filter(|(_, request)| {
                        request.org_id == ctx.org_id
                            && request.headers.get("Idempotency-Key").map(String::as_str)
                                == Some(id.as_str())
                            && request.body_bytes.as_deref() == Some(payload.as_bytes())
                    })
                    .ok_or_else(|| invalid("claim differs from verified signed effect"))?;
                // A writer may have been replaced while the committed claimant was paused.
                // Recheck admission in a short transaction, never across the gateway call.
                match store.transition(ctx, id, Transition::Inspect, now).await? {
                    Claim::Lookup => {}
                    Claim::Complete => return Ok(None),
                    Claim::Send(_) => return Err(invalid("missing committed reservation")),
                }
                let reply = egress.send_signed_or_pinned_request(&outbound).await?;
                // Only Astral can authorize a switch. A standby reply or a lookup
                // can never start another send.
                let Some((change, retry)) = ops.standby(ctx, id, &outbound, &reply)? else {
                    return Ok(Some(reply));
                };
                claim = store.transition(ctx, id, change, now).await?;
                request = Some((ops, retry));
            }
        }
    }
}
