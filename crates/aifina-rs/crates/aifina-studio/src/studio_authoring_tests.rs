use crate::{
    adapters::yaml_loader,
    application::{
        bundle_service::{AxiomaIrBundle, IR_SCHEMA},
        publish_gatekeeper::{ReferenceLock, prepare_revision},
    },
    domain::{
        catalog_guard::{CatalogGuard, validate_slot},
        key_ledger_reconciler::physical_name,
        schema_builder::{Contribution, FormSchema},
    },
    ports::PublishGateValidator,
};
use aifina_core::{
    CurrencyCode, CustomRecordId, Money, ProblemDetails, RoundingMode, canonicalize_jcs_bytes,
    jcs_sha256_hex,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};
use std::collections::BTreeMap;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn schema_builder_and_yaml_jcs_parity_test() -> TestResult {
    let slot = "doc.invoice.header.right";
    let revision = "cst_01J9Z8Y7X6W5V4T3S2R1Q0P9N8";
    let mut contributions = Vec::new();
    let mut yaml = format!(
        r#"form:
  schema_id: docs.invoice.form
  revision_id: {revision}
  entity_ref: docs.invoice
  title: Invoice
  slots: [{slot}, dashboard.top]
  nodes:
    - {{id: amount, component: AfField, bind: /amount, fieldKind: money, label: Amount}}
minimum: {{min_minor: "125", currency: USD, rounding_mode: HALF_EVEN}}
extend:
"#
    );
    for (id, priority) in [("beta", 2), ("first", 1), ("alpha", 2)] {
        let nodes = json!([{"id":id,"component":"AfKpi","label":id,"metricKey":id,"sampleValue":{"minor":"125","currency":"USD"}}]);
        contributions.push(Contribution::new(
            id.into(),
            priority,
            slot.into(),
            &serde_json::to_vec(&nodes)?,
        )?);
        yaml.push_str(&format!(
            r#"  - extension_id: {id}
    priority: {priority}
    target: docs.invoice
    slot: {slot}
    module_link: {{table: cst_link_owner, field: {id}, ref: team.owner, required: false}}
    ui_nodes: {nodes}
"#
        ));
    }
    let built = FormSchema::new(
        "docs.invoice.form",
        CustomRecordId::parse(revision)?,
        "docs.invoice",
    )
    .title("Invoice")
    .slot(slot)
    .slot("dashboard.top")
    .field("amount", "/amount", "money", "Amount")
    .compose(contributions)?;
    let loaded = yaml_loader::load(&yaml)?;
    assert_eq!(loaded.jcs, built);
    let doc: Value = serde_json::from_slice(&built)?;
    assert_eq!(built, canonicalize_jcs_bytes(&doc)?);
    assert_eq!(
        jcs_sha256_hex(&doc)?,
        jcs_sha256_hex(&serde_json::from_slice::<Value>(&loaded.jcs)?)?
    );
    assert_eq!(doc["namedSlots"], json!([slot]));
    assert_eq!(doc["root"]["slot"], "dashboard.top");
    let nodes = &doc["root"]["children"][1]["children"];
    assert_eq!(
        [&nodes[0]["id"], &nodes[1]["id"], &nodes[2]["id"]],
        ["first", "alpha", "beta"]
    );
    assert_eq!(nodes[0]["sampleValue"]["minor"], "125");
    assert_eq!(
        loaded.minimum,
        Some((Money::new(125, CurrencyCode::USD)?, RoundingMode::HalfEven))
    );
    assert_eq!(loaded.links.len(), 3);
    assert!(yaml_loader::load(&yaml.replace("\"125\", currency", "125, currency")).is_err());
    let xpath = yaml.replace("slot: doc.invoice.header.right", "slot: //AfField");
    assert_eq!(
        yaml_loader::load(&xpath)
            .err()
            .ok_or("accepted YAML patch")?
            .code,
        "aifina.studio.xpath_patch_forbidden"
    );
    let guard = CatalogGuard::from_schema().map_err(|e| format!("{e:?}"))?;
    let parent = guard
        .allowed_parent("AfPage", "AfField")
        .err()
        .ok_or("accepted parent")?;
    let child = guard
        .allowed_child("AfPage", "AfField")
        .err()
        .ok_or("accepted child")?;
    assert_eq!(
        (parent.code.as_str(), child.code.as_str()),
        (
            "aifina.studio.unallowed_parent",
            "aifina.studio.unallowed_child"
        )
    );
    assert!(
        parent.hint.is_some_and(|s| s.contains("AfForm"))
            && child.hint.is_some_and(|s| s.contains("AfSection"))
    );
    assert_eq!(
        validate_slot("//AfSection[1]")
            .err()
            .ok_or("accepted XPath")?
            .code,
        "aifina.studio.xpath_patch_forbidden"
    );
    Ok(())
}

struct DomainChecks(bool);
impl PublishGateValidator for DomainChecks {
    fn validate(&self, _: &AxiomaIrBundle) -> Result<(), ProblemDetails> {
        if self.0 {
            Ok(())
        } else {
            Err(crate::domain::invalid("domain rejected"))
        }
    }
}
fn parse(v: &Value) -> Result<AxiomaIrBundle, ProblemDetails> {
    AxiomaIrBundle::parse(&canonicalize_jcs_bytes(v).map_err(crate::domain::invalid)?)
}

#[test]
fn ir_bundle_key_ledger_and_cel_gate_test() -> TestResult {
    let schema: Value = serde_json::from_str(IR_SCHEMA)?;
    let mut v = schema["examples"][0].clone();
    let slot = "doc.waybill.header.right";
    v["pages"][0]["slots"] = json!([slot]);
    v["pages"][0]["visibleRules"] = json!({"available":"doc.fuel_cost_minor > 0"});
    v["moduleLinks"][0]["slot"] = slot.into();
    v["moduleLinks"][0]["target"] = "acme.fleet.waybill".into();
    v["moduleLinks"][0]["ui_nodes"] = json!([{"component":"AfField"}]);
    let rule = &mut v["documents"][0]["postingRules"][0];
    rule["amountMinorExpr"] = "doc.fuel_cost_minor * 10000000000 / 20000000000".into();
    rule["roundingMode"] = "HALF_EVEN".into();
    let key = SigningKey::from_bytes(&[19; 32]);
    let trusted = BTreeMap::from([("axioma_ir_gate_v2".into(), key.verifying_key())]);
    let mut lock = ReferenceLock::default();
    lock.retained.insert("acme.fleet.waybill".into());
    lock.external
        .insert("docs.sales_invoice".into(), "core_entity".into());
    v["moduleLinks"][0]["module_link"]["ref"] = "docs.sales_invoice".into();
    let digest = parse(&v)?.ast_digest()?;
    let att = &mut v["publishGates"]["attestation"];
    att["bundleAstSha256"] = digest.into();
    att.as_object_mut()
        .ok_or("attestation")?
        .remove("signatureEd25519");
    let sig = key.sign(&canonicalize_jcs_bytes(att)?);
    att["signatureEd25519"] = STANDARD.encode(sig.to_bytes()).into();
    let b = parse(&v)?;
    let prep = |b: &AxiomaIrBundle| prepare_revision(b, None, &lock, &DomainChecks(true), &trusted);
    assert_eq!(prep(&b)?, canonicalize_jcs_bytes(&v)?);
    let amounts = b.posting_rules()[0]
        .amounts(
            &BTreeMap::from([("fuel_cost_minor".into(), 4_000_000_001)]),
            CurrencyCode::USD,
        )?
        .ok_or("posting skipped")?;
    assert_eq!(
        amounts,
        (
            Money::new(2_000_000_000, CurrencyCode::USD)?,
            Money::new(2_000_000_000, CurrencyCode::USD)?
        )
    );
    assert!(prepare_revision(&b, None, &lock, &DomainChecks(false), &trusted).is_err());
    assert!(
        prepare_revision(
            &b,
            None,
            &ReferenceLock::default(),
            &DomainChecks(true),
            &trusted
        )
        .is_err()
    );
    let mut edited = v.clone();
    edited["title"] = "Changed".into();
    assert_eq!(
        prep(&parse(&edited)?)
            .err()
            .ok_or("accepted digest")?
            .detail,
        "IR_BUNDLE_DIGEST_MISMATCH"
    );
    edited = v.clone();
    edited["publishGates"]["attestation"]["signatureEd25519"] = STANDARD.encode([0; 64]).into();
    assert!(prep(&parse(&edited)?).is_err());
    let uid = v["catalogs"][0]["irUid"].as_str().ok_or("uid")?;
    assert_eq!(physical_name("acme.fleet", uid)?, "plg_acme_fleet_00000001");
    edited = v.clone();
    edited["keyLedger"]["entries"][uid]["kind"] = "document".into();
    assert_eq!(
        parse(&edited).err().ok_or("accepted kind change")?.detail,
        "IR_KIND_CHANGE_REQUIRES_NEW_UID"
    );
    edited = v.clone();
    edited["catalogs"] = json!([]);
    assert!(parse(&edited).is_err());
    edited = v.clone();
    edited["catalogs"][0]["fields"][0]["kind"] = "ref_ulid".into();
    edited["catalogs"][0]["fields"][0]["refTarget"] = "acme.fleet.waybill".into();
    assert_eq!(
        prep(&parse(&edited)?)
            .err()
            .ok_or("accepted required cycle")?
            .detail,
        "IR_CYCLE_ALL_REQUIRED"
    );
    // A nullable edge breaks the required cycle; the next gate reached is attestation.
    edited["catalogs"][0]["fields"][0]["required"] = false.into();
    assert_eq!(
        prep(&parse(&edited)?)
            .err()
            .ok_or("accepted unsigned edit")?
            .code,
        "IR_BUNDLE_DIGEST_MISMATCH"
    );
    let retired_uid = v["catalogs"][0]["fields"][1]["irUid"]
        .as_str()
        .ok_or("field uid")?;
    edited = v.clone();
    edited["catalogs"][0]["fields"]
        .as_array_mut()
        .ok_or("fields")?
        .pop();
    edited["keyLedger"]["entries"][retired_uid]["state"] = "retired_tombstone".into();
    let retired = parse(&edited)?;
    retired.reconcile(&b)?;
    assert!(b.reconcile(&retired).is_err());
    edited = v.clone();
    edited["keyLedger"]["entries"][uid]["state"] = "dual_write_promoting".into();
    edited["keyLedger"]["entries"][uid]["promotion"] = json!({"phase":"phase1_expand_dual_write","physicalTableName":physical_name("acme.fleet",uid)?});
    parse(&edited)?.reconcile(&b)?;
    edited = v.clone();
    edited["pages"][0]["ui_nodes"][0]["children"] = json!(vec![json!({"component":"AfKpi"}); 26]);
    assert!(
        prep(&parse(&edited)?)
            .err()
            .ok_or("accepted AXF overflow")?
            .detail
            .contains("budget")
    );
    for expr in ["1.25", "double(1)", "doc.fuel_cost_minor + 1"] {
        edited = v.clone();
        edited["documents"][0]["headerFields"][1]["cel_expr"] = expr.into();
        assert!(parse(&edited).is_err(), "{expr}");
    }
    edited = v;
    edited["documents"][0]["postingRules"][0]
        .as_object_mut()
        .ok_or("rule")?
        .remove("roundingMode");
    assert!(parse(&edited).is_err());
    Ok(())
}

#[test]
fn studio_publish_report_aggregates_each_branch_and_masks_sensitive_field() -> TestResult {
    use crate::application::custom_report_compiler::CustomReport;
    let schema: Value = serde_json::from_str(IR_SCHEMA)?;
    let mut ast = schema["examples"][0].clone();
    ast["pages"][0]["visibleRules"] = json!({"available":"doc.fuel_cost_minor > 0"});
    ast["documents"][0]["headerFields"][1]["isSensitive"] = true.into();
    let bundle = parse(&ast)?;
    for sensitive in [false, true] {
        let mut report = CustomReport::compile(&bundle, "fleet_fuel_burn_report", sensitive)?;
        report.accumulate(
            "",
            r#"{"fuel_cost_minor":{"minor":"125","currency":"USD"}}"#,
        )?;
        for qty in ["100000000000", "250000000000"] {
            report.accumulate("routes", &json!({"distance_km_scaled11":qty}).to_string())?;
        }
        let totals = report.result()?;
        assert_eq!(totals["distance_km_scaled11"], "350000000000");
        assert_eq!(
            totals["fuel_cost_minor"],
            if sensitive {
                json!({"minor":"125","currency":"USD"})
            } else {
                Value::Null
            }
        );
    }
    Ok(())
}
