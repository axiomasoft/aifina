//! Scoped intent checkpoints, first-save (`docs.create_primary`) intent freezing,
//! and owner reconciliation helpers for legacy checkpoints without `intentDigest`.
use super::{Edit, Pending, key_conflict};
use crate::invalid;
use aifina_core::{
    CommandReceiptId, DocumentId, OrgId, ProblemDetails, ProblemViolation, canonicalize_jcs_string,
    jcs_sha256_hex,
};
use aifina_ports::{CommandEnvelope, CommandReceipt};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// Authenticated execution scope isolating a persisted intent queue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntentScope {
    /// Active runtime profile (e.g. `desktop-sqlite`, `cloud-pg`).
    pub profile: String,
    /// Stable identifier of the backing database instance.
    pub database: String,
    /// Authenticated organization ID.
    pub org_id: OrgId,
    /// Authenticated actor ID (user/subject) within the organization.
    pub actor_id: String,
}

impl IntentScope {
    /// Construct and validate a complete execution scope.
    pub fn new(
        profile: impl Into<String>,
        database: impl Into<String>,
        org_id: OrgId,
        actor_id: impl Into<String>,
    ) -> Result<Self, ProblemDetails> {
        let scope = Self {
            profile: profile.into(),
            database: database.into(),
            org_id,
            actor_id: actor_id.into(),
        };
        scope.validate()?;
        Ok(scope)
    }

    pub(super) fn validate(&self) -> Result<(), ProblemDetails> {
        if self.profile.trim().is_empty()
            || self.database.trim().is_empty()
            || self.actor_id.trim().is_empty()
        {
            return Err(invalid("intent scope fields must be non-empty"));
        }
        Ok(())
    }

    pub(super) fn check_match(&self, stored: &Self) -> Result<(), ProblemDetails> {
        if stored.org_id != self.org_id {
            return Err(ProblemDetails::from_code(
                "aifina.auth.org_mismatch",
                "Foreign intent scope",
            )
            .with_status(403));
        }
        if stored.profile != self.profile
            || stored.database != self.database
            || stored.actor_id != self.actor_id
        {
            return Err(ProblemDetails::from_code(
                "aifina.auth.scope_mismatch",
                "Foreign intent scope",
            )
            .with_status(403));
        }
        Ok(())
    }
}

/// Frozen first-save (`docs.create_primary`) intent persisted before transmission.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateIntent {
    pub(super) aggregate_id: DocumentId,
    pub(super) org_id: OrgId,
    pub(super) idempotency_key: String,
    pub(super) request_digest: String,
    pub(super) body_jcs: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) ocr_index: Option<u32>,
    #[serde(default)]
    pub(super) selection: [u32; 2],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) intent_digest: Option<String>,
    #[serde(skip)]
    pub(super) needs_reconciliation: bool,
}

impl CreateIntent {
    /// Target document aggregate identifier.
    pub fn doc_id(&self) -> &DocumentId {
        &self.aggregate_id
    }

    /// Frozen idempotency key bound to this creation attempt.
    pub fn idempotency_key(&self) -> &str {
        &self.idempotency_key
    }

    /// Canonical JCS JSON payload captured before transmission.
    pub fn body_jcs(&self) -> &str {
        &self.body_jcs
    }

    /// Request digest used to verify receipts and definitive rejections.
    pub fn request_digest(&self) -> &str {
        &self.request_digest
    }

    /// Captured OCR box index, if any.
    pub fn ocr_index(&self) -> Option<u32> {
        self.ocr_index
    }

    /// Captured text selection range in the focused editor field.
    pub fn selection(&self) -> [u32; 2] {
        self.selection
    }

    pub(super) fn instance(&self) -> String {
        format!("urn:sha256:{}", self.request_digest)
    }

    pub(super) fn capture(
        org: &OrgId,
        scope: Option<&IntentScope>,
        key: &str,
        payload: &Value,
        ocr_index: Option<u32>,
        selection: [u32; 2],
    ) -> Result<Self, ProblemDetails> {
        let key = key.trim();
        if key.is_empty() {
            return Err(invalid("empty create idempotency key"));
        }
        let doc_id = parse_create_doc_id(payload)?;
        let body_jcs = canonicalize_jcs_string(payload).map_err(invalid)?;
        let request_digest =
            jcs_sha256_hex(&(crate::storage::CREATE, org, key, &body_jcs)).map_err(invalid)?;
        let mut intent = Self {
            aggregate_id: doc_id,
            org_id: org.clone(),
            idempotency_key: key.to_owned(),
            request_digest,
            body_jcs,
            ocr_index,
            selection,
            intent_digest: None,
            needs_reconciliation: false,
        };
        intent.intent_digest = Some(intent.compute_digest(org, scope)?);
        Ok(intent)
    }

    pub(super) fn compute_digest(
        &self,
        org: &OrgId,
        scope: Option<&IntentScope>,
    ) -> Result<String, ProblemDetails> {
        match scope {
            Some(s) => jcs_sha256_hex(&(
                crate::storage::CREATE,
                org,
                s,
                &self.aggregate_id,
                &self.idempotency_key,
                &self.request_digest,
                &self.body_jcs,
                self.ocr_index,
                self.selection,
            ))
            .map_err(invalid),
            None => jcs_sha256_hex(&(
                crate::storage::CREATE,
                org,
                &self.aggregate_id,
                &self.idempotency_key,
                &self.request_digest,
                &self.body_jcs,
                self.ocr_index,
                self.selection,
            ))
            .map_err(invalid),
        }
    }

    pub(super) fn compute_unscoped_v2_digest(&self, org: &OrgId) -> Result<String, ProblemDetails> {
        jcs_sha256_hex(&(
            "aifina.create.unscoped.v3",
            org,
            &self.aggregate_id,
            &self.idempotency_key,
            &self.request_digest,
            &self.body_jcs,
            self.ocr_index,
            self.selection,
        ))
        .map_err(invalid)
    }

    pub(super) fn verify(
        &mut self,
        id: &DocumentId,
        org: &OrgId,
        scope: Option<&IntentScope>,
        env_version: u32,
        force_reconcile: bool,
    ) -> Result<(), ProblemDetails> {
        if self.org_id != *org {
            return Err(
                ProblemDetails::from_code("aifina.auth.org_mismatch", "Foreign draft")
                    .with_status(403),
            );
        }
        if self.aggregate_id != *id || self.idempotency_key.trim().is_empty() {
            return Err(invalid("invalid pending create intent"));
        }
        let parsed: Value = serde_json::from_str(&self.body_jcs).map_err(invalid)?;
        let body_doc_id = parse_create_doc_id(&parsed)?;
        let canonical = canonicalize_jcs_string(&parsed).map_err(invalid)?;
        if body_doc_id != *id || canonical != self.body_jcs {
            return Err(key_conflict("Stored create intent payload is invalid"));
        }
        let expected_req = jcs_sha256_hex(&(
            crate::storage::CREATE,
            org,
            &self.idempotency_key,
            &self.body_jcs,
        ))
        .map_err(invalid)?;
        if self.request_digest != expected_req {
            return Err(key_conflict(
                "Stored create intent does not match request digest",
            ));
        }
        match &self.intent_digest {
            Some(expected) => {
                if scope.is_none() && env_version == 2 {
                    if *expected == self.compute_unscoped_v2_digest(org)? {
                        self.needs_reconciliation = false;
                    } else if *expected == self.compute_digest(org, None)? {
                        // Ambiguous legacy c6da9e8d v2 digest (may have had scope stripped).
                        self.needs_reconciliation = true;
                    } else {
                        return Err(key_conflict("Stored create intent does not match digest"));
                    }
                } else {
                    let current = self.compute_digest(org, scope)?;
                    let valid = if force_reconcile && scope.is_some() {
                        *expected == current || *expected == self.compute_digest(org, None)?
                    } else {
                        *expected == current
                    };
                    if !valid {
                        return Err(key_conflict("Stored create intent does not match digest"));
                    }
                    self.needs_reconciliation = force_reconcile;
                }
            }
            None => {
                self.needs_reconciliation = true;
            }
        }
        Ok(())
    }

    pub(super) fn envelope(&self) -> Result<CommandEnvelope, ProblemDetails> {
        if self.needs_reconciliation {
            return Err(key_conflict(
                "Legacy create intent without intentDigest requires owner reconciliation before replay",
            ));
        }
        let payload: Value = serde_json::from_str(&self.body_jcs).map_err(invalid)?;
        Ok(CommandEnvelope {
            command_key: crate::storage::CREATE.into(),
            idempotency_key: self.idempotency_key.clone(),
            payload,
        })
    }

    pub(super) fn matches_receipt(&self, receipt: &CommandReceipt) -> bool {
        if !matches!(receipt.status_code, 200 | 201) {
            return false;
        }
        CreateBinding::deserialize(&receipt.data).is_ok_and(|actual| {
            actual.aggregate_id == self.aggregate_id
                && actual.org_id == self.org_id
                && actual.request_digest == self.request_digest
        })
    }

    pub(super) fn matches_rejection(&self, problem: &ProblemDetails) -> bool {
        problem.status == 422
            && problem.code == "aifina.validation.invalid_payload"
            && !problem.retryable
            && !problem.same_key
            && !problem.violations.is_empty()
            && problem.instance.as_deref() == Some(self.instance().as_str())
    }
}

/// Canonical binding persisted inside `docs.create_primary` receipts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CreateBinding {
    pub(crate) aggregate_id: DocumentId,
    pub(crate) org_id: OrgId,
    pub(crate) request_digest: String,
}

/// Build the receipt binding for a `docs.create_primary` command.
pub(crate) fn create_binding(
    org: &OrgId,
    key: &str,
    payload_jcs: &str,
    aggregate_id: &DocumentId,
) -> Result<CreateBinding, ProblemDetails> {
    let parsed: Value = serde_json::from_str(payload_jcs).map_err(invalid)?;
    let body_jcs = canonicalize_jcs_string(&parsed).map_err(invalid)?;
    let request_digest =
        jcs_sha256_hex(&(crate::storage::CREATE, org, key, &body_jcs)).map_err(invalid)?;
    Ok(CreateBinding {
        aggregate_id: aggregate_id.clone(),
        org_id: org.clone(),
        request_digest,
    })
}

/// Version 2 checkpoint envelope persisting scope, pending intents, create intents, and retired keys.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CheckpointEnvelope {
    pub(super) version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) scope: Option<IntentScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) scope_digest: Option<String>,
    #[serde(default)]
    pub(super) pending: BTreeMap<DocumentId, Pending>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) retired_keys: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) create_intents: BTreeMap<DocumentId, CreateIntent>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) posted: BTreeMap<DocumentId, CommandReceiptId>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) created: BTreeMap<DocumentId, CommandReceiptId>,
}

pub(super) fn compute_scope_digest(env: &CheckpointEnvelope) -> Result<String, ProblemDetails> {
    jcs_sha256_hex(&(
        "aifina.checkpoint.v2",
        env.version,
        &env.scope,
        &env.pending,
        &env.retired_keys,
        &env.create_intents,
        &env.posted,
        &env.created,
    ))
    .map_err(invalid)
}

pub(super) fn parse_checkpoint(raw: &str) -> Result<CheckpointEnvelope, ProblemDetails> {
    let val: Value = serde_json::from_str(raw).map_err(invalid)?;
    let obj = val
        .as_object()
        .ok_or_else(|| invalid("checkpoint must be JSON object"))?;
    if obj.contains_key("version") {
        let env: CheckpointEnvelope = serde_json::from_value(val).map_err(invalid)?;
        if env.version != 2 {
            return Err(invalid("unsupported checkpoint version"));
        }
        Ok(env)
    } else {
        let pending: BTreeMap<DocumentId, Pending> =
            serde_json::from_value(val).map_err(invalid)?;
        Ok(CheckpointEnvelope {
            version: 1,
            scope: None,
            scope_digest: None,
            pending,
            retired_keys: BTreeMap::new(),
            create_intents: BTreeMap::new(),
            posted: BTreeMap::new(),
            created: BTreeMap::new(),
        })
    }
}

fn parse_create_doc_id(payload: &Value) -> Result<DocumentId, ProblemDetails> {
    let dir = payload
        .get("directionId")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if dir.trim().is_empty() {
        return Err(invalid("create intent missing directionId"));
    }
    let id_str = payload
        .pointer("/document/header/id")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let doc_id = DocumentId::parse(id_str).map_err(invalid)?;
    let lines = payload
        .pointer("/document/lines")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid("create intent missing document.lines"))?;
    if lines.is_empty() {
        return Err(invalid("create intent requires at least one line"));
    }
    Ok(doc_id)
}

/// Compare an unverified legacy pending draft against the record owner's snapshot.
pub(super) fn verify_legacy_post_against_owner(
    org: &OrgId,
    doc_id: &DocumentId,
    edit: &Edit,
    owner_draft: &Value,
) -> Result<(), ProblemDetails> {
    let local = edit.draft();
    let mismatch = || {
        key_conflict(
            "Legacy pending content does not match the record owner snapshot; replay blocked",
        )
    };
    if owner_draft["id"] != doc_id.as_str()
        || owner_draft["orgId"] != org.as_str()
        || local["id"] != owner_draft["id"]
        || local["orgId"] != owner_draft["orgId"]
        || local["revision"] != owner_draft["revision"]
    {
        return Err(mismatch());
    }
    let local_lines = canonicalize_jcs_string(&local["lines"]).map_err(invalid)?;
    let owner_lines = canonicalize_jcs_string(&owner_draft["lines"]).map_err(invalid)?;
    if local_lines != owner_lines {
        return Err(mismatch());
    }
    let local_res = canonicalize_jcs_string(&local["resources"]).map_err(invalid)?;
    let owner_res = canonicalize_jcs_string(&owner_draft["resources"]).map_err(invalid)?;
    if local_res != owner_res {
        return Err(mismatch());
    }
    Ok(())
}

/// Build a canonical definitive 422 problem targeting a create intent for local validation/tests.
pub fn create_field_error(
    request_digest: &str,
    field: impl Into<String>,
    message: impl Into<String>,
) -> ProblemDetails {
    let message = message.into();
    ProblemDetails::from_code("aifina.validation.invalid_payload", message.clone())
        .with_status(422)
        .with_retryable(false)
        .with_instance(format!("urn:sha256:{request_digest}"))
        .with_violations(vec![ProblemViolation {
            field: field.into(),
            code: "invalid_dimension".into(),
            message,
        }])
}
