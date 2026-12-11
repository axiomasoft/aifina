//! Durable assistant intent, terminal evidence and session-bound surrogate dictionaries.
use crate::{
    LogicalType::{
        CanonicalText as Text, DigestBlob, MoneyMinorI64 as Int, PrefixedUlid as Id,
        SignedJcsText as Jcs, UnixEpochMsI64,
    },
    MutabilityPolicy::MutableTenant,
    TableSpec,
    dual_db_ddl_generator::{opt, req, tbl, uq},
};

pub(crate) fn tables() -> Vec<TableSpec> {
    let policy = MutableTenant {
        allow_delete: false,
    };
    vec![
        tbl(
            "cllm_metering_records",
            vec![
                req("run_id", Id),
                req("plan_id", Id),
                req("step", Int).with_check("step >= 0"),
                req("operation_key", Text),
                req("request_fingerprint", Text).with_check("length(request_fingerprint) = 64"),
                req("expires_at_ms", UnixEpochMsI64),
                req("state", Text).with_check(
                    "state IN ('intent','reserved','sending','observed','settled','released')",
                ),
                req("decision", Text).with_check("decision IN ('cloud','local','deterministic')"),
                opt("provider_id", Text),
                opt("provider_terms", Text),
                opt("tx1_id", Id),
                opt("billing_month", Text),
                opt("usage_jcs", Jcs),
                opt("receipt_id", Id),
                req("reserved_microcredits", Int).with_check("reserved_microcredits >= 0"),
                req("captured_microcredits", Int)
                    .with_default("0", "0")
                    .with_check("captured_microcredits BETWEEN 0 AND reserved_microcredits"),
            ],
            policy,
            vec![uq("cllm_metering_key_uq", vec!["org_id", "operation_key"])],
        ),
        tbl(
            "agt_taint_envelope",
            vec![
                req("session_id", Id),
                req("pii_surrogate_vault_cipher", DigestBlob)
                    .with_check("length(pii_surrogate_vault_cipher) >= 40"),
            ],
            policy,
            vec![uq("agt_surrogate_session_uq", vec!["org_id", "session_id"])],
        ),
    ]
}
