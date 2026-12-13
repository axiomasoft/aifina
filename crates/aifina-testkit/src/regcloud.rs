//! Independent upgrade and relational expectations shared by the two store harnesses.
use crate::{tax_history, vat_scenario::fixtures};
use aifina_core::{OrgId, TaxId};
use filing::APPLY;

pub mod filing;

/// Tenant and sibling organization of the frozen archive.
pub const TENANT: &str = "ten_01J00000000000000000000001";
/// Sibling with distinct event and lock keys.
pub const SIBLING: &str = "org_01J00000000000000000000002";
/// First foreign key in the historical proposal.
pub const EVENT: &str = fixtures::P41_EVENT_ID;
/// Second foreign key in the historical proposal.
pub const LOCK: &str = "tax_01J00000000000000000000413";
/// One bad component at a time, with an existing parent under the sibling.
pub const BAD_PROPOSALS: [(&str, &str); 2] = [
    ("tax_01J0000000000000000000042E", LOCK),
    (EVENT, "tax_01J00000000000000000000423"),
];

/// Prior release files, applied without bootstrapping today's catalog.
pub fn predecessor(pg: bool) -> Result<String, std::io::Error> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../migrations")
        .join(if pg { "pg" } else { "sqlite" });
    let mut sql = std::fs::read_to_string(dir.join(aifina_schema_gen::ru_usn_tables::MIGRATION))?;
    sql.push_str(&std::fs::read_to_string(
        dir.join(aifina_schema_gen::ru_regimes_tables::MIGRATION),
    )?);
    Ok(sql)
}

/// Seed the sealed archive and a second unit for real cross-organization references.
pub fn history(pg: bool) -> String {
    let original = fixtures::seed_p41_tax_event_history_sql(pg);
    let sibling = original
        .lines()
        .filter(|l| {
            [
                "tax_pack_install",
                "tax_regime",
                "tax_filing_unit",
                "tax_period_lock",
                "tax_event",
            ]
            .iter()
            .any(|t| l.starts_with(&format!("INSERT INTO {t}(")))
        })
        .collect::<Vec<_>>()
        .join("\n")
        .replace(fixtures::P41_ORG_ID, SIBLING)
        .replace("0000041", "0000042")
        .replace("0000042J", "0000041J")
        .replace("0000042P", "0000041P");
    format!("{}\n{original}\n{sibling}", tax_history::seed(pg))
}

/// Every query has an independent, ordered expected projection.
pub fn historical_rows(pg: bool) -> [(&'static str, Vec<String>); 3] {
    let election = if pg { "true" } else { "1" };
    [
        (tax_history::EVIDENCE, [1, 2].map(|n| format!(
            "tax_01J00000000000000000000011/20/100/{}/jln_01J0000000000000000000000{n}/900000/jrn_01J00000000000000000000001/2000",
            "a".repeat(64)
        )).to_vec()),
        (fixtures::P41_TAX_EVIDENCE, vec![format!(
            "tax_01J0000000000000000000041E/tax_01J00000000000000000000412/{}/{}/1000000/200000/RU:VAT:S3:L010:TAX",
            "1".repeat(64), "2".repeat(64)
        )]),
        (fixtures::P41_VAT_SNAPSHOT_EVIDENCE, vec![format!(
            "tax_01J0000000000000000000041S/mcr_01J0000000000000000000041A/{}/2025-Q4/42000/{election}/10000/0/jrn_01J00000000000000000000001",
            "2".repeat(64)
        )]),
    ]
}

/// Source followed by six immutable children and the independent filing proposal.
pub const TABLES: [&str; 8] = [
    "regcloud_source_cursor",
    "regcloud_raw_act",
    "regcloud_norm_diff",
    "regcloud_candidate_patch",
    "regcloud_shadow_run",
    "regcloud_hitl_review",
    "regcloud_tuf_ceremony",
    "tax_amendment_proposal",
];
/// Child index, local key, referenced table, deferred at commit.
pub const EDGES: [(usize, &str, &str, bool); 8] = [
    (1, "source_cursor_id", "regcloud_source_cursor", false),
    (2, "raw_act_id", "regcloud_raw_act", false),
    (3, "norm_diff_id", "regcloud_norm_diff", false),
    (4, "candidate_patch_id", "regcloud_candidate_patch", false),
    (5, "shadow_run_id", "regcloud_shadow_run", false),
    (6, "hitl_review_id", "regcloud_hitl_review", false),
    (7, "event_id", "tax_event", true),
    (7, "period_lock_id", "tax_period_lock", true),
];

/// A distinct chain per org. Each negative insert uses a fresh primary key.
pub fn insert(pg: bool, i: usize, org: &str, id: &TaxId, parent: &TaxId) -> String {
    let h = "a".repeat(64);
    let blob = if pg {
        format!("decode('{h}','hex')")
    } else {
        format!("X'{h}'")
    };
    let fields = match i {
        0 => "'feed','initial'".to_owned(),
        1 => {
            format!("'{parent}','https://example.test/act','{h}','vault://sha256/{h}','2026-03-01'")
        }
        2 => format!("'{parent}','{{}}','quote','2026-03-01',TRUE"),
        3 => format!("'{parent}','{{}}',{blob},'reader','verifier','{{}}'"),
        4 => format!("'{parent}',500,0,'{{}}'"),
        5 => format!("'{parent}','QUEUE_B','APPROVED','[]'"),
        6 => format!("'{parent}',{blob},2,2000,'[]'"),
        7 if org == SIBLING => return proposal(org, id, BAD_PROPOSALS[0].0, BAD_PROPOSALS[1].1),
        _ => return proposal(org, id, EVENT, LOCK),
    };
    format!(
        "INSERT INTO {} VALUES ('{id}','{org}',{fields},1000)",
        TABLES[i]
    )
}

/// A proposal has two independent deferred references.
pub fn proposal(org: &str, id: &TaxId, event: &str, lock: &str) -> String {
    format!(
        "INSERT INTO tax_amendment_proposal VALUES ('{id}','{org}','{event}','{lock}','{}','{}','{}',1000)",
        "1".repeat(64),
        "2".repeat(64),
        "3".repeat(64)
    )
}

/// Positive row identity and explicit organization scope.
pub fn selection(table: &str, org: &str, id: &TaxId) -> String {
    format!("SELECT count(*) FROM {table} WHERE org_id='{org}' AND id='{id}'")
}

/// Update and deletion must independently fail for every immutable table.
pub fn changes(table: &str, org: &str) -> [String; 2] {
    [
        format!("UPDATE {table} SET recorded_at_ms=2000 WHERE org_id='{org}'"),
        format!("DELETE FROM {table} WHERE org_id='{org}'"),
    ]
}

/// Advance a single ingestion cursor.
pub fn advance(org: &str) -> String {
    format!(
        "UPDATE regcloud_source_cursor SET cursor_token='advanced' WHERE org_id='{org}' AND source_code='feed' AND cursor_token='initial'"
    )
}

/// Query one text column per row, identically in either store.
pub fn projections(org: &OrgId, pg: bool) -> [String; 6] {
    let payload = if pg {
        "encode(f.payload,'hex')"
    } else {
        "lower(hex(f.payload))"
    };
    let (receipt, id, result, done) = if pg {
        ("cmd_receipt", "id", "result_json", "AND status='COMPLETED'")
    } else {
        ("local_cmd_receipt", "cmd_receipt_id", "result_jcs", "")
    };
    [
        format!("SELECT s.input_snapshot_jcs FROM tax_return_snapshot s WHERE org_id='{org}' AND base_snapshot_id IS NULL
          UNION ALL SELECT s.id||'/'||s.status||'/'||l.lock_status||'/'||s.pack_sha256||'/'||s.rule_snapshot_hash||'/'||s.input_snapshot_sha256||'/'||f.content_sha256||'/'||s.knowledge_cutoff_at||'/'||{payload}
          FROM tax_return_snapshot s JOIN tax_period_lock l ON (l.org_id,l.filing_unit_id,l.reporting_period)=(s.org_id,s.filing_unit_id,s.reporting_period)
          JOIN tax_return_file f ON (f.org_id,f.snapshot_id)=(s.org_id,s.id)
          WHERE s.org_id='{org}' AND s.base_snapshot_id IS NULL AND s.pack_sha256=l.pack_sha256 AND s.rule_snapshot_hash=l.rule_snapshot_hash AND s.reporting_period='2026-03'
          UNION ALL SELECT e.source_doc_id||'/'||e.event_status||'/'||l.entry_kind||'/'||l.gl_account_code||'/'||l.sign||'/'||l.reporting_tax_minor||'/'||l.reporting_currency||'/'||e.id||'/'||l.id||'/'||e.pack_sha256||'/'||e.rule_snapshot_hash||'/'||e.context_snapshot_jcs
          FROM tax_event e JOIN tax_ledger_entry l ON l.org_id=e.org_id AND l.event_id=e.id WHERE e.org_id='{org}'
          UNION ALL SELECT {id}||'/'||{result} FROM {receipt} WHERE org_id='{org}' AND idempotency_key='metadata-contract-file' {done} ORDER BY 1"),
        format!("SELECT semver||'/'||status||'/'||content_sha256||'/'||id||'/'||trust_state_jcs FROM tax_pack_install WHERE org_id='{org}' ORDER BY semver"),
        format!("SELECT p.id||'/'||p.proposed_snapshot_hash||'/'||d.id||'/'||d.pack_sha256||'/'||d.input_snapshot_sha256||'/'||d.input_snapshot_jcs FROM tax_amendment_proposal p
          JOIN tax_event e ON (e.org_id,e.id,e.pack_sha256,e.rule_snapshot_hash)=(p.org_id,p.event_id,p.pack_sha256,p.rule_snapshot_hash)
          JOIN tax_period_lock l ON (l.org_id,l.id,l.filing_unit_id,l.reporting_period)=(p.org_id,p.period_lock_id,e.filing_unit_id,e.reporting_period)
          JOIN tax_return_snapshot s ON (s.org_id,s.filing_unit_id,s.reporting_period)=(l.org_id,l.filing_unit_id,l.reporting_period)
          JOIN tax_return_snapshot d ON d.org_id=s.org_id AND d.base_snapshot_id=s.id
          JOIN tax_pack_install i ON (i.org_id,i.id,i.content_sha256)=(d.org_id,d.pack_id,d.pack_sha256)
          WHERE p.org_id='{org}' AND d.status='DRAFT_CHECKED' AND i.status IN ('ACTIVE','SUPERSEDED') AND d.filing_unit_id=s.filing_unit_id AND d.reporting_period=s.reporting_period AND d.form_code=s.form_code"),
        format!("SELECT idempotency_key||'/'||{id}||'/'||{result} FROM {receipt} WHERE org_id='{org}' AND command_type='{APPLY}' {done} ORDER BY idempotency_key"),
        format!("SELECT CAST((SELECT count(*) FROM tax_pack_install WHERE org_id='{org}') AS TEXT)||'/'||
         (SELECT count(*) FROM tax_pack_apply_log WHERE org_id='{org}' AND golden_passed)||'/'||
         (SELECT count(*) FROM tax_amendment_proposal WHERE org_id='{org}')||'/'||
         (SELECT count(*) FROM tax_return_snapshot WHERE org_id='{org}')"),
        format!("SELECT valid_from||'/'||coalesce(valid_to,'-')||'/'||rate_num||'/'||recorded_at||'/'||coalesce(CAST(superseded_at AS TEXT),'-') FROM tax_rule WHERE org_id='{org}' AND rule_code='standard' ORDER BY recorded_at,valid_from"),
    ]
}

/// Trigger is reachable only after activation and proposal insertion.
pub fn fault(pg: bool) -> String {
    let staged = "NEW.status='DRAFT_CHECKED' AND EXISTS (SELECT 1 FROM tax_amendment_proposal WHERE org_id=NEW.org_id) AND EXISTS (SELECT 1 FROM tax_pack_install WHERE org_id=NEW.org_id AND id=NEW.pack_id AND status='ACTIVE')";
    if pg {
        format!(
            "CREATE FUNCTION refuse_draft() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF {staged} THEN RAISE EXCEPTION 'draft fault'; END IF; RETURN NEW; END $$; CREATE TRIGGER reject_draft BEFORE INSERT ON tax_return_snapshot FOR EACH ROW EXECUTE FUNCTION refuse_draft()"
        )
    } else {
        format!(
            "CREATE TRIGGER reject_draft BEFORE INSERT ON tax_return_snapshot WHEN {staged} BEGIN SELECT RAISE(ABORT,'draft fault'); END;"
        )
    }
}
