//! OpenAPI 3.1 with JCS, a SHA-256 schemaHash and explicit mutation idempotency.
use aifina_core::{canonicalize_jcs_string, jcs_sha256_hex};
pub use aifina_ports::wire::MoneyDto;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::{OpenApi, ToSchema};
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
        (status = 202, description = "Durable pull hint queued"),
        (status = 403, description = "Subscription unavailable or outside signed scope", body = ProblemDetailsDto),
        (status = 401, description = "Invalid X-Axioma-Wire-Signature", body = ProblemDetailsDto)
    )
)]
#[allow(dead_code)]
fn openapi_finbridge_wakeup() {}

/// Masked HR employee cards list (`GET /api/v1/hr/employees`, `hr.employee.read` + `pii.subject.read`).
#[utoipa::path(
    get,
    path = "/api/v1/hr/employees",
    tag = "hr",
    params(
        ("filter" = Option<String>, Query, description = "Optional employee ID or department filter"),
        ("cursor" = Option<String>, Query, description = "Opaque keyset pagination cursor"),
        ("limit" = Option<i64>, Query, description = "Page size (1..=100)")
    ),
    responses(
        (status = 200, description = "Masked employee card list with complete flag and permissionsVersion (`private, no-store`)"),
        (status = 403, description = "Missing or revoked hr.employee.read / pii.subject.read (safe code, zero PII)", body = ProblemDetailsDto),
        (status = 503, description = "Employee register temporarily unavailable", body = ProblemDetailsDto)
    )
)]
#[expect(dead_code, reason = "utoipa path marker for live hr_pii route")]
fn openapi_hr_employees_list() {}

/// Masked HR employee card with optional purpose-bound single-field reveal (`GET /api/v1/hr/employees/{employeeId}`).
#[utoipa::path(
    get,
    path = "/api/v1/hr/employees/{employeeId}",
    tag = "hr",
    params(
        ("employeeId" = String, Path, description = "Employee prefixed ULID"),
        ("revealPurpose" = Option<String>, Query, description = "Optional explicit purpose for single-field reveal (requires payroll.sensitive.read and fail-closed audit)")
    ),
    responses(
        (status = 200, description = "Masked employee card; reveal fields populated only when revealPurpose is granted (`private, no-store`)"),
        (status = 403, description = "Access denied or revoked (p7->p8); safe code without PII", body = ProblemDetailsDto),
        (status = 503, description = "Mandatory read audit unavailable; reveal closed fail-closed", body = ProblemDetailsDto)
    )
)]
#[expect(dead_code, reason = "utoipa path marker for live hr_pii route")]
fn openapi_hr_employee_open() {}

/// Warehouse stocktakes queue (`GET /api/v1/inventory/stocktakes`, `inventory.stock.read`).
#[utoipa::path(
    get,
    path = "/api/v1/inventory/stocktakes",
    tag = "inventory",
    params(
        ("status" = Option<String>, Query, description = "Optional status filter (OPEN, RETURNED, CLOSED)"),
        ("warehouseId" = Option<String>, Query, description = "Optional warehouse prefixed ULID filter"),
        ("cursor" = Option<String>, Query, description = "Opaque keyset pagination cursor"),
        ("limit" = Option<i64>, Query, description = "Page size (1..=100)")
    ),
    responses(
        (status = 200, description = "Tenant-scoped stocktake queue with exact decimal-string microunit quantities (`private, no-store`)"),
        (status = 403, description = "Missing or revoked inventory.stock.read", body = ProblemDetailsDto)
    )
)]
#[expect(
    dead_code,
    reason = "utoipa path marker for live inventory stocktakes route"
)]
fn openapi_inventory_stocktakes_list() {}

/// Open stocktake sheet or revision (`POST /api/v1/inventory/stocktakes`, `inventory.stocktake.record`).
#[utoipa::path(
    post,
    path = "/api/v1/inventory/stocktakes",
    tag = "inventory",
    responses(
        (status = 201, description = "Stocktake opened (or idempotently replayed)"),
        (status = 403, description = "Missing or revoked inventory.stocktake.record", body = ProblemDetailsDto),
        (status = 422, description = "Invalid payload", body = ProblemDetailsDto)
    )
)]
#[expect(
    dead_code,
    reason = "utoipa path marker for live inventory stocktakes route"
)]
fn openapi_inventory_stocktake_open() {}

/// Single stocktake sheet detail (`GET /api/v1/inventory/stocktakes/{stocktakeId}`, `inventory.stock.read`).
#[utoipa::path(
    get,
    path = "/api/v1/inventory/stocktakes/{stocktakeId}",
    tag = "inventory",
    params(("stocktakeId" = String, Path, description = "Stocktake prefixed ULID")),
    responses(
        (status = 200, description = "Stocktake sheet with commission history and decimal-string microunits (`private, no-store`)"),
        (status = 403, description = "Missing or revoked inventory.stock.read", body = ProblemDetailsDto),
        (status = 422, description = "Invalid stocktakeId", body = ProblemDetailsDto)
    )
)]
#[expect(
    dead_code,
    reason = "utoipa path marker for live inventory stocktakes route"
)]
fn openapi_inventory_stocktake_get() {}

/// Record physical stocktake count (`POST /api/v1/inventory/stocktakes/{stocktakeId}/record`, `inventory.stocktake.record`).
#[utoipa::path(
    post,
    path = "/api/v1/inventory/stocktakes/{stocktakeId}/record",
    tag = "inventory",
    params(("stocktakeId" = String, Path, description = "Stocktake prefixed ULID")),
    responses(
        (status = 200, description = "Count recorded (idempotency-key safe)"),
        (status = 403, description = "Missing or revoked inventory.stocktake.record", body = ProblemDetailsDto),
        (status = 422, description = "Invalid stocktakeId or payload", body = ProblemDetailsDto)
    )
)]
#[expect(
    dead_code,
    reason = "utoipa path marker for live inventory stocktakes route"
)]
fn openapi_inventory_stocktake_record() {}

/// Return stocktake sheet with reason (`POST /api/v1/inventory/stocktakes/{stocktakeId}/return`, `inventory.stocktake.approve_writeoff`).
#[utoipa::path(
    post,
    path = "/api/v1/inventory/stocktakes/{stocktakeId}/return",
    tag = "inventory",
    params(("stocktakeId" = String, Path, description = "Stocktake prefixed ULID")),
    responses(
        (status = 200, description = "Stocktake returned with reason (0 writeoffs posted)"),
        (status = 403, description = "Missing or revoked inventory.stocktake.approve_writeoff", body = ProblemDetailsDto),
        (status = 422, description = "Invalid stocktakeId or payload", body = ProblemDetailsDto)
    )
)]
#[expect(
    dead_code,
    reason = "utoipa path marker for live inventory stocktakes route"
)]
fn openapi_inventory_stocktake_return() {}

/// Approve stocktake write-off under SOD-07 (`POST /api/v1/inventory/stocktakes/{stocktakeId}/approve`, `inventory.stocktake.approve_writeoff`).
#[utoipa::path(
    post,
    path = "/api/v1/inventory/stocktakes/{stocktakeId}/approve",
    tag = "inventory",
    params(("stocktakeId" = String, Path, description = "Stocktake prefixed ULID")),
    responses(
        (status = 200, description = "Write-off approved once quorum and SOD-07 pass"),
        (status = 403, description = "Missing capability or SOD-07 conflict", body = ProblemDetailsDto),
        (status = 422, description = "Invalid stocktakeId or payload", body = ProblemDetailsDto)
    )
)]
#[expect(
    dead_code,
    reason = "utoipa path marker for live inventory stocktakes route"
)]
fn openapi_inventory_stocktake_approve() {}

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
        crate::routes::bank_acquiring::reconcile, crate::routes::bank_acquiring::batch,
        crate::routes::treasury::create,
        crate::routes::edo::envelopes,
        crate::routes::edo::deliveries,
        crate::routes::edo::delivery,
        crate::routes::edo::history,
        crate::routes::edo::sync,
        crate::routes::edo::reply,
        crate::routes::ukep::prepare,
        crate::routes::ukep::submit,
        crate::routes::ukep::validate,
        crate::routes::ukep::mandates,
        crate::routes::ukep::signatures,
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
        crate::routes::procurement::import,
        crate::routes::attendance::import,
        crate::routes::catering::shifts,
        crate::routes::catering::kitchen,
        crate::routes::catering::inventory,
        crate::routes::catering::valuate,
        crate::routes::catering::delta,
        crate::routes::catering::status,
        crate::routes::sibling_deals::list,
        crate::routes::sibling_deals::get_invoice,
        crate::routes::sibling_deals::settlement_v2::snapshot_v2,
        crate::routes::sibling_deals::settlement_v2::batch_snapshot_v2,
        crate::routes::sibling_deals::settlement_v2::subscription_snapshot_v1,
        crate::routes::sibling_deals::settlement_v2::subscription_changes_v1,
        crate::routes::sibling_deals::settlement_v2::history_v2,
        crate::routes::sibling_deals::attempt::attempt_status,
        crate::routes::sibling_deals::screen_invoice,
        crate::routes::sibling_deals::create,
        crate::routes::sibling_deals::grid_window,
        crate::routes::sibling_deals::form_preview,
        crate::routes::sibling_saga::step, crate::routes::sibling_saga::compensate,
        crate::routes::primary_docs::create,
        crate::routes::primary_docs::intake,
        crate::routes::primary_docs::draft,
        crate::routes::primary_docs::verified_draft,
        crate::routes::primary_docs::confirm_field,
        crate::routes::primary_docs::replace_source,
        crate::routes::primary_docs::ocr_attempt,
        crate::routes::primary_docs::resolve_pair,
        crate::routes::primary_docs::pair_resolution,
        crate::routes::primary_docs::get,
        crate::routes::primary_docs::post_doc,
        crate::routes::primary_docs::render,
        crate::routes::treasury::approve,
        crate::routes::treasury::manage,
        crate::routes::treasury::limits,
        crate::routes::treasury::calendar,
        crate::router::forecast::read,
        crate::router::forecast::day_composition,
        crate::router::forecast::generate,
        crate::routes::bank_statements::sync, crate::routes::bank_statements::import_file, crate::routes::bank_statements::transactions,
        crate::routes::bank_statements::categorize,
        crate::routes::bank_statements::create_selection_review,
        crate::routes::bank_statements::compare_selection_review,
        crate::routes::bank_statements::accept_selection_review,
        crate::routes::bank_statements::read_selection_accept,
        crate::routes::bank_statements::enqueue_posting_queue,
        crate::routes::bank_statements::read_posting_queue,
        crate::routes::bank_statements::post_batch,
        crate::routes::bank_statements::read_posting_batch,
        crate::routes::bank_statements::attempts::capabilities,
        crate::routes::bank_statements::attempts::stage_file,
        crate::routes::bank_statements::attempts::sync,
        crate::routes::bank_statements::attempts::accept,
        crate::routes::bank_statements::attempts::by_intent,
        crate::routes::bank_statements::attempts::receipt,
        crate::routes::bank_statements::attempts::attempt,
        crate::routes::bank_statements::attempts::unprocessed,
        crate::routes::scenario::start, crate::routes::scenario::execute,
        crate::routes::scenario::resume, crate::routes::scenario::digest,

        crate::routes::bank_payment_orders::create,
        crate::routes::bank_payment_orders::get_order,
        crate::routes::bank_connections::connections,
        crate::routes::bank_connections::qr,
        crate::routes::bank_connections::webhook,
        crate::routes::analytics::account_screen,
        crate::routes::analytics::form_preview,
        crate::routes::analytics::grid_window,
        crate::routes::analytics::query,
        crate::routes::analytics::logistics_variance,
        crate::routes::licensing_seats::active,
        crate::routes::licensing_seats::acquire,
        crate::routes::licensing_seats::heartbeat,
        crate::routes::licensing_seats::release,
        crate::routes::licensing_seats::evict,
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
        crate::mcp::services::direct_report,
 crate::mcp::app::app_mcp,
 crate::mcp::app::cancel_ai_run,
        openapi_mcp_v1,
        openapi_finbridge_wakeup,
        openapi_hr_employees_list,
        openapi_hr_employee_open,
        openapi_inventory_stocktakes_list,
        openapi_inventory_stocktake_open,
        openapi_inventory_stocktake_get,
        openapi_inventory_stocktake_record,
        openapi_inventory_stocktake_return,
        openapi_inventory_stocktake_approve
    ),
    components(schemas(
        MoneyDto,
        ProblemDetailsDto,
        HealthResponseDto, ReadinessResponseDto,
        PostManualMemoDto,
        WsTicketResponseDto,
        ExportXlsxRequestDto,
        PushPaymentDraftDto,
        crate::routes::ui_schema::UiDestinationDto,
        crate::routes::ui_schema::UiShellResponseDto,
        crate::routes::bank_statements::attempts::BankImportCapabilitiesDto,
        crate::routes::bank_statements::attempts::BankQueuedAttemptDto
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

#[utoipa::path(get, path = "/api/v1/sdk/modules", tag = "sdk", responses((status = 200, description = "Registered SDK modules and DI diagnostics")))]
#[expect(dead_code, reason = "utoipa path marker for SDK extensions")]
fn openapi_sdk_modules() {}

#[utoipa::path(get, path = "/api/v1/sdk/metadata", tag = "sdk", responses((status = 200, description = "Merged SDK MetadataSnapshot")))]
#[expect(dead_code, reason = "utoipa path marker for SDK extensions")]
fn openapi_sdk_metadata() {}

#[utoipa::path(get, path = "/api/v1/sdk/ui/navigation", tag = "sdk", responses((status = 200, description = "Authorized SDK navigation items")))]
#[expect(dead_code, reason = "utoipa path marker for SDK extensions")]
fn openapi_sdk_navigation() {}

#[utoipa::path(get, path = "/api/v1/sdk/ui/catalogue", tag = "sdk", responses((status = 200, description = "Ed25519-signed UI contribution catalogue")))]
#[expect(dead_code, reason = "utoipa path marker for SDK extensions")]
fn openapi_sdk_ui_catalogue() {}

#[utoipa::path(get, path = "/api/v1/sdk/ui/slots/{slot_id}", tag = "sdk", params(("slot_id" = String, Path)), responses((status = 200, description = "UI slot contributions")))]
#[expect(dead_code, reason = "utoipa path marker for SDK extensions")]
fn openapi_sdk_ui_slot() {}

#[utoipa::path(get, path = "/api/v1/sdk/objects/{object_key}", tag = "sdk", params(("object_key" = String, Path)), responses((status = 200, description = "List dynamic SDK objects")))]
#[expect(dead_code, reason = "utoipa path marker for SDK extensions")]
fn openapi_sdk_objects_list() {}

#[utoipa::path(post, path = "/api/v1/sdk/objects/{object_key}", tag = "sdk", params(("object_key" = String, Path)), responses((status = 201, description = "Create dynamic SDK object")))]
#[expect(dead_code, reason = "utoipa path marker for SDK extensions")]
fn openapi_sdk_objects_create() {}

#[utoipa::path(get, path = "/api/v1/sdk/objects/{object_key}/lookup", tag = "sdk", params(("object_key" = String, Path)), responses((status = 200, description = "Reference lookup")))]
#[expect(dead_code, reason = "utoipa path marker for SDK extensions")]
fn openapi_sdk_objects_lookup() {}

#[utoipa::path(get, path = "/api/v1/sdk/objects/{object_key}/{id}", tag = "sdk", params(("object_key" = String, Path), ("id" = String, Path)), responses((status = 200, description = "Get dynamic SDK object")))]
#[expect(dead_code, reason = "utoipa path marker for SDK extensions")]
fn openapi_sdk_object_get() {}

#[utoipa::path(patch, path = "/api/v1/sdk/objects/{object_key}/{id}", tag = "sdk", params(("object_key" = String, Path), ("id" = String, Path)), responses((status = 200, description = "Patch dynamic SDK object with optimistic version CAS")))]
#[expect(dead_code, reason = "utoipa path marker for SDK extensions")]
fn openapi_sdk_object_patch() {}

#[utoipa::path(delete, path = "/api/v1/sdk/objects/{object_key}/{id}", tag = "sdk", params(("object_key" = String, Path), ("id" = String, Path)), responses((status = 200, description = "Delete dynamic SDK object")))]
#[expect(dead_code, reason = "utoipa path marker for SDK extensions")]
fn openapi_sdk_object_delete() {}

#[utoipa::path(post, path = "/api/v1/sdk/documents/{doc_key}/{id}/validate", tag = "sdk", params(("doc_key" = String, Path), ("id" = String, Path)), responses((status = 200, description = "Validate draft document")))]
#[expect(dead_code, reason = "utoipa path marker for SDK extensions")]
fn openapi_sdk_doc_validate() {}

#[utoipa::path(post, path = "/api/v1/sdk/documents/{doc_key}/{id}/post", tag = "sdk", params(("doc_key" = String, Path), ("id" = String, Path)), responses((status = 200, description = "Atomically post document")))]
#[expect(dead_code, reason = "utoipa path marker for SDK extensions")]
fn openapi_sdk_doc_post() {}

#[utoipa::path(post, path = "/api/v1/sdk/documents/{doc_key}/{id}/unpost", tag = "sdk", params(("doc_key" = String, Path), ("id" = String, Path)), responses((status = 200, description = "Atomically unpost/reverse document")))]
#[expect(dead_code, reason = "utoipa path marker for SDK extensions")]
fn openapi_sdk_doc_unpost() {}

#[utoipa::path(post, path = "/api/v1/sdk/documents/{doc_key}/{id}/derive", tag = "sdk", params(("doc_key" = String, Path), ("id" = String, Path)), responses((status = 201, description = "Derive new document from basis")))]
#[expect(dead_code, reason = "utoipa path marker for SDK extensions")]
fn openapi_sdk_doc_derive() {}

#[utoipa::path(get, path = "/api/v1/sdk/forms/{object_key}/{kind}", tag = "sdk", params(("object_key" = String, Path), ("kind" = String, Path)), responses((status = 200, description = "Compiled Studio UiSchemaV2 form")))]
#[expect(dead_code, reason = "utoipa path marker for SDK extensions")]
fn openapi_sdk_form() {}

#[utoipa::path(get, path = "/api/v1/sdk/lists/{object_key}", tag = "sdk", params(("object_key" = String, Path)), responses((status = 200, description = "Compiled Studio list view")))]
#[expect(dead_code, reason = "utoipa path marker for SDK extensions")]
fn openapi_sdk_list() {}

#[utoipa::path(post, path = "/api/v1/sdk/reports/{report_key}/run", tag = "sdk", params(("report_key" = String, Path)), responses((status = 200, description = "Execute analytical report")))]
#[expect(dead_code, reason = "utoipa path marker for SDK extensions")]
fn openapi_sdk_report_run() {}

#[utoipa::path(post, path = "/api/v1/sdk/print/{template_key}", tag = "sdk", params(("template_key" = String, Path)), responses((status = 200, description = "Render printable PDF/A or XLSX artifact")))]
#[expect(dead_code, reason = "utoipa path marker for SDK extensions")]
fn openapi_sdk_print() {}

#[utoipa::path(post, path = "/api/v1/sdk/plugins/wasm", tag = "sdk", responses((status = 201, description = "Hot-load validated zero-float WASM plugin"), (status = 422, description = "WASM_FLOAT_FORBIDDEN or policy violation")))]
#[expect(dead_code, reason = "utoipa path marker for SDK extensions")]
fn openapi_sdk_wasm_plugin_load() {}

/// OpenAPI 3.1.0 paths for universal `aifina-sdk` extension endpoints.
#[derive(OpenApi)]
#[openapi(
    info(title = "AiFina 2.0 SDK Extensions API", version = "1.0.0"),
    paths(
        openapi_sdk_modules,
        openapi_sdk_metadata,
        openapi_sdk_navigation,
        openapi_sdk_ui_catalogue,
        openapi_sdk_ui_slot,
        openapi_sdk_objects_list,
        openapi_sdk_objects_create,
        openapi_sdk_objects_lookup,
        openapi_sdk_object_get,
        openapi_sdk_object_patch,
        openapi_sdk_object_delete,
        openapi_sdk_doc_validate,
        openapi_sdk_doc_post,
        openapi_sdk_doc_unpost,
        openapi_sdk_doc_derive,
        openapi_sdk_form,
        openapi_sdk_list,
        openapi_sdk_report_run,
        openapi_sdk_print,
        openapi_sdk_wasm_plugin_load
    )
)]
pub struct SdkExtensionsOpenApi;

mod security;
#[cfg(test)]
pub(crate) use security::apply_security;

/// Canonical OpenAPI document with idempotency metadata and a JCS schema digest.
#[must_use]
pub fn build_canonical_openapi_document() -> Value {
    document(None)
}

// A signed module belongs only in the authenticated representation. Include it
// before computing the schema hash so caches distinguish publication and rollback.
pub(crate) fn document(module: Option<Value>) -> Value {
    let mut doc = serde_json::to_value(AifinaOpenApi::openapi()).unwrap_or_else(|_| json!({}));
    if let Ok(sdk_val) = serde_json::to_value(SdkExtensionsOpenApi::openapi())
        && let Some(sdk_paths) = sdk_val.get("paths").and_then(Value::as_object)
        && let Some(paths) = doc.get_mut("paths").and_then(Value::as_object_mut)
    {
        for (k, v) in sdk_paths {
            paths.entry(k.clone()).or_insert_with(|| v.clone());
        }
    }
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

    security::apply_security(&mut doc);
    if let Some(module) = module {
        doc["paths"]["/api/v1/studio/modules/{module}/schema"]["get"]["x-aifina-studio"] = module;
    }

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
mod contract_tests;
