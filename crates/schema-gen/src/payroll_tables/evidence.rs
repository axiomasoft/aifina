//! Durable payroll egress evidence keyed by tenant and by the legal document's identity.

use super::{Id, IndexSpec, Jcs, Policy, RlsConfig, TableSpec, Text, col, opt};

pub(super) fn delivery_claim() -> TableSpec {
    TableSpec {
        schema: "public",
        name: "hr_efs1_delivery_claim",
        columns: vec![
            col("org_id", Id),
            col("id", Id),
            col("actor_id", Id),
            col("idempotency_key", Text),
            col("xml_vaulter_ref", Text),
            opt("delivery_jcs", Jcs),
        ],
        primary_key: vec!["org_id", "id"],
        mutability: Policy::MutableTenant {
            allow_delete: false,
        },
        rls: RlsConfig::tenant(),
        indexes: vec![IndexSpec {
            name: "hr_efs1_delivery_key_uq",
            columns: vec!["org_id", "idempotency_key"],
            unique: true,
            where_clause: None,
        }],
        sync_class: crate::SyncClass::ClassBDocuments,
        dialect_scope: crate::DialectScope::DualDb,
        constraints: vec![],
    }
}

pub(super) fn npd_receipt() -> TableSpec {
    TableSpec {
        schema: "public",
        name: "pay_npd_receipt",
        columns: vec![
            col("org_id", Id),
            col("id", Id),
            col("fns_receipt_uuid", Text).with_check("fns_receipt_uuid = lower(fns_receipt_uuid)"),
            col("confirmation_jcs", Jcs),
            opt("consumed_by_register_id", Id),
        ],
        primary_key: vec!["org_id", "id"],
        mutability: Policy::MutableTenant {
            allow_delete: false,
        },
        rls: RlsConfig::tenant(),
        indexes: vec![IndexSpec {
            name: "pay_npd_receipt_uuid_uq",
            columns: vec!["org_id", "fns_receipt_uuid"],
            unique: true,
            where_clause: None,
        }],
        sync_class: crate::SyncClass::ClassBDocuments,
        dialect_scope: crate::DialectScope::DualDb,
        constraints: vec![],
    }
}
