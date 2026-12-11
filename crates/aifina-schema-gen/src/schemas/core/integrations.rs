//! `AxiomaIntegrationsSchema`: Dual-DB (`PG 19 Paired FORCE RLS` <-> `SQLite 3.54 STRICT`)
//! tables for the universal external integrations hub (`axioma-integrations`):
//! - `integ_webhook_receipt`: Standard Webhooks replay & payload-fingerprint guard
//! - `integ_poll_cursor`: per-stream cursor CAS & integer rate-limit backoff state
//! - `integ_sibling_jti_claim`: 60s single-use sibling launch JTI replay registry
//! - `integ_fact_subscription`: canonical cross-product fact bus subscriptions & watermarks

use crate::dual_db_ddl_generator::{
    DialectScope, LogicalType as T, MutabilityPolicy, NamedConstraint, RlsConfig, SchemaNamespace,
    SyncClass, TableSpec, ix, opt, req, uq,
};
use crate::schemas::SchemaModule;

/// Dual-DB table names contributed by [`AxiomaIntegrationsSchema`].
pub const INTEGRATIONS_TABLES: [&str; 4] = [
    "integ_webhook_receipt",
    "integ_poll_cursor",
    "integ_sibling_jti_claim",
    "integ_fact_subscription",
];

/// Composable [`SchemaModule`] for `axioma-integrations` Dual-DB persistence.
pub struct AxiomaIntegrationsSchema;

impl SchemaModule for AxiomaIntegrationsSchema {
    fn module_id(&self) -> &'static str {
        "core.axioma_integrations"
    }

    fn namespace(&self) -> SchemaNamespace {
        SchemaNamespace::Core
    }

    fn tables(&self) -> Vec<TableSpec> {
        integrations_tables()
    }
}

/// Returns the 4 Dual-DB `TableSpec` definitions for `axioma-integrations`.
#[must_use]
pub fn integrations_tables() -> Vec<TableSpec> {
    let mut_del = MutabilityPolicy::MutableTenant { allow_delete: true };
    let mut_no_del = MutabilityPolicy::MutableTenant {
        allow_delete: false,
    };

    vec![
        // 1. Standard Webhooks replay & payload-digest registry
        TableSpec {
            schema: "public",
            name: "integ_webhook_receipt",
            columns: vec![
                req("org_id", T::PrefixedUlid),
                req("id", T::PrefixedUlid),
                req("provider_code", T::CanonicalText)
                    .with_check("length(trim(provider_code)) > 0"),
                req("webhook_id", T::CanonicalText).with_check("length(trim(webhook_id)) > 0"),
                req("signature_scheme", T::CanonicalText),
                req("payload_sha256", T::CanonicalText).with_check("length(payload_sha256) = 64"),
                req("received_at_utc_ms", T::UnixEpochMsI64),
                req("expires_at_utc_ms", T::UnixEpochMsI64),
            ],
            primary_key: vec!["org_id", "id"],
            mutability: mut_del,
            rls: RlsConfig::tenant(),
            indexes: vec![
                uq(
                    "uq_integ_webhook_receipt_provider_id",
                    vec!["org_id", "provider_code", "webhook_id"],
                ),
                ix(
                    "idx_integ_webhook_receipt_expiry",
                    vec!["org_id", "expires_at_utc_ms"],
                ),
            ],
            sync_class: SyncClass::ClassDLocalDerived,
            dialect_scope: DialectScope::DualDb,
            constraints: vec![
                NamedConstraint::dual(
                    "chk_integ_webhook_receipt_scheme",
                    "CHECK (signature_scheme IN ('HMAC_SHA256','ED25519'))",
                ),
                NamedConstraint::dual(
                    "chk_integ_webhook_receipt_window",
                    "CHECK (expires_at_utc_ms >= received_at_utc_ms)",
                ),
            ],
        },
        // 2. Cursor-based polling & rate-limit backoff state with optimistic CAS
        TableSpec {
            schema: "public",
            name: "integ_poll_cursor",
            columns: vec![
                req("org_id", T::PrefixedUlid),
                req("connector_key", T::CanonicalText)
                    .with_check("length(trim(connector_key)) > 0"),
                req("stream_key", T::CanonicalText).with_check("length(trim(stream_key)) > 0"),
                req("cursor_phase", T::CanonicalText),
                req("cursor_jcs", T::SignedJcsText),
                req("cursor_version", T::UnixEpochMsI64)
                    .with_default("1", "1")
                    .with_check("cursor_version >= 1"),
                req("next_poll_after_sec", T::UnixEpochMsI64)
                    .with_default("0", "0")
                    .with_check("next_poll_after_sec >= 0"),
                req("consecutive_failures", T::UnixEpochMsI64)
                    .with_default("0", "0")
                    .with_check("consecutive_failures >= 0"),
                req("updated_at_utc_ms", T::UnixEpochMsI64),
            ],
            primary_key: vec!["org_id", "connector_key", "stream_key"],
            mutability: mut_no_del,
            rls: RlsConfig::tenant(),
            indexes: vec![ix(
                "idx_integ_poll_cursor_due",
                vec!["org_id", "next_poll_after_sec"],
            )],
            sync_class: SyncClass::ClassDLocalDerived,
            dialect_scope: DialectScope::DualDb,
            constraints: vec![NamedConstraint::dual(
                "chk_integ_poll_cursor_phase",
                "CHECK (cursor_phase IN ('INITIAL','OFFSET','OPAQUE_TOKEN','ASYNC_JOB','ARTIFACT_READY','COMPLETED'))",
            )],
        },
        // 3. 60-second single-use sibling launch JTI replay guard
        TableSpec {
            schema: "public",
            name: "integ_sibling_jti_claim",
            columns: vec![
                req("org_id", T::PrefixedUlid),
                req("jti", T::CanonicalText).with_check("length(trim(jti)) > 0"),
                req("issuer", T::CanonicalText).with_check("length(trim(issuer)) > 0"),
                req("sibling_policy_epoch", T::UnixEpochMsI64)
                    .with_check("sibling_policy_epoch >= 0"),
                req("correlation_id", T::PrefixedUlid),
                req("claimed_at_utc_ms", T::UnixEpochMsI64),
                req("expires_at_utc_ms", T::UnixEpochMsI64),
            ],
            primary_key: vec!["org_id", "jti"],
            mutability: mut_del,
            rls: RlsConfig::tenant(),
            indexes: vec![ix(
                "idx_integ_sibling_jti_claim_expiry",
                vec!["org_id", "expires_at_utc_ms"],
            )],
            sync_class: SyncClass::ClassDLocalDerived,
            dialect_scope: DialectScope::DualDb,
            constraints: vec![NamedConstraint::dual(
                "chk_integ_sibling_jti_claim_window",
                "CHECK (expires_at_utc_ms > claimed_at_utc_ms)",
            )],
        },
        // 4. Canonical cross-product fact bus subscriptions & dispatch watermarks
        TableSpec {
            schema: "public",
            name: "integ_fact_subscription",
            columns: vec![
                req("org_id", T::PrefixedUlid),
                req("id", T::PrefixedUlid),
                req("subscriber_key", T::CanonicalText)
                    .with_check("length(trim(subscriber_key)) > 0"),
                req("fact_topic", T::CanonicalText),
                opt("direction_id", T::PrefixedUlid),
                req("status", T::CanonicalText).with_default("'ACTIVE'", "'ACTIVE'"),
                opt("last_fact_id", T::PrefixedUlid),
                opt("last_dispatched_at_utc_ms", T::UnixEpochMsI64),
                req("created_at_utc_ms", T::UnixEpochMsI64),
                req("updated_at_utc_ms", T::UnixEpochMsI64),
            ],
            primary_key: vec!["org_id", "id"],
            mutability: mut_no_del,
            rls: RlsConfig::tenant(),
            indexes: vec![
                uq(
                    "uq_integ_fact_subscription_key",
                    vec!["org_id", "subscriber_key", "fact_topic"],
                ),
                ix(
                    "idx_integ_fact_subscription_topic",
                    vec!["org_id", "fact_topic", "status"],
                ),
            ],
            sync_class: SyncClass::ClassCMasterData,
            dialect_scope: DialectScope::DualDb,
            constraints: vec![
                NamedConstraint::dual(
                    "chk_integ_fact_subscription_topic",
                    "CHECK (fact_topic LIKE 'urn:axioma:fact:%@v%')",
                ),
                NamedConstraint::dual(
                    "chk_integ_fact_subscription_status",
                    "CHECK (status IN ('ACTIVE','PAUSED','DISABLED'))",
                ),
            ],
        },
    ]
}
