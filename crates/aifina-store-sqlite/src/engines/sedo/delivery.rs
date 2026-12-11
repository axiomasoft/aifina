//! Dispatch only a committed 10110 claim; reconcile an uncertain outcome by its effect key.
use super::conflict;
use crate::engines::tks::delivery::{OperatorEndpoint, send};
use aifina_core::{OrgId, PrefixedUlid, ProblemDetails};
use aifina_ports::EgressPort;

pub use crate::engines::tks::delivery::Claim;
/// Claim/ack operations return after the writer transaction has committed.
pub trait DeliveryStore {
    /// Reserve once per organization and effect key.
    fn claim(
        &self,
        org: &OrgId,
        key: &PrefixedUlid,
    ) -> impl Future<Output = Result<Claim, ProblemDetails>> + Send;
    /// Durably acknowledge the matching operator receipt.
    fn acknowledge(
        &self,
        org: &OrgId,
        key: &PrefixedUlid,
        receipt: &[u8],
    ) -> impl Future<Output = Result<(), ProblemDetails>> + Send;
}
/// Send through the host's GOST mTLS gateway or look up a receipt after an uncertain send.
pub async fn deliver(
    store: &impl DeliveryStore,
    org: &OrgId,
    key: &PrefixedUlid,
    endpoint: &OperatorEndpoint,
    egress: &dyn EgressPort,
) -> Result<(), ProblemDetails> {
    endpoint.validate()?;
    let response = match store.claim(org, key).await? {
        Claim::Complete => return Ok(()),
        Claim::Lookup => egress
            .lookup_delivery_receipt(org, key.as_str())
            .await?
            .ok_or_else(|| conflict("pending operator receipt"))?,
        Claim::Send(body) => {
            let bytes = body.into_bytes();
            send(egress, org, key.as_str(), "SFR_SEDO", endpoint, bytes).await?
        }
    };
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Receipt {
        effect_key: PrefixedUlid,
    }
    let receipt: Receipt =
        serde_json::from_slice(&response.body_bytes).map_err(crate::engines::bad_pack)?;
    if !(200..300).contains(&response.status_code) || receipt.effect_key != *key {
        return Err(conflict("unmatched SEDO receipt"));
    }
    store.acknowledge(org, key, &response.body_bytes).await
}
