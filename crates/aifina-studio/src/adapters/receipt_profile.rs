//! Versioned form profile contract separating technical minor-unit fields from primary receipts.
//!
//! Legacy `ledger.manual_memo` (`account_card.json`) remains byte-identical and readable through
//! [`super::AccountCard`]. Primary goods receipts use `docs.goods_receipt` with explicit
//! capabilities, action recipients, closed field-kind admission, and distinct refusal causes.

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{ProblemDetails, TenantCtx, jcs_sha256_hex};
use aifina_ports::{UiSchemaDocument, UiSchemaProvider};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::domain::catalog_guard::CatalogGuard;

/// Built-in primary goods-receipt form profile contract (v2.0).
pub const RECEIPT_FORM_PROFILE_JSON: &str = include_str!("receipt_profile.json");

/// Supported UI schema wire version for managed form profiles.
pub const SUPPORTED_SCHEMA_VERSION: &str = "aifina.ui/v2";

/// Supported receipt profile contract version.
pub const SUPPORTED_CONTRACT_VERSION: &str = "2.0";

/// Canonical form key for primary goods receipts.
pub const RECEIPT_FORM_KEY: &str = "docs.goods_receipt";

/// Registered posting command constant matching `aifina_docs::storage::POST`.
pub const RECEIPT_POST_COMMAND: &str = "docs.post_primary";

/// Registered HTTP route recipient matching `aifina_api::routes::primary_docs::POST`.
pub const RECEIPT_POST_RECIPIENT: &str = "POST /api/v1/docs/primary/{docId}/post";

/// Required read permission matching `aifina_docs::storage::query_ability`.
pub const RECEIPT_READ_PERMISSION: &str = "doc.primary.read";

/// Required post permission matching `aifina_docs::storage::command_ability`.
pub const RECEIPT_POST_PERMISSION: &str = "doc.primary.post";

/// Required structural nodes for `docs.goods_receipt`, enforced independently of candidate JSON.
pub const REQUIRED_RECEIPT_NODES: &[&str] =
    &["page_root", "posting_toolbar", "header_form", "lines_grid"];

/// Required editable columns in `lines_grid` for `docs.goods_receipt`.
pub const REQUIRED_RECEIPT_GRID_COLUMNS: &[&str] = &["qty", "price", "amount"];

/// Authoritative field kind lookup shared by HTTP (`aifina-api`) and native (`aifina-client-bridge`).
/// Returns `None` for any field not admitted by the form profile contract.
#[must_use]
pub fn allowed_field_kind(schema_id: &str, field: &str) -> Option<&'static str> {
    match (schema_id, field) {
        (RECEIPT_FORM_KEY, "price" | "amount") => Some("money"),
        (RECEIPT_FORM_KEY, "qty") => Some("qty_scaled_11"),
        (RECEIPT_FORM_KEY, "warehouse") => Some("ref"),
        (RECEIPT_FORM_KEY, "description") => Some("text"),
        ("ledger.manual_memo", "amount") => Some("money"),
        _ => None,
    }
}

/// Validates that `schema_id` is a known profile and `field` is allowed with its contract kind.
pub fn validate_edit_field(schema_id: &str, field: &str) -> Result<&'static str, ProblemDetails> {
    if schema_id != RECEIPT_FORM_KEY && schema_id != "ledger.manual_memo" {
        return Err(
            ProblemDetails::from_code("aifina.studio.unknown_schema", schema_id).with_status(422),
        );
    }
    allowed_field_kind(schema_id, field).ok_or_else(|| {
        ProblemDetails::from_code(
            "aifina.studio.unknown_column",
            format!("field '{field}' is not allowed for schema '{schema_id}'"),
        )
        .with_status(422)
    })
}

/// Closed list of `AfField.fieldKind` values supported by this studio contract.
pub const SUPPORTED_FIELD_KINDS: &[&str] = &[
    "text",
    "money",
    "date",
    "qty_scaled_11",
    "qty_micro",
    "bool",
    "enum",
    "ref",
];

/// Closed list of `AfDataGrid.columns[].kind` values supported by this studio contract.
pub const SUPPORTED_COLUMN_KINDS: &[&str] = &[
    "text",
    "money",
    "date",
    "qty_scaled_11",
    "qty_micro",
    "badge",
    "ref",
];

/// Distinguishes a raw minor-units technical preview field from a primary business document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FormProfileKind {
    /// Legacy `ledger.manual_memo` minor-units draft preview field and read-only report grid.
    TechnicalMinorUnitsField,
    /// Primary goods-receipt document with explicit currency, row IDs, and action recipient.
    PrimaryReceiptDocument,
}

/// Capabilities explicitly declared by a form profile (never inferred from a technical field).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FormCapabilities {
    /// Supports editing multiple anchored rows in one document.
    pub multi_row_edit: bool,
    /// Requires explicit ISO 4217 currency selection without silent fallback.
    pub explicit_currency: bool,
    /// Anchors edits by persistent or temporary row identifiers (`rowId`).
    pub line_id_anchoring: bool,
    /// Accepts human major-unit monetary input rather than raw minor-unit integers.
    pub major_unit_input: bool,
    /// True only for preview-only technical fields that cannot execute document posting.
    pub draft_preview_only: bool,
}

/// Explicit action recipient and permissions bound to a document form profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionRecipientSpec {
    /// Command key emitted by the primary toolbar action (e.g. `docs.post_primary`).
    pub command: String,
    /// Registered backend handler/recipient path (e.g. `POST /api/v1/docs/primary/{docId}/post`).
    pub recipient: String,
    /// Permission required to execute the action.
    pub required_permission: String,
    /// Permission required to open/read the form.
    pub read_permission: String,
}

/// Resolved form profile handed to host renderers without truncating unknown definitions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedFormProfile {
    /// Schema key (`ledger.manual_memo` or `docs.goods_receipt`).
    pub form_key: String,
    /// Contract version string (`"1.0"` for legacy technical card, `"2.0"` for goods receipt).
    pub contract_version: String,
    /// Schema wire version (`"aifina.ui/v2"`).
    pub schema_version: String,
    /// Semantic classification distinguishing technical fields from primary receipts.
    pub form_kind: FormProfileKind,
    /// Explicit form capabilities.
    pub capabilities: FormCapabilities,
    /// Action recipient for primary documents (`None` for read-only/preview technical fields).
    pub action_target: Option<ActionRecipientSpec>,
    /// Validated UI schema document and canonical JCS digest.
    pub document: UiSchemaDocument,
}

/// Rejected contract candidate kept for rollback audit without replacing the working version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RejectedProfileCandidate {
    /// Form key that failed admission.
    pub form_key: String,
    /// Raw candidate schema payload preserved for inspection.
    pub candidate_json: Value,
    /// RFC 9457 error returned for the rejected candidate.
    pub problem: ProblemDetails,
}

/// Profile registry holding the active known-good contract per form key and rejected examples.
#[derive(Debug, Default)]
pub struct ProfileRegistry {
    active: BTreeMap<String, ResolvedFormProfile>,
    rejected: Vec<RejectedProfileCandidate>,
}

impl ProfileRegistry {
    /// Loads the built-in legacy `ledger.manual_memo` (v1.0) and `docs.goods_receipt` (v2.0) profiles.
    pub async fn with_builtins(ctx: &TenantCtx) -> Result<Self, ProblemDetails> {
        let mut registry = Self::default();
        let legacy = resolve_profile(ctx, "ledger.manual_memo", None, &|_| true, &|_| true).await?;
        let receipt_json: Value = serde_json::from_str(RECEIPT_FORM_PROFILE_JSON)
            .map_err(|e| internal_invalid(e.to_string()))?;
        let receipt = resolve_profile(
            ctx,
            "docs.goods_receipt",
            Some(&receipt_json),
            &|_| true,
            &|_| true,
        )
        .await?;
        registry.active.insert(legacy.form_key.clone(), legacy);
        registry.active.insert(receipt.form_key.clone(), receipt);
        Ok(registry)
    }

    /// Returns the currently active working profile for `form_key`.
    #[must_use]
    pub fn active(&self, form_key: &str) -> Option<&ResolvedFormProfile> {
        self.active.get(form_key)
    }

    /// Returns all rejected candidate contracts kept for rollback inspection.
    #[must_use]
    pub fn rejected(&self) -> &[RejectedProfileCandidate] {
        &self.rejected
    }

    /// Validates a candidate profile contract; on refusal keeps the active working version intact.
    pub async fn stage_contract(
        &mut self,
        ctx: &TenantCtx,
        form_key: &str,
        candidate: &Value,
        has_handler: &dyn Fn(&str) -> bool,
        permits: &dyn Fn(&str) -> bool,
    ) -> Result<&ResolvedFormProfile, ProblemDetails> {
        match resolve_profile(ctx, form_key, Some(candidate), has_handler, permits).await {
            Ok(profile) => {
                self.active.insert(form_key.to_owned(), profile);
                self.active
                    .get(form_key)
                    .ok_or_else(|| internal_invalid("missing staged profile".into()))
            }
            Err(problem) => {
                self.rejected.push(RejectedProfileCandidate {
                    form_key: form_key.to_owned(),
                    candidate_json: candidate.clone(),
                    problem: problem.clone(),
                });
                Err(problem)
            }
        }
    }
}

/// Resolves either the preserved legacy `ledger.manual_memo` or a `docs.goods_receipt` profile.
///
/// Refusal order:
/// 1. Read permission check (`403 aifina.auth.permission_denied`, safe `decision_ref`, no data leak).
/// 2. Schema version, fixed required nodes, capabilities, and field-kind admission (`422 aifina.studio.upgrade_required`).
/// 3. Action recipient handler check (`501 aifina.studio.handler_not_connected`).
/// 4. Post/action permission check (`403 aifina.auth.permission_denied`, safe `decision_ref`, no data leak).
/// 5. Closed `CatalogGuard` composition validation (`422 axioma.studio.*`).
pub async fn resolve_profile(
    ctx: &TenantCtx,
    key: &str,
    candidate_override: Option<&Value>,
    has_handler: &dyn Fn(&str) -> bool,
    permits: &dyn Fn(&str) -> bool,
) -> Result<ResolvedFormProfile, ProblemDetails> {
    if key == "ledger.manual_memo" && candidate_override.is_none() {
        let document = super::AccountCard.get_ui_schema(ctx, key).await?;
        return Ok(ResolvedFormProfile {
            form_key: key.to_owned(),
            contract_version: "1.0".to_owned(),
            schema_version: SUPPORTED_SCHEMA_VERSION.to_owned(),
            form_kind: FormProfileKind::TechnicalMinorUnitsField,
            capabilities: FormCapabilities {
                multi_row_edit: false,
                explicit_currency: false,
                line_id_anchoring: false,
                major_unit_input: false,
                draft_preview_only: true,
            },
            action_target: None,
            document,
        });
    }
    if key != RECEIPT_FORM_KEY {
        return Err(
            ProblemDetails::from_code("aifina.studio.unknown_schema", key).with_status(404),
        );
    }

    let schema_json: Value = match candidate_override {
        Some(v) => v.clone(),
        None => serde_json::from_str(RECEIPT_FORM_PROFILE_JSON)
            .map_err(|e| internal_invalid(e.to_string()))?,
    };

    // Always enforce the canonical read permission first so unauthorized callers
    // never learn document contents, schema extensions, or internal handler topology.
    if !permits(RECEIPT_READ_PERMISSION) {
        return Err(access_denied_problem(ctx));
    }

    validate_version_and_kinds(&schema_json)?;

    let action_target: ActionRecipientSpec =
        serde_json::from_value(schema_json["actionTarget"].clone())
            .map_err(|_| handler_not_connected("missing actionTarget recipient"))?;
    if action_target.command != RECEIPT_POST_COMMAND
        || action_target.recipient != RECEIPT_POST_RECIPIENT
        || action_target.required_permission != RECEIPT_POST_PERMISSION
        || action_target.read_permission != RECEIPT_READ_PERMISSION
    {
        return Err(upgrade_required(
            "actionTarget does not match canonical docs.post_primary contract",
        ));
    }
    if !has_handler(&action_target.command) || !has_handler(&action_target.recipient) {
        return Err(handler_not_connected(&format!(
            "action handler not connected: {}",
            action_target.command
        )));
    }
    // Enforce action permission separately from read permission with zero data/topology leak.
    if !permits(&action_target.required_permission) {
        return Err(access_denied_problem(ctx));
    }

    let capabilities: FormCapabilities =
        serde_json::from_value(schema_json["capabilities"].clone())
            .map_err(|e| upgrade_required(&format!("invalid capabilities contract: {e}")))?;
    if capabilities.draft_preview_only
        || !capabilities.multi_row_edit
        || !capabilities.explicit_currency
        || !capabilities.line_id_anchoring
        || !capabilities.major_unit_input
    {
        return Err(upgrade_required(
            "primary goods receipt capabilities cannot be downgraded or truncated",
        ));
    }

    let document = UiSchemaDocument {
        form_key: key.to_owned(),
        version: 2,
        schema_sha256: jcs_sha256_hex(&schema_json).map_err(|e| internal_invalid(e.to_string()))?,
        schema_json,
    };
    CatalogGuard::from_schema()
        .map_err(|e| internal_invalid(format!("{e:?}")))?
        .validate_renderer_document(&document)?;

    Ok(ResolvedFormProfile {
        form_key: key.to_owned(),
        contract_version: SUPPORTED_CONTRACT_VERSION.to_owned(),
        schema_version: SUPPORTED_SCHEMA_VERSION.to_owned(),
        form_kind: FormProfileKind::PrimaryReceiptDocument,
        capabilities,
        action_target: Some(action_target),
        document,
    })
}

fn validate_version_and_kinds(schema_json: &Value) -> Result<(), ProblemDetails> {
    let schema_ver = schema_json["schemaVersion"].as_str().unwrap_or_default();
    if schema_ver != SUPPORTED_SCHEMA_VERSION {
        return Err(upgrade_required(&format!(
            "unsupported schemaVersion '{schema_ver}'; expected '{SUPPORTED_SCHEMA_VERSION}'"
        )));
    }
    let contract_ver = schema_json["contractVersion"].as_str().unwrap_or_default();
    if contract_ver != SUPPORTED_CONTRACT_VERSION {
        return Err(upgrade_required(&format!(
            "unsupported contractVersion '{contract_ver}'; expected '{SUPPORTED_CONTRACT_VERSION}'"
        )));
    }
    if schema_json["schemaId"].as_str() != Some(RECEIPT_FORM_KEY) {
        return Err(upgrade_required("schemaId must be 'docs.goods_receipt'"));
    }
    if schema_json["formKind"].as_str() != Some("primary_document")
        || schema_json["minorUnitsOnly"].as_bool() != Some(false)
    {
        return Err(upgrade_required(
            "primary receipt must declare formKind='primary_document' and minorUnitsOnly=false",
        ));
    }
    let supported_fields: BTreeSet<&str> = SUPPORTED_FIELD_KINDS.iter().copied().collect();
    let supported_cols: BTreeSet<&str> = SUPPORTED_COLUMN_KINDS.iter().copied().collect();
    if let Some(declared) = schema_json["supportedFieldKinds"].as_array() {
        for item in declared {
            let kind = item.as_str().unwrap_or_default();
            if !supported_fields.contains(kind) {
                return Err(upgrade_required(&format!(
                    "unsupported required fieldKind '{kind}'"
                )));
            }
        }
    }
    let mut node_ids = BTreeSet::new();
    let mut has_post_action = false;
    let mut grid_editable_cols = BTreeSet::new();
    let mut pending = vec![&schema_json["root"]];
    while let Some(node) = pending.pop() {
        let node_id = node["id"].as_str();
        if let Some(id) = node_id {
            node_ids.insert(id);
        }
        if node_id == Some("posting_toolbar")
            && node["component"] == "AfToolbar"
            && let Some(actions) = node["actions"].as_array()
        {
            has_post_action = actions
                .iter()
                .any(|a| a["command"].as_str() == Some(RECEIPT_POST_COMMAND));
        }
        if node["component"] == "AfField" {
            let kind = node["fieldKind"].as_str().unwrap_or_default();
            if !supported_fields.contains(kind) {
                return Err(upgrade_required(&format!(
                    "unsupported AfField fieldKind '{kind}'"
                )));
            }
        }
        if node["component"] == "AfDataGrid"
            && let Some(cols) = node["columns"].as_array()
        {
            for col in cols {
                let kind = col["kind"].as_str().unwrap_or_default();
                if !supported_cols.contains(kind) {
                    return Err(upgrade_required(&format!(
                        "unsupported AfDataGrid column kind '{kind}'"
                    )));
                }
                if node_id == Some("lines_grid")
                    && col["editable"].as_bool() == Some(true)
                    && let Some(key) = col["key"].as_str()
                {
                    grid_editable_cols.insert(key);
                }
            }
        }
        if let Some(children) = node["children"].as_array() {
            pending.extend(children);
        }
    }
    // Enforce mandatory structure independently of the candidate's own `requiredNodes` list.
    for required_id in REQUIRED_RECEIPT_NODES {
        if !node_ids.contains(required_id) {
            return Err(upgrade_required(&format!(
                "mandatory receipt node '{required_id}' missing from schema"
            )));
        }
    }
    if let Some(required) = schema_json["requiredNodes"].as_array() {
        let declared: BTreeSet<&str> = required.iter().filter_map(Value::as_str).collect();
        for required_id in REQUIRED_RECEIPT_NODES {
            if !declared.contains(required_id) {
                return Err(upgrade_required(&format!(
                    "requiredNodes omits mandatory receipt node '{required_id}'"
                )));
            }
        }
        for id in declared {
            if !node_ids.contains(id) {
                return Err(upgrade_required(&format!(
                    "required node '{id}' missing from schema"
                )));
            }
        }
    }
    if !has_post_action {
        return Err(upgrade_required(
            "posting_toolbar must declare action command 'docs.post_primary'",
        ));
    }
    for col in REQUIRED_RECEIPT_GRID_COLUMNS {
        if !grid_editable_cols.contains(col) {
            return Err(upgrade_required(&format!(
                "lines_grid must declare editable column '{col}'"
            )));
        }
    }
    Ok(())
}

fn upgrade_required(detail: &str) -> ProblemDetails {
    let mut problem = ProblemDetails::from_code("aifina.studio.upgrade_required", detail)
        .with_status(422)
        .with_hint(
            "Client or catalog upgrade required; working version retained and queued input preserved without writing a truncated form.",
        );
    problem.problem_type = "urn:aifina:problem:studio:upgrade_required".to_owned();
    problem.title = "Schema upgrade required".to_owned();
    problem.category = "plugin_incompatible".to_owned();
    problem.retryable = false;
    problem.same_key = false;
    problem
}

fn handler_not_connected(detail: &str) -> ProblemDetails {
    let mut problem = ProblemDetails::from_code("aifina.studio.handler_not_connected", detail)
        .with_status(501)
        .with_hint(
            "Action recipient path is not connected; working version retained and no truncated form was written.",
        );
    problem.problem_type = "urn:aifina:problem:studio:handler_not_connected".to_owned();
    problem.title = "Action handler not connected".to_owned();
    problem.category = "infra_failure".to_owned();
    problem.retryable = false;
    problem.same_key = false;
    problem
}

fn access_denied_problem(ctx: &TenantCtx) -> ProblemDetails {
    let mut problem = ProblemDetails::from_code(
        "aifina.auth.permission_denied",
        "Access to this form profile is denied.",
    )
    .with_status(403)
    .with_hint(
        "Contact your administrator with the support reference; no document data was disclosed or saved.",
    );
    problem.problem_type = "urn:aifina:problem:auth:permission_denied".to_owned();
    problem.title = "Access denied".to_owned();
    problem.category = "permission_failure".to_owned();
    problem.retryable = false;
    problem.same_key = false;
    problem.decision_ref = Some(ctx.correlation_id.to_string());
    problem
}

fn internal_invalid(detail: String) -> ProblemDetails {
    ProblemDetails::from_code("aifina.studio.invalid_schema", detail).with_status(500)
}
