//! `AxiomaEdoSchema`: Universal Dual-DB EDO baseline tables (`edo_mailbox`, `edo_envelope`,
//! `edo_sign_challenge`).
//!
//! 100% jurisdiction-agnostic and product-agnostic (`0` country tokens, `0` product names).
//! Compiles identically to PostgreSQL 19 (`Pg18Compat`, Paired `FORCE RLS`) and SQLite 3.54 `STRICT`.

use crate::dual_db_ddl_generator::{
    ColumnSpec, DialectScope, LogicalType as T, MutabilityPolicy, NamedConstraint, RlsConfig,
    SchemaNamespace, SyncClass, TableSpec, ix, opt, req, uq,
};
use crate::schemas::SchemaModule;

/// Canonical universal EDO baseline table names owned by [`AxiomaEdoSchema`].
pub const AXIOMA_EDO_TABLES: [&str; 3] = ["edo_mailbox", "edo_envelope", "edo_sign_challenge"];

/// Composable [`SchemaModule`] for universal EDO mailboxes, envelopes, and WYSIWYS signing challenges.
pub struct AxiomaEdoSchema;

impl SchemaModule for AxiomaEdoSchema {
    fn module_id(&self) -> &'static str {
        "core.axioma_edo"
    }

    fn namespace(&self) -> SchemaNamespace {
        SchemaNamespace::Core
    }

    fn tables(&self) -> Vec<TableSpec> {
        edo_tables()
    }
}

/// Returns the dependency-ordered [`TableSpec`] definitions for [`AxiomaEdoSchema`].
#[must_use]
pub fn edo_tables() -> Vec<TableSpec> {
    let mut_no_del = MutabilityPolicy::MutableTenant {
        allow_delete: false,
    };

    vec![
        // 1. Per-organization EDO operator mailbox registry + CAS cursor checkpoint.
        TableSpec {
            schema: "public",
            name: "edo_mailbox",
            columns: vec![
                req("org_id", T::PrefixedUlid),
                req("id", T::PrefixedUlid),
                req("operator_code", T::CanonicalText)
                    .with_check("length(trim(operator_code)) > 0"),
                req("box_id", T::CanonicalText).with_check("length(trim(box_id)) > 0"),
                opt("endpoint_uri", T::CanonicalText),
                opt("cursor_jcs", T::SignedJcsText),
                req("overlap_window_seconds", T::UnixEpochMsI64)
                    .with_default("60", "60")
                    .with_check("overlap_window_seconds BETWEEN 0 AND 4294967295"),
                req("status", T::CanonicalText).with_default("'ACTIVE'", "'ACTIVE'"),
                req("updated_at_ms", T::UnixEpochMsI64).with_check("updated_at_ms >= 0"),
                ColumnSpec::soft_delete_tombstone(),
                ColumnSpec::unknown_fields(),
            ],
            primary_key: vec!["org_id", "id"],
            mutability: mut_no_del,
            rls: RlsConfig::tenant(),
            indexes: vec![uq(
                "uq_edo_mailbox_org_operator_box",
                vec!["org_id", "operator_code", "box_id"],
            )],
            sync_class: SyncClass::ClassCMasterData,
            dialect_scope: DialectScope::DualDb,
            constraints: vec![
                NamedConstraint::dual(
                    "chk_edo_mailbox_status",
                    "CHECK (status IN ('ACTIVE','PAUSED','DISABLED'))",
                ),
                NamedConstraint::dual(
                    "fk_edo_mailbox_org",
                    "FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT",
                ),
            ],
        },
        // 2. Universal inbound/outbound EDO transport envelope + immutable custody references.
        TableSpec {
            schema: "public",
            name: "edo_envelope",
            columns: vec![
                req("org_id", T::PrefixedUlid),
                req("id", T::PrefixedUlid),
                req("mailbox_id", T::PrefixedUlid),
                req("operator_code", T::CanonicalText)
                    .with_check("length(trim(operator_code)) > 0"),
                req("box_id", T::CanonicalText).with_check("length(trim(box_id)) > 0"),
                opt("document_id", T::PrefixedUlid),
                req("direction", T::CanonicalText),
                req("counterparty_participant_id", T::CanonicalText)
                    .with_check("length(trim(counterparty_participant_id)) > 0"),
                opt("message_id", T::CanonicalText),
                opt("entity_id", T::CanonicalText)
                    .with_check("(message_id IS NULL) = (entity_id IS NULL)"),
                req("state", T::CanonicalText),
                req("custody_refs_jcs", T::SignedJcsText).with_default("'[]'", "'[]'"),
                opt("metadata_jcs", T::SignedJcsText),
                req("updated_at_ms", T::UnixEpochMsI64).with_check("updated_at_ms >= 0"),
                ColumnSpec::soft_delete_tombstone(),
                ColumnSpec::unknown_fields(),
            ],
            primary_key: vec!["org_id", "id"],
            mutability: mut_no_del,
            rls: RlsConfig::tenant(),
            indexes: vec![
                uq(
                    "uq_edo_envelope_org_operator_entity",
                    vec![
                        "org_id",
                        "operator_code",
                        "box_id",
                        "message_id",
                        "entity_id",
                    ],
                ),
                ix(
                    "idx_edo_envelope_org_state",
                    vec!["org_id", "state", "updated_at_ms"],
                ),
            ],
            sync_class: SyncClass::ClassBDocuments,
            dialect_scope: DialectScope::DualDb,
            constraints: vec![
                NamedConstraint::dual(
                    "chk_edo_envelope_direction",
                    "CHECK (direction IN ('INBOUND','OUTBOUND'))",
                ),
                NamedConstraint::dual(
                    "chk_edo_envelope_state",
                    "CHECK (state IN ('DRAFT','QUEUED','CLAIMED','SENT','RECONCILE_UNKNOWN','FAILED_RETRYABLE','DELIVERED_OPERATOR','COUNTERPARTY_RECEIVED','ACCEPTED','CLARIFICATION_REQUESTED','REJECTED','IN_RECEIVED_RAW','QUARANTINED_BY_OPERATOR','MANDATE_HOLD','ROUTED_TO_CONSUMERS'))",
                ),
                NamedConstraint::dual(
                    "fk_edo_envelope_org",
                    "FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT",
                ),
                NamedConstraint::dual(
                    "fk_edo_envelope_mailbox",
                    "FOREIGN KEY (org_id, mailbox_id) REFERENCES edo_mailbox (org_id, id) ON DELETE RESTRICT",
                ),
            ],
        },
        // 3. Single-use WYSIWYS split-signature challenge & CAdES-XLT1 server upgrade ledger.
        TableSpec {
            schema: "public",
            name: "edo_sign_challenge",
            columns: vec![
                req("org_id", T::PrefixedUlid),
                req("id", T::PrefixedUlid),
                req("envelope_id", T::PrefixedUlid),
                req("actor_id", T::PrefixedUlid),
                req("session_id", T::PrefixedUlid),
                req("intent_id", T::PrefixedUlid),
                req("payload_sha256_hex", T::CanonicalText)
                    .with_check("length(payload_sha256_hex) = 64"),
                req("payload_ref", T::CanonicalText).with_check("length(trim(payload_ref)) > 0"),
                req("sas_code", T::CanonicalText).with_check("length(sas_code) = 4"),
                req("transport", T::CanonicalText),
                req("intent_jcs", T::SignedJcsText),
                req("state", T::CanonicalText).with_default("'ISSUED'", "'ISSUED'"),
                req("issued_at_ms", T::UnixEpochMsI64).with_check("issued_at_ms >= 0"),
                req("expires_at_ms", T::UnixEpochMsI64).with_check("expires_at_ms >= issued_at_ms"),
                opt("consumed_at_ms", T::UnixEpochMsI64),
                opt("signature_blob_ref", T::CanonicalText),
                opt("cades_level", T::CanonicalText),
                opt("trusted_tsp_gen_time_ms", T::UnixEpochMsI64),
                ColumnSpec::unknown_fields(),
            ],
            primary_key: vec!["org_id", "id"],
            mutability: mut_no_del,
            rls: RlsConfig::tenant(),
            indexes: vec![
                uq("uq_edo_sign_challenge_intent", vec!["org_id", "intent_id"]),
                ix(
                    "idx_edo_sign_challenge_envelope",
                    vec!["org_id", "envelope_id", "state"],
                ),
            ],
            sync_class: SyncClass::ClassDLocalDerived,
            dialect_scope: DialectScope::DualDb,
            constraints: vec![
                NamedConstraint::dual(
                    "chk_edo_sign_challenge_transport",
                    "CHECK (transport IN ('native_messaging','loopback_http_fallback'))",
                ),
                NamedConstraint::dual(
                    "chk_edo_sign_challenge_state",
                    "CHECK (state IN ('ISSUED','CONSUMED','UPGRADED','EXPIRED'))",
                ),
                NamedConstraint::dual(
                    "chk_edo_sign_challenge_ttl_cap",
                    "CHECK ((expires_at_ms - issued_at_ms) BETWEEN 1000 AND 120000)",
                ),
                NamedConstraint::dual(
                    "fk_edo_sign_challenge_org",
                    "FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT",
                ),
                NamedConstraint::dual(
                    "fk_edo_sign_challenge_envelope",
                    "FOREIGN KEY (org_id, envelope_id) REFERENCES edo_envelope (org_id, id) ON DELETE RESTRICT",
                ),
            ],
        },
    ]
}
