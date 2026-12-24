//! Versioned (`aifina.search/v1`) authorized primary-document target search.
//!
//! Filters document type, status, organization, direction, and authorized fields
//! before matching and windowing so hidden records never affect results or cursors.
use crate::invalid;
use aifina_core::{DocumentId, ProblemDetails, TenantCtx, canonicalize_jcs_string, jcs_sha256_hex};
use aifina_ports::QueryPage;
use aifina_tax::{adapters::dispatch::verify_org, ports::TaxStorePort};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;

/// Registered query view key for v1 authorized target search (`L76a` / `L76b`).
pub const TARGETS: &str = "docs.workbench.targets";
/// Wire contract identifier agreed in `L76a`.
pub const SEARCH_SCHEMA_V1: &str = "aifina.search/v1";

const DEFAULT_LIMIT: usize = 3;
const MAX_LIMIT: usize = 50;
const MAX_QUERY_LEN: usize = 160;
const SCAN_BATCH_MIN: usize = 32;
const SCAN_BATCH_MAX: usize = 200;

/// Searchable authorized fields of a primary document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetField {
    /// Document number (`doc_header.number` or `ext.sellerTitle.number`).
    Number,
    /// Document title/name (`ext.sellerTitle.title` / `ext.title`).
    Title,
    /// Counterparty display name (`ext.sellerTitle.counterpartyName` / `ext.counterpartyName`).
    Counterparty,
}

/// Allowed document lifecycle statuses for target search.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TargetStatus {
    /// Editable draft awaiting review/posting.
    Draft,
    /// Posted operational primary document.
    Posted,
}

impl TargetStatus {
    fn as_sql(self) -> &'static str {
        match self {
            Self::Draft => "DRAFT",
            Self::Posted => "POSTED",
        }
    }
}

/// Allowed target kinds per `L76a` (`document` only at the primary-docs boundary).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetKind {
    /// Primary document target.
    Document,
}

/// Typed request for `docs.workbench.targets` (`aifina.search/v1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TargetSearchRequest {
    /// Wire contract version; must equal `"aifina.search/v1"`.
    #[serde(default = "default_schema_version")]
    pub schema_version: String,
    /// Literal substring query (Cyrillic-safe, `%` and `_` are NOT wildcards).
    #[serde(default)]
    pub query: String,
    /// Requested target kinds (defaults to `["document"]`; unknown kinds are rejected).
    #[serde(default)]
    pub kinds: Option<Vec<String>>,
    /// Window size in `1..=50` (defaults to `3`).
    #[serde(default)]
    pub limit: Option<usize>,
    /// Opaque continuation token returned by the previous page.
    #[serde(default)]
    pub cursor: Option<String>,
    /// Optional narrowing filter on document statuses (`DRAFT`, `POSTED`).
    #[serde(default)]
    pub statuses: Option<Vec<TargetStatus>>,
    /// Optional narrowing filter on `doc_primary_header.primary_kind` (`UPD_503`, `UKD_502`, `ETRN`).
    #[serde(default)]
    pub doc_kinds: Option<Vec<String>>,
    /// Optional narrowing filter on searchable/visible fields.
    #[serde(default)]
    pub fields: Option<Vec<TargetField>>,
}

fn default_schema_version() -> String {
    SEARCH_SCHEMA_V1.to_owned()
}

/// Scope descriptor echoed in a v1 response (never exposes hidden counts).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TargetSearchScope {
    /// Organization owning all returned targets.
    pub org_id: String,
    /// Active role used to authorize the query.
    pub role: String,
    /// Monotonic permissions version (`p<policy_epoch>`).
    pub permissions_version: String,
    /// Canonical direction scope applied before matching.
    pub direction_scope: String,
    /// Snapshot epoch for cursor compatibility checks.
    pub snapshot_epoch: u64,
}

/// One authorized primary-document search target (`L76a`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TargetItem {
    /// Target kind (`"document"`).
    pub kind: TargetKind,
    /// Stable typed document identifier (`doc_...`).
    pub key: String,
    /// Authorized display label composed only from allowed fields.
    pub label: String,
    /// Document draft revision / version.
    pub version: i64,
    /// Active role under which the target was authorized.
    pub role: String,
    /// Canonical route key for opening the target.
    pub route_key: String,
}

/// Versioned search response (`aifina.search/v1`). Zero hidden counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TargetSearchResponse {
    /// Always `"aifina.search/v1"`.
    pub schema_version: String,
    /// `"ok"` when items are returned, `"empty"` when zero authorized matches exist.
    pub status: String,
    /// Matching authorized targets in stable `d.id ASC` order.
    pub items: Vec<TargetItem>,
    /// Scope-bound continuation cursor, or `None` when exhausted.
    pub next_cursor: Option<String>,
    /// Authorization scope applied to this page.
    pub scope: TargetSearchScope,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CursorPayload {
    v: u8,
    org_id: String,
    actor_id: String,
    role: String,
    permissions_version: String,
    direction_scope: String,
    query_hash: String,
    allowed_fields: Vec<TargetField>,
    statuses: Vec<TargetStatus>,
    doc_kinds: Vec<String>,
    last_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CursorEnvelope {
    payload: CursorPayload,
    digest: String,
}

fn cursor_mismatch(detail: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.search.cursor_scope_mismatch", detail)
        .with_status(409)
        .with_retryable(false)
}

fn forbidden(detail: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.auth.permission_denied", detail)
        .with_status(403)
        .with_retryable(false)
}

fn canonical_direction_scope(raw: &str) -> Result<String, ProblemDetails> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(forbidden("No visible direction scope assigned"));
    }
    if trimmed == "*" {
        return Ok("*".to_owned());
    }
    let mut dirs: BTreeSet<String> = BTreeSet::new();
    for part in trimmed.split(',') {
        let p = part.trim();
        if !p.is_empty() {
            dirs.insert(p.to_owned());
        }
    }
    if dirs.is_empty() {
        return Err(forbidden("No visible direction scope assigned"));
    }
    Ok(dirs.into_iter().collect::<Vec<_>>().join(","))
}

fn encode_cursor(payload: &CursorPayload) -> Result<String, ProblemDetails> {
    let digest = jcs_sha256_hex(payload).map_err(invalid)?;
    let env = CursorEnvelope {
        payload: payload.clone(),
        digest,
    };
    let raw = canonicalize_jcs_string(&env).map_err(invalid)?;
    Ok(URL_SAFE_NO_PAD.encode(raw.as_bytes()))
}

struct ExpectedCursor<'a> {
    org: &'a str,
    actor: &'a str,
    role: &'a str,
    perm_ver: &'a str,
    dir_scope: &'a str,
    query_hash: &'a str,
    fields: &'a [TargetField],
    statuses: &'a [TargetStatus],
    doc_kinds: &'a [String],
}

fn decode_and_verify_cursor(
    token: &str,
    expected: &ExpectedCursor<'_>,
) -> Result<String, ProblemDetails> {
    let bytes = URL_SAFE_NO_PAD
        .decode(token.as_bytes())
        .map_err(|_| cursor_mismatch("Malformed continuation cursor"))?;
    let env: CursorEnvelope = serde_json::from_slice(&bytes)
        .map_err(|_| cursor_mismatch("Malformed continuation cursor"))?;
    let actual_digest = jcs_sha256_hex(&env.payload).map_err(invalid)?;
    if env.digest != actual_digest {
        return Err(cursor_mismatch(
            "Continuation cursor integrity check failed",
        ));
    }
    let p = env.payload;
    if p.v != 1
        || p.org_id != expected.org
        || p.actor_id != expected.actor
        || p.role != expected.role
        || p.permissions_version != expected.perm_ver
        || p.direction_scope != expected.dir_scope
        || p.query_hash != expected.query_hash
        || p.allowed_fields != expected.fields
        || p.statuses != expected.statuses
        || p.doc_kinds != expected.doc_kinds
    {
        return Err(cursor_mismatch(
            "Continuation cursor does not match current query, scope, or permissions version",
        ));
    }
    DocumentId::parse(&p.last_key)
        .map_err(|_| cursor_mismatch("Invalid document key in continuation cursor"))?;
    Ok(p.last_key)
}

fn resolve_allowed_fields(ctx: &TenantCtx, requested: Option<&[TargetField]>) -> Vec<TargetField> {
    // Server-side policy ceiling: counterparty field requires `read_sensitive` unless explicitly granted.
    let mut ceiling = BTreeSet::from([TargetField::Number, TargetField::Title]);
    if ctx.read_sensitive
        || ctx
            .scope_attrs
            .get("search_counterparty")
            .is_some_and(|v| v == "true")
    {
        ceiling.insert(TargetField::Counterparty);
    }
    if let Some(req_fields) = requested {
        let mut out = BTreeSet::new();
        for f in req_fields {
            if ceiling.contains(f) {
                out.insert(*f);
            }
        }
        out.into_iter().collect()
    } else {
        ceiling.into_iter().collect()
    }
}

fn resolve_statuses(
    requested: Option<&[TargetStatus]>,
) -> Result<Vec<TargetStatus>, ProblemDetails> {
    let mut set = BTreeSet::new();
    match requested {
        None => {
            set.insert(TargetStatus::Draft);
            set.insert(TargetStatus::Posted);
        }
        Some([]) => {
            return Err(invalid("statuses filter must not be empty").with_status(422));
        }
        Some(list) => {
            for s in list {
                set.insert(*s);
            }
        }
    }
    Ok(set.into_iter().collect())
}

fn resolve_doc_kinds(requested: Option<&[String]>) -> Result<Vec<String>, ProblemDetails> {
    const ALLOWED_PRIMARY_KINDS: [&str; 3] = ["UPD_503", "UKD_502", "ETRN"];
    let Some(list) = requested else {
        return Ok(Vec::new());
    };
    if list.is_empty() {
        return Err(invalid("docKinds filter must not be empty").with_status(422));
    }
    let mut set = BTreeSet::new();
    for k in list {
        if !ALLOWED_PRIMARY_KINDS.contains(&k.as_str()) {
            return Err(invalid(format!("unsupported primary doc kind: {k}")).with_status(422));
        }
        set.insert(k.clone());
    }
    Ok(set.into_iter().collect())
}

fn validate_kinds(kinds: Option<&[String]>) -> Result<(), ProblemDetails> {
    let Some(list) = kinds else {
        return Ok(());
    };
    if list.is_empty() {
        return Err(invalid("kinds filter must not be empty").with_status(422));
    }
    for k in list {
        if k != "document" {
            return Err(invalid(format!(
                "unsupported target kind at primary-docs boundary: {k}"
            ))
            .with_status(422));
        }
    }
    Ok(())
}

fn first_non_empty<'a>(values: &[Option<&'a str>]) -> &'a str {
    for s in values.iter().flatten() {
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            return trimmed;
        }
    }
    ""
}

fn build_label_and_haystack<'a>(
    id: &str,
    posted_number: Option<&str>,
    ext: &'a Value,
    allowed_fields: &[TargetField],
) -> (String, Vec<&'a str>, String) {
    let number_ext = ext.pointer("/sellerTitle/number").and_then(Value::as_str);
    let number_owned = first_non_empty(&[posted_number, number_ext]).to_owned();
    let title = first_non_empty(&[
        ext.pointer("/sellerTitle/title").and_then(Value::as_str),
        ext.get("title").and_then(Value::as_str),
        ext.pointer("/sellerTitle/name").and_then(Value::as_str),
    ]);
    let counterparty = first_non_empty(&[
        ext.pointer("/sellerTitle/counterpartyName")
            .and_then(Value::as_str),
        ext.pointer("/sellerTitle/sellerName")
            .and_then(Value::as_str),
        ext.get("counterpartyName").and_then(Value::as_str),
        ext.pointer("/counterparty/name").and_then(Value::as_str),
    ]);

    let mut label_parts: Vec<&str> = Vec::new();
    let mut match_parts: Vec<&'a str> = Vec::new();
    if allowed_fields.contains(&TargetField::Number) && !number_owned.is_empty() {
        label_parts.push(number_owned.as_str());
    }
    if allowed_fields.contains(&TargetField::Title) && !title.is_empty() {
        label_parts.push(title);
        match_parts.push(title);
    }
    if allowed_fields.contains(&TargetField::Counterparty) && !counterparty.is_empty() {
        label_parts.push(counterparty);
        match_parts.push(counterparty);
    }
    let label = if label_parts.is_empty() {
        id.to_owned()
    } else {
        label_parts.join(" · ")
    };
    (label, match_parts, number_owned)
}

/// Execute a v1 authorized primary-document target search with literal matching and scope-bound cursor.
pub async fn search_targets(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    req: &TargetSearchRequest,
) -> Result<TargetSearchResponse, ProblemDetails> {
    verify_org(db, ctx).await?;
    if req.schema_version != SEARCH_SCHEMA_V1 {
        return Err(invalid("unsupported search schemaVersion").with_status(422));
    }
    if req.query.len() > MAX_QUERY_LEN {
        return Err(invalid("search query too long").with_status(422));
    }
    validate_kinds(req.kinds.as_deref())?;
    let limit = req.limit.unwrap_or(DEFAULT_LIMIT);
    if limit == 0 || limit > MAX_LIMIT {
        return Err(invalid("search limit must be in 1..=50").with_status(422));
    }
    let dir_scope = canonical_direction_scope(&ctx.visible_direction_ids)?;
    let statuses = resolve_statuses(req.statuses.as_deref())?;
    let doc_kinds = resolve_doc_kinds(req.doc_kinds.as_deref())?;
    let allowed_fields = resolve_allowed_fields(ctx, req.fields.as_deref());
    let perm_ver = format!("p{}", ctx.policy_epoch);
    let needle = req.query.trim().to_lowercase();
    let query_hash = jcs_sha256_hex(&needle).map_err(invalid)?;

    let mut after_id = match req.cursor.as_deref() {
        Some(tok) if !tok.is_empty() => decode_and_verify_cursor(
            tok,
            &ExpectedCursor {
                org: ctx.org_id.as_str(),
                actor: ctx.actor_id.as_str(),
                role: &ctx.active_role_id,
                perm_ver: &perm_ver,
                dir_scope: &dir_scope,
                query_hash: &query_hash,
                fields: &allowed_fields,
                statuses: &statuses,
                doc_kinds: &doc_kinds,
            },
        )?,
        _ => String::new(),
    };

    let status_sql = statuses
        .iter()
        .map(|s| format!("'{}'", s.as_sql()))
        .collect::<Vec<_>>()
        .join(",");
    let doc_kind_sql = if doc_kinds.is_empty() {
        String::new()
    } else {
        let vals = doc_kinds
            .iter()
            .map(|k| format!("'{k}'"))
            .collect::<Vec<_>>()
            .join(",");
        format!(" AND h.primary_kind IN ({vals})")
    };
    let batch = (limit * 4).clamp(SCAN_BATCH_MIN, SCAN_BATCH_MAX);
    let sql = format!(
        "SELECT d.id, COALESCE(d.number, '') AS doc_number, CAST(d.draft_revision AS TEXT) AS revision, CAST(d.ext AS TEXT) AS ext \
         FROM doc_header d JOIN doc_primary_header h ON h.org_id=d.org_id AND h.id=d.id \
         WHERE d.org_id=$1 AND d.status IN ({status_sql}){doc_kind_sql} \
           AND ($2='*' OR (d.direction_id IS NOT NULL AND replace(',' || $2 || ',', ',' || d.direction_id || ',', '') <> ',' || $2 || ',')) \
           AND d.id > $3 \
         ORDER BY d.id ASC LIMIT {batch}"
    );

    let mut matched: Vec<TargetItem> = Vec::new();
    let mut has_more = false;

    loop {
        let rows = db
            .rows(
                &sql,
                vec![
                    ctx.org_id.as_str().into(),
                    dir_scope.clone().into(),
                    after_id.clone().into(),
                ],
            )
            .await?;
        let fetched = rows.len();
        if fetched == 0 {
            break;
        }
        for row in rows {
            let get = |k: &str| row.get(k).ok_or_else(|| invalid(k));
            let raw_id = get("id")?;
            let id = DocumentId::parse(raw_id).map_err(invalid)?;
            after_id = id.as_str().to_owned();
            let posted_number = get("doc_number")?;
            let posted_opt = if posted_number.is_empty() {
                None
            } else {
                Some(posted_number.as_str())
            };
            let ext: Value = serde_json::from_str(get("ext")?).map_err(invalid)?;
            let revision: i64 = get("revision")?.parse().map_err(invalid)?;

            let (label, ext_fields, number_val) =
                build_label_and_haystack(id.as_str(), posted_opt, &ext, &allowed_fields);
            let is_match = needle.is_empty()
                || (allowed_fields.contains(&TargetField::Number)
                    && (id.as_str().to_lowercase().contains(&needle)
                        || number_val.to_lowercase().contains(&needle)))
                || ext_fields
                    .iter()
                    .any(|part| part.to_lowercase().contains(&needle));
            if !is_match {
                continue;
            }
            if matched.len() == limit {
                has_more = true;
                break;
            }
            matched.push(TargetItem {
                kind: TargetKind::Document,
                key: id.as_str().to_owned(),
                label,
                version: revision,
                role: ctx.active_role_id.clone(),
                route_key: "primary_docs".to_owned(),
            });
        }
        if has_more || fetched < batch {
            break;
        }
    }

    let next_cursor = if has_more {
        let last_key = matched
            .last()
            .map(|i| i.key.clone())
            .ok_or_else(|| invalid("missing last key for cursor"))?;
        Some(encode_cursor(&CursorPayload {
            v: 1,
            org_id: ctx.org_id.as_str().to_owned(),
            actor_id: ctx.actor_id.as_str().to_owned(),
            role: ctx.active_role_id.clone(),
            permissions_version: perm_ver.clone(),
            direction_scope: dir_scope.clone(),
            query_hash,
            allowed_fields,
            statuses,
            doc_kinds,
            last_key,
        })?)
    } else {
        None
    };

    let status = if matched.is_empty() { "empty" } else { "ok" };
    Ok(TargetSearchResponse {
        schema_version: SEARCH_SCHEMA_V1.to_owned(),
        status: status.to_owned(),
        items: matched,
        next_cursor,
        scope: TargetSearchScope {
            org_id: ctx.org_id.as_str().to_owned(),
            role: ctx.active_role_id.clone(),
            permissions_version: perm_ver,
            direction_scope: dir_scope,
            snapshot_epoch: ctx.policy_epoch,
        },
    })
}

/// Adapter entrypoint used by `storage::query` for `docs.workbench.targets`.
pub(crate) async fn targets_page(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    filter_raw: &str,
) -> Result<QueryPage, ProblemDetails> {
    let req = if filter_raw.trim_start().starts_with('{') {
        serde_json::from_str::<TargetSearchRequest>(filter_raw)
            .map_err(|e| invalid(format!("invalid target search request: {e}")).with_status(422))?
    } else {
        TargetSearchRequest {
            schema_version: SEARCH_SCHEMA_V1.to_owned(),
            query: filter_raw.to_owned(),
            kinds: None,
            limit: None,
            cursor: None,
            statuses: None,
            doc_kinds: None,
            fields: None,
        }
    };
    let resp = search_targets(db, ctx, &req).await?;
    let next_cursor = resp.next_cursor.clone();
    let data = serde_json::to_value(resp).map_err(invalid)?;
    Ok(QueryPage { data, next_cursor })
}
