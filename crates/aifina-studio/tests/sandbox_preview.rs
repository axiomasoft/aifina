//! Constrained authoring through the public Studio facade. No persistence or renderer.
#![forbid(unsafe_code)]

use aifina_core::{CustomRecordId, ProblemDetails, canonicalize_jcs_bytes, jcs_sha256_hex};
use aifina_studio::{
    application::{
        bundle_service::AxiomaIrBundle,
        overlay_sandbox::{ActiveRevision, PREVIEW, RevisionCommand},
        publish_gatekeeper::ReferenceLock,
    },
    axf_compiler::{AxfCompiler, ShellPersona},
    chief_workbench_schema,
    copilot::studio_vibe_agent::{SandboxEdit, StudioVibeAgent},
    domain::invalid,
    ports::PublishGateValidator,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};
use std::{cell::Cell, collections::BTreeMap};

type Result<T = (), E = Box<dyn std::error::Error>> = std::result::Result<T, E>;
const INVALID: (&str, u16) = ("axioma.validation.invalid_payload", 400);
const DENIED: (&str, u16) = ("axioma.studio.scope_denied", 403);
const ALICE: &str = "alice@example.invalid";
const BOB: &str = "bob@example.invalid";
const PLAN: &[u8] = br#"{"operation":"replaceTitle","title":"Fleet"}"#;
const ORIGINAL: &str = "sha256:c96a532e3b7aed49ea744245c09649d2bfbf6df1223b6174bb4b8991d57d4dc2";
const VERIFIER: &str = "axioma_ir_gate_v2";

fn rejected<T>(
    result: std::result::Result<T, ProblemDetails>,
    expected: (&str, u16),
) -> Result<String> {
    let problem = result.err().ok_or("unexpected admission")?;
    assert_eq!((problem.code.as_str(), problem.status), expected);
    let diagnostic = String::from_utf8(canonicalize_jcs_bytes(&problem)?)?;
    for private in [
        ALICE,
        BOB,
        "1250050",
        "9743621",
        "cst_",
        "01963a90",
        "acme.fleet",
        "waybill_posting_hook",
        "fuel_cost_minor",
        "Путевые листы",
        "local annotation",
    ] {
        assert!(!diagnostic.contains(private), "authored data in diagnostic");
    }
    Ok(problem.detail)
}

// Construct the attested candidate from the checked-in example, never from patch output.
fn fixture(title: &str, count: usize) -> Result<Value> {
    let mut schema: Value = serde_json::from_str(include_str!(
        "../../../plan/examples/schemas/axioma-ir-v2.schema.json"
    ))?;
    let mut ir = schema["examples"][0].take();
    let doc = &mut ir["documents"][0];
    doc["postingRules"][0]["bookCode"] = json!("STATUTORY");
    doc["proCodeHooks"][0]["wasiWorld"] = json!("aifina:docs/doc-posting-hook@1.0.0");
    ir["title"] = title.into();
    ir["moduleLinks"] = json!([]);
    let page = &mut ir["pages"][0];
    page["visibleRules"] = json!({});
    page["slots"] = json!(["doc.waybill.header.right"]);
    page["ui_nodes"][0]["children"] = (0..count)
        .map(|i| {
            json!({
                "component":"AfSection","props":{"id":format!("section_{i}"),"title":"Summary"},
                "children":[{"component":"AfCard","props":{"id":format!("card_{i}"),"title":"Card"},
                    "children":[{"component":"AfKpi","props":{
                        "id":format!("kpi_{i}"),"label":"Metric","metricKey":"test.metric"
                    }}]}]
            })
        })
        .collect();
    Ok(ir)
}

fn signed(mut ir: Value, seed: u8) -> Result<Value> {
    let mut att = ir["publishGates"]
        .as_object_mut()
        .ok_or("gates")?
        .remove("attestation")
        .ok_or("attestation")?;
    att["bundleAstSha256"] = format!("sha256:{}", jcs_sha256_hex(&ir)?).into();
    att.as_object_mut()
        .ok_or("attestation")?
        .remove("signatureEd25519");
    let sig = SigningKey::from_bytes(&[seed; 32]).sign(&canonicalize_jcs_bytes(&att)?);
    att["signatureEd25519"] = STANDARD.encode(sig.to_bytes()).into();
    ir["publishGates"]["attestation"] = att;
    Ok(ir)
}

fn bundle(ir: &Value) -> Result<AxiomaIrBundle> {
    Ok(AxiomaIrBundle::parse(&canonicalize_jcs_bytes(ir)?)?)
}

struct Sources {
    rust: String,
    yaml: String,
}

impl Sources {
    fn new(title: &str, count: usize) -> Result<Self> {
        let note = if title == ALICE {
            "cst_00000000010000000000000009 1250050"
        } else {
            "cst_00000000010000000000000008 9743621"
        };
        let body = oneyaml::to_string(&signed(fixture(title, count)?, 29)?)?;
        Ok(Self {
            rust: format!(
                "// {note}\nconst TITLE: &str = \"{title}\";\nfn waybill_posting_hook() {{}}\n"
            ),
            yaml: format!("# local annotation {note}\n{body}"),
        })
    }

    fn session(&self) -> Result<StudioVibeAgent<'_>> {
        Ok(StudioVibeAgent::introspect(true, &self.rust, &self.yaml)?)
    }

    fn unchanged(&self, agent: &StudioVibeAgent<'_>, count: usize) -> Result {
        let expected = Self::new(ALICE, count)?;
        assert!(self.rust == expected.rust && self.yaml == expected.yaml);
        let digest = match count {
            1 => ORIGINAL,
            12 => "sha256:709694235afc5bcc855d99e96dbf23a89c93699f452458194ba9da0cf0828963",
            _ => return Err("unexpected fixture".into()),
        };
        assert_eq!(agent.original_digest()?, digest);
        Ok(())
    }
}

// AXF uses flat node properties and a separate trusted set of dialog IDs.
fn flatten(node: &mut Value) -> Result<(), ProblemDetails> {
    let object = node.as_object_mut().ok_or_else(|| invalid("node"))?;
    let Some(Value::Object(props)) = object.remove("props") else {
        return Err(invalid("props"));
    };
    object.extend(props);
    if let Some(Value::Array(children)) = object.get_mut("children") {
        children.iter_mut().try_for_each(flatten)?;
    }
    Ok(())
}

#[derive(Default)]
struct LayoutGate {
    stacked: bool,
    calls: Cell<usize>,
}

impl PublishGateValidator for LayoutGate {
    fn validate(&self, candidate: &AxiomaIrBundle) -> Result<(), ProblemDetails> {
        self.calls.set(self.calls.get() + 1);
        assert_eq!(candidate.posting_rules().len(), 1);
        assert!(candidate.has_reports());
        let compiler = AxfCompiler {
            persona: ShellPersona::ChiefAccountant,
            eligible: &|_| true,
            pdp: &|_| true,
            in_budget: &|_| true,
        };
        let mut document = chief_workbench_schema(&compiler)?.document;
        let mut ir: Value = serde_json::from_slice(&candidate.jcs()?).map_err(invalid)?;
        let mut children = ir["pages"][0]["ui_nodes"][0]["children"].take();
        children
            .as_array_mut()
            .ok_or_else(|| invalid("sections"))?
            .iter_mut()
            .try_for_each(flatten)?;
        document.schema_json["root"]["children"] = children;
        let mut dialogs = std::collections::BTreeSet::from(["card_0".into()]);
        if self.stacked {
            dialogs.insert("section_0".into());
        }
        let shell = compiler.compile(document, BTreeMap::new(), dialogs)?;
        assert_eq!(shell.dialogs.len(), 1);
        assert!(shell.dialogs.contains("card_0"));
        Ok(())
    }
}

fn preview(
    edit: &SandboxEdit<'_>,
    candidate: &AxiomaIrBundle,
    gate: &LayoutGate,
) -> Result<ActiveRevision, ProblemDetails> {
    let public = STANDARD
        .decode("6NpjpAymh8h8/OBcskp4bH51zEnHDbVXPwJvHGqGzqo=")
        .map_err(invalid)?;
    let keys = BTreeMap::from([(
        VERIFIER.into(),
        public.as_slice().try_into().map_err(invalid)?,
    )]);
    edit.sandbox_preview(
        candidate,
        CustomRecordId::from_parts(1, 0, 9),
        &ReferenceLock::default(),
        gate,
        &keys,
    )
}

#[test]
fn scope_precedes_parsing_and_prompt_is_counts_only() -> Result {
    for (title, digest) in [
        (ALICE, ORIGINAL),
        (
            BOB,
            "sha256:6e9b4296797224fb50a33a8bf6b3d7ed91cdefa34194ba75920f71a2b4c75294",
        ),
    ] {
        let source = Sources::new(title, 1)?;
        rejected(
            StudioVibeAgent::introspect(false, &source.rust, &source.yaml),
            DENIED,
        )?;
        let agent = source.session()?;
        assert_eq!(agent.original_digest()?, digest);
        assert!(agent.prompt()? == br#"{"catalogs":1,"documents":1,"operation":"replaceTitle"}"#);
    }
    rejected(StudioVibeAgent::introspect(false, ALICE, "["), DENIED)?;
    rejected(
        RevisionCommand::parse(PREVIEW, &json!({"isSandbox":false}), false),
        DENIED,
    )?;
    Ok(())
}

#[test]
fn only_bounded_title_replacements_reach_the_overlay() -> Result {
    let source = Sources::new(ALICE, 1)?;
    let agent = source.session()?;
    for (title, digest) in [
        (
            "X".to_owned(),
            "sha256:e19d537ea7153a543eb116479e4760289b666b097d0f700e0edeca13cda5c4aa",
        ),
        (
            "界".repeat(200),
            "sha256:2cdbb3e3b733301cb3d4d04b8ba108ab576594d2451f18152ba781113b8b4f36",
        ),
    ] {
        let plan = canonicalize_jcs_bytes(&json!({"operation":"replaceTitle","title":title}))?;
        let edit = agent.plan(&plan)?.constrained_act()?;
        let patched = edit.sources();
        assert!(patched.rust == source.rust.replace(ALICE, &title));
        assert!(patched.yaml == source.yaml.replace(ALICE, &title));
        let candidate = signed(fixture(&title, 1)?, 29)?;
        assert_eq!(
            candidate["publishGates"]["attestation"]["bundleAstSha256"],
            digest
        );
        let gate = LayoutGate::default();
        let overlay = preview(&edit, &bundle(&candidate)?, &gate)?;
        assert_eq!(gate.calls.get(), 1);
        assert!(overlay.is_sandbox);
        assert_eq!(overlay.generation, 0);
        assert_eq!(overlay.module_key, "acme.fleet");
        assert_eq!(
            overlay.revision_id.to_string(),
            "cst_00000000010000000000000009"
        );
        assert!(overlay.bundle_jcs.as_bytes() == canonicalize_jcs_bytes(&candidate)?);
        source.unchanged(&agent, 1)?;
    }
    Ok(())
}

#[test]
fn plan_limits_and_closed_operation_schema() -> Result {
    let source = Sources::new(ALICE, 1)?;
    let agent = source.session()?;
    for bytes in [
        r#"{"operation":"replaceTitle","title":""}"#,
        r#"{"operation":"replaceTitle","title":0}"#,
        r#"{"operation":"replaceTitle"}"#,
        r#"{"title":"Fleet"}"#,
        r#"{"operation":"replaceTitle","title":"Fleet","keyLedger":{}}"#,
        r#"{"operation":"replaceTitle","title":"Fleet","system":true}"#,
        r#"{"operation":"editSystem","title":"Fleet"}"#,
        r#"{"operation":"publish","title":"Fleet"}"#,
        r#"{"operation":"replaceTitle","title":"A","title":"B"}"#,
        r#"{"operation":"replaceTitle","title":"Fleet""#,
    ] {
        rejected(agent.plan(bytes.as_bytes()), INVALID)?;
        source.unchanged(&agent, 1)?;
    }
    // The plan permits 256 scalars, but the signed IR schema caps title at 200.
    for size in [201, 256, 257] {
        let plan =
            canonicalize_jcs_bytes(&json!({"operation":"replaceTitle","title":"界".repeat(size)}))?;
        if size == 257 {
            rejected(agent.plan(&plan), INVALID)?;
        } else {
            let detail = rejected(agent.plan(&plan)?.constrained_act(), INVALID)?;
            assert!(detail.ends_with("is longer than 200 characters"));
        }
        source.unchanged(&agent, 1)?;
    }
    Ok(())
}

#[test]
fn divergent_title_and_stale_overlay_stop_before_admission() -> Result {
    let source = Sources::new(ALICE, 1)?;
    let other = Sources::new(BOB, 1)?;
    let agent = StudioVibeAgent::introspect(true, &other.rust, &source.yaml)?;
    assert_eq!(
        rejected(agent.plan(PLAN)?.constrained_act(), INVALID)?,
        "Rust and YAML title differ"
    );
    assert_eq!(agent.original_digest()?, ORIGINAL);
    assert!(other.rust == Sources::new(BOB, 1)?.rust);
    assert!(source.yaml == Sources::new(ALICE, 1)?.yaml);

    let body = json!({
        "moduleKey":"acme.fleet","revisionId":"cst_00000000010000000000000009",
        "expectedGeneration":1,"isSandbox":true,"bundle":signed(fixture("Fleet",1)?,29)?,
        "preview":{"rust":source.rust,"yaml":source.yaml,"plan":{"operation":"replaceTitle","title":"Fleet"}}
    });
    let command = RevisionCommand::parse(PREVIEW, &body, true)?;
    let candidate = command.bundle()?.ok_or("missing bundle")?;
    let head = bundle(&signed(fixture(BOB, 1)?, 29)?)?;
    let gate = LayoutGate::default();
    let result = command.admit_bundle(&candidate, Some(&head), &ReferenceLock::default(), &gate);
    assert_eq!(
        rejected(result, INVALID)?,
        "Preview sources differ from the active overlay"
    );
    assert_eq!(gate.calls.get(), 0);
    source.unchanged(&source.session()?, 1)
}

#[test]
fn candidate_identity_and_attestation_are_independently_bound() -> Result {
    let source = Sources::new(ALICE, 1)?;
    let agent = source.session()?;
    let edit = agent.plan(PLAN)?.constrained_act()?;
    let mut system = fixture("Fleet", 1)?;
    system["documents"][0]["proCodeHooks"][0]["handlerSymbol"] = json!("other_hook");
    let mut stale = fixture("Fleet", 1)?;
    stale["publishGates"]["attestation"] =
        signed(fixture(ALICE, 1)?, 29)?["publishGates"]["attestation"].take();
    let mut swapped = signed(fixture("Fleet", 1)?, 29)?;
    swapped["publishGates"]["attestation"]["signatureEd25519"] =
        signed(fixture("Other", 1)?, 29)?["publishGates"]["attestation"]["signatureEd25519"].take();
    let mut unknown = fixture("Fleet", 1)?;
    unknown["publishGates"]["attestation"]["verifierId"] = json!("reghub_notary_v2");
    let different = "Attested revision differs from planned edit";
    for (candidate, expected, calls, detail) in [
        (
            signed(fixture("Other", 1)?, 29)?,
            INVALID,
            0,
            Some(different),
        ),
        (signed(system, 29)?, INVALID, 0, Some(different)),
        (
            stale,
            ("IR_BUNDLE_DIGEST_MISMATCH", 422),
            1,
            Some("IR_BUNDLE_DIGEST_MISMATCH"),
        ),
        (
            signed(unknown, 29)?,
            INVALID,
            1,
            Some("Untrusted attestation verifier"),
        ),
        (swapped, INVALID, 1, None),
        (signed(fixture("Fleet", 1)?, 30)?, INVALID, 1, None),
    ] {
        let gate = LayoutGate::default();
        let actual = rejected(preview(&edit, &bundle(&candidate)?, &gate), expected)?;
        if let Some(reason) = detail {
            assert_eq!(actual, reason);
        }
        assert_eq!(gate.calls.get(), calls);
        source.unchanged(&agent, 1)?;
    }
    Ok(())
}

#[test]
fn signed_layout_and_axf_reject_over_budget_and_nested_dialogs() -> Result {
    for (sections, stacked, calls, reason) in [
        (
            12,
            false,
            0,
            "AXF screen exceeds its section, widget or primary action budget",
        ),
        (1, true, 1, "Stacked AXF dialogs"),
    ] {
        let source = Sources::new(ALICE, sections)?;
        let agent = source.session()?;
        let edit = agent.plan(PLAN)?.constrained_act()?;
        let candidate = bundle(&signed(fixture("Fleet", sections)?, 29)?)?;
        let gate = LayoutGate {
            stacked,
            ..Default::default()
        };
        assert_eq!(
            rejected(preview(&edit, &candidate, &gate), INVALID)?,
            reason
        );
        assert_eq!(gate.calls.get(), calls);
        assert_eq!(rejected(gate.validate(&candidate), INVALID)?, reason);
        source.unchanged(&agent, sections)?;
    }
    Ok(())
}

#[test]
fn ir_to_wit_to_component_load_uses_canonical_world() -> Result {
    use aifina_wasm_host::{DeploymentProfile, WasmHostRuntime, wasmtime::component::Component};
    let parsed = bundle(&signed(fixture(ALICE, 1)?, 29)?)?;
    assert_eq!(
        parsed.pro_code_hook_worlds(),
        vec![aifina_studio::CANONICAL_POSTING_HOOK_WORLD]
    );
    let mut drifted = fixture(ALICE, 1)?;
    drifted["documents"][0]["proCodeHooks"][0]["wasiWorld"] =
        json!("axioma:docs/doc-posting-hook@1.0.0");
    assert!(bundle(&drifted).is_err());
    let mut res = wit_parser::Resolve::default();
    let pkg = res.push_source(
        "aifina-docs.wit",
        include_str!("../../../contracts/wit/aifina-docs.wit"),
    )?;
    let w = res.select_world(&[pkg], Some("doc-posting-hook"))?;
    let n = &res.packages[pkg].name;
    let ver = n
        .version
        .as_ref()
        .map(ToString::to_string)
        .unwrap_or_default();
    assert_eq!(
        format!("{}:{}/{}@{ver}", n.namespace, n.name, res.worlds[w].name),
        aifina_studio::CANONICAL_POSTING_HOOK_WORLD
    );
    let wasm = aifina_testkit::posting_guest::guest(43, "USD")?;
    aifina_wasm_host::validate_posting_hook_module(&wasm)?;
    let rt = WasmHostRuntime::new(DeploymentProfile::OfficeDesktop4GiB, false)?;
    let _comp = Component::from_binary(rt.hook_engine(), &wasm)?;
    Ok(())
}

#[path = "sandbox_preview/source_roundtrip.rs"]
mod source_roundtrip;
