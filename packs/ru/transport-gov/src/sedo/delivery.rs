//! Dispatch only a committed 10110 claim via [`erp_sdk_submission::deliver`].

pub use erp_sdk_submission::{DeliveryClaim as Claim, DeliveryEndpoint, DeliveryStore};
use aifina_core::{OrgId, PrefixedUlid, ProblemDetails};
use aifina_ports::EgressPort;

use super::conflict;
use crate::bad_pack;

/// Send through the host's GOST mTLS gateway or look up a receipt after an uncertain send.
pub async fn deliver(
    store: &impl DeliveryStore,
    org: &OrgId,
    key: &PrefixedUlid,
    endpoint: &DeliveryEndpoint,
    egress: &dyn EgressPort,
) -> Result<(), ProblemDetails> {
    let bytes =
        erp_sdk_submission::deliver(store, org, key, "SFR_SEDO", endpoint, egress, None).await?;
    if bytes.is_empty() {
        return Ok(());
    }
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Receipt {
        effect_key: PrefixedUlid,
    }
    let receipt: Receipt = serde_json::from_slice(&bytes).map_err(bad_pack)?;
    if receipt.effect_key != *key {
        return Err(conflict("unmatched SEDO receipt"));
    }
    Ok(())
}
