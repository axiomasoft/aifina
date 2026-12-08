//! Column and index declarations for tax returns.
use super::*;
pub(super) fn tax_return_snapshot() -> (Vec<C>, Vec<IndexSpec>) {
    let columns = vec![
req("id", Id),
req("org_id", Id),
req("filing_unit_id", Id),
req("form_code", Text),
req("reporting_period", Text),
req("status", Text).with_check("status IN ('DRAFT_CHECKED','REJECTED','READY_FOR_SIGN','FILED_LOCKED')"),
req("cel_critical_refusal_count", Int).with_check("cel_critical_refusal_count >= 0 AND (status IN ('DRAFT_CHECKED','REJECTED') OR cel_critical_refusal_count = 0)"),
req("pack_id", Id),
req("pack_sha256", Text).with_check("length(pack_sha256) = 64"),
req("rule_snapshot_hash", Text).with_check("length(rule_snapshot_hash) = 64"),
req("regional_overlays_jcs", Jcs),
req("engine_version", Text),
req("xsd_sha256", Text).with_check("length(xsd_sha256) = 64"),
req("cel_rules_sha256", Text).with_check("length(cel_rules_sha256) = 64"),
req("knowledge_cutoff_at", Int),
            req("input_snapshot_jcs", Jcs),
req("input_snapshot_sha256", Text).with_check("length(input_snapshot_sha256) = 64"),
opt("base_snapshot_id", Id),
req("exported_stale_pack", Flag),
    ];
    (columns, vec![])
}
pub(super) fn tax_return_file() -> (Vec<C>, Vec<IndexSpec>) {
    (
        vec![
            req("id", Id),
            req("org_id", Id),
            req("snapshot_id", Id),
            req("encoding", Text),
            req("content_sha256", Text).with_check("length(content_sha256) = 64"),
            req("payload", Blob),
        ],
        vec![],
    )
}
pub(super) fn tax_control_finding() -> (Vec<C>, Vec<IndexSpec>) {
    (
        vec![
            req("id", Id),
            req("org_id", Id),
            req("snapshot_id", Id),
            req("rule_code", Text),
            req("severity", Text),
            req("detail", Text),
        ],
        vec![],
    )
}
pub(super) fn tax_pack_apply_log() -> (Vec<C>, Vec<IndexSpec>) {
    (
        vec![
            req("id", Id),
            req("org_id", Id),
            req("pack_code", Text),
            req("semver", Text),
            req("content_sha256", Text).with_check("length(content_sha256) = 64"),
            req("golden_passed", Flag),
            req("recorded_at_ms", Int),
        ],
        vec![],
    )
}
pub(super) fn tax_amendment_proposal() -> (Vec<C>, Vec<IndexSpec>) {
    (
        vec![
            req("id", Id),
            req("org_id", Id),
            req("event_id", Id),
            req("period_lock_id", Id),
            req("pack_sha256", Text).with_check("length(pack_sha256) = 64"),
            req("rule_snapshot_hash", Text).with_check("length(rule_snapshot_hash) = 64"),
            req("proposed_snapshot_hash", Text).with_check("length(proposed_snapshot_hash) = 64"),
            req("recorded_at_ms", Int),
        ],
        vec![],
    )
}
