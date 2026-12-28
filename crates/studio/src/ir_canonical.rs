//! Canonical Wave-1 WIT (`aifina:docs/doc-posting-hook@1.0.0`) facade over [`erp_sdk_studio`].
#![forbid(unsafe_code)]
use aifina_core::*;
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use erp_sdk_studio::application::bundle_service::AxiomaIrBundle as SdkBundle;
use erp_sdk_studio::application::overlay_sandbox::{ActiveRevision, RevisionCommand as SdkRevCmd};
use erp_sdk_studio::application::publish_gatekeeper::{self as sdk_gate, ReferenceLock};
use erp_sdk_studio::domain::invalid;
use erp_sdk_studio::promote::{EmittedPhysicalPackage, PluginPhysicalPackageEmitter as SdkEmitter};
use erp_sdk_studio::sync::ast_patcher::{self as sdk_patch, PatchedSources};
use serde_json::{Value, json};
use std::{collections::BTreeMap, ops::Deref};
/// Single canonical Wave-1 WIT world for synchronous document posting hooks.
pub const CANONICAL_POSTING_HOOK_WORLD: &str = "aifina:docs/doc-posting-hook@1.0.0";
const SDK_WORLD: &str = "axioma:docs/doc-posting-hook@1.0.0";
const VERIFIER: &str = "axioma_ir_gate_v2";
type Res<T> = Result<T, ProblemDetails>;
type Keys = BTreeMap<String, VerifyingKey>;
fn jcs(v: &Value) -> Res<Vec<u8>> {
    canonicalize_jcs_bytes(v).map_err(invalid)
}
fn to_sdk(ast: &Value) -> Res<Value> {
    let mut sdk = ast.clone();
    for d in sdk["documents"].as_array_mut().into_iter().flatten() {
        for h in d["proCodeHooks"].as_array_mut().into_iter().flatten() {
            if h["wasiWorld"].as_str() != Some(CANONICAL_POSTING_HOOK_WORLD) {
                return Err(invalid(
                    "wasiWorld must be aifina:docs/doc-posting-hook@1.0.0",
                ));
            }
            h["wasiWorld"] = SDK_WORLD.into();
        }
    }
    Ok(sdk)
}
fn verify_att(b: &AxiomaIrBundle, keys: &Keys) -> Res<()> {
    let att = &b.0["publishGates"]["attestation"];
    if att["bundleAstSha256"] != b.ast_digest()? {
        let mut e = invalid("IR_BUNDLE_DIGEST_MISMATCH").with_status(422);
        e.problem_type = "urn:axioma:problem:studio:ir_bundle_digest_mismatch".into();
        e.code = "IR_BUNDLE_DIGEST_MISMATCH".into();
        return Err(e);
    }
    let id = att["verifierId"].as_str().ok_or_else(|| invalid("id"))?;
    let uv = "Untrusted attestation verifier";
    let k = keys.get(id).ok_or_else(|| invalid(uv))?;
    let s64 = att["signatureEd25519"].as_str();
    let raw = B64
        .decode(s64.ok_or_else(|| invalid("sig"))?)
        .map_err(invalid)?;
    let sig = Signature::from_slice(&raw).map_err(invalid)?;
    let mut s = att.clone();
    s.as_object_mut().and_then(|m| m.remove("signatureEd25519"));
    k.verify_strict(&jcs(&s)?, &sig).map_err(invalid)
}
fn bridge_sdk(ast: &Value) -> Res<(SdkBundle, Keys)> {
    let mut sdk = to_sdk(ast)?;
    // CLI add-ons mount section fragments in named slots. Recreate their host
    // page for SDK composition only. verify_att still checks the exact source IR.
    if sdk["storageTier"] == "zero_ddl_cst" {
        for page in sdk["pages"].as_array_mut().into_iter().flatten() {
            if page["slots"].as_array().is_some_and(|s| !s.is_empty())
                && page["ui_nodes"].as_array().is_some_and(|ns| {
                    !ns.is_empty() && ns.iter().all(|n| n["component"] == "AfSection")
                })
            {
                let children = page["ui_nodes"].take();
                page["ui_nodes"] = json!([{"component":"AfPage","children":children}]);
            }
        }
    }
    let key = SigningKey::from_bytes(&[0xA5; 32]);
    let rm = |v: &mut Value, k| v.as_object_mut().and_then(|m| m.remove(k));
    let mut att = rm(&mut sdk["publishGates"], "attestation").ok_or_else(|| invalid("att"))?;
    att["verifierId"] = VERIFIER.into();
    att["bundleAstSha256"] = format!("sha256:{}", jcs_sha256_hex(&sdk).map_err(invalid)?).into();
    rm(&mut att, "signatureEd25519");
    att["signatureEd25519"] = B64.encode(key.sign(&jcs(&att)?).to_bytes()).into();
    sdk["publishGates"]["attestation"] = att;
    let ks = BTreeMap::from([(VERIFIER.into(), key.verifying_key())]);
    Ok((SdkBundle::parse(&jcs(&sdk)?)?, ks))
}
fn verifiers() -> Res<Keys> {
    let raw = std::env::var("AXIOMA_STUDIO_VERIFIER_KEYS").map_err(|_| invalid("No keys"))?;
    let map: BTreeMap<String, String> = serde_json::from_str(&raw).map_err(invalid)?;
    map.into_iter()
        .map(|(id, b64)| {
            let v = B64.decode(b64).map_err(invalid)?;
            let b: [u8; 32] = v.try_into().map_err(|_| invalid("len"))?;
            Ok((id, VerifyingKey::from_bytes(&b).map_err(invalid)?))
        })
        .collect()
}
/// Canonical schema-validated IR bundle enforcing `aifina:docs/doc-posting-hook@1.0.0`.
pub struct AxiomaIrBundle(Value, SdkBundle);
impl Deref for AxiomaIrBundle {
    type Target = SdkBundle;
    fn deref(&self) -> &Self::Target {
        &self.1
    }
}
impl AxiomaIrBundle {
    /// Parses canonical JSON IR bytes and rejects any non-canonical `wasiWorld`.
    pub fn parse(bytes: &[u8]) -> Res<Self> {
        scan_json_strict(bytes).map_err(invalid)?;
        let ast: Value = serde_json::from_slice(bytes).map_err(invalid)?;
        let inner = SdkBundle::parse_with_allowed_worlds(bytes, &[CANONICAL_POSTING_HOOK_WORLD])?;
        Ok(Self(ast, inner))
    }
    /// Exact canonical JCS encoding preserving `aifina:docs/doc-posting-hook@1.0.0`.
    pub fn jcs(&self) -> Res<Vec<u8>> {
        jcs(&self.0)
    }
    /// Canonical AST digest covered by the Ed25519 attestation.
    pub fn ast_digest(&self) -> Res<String> {
        let mut ast = self.0.clone();
        ast["publishGates"]
            .as_object_mut()
            .and_then(|m| m.remove("attestation"));
        Ok(format!("sha256:{}", jcs_sha256_hex(&ast).map_err(invalid)?))
    }
    /// Lists every declared `proCodeHooks[].wasiWorld` string in this bundle.
    pub fn pro_code_hook_worlds(&self) -> Vec<&str> {
        let docs = self.0["documents"].as_array().into_iter().flatten();
        let hooks = docs.filter_map(|d| d["proCodeHooks"].as_array()).flatten();
        hooks.filter_map(|h| h["wasiWorld"].as_str()).collect()
    }
}
/// Product publish-gate SPI operating on canonical [`AxiomaIrBundle`].
pub trait PublishGateValidator {
    /// Checks product-specific invariants before admission.
    fn validate(&self, bundle: &AxiomaIrBundle) -> Res<()>;
}
struct Bridge<'a>(&'a dyn PublishGateValidator, &'a AxiomaIrBundle);
impl erp_sdk_studio::ports::PublishGateValidator for Bridge<'_> {
    fn validate(&self, _: &SdkBundle) -> Res<()> {
        self.0.validate(self.1)
    }
}
/// Runs composition, reconciliation, reference checks, product SPI, and Ed25519 attestation.
pub fn prepare_revision(
    b: &AxiomaIrBundle,
    prev: Option<&AxiomaIrBundle>,
    lock: &ReferenceLock,
    v: &dyn PublishGateValidator,
    keys: &Keys,
) -> Res<Vec<u8>> {
    let (sdk, bk) = bridge_sdk(&b.0)?;
    sdk_gate::prepare_revision(&sdk, prev.map(|x| &x.1), lock, &Bridge(v, b), &bk)?;
    verify_att(b, keys)?;
    b.jcs()
}
/// Admits a canonical signed bundle using the deployment's trusted verifier registry.
pub fn admit(
    b: &AxiomaIrBundle,
    prev: Option<&AxiomaIrBundle>,
    lock: &ReferenceLock,
    v: &dyn PublishGateValidator,
) -> Res<String> {
    let raw = prepare_revision(b, prev, lock, v, &verifiers()?)?;
    String::from_utf8(raw).map_err(invalid)
}
/// Scope-validated Studio revision command delegating core validation to [`erp_sdk_studio`].
pub struct RevisionCommand(SdkRevCmd, Option<Value>, Option<(String, String, Value)>);
impl Deref for RevisionCommand {
    type Target = SdkRevCmd;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl RevisionCommand {
    /// Validates command scope and required payload fields.
    pub fn parse(key: &str, body: &Value, sandbox: bool) -> Res<Self> {
        let pv = body.get("preview").and_then(|p| {
            let (r, y) = (p.get("rust")?.as_str()?, p.get("yaml")?.as_str()?);
            Some((r.into(), y.into(), p.get("plan")?.clone()))
        });
        let b = body.get("bundle").cloned();
        Ok(Self(SdkRevCmd::parse(key, body, sandbox)?, b, pv))
    }
    /// Parses the canonical IR bundle embedded in a `PUBLISH` or `PREVIEW` command.
    pub fn bundle(&self) -> Res<Option<AxiomaIrBundle>> {
        let Some(ast) = &self.1 else { return Ok(None) };
        if ast["moduleKey"] != self.0.module_key {
            return Err(invalid("module key"));
        }
        Ok(Some(AxiomaIrBundle::parse(&jcs(ast)?)?))
    }
    /// Admits the attested candidate, enforcing preview source binding when present.
    pub fn admit_bundle(
        &self,
        c: &AxiomaIrBundle,
        prev: Option<&AxiomaIrBundle>,
        lock: &ReferenceLock,
        v: &dyn PublishGateValidator,
    ) -> Res<String> {
        let Some((rust, yaml, plan)) = &self.2 else {
            return admit(c, prev, lock, v);
        };
        let ag = StudioVibeAgent::introspect(self.0.is_sandbox, rust, yaml)?;
        if prev.is_some_and(|h| h.ast_digest().ok() != ag.original_digest().ok()) {
            return Err(invalid("Preview sources differ from the active overlay"));
        }
        let ed = ag.plan(&jcs(plan)?)?.constrained_act()?;
        let act = ed.sandbox_preview(c, self.0.revision_id.clone(), lock, v, &verifiers()?)?;
        Ok(act.bundle_jcs)
    }
}
/// Emits physical promotion packages bound to `aifina:docs/doc-posting-hook@1.0.0`.
#[derive(Default)]
pub struct PluginPhysicalPackageEmitter;
impl PluginPhysicalPackageEmitter {
    /// Verifies attestation and emits physical table DDL + canonical WIT metadata.
    pub fn emit(&self, b: &AxiomaIrBundle, keys: &Keys, epoch: i64) -> Res<EmittedPhysicalPackage> {
        verify_att(b, keys)?;
        let (sdk, bk) = bridge_sdk(&b.0)?;
        let mut pkg = SdkEmitter.emit(&sdk, &bk, epoch)?;
        let (old_w, new_w) = (
            "contracts/wit/axioma-docs.wit",
            "contracts/wit/aifina-docs.wit",
        );
        for s in [&mut pkg.wit_contract_json, &mut pkg.rust_lib_rs] {
            *s = s
                .replace(old_w, new_w)
                .replace(SDK_WORLD, CANONICAL_POSTING_HOOK_WORLD);
        }
        Ok(pkg)
    }
}
/// Lossless edit to Rust `TITLE` and canonical YAML IR title preserving `aifina:docs` world.
pub fn patch_title(rust: &str, yaml: &str, title: &str) -> Res<PatchedSources> {
    let yv: Value = oneyaml::from_str(yaml).map_err(invalid)?;
    AxiomaIrBundle::parse(&jcs(&yv)?)?;
    let sy = yaml.replace(CANONICAL_POSTING_HOOK_WORLD, SDK_WORLD);
    let sdk = sdk_patch::patch_title(rust, &sy, title)?;
    let ny = sdk.yaml.replace(SDK_WORLD, CANONICAL_POSTING_HOOK_WORLD);
    let jcs = jcs(&oneyaml::from_str(&ny).map_err(invalid)?)?;
    AxiomaIrBundle::parse(&jcs)?;
    Ok(PatchedSources {
        rust: sdk.rust,
        yaml: ny,
        jcs,
    })
}
/// Constrained authoring session over canonical IR sources.
pub struct StudioVibeAgent<'a>(&'a str, &'a str, AxiomaIrBundle);
/// Schema-checked title edit plan.
pub struct StudioEditPlan<'a>(&'a StudioVibeAgent<'a>, String);
/// Local edit awaiting independently attested preview admission.
pub struct SandboxEdit<'a>(&'a AxiomaIrBundle, PatchedSources);
impl<'a> StudioVibeAgent<'a> {
    /// Opens a sandbox authoring session enforcing canonical WIT world.
    pub fn introspect(is_sandbox: bool, rust: &'a str, yaml: &'a str) -> Res<Self> {
        if !is_sandbox {
            let e = ProblemDetails::from_code("axioma.studio.scope_denied", "Sandbox");
            return Err(e.with_status(403));
        }
        let v: Value = oneyaml::from_str(yaml).map_err(invalid)?;
        Ok(Self(rust, yaml, AxiomaIrBundle::parse(&jcs(&v)?)?))
    }
    /// Digest of the inspected canonical sources.
    pub fn original_digest(&self) -> Res<String> {
        self.2.ast_digest()
    }
    /// Counts-only model prompt excluding authored text, record IDs, or money.
    pub fn prompt(&self) -> Res<Vec<u8>> {
        let d = self.2.0["documents"].as_array().map_or(0, Vec::len);
        let c = self.2.0["catalogs"].as_array().map_or(0, Vec::len);
        jcs(&json!({"operation":"replaceTitle","documents":d,"catalogs":c}))
    }
    /// Validates an edit plan against the closed operation schema.
    pub fn plan(&self, plan: &[u8]) -> Res<StudioEditPlan<'_>> {
        scan_json_strict(plan).map_err(invalid)?;
        let v: Value = serde_json::from_slice(plan).map_err(invalid)?;
        let obj = v.as_object().ok_or_else(|| invalid("plan"))?;
        let t = obj.get("title").and_then(Value::as_str).unwrap_or("");
        let n = t.chars().count();
        if obj.len() != 2 || v["operation"] != "replaceTitle" || !(1..=256).contains(&n) {
            return Err(invalid("Invalid edit plan"));
        }
        Ok(StudioEditPlan(self, t.into()))
    }
}
impl<'a> StudioEditPlan<'a> {
    /// Applies the validated title edit atomically to both sources.
    pub fn constrained_act(self) -> Res<SandboxEdit<'a>> {
        let p = patch_title(self.0.0, self.0.1, &self.1)?;
        Ok(SandboxEdit(&self.0.2, p))
    }
}
impl SandboxEdit<'_> {
    /// Patched Rust and YAML sources plus canonical JCS bytes.
    pub fn sources(&self) -> &PatchedSources {
        &self.1
    }
    /// Admits the independently attested revision matching the planned edit on the overlay.
    pub fn sandbox_preview(
        &self,
        c: &AxiomaIrBundle,
        revision_id: CustomRecordId,
        lock: &ReferenceLock,
        v: &dyn PublishGateValidator,
        keys: &Keys,
    ) -> Res<ActiveRevision> {
        if c.ast_digest()? != AxiomaIrBundle::parse(&self.1.jcs)?.ast_digest()? {
            return Err(invalid("Attested revision differs from planned edit"));
        }
        let raw = prepare_revision(c, Some(self.0), lock, v, keys)?;
        let bundle_jcs = String::from_utf8(raw).map_err(invalid)?;
        let mk = c.0["moduleKey"].as_str().ok_or_else(|| invalid("mk"))?;
        Ok(ActiveRevision {
            module_key: mk.into(),
            revision_id,
            generation: 0,
            is_sandbox: true,
            bundle_jcs,
        })
    }
}
