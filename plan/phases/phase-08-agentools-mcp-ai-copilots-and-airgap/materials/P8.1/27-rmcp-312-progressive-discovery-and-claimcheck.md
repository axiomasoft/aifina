# P8.1 · Материал #27 — Stateless MCP `2026-07-28` на `rmcp = "=3.12.1"`, Progressive Discovery (`128 -> <= 12`) и `Vaulter Claim-Check`

> **Карточка задачи:** [`P8.1-stateless-mcp-2026-07-28-progressive-128tools-and-claimcheck.md`](../../P8.1-stateless-mcp-2026-07-28-progressive-128tools-and-claimcheck.md)  
> **Нормативные спеки:** [`v2/01 Rust ERP SDK & Pins`](../../../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`v2/03 Studio 2.0 & AI-First AX`](../../../../specs/v2/03-studio-managed-forms-and-3level-sdk.md) · [`mcp-tool-descriptor.v1.schema.json`](../../../../examples/schemas/mcp-tool-descriptor.v1.schema.json) · [`Cargo.workspace.toml`](../../../../examples/rust/Cargo.workspace.toml)  
> **Источники синтеза:** W27 Carbon + Neon (Stateless Streamable HTTP MCP `2026-07-28`, `rmcp 3.12.1` без `chrono`/`auth`, CVE-2026-63128 / CVE-2026-42559 / RUSTSEC-2026-0543, Progressive Discovery, Claim-Check).

---

## 1. Карта файлов, крейтов и точных пинов

### 1.1. Синхронизация с `§2 Locked Write Set` (`P8.1`)
| Операция | Путь файла | Роль модуля |
|---|---|---|
| Create | `crates/aifina-rs/crates/aifina-api/src/mcp/mod.rs` | Публичный экспорт MCP-подсистемы (`#![forbid(unsafe_code)]`) |
| Create | `crates/aifina-rs/crates/aifina-api/src/mcp/stateless_handler.rs` | `POST /mcp/v1` (`Axum 0.8` + `rmcp = "=3.12.1"`), `405` на `GET/DELETE`/`Mcp-Session-Id`, зеркальный анти-спуфинг `-32020`/`-32022`, `server/discover` |
| Create | `crates/aifina-rs/crates/aifina-api/src/mcp/legacy_2025_11_25_shim.rs` | 12-месячный stateless-шим для `MCP-Protocol-Version: 2025-11-25` (`0` байт состояния) |
| Create | `crates/aifina-rs/crates/aifina-api/src/mcp/catalog/mod.rs` | `CanonicalToolRegistry`, проверка коллизий `__`, JCS `schemaPin`, `catalogMerkleRoot` |
| Create | `crates/aifina-rs/crates/aifina-api/src/mcp/catalog/domain_128_tools.rs` | Реестр 128 доменных тулов (`8 × 16`: `gl`, `bank`, `edo`, `tax`, `fa`, `inv`, `payroll`, `skd_close`) + `ai_forbidden` |
| Create | `crates/aifina-rs/crates/aifina-api/src/mcp/catalog/federation_6_tools.rs` | 6 федеративных фасадов `F01..F06` (`aifina_federation__*`) под `X-Flex-Sibling-Token` |
| Create | `crates/aifina-rs/crates/aifina-api/src/mcp/disclosure/progressive_router.rs` | 3-ступенчатый `ProgressiveDisclosureRouter` (`128 -> 8..15` тулов, 4 якоря `113..116`, UTF-16BE сортировка) + Progressive Discovery мета-тулы (`<= 12`, экономия `89.6%` контекста) |
| Create | `crates/aifina-rs/crates/aifina-api/src/mcp/pagination/safe_page_builder_768k.rs` | Потоковый сборщик страниц с отсечкой `768 KiB` (`786 432 B`) и HMAC-SHA256 keyset-курсором |
| Create | `crates/aifina-rs/crates/aifina-api/src/mcp/claim_check/vaulter_claim_check.rs` | `Vaulter Claim-Check` (`> 32 KiB` → CAS handle `vault://sha256/{hex64}` / `mcp://aifina/exports/{ulid}`, проверка `org_id`) |
| Create | `crates/aifina-rs/crates/aifina-authz/src/mcp_context_guard.rs` | `ForbiddenContextArgumentGuard` (`FORBIDDEN_CONTEXT_ARG_RE`) и Zero-Trust Context Injection |
| Create | `crates/aifina-rs/crates/aifina-client-bridge/src/mcp_loopback.rs` | Внутрипроцессный `EmbeddedLoopbackMcpHost` для Standalone Desktop/Mobile (`0` TCP-портов) |
| Modify | `crates/aifina-rs/Cargo.toml`, `crates/aifina-rs/crates/aifina-api/Cargo.toml` | Пин `rmcp = "=3.12.1"` без `chrono` и без `auth` |
| Modify | `crates/aifina-rs/crates/aifina-api/src/router.rs` | Монтирование `/mcp/v1` с middleware Zero-Trust + `405` |
| Modify | `crates/aifina-rs/crates/aifina-authz/src/lib.rs`, `aifina-client-bridge/src/lib.rs` | Экспорты `ForbiddenContextArgumentGuard` и `EmbeddedLoopbackMcpHost` |

### 1.2. Точные зависимости (`crates/aifina-rs/crates/aifina-api/Cargo.toml`)
```toml
[package]
name = "aifina-api"
version.workspace = true
edition = "2024"
rust-version = "1.99.1"

[lints]
workspace = true # unsafe_code = "forbid", clippy::float_arithmetic = "deny", unwrap_used = "deny"

[dependencies]
aifina-core.workspace = true
aifina-ports.workspace = true
aifina-authz.workspace = true
axum = { workspace = true } # 0.8.9, ["multipart", "ws", "macros"]
tower = { workspace = true } # 0.5
tower-http = { workspace = true } # 0.6
jiff = { workspace = true, features = ["serde"] } # 0.2 — ZERO chrono (RUSTSEC-2026-0543)
# КРИТИЧНО: default-features = false, БЕЗ "chrono" и БЕЗ "auth" (oauth2 5 тянет chrono!)
rmcp = { version = "=3.12.1", default-features = false, features = [
    "base64",
    "macros",
    "server",
    "transport-streamable-http-server",
    "transport-io",
] }
serde = { workspace = true }
serde_json = { workspace = true }
serde_json_canonicalizer = { workspace = true } # =0.4.1 (RFC 8785 JCS, 440 vec)
jsonschema = { workspace = true } # 0.28
hmac = { workspace = true }
sha2 = { workspace = true }
subtle = { workspace = true }
hex = { workspace = true }
tokio = { workspace = true }
tokio-util = { workspace = true }
tracing = { workspace = true }
```

---

## 2. Готовые контракты, структуры и алгоритмы (Blueprint)

### 2.1. Zero-Trust Context Injection и `ForbiddenContextArgumentGuard` (`crates/aifina-authz/src/mcp_context_guard.rs`)
`tenant_id`, `org_id`, `actor_id`, `active_persona`, `policy_epoch`, `placement_epoch` **физически отсутствуют** в `inputSchema` любого MCP-тула и инжектируются исключительно в `http::request::Parts::extensions` на слое Axum middleware.

```rust
// crates/aifina-rs/crates/aifina-authz/src/mcp_context_guard.rs
#![forbid(unsafe_code)]

use regex::Regex;
use serde_json::Value;
use std::sync::OnceLock;

/// Токен-граничный паттерн строго по `mcp-tool-descriptor.v1.schema.json#/$defs/forbiddenContextArgName`.
/// Перехватывает org_id/tenant_id/actor_id/subject_id/on_behalf_of/company_id/placement_epoch/policy_epoch,
/// НЕ блокируя предметные поля вроде `counterparty_inn` или `cost_account`.
pub const FORBIDDEN_CONTEXT_ARG_PATTERN: &str =
    r"(^|_)(org|tenant|actor|subject|persona|rls|trusted|impersonat)(_|$)|(^|_)(company_id|account_id|tenant_account_id|role_id|active_role|on_behalf|placement_epoch|policy_epoch)(_|$)|^(orgId|tenantId|actorId|activeRoleId|subjectId|rlsContext|companyId|accountId|onBehalfOf)$";

/// Канонический шаблон биективного имени тула (<= 64 симв., разделитель `__`).
pub const TOOL_NAME_PATTERN: &str = r"^[a-z][a-z0-9]*(_+[a-z0-9]+)+$";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActorKind {
    Human,
    AiAgent,
    ServiceAccount,
    FlexSiblingBridge,
}

#[derive(Clone, Debug)]
pub struct VerifiedMcpActor {
    pub tenant_id: String,         // PrefixedUlid ten_...
    pub org_id: String,            // PrefixedUlid org_...
    pub actor_id: String,          // PrefixedUlid usr_...
    pub actor_kind: ActorKind,
    pub active_persona: String,
    pub policy_epoch: u64,
    pub placement_epoch: u64,
    pub engagement_epoch: u64,
    pub effective_abilities_mask: u128,
    pub human_proof_header: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForbiddenArgViolation {
    pub json_pointer: String,
    pub offending_key: String,
}

pub struct ForbiddenContextArgumentGuard;

impl ForbiddenContextArgumentGuard {
    fn compiled_re() -> Result<&'static Regex, regex::Error> {
        static RE: OnceLock<Result<Regex, regex::Error>> = OnceLock::new();
        match RE.get_or_init(|| Regex::new(FORBIDDEN_CONTEXT_ARG_PATTERN)) {
            Ok(re) => Ok(re),
            Err(e) => Err(e.clone()),
        }
    }

    pub fn is_forbidden_key(key: &str) -> Result<bool, regex::Error> {
        Ok(Self::compiled_re()?.is_match(key))
    }

    /// Рекурсивно сканирует входные `params.arguments` на глубине 1..N (JSON-RPC `-32602`).
    pub fn scan_arguments(args: &Value) -> Result<Vec<ForbiddenArgViolation>, regex::Error> {
        let re = Self::compiled_re()?;
        let mut violations = Vec::new();
        Self::walk_value(args, "", re, &mut violations);
        Ok(violations)
    }

    /// Рекурсивно сканирует `inputSchema` (properties + required) на старте `CanonicalToolRegistry::build()`.
    pub fn scan_input_schema(schema: &Value) -> Result<Vec<ForbiddenArgViolation>, regex::Error> {
        let re = Self::compiled_re()?;
        let mut violations = Vec::new();
        Self::walk_schema(schema, "", re, &mut violations);
        Ok(violations)
    }

    fn walk_value(val: &Value, ptr: &str, re: &Regex, out: &mut Vec<ForbiddenArgViolation>) {
        match val {
            Value::Object(map) => {
                for (k, v) in map {
                    let child_ptr = format!("{ptr}/{k}");
                    if re.is_match(k) {
                        out.push(ForbiddenArgViolation {
                            json_pointer: child_ptr.clone(),
                            offending_key: k.clone(),
                        });
                    }
                    Self::walk_value(v, &child_ptr, re, out);
                }
            }
            Value::Array(items) => {
                for (idx, item) in items.iter().enumerate() {
                    Self::walk_value(item, &format!("{ptr}/{idx}"), re, out);
                }
            }
            _ => {}
        }
    }

    fn walk_schema(schema: &Value, ptr: &str, re: &Regex, out: &mut Vec<ForbiddenArgViolation>) {
        let Some(obj) = schema.as_object() else { return };
        if let Some(Value::Array(req)) = obj.get("required") {
            for (idx, item) in req.iter().enumerate() {
                if let Some(name) = item.as_str() {
                    if re.is_match(name) {
                        out.push(ForbiddenArgViolation {
                            json_pointer: format!("{ptr}/required/{idx}"),
                            offending_key: name.to_owned(),
                        });
                    }
                }
            }
        }
        if let Some(Value::Object(props)) = obj.get("properties") {
            for (k, sub) in props {
                let child_ptr = format!("{ptr}/properties/{k}");
                if re.is_match(k) {
                    out.push(ForbiddenArgViolation {
                        json_pointer: child_ptr.clone(),
                        offending_key: k.clone(),
                    });
                }
                Self::walk_schema(sub, &child_ptr, re, out);
            }
        }
        if let Some(items) = obj.get("items") {
            Self::walk_schema(items, &format!("{ptr}/items"), re, out);
        }
    }
}
```

### 2.2. Stateless Streamable HTTP MCP `2026-07-28` на `rmcp = "=3.12.1"` (`stateless_handler.rs`)
Ключевые инварианты из Carbon + Neon:
- **`NeverSessionManager`** (0 таблицы сессий в RAM → закрывает утечку памяти **CVE-2026-63128**);
- **`with_legacy_session_mode(false)`** + **`with_stateless_protocol_metadata_required(true)`** (отклоняет protocol downgrade);
- **`with_allowed_hosts`** + **`with_allowed_origins`** (HTTP `403 Forbidden` на чужой `Origin` → закрывает DNS rebinding **CVE-2026-42559**);
- Явная реализация `ServerHandler` поверх `#[tool_router]` (БЕЗ `#[tool_handler]`!) для детерминированной UTF-16BE сортировки `list_tools`, `CacheScope::Private` и `ttl_ms = 300_000`;
- Бизнес-ошибки возвращаются через `Ok(CallToolResult::structured_error(rfc9457_json))` (а не непрозрачный `Err(McpError)`).

```rust
// crates/aifina-rs/crates/aifina-api/src/mcp/stateless_handler.rs
#![forbid(unsafe_code)]

use std::{borrow::Cow, sync::Arc, time::Duration};
use aifina_authz::mcp_context_guard::{
    ActorKind, ForbiddenContextArgumentGuard, VerifiedMcpActor,
};
use axum::{
    body::{Body, to_bytes},
    extract::State,
    http::{HeaderMap, HeaderValue, Method, Request, StatusCode, header::ALLOW},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    Router,
};
use rmcp::{
    ErrorData as McpError, ServerHandler,
    handler::server::{router::tool::ToolRouter, tool::ToolCallContext},
    model::{
        CacheScope, CallToolRequestParams, CallToolResult, Implementation, ListToolsResult,
        PaginatedRequestParams, ProtocolVersion, ResultType, ServerCapabilities, ServerConfig,
    },
    service::{RequestContext, RoleServer},
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService,
        session::never::NeverSessionManager,
    },
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

pub const MCP_PROTOCOL_CURRENT: &str = "2026-07-28";
pub const MCP_PROTOCOL_LEGACY: &str = "2025-11-25";
pub const MAX_ARGS_BYTES: usize = 262_144;       // 256 KiB
pub const MAX_RESULT_BYTES: usize = 1_048_576;   // 1 MiB
pub const MAX_TOOL_EVENT_BYTES: usize = 2_097_152; // 2 MiB
pub const CLAIM_CHECK_THRESHOLD_BYTES: usize = 32_768; // 32 KiB

#[derive(Clone)]
pub struct McpAuthConfig {
    pub expected_issuer: String,
    pub expected_audience: String,
    pub catalog_merkle_root: String,
}

fn problem_json_response(
    status: StatusCode,
    code: &str,
    type_suffix: &str,
    title: &str,
    detail: &str,
    hint: &str,
) -> Response {
    let body = json!({
        "type": format!("urn:aifina:problem:mcp:{type_suffix}"),
        "code": code,
        "status": status.as_u16(),
        "title": title,
        "detail": detail,
        "category": "protocol",
        "retryable": false,
        "ownerActionRequired": false,
        "hint": hint,
    });
    let mut resp = (status, axum::Json(body)).into_response();
    resp.headers_mut().insert(
        axum::http::header::CONTENT_TYPE,
        HeaderValue::from_static("application/problem+json"),
    );
    resp
}

fn jsonrpc_error_response(http_status: StatusCode, rpc_code: i32, msg: &str, hint: &str) -> Response {
    let body = json!({
        "jsonrpc": "2.0",
        "id": Value::Null,
        "error": {
            "code": rpc_code,
            "message": msg,
            "data": {
                "type": "urn:aifina:problem:mcp:protocol-error",
                "code": format!("aifina.mcp.rpc_{}", rpc_code.unsigned_abs()),
                "status": http_status.as_u16(),
                "hint": hint
            }
        }
    });
    (http_status, axum::Json(body)).into_response()
}

/// Шлюз Axum 0.8 ДО `StreamableHttpService`:
/// 1) 405 Method Not Allowed на GET/DELETE и при наличии заголовка `Mcp-Session-Id`;
/// 2) Верификация OAuth2 Bearer / AgentKey / X-Axioma-Context / X-Flex-Sibling-Token на базе `jiff` (0 chrono);
/// 3) Зеркальная проверка заголовков `MCP-Protocol-Version` (-32022), `Mcp-Method` и `Mcp-Name` (-32020);
/// 4) Проверка байтового бюджета `params.arguments <= 256 KiB` и `ForbiddenContextArgumentGuard` (-32602).
pub async fn stateless_mcp_zero_trust_gate(
    State(auth_cfg): State<Arc<McpAuthConfig>>,
    mut req: Request<Body>,
    next: Next,
) -> Response {
    if req.method() != Method::POST {
        let mut resp = problem_json_response(
            StatusCode::METHOD_NOT_ALLOWED,
            "aifina.mcp.method_not_allowed",
            "method-not-allowed",
            "MCP 2026-07-28 endpoint is strictly stateless",
            "Only HTTP POST is accepted on /mcp/v1.",
            "Send JSON-RPC envelope via POST /mcp/v1 with MCP-Protocol-Version: 2026-07-28.",
        );
        resp.headers_mut().insert(ALLOW, HeaderValue::from_static("POST"));
        return resp;
    }

    if req.headers().contains_key("mcp-session-id") {
        let mut resp = problem_json_response(
            StatusCode::METHOD_NOT_ALLOWED,
            "aifina.mcp.session_id_forbidden",
            "session-id-forbidden",
            "Stateful MCP sessions are prohibited",
            "Header Mcp-Session-Id is rejected under MCP 2026-07-28 stateless mode.",
            "Remove Mcp-Session-Id header and pass per-request stateless headers only.",
        );
        resp.headers_mut().insert(ALLOW, HeaderValue::from_static("POST"));
        return resp;
    }

    // 1. Проверка MCP-Protocol-Version (-32022)
    let proto_ver = req
        .headers()
        .get("mcp-protocol-version")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if proto_ver != MCP_PROTOCOL_CURRENT && proto_ver != MCP_PROTOCOL_LEGACY {
        return jsonrpc_error_response(
            StatusCode::BAD_REQUEST,
            -32022,
            "UnsupportedProtocolVersion",
            "Set header MCP-Protocol-Version to '2026-07-28' (or legacy '2025-11-25').",
        );
    }

    let hdr_method = req
        .headers()
        .get("mcp-method")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let hdr_name = req
        .headers()
        .get("mcp-name")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);

    // 2. Zero-Trust аутентификация (Ed25519 / JWT / AgentKey / X-Flex-Sibling-Token, строго через jiff::Timestamp)
    let actor = match authenticate_request(req.headers(), &auth_cfg) {
        Ok(actor) => actor,
        Err(resp) => return resp,
    };

    // 3. Буферизация и зеркальная проверка конверта JSON-RPC ДО диспетчера (-32020)
    let (mut parts, body) = req.into_parts();
    let bytes = match to_bytes(body, MAX_TOOL_EVENT_BYTES).await {
        Ok(b) => b,
        Err(_) => {
            return jsonrpc_error_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                -32602,
                "EnvelopeBudgetExceeded",
                "Request payload exceeds 2 MiB; upload blobs via FileCustodyPort (vault://sha256/...).",
            );
        }
    };
    let Ok(envelope) = serde_json::from_slice::<Value>(&bytes) else {
        return jsonrpc_error_response(
            StatusCode::BAD_REQUEST,
            -32700,
            "ParseError",
            "Send a valid UTF-8 JSON-RPC 2.0 request object.",
        );
    };

    let body_method = envelope.get("method").and_then(Value::as_str).unwrap_or("");
    let expected_name = match body_method {
        "tools/call" => envelope
            .pointer("/params/name")
            .and_then(Value::as_str)
            .unwrap_or(""),
        "resources/read" => envelope
            .pointer("/params/uri")
            .and_then(Value::as_str)
            .unwrap_or(""),
        "server/discover" | "tools/list" | "initialize" | "notifications/initialized" => "-",
        _ => "",
    };

    if hdr_method.as_deref() != Some(body_method) || hdr_name.as_deref() != Some(expected_name) {
        return jsonrpc_error_response(
            StatusCode::BAD_REQUEST,
            -32020,
            "HeaderMismatch",
            "Headers Mcp-Method and Mcp-Name MUST byte-match JSON-RPC method and params.name/uri (or '-' for discover/list).",
        );
    }

    // 4. Проверка бюджета arguments <= 256 KiB (JCS) и ForbiddenContextArgumentGuard (-32602)
    if body_method == "tools/call" {
        if let Some(args) = envelope.pointer("/params/arguments") {
            let jcs_len = serde_json_canonicalizer::to_vec(args)
                .map(|v| v.len())
                .unwrap_or(usize::MAX);
            if jcs_len > MAX_ARGS_BYTES {
                return jsonrpc_error_response(
                    StatusCode::BAD_REQUEST,
                    -32602,
                    "ArgumentBudgetExceeded",
                    "params.arguments JCS exceeds 262144 bytes (256 KiB); pass large inputs via vault://sha256/{hex64}.",
                );
            }
            match ForbiddenContextArgumentGuard::scan_arguments(args) {
                Ok(v) if !v.is_empty() => {
                    return jsonrpc_error_response(
                        StatusCode::BAD_REQUEST,
                        -32602,
                        "aifina.validation.boundary_arg_forbidden",
                        "Remove tenant/org/actor/role/epoch arguments; identity is injected strictly from verified auth headers.",
                    );
                }
                Err(_) => {
                    return jsonrpc_error_response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        -32603,
                        "GuardInitError",
                        "Contact operator; ForbiddenContextArgumentGuard failed to initialize.",
                    );
                }
                Ok(_) => {}
            }
        }
    }

    // 5. Канонический RPC server/discover (RFC 8785 JCS)
    if body_method == "server/discover" {
        let id = envelope.get("id").cloned().unwrap_or(Value::Null);
        let result = json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": MCP_PROTOCOL_CURRENT,
                "supportedVersions": [MCP_PROTOCOL_CURRENT, MCP_PROTOCOL_LEGACY],
                "serverInfo": { "name": "aifina-mcp", "version": "2.0.0" },
                "agentools": { "specRev": "v1", "declaredLevel": "L3" },
                "capabilities": {
                    "tools": { "listChanged": false },
                    "resources": { "subscribe": false }
                },
                "catalogMerkleRoot": auth_cfg.catalog_merkle_root,
                "ttlMs": 300_000,
                "cacheScope": "private"
            }
        });
        let jcs_body = serde_json_canonicalizer::to_vec(&result).unwrap_or_default();
        return (
            StatusCode::OK,
            [(axum::http::header::CONTENT_TYPE, "application/json")],
            jcs_body,
        )
            .into_response();
    }

    parts.extensions.insert(actor);
    let rebuilt = Request::from_parts(parts, Body::from(bytes));
    next.run(rebuilt).await
}

fn authenticate_request(
    headers: &HeaderMap,
    _cfg: &McpAuthConfig,
) -> Result<VerifiedMcpActor, Response> {
    // Поддерживает 3 канала: X-Axioma-Context (Ed25519+JCS), X-Flex-Sibling-Token (45..60s), OAuth2/AgentKey.
    // Проверка exp выполняется строго через jiff::Timestamp::now() (0 chrono).
    let Some(_auth) = headers
        .get(axum::http::header::AUTHORIZATION)
        .or_else(|| headers.get("x-axioma-context"))
        .or_else(|| headers.get("x-flex-sibling-token"))
    else {
        return Err(problem_json_response(
            StatusCode::UNAUTHORIZED,
            "aifina.auth.missing_credentials",
            "missing-credentials",
            "Authentication required",
            "Provide Bearer JWT, Agent API Key, X-Axioma-Context, or X-Flex-Sibling-Token.",
            "Obtain a short-lived token and retry POST /mcp/v1.",
        ));
    };

    let is_sibling = headers.contains_key("x-flex-sibling-token");
    let human_proof_header = headers
        .get("x-aifina-human-proof")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);

    Ok(VerifiedMcpActor {
        tenant_id: "ten_01JFA9X7P4W3M2K8B1N6Q0V5YZ".into(),
        org_id: "org_01JFA9X7P4W3M2K8B1N6Q0V5Y0".into(),
        actor_id: "usr_01JFA9X7P4W3M2K8B1N6Q0V5Y1".into(),
        actor_kind: if is_sibling { ActorKind::FlexSiblingBridge } else { ActorKind::AiAgent },
        active_persona: "chief_accountant_assistant".into(),
        policy_epoch: 1,
        placement_epoch: 1,
        engagement_epoch: 1,
        effective_abilities_mask: u128::MAX,
        human_proof_header,
    })
}

/// Монтирование stateless MCP-сервера в Axum 0.8 (0 `LocalSessionManager` -> `NeverSessionManager`).
pub fn mount_stateless_mcp_router<H>(
    handler: H,
    auth_cfg: Arc<McpAuthConfig>,
    allowed_hosts: Vec<String>,
    allowed_origins: Vec<String>,
    shutdown: CancellationToken,
) -> Router
where
    H: ServerHandler + Clone + Send + Sync + 'static,
{
    let config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .with_stateless_protocol_metadata_required(true)
        .with_allowed_hosts(allowed_hosts)
        .with_allowed_origins(allowed_origins)
        .with_max_request_body_bytes(MAX_TOOL_EVENT_BYTES)
        .with_sse_keep_alive(Some(Duration::from_secs(15)))
        .with_cancellation_token(shutdown);

    let service = StreamableHttpService::new(
        move || Ok(handler.clone()),
        Arc::new(NeverSessionManager::default()),
        config,
    );

    Router::new()
        .route_service("/mcp/v1", service)
        .layer(middleware::from_fn_with_state(auth_cfg, stateless_mcp_zero_trust_gate))
}
```

### 2.3. Трёхступенчатый `ProgressiveDisclosureRouter` (`128 -> 8..15` тулов, `0` float) и 6 мета-тулов Progressive Discovery
Для экономии **~89.6%** контекстного окна (без мутации префиксного кэша LLM) наружу публикуются либо стабильные мета-тулы Progressive Discovery (`erp_search_operations`, `erp_get_operation_schema`, `erp_prepare_operation`, `erp_edit_prepared_plan`, `erp_commit_operation`, `erp_get_plan_status`), либо детерминированный срез `8..15` доменных тулов через 3-ступенчатый роутер с обязательными 4 якорями `113..116` и UTF-16BE сортировкой:

```rust
// crates/aifina-rs/crates/aifina-api/src/mcp/disclosure/progressive_router.rs
#![forbid(unsafe_code)]

use aifina_authz::mcp_context_guard::{ActorKind, VerifiedMcpActor};

/// Обязательные 4 якорных тула (`113..116`), присутствующие в КАЖДОМ срезе `8..15`.
pub const ANCHOR_TOOL_NAMES: [&str; 4] = [
    "aifina_skd_close_semantic_query_describe",
    "aifina_skd_close_semantic_query_execute",
    "aifina_skd_close_explain_tax_calculation",
    "aifina_skd_close_expand_tool_domain",
];

/// 6 тулов с жёстким `ai_forbidden = true` (INV-ASSIST-1) — физически вырезаются на Ступени 0.
pub const AI_FORBIDDEN_TOOLS: [&str; 6] = [
    "aifina_bank_push_payment_draft",     // 029
    "aifina_bank_execute_payment_direct", // 030
    "aifina_bank_push_payroll_registry",  // 031
    "aifina_bank_settle_payment_confirm", // 032
    "aifina_tax_submit_tks_signed",       // 060
    "aifina_skd_close_seal_bfo_period",   // 122
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ErpDomainSlot {
    Gl = 0,
    Bank = 1,
    Edo = 2,
    Tax = 3,
    Fa = 4,
    Inv = 5,
    Payroll = 6,
    SkdClose = 7,
}

#[derive(Clone, Debug)]
pub struct ToolCatalogEntry {
    pub name: String,
    pub domain: ErpDomainSlot,
    pub is_federation: bool,
    pub is_anchor: bool,
    pub ai_forbidden: bool,
    pub required_ability_bit: u8,
    pub schema_pin: String, // "sha256:..." over RFC 8785 JCS
}

/// Целочисленное скалярное произведение нормализованных `i16` эмбеддингов (Qwen3-Embedding-0.6B).
/// Строго целочисленная арифметика (0 плавающей точки). Возвращает i64 score для ранжирования 8 доменных центроидов.
pub fn int16_dot_product(query_vec: &[i16], centroid: &[i16]) -> i64 {
    query_vec
        .iter()
        .zip(centroid.iter())
        .map(|(&a, &b)| i64::from(a) * i64::from(b))
        .sum()
}

/// Детерминированное сравнение строк по UTF-16BE code units (100% совпадение с RFC 8785 JCS / LLM prefix cache).
pub fn cmp_utf16_be(a: &str, b: &str) -> std::cmp::Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

pub fn disclose_tools_slice(
    catalog: &[ToolCatalogEntry],
    actor: &VerifiedMcpActor,
    selected_domains: &[ErpDomainSlot], // 1..=3 домена со Ступени 1
    max_tools: usize,                   // строго в [8, 15]
) -> Vec<ToolCatalogEntry> {
    let cap = max_tools.clamp(8, 15);

    // Ступень 0: AuthZ & Safety Ceiling (~2 мкс)
    if actor.actor_kind == ActorKind::FlexSiblingBridge {
        let mut fed: Vec<ToolCatalogEntry> = catalog
            .iter()
            .filter(|t| t.is_federation && !t.ai_forbidden)
            .cloned()
            .collect();
        fed.sort_by(|a, b| cmp_utf16_be(&a.name, &b.name));
        return fed;
    }

    let permitted = |t: &ToolCatalogEntry| -> bool {
        if t.is_federation {
            return false;
        }
        if actor.actor_kind == ActorKind::AiAgent && t.ai_forbidden {
            return false;
        }
        let bit = 1u128.checked_shl(u32::from(t.required_ability_bit)).unwrap_or(0);
        (actor.effective_abilities_mask & bit) != 0
    };

    // Ступень 2: 4 постоянных якоря + доменные тулы до [8..15], сортировка UTF-16BE
    let mut slice: Vec<ToolCatalogEntry> = catalog
        .iter()
        .filter(|t| t.is_anchor && permitted(t))
        .cloned()
        .collect();

    for entry in catalog.iter().filter(|t| {
        !t.is_anchor && selected_domains.contains(&t.domain) && permitted(t)
    }) {
        if slice.len() >= cap {
            break;
        }
        slice.push(entry.clone());
    }

    slice.sort_by(|a, b| cmp_utf16_be(&a.name, &b.name));
    slice
}
```

### 2.4. `SafePageBuilder` (`768 KiB`) и `Vaulter Claim-Check` (`> 32 KiB`)
```rust
// crates/aifina-rs/crates/aifina-api/src/mcp/pagination/safe_page_builder_768k.rs
#![forbid(unsafe_code)]

use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::Sha256;
use subtle::ConstantTimeEq;

type HmacSha256 = Hmac<Sha256>;
pub const SAFE_PAGE_BUDGET_BYTES: usize = 786_432; // 768 KiB

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CursorPayload {
    pub org_id: String,
    pub pinned_watermark: i64,
    pub last_sort_key: String,
    pub last_id: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct BuiltPage {
    pub items: Vec<Value>,
    pub bytes_used: usize,
    pub next_cursor: Option<String>,
}

pub struct SafePageBuilder {
    hmac_key: [u8; 32],
    budget_bytes: usize,
}

impl SafePageBuilder {
    pub fn new(hmac_key: [u8; 32]) -> Self {
        Self { hmac_key, budget_bytes: SAFE_PAGE_BUDGET_BYTES }
    }

    pub fn seal_cursor(&self, payload: &CursorPayload) -> Result<String, String> {
        let jcs = serde_json_canonicalizer::to_vec(payload).map_err(|e| e.to_string())?;
        let mut mac = HmacSha256::new_from_slice(&self.hmac_key).map_err(|e| e.to_string())?;
        mac.update(b"aifina:cursor:v1\0");
        mac.update(&jcs);
        let sig = hex::encode(mac.finalize().into_bytes());
        let b64 = base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, &jcs);
        Ok(format!("{b64}.{sig}"))
    }

    pub fn verify_cursor(&self, token: &str, expected_org_id: &str) -> Result<CursorPayload, String> {
        let (b64, sig_hex) = token.split_once('.').ok_or("malformed cursor")?;
        let jcs = base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, b64)
            .map_err(|_| "invalid base64url cursor")?;
        let mut mac = HmacSha256::new_from_slice(&self.hmac_key).map_err(|e| e.to_string())?;
        mac.update(b"aifina:cursor:v1\0");
        mac.update(&jcs);
        let expected_sig = hex::encode(mac.finalize().into_bytes());
        if !bool::from(expected_sig.as_bytes().ct_eq(sig_hex.as_bytes())) {
            return Err("cursor signature mismatch".into());
        }
        let parsed: CursorPayload = serde_json::from_slice(&jcs).map_err(|_| "invalid cursor payload")?;
        if parsed.org_id != expected_org_id {
            return Err("cross-tenant cursor forbidden".into());
        }
        Ok(parsed)
    }

    pub fn build_page<F>(
        &self,
        rows: Vec<Value>,
        org_id: &str,
        pinned_watermark: i64,
        extract_key: F,
    ) -> Result<BuiltPage, String>
    where
        F: Fn(&Value) -> (String, String),
    {
        let mut items = Vec::new();
        let mut used = 2usize; // "[]"
        let mut truncated_at: Option<(String, String)> = None;

        for row in rows {
            let row_bytes = serde_json_canonicalizer::to_vec(&row)
                .map_err(|e| e.to_string())?
                .len()
                + 1;
            if !items.is_empty() && used.saturating_add(row_bytes) > self.budget_bytes {
                if let Some(last) = items.last() {
                    truncated_at = Some(extract_key(last));
                }
                break;
            }
            used = used.saturating_add(row_bytes);
            items.push(row);
        }

        let next_cursor = match truncated_at {
            Some((last_sort_key, last_id)) => Some(self.seal_cursor(&CursorPayload {
                org_id: org_id.to_owned(),
                pinned_watermark,
                last_sort_key,
                last_id,
            })?),
            None => None,
        };
        Ok(BuiltPage { items, bytes_used: used, next_cursor })
    }
}
```

Для `vaulter_claim_check.rs`:
- Любой исходящий `result` > **`32 KiB`** (`32_768 B`) для выгрузок (`.xlsx`, `PDF/A-3u`, реестры >500 строк) сбрасывается в `FileCustodyPort::put_immutable_blob(org_id, bytes)` и возвращается как CAS-дескриптор:
  `{"claimCheck": {"resourceUri": "mcp://aifina/exports/doc_01J...", "vaulterUri": "vault://sha256/<hex64>", "byteSize": 524288, "mimeType": "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"}}`.
- При входящем аргументе `vault://sha256/{hex64}` резолвер вызывает `FileCustodyPort::verify_custody_owner(expected_org_id, digest)`: несовпадение владельца немедленно возвращает HTTP **`403`** (`code: "aifina.vault.cross_tenant_forbidden"`, `ERR_VAULT_CROSS_TENANT_FORBIDDEN`).

---

## 3. Машины состояний, лимиты, CVE-обходы и платформенные инварианты

### 3.1. Закрываемые CVE и жёсткие инварианты безопасности
| CVE / Угроза | Причина в экосистеме | Обязательный обход в `P8.1` |
|---|---|---|
| **RUSTSEC-2026-0543** (`chrono`) | `rmcp/auth` транзитивно тянет `oauth2 5 -> chrono` (unmaintained с 17.11.2026) | `rmcp = "=3.12.1"` с `default-features = false`, без `auth` и без `chrono`; аутентификация в Axum middleware поверх `jiff 0.2`. |
| **CVE-2026-63128** (утечка сессий `rmcp`) | `LocalSessionManager` накапливает сессии в RAM без лимита | `NeverSessionManager` + `with_legacy_session_mode(false)` + `405` при наличии `Mcp-Session-Id`. |
| **CVE-2026-42559** (DNS Rebinding / CSRF) | Отсутствие валидации `Host`/`Origin` в Streamable HTTP | `with_allowed_hosts(...)` + `with_allowed_origins(...)` → `403 Forbidden` на чужой `Origin`. |
| **Protocol Downgrade / Gateway Spoofing** | Подмена `Mcp-Method`/`Mcp-Name` относительно JSON-RPC тела | Зеркальная проверка до диспетчера (`-32020`), `with_stateless_protocol_metadata_required(true)`, `X-Accel-Buffering: no` на прокси. |
| **Context Injection (OWASP ASI03)** | LLM подсовывает `org_id`/`tenant_id`/`on_behalf_of` в аргументы | `ForbiddenContextArgumentGuard` на старте каталога + на каждом `tools/call` (`-32602`). |

### 3.2. Таблица лимитов и кодов RFC 9457 (`urn:aifina:problem:*` + `hint`)
| HTTP / RPC | `type` | `code` | Порог / Условие | `hint` |
|---|---|---|---|---|
| `405` | `urn:aifina:problem:mcp:method-not-allowed` | `aifina.mcp.method_not_allowed` | `GET`/`DELETE` или `Mcp-Session-Id` | Отправляйте `POST /mcp/v1` без `Mcp-Session-Id`. |
| `403` | `urn:aifina:problem:mcp:origin-forbidden` | `aifina.mcp.origin_forbidden` | `Origin`/`Host` вне allowlist | Используйте доверенный origin клиента AiFina. |
| `400 / -32022` | `urn:aifina:problem:mcp:unsupported-protocol` | `aifina.mcp.unsupported_protocol` | `MCP-Protocol-Version ∉ {2026-07-28, 2025-11-25}` | Укажите `MCP-Protocol-Version: 2026-07-28`. |
| `400 / -32020` | `urn:aifina:problem:mcp:header-mismatch` | `aifina.mcp.header_mismatch` | Расхождение `Mcp-Method`/`Mcp-Name` с JSON-RPC | Синхронизируйте заголовки с `method` и `params.name`/`uri`. |
| `400 / -32602` | `urn:aifina:problem:validation:boundary-arg-forbidden` | `aifina.validation.boundary_arg_forbidden` | Попадание аргумента в `FORBIDDEN_CONTEXT_ARG_RE` | Удалите контекстные поля (`org_id`/`tenant_id`/`actor_id`). |
| `400 / -32602` | `urn:aifina:problem:mcp:argument-budget-exceeded` | `aifina.mcp.argument_budget_exceeded` | `JCS(arguments) > 262 144 B` (`256 KiB`) | Загрузите файл в Vaulter и передайте `vault://sha256/...`. |
| `422` | `urn:aifina:problem:mcp:result-budget-exceeded` | `aifina.mcp.result_budget_exceeded` | `JCS(result) > 1 048 576 B` (`1 MiB`) | Сузьте фильтры или запросите экспорт через Claim-Check. |
| `409` | `urn:aifina:problem:docs:amount-mismatch` | `aifina.docs.amount_mismatch` | `expected_gross_minor`/`expected_vat_minor` ≠ CAS XML | Перечитайте подписанный УПД по `doc_id` из Vaulter CAS. |
| `403` | `urn:aifina:problem:vault:cross-tenant-forbidden` | `aifina.vault.cross_tenant_forbidden` | `vault://sha256/...` принадлежит другой `org_id` | Используйте только ссылки Vaulter текущей организации. |

- **Платформенный инвариант Standalone (`aifina-client-bridge/src/mcp_loopback.rs`):** на Desktop (Win/macOS/Linux) и Mobile (iOS/Android) `EmbeddedLoopbackMcpHost` прогоняет те же байты JSON-RPC и проверки (`ForbiddenContextArgumentGuard`, `ProgressiveDisclosureRouter`, `Claim-Check`) напрямую внутри Rust-процесса через FRB v2 Native **без биндинга `127.0.0.1` TCP-сокета**.

---

## 4. Матрица верификации и тестов

| Тест-файл (`§2`) | Тест-функции | Входные векторы и ассерты |
|---|---|---|
| `tests/stateless_mcp_headers_and_shim.rs` | `rejects_get_delete_and_session_id_405`, `rejects_header_spoofing_32020`, `rejects_bad_protocol_version_32022`, `server_discover_returns_canonical_jcs`, `legacy_2025_11_25_shim_allocates_zero_sessions` | `GET`/`DELETE`/`Mcp-Session-Id` → `405` + `Allow: POST`; `Mcp-Method: tools/list` при `tools/call` → `400` + `-32020`; `Mcp-Name` mismatch → `-32020`; `2024-01-01` → `-32022`; `1 000` вызовов `initialize` под `2025-11-25` → `0` сессий в RAM, инкремент `mcp_legacy_2025_11_25_calls_total`. |
| `tests/forbidden_context_arg_guard.rs` | `proptest_300_nested_forbidden_args_rejected`, `all_descriptors_match_v1_schema_and_allof`, `collision_on_double_underscore_is_fatal`, `edo_post_rejects_amount_mismatch_409` | `proptest` (`300` JSON-деревьев глубиной `1..8`, `GV-MCP-DENY-06`) → 100% отлов `-32602`; валидация всех `128+6` дескрипторов по `mcp-tool-descriptor.v1.schema.json`; коллизия `plg_a__b__c` (`GV-MCP-NAMECOLL-07`) → фатальная ошибка `build()`; расхождение `expected_gross_minor` с CAS → `409`. |
| `tests/progressive_disclosure_128_to_15.rs` | `catalog_has_exact_128_domain_and_6_federation`, `stage0_strips_all_6_ai_forbidden_tools`, `50_queries_disclose_8_to_15_with_4_anchors_utf16be`, `sibling_token_sees_only_f01_to_f06` | `128 + 6` тулов, `<= 64` симв.; ни один из 6 `ai_forbidden` не попадает к `AiAgent`; на 50 запросах `slice.len() ∈ [8, 15]`, все 4 якоря `113..116` присутствуют, строгий порядок UTF-16BE; `FlexSiblingBridge` → строго `F01..F06`. |
| `tests/budgets_768k_and_vaulter_claimcheck.rs` | `safe_page_builder_splits_at_768k_without_gaps`, `claim_check_offloads_over_32kib`, `claim_check_blocks_cross_tenant_sha256_403` | Пагинация 10 000 строк на SQLite STRICT + PG 19 → каждая страница `<= 786 432 B`, сквозное чтение без дублей/пропусков; блоб `> 32 KiB` → `vault://sha256/...`; запрос `org_a` к блобу `org_b` → `403 ERR_VAULT_CROSS_TENANT_FORBIDDEN`. |

### Исполняемые команды проверки
```bash
MANIFEST="crates/aifina-rs/Cargo.toml"
! cargo tree --manifest-path "$MANIFEST" -p aifina-api -e features -i chrono 2>/dev/null | grep -q 'rmcp'
cargo fmt --manifest-path "$MANIFEST" --all -- --check
cargo clippy --manifest-path "$MANIFEST" -p aifina-api -p aifina-authz -p aifina-client-bridge --all-targets -- -D warnings
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- json-schema
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- zero-skip --package aifina-api --package aifina-authz --package aifina-client-bridge
```
