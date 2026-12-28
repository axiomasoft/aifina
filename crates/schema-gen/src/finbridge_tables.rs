//! Durable FinBridge receipts, delivery evidence and accounting state.
/// Reconciliation balances whose column namespace changed on installed stores.
pub const RECON_BALANCE_COLUMNS: [&str; 3] = [
    "subledger_exposure_minor",
    "subledger_open_ar_minor",
    "subledger_unapplied_cash_minor",
];
mod accounting;
use crate::{
    ColumnSpec, IndexSpec,
    LogicalType::{
        BoolFlag, BusinessDate as Date, CanonicalText as Text, MoneyMinorI64 as Int,
        PrefixedUlid as Id, SignedJcsText as Jcs,
    },
    MutabilityPolicy::{self, AppendOnlyWorm as Worm, MutableTenant},
    TableSpec,
    dual_db_ddl_generator::{opt, req, tbl, uq, uqw},
};
const MUTABLE: MutabilityPolicy = MutableTenant {
    allow_delete: false,
};
fn scoped(
    name: &'static str,
    mut fields: Vec<ColumnSpec>,
    policy: MutabilityPolicy,
    indexes: Vec<IndexSpec>,
) -> TableSpec {
    fields.insert(0, req("tenant_id", Id));
    let mut t = tbl(name, fields, policy, indexes);
    t.columns[0] = req("id", Id).with_check("substr(id,1,4) = 'ext_'");
    t
}
fn currency() -> ColumnSpec {
    req("currency", Text).with_check("length(currency) = 3")
}
fn stream() -> ColumnSpec {
    req("stream_id", Id)
}
fn cursor() -> ColumnSpec {
    req("cursor_seq", Int).with_check("cursor_seq >= 0")
}
fn version() -> ColumnSpec {
    req("effect_version", Int).with_check("effect_version >= 0")
}
fn source() -> ColumnSpec {
    req("source_fact_ref", Text)
}
fn digest() -> ColumnSpec {
    req("economic_content_sha256", Text).with_check(
        "length(economic_content_sha256) = 71 AND substr(economic_content_sha256,1,7) = 'sha256:'",
    )
}
/// Parent-first generated tables for both fresh installation and forward upgrade.
pub fn tables() -> Vec<TableSpec> {
    let mut tables = vec![
        subscription(),
        economic_identity(),
        quarantine(),
        delivery(),
        inbox_fact(),
    ];
    tables.extend(accounting::tables());
    tables
}

pub(crate) fn append_constraints(t: &TableSpec, out: &mut String) {
    if !t.name.starts_with("finbridge_") {
        return;
    }
    out.push_str(", FOREIGN KEY (org_id) REFERENCES core_organization(id)");
    if t.columns.iter().any(|c| c.name == "stream_id") {
        out.push_str(", FOREIGN KEY (tenant_id,org_id,stream_id) REFERENCES finbridge_stream(tenant_id,org_id,id)");
    }
    match t.name {
        "finbridge_quarantine" => {
            out.push_str(", ");
            out.push_str(ECONOMIC_FK);
        }
        "finbridge_delivery" => out.push_str(", FOREIGN KEY (tenant_id,org_id,stream_id,quarantine_id) REFERENCES finbridge_quarantine(tenant_id,org_id,stream_id,id)"),
        "finbridge_inbox_fact" => out.push_str(", FOREIGN KEY (tenant_id,org_id,stream_id,cursor_seq,source_fact_ref) REFERENCES finbridge_delivery(tenant_id,org_id,stream_id,cursor_seq,source_fact_ref) DEFERRABLE INITIALLY DEFERRED, FOREIGN KEY (org_id,posting_group_id) REFERENCES fin_posting_group(org_id,id)"),
        _ => accounting::constraints(t.name,out)
    }
}

fn subscription() -> TableSpec {
    scoped(
        "finbridge_stream",
        vec![
            req("tenant_ref", Text),
            req("installation_ref", Text),
            req("environment", Text),
            req("seller_ref", Text),
            req("subscriber_ref", Text),
            req("processed_cursor", Int).with_check("processed_cursor >= 0"),
            req("pending_ack_cursor", Int)
                .with_check("pending_ack_cursor BETWEEN confirmed_ack_cursor AND processed_cursor"),
            req("confirmed_ack_cursor", Int).with_check("confirmed_ack_cursor >= 0"),
            opt("ack_receipt_jcs", Jcs)
                .with_check("(confirmed_ack_cursor = 0 OR ack_receipt_jcs IS NOT NULL)"),
            version(),
        ],
        MUTABLE,
        vec![
            uq(
                "uq_finbridge_stream_owner",
                vec!["tenant_id", "org_id", "id"],
            ),
            uq(
                "uq_finbridge_subscription",
                vec![
                    "tenant_id",
                    "org_id",
                    "tenant_ref",
                    "installation_ref",
                    "environment",
                    "seller_ref",
                    "subscriber_ref",
                ],
            ),
        ],
    )
}

/// The opening references the immutable owner/ref/hash tuple directly on both engines.
pub const ECONOMIC_FK: &str = "CONSTRAINT fk_finbridge_economic_identity FOREIGN KEY (tenant_id,org_id,source_fact_ref,economic_content_sha256) REFERENCES finbridge_economic_identity(tenant_id,org_id,source_fact_ref,economic_content_sha256)";

fn economic_identity() -> TableSpec {
    scoped(
        "finbridge_economic_identity",
        vec![source(), digest()],
        Worm,
        vec![
            uq(
                "uq_finbridge_identity_economic",
                vec!["org_id", "source_fact_ref", "economic_content_sha256"],
            ),
            uq(
                "uq_finbridge_identity_owner",
                vec![
                    "tenant_id",
                    "org_id",
                    "source_fact_ref",
                    "economic_content_sha256",
                ],
            ),
        ],
    )
}

fn quarantine() -> TableSpec {
    const ECONOMIC_ID: &str = "economic_content_sha256 IS NULL OR (length(economic_content_sha256)=71 AND substr(economic_content_sha256,1,7)='sha256:' AND source_fact_ref IS NOT NULL)";
    const FINGERPRINT: &str = "(raw_bytes_sha256 IS NULL) <> (economic_content_sha256 IS NULL) AND (raw_bytes_sha256 IS NULL OR length(raw_bytes_sha256)=64)";
    const REASON: &str = "quarantine_reason_code IN ('UNKNOWN_SCHEMA_VERSION','MISSING_ORIGINAL_FACT_REF','DIGEST_MISMATCH','UNMAPPED_ORG','PAYLOAD_CONFLICT_SAME_FACT_REF','VAT_HINT_MISMATCH')";
    const STATUS: &str = "(status='OPEN' AND resolved_at_utc_ms IS NULL AND resolved_version IS NULL AND resolved_cursor IS NULL) OR (status='REPLAYED_RESOLVED' AND resolved_at_utc_ms IS NOT NULL AND resolved_version IS NOT NULL AND resolved_version > effect_version AND resolved_cursor IS NOT NULL AND resolved_cursor >= cursor_seq)";
    scoped(
        "finbridge_quarantine",
        vec![
            stream(),
            cursor(),
            opt("source_fact_ref", Text),
            opt("economic_content_sha256", Text).with_check(ECONOMIC_ID),
            opt("raw_bytes_sha256", Text).with_check(FINGERPRINT),
            req("raw_envelope_jcs", Jcs),
            req("signature_evidence_jcs", Jcs),
            req("quarantine_reason_code", Text).with_check(REASON),
            opt("currency", Text),
            opt("ar_delta_minor", Int),
            opt("cash_delta_minor", Int),
            opt("delta_basis_jcs", Jcs),
            req("opened_at_utc_ms", Int),
            version(),
            opt("resolved_at_utc_ms", Int),
            opt("resolved_version", Int),
            opt("resolved_cursor", Int),
            req("status", Text).with_check(STATUS),
        ],
        MUTABLE,
        vec![
            uqw(
                "uq_finbridge_quarantine_active",
                vec![
                    "tenant_id",
                    "org_id",
                    "stream_id",
                    "source_fact_ref",
                    "economic_content_sha256",
                ],
                "economic_content_sha256 IS NOT NULL AND status = 'OPEN'",
            ),
            uq(
                "uq_finbridge_quarantine_stream_id",
                vec!["tenant_id", "org_id", "stream_id", "id"],
            ),
            IndexSpec {
                name: "idx_finbridge_quarantine_open",
                columns: vec!["tenant_id", "org_id", "stream_id", "cursor_seq"],
                unique: false,
                where_clause: Some("status = 'OPEN'"),
            },
        ],
    )
}

fn delivery() -> TableSpec {
    const OUTCOME: &str = "outcome IN ('POSTED','DUPLICATE','QUARANTINED') AND (outcome='QUARANTINED')=(quarantine_id IS NOT NULL) AND (source_fact_ref IS NOT NULL OR outcome='QUARANTINED')";
    scoped(
        "finbridge_delivery",
        vec![
            stream(),
            cursor(),
            opt("source_fact_ref", Text),
            req("raw_envelope_jcs", Jcs),
            req("signature_evidence_jcs", Jcs),
            opt("quarantine_id", Id),
            req("outcome", Text).with_check(OUTCOME),
        ],
        Worm,
        vec![
            IndexSpec {
                name: "idx_finbridge_delivery_opening",
                columns: vec![
                    "tenant_id",
                    "org_id",
                    "stream_id",
                    "quarantine_id",
                    "cursor_seq",
                ],
                unique: false,
                where_clause: Some("quarantine_id IS NOT NULL"),
            },
            uq(
                "uq_finbridge_delivery_cursor",
                vec!["tenant_id", "org_id", "stream_id", "cursor_seq"],
            ),
            uq(
                "uq_finbridge_delivery_ref",
                vec![
                    "tenant_id",
                    "org_id",
                    "stream_id",
                    "cursor_seq",
                    "source_fact_ref",
                ],
            ),
        ],
    )
}

fn inbox_fact() -> TableSpec {
    const STATE: &str = "processing_state IN ('RECEIVED','POSTED_GL','QUARANTINED') AND (processing_state <> 'POSTED_GL' OR posting_group_id IS NOT NULL)";
    const KIND: &str = "fact_kind IN ('payment.captured','refund.succeeded','invoice.issued','credit_note.issued','write_off.recorded','allocation.applied','allocation.reversed','exposure.over_refund','exposure.over_capture','exposure.discrepancy')";
    scoped(
        "finbridge_inbox_fact",
        vec![
            stream(),
            cursor(),
            source(),
            digest(),
            req("spec_revision", Text)
                .with_check("spec_revision IN ('2026-10','2026-12','2027-01')"),
            req("fact_kind", Text).with_check(KIND),
            req("schema_version", Text),
            req("payload_jcs", Jcs),
            currency(),
            opt("posting_group_id", Id),
            req("processing_state", Text).with_check(STATE),
            req("received_at_utc_ms", Int),
            req("vat_rule_jcs", Jcs),
            req("hint_codes_jcs", Jcs),
            req("advance_vat_hints_jcs", Jcs),
        ],
        Worm,
        vec![
            uq("uq_finbridge_fact_ref", vec!["org_id", "source_fact_ref"]),
            uq(
                "uq_finbridge_scoped_ref",
                vec!["tenant_id", "org_id", "source_fact_ref"],
            ),
            uq(
                "uq_finbridge_fact_currency",
                vec!["tenant_id", "org_id", "source_fact_ref", "currency"],
            ),
        ],
    )
}

// A resolution may set exactly its status and three cutoffs, once.
pub(crate) fn append_history_guards(t: &TableSpec, out: &mut String, pg: bool) {
    let n = t.name;
    if n == "finbridge_quarantine" {
        let immutable = t
            .columns
            .iter()
            .filter(|c| {
                !matches!(
                    c.name,
                    "status" | "resolved_at_utc_ms" | "resolved_version" | "resolved_cursor"
                )
            })
            .map(|c| format!("NEW.{0} IS DISTINCT FROM OLD.{0}", c.name))
            .collect::<Vec<_>>()
            .join(" OR ");
        let invalid =
            format!("OLD.status <> 'OPEN' OR NEW.status <> 'REPLAYED_RESOLVED' OR {immutable}");
        if pg {
            out.push_str(&format!(
                "CREATE OR REPLACE TRIGGER trg_finbridge_opening_update BEFORE UPDATE ON public.{n} FOR EACH ROW WHEN ({invalid}) EXECUTE FUNCTION axioma.fn_worm_append_only_guard();\n\
                 CREATE OR REPLACE TRIGGER trg_finbridge_opening_delete BEFORE DELETE ON public.{n} FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();\n"
            ));
        } else {
            // CDC upserts supply the whole incoming row. Admit the same one-way transition
            // on a PK conflict, even though its BEFORE INSERT trigger fires first.
            let invalid_insert = invalid.replace("OLD.", "prior.");
            out.push_str(&format!(
                "CREATE TRIGGER IF NOT EXISTS trg_finbridge_opening_update BEFORE UPDATE ON {n} WHEN {invalid} BEGIN SELECT RAISE(ABORT,'ERR_WORM_IMMUTABLE'); END;\n\
                 CREATE TRIGGER IF NOT EXISTS trg_finbridge_opening_delete BEFORE DELETE ON {n} BEGIN SELECT RAISE(ABORT,'ERR_WORM_IMMUTABLE'); END;\n\
                 CREATE TRIGGER IF NOT EXISTS trg_{n}_no_replace BEFORE INSERT ON {n} WHEN EXISTS (SELECT 1 FROM {n} prior WHERE prior.org_id=NEW.org_id AND ((prior.id=NEW.id AND ({invalid_insert})) OR (prior.tenant_id=NEW.tenant_id AND prior.stream_id=NEW.stream_id AND prior.source_fact_ref=NEW.source_fact_ref AND prior.economic_content_sha256=NEW.economic_content_sha256 AND prior.status='OPEN' AND NEW.status='OPEN'))) BEGIN SELECT RAISE(ABORT,'ERR_WORM_IMMUTABLE'); END;\n"
            ));
        }
    }
    // SQLite REPLACE can implicitly delete a conflicting row without running delete triggers.
    if !pg {
        let collision = match n {
            "finbridge_economic_identity" => {
                "source_fact_ref=NEW.source_fact_ref AND economic_content_sha256=NEW.economic_content_sha256"
            }
            "finbridge_fact_posting_group" => "posting_group_id=NEW.posting_group_id",
            "finbridge_delivery" => {
                "tenant_id=NEW.tenant_id AND stream_id=NEW.stream_id AND cursor_seq=NEW.cursor_seq"
            }
            _ => return,
        };
        out.push_str(&format!("CREATE TRIGGER IF NOT EXISTS trg_{n}_no_replace BEFORE INSERT ON {n} WHEN EXISTS (SELECT 1 FROM {n} WHERE org_id=NEW.org_id AND (id=NEW.id OR ({collision}))) BEGIN SELECT RAISE(ABORT,'ERR_WORM_IMMUTABLE'); END;\n"));
    }
}
