//! Signed graph, historical identity and renderer admission through the Studio facade.
#![forbid(unsafe_code)]
#[path = "../../aifina-testkit/src/studio_revisions_scenario/bundle.rs"]
mod bundle;
use aifina_core::{ProblemDetails, canonicalize_jcs_bytes};
use aifina_studio::{
    adapters::yaml_loader,
    application::{
        bundle_service::AxiomaIrBundle as Bundle,
        publish_gatekeeper::{ReferenceLock, prepare_revision},
    },
    domain::{invalid, key_ledger_reconciler::physical_name},
    ports::PublishGateValidator,
};
use bundle::*;
use ed25519_dalek::SigningKey;
use serde_json::{Value, json};
use std::collections::BTreeMap;

const MODULE: &str = "acme.fleet";
const VEHICLE: &str = "01963a90-1100-7000-8000-000000000001";
const INVALID: &str = "axioma.validation.invalid_payload";

struct CatalogOnly;
impl PublishGateValidator for CatalogOnly {
    fn validate(&self, b: &Bundle) -> Result<(), ProblemDetails> {
        if b.has_reports() || !b.posting_rules().is_empty() {
            return Err(invalid("unexpected accounting operation"));
        }
        Ok(())
    }
}
fn parse(ast: Value) -> Result<Bundle, ProblemDetails> {
    Bundle::parse(&canonicalize_jcs_bytes(&ast).map_err(invalid)?)
}
fn prepare(
    b: &Bundle,
    prev: Option<&Bundle>,
    lock: &ReferenceLock,
) -> Result<Vec<u8>, ProblemDetails> {
    let keys = BTreeMap::from([(
        VERIFIER.into(),
        SigningKey::from_bytes(&SEED).verifying_key(),
    )]);
    prepare_revision(b, prev, lock, &CatalogOnly, &keys)
}
fn denied<T>(outcome: Result<T, ProblemDetails>, status: u16, code: &str) -> Res<String> {
    let e = outcome.err().ok_or("unexpected admission")?;
    assert_eq!((e.status, e.code.as_str()), (status, code), "{e:?}");
    Ok(e.detail)
}

fn graph(size: usize, diamond: bool, back: Option<bool>) -> Res<Bundle> {
    let mut ast = fleet(MODULE, 1, 1)?;
    let mut entities = Vec::new();
    let ledger = &mut ast["keyLedger"]["entries"];
    for n in 0..size {
        let uid = format!("01963a91-1100-7000-8000-{n:012x}");
        let mut edges = if n + 1 < size {
            vec![(n + 1, true)]
        } else {
            vec![]
        };
        if diamond && n + 3 < size && n.is_multiple_of(4) {
            edges.push((n + 2, true));
        }
        if diamond && n % 4 == 1 && n + 2 < size {
            edges[0].0 = n + 2;
        }
        if n + 1 == size
            && let Some(required) = back
        {
            edges.push((0, required));
        }
        let mut fields = Vec::new();
        for (i, (dest, required)) in edges.into_iter().enumerate() {
            let field_id = format!("01963a92-1100-7000-8000-{:012x}", n * 2 + i);
            ledger[&field_id] = json!({"kind":"field","parentUid":uid,"symbol":format!("edge{i}"),"state":"active"});
            fields.push(json!({"irUid":field_id,"key":format!("edge{i}"),"kind":"ref_ulid","required":required,"refTarget":format!("acme.fleet.node{dest}"),"indexed":false,"isSensitive":false}));
        }
        if fields.is_empty() {
            let leaf = format!("01963a93-1100-7000-8000-{n:012x}");
            ledger[&leaf] =
                json!({"kind":"field","parentUid":uid,"symbol":"leaf","state":"active"});
            fields.push(json!({"irUid":leaf,"key":"leaf","kind":"text","required":false,"indexed":false,"isSensitive":false}));
        }
        ledger[&uid] = json!({"kind":"catalog","symbol":format!("node{n}"),"state":"active"});
        entities.push(json!({"key":format!("node{n}"),"irUid":uid,"temporalMode":"none","hierarchyMode":"flat","codePolicy":{"prefix":"N","digits":6},"fields":fields}));
    }
    ast["catalogs"]
        .as_array_mut()
        .ok_or("catalogs")?
        .extend(entities);
    Ok(parse(sign(ast)?)?)
}

#[test]
fn signed_chains_diamonds_and_nullable_back_edges() -> Res {
    let lock = ReferenceLock::default();
    for size in [1, 4, 25, 26, 128, 512] {
        for diamond in [false, true] {
            for back in [None, Some(false), Some(true)] {
                let b = graph(size, diamond, back)?;
                let refs = b.validate_references(&lock);
                let admission = prepare(&b, None, &lock);
                if back == Some(true) {
                    denied(refs, 422, "IR_CYCLE_ALL_REQUIRED")?;
                    denied(admission, 422, "IR_CYCLE_ALL_REQUIRED")?;
                } else {
                    refs?;
                    admission?;
                }
            }
        }
    }
    Ok(())
}

#[test]
fn promotion_history_and_retained_references() -> Res {
    let lock = ReferenceLock::default();
    let mut prev = parse(sign(fleet(MODULE, 1, 1)?)?)?;
    prepare(&prev, None, &lock)?;
    for (state, phase) in [
        ("dual_write_promoting", "phase1_expand_dual_write"),
        ("dual_write_promoting", "phase2_backfill_verified"),
        ("active", "phase3_cutover_complete"),
        ("deprecated_readonly", "phase3_cutover_complete"),
    ] {
        let mut next = fleet(MODULE, 2, 1)?;
        let entry = &mut next["keyLedger"]["entries"][PLATE];
        entry["state"] = state.into();
        entry["promotion"] = json!({"phase":phase,"physicalTableName":"plg_acme_fleet_00000002"});
        let b = parse(sign(next)?)?;
        b.reconcile(&prev)?;
        let admitted: Value = serde_json::from_slice(&prepare(&b, Some(&prev), &lock)?)?;
        assert_eq!(admitted["catalogs"][0]["fields"][0]["irUid"], PLATE);
        assert_eq!(
            admitted["keyLedger"]["entries"][PLATE]["symbol"],
            "reg_plate"
        );
        prev = b;
    }
    assert_eq!(physical_name(MODULE, PLATE)?, "plg_acme_fleet_00000002");
    let long = physical_name(&"a".repeat(64), PLATE)?;
    assert_eq!(
        long,
        "plg_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa_00000002"
    );
    assert!(long.len() <= 63);
    let mut wrong = fleet(MODULE, 2, 1)?;
    wrong["keyLedger"]["entries"][PLATE]["promotion"] =
        json!({"phase":"phase1_expand_dual_write","physicalTableName":"plg_acme_fleet_00000001"});
    assert_eq!(
        denied(parse(sign(wrong)?), 400, INVALID)?,
        "Invalid or colliding physical table name"
    );
    let active = parse(sign(fleet(MODULE, 2, 1)?)?)?;
    assert_eq!(
        denied(active.reconcile(&prev), 400, INVALID)?,
        "Invalid IR lifecycle transition"
    );
    let mut retired = fleet(MODULE, 2, 1)?;
    retired["catalogs"][0]["fields"]
        .as_array_mut()
        .ok_or("fields")?
        .remove(0);
    retired["keyLedger"]["entries"][PLATE]["state"] = "retired_tombstone".into();
    let mut reused = retired.clone();
    reused["keyLedger"]["entries"][PLATE]["kind"] = "document".into();
    let changed = parse(sign(reused)?)?;
    denied(
        changed.reconcile(&prev),
        422,
        "IR_KIND_CHANGE_REQUIRES_NEW_UID",
    )?;
    denied(
        prepare(&changed, Some(&prev), &lock),
        422,
        "IR_KIND_CHANGE_REQUIRES_NEW_UID",
    )?;
    let b = parse(sign(retired)?)?;
    prepare(&b, Some(&prev), &lock)?;
    denied(prepare(&active, Some(&b), &lock), 400, INVALID)?;
    let mut other = fleet(MODULE, 1, 1)?;
    other["catalogs"][0]["key"] = "asset".into();
    other["keyLedger"]["entries"][VEHICLE]["symbol"] = "asset".into();
    other["moduleLinks"] = json!([]);
    other["pages"][0]["ui_nodes"][0]["children"] = json!([{"component":"AfKpi"}]);
    let replacement = parse(sign(other)?)?;
    prepare(&replacement, Some(&active), &lock)?;
    let mut retained = lock;
    let peer = parse(sign(fleet("acme.dispatch", 1, 1)?)?)?;
    peer.extend_lock(MODULE, &mut retained);
    assert_eq!(
        denied(replacement.validate_references(&retained), 400, INVALID)?,
        "IR_REFERENCE_LOCK"
    );
    denied(
        prepare(&replacement, Some(&active), &retained),
        400,
        INVALID,
    )?;
    Ok(())
}

#[test]
fn signed_overlay_composition_and_expression_limits() -> Res {
    let host = parse(sign(fleet(MODULE, 1, 1)?)?)?;
    let mut lock = ReferenceLock::default();
    host.extend_lock("acme.dispatch", &mut lock);
    for count in [1, 8, 24, 25, 26] {
        let peer = parse(sign(fleet("acme.dispatch", 1, count)?)?)?;
        peer.validate_references(&lock)?;
        let outcome = prepare(&peer, None, &lock);
        if count <= 25 {
            outcome?;
        } else {
            assert!(denied(outcome, 400, INVALID)?.contains("budget"));
        }
    }
    for (key, budget) in [("cel_expr", 512), ("defaultAxfExpr", 256)] {
        for n in [budget, budget + 1] {
            let mut ast = fleet(MODULE, 1, 1)?;
            ast["catalogs"][0]["fields"][0][key] = format!("true{}", " ".repeat(n - 4)).into();
            let b = parse(sign(ast)?);
            if n == budget {
                prepare(&b?, None, &lock)?;
            } else {
                denied(b, 400, INVALID)?;
            }
        }
    }
    for (path, v, status, code) in [
        (
            "/keyLedger/entries/01963a90-1100-7000-8000-000000000002/kind",
            "document",
            422,
            "IR_KIND_CHANGE_REQUIRES_NEW_UID",
        ),
        ("/catalogs/0/fields/0/key", "wrong", 400, INVALID),
        (
            "/moduleLinks/0/slot",
            "/system/roles",
            422,
            "axioma.studio.xpath_patch_forbidden",
        ),
    ] {
        let mut ast = fleet(MODULE, 1, 1)?;
        *ast.pointer_mut(path).ok_or("path")? = v.into();
        denied(parse(sign(ast)?), status, code)?;
    }
    let mut ast = sign(fleet(MODULE, 1, 1)?)?;
    ast["title"] = "changed".into();
    denied(
        prepare(&parse(ast)?, None, &lock),
        422,
        "IR_BUNDLE_DIGEST_MISMATCH",
    )?;
    Ok(())
}

#[test]
fn yaml_contributions_share_slot_budget_and_identity() -> Res {
    for count in [1, 2, 24, 25, 26] {
        let mut yaml = String::from(
            "form:\n  schema_id: docs.invoice.form\n  revision_id: cst_01J9Z8Y7X6W5V4T3S2R1Q0P9N8\n  entity_ref: docs.invoice\n  title: Invoice\n  slots: [doc.invoice.header.right]\n  nodes: []\nextend:\n",
        );
        for i in 0..count {
            yaml.push_str(&format!("  - extension_id: ext{i}\n    priority: 1\n    target: docs.invoice\n    slot: doc.invoice.header.right\n    module_link: {{table: cst_link_owner, field: owner{i}, ref: team.owner, required: false}}\n    ui_nodes: [{{id: kpi{i}, component: AfKpi, label: Metric, metricKey: metric{i}, sampleValue: {{minor: \"125\", currency: USD}}}}]\n"));
        }
        if count <= 25 {
            let form = yaml_loader::load(&yaml)?;
            assert_eq!(form.links.len(), count);
        } else {
            assert!(denied(yaml_loader::load(&yaml), 400, INVALID)?.contains("budget"));
        }
        if count == 2 {
            assert_eq!(
                denied(
                    yaml_loader::load(&yaml.replace("ext1", "ext0")),
                    400,
                    INVALID
                )?,
                "Duplicate or empty slot extension identity"
            );
            assert_eq!(
                denied(
                    yaml_loader::load(&yaml.replace("kpi1", "kpi0")),
                    400,
                    INVALID
                )?,
                "Duplicate node id"
            );
        }
    }
    Ok(())
}
