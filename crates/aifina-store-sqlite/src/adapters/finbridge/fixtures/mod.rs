//! Shared scenarios that exercise the concrete signed subscription service.
use super::service::{
    Admission, CheckpointRoute, FinBridgeProducerProfile, Service, SubscriptionSource,
    TrustedSource,
};
use ed25519_dalek::SigningKey;
use std::{collections::BTreeMap, sync::Arc};

pub use aifina_bridges::finbridge::fixtures::{Case, Database, Result, facts};
pub mod matrix;
pub mod retained;
pub mod sql;
mod sqlite;

/// Bind a historical test subscription to the supplied service actor and signer.
#[expect(
    clippy::expect_used,
    reason = "the historical subscription starts on a fixed valid calendar date"
)]
pub fn service(ctx: &aifina_core::TenantCtx, signer: &SigningKey) -> Arc<Service> {
    Arc::new(Service {
        admission: Admission::historical_fixture(),
        checkpoint_route: Some(CheckpointRoute {
            origin: "https://subledger.test".into(),
            pin: "ab".repeat(32),
            kid: "billing".into(),
            key: SigningKey::from_bytes(&[1; 32]).verifying_key(),
            opening: None,
            earliest_date: aifina_core::BusinessDate::new(2026, 1, 1)
                .expect("historical test subscription start"),
            currencies: [aifina_core::CurrencyCode::RUB].into(),
        }),
        awaiting_storage: Default::default(),
        actor: ctx.actor_id.clone(),
        role: ctx.active_role_id.clone(),
        vat_rules: BTreeMap::from([(
            "STANDARD_TAXABLE".into(),
            BTreeMap::from([
                (
                    "ru.vat.20_120.advance.pre2026".into(),
                    vec![
                        "VAT_20_120_ARCHIVE_2025".into(),
                        "VAT_20_ARCHIVE_2025".into(),
                    ],
                ),
                (
                    "ru.vat.22_122.advance".into(),
                    vec!["VAT_22_122".into(), "VAT_22".into()],
                ),
            ]),
        )]),
        simplified_tax: false,
        source: SubscriptionSource {
            profile: FinBridgeProducerProfile::generic(),
            tenant_id: ctx.tenant_id.clone(),
            tenant_ref: "tenant".into(),
            subscriber_ref: "accounting".into(),
            source: TrustedSource {
                org_id: ctx.org_id.clone(),
                installation_ref: "inst_cloud_ru1".into(),
                environment: "prod".into(),
                seller_ref: "seller_example_ooo".into(),
                keys: BTreeMap::from([("billing".into(), signer.verifying_key())]),
            },
        },
    })
}
