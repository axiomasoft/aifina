//! Product-independent host command wire types. The signature covers the full JCS command.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Release {
    pub product_code: String,
    pub image_ref: String,
    pub env_prefix: String,
    pub control_plane_schema: String,
    pub base_domain: String,
    pub env_template: BTreeMap<String, String>,
    pub port: u16,
    pub health_program: String,
    pub health_argument: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Order {
    pub origin_order_line_id: String,
    pub tenant_id: String,
    pub org_id: String,
    pub instance_id: String,
    pub slug: String,
    pub release: Release,
}

#[derive(Copy, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(crate) enum Action {
    ReserveInstance,
    CreateDatabase,
    CommitPlacement,
    ApplyEntitlement,
    AdmitRuntime,
    PublishRoute,
}

impl Action {
    pub(crate) fn transition(self) -> (&'static str, &'static str) {
        match self {
            Self::ReserveInstance => ("PAYMENT_CONFIRMED", "INSTANCE_RESERVED"),
            Self::CreateDatabase => ("INSTANCE_RESERVED", "DATABASE_READY"),
            Self::CommitPlacement => ("DATABASE_READY", "PLACEMENT_COMMITTED"),
            Self::ApplyEntitlement => ("PLACEMENT_COMMITTED", "ENTITLEMENT_APPLIED"),
            Self::AdmitRuntime => ("ENTITLEMENT_APPLIED", "RUNTIME_ADMITTED"),
            Self::PublishRoute => ("RUNTIME_ADMITTED", "ROUTE_READY"),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct HostDeployCommandV1 {
    pub operation_id: String,
    pub action: Action,
    pub order: Order,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Envelope {
    pub command: HostDeployCommandV1,
    pub signature_ed25519_hex: String,
}

#[derive(Serialize)]
pub(crate) struct HostDeployReceiptV1<'a> {
    pub operation_id: &'a str,
    pub payload_sha256: &'a str,
    pub state: &'a str,
    pub idempotent_replay: bool,
}
