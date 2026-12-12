//! Shared release fixtures and independent, ordered TKS storage expectations.
pub use crate::{
    regcloud::{SIBLING, TENANT},
    vat_scenario::fixtures::P41_ORG_ID as ORG,
};
use aifina_schema_gen::{regcloud_tables, ru_tks_tables};
use serde_json::{Value, json};

/// Parent-first order for both the release and the writer.
pub const TABLES: [&str; 4] = [
    "ru_tax_submission_outbox",
    "ru_tks_docflow",
    "ru_tks_demand",
    "ru_tks_demand_item_submission",
];
/// Composite foreign keys, all checked immediately.
pub const EDGES: [(usize, &str, &str, bool); 5] = [
    (0, "snapshot_id", "tax_return_snapshot", false),
    (1, "submission_id", TABLES[0], false),
    (2, "docflow_id", TABLES[1], false),
    (3, "demand_id", TABLES[2], false),
    (3, "submission_id", TABLES[0], false),
];
/// Read the published release, independent of today's generator.
pub fn release(pg: bool, legacy: bool) -> std::io::Result<String> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../migrations")
        .join(if pg { "pg" } else { "sqlite" });
    let mut sql = std::fs::read_to_string(dir.join(regcloud_tables::MIGRATION))?;
    if legacy {
        sql.push_str(&std::fs::read_to_string(
            dir.join(ru_tks_tables::MIGRATION),
        )?);
        sql.push_str("ALTER TABLE ru_tks_demand DROP COLUMN fns_authority_code;");
    }
    Ok(sql)
}

/// Identity of each link in a committed chain.
pub type Keys = [&'static str; 4];
/// Distinct IDs for the two contenders at each natural key.
pub const CANDIDATES: [Keys; 2] = [
    [
        "tax_01J00000000000000000000701",
        "tax_01J00000000000000000000702",
        "tax_01J00000000000000000000703",
        "tax_01J00000000000000000000704",
    ],
    [
        "tax_01J00000000000000000000711",
        "tax_01J00000000000000000000712",
        "tax_01J00000000000000000000713",
        "tax_01J00000000000000000000714",
    ],
];
/// Disjoint keys make cross-org FK substitutions observable.
pub fn primary(org: &str) -> Keys {
    if org == ORG {
        [
            "tax_01J00000000000000000000501",
            "tax_01J00000000000000000000502",
            "tax_01J00000000000000000000503",
            "tax_01J00000000000000000000504",
        ]
    } else {
        assert_eq!(org, SIBLING);
        [
            "tax_01J00000000000000000000601",
            "tax_01J00000000000000000000602",
            "tax_01J00000000000000000000603",
            "tax_01J00000000000000000000604",
        ]
    }
}
fn snapshot(org: &str) -> &'static str {
    if org == ORG {
        "tax_01J0000000000000000000041M"
    } else {
        "tax_01J0000000000000000000042M"
    }
}

/// Historical March filing and cursor, linked to the frozen pack and unit.
pub fn seed(org: &str) -> [String; 2] {
    let suffix = if org == ORG { "41" } else { "42" };
    let pack = "1".repeat(64);
    let rule = "2".repeat(64);
    let id = snapshot(org);
    let cursor = format!(
        "INSERT INTO regcloud_source_cursor VALUES ('tax_01J00000000000000000000{suffix}C','{org}','feed','march',1600)"
    );
    let filing = format!(
        "INSERT INTO tax_return_snapshot(
            id,org_id,filing_unit_id,form_code,reporting_period,status,cel_critical_refusal_count,
            pack_id,pack_sha256,rule_snapshot_hash,regional_overlays_jcs,engine_version,xsd_sha256,
            cel_rules_sha256,knowledge_cutoff_at,input_snapshot_jcs,input_snapshot_sha256,exported_stale_pack
        ) VALUES (
            '{id}','{org}','tax_01J00000000000000000000{suffix}2','KND1151001','2026-03','FILED_LOCKED',0,
            'tax_01J00000000000000000000{suffix}1','{pack}','{rule}','[]','1','{pack}',
            '{rule}',1500,'{{\"period\":\"2026-03\"}}',
            'a1911037e3c1e7ae4e717a3333c0810e4a5b4e0fddc675209b75847902ce1308',FALSE
        )"
    );
    [cursor, filing]
}

/// Expected values are independent of the INSERT statements.
pub fn sentinels(org: &str) -> [(String, String); 2] {
    let (cursor, id, unit, pack) = if org == ORG {
        ("41C", "41M", "412", "411")
    } else {
        ("42C", "42M", "422", "421")
    };
    [
        (
            format!(
                "SELECT id||'/'||source_code||'/'||cursor_token||'/'||recorded_at_ms FROM regcloud_source_cursor WHERE org_id='{org}'"
            ),
            format!("tax_01J00000000000000000000{cursor}/feed/march/1600"),
        ),
        (
            format!(
                "SELECT id||'/'||filing_unit_id||'/'||pack_id||'/'||form_code||'/'||reporting_period||'/'||status||'/'||pack_sha256||'/'||rule_snapshot_hash||'/'||knowledge_cutoff_at||'/'||input_snapshot_jcs||'/'||input_snapshot_sha256 FROM tax_return_snapshot WHERE org_id='{org}'"
            ),
            format!(
                "tax_01J00000000000000000000{id}/tax_01J00000000000000000000{unit}/tax_01J00000000000000000000{pack}/KND1151001/2026-03/FILED_LOCKED/{}/{}/1500/{{\"period\":\"2026-03\"}}/a1911037e3c1e7ae4e717a3333c0810e4a5b4e0fddc675209b75847902ce1308",
                "1".repeat(64),
                "2".repeat(64)
            ),
        ),
    ]
}

/// SQL for the first filing, or a retry at another authority with the same digest.
pub fn graph(org: &str, retry: Option<Keys>, missing: bool) -> [String; 4] {
    let (keys, authority, flow) = match retry {
        Some(keys) => (keys, "7802", "beta"),
        None => (primary(org), "7701", "alpha"),
    };
    let [out, doc, demand, item] = keys;
    let code = if missing {
        String::new()
    } else {
        format!(",'{authority}'")
    };
    let digest = "b".repeat(64);
    let snap = snapshot(org);
    [
        format!(
            "INSERT INTO ru_tax_submission_outbox VALUES ('{out}','{org}','{snap}','{authority}','1151001','{digest}',1700)"
        ),
        format!(
            "INSERT INTO ru_tks_docflow VALUES ('{doc}','{org}','{out}','operator','{flow}','QUEUED',1700)"
        ),
        format!(
            "INSERT INTO ru_tks_demand VALUES ('{demand}','{org}','{doc}','D7','1165050','88.3','2026-04-01','2026-04-02','2026-04-09','2026-04-09',NULL{code})"
        ),
        format!(
            "INSERT INTO ru_tks_demand_item_submission VALUES ('{item}','{org}','{demand}','line-1','{out}')"
        ),
    ]
}

/// Unused local natural keys and valid parents except for the one identified edge.
pub fn probes() -> [(String, String); 5] {
    let [out, doc, demand, _] = primary(ORG);
    let [foreign_out, foreign_doc, foreign_demand, _] = primary(SIBLING);
    let [o, f, d, i] = graph(ORG, Some(CANDIDATES[0]), false);
    let f = f.replace(CANDIDATES[0][0], out);
    let d = d.replace(CANDIDATES[0][1], doc).replace("'D7'", "'D8'");
    let i = i
        .replace(CANDIDATES[0][2], demand)
        .replace(CANDIDATES[0][0], out)
        .replace("'line-1'", "'line-2'");
    [
        (o.replace(snapshot(ORG), snapshot(SIBLING)), o),
        (f.replace(out, foreign_out), f),
        (d.replace(doc, foreign_doc), d),
        (i.replace(demand, foreign_demand), i.to_owned()),
        (i.replace(out, foreign_out), i),
    ]
}

/// A failure after staging both the outbox and the flow, before the item.
pub fn interrupted() -> [String; 3] {
    let [out, flow, demand, _] = graph(ORG, Some(CANDIDATES[0]), false);
    [
        out,
        flow,
        demand.replace(CANDIDATES[0][1], primary(SIBLING)[1]),
    ]
}

/// Legal transitions restricted to a particular primary graph.
pub fn advance(org: &str) -> [String; 2] {
    let [_, doc, demand, _] = primary(org);
    [
        format!(
            "UPDATE ru_tks_docflow SET state='SENT',updated_at_ms=1800 WHERE org_id='{org}' AND id='{doc}' AND state='QUEUED'"
        ),
        format!(
            "UPDATE ru_tks_demand SET receipt_sent_at_ms=1900 WHERE org_id='{org}' AND id='{demand}' AND receipt_sent_at_ms IS NULL"
        ),
    ]
}

/// Protected rows must reject both operations even for their own organization.
pub fn immutable() -> [String; 4] {
    [
        format!("UPDATE ru_tax_submission_outbox SET created_at_ms=2000 WHERE org_id='{ORG}'"),
        format!("DELETE FROM ru_tax_submission_outbox WHERE org_id='{ORG}'"),
        format!("UPDATE ru_tks_demand_item_submission SET item_code='other' WHERE org_id='{ORG}'"),
        format!("DELETE FROM ru_tks_demand_item_submission WHERE org_id='{ORG}'"),
    ]
}

/// Complete table projections. The optional second graph uses only confirmed winner IDs.
pub fn expected(
    org: &str,
    legacy: bool,
    advanced: bool,
    retry: Option<Keys>,
) -> [(String, Vec<String>); 4] {
    let snap = snapshot(org);
    let [o, f, d, i] = primary(org);
    let (status, receipt) = if advanced {
        ("SENT/1800", "1900")
    } else {
        ("QUEUED/1700", "-")
    };
    let authority = if legacy { "-" } else { "7701" };
    let mut rows = [
        vec![format!("{o}/{snap}/7701/1151001/{}/1700", "b".repeat(64))],
        vec![format!("{f}/{o}/operator/alpha/{status}")],
        vec![format!(
            "{d}/{f}/D7/1165050/88.3/2026-04-01/2026-04-02/2026-04-09/2026-04-09/{receipt}/{authority}"
        )],
        vec![format!("{i}/{d}/line-1/{o}")],
    ];
    if let Some([o, f, d, i]) = retry {
        rows[0].push(format!("{o}/{snap}/7802/1151001/{}/1700", "b".repeat(64)));
        rows[1].push(format!("{f}/{o}/operator/beta/QUEUED/1700"));
        rows[2].push(format!(
            "{d}/{f}/D7/1165050/88.3/2026-04-01/2026-04-02/2026-04-09/2026-04-09/-/7802"
        ));
        rows[3].push(format!("{i}/{d}/line-1/{o}"));
    }
    let columns = [
        "snapshot_id||'/'||fns_authority_code||'/'||form_knd||'/'||artifact_sha256||'/'||created_at_ms",
        "submission_id||'/'||operator_name||'/'||operator_docflow_id||'/'||state||'/'||updated_at_ms",
        "docflow_id||'/'||demand_number||'/'||form_knd||'/'||article||'/'||delivered_on||'/'||received_on||'/'||receipt_due_on||'/'||answer_due_on||'/'||coalesce(CAST(receipt_sent_at_ms AS TEXT),'-')||'/'||coalesce(fns_authority_code,'-')",
        "demand_id||'/'||item_code||'/'||submission_id",
    ];
    std::array::from_fn(|i| {
        let table = TABLES[i];
        let expr = columns[i];
        (
            format!("SELECT id||'/'||{expr} FROM {table} WHERE org_id='{org}' ORDER BY id"),
            std::mem::take(&mut rows[i]),
        )
    })
}

/// Independent semantic query expectations on the two stores.
pub fn views(org: &str, retry: Option<Keys>) -> [(&'static str, Value); 2] {
    let mut out = vec![];
    let mut demands = vec![];
    for ([o, f, d, _], flow, state) in std::iter::once((primary(org), "alpha", "SENT"))
        .chain(retry.map(|ids| (ids, "beta", "QUEUED")))
    {
        out.push(json!({"id":o,"snapshot_id":snapshot(org),"state":state,"artifact_sha256":"b".repeat(64),"operator_name":"operator","operator_docflow_id":flow}));
        demands.push(json!({"id":d,"docflow_id":f,"demand_number":"D7","article":"88.3","receipt_due_on":"2026-04-09","answer_due_on":"2026-04-09"}));
    }
    [
        ("ru.tks.outbox", Value::Array(out)),
        ("ru.tks.demands", Value::Array(demands)),
    ]
}

/// Only the candidate row ID differs. All parents are actual prior winners.
pub fn contenders(winners: Keys, index: usize) -> [String; 2] {
    CANDIDATES.map(|ids| {
        let mut keys = winners;
        keys[index] = ids[index];
        let mut sql = graph(ORG, Some(keys), false);
        std::mem::take(&mut sql[index])
    })
}

/// A valid scoped command that prepares a correction without transmitting anything.
pub fn package(org: &str) -> Value {
    json!({"demandId":primary(org)[2],"correctionNumber":1,"items":[{"itemCode":"line-1","explanation":"correction","taxUnderstated":true}]})
}

/// The two adapters return the same canonical command response.
pub fn check_package(result: Result<String, aifina_core::ProblemDetails>, own: bool) {
    if own {
        assert_eq!(
            result.as_deref().ok(),
            Some(r#"{"aggregateId":"tax_01J00000000000000000000503","correctionNumber":2}"#),
            "{result:?}"
        );
    } else {
        let refusal = result
            .as_ref()
            .err()
            .map(|e| (e.status, e.code.as_str(), e.detail.as_str()));
        assert_eq!(
            refusal,
            Some((422, "aifina.tax.invalid_input", "unknown demand"))
        );
    }
}

/// The additive repair must retain the four-character check and allow historical NULL.
pub fn short_authority() -> String {
    format!("UPDATE ru_tks_demand SET fns_authority_code='770' WHERE org_id='{ORG}'")
}

/// Unsolicited demands do not require a submission. Roll this row back after the control.
pub fn unsolicited() -> String {
    format!(
        "INSERT INTO ru_tks_docflow VALUES ('tax_01J00000000000000000000721','{ORG}',NULL,'operator','unsolicited','RECEIVED_FNS',1800)"
    )
}
