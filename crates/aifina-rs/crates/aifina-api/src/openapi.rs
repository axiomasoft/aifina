//! OpenAPI 3.1 with JCS, a SHA-256 schemaHash and explicit mutation idempotency.
use aifina_core::{canonicalize_jcs_string, jcs_sha256_hex};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::{OpenApi, ToSchema};
/// Canonical wire representation of Money (`minor` strictly `type: "string"`, NO `format`!).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MoneyDto {
    /// 3-character uppercase ISO 4217 currency code (e.g. `"RUB"`).
    #[schema(example = "RUB")]
    pub currency: String,
    /// Signed integer minor units encoded strictly as canonical decimal string (zero floats, no format).
    #[schema(value_type = String, example = "1250050")]
    pub minor: String,
}
/// Canonical RFC 9457 Problem Details schema with AI/UI remediation `hint`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProblemDetailsDto {
    /// RFC 9457 URN `urn:aifina:problem:<domain>:<reason>`.
    #[serde(rename = "type")]
    pub problem_type: String,
    /// Human-readable short summary.
    pub title: String,
    /// HTTP status code.
    pub status: u16,
    /// Specific diagnostic detail.
    pub detail: String,
    /// Canonical machine code `aifina.<domain>.<reason>`.
    pub code: String,
    /// High-level category.
    pub category: String,
    /// Whether retrying with the same `Idempotency-Key` is meaningful.
    pub retryable: bool,
    /// Actionable remediation hint for AI IDE agents and UI renderers.
    pub hint: Option<String>,
}
/// Health check response payload (`GET /healthz`).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HealthResponseDto {
    /// Service health status (`"ok"`).
    pub status: String,
    /// Service name (`"aifina-server"`).
    pub service: String,
}
/// Readiness check response payload (`GET /readyz`).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReadinessResponseDto {
    /// Overall readiness flag.
    pub ready: bool,
    /// Whether worker pools disable runtime migrations (`false` invariant).
    pub enable_migrations: bool,
    /// Active WASM sandbox readiness.
    pub wasm_ready: bool,
}
/// Request payload for posting a balanced manual accounting memo (`POST /api/v1/ledger/manual-operations`).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PostManualMemoDto {
    /// Accounting book code (`"RSBU"`, `"MGMT"`, `"MGMT_ELIM"`).
    pub book_code: String,
    /// Business date (`YYYY-MM-DD`).
    pub economic_date: String,
    /// Total debit amount (`MoneyDto` decimal string minor units).
    pub total_debit: MoneyDto,
    /// Total credit amount (`MoneyDto` decimal string minor units).
    pub total_credit: MoneyDto,
    /// Optional memo description.
    pub description: Option<String>,
}
/// Request payload for issuing a one-time WebSocket upgrade ticket (`POST /api/v1/personas/ws-ticket`).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WsTicketResponseDto {
    /// 32-byte base64url single-use ticket (`TTL = 30s`).
    pub ticket: String,
    /// Expiration Unix epoch seconds.
    pub expires_at_epoch_seconds: i64,
    /// Required WebSocket subprotocol (`"aifina.intents.v1"`).
    pub subprotocol: String,
}
/// Request payload for exporting an `.xlsx` streaming artifact (`POST /api/v1/reports/export/xlsx`).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExportXlsxRequestDto {
    /// Worksheet title.
    pub sheet_title: String,
    /// Optional report view key.
    pub view_key: Option<String>,
}
/// Request payload for pushing an unsigned payment order draft (`ai_forbidden = true`).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PushPaymentDraftDto {
    /// Payment amount (`MoneyDto`).
    pub amount: MoneyDto,
    /// Non-empty human step-up confirmation proof token.
    pub human_proof_token: String,
}
/// Liveness probe (`GET /healthz`).
#[utoipa::path(
    get,
    path = "/healthz",
    tag = "system",
    responses((status = 200, description = "Service alive", body = HealthResponseDto))
)]
#[allow(dead_code)]
fn openapi_healthz() {}
/// Readiness probe (`GET /readyz`).
#[utoipa::path(
    get,
    path = "/readyz",
    tag = "system",
    responses(
        (status = 200, description = "Service ready", body = ReadinessResponseDto),
        (status = 503, description = "Service draining or not ready", body = ProblemDetailsDto)
    )
)]
#[allow(dead_code)]
fn openapi_readyz() {}
/// Current organization profile (`GET /api/v1/org/current`).
#[utoipa::path(
    get,
    path = "/api/v1/org/current",
    tag = "org",
    responses(
        (status = 200, description = "Active organization profile"),
        (status = 401, description = "Unauthenticated", body = ProblemDetailsDto)
    )
)]
#[allow(dead_code)]
fn openapi_org_current() {}

/// Issue single-use 30s WebSocket ticket (`POST /api/v1/personas/ws-ticket`).
#[utoipa::path(
    post,
    path = "/api/v1/personas/ws-ticket",
    tag = "personas",
    responses(
        (status = 201, description = "Single-use WS ticket issued", body = WsTicketResponseDto),
        (status = 401, description = "Unauthenticated", body = ProblemDetailsDto)
    )
)]
#[allow(dead_code)]
fn openapi_ws_ticket() {}

/// Post manual accounting memo (`POST /api/v1/ledger/manual-operations`).
#[utoipa::path(
    post,
    path = "/api/v1/ledger/manual-operations",
    tag = "ledger",
    request_body = PostManualMemoDto,
    responses(
        (status = 201, description = "Manual memo posted"),
        (status = 400, description = "Validation or boundary violation", body = ProblemDetailsDto),
        (status = 402, description = "License expired read-only", body = ProblemDetailsDto),
        (status = 409, description = "Idempotency command in progress", body = ProblemDetailsDto),
        (status = 422, description = "Idempotency fingerprint mismatch or unbalanced", body = ProblemDetailsDto)
    )
)]
#[allow(dead_code)]
fn openapi_post_manual_memo() {}

/// Reverse journal entry via native red storno (`POST /api/v1/ledger/entries/{entryId}/red-storno`).
#[utoipa::path(
    post,
    path = "/api/v1/ledger/entries/{entryId}/red-storno",
    tag = "ledger",
    params(("entryId" = String, Path, description = "Journal entry prefixed ULID (`jrn_...`)")),
    responses(
        (status = 201, description = "Red storno posted"),
        (status = 422, description = "Fingerprint mismatch or storno ceiling exceeded", body = ProblemDetailsDto)
    )
)]
#[allow(dead_code)]
fn openapi_red_storno() {}
/// Stateless Streamable HTTP MCP endpoint (`POST /mcp/v1`).
#[utoipa::path(
    post,
    path = "/mcp/v1",
    tag = "mcp",
    responses(
        (status = 200, description = "JSON-RPC 2.0 MCP response"),
        (status = 405, description = "GET/DELETE disabled (Allow: POST)", body = ProblemDetailsDto)
    )
)]
#[allow(dead_code)]
fn openapi_mcp_v1() {}

/// FinBridge wakeup seam (`POST /api/v1/seams/finbridge/wakeup`, `X-Axioma-Wire-Signature`).
#[utoipa::path(
    post,
    path = "/api/v1/seams/finbridge/wakeup",
    tag = "seams",
    responses(
        (status = 200, description = "Wakeup acknowledged"),
        (status = 401, description = "Invalid X-Axioma-Wire-Signature", body = ProblemDetailsDto)
    )
)]
#[allow(dead_code)]
fn openapi_finbridge_wakeup() {}

/// Root `utoipa 6` OpenAPI 3.1.0 document generator for `aifina-api`.
#[derive(OpenApi)]
#[openapi(
    info(
        title = "AiFina 2.0 Unified Rust API",
        version = "1.0.0",
        description = "Canonical OpenAPI 3.1.0 specification (RFC 8785 JCS, Zero-Float MoneyDto, 9-Barrier Tower Pipeline)."
    ),
    nest((path = "/api/v1", api = crate::routes::assets::AssetApi), (path = "/api/v1", api = crate::routes::leases::LeaseApi), (path = "/api/v1", api = crate::routes::migration::MigrationApi)),
    paths(
        openapi_healthz,
        openapi_readyz,
        openapi_org_current,
        openapi_ws_ticket,
        crate::routes::tax_regcontent::apply_bundle,
        crate::routes::bank_acquiring::reconcile,
        crate::routes::bank_acquiring::batch,
        crate::routes::treasury::create,
        crate::routes::edo::envelopes,
        crate::routes::edo::sync,
        crate::routes::edo::reply,
        crate::routes::ukep::prepare,
        crate::routes::ukep::submit,
        crate::routes::ukep::validate,
        crate::routes::ukep::mandates,
        crate::routes::ui_schema::shell,
        crate::routes::studio::schema,
        crate::routes::studio::publish,
        crate::routes::studio::preview,
        crate::routes::studio::rollback,
        crate::routes::ui_schema::screen,
        crate::routes::ui_schema::palette,
        crate::routes::migration_ingest::ingest,
        crate::routes::primary_docs::seal,
        crate::routes::primary_docs::manifest,
        crate::routes::primary_docs::create,
        crate::routes::primary_docs::intake,
        crate::routes::primary_docs::draft,
        crate::routes::primary_docs::get,
        crate::routes::primary_docs::post_doc,
        crate::routes::primary_docs::render,
        crate::routes::treasury::approve,
        crate::routes::treasury::manage,
        crate::routes::treasury::limits,
        crate::routes::treasury::calendar,
        crate::router::forecast::read,
        crate::router::forecast::generate,
        crate::routes::bank_statements::sync,
        crate::routes::bank_statements::import_file,
        crate::routes::bank_statements::transactions,
        crate::routes::bank_statements::categorize,
        crate::routes::bank_payment_orders::create,
        crate::routes::bank_payment_orders::get_order,
        crate::routes::bank_connections::connections,
        crate::routes::bank_connections::qr,
        crate::routes::bank_connections::webhook,
        crate::routes::analytics::account_screen,
        crate::routes::analytics::form_preview,
        crate::routes::analytics::grid_window,
        crate::routes::analytics::query,
        crate::routes::reports::query,
        crate::routes::reports::pdf,
        crate::routes::reports::reconciliation,
        crate::routes::tax_returns::generate_bfo,
        crate::routes::tax_returns::seal_bfo,
        crate::routes::tax_returns::generate,
        crate::routes::tax_returns::submit,
        crate::routes::tax_returns::demands,
        crate::routes::tax_returns::build_package,
        crate::routes::tax_returns::books,
        crate::routes::tax_returns::kudir,
        openapi_post_manual_memo,
        openapi_red_storno,
        crate::router::payments::handle_push_payment_draft,
        crate::routes::bank_payment_orders::push_unsigned,
        crate::routes::reports::xlsx,
        openapi_mcp_v1,
        openapi_finbridge_wakeup
    ),
    components(schemas(
        MoneyDto,
        ProblemDetailsDto,
        HealthResponseDto, ReadinessResponseDto,
        PostManualMemoDto,
        WsTicketResponseDto,
        ExportXlsxRequestDto,
        PushPaymentDraftDto
    ))
)]
pub struct AifinaOpenApi;

/// Read 3-plane entitlement & quota diagnostics (`GET /api/v1/org/entitlements`).
#[utoipa::path(
    get,
    path = "/api/v1/org/entitlements",
    tag = "licensing",
    responses(
        (status = 200, description = "Verified 3-plane entitlement diagnostics (200 OK even in read-only)"),
        (status = 401, description = "Unauthenticated", body = ProblemDetailsDto)
    )
)]
#[allow(dead_code)]
fn openapi_get_entitlements() {}

/// Activate signed offline `.axlic` envelope (`POST /api/v1/org/entitlements/activate-axlic`, `ai_forbidden = true`, `HumanActorProof`).
#[utoipa::path(
    post,
    path = "/api/v1/org/entitlements/activate-axlic",
    tag = "licensing",
    responses(
        (status = 200, description = "Envelope verified & activated"),
        (status = 403, description = "Invalid Ed25519 signature, clock rollback >300s, or AI forbidden", body = ProblemDetailsDto),
        (status = 409, description = "Stale envelopeSeq or conflicting payload quarantine", body = ProblemDetailsDto)
    )
)]
#[allow(dead_code)]
fn openapi_activate_axlic() {}

/// Extended licensing and entitlement routes.
#[derive(OpenApi)]
#[openapi(
    info(title = "AiFina 2.0 Licensing & Entitlements API", version = "1.0.0"),
    paths(openapi_get_entitlements, openapi_activate_axlic),
    components(schemas(ProblemDetailsDto))
)]
pub struct EntitlementsOpenApi;

/// Execute Stage 2 month-end or spot FX revaluation (`POST /api/v1/ledger/fx/revalue`).
#[utoipa::path(
    post,
    path = "/api/v1/ledger/fx/revalue",
    tag = "ledger",
    responses(
        (status = 201, description = "FX revaluation sealed (or replayed idempotently)"),
        (status = 403, description = "Missing ledger.month_close.run capability", body = ProblemDetailsDto),
        (status = 409, description = "Period closed or conflicting idempotency payload", body = ProblemDetailsDto),
        (status = 422, description = "Missing FX policy, missing exchange rate, or non-monetary target", body = ProblemDetailsDto)
    )
)]
#[expect(dead_code, reason = "utoipa path marker for OpenAPI extension")]
fn openapi_fx_revalue() {}

/// Extended FX revaluation routes.
#[derive(OpenApi)]
#[openapi(
    info(title = "AiFina 2.0 FX Revaluation API", version = "1.0.0"),
    paths(openapi_fx_revalue),
    components(schemas(ProblemDetailsDto))
)]
pub struct FxRevaluationOpenApi;

/// Execute RU VAT 2026 commands (`advance.open`, `advance.clear`, `purchase_book.claim`, `sales_book.record`).
#[utoipa::path(
    post, path = "/api/v1/metadata/commands/ru.vat.{operation}", tag = "tax",
    params(("operation" = String, Path, description = "RU VAT command key suffix")),
    responses(
        (status = 201, description = "RU VAT operation sealed"),
        (status = 403, description = "Missing tax.calculation.run", body = ProblemDetailsDto),
        (status = 409, description = "Period FILED_LOCKED or duplicate", body = ProblemDetailsDto),
        (status = 422, description = "Cutoff, OS/NMA split ban, or deduction cap exceeded", body = ProblemDetailsDto)
    )
)]
#[expect(dead_code, reason = "utoipa path marker for RU VAT OpenAPI extension")]
fn openapi_ru_vat_command() {}

/// Query RU VAT 2026 views (`invoice`, `purchase_book`, `sales_book`, `advance_ledger`, `deduction_cap`, `separate_prop`).
#[utoipa::path(
    get, path = "/api/v1/metadata/views/ru.vat.{view}", tag = "tax",
    params(("view" = String, Path, description = "RU VAT view key suffix")),
    responses(
        (status = 200, description = "Consistent tenant-scoped RU VAT view"),
        (status = 403, description = "Missing tax.register.read", body = ProblemDetailsDto)
    )
)]
#[expect(dead_code, reason = "utoipa path marker for RU VAT OpenAPI extension")]
fn openapi_ru_vat_view() {}

/// RU VAT 2026 OpenAPI 3.1.0 extension (separate from locked [`AifinaOpenApi`]).
#[derive(OpenApi)]
#[openapi(
    info(title = "AiFina 2.0 RU VAT 2026 API", version = "1.0.0"),
    paths(openapi_ru_vat_command, openapi_ru_vat_view),
    components(schemas(MoneyDto, ProblemDetailsDto))
)]
pub struct RuVatOpenApi;

const SCHEME_BEARER: &str = "bearerAuth";
const SCHEME_SIBLING: &str = "siblingToken";
const SCHEME_WIRE: &str = "wireSignature";
const SCHEME_PROXYMA: &str = "proxymaSignature";

/// Security schemes that mirror `authenticate_and_verify_persona` and the bank webhook check.
fn security_schemes() -> Value {
    json!({
        SCHEME_BEARER: {
            "type": "http",
            "scheme": "bearer",
            "description": "OAuth 2.1 Bearer session token (`Authorization: Bearer <token>`)."
        },
        SCHEME_SIBLING: {
            "type": "apiKey",
            "in": "header",
            "name": "X-Flex-Sibling-Token",
            "description": "FlexCRM Ed25519 JWS (`<= 45s` TTL, single-use `jti`)."
        },
        SCHEME_WIRE: {
            "type": "apiKey",
            "in": "header",
            "name": "X-Axioma-Wire-Signature",
            "description": "`ed25519;kid=<id>;ts=<unix>;nonce=<id>;sig=<b64url>` over method, target, timestamp, nonce and the RFC 8785 JCS body (`±30s` skew, single-use nonce)."
        },
        SCHEME_PROXYMA: {
            "type": "apiKey",
            "in": "header",
            "name": "X-Proxyma-Signature",
            "description": "Bank notification signature, required in addition to the normal credentials."
        }
    })
}

/// Security requirements of `path`, matching the authentication path the middleware takes.
fn security_requirements(path: &str) -> Value {
    let by = |schemes: &[&str]| -> Value {
        Value::Object(
            schemes
                .iter()
                .map(|name| ((*name).to_owned(), json!([])))
                .collect(),
        )
    };
    if crate::middleware::is_public_route(path) {
        json!([])
    } else if path.starts_with("/api/v1/seams/flexcrm/") {
        json!([by(&[SCHEME_SIBLING])])
    } else if path.starts_with("/api/v1/seams/") {
        json!([by(&[SCHEME_WIRE])])
    } else if path == crate::routes::bank_connections::WEBHOOK {
        json!([
            by(&[SCHEME_BEARER, SCHEME_PROXYMA]),
            by(&[SCHEME_SIBLING, SCHEME_PROXYMA])
        ])
    } else {
        json!([by(&[SCHEME_BEARER]), by(&[SCHEME_SIBLING])])
    }
}

/// Declares the security schemes and attaches the matching requirement to every operation.
fn apply_security(doc: &mut Value) {
    let Some(obj) = doc.as_object_mut() else {
        return;
    };
    if let Some(components) = obj.get_mut("components").and_then(Value::as_object_mut) {
        components.insert("securitySchemes".to_owned(), security_schemes());
    }
    let Some(paths) = obj.get_mut("paths").and_then(Value::as_object_mut) else {
        return;
    };
    for (path, item) in paths.iter_mut() {
        let Some(item_obj) = item.as_object_mut() else {
            continue;
        };
        for method in [
            "get", "put", "post", "delete", "options", "head", "patch", "trace",
        ] {
            if let Some(op) = item_obj.get_mut(method).and_then(Value::as_object_mut) {
                op.insert("security".to_owned(), security_requirements(path));
            }
        }
    }
}

/// Canonical OpenAPI document with idempotency metadata and a JCS schema digest.
#[must_use]
pub fn build_canonical_openapi_document() -> Value {
    let mut doc = serde_json::to_value(AifinaOpenApi::openapi()).unwrap_or_else(|_| json!({}));
    if let Some(obj) = doc.as_object_mut() {
        obj.insert("openapi".to_owned(), Value::String("3.1.0".to_owned()));
        if let Some(minor_prop) = obj
            .get_mut("components")
            .and_then(|c| c.get_mut("schemas"))
            .and_then(|s| s.get_mut("MoneyDto"))
            .and_then(|m| m.get_mut("properties"))
            .and_then(|p| p.get_mut("minor"))
            .and_then(Value::as_object_mut)
        {
            minor_prop.insert("type".to_owned(), Value::String("string".to_owned()));
            minor_prop.remove("format");
        }

        if let Some(paths) = obj.get_mut("paths").and_then(Value::as_object_mut) {
            for (path, item) in paths.iter_mut() {
                if let Some(item_obj) = item.as_object_mut() {
                    for method in ["post", "put", "patch", "delete"] {
                        if let Some(op) = item_obj.get_mut(method).and_then(Value::as_object_mut) {
                            let mode = if path.starts_with("/api/v1/reports/export/") {
                                "streaming_artifact"
                            } else if path.starts_with("/api/v1/seams/") {
                                "wire_event"
                            } else {
                                "unary"
                            };
                            op.insert(
                                "x-aifina-idempotency".to_owned(),
                                Value::String(mode.to_owned()),
                            );
                        }
                    }
                }
            }
        }
    }

    apply_security(&mut doc);

    let schema_hash = jcs_sha256_hex(&doc).unwrap_or_default();
    if let Some(obj) = doc.as_object_mut() {
        if let Some(info_obj) = obj.get_mut("info").and_then(Value::as_object_mut) {
            info_obj.insert(
                "x-aifina-schema-hash".to_owned(),
                Value::String(schema_hash.clone()),
            );
        }
        obj.insert("schemaHash".to_owned(), Value::String(schema_hash));
    }
    doc
}

/// Returns the canonical RFC 8785 JCS string of the OpenAPI 3.1.0 specification.
#[must_use]
pub fn build_canonical_openapi_jcs() -> String {
    canonicalize_jcs_string(&build_canonical_openapi_document()).unwrap_or_else(|_| "{}".to_owned())
}

#[cfg(test)]
mod contract_tests {
    use super::build_canonical_openapi_document;
    use serde_json::Value;
    use std::collections::BTreeSet;

    const METHODS: [&str; 8] = [
        "get", "put", "post", "delete", "options", "head", "patch", "trace",
    ];

    fn operations(doc: &Value) -> Vec<(&str, &str, &Value)> {
        let mut out = Vec::new();
        if let Some(paths) = doc["paths"].as_object() {
            for (path, item) in paths {
                for method in METHODS {
                    if let Some(op) = item.get(method) {
                        out.push((path.as_str(), method, op));
                    }
                }
            }
        }
        out
    }

    #[test]
    fn every_operation_id_is_present_and_unique() {
        let doc = build_canonical_openapi_document();
        let mut seen = BTreeSet::new();
        for (path, method, op) in operations(&doc) {
            let id = op["operationId"].as_str().unwrap_or_default();
            assert!(!id.is_empty(), "{method} {path} has no operationId");
            assert!(
                seen.insert(id.to_owned()),
                "duplicate operationId `{id}` at {method} {path}"
            );
        }
        assert!(seen.len() > 50);
    }

    #[test]
    fn every_operation_declares_security_with_known_schemes() {
        let doc = build_canonical_openapi_document();
        let schemes: BTreeSet<&str> = doc["components"]["securitySchemes"]
            .as_object()
            .map(|m| m.keys().map(String::as_str).collect())
            .unwrap_or_default();
        assert!(schemes.contains("bearerAuth") && schemes.contains("wireSignature"));
        for (path, method, op) in operations(&doc) {
            let reqs = op["security"]
                .as_array()
                .unwrap_or_else(|| panic!("{method} {path} has no security"));
            for req in reqs {
                for name in req.as_object().into_iter().flat_map(|m| m.keys()) {
                    assert!(
                        schemes.contains(name.as_str()),
                        "{path}: unknown scheme {name}"
                    );
                }
            }
        }
    }

    #[test]
    fn security_matches_the_authentication_path_of_each_route() {
        let doc = build_canonical_openapi_document();
        let sec = |path: &str, method: &str| doc["paths"][path][method]["security"].clone();
        assert_eq!(sec("/healthz", "get"), serde_json::json!([]));
        assert_eq!(
            sec("/api/v1/seams/finbridge/wakeup", "post"),
            serde_json::json!([{"wireSignature": []}])
        );
        assert_eq!(
            sec("/api/v1/ledger/manual-operations", "post"),
            serde_json::json!([{"bearerAuth": []}, {"siblingToken": []}])
        );
    }
}
