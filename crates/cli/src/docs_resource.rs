//! Versioned SDK documentation & read-only agent index resource loader (G36b / Z329).
//!
//! Resolves the installed `aifina-sdk` docs bundle (`A2` default, `A1` explicit rollback baseline)
//! strictly from local disk with zero network access, zero unlinked flat docs, and zero silent
//! fallback to another SDK release or mutable branch (`latest` / `main`).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use aifina_sdk_contracts::{
    AgentIndexEntry, AgentIndexSnapshot, AgentInvocationLog, AgentSearchRequest,
    COMPATIBLE_A2_RU_ORDER_URI, DocsIndexEntry, DocsIndexSnapshot, canonical_docs_snapshot_sha256,
    evaluate_agent_record, publish_docs_candidate, search_agent_index, search_docs_entries,
    sha256_hex, validate_agent_index_snapshot, validate_docs_index_entry,
};
use aifina_core::ProblemDetails;
use serde_json::{Value, json};

pub(super) const DEFAULT_SDK_RELEASE: &str = "A2";
pub(super) const LEGACY_SDK_RELEASE: &str = "A1";
pub(super) const DEFAULT_LANGUAGE: &str = "ru";
pub(super) const DOCS_BUNDLE_SOURCE_REV: &str = "b8637fda26e7c3c74be927edff9d8d76bd3b86ce";
pub(super) const DOCS_DIR_ENV: &str = "AIFINA_SDK_DOCS_DIR";

const DOCS_INDEX_PATH: &str = "contracts/aifina-a2-docs-index-v1.json";
const AGENT_INDEX_PATH: &str = "contracts/aifina-a2-agent-index-v1.json";
const SALES_ORDER_SCHEMA_PATH: &str = "contracts/sales-order-v1.contract.json";
const PINNED_DOCS_INDEX_SHA256: &str =
    "c741bd3e135fe540a8497ce564d16c582fee5d3dd8eae951cf62e1bb6f9fed0b";
const PINNED_AGENT_INDEX_SHA256: &str =
    "0e32c7bc412683f9ff45aab7bf333c3eff08295b5d3e60d2223cc3d99c817aa8";
const PINNED_SALES_ORDER_SCHEMA_SHA256: &str =
    "60cab5034590a2b50ea9028a0d500543dba85505ccbb3865fef2d21385a0fc86";
const MAX_RESOURCE_BYTES: u64 = 4 * 1024 * 1024;
const DEV_MCP_CATALOG_JSON: &str =
    include_str!("../resources/schemas/aifina-dev-mcp-tools.v1.schema.json");

const REINSTALL_HINT: &str = "Restore the pinned aifina-sdk A2 docs bundle (or set AIFINA_SDK_DOCS_DIR to a complete installation). No fallback to network or another version is performed.";

/// Loaded and verified header of the installed docs bundle.
pub(super) struct BundleMeta {
    pub(super) root: PathBuf,
    pub(super) docs: DocsIndexSnapshot,
    pub(super) agent: AgentIndexSnapshot,
    pub(super) schema_sha256: String,
    pub(super) dev_mcp_catalog_sha256: String,
}

fn incomplete(rel: &str, root: &Path, reason: impl std::fmt::Display) -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.sdk.docs_resource_incomplete",
        format!(
            "Incomplete SDK docs installation: missing or unreadable resource '{rel}' under '{}' ({reason}).",
            root.display()
        ),
    )
    .with_status(503)
    .with_hint(REINSTALL_HINT)
}

fn corrupt(detail: impl Into<String>, fallback_uri: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.sdk.docs_resource_corrupt", detail.into())
        .with_status(422)
        .with_hint(format!(
            "Restore the verified resource ({fallback_uri}), or explicitly open the previous agreed version with --version {LEGACY_SDK_RELEASE}."
        ))
}

fn unsupported_release(release: &str) -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.sdk.unsupported_version",
        format!("Unsupported SDK docs release '{release}'; allowed releases are {DEFAULT_SDK_RELEASE} and {LEGACY_SDK_RELEASE}."),
    )
    .with_status(422)
    .with_hint(format!(
        "Explicitly choose supported release {DEFAULT_SDK_RELEASE} or rollback release {LEGACY_SDK_RELEASE}; automatic fallback to latest/main is disabled."
    ))
}

fn unsupported_language(language: &str, supported: &[String]) -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.sdk.unsupported_language",
        format!(
            "Unsupported SDK docs language '{language}'; supported languages are {}.",
            supported.join(", ")
        ),
    )
    .with_status(422)
    .with_hint(
        "Explicitly choose a supported docs language; silent language switching is disabled.",
    )
}

fn is_safe_rel(rel: &str) -> bool {
    !rel.is_empty()
        && !rel.starts_with('/')
        && !rel.contains('\\')
        && Path::new(rel)
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
}

fn read_resource(root: &Path, rel: &str) -> Result<String, ProblemDetails> {
    if !is_safe_rel(rel) {
        return Err(corrupt(
            format!("unsafe relative resource path '{rel}'"),
            COMPATIBLE_A2_RU_ORDER_URI,
        ));
    }
    let path = root.join(rel);
    let meta = fs::symlink_metadata(&path).map_err(|e| incomplete(rel, root, e))?;
    if !meta.is_file() || meta.len() > MAX_RESOURCE_BYTES {
        return Err(incomplete(
            rel,
            root,
            "expected a regular file within 4 MiB",
        ));
    }
    fs::read_to_string(&path).map_err(|e| incomplete(rel, root, e))
}

/// Resolve the active docs bundle directory without falling back to network or another version.
pub(super) fn resolve_docs_root() -> PathBuf {
    if let Some(override_dir) = std::env::var_os(DOCS_DIR_ENV) {
        return PathBuf::from(override_dir);
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent()
    {
        let sibling = parent.join("sdk-docs");
        if sibling.exists() {
            return sibling;
        }
    }
    Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/sdk-docs")
}

fn validate_release_and_lang(
    meta: &BundleMeta,
    release: &str,
    language: &str,
) -> Result<(), ProblemDetails> {
    if release != DEFAULT_SDK_RELEASE && release != LEGACY_SDK_RELEASE {
        return Err(unsupported_release(release));
    }
    if !meta
        .docs
        .supported_doc_languages
        .iter()
        .any(|l| l == language)
    {
        return Err(unsupported_language(
            language,
            &meta.docs.supported_doc_languages,
        ));
    }
    Ok(())
}

/// Load and verify the index JSONs, sales-order schema, and installed MCP tool catalog digest.
pub(super) fn load_meta(root: &Path) -> Result<BundleMeta, ProblemDetails> {
    let schema_raw = read_resource(root, SALES_ORDER_SCHEMA_PATH)?;
    let schema_sha256 = sha256_hex(schema_raw.as_bytes());
    if schema_sha256 != PINNED_SALES_ORDER_SCHEMA_SHA256 {
        return Err(corrupt(
            format!(
                "schema digest mismatch for '{SALES_ORDER_SCHEMA_PATH}': expected {PINNED_SALES_ORDER_SCHEMA_SHA256}, actual {schema_sha256}"
            ),
            COMPATIBLE_A2_RU_ORDER_URI,
        ));
    }

    let docs_raw = read_resource(root, DOCS_INDEX_PATH)?;
    let docs_sha256 = sha256_hex(docs_raw.as_bytes());
    if docs_sha256 != PINNED_DOCS_INDEX_SHA256 {
        return Err(corrupt(
            format!(
                "docs index digest mismatch for '{DOCS_INDEX_PATH}': expected {PINNED_DOCS_INDEX_SHA256}, actual {docs_sha256}"
            ),
            COMPATIBLE_A2_RU_ORDER_URI,
        ));
    }
    super::parse(&docs_raw)?;
    let docs: DocsIndexSnapshot = serde_json::from_str(&docs_raw).map_err(|e| {
        corrupt(
            format!("invalid docs index JSON: {e}"),
            COMPATIBLE_A2_RU_ORDER_URI,
        )
    })?;

    let agent_raw = read_resource(root, AGENT_INDEX_PATH)?;
    let agent_sha256 = sha256_hex(agent_raw.as_bytes());
    if agent_sha256 != PINNED_AGENT_INDEX_SHA256 {
        return Err(corrupt(
            format!(
                "agent index digest mismatch for '{AGENT_INDEX_PATH}': expected {PINNED_AGENT_INDEX_SHA256}, actual {agent_sha256}"
            ),
            &docs.compatible_fallback_uri,
        ));
    }
    super::parse(&agent_raw)?;
    let agent: AgentIndexSnapshot = serde_json::from_str(&agent_raw).map_err(|e| {
        corrupt(
            format!("invalid agent index JSON: {e}"),
            &docs.compatible_fallback_uri,
        )
    })?;

    let dev_mcp_catalog_sha256 = sha256_hex(DEV_MCP_CATALOG_JSON.as_bytes());
    if agent.installed_mcp_catalog.schema_sha256 != dev_mcp_catalog_sha256 {
        return Err(corrupt(
            format!(
                "installed MCP catalog SHA-256 mismatch: catalog={dev_mcp_catalog_sha256}, agentIndex={}",
                agent.installed_mcp_catalog.schema_sha256
            ),
            &docs.compatible_fallback_uri,
        ));
    }
    validate_agent_index_snapshot(&agent, &agent.installed_mcp_catalog).map_err(|e| {
        corrupt(
            format!("agent index invariant violation: {e}"),
            &docs.compatible_fallback_uri,
        )
    })?;

    Ok(BundleMeta {
        root: root.to_path_buf(),
        docs,
        agent,
        schema_sha256,
        dev_mcp_catalog_sha256,
    })
}

fn verify_and_read_article(
    meta: &BundleMeta,
    entry: &DocsIndexEntry,
) -> Result<String, ProblemDetails> {
    let content = read_resource(&meta.root, &entry.article.path)?;
    let actual_sha = sha256_hex(content.as_bytes());
    validate_docs_index_entry(entry, &meta.docs, &meta.schema_sha256, &actual_sha).map_err(
        |e| {
            corrupt(
                format!("entry '{}' failed verification: {e}", entry.entry_id),
                &meta.docs.compatible_fallback_uri,
            )
        },
    )?;
    Ok(content)
}

fn format_entry_summary(
    meta: &BundleMeta,
    entry: &DocsIndexEntry,
    agent_record: Option<&AgentIndexEntry>,
) -> Value {
    let wf = &meta.docs.order_add_field_workflow;
    json!({
        "entryId": entry.entry_id,
        "operationKey": entry.operation_key,
        "product": entry.product,
        "sdkRelease": entry.sdk_release,
        "hostProfile": entry.host_profile,
        "language": entry.language,
        "accessScope": entry.access_scope,
        "articleVersion": entry.article_version,
        "canonicalUri": entry.article.canonical_uri,
        "articlePath": entry.article.path,
        "articleSha256": entry.article.content_sha256,
        "schemaPath": entry.schema_ref.path,
        "schemaSha256": entry.schema_ref.sha256,
        "exampleRef": entry.example_ref,
        "httpBinding": entry.http_binding,
        "httpNaReason": entry.http_na_reason,
        "requiredAbility": entry.required_ability,
        "supportState": entry.support_state,
        "replacement": entry.replacement,
        "sourceRef": entry.source_ref,
        "erpSdkRev": entry.erp_sdk_rev,
        "consumerRev": entry.consumer_rev,
        "confirmedSlots": wf.confirmed_slots,
        "fallbackSlot": wf.fallback_slot,
        "forbiddenThirdPartySlots": wf.forbidden_third_party_slots,
        "placementLimitations": wf.placement_limitations,
        "cliProfile": wf.cli_profile,
        "agentRecord": agent_record,
    })
}

/// Read built-in help strictly from the installed versioned docs bundle (`A2` default).
pub(super) fn help_report(
    root: &Path,
    release: &str,
    language: &str,
) -> Result<Value, ProblemDetails> {
    let meta = load_meta(root)?;
    validate_release_and_lang(&meta, release, language)?;
    let mut article_digests = BTreeMap::new();
    for entry in &meta.docs.entries {
        if entry.sdk_release == release {
            let content = verify_and_read_article(&meta, entry)?;
            article_digests.insert(entry.article.path.clone(), sha256_hex(content.as_bytes()));
        }
    }
    let snapshot_sha = canonical_docs_snapshot_sha256(&meta.docs)
        .map_err(|e| corrupt(e.to_string(), &meta.docs.compatible_fallback_uri))?;
    let matches = search_docs_entries(&meta.docs, release, language, "");
    let entries: Vec<Value> = matches
        .into_iter()
        .map(|entry| {
            let ar = meta
                .agent
                .entries
                .iter()
                .find(|a| a.entry_id == entry.entry_id)
                .map(|a| {
                    evaluate_agent_record(
                        a,
                        &meta.agent.installed_mcp_catalog,
                        "readonly",
                        true,
                        false,
                    )
                });
            format_entry_summary(&meta, entry, ar.as_ref())
        })
        .collect();
    Ok(json!({
        "product": meta.docs.product,
        "sdkRelease": release,
        "activeRelease": meta.docs.sdk_release,
        "previousRelease": meta.docs.previous_release,
        "language": language,
        "snapshotId": meta.docs.snapshot_id,
        "snapshotSha256": snapshot_sha,
        "bundleSourceRev": DOCS_BUNDLE_SOURCE_REV,
        "devMcpCatalogSha256": meta.dev_mcp_catalog_sha256,
        "publishAllowed": meta.docs.publish_allowed,
        "networkAccess": false,
        "fallbackToOtherVersion": false,
        "commands": [
            "aifina help [--version A2|A1] [--lang ru|en]",
            "aifina docs search <query> [--version A2|A1] [--lang ru|en] [--limit N]",
            "aifina docs show <operation_key> [--version A2|A1] [--lang ru|en]",
            "aifina docs verify-candidate <path>",
            "aifina inspect sdk [<target>] [--version v1|A2|A1] [--include-slots] [--include-commands] [--role <role>]",
            "aifina init | add page|hook | check --json | test [--dual-db] | replay <docId> | pack | mcp dev",
        ],
        "workflowTitle": meta.docs.order_add_field_workflow.title,
        "limitations": meta.docs.order_add_field_workflow.placement_limitations,
        "entries": entries,
    }))
}

/// Search the installed docs & read-only agent index without switching versions or calling tools.
pub(super) fn search_docs(
    root: &Path,
    query: &str,
    limit: usize,
    release: &str,
    language: &str,
) -> Result<Value, ProblemDetails> {
    let meta = load_meta(root)?;
    validate_release_and_lang(&meta, release, language)?;
    let hits = search_docs_entries(&meta.docs, release, language, query);
    let mut agent_log: Vec<AgentInvocationLog> = Vec::new();
    let agent_resp = search_agent_index(
        &meta.agent,
        &meta.agent.installed_mcp_catalog,
        &AgentSearchRequest {
            sdk_release: release,
            language,
            query,
            role: "readonly",
            can_read: true,
            can_edit: false,
        },
        &mut agent_log,
    )
    .map_err(|e| corrupt(e.to_string(), &meta.docs.compatible_fallback_uri))?;

    let mut matches = Vec::new();
    for entry in hits.into_iter().take(limit) {
        let _ = verify_and_read_article(&meta, entry)?;
        let ar = agent_resp
            .matches
            .iter()
            .find(|a| a.entry_id == entry.entry_id);
        matches.push(format_entry_summary(&meta, entry, ar));
    }

    Ok(json!({
        "query": query,
        "sdkRelease": release,
        "language": language,
        "snapshotId": meta.docs.snapshot_id,
        "bundleSourceRev": DOCS_BUNDLE_SOURCE_REV,
        "networkAccess": false,
        "fallbackToOtherVersion": false,
        "readOnly": true,
        "toolInvocationCount": agent_resp.tool_invocation_count,
        "commandExecutionCount": agent_resp.command_execution_count,
        "matches": matches,
    }))
}

/// Open a single versioned operation article (e.g. `ent.order.save`) and its verified metadata.
pub(super) fn show_operation(
    root: &Path,
    operation_key: &str,
    release: &str,
    language: &str,
) -> Result<Value, ProblemDetails> {
    let meta = load_meta(root)?;
    validate_release_and_lang(&meta, release, language)?;
    let entry = meta
        .docs
        .entries
        .iter()
        .find(|e| {
            e.sdk_release == release && e.language == language && e.operation_key == operation_key
        })
        .ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.sdk.description_not_found",
                format!(
                    "No docs entry found for '{operation_key}' in release '{release}' ({language})."
                ),
            )
            .with_status(404)
            .with_hint(format!(
                "No fallback to another release/language was attempted. Compatible example: {}",
                meta.docs.compatible_fallback_uri
            ))
        })?;
    let markdown = verify_and_read_article(&meta, entry)?;
    let ar = meta
        .agent
        .entries
        .iter()
        .find(|a| a.entry_id == entry.entry_id)
        .map(|a| {
            evaluate_agent_record(
                a,
                &meta.agent.installed_mcp_catalog,
                "readonly",
                true,
                false,
            )
        });
    let mut out = format_entry_summary(&meta, entry, ar.as_ref());
    out["content"] = json!(markdown);
    out["snapshotId"] = json!(meta.docs.snapshot_id);
    out["bundleSourceRev"] = json!(DOCS_BUNDLE_SOURCE_REV);
    out["networkAccess"] = json!(false);
    out["fallbackToOtherVersion"] = json!(false);
    Ok(out)
}

/// Validate a candidate docs snapshot against the active installed A2 snapshot (Z329 gate).
pub(super) fn verify_candidate(
    root: &Path,
    candidate_path: &Path,
) -> Result<Value, ProblemDetails> {
    let meta = load_meta(root)?;
    let mut article_digests = BTreeMap::new();
    for entry in &meta.docs.entries {
        let content = verify_and_read_article(&meta, entry)?;
        article_digests.insert(entry.article.path.clone(), sha256_hex(content.as_bytes()));
    }
    let raw = fs::read_to_string(candidate_path).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.cli.missing_file",
            format!("cannot read candidate '{}': {e}", candidate_path.display()),
        )
        .with_status(422)
        .with_hint("Provide a readable DocsIndexSnapshot JSON file.")
    })?;
    super::parse(&raw)?;
    let candidate: DocsIndexSnapshot = serde_json::from_str(&raw).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.sdk.docs_candidate_rejected",
            format!("invalid candidate docs index schema: {e}"),
        )
        .with_status(422)
        .with_hint(format!(
            "Retained snapshot '{}' unchanged. Compatible example: {}",
            meta.docs.snapshot_id, meta.docs.compatible_fallback_uri
        ))
    })?;

    match publish_docs_candidate(&meta.docs, &candidate, &meta.schema_sha256, &article_digests) {
        Ok(promoted) => {
            let digest = canonical_docs_snapshot_sha256(&promoted)
                .map_err(|e| corrupt(e.to_string(), &meta.docs.compatible_fallback_uri))?;
            Ok(json!({
                "accepted": true,
                "blocked": false,
                "snapshotId": promoted.snapshot_id,
                "snapshotSha256": digest,
                "sdkRelease": promoted.sdk_release,
                "publishAllowed": promoted.publish_allowed,
            }))
        }
        Err(rej) => Err(ProblemDetails::from_code(
            "aifina.sdk.docs_candidate_rejected",
            format!(
                "blocked=true; {}; retainedSnapshotId={}; compatibleExampleUri={}",
                rej.error, rej.retained_snapshot.snapshot_id, rej.compatible_example_uri
            ),
        )
        .with_status(422)
        .with_hint(format!(
            "Stable publication blocked. Previous agreed snapshot '{}' remains active. Compatible example: {}",
            rej.retained_snapshot.snapshot_id, rej.compatible_example_uri
        ))),
    }
}

/// Optional reference payload attached to `aifina_inspect_sdk` for `ent_sales_order` targets.
pub(super) fn order_docs_ref(
    root: &Path,
    release: &str,
    language: &str,
) -> Result<Value, ProblemDetails> {
    let meta = load_meta(root)?;
    validate_release_and_lang(&meta, release, language)?;
    let entry = meta
        .docs
        .entries
        .iter()
        .find(|e| {
            e.sdk_release == release
                && e.language == language
                && e.operation_key == aifina_sdk_contracts::ENT_ORDER_SAVE_COMMAND
        })
        .ok_or_else(|| {
            corrupt(
                format!("missing ent.order.save entry for release '{release}' ({language})"),
                &meta.docs.compatible_fallback_uri,
            )
        })?;
    let _ = verify_and_read_article(&meta, entry)?;
    Ok(format_entry_summary(&meta, entry, None))
}
