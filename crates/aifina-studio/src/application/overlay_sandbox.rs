//! Admission and committed revision notifications shared by the two hosts.
use super::{
    bundle_service::AxiomaIrBundle,
    publish_gatekeeper::{ReferenceLock, prepare_revision},
};
use crate::{domain::invalid, ports::PublishGateValidator};
use aifina_core::{CustomRecordId, ProblemDetails, TenantCtx};
use arc_swap::ArcSwap;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::VerifyingKey;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    sync::{Arc, LazyLock},
};
use tokio::sync::broadcast;

/// Command key for admission of a signed bundle.
pub const PUBLISH: &str = "studio.schema.publish";
/// Attested AST edit restricted to an authenticated overlay.
pub const PREVIEW: &str = "studio.schema.preview";
/// Command key for returning to the active parent.
pub const ROLLBACK: &str = "studio.schema.rollback";
/// Semantic view of the committed head.
pub const HEAD: &str = "studio.schema.active";

/// Scope is an assertion against the authenticated session.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RevisionCommand {
    /// Fully qualified Studio module.
    pub module_key: String,
    /// Immutable target revision.
    pub revision_id: CustomRecordId,
    /// Generation observed by the editor; zero creates the first head.
    pub expected_generation: i64,
    /// Sandbox branch of the module.
    pub is_sandbox: bool,
    bundle: Option<Value>,
    preview: Option<PreviewSources>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PreviewSources {
    rust: String,
    yaml: String,
    plan: Value,
}

impl RevisionCommand {
    /// Validate the command against the trusted scope.
    pub fn parse(key: &str, body: &Value, sandbox: bool) -> Result<Self, ProblemDetails> {
        if (key == PREVIEW && !sandbox)
            || body.get("isSandbox").and_then(Value::as_bool) != Some(sandbox)
        {
            return Err(ProblemDetails::from_code(
                "aifina.studio.scope_denied",
                "revision scope differs from session",
            )
            .with_status(403));
        }
        let cmd: Self = serde_json::from_value(body.clone()).map_err(invalid)?;
        if cmd.expected_generation < 0
            || matches!(key, PUBLISH | PREVIEW) != cmd.bundle.is_some()
            || (key == PREVIEW) != cmd.preview.is_some()
        {
            return Err(invalid("invalid revision operation"));
        }
        Ok(cmd)
    }
    /// Bind the independently attested candidate to the constrained source edit.
    pub fn admit_bundle(
        &self,
        candidate: &AxiomaIrBundle,
        previous: Option<&AxiomaIrBundle>,
        lock: &ReferenceLock,
        validator: &dyn PublishGateValidator,
    ) -> Result<String, ProblemDetails> {
        let Some(sources) = &self.preview else {
            return admit(candidate, previous, lock, validator);
        };
        use crate::copilot::studio_vibe_agent::StudioVibeAgent;
        let agent = StudioVibeAgent::introspect(self.is_sandbox, &sources.rust, &sources.yaml)?;
        if let Some(head) = previous
            && head.ast_digest()? != agent.original_digest()?
        {
            return Err(invalid("Preview sources differ from the active overlay"));
        }
        let edit = agent
            .plan(&aifina_core::canonicalize_jcs_bytes(&sources.plan).map_err(invalid)?)?
            .constrained_act()?;
        Ok(edit
            .sandbox_preview(
                candidate,
                self.revision_id.clone(),
                lock,
                validator,
                &verifiers()?,
            )?
            .bundle_jcs)
    }

    /// Parse the exact signed IR supplied by the editor.
    pub fn bundle(&self) -> Result<Option<AxiomaIrBundle>, ProblemDetails> {
        self.bundle
            .as_ref()
            .map(|ast| {
                if ast["moduleKey"] != self.module_key {
                    return Err(invalid("module key differs from attested bundle"));
                }
                AxiomaIrBundle::parse(&aifina_core::canonicalize_jcs_bytes(ast).map_err(invalid)?)
            })
            .transpose()
    }
}

/// The deployment owns the verifier registry. No key is accepted from a command.
pub fn admit(
    bundle: &AxiomaIrBundle,
    previous: Option<&AxiomaIrBundle>,
    lock: &ReferenceLock,
    product: &dyn PublishGateValidator,
) -> Result<String, ProblemDetails> {
    String::from_utf8(prepare_revision(
        bundle,
        previous,
        lock,
        product,
        &verifiers()?,
    )?)
    .map_err(invalid)
}

fn verifiers() -> Result<BTreeMap<String, VerifyingKey>, ProblemDetails> {
    let registry = std::env::var("AIFINA_STUDIO_VERIFIER_KEYS")
        .map_err(|_| invalid("Studio verifier registry unavailable"))?;
    let encoded: BTreeMap<String, String> = serde_json::from_str(&registry).map_err(invalid)?;
    encoded
        .into_iter()
        .map(|(id, b64)| {
            let bytes = STANDARD
                .decode(b64)
                .map_err(invalid)?
                .try_into()
                .map_err(|_| invalid("invalid verifier length"))?;
            Ok((id, VerifyingKey::from_bytes(&bytes).map_err(invalid)?))
        })
        .collect()
}

impl AxiomaIrBundle {
    /// Resolve entity identities from other active, previously attested modules.
    pub fn extend_lock(&self, replacing: &str, lock: &mut ReferenceLock) {
        use super::bundle_service::items;
        let module = self.ast["moduleKey"].as_str().unwrap_or_default();
        for (section, kind) in [
            ("catalogs", "catalog"),
            ("documents", "document"),
            ("infoRegisters", "info_register"),
        ] {
            for entity in items(&self.ast, section) {
                if let Some(key) = entity["key"].as_str() {
                    lock.external.insert(format!("{module}.{key}"), kind.into());
                }
            }
        }
        fn refs(node: &Value, module: &str, lock: &mut ReferenceLock) {
            if let Some(map) = node.as_object() {
                let fq = map
                    .get("targetModule")
                    .and_then(Value::as_str)
                    .zip(map.get("targetKey").and_then(Value::as_str))
                    .map(|(m, k)| format!("{m}.{k}"));
                for target in ["refTarget", "rootEntity", "target", "ref"]
                    .into_iter()
                    .filter_map(|k| node[k].as_str())
                    .chain(fq.as_deref())
                {
                    if target.rsplit_once('.').is_some_and(|(m, _)| m == module) {
                        lock.retained.insert(target.into());
                    }
                }
                for v in map.values() {
                    refs(v, module, lock);
                }
            } else if let Some(arr) = node.as_array() {
                for v in arr {
                    refs(v, module, lock);
                }
            }
        }
        refs(&self.ast, replacing, lock);
    }

    /// Indexed scalar fields of published zero-DDL entities.
    pub fn indexes(&self) -> impl Iterator<Item = (String, &str)> {
        use super::bundle_service::items;
        let module = self.ast["moduleKey"].as_str().unwrap_or_default();
        items(&self.ast, "catalogs")
            .chain(items(&self.ast, "documents"))
            .flat_map(move |e| {
                let entity = format!("{module}.{}", e["key"].as_str().unwrap_or_default());
                items(e, "fields")
                    .chain(items(e, "headerFields"))
                    .filter(|f| f["indexed"] == true)
                    .filter_map(move |f| Some((entity.clone(), f["key"].as_str()?)))
            })
    }

    /// Whether publication needs a scoped report plan.
    pub fn has_reports(&self) -> bool {
        super::bundle_service::items(&self.ast, "reports")
            .next()
            .is_some()
    }
}

/// Immutable schema snapshot carried by a committed change.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveRevision {
    /// Fully qualified Studio module.
    pub module_key: String,
    /// Immutable target revision.
    pub revision_id: CustomRecordId,
    /// Monotonic activation generation, including rollbacks.
    pub generation: i64,
    /// Sandbox branch of the module.
    pub is_sandbox: bool,
    /// Canonical attested IR for rendering.
    pub bundle_jcs: String,
}

type Scope = (String, String, bool, String);
static ACTIVE: LazyLock<ArcSwap<BTreeMap<Scope, Arc<ActiveRevision>>>> =
    LazyLock::new(|| ArcSwap::from_pointee(BTreeMap::new()));
static RELOADED: LazyLock<broadcast::Sender<Scope>> = LazyLock::new(|| broadcast::channel(128).0);

/// Install an already committed head. Late receipts cannot rewind the local renderer.
pub fn committed(ctx: &TenantCtx, head: ActiveRevision) {
    let scope = (
        ctx.tenant_id.to_string(),
        ctx.org_id.to_string(),
        head.is_sandbox,
        head.module_key.clone(),
    );
    let head = Arc::new(head);
    let previous = ACTIVE.rcu(|map| {
        if map
            .get(&scope)
            .is_some_and(|old| old.generation >= head.generation)
        {
            return Arc::clone(map);
        }
        let mut next = (**map).clone();
        next.insert(scope.clone(), head.clone());
        Arc::new(next)
    });
    if previous
        .get(&scope)
        .is_none_or(|old| old.generation < head.generation)
    {
        let _ = RELOADED.send(scope);
    }
}

/// Renderer sessions receive committed SchemaReloaded scope invalidations.
pub fn schema_reloaded() -> broadcast::Receiver<(String, String, bool, String)> {
    RELOADED.subscribe()
}

/// A native overlay operation always selects the isolated branch, irrespective of its payload.
pub fn local_operation(key: &str) -> (&str, bool) {
    match key {
        "studio.overlay.preview" => (PREVIEW, true),
        "studio.overlay.publish" => (PUBLISH, true),
        "studio.overlay.rollback" => (ROLLBACK, true),
        "studio.overlay.record.create" => ("studio.record.create", true),
        "studio.overlay.link.create" => ("studio.link.create", true),
        "studio.overlay.active" => (HEAD, true),
        "studio.overlay.report" => ("studio.report", true),
        "studio.overlay.record" => ("studio.record", true),
        _ => (key, false),
    }
}

/// Renderer snapshot for an exact tenant branch; callers verify the durable generation.
pub fn cached(ctx: &TenantCtx, sandbox: bool, module: &str) -> Option<Arc<ActiveRevision>> {
    ACTIVE
        .load()
        .get(&(
            ctx.tenant_id.to_string(),
            ctx.org_id.to_string(),
            sandbox,
            module.into(),
        ))
        .cloned()
}

/// Sandbox outbox consumers receive a distinct topic from production writes.
pub fn effect_topic(key: &str, sandbox: bool) -> std::borrow::Cow<'_, str> {
    if sandbox && let Some(suffix) = key.strip_prefix("studio.") {
        format!("studio.overlay.{suffix}").into()
    } else {
        key.into()
    }
}
