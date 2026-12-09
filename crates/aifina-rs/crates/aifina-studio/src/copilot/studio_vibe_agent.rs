//! Schema-constrained metadata editing and attested sandbox previews.
use crate::{
    application::{
        bundle_service::AxiomaIrBundle,
        overlay_sandbox::ActiveRevision,
        publish_gatekeeper::{ReferenceLock, prepare_revision},
    },
    domain::invalid,
    ports::PublishGateValidator,
    sync::ast_patcher::{PatchedSources, patch_title},
};
use aifina_core::{CustomRecordId, ProblemDetails, canonicalize_jcs_bytes, scan_json_strict};
use ed25519_dalek::VerifyingKey;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// A schema-checked plan bound to the sources inspected by the agent.
pub struct StudioEditPlan<'a> {
    agent: &'a StudioVibeAgent<'a>,
    title: String,
}

/// A local edit awaiting the matching signed revision for renderer preview.
pub struct SandboxEdit<'a> {
    original: &'a AxiomaIrBundle,
    sources: PatchedSources,
}

/// A session over immutable authoring sources. Only structural counts leave via the prompt.
pub struct StudioVibeAgent<'a> {
    rust: &'a str,
    yaml: &'a str,
    original: AxiomaIrBundle,
}

impl<'a> StudioVibeAgent<'a> {
    /// Establish a sandbox session using the trusted session scope.
    pub fn introspect(
        is_sandbox: bool,
        rust: &'a str,
        yaml: &'a str,
    ) -> Result<Self, ProblemDetails> {
        if !is_sandbox {
            return Err(ProblemDetails::from_code(
                "aifina.studio.scope_denied",
                "Sandbox session required",
            )
            .with_status(403));
        }
        let value: Value = oneyaml::from_str(yaml).map_err(invalid)?;
        let original = AxiomaIrBundle::parse(&canonicalize_jcs_bytes(&value).map_err(invalid)?)?;
        Ok(Self {
            rust,
            yaml,
            original,
        })
    }

    /// Digest for comparing the inspected sources with the locked overlay head.
    pub fn original_digest(&self) -> Result<String, ProblemDetails> {
        self.original.ast_digest()
    }

    /// Canonical model input. Never includes authored text, record IDs or amounts.
    pub fn prompt(&self) -> Result<Vec<u8>, ProblemDetails> {
        canonicalize_jcs_bytes(&json!({
            "operation":"replaceTitle",
            "documents":self.original.ast["documents"].as_array().map_or(0,Vec::len),
            "catalogs":self.original.ast["catalogs"].as_array().map_or(0,Vec::len)
        }))
        .map_err(invalid)
    }

    /// Validate the complete plan against Draft 2020-12 before changing either source.
    pub fn plan(&self, plan: &[u8]) -> Result<StudioEditPlan<'_>, ProblemDetails> {
        scan_json_strict(plan).map_err(invalid)?;
        let value: Value = serde_json::from_slice(plan).map_err(invalid)?;
        let schema = json!({
            "$schema":"https://json-schema.org/draft/2020-12/schema",
            "type":"object","additionalProperties":false,"required":["operation","title"],
            "properties":{"operation":{"const":"replaceTitle"},"title":{"type":"string","minLength":1,"maxLength":256}}
        });
        jsonschema::draft202012::new(&schema)
            .map_err(invalid)?
            .validate(&value)
            .map_err(invalid)?;
        let title = value["title"]
            .as_str()
            .ok_or_else(|| invalid("Missing title"))?
            .to_owned();
        Ok(StudioEditPlan { agent: self, title })
    }
}

impl<'a> StudioEditPlan<'a> {
    /// Apply only the validated operation to the inspected sources.
    pub fn constrained_act(self) -> Result<SandboxEdit<'a>, ProblemDetails> {
        let sources = patch_title(self.agent.rust, self.agent.yaml, &self.title)?;
        Ok(SandboxEdit {
            original: &self.agent.original,
            sources,
        })
    }
}

impl SandboxEdit<'_> {
    /// Patched authored text and canonical bytes for independent attestation.
    pub fn sources(&self) -> &PatchedSources {
        &self.sources
    }

    /// Admit the exact plan result with an independently supplied attestation and render it on
    /// the overlay branch. The candidate may change only the attestation after the edit.
    pub fn sandbox_preview(
        &self,
        candidate: &AxiomaIrBundle,
        revision_id: CustomRecordId,
        lock: &ReferenceLock,
        validator: &dyn PublishGateValidator,
        keys: &BTreeMap<String, VerifyingKey>,
    ) -> Result<ActiveRevision, ProblemDetails> {
        let expected = AxiomaIrBundle::parse(&self.sources.jcs)?;
        if candidate.ast_digest()? != expected.ast_digest()? {
            return Err(invalid("Attested revision differs from planned edit"));
        }
        let bytes = prepare_revision(candidate, Some(self.original), lock, validator, keys)?;
        Ok(ActiveRevision {
            module_key: candidate.ast["moduleKey"]
                .as_str()
                .ok_or_else(|| invalid("Missing module"))?
                .into(),
            revision_id,
            generation: 0,
            is_sandbox: true,
            bundle_jcs: String::from_utf8(bytes).map_err(invalid)?,
        })
    }
}
