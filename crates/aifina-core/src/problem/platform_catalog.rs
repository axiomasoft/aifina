//! Universal platform RFC 9457 problem catalog (`urn:axioma:problem:*`).

use super::{ProblemCodeSpec, ProblemKind};

macro_rules! platform_catalog {
    ($( $code:literal => $urn:literal, $status:literal, $kind:ident, $retry:literal,
        $title:literal, $hint:literal; )*) => {
        &[$(ProblemCodeSpec {
            code: concat!("aifina.", $code),
            problem_type: concat!("urn:axioma:problem:", $urn),
            status: $status,
            kind: ProblemKind::$kind,
            retryable: $retry,
            title: $title,
            default_hint: $hint,
        }),*]
    };
}

/// Domain-agnostic platform RFC 9457 error catalog (`urn:axioma:problem:*`).
pub const PLATFORM_PROBLEM_CODES: &[ProblemCodeSpec] = platform_catalog! {
    "validation.invalid_payload" => "validation:invalid-payload", 400, ValidationFailure, false,
        "Invalid Request Payload",
        "Ensure valid UTF-8 JSON without float literals or lone UTF-16 surrogates; encode Money as {\"currency\":\"RUB\",\"minor\":\"...\"}.";
    "validation.unsafe_integer" => "validation:unsafe-integer", 422, ValidationFailure, false,
        "Unsafe I-JSON Integer Literal",
        "Encode integers outside ±9007199254740991 as canonical decimal strings.";
    "validation.money_scale_invalid" => "validation:money-scale-invalid", 422, ValidationFailure, false,
        "Invalid Monetary Scale or Balance",
        "Verify ISO 4217 minor units scale and ensure net + vat == gross.";
    "validation.boundary_arg_forbidden" => "validation:boundary-arg-forbidden", 400, ValidationFailure, false,
        "Boundary Context Argument Forbidden in Payload",
        "Remove org_id/orgId/tenant_id/tenantId/actor_id/actorId from JSON body and query; tenant context is derived strictly from auth session.";
    "auth.sibling_token_replayed" => "auth:sibling-token-replayed", 401, PermissionFailure, false,
        "Sibling token replayed", "Request a fresh sibling launch.";
    "auth.unauthenticated" => "auth:unauthenticated", 401, PermissionFailure, false,
        "Authentication Required",
        "Supply a valid OAuth 2.1 Bearer token, X-Sibling-Token (TTL <= 45s), or X-Axioma-Wire-Signature.";
    "auth.permission_denied" => "auth:permission-denied", 403, PermissionFailure, false,
        "Permission Denied by PDP",
        "Inspect decisionRef via /api/v1/personas/decisions/{decisionRef}/explain or switch active persona.";
    "auth.ai_execution_forbidden" => "auth:ai-execution-forbidden", 403, PermissionFailure, false,
        "AI Execution Forbidden",
        "This legal or banking operation requires an authenticated human actor with HumanActorProof.";
    "auth.sod_conflict" => "auth:sod-conflict", 403, PermissionFailure, false,
        "Segregation of Duties Conflict",
        "A different authorized user must execute or approve this step per active SoD rules.";
    "auth.dual_control_required" => "auth:dual-control-required", 428, PermissionFailure, false,
        "Dual Control Approval Required",
        "Submit approval decision via /api/v1/personas/approvals/{approvalId}/decide by a second actor.";
    "auth.policy_epoch_stale" => "auth:policy-epoch-stale", 409, ConflictFailure, true,
        "Stale Policy or Staff Epoch",
        "Refresh active persona and policy_epoch before retrying the request.";
    "auth.partner_staff_revoked" => "auth:partner-staff-revoked", 403, PermissionFailure, false,
        "Partner Staff Access Revoked",
        "Staff access was revoked via staff_epoch bump; contact partner administrator.";
    "security.rls_violation" => "security:rls-violation", 403, PermissionFailure, false,
        "Row-Level Security Policy Violation",
        "Verify active organization context, direction scope, sensitive-row privilege, and sandbox mode.";
    "license.read_only_grace_expired" => "license:read-only-grace-expired", 402, PermissionFailure, false,
        "License Expired (Read & Export Only)",
        "Renew commercial entitlement or activate a signed .axlic envelope; GET and exports remain available.";
    "license.slot_not_entitled" => "license:slot-not-entitled", 402, PermissionFailure, false,
        "Feature Slot Not Entitled",
        "Upgrade commercial plan or activate the required module slot in .axlic.";
    "license.clock_rollback_detected" => "license:clock-rollback-detected", 403, PermissionFailure, false,
        "License Clock Rollback or Tamper Detected",
        "Synchronize system clock via NTP and re-verify signed .axlic envelope.";
    "sys.fenced_reconciliation" => "sys:fenced-reconciliation", 423, ConflictFailure, false,
        "Database Fenced for Reconciliation",
        "Complete authority anchor reconciliation before resuming mutations.";
    "resource.not_found" => "resource:not-found", 404, NotFoundFailure, false,
        "Resource Not Found",
        "Verify the prefixed ULID and active organization scope.";
    "idempotency.key_missing" => "idempotency:key-missing", 400, ValidationFailure, false,
        "Missing or Invalid Idempotency-Key Header",
        "Provide header Idempotency-Key matching ^[\\x21-\\x7E]{16,128}$ on every mutating request.";
    "idempotency.command_in_progress" => "idempotency:command-in-progress", 409, ConflictFailure, true,
        "Idempotent Command Currently In Progress",
        "Wait for Retry-After seconds and retry with the exact same Idempotency-Key.";
    "idempotency.fingerprint_mismatch" => "idempotency:fingerprint-mismatch", 422, ConflictFailure, false,
        "Idempotency-Key Reused With Different Request Tuple",
        "Generate a fresh Idempotency-Key for a modified method, route, query, or payload.";
    "conflict.revision_mismatch" => "conflict:revision-mismatch", 409, ConflictFailure, false,
        "Optimistic Revision Mismatch",
        "Reload the latest aggregate revision and re-apply changes.";
    "regcontent.pack_rejected" => "regcontent:pack-rejected", 422, ContentPackRejected, false,
        "Regulatory Content Pack Rejected",
        "Verify TUF Ed25519 signature, non-rollback version, zero executable code, and golden tests.";
    "regcontent.sdk_upgrade_required" => "regcontent:sdk-upgrade-required", 422, ContentPackRejected, false,
        "Core SDK Upgrade Required for Content Pack",
        "Upgrade aifina-server to satisfy manifest.minSdkVersion before activating this .atcp pack.";
    "plugin.incompatible_or_parked" => "plugin:incompatible-or-parked", 503, PluginIncompatible, true,
        "Plugin Parked by Kill-Switch or Incompatible",
        "Retry after plugin drain completes or install a compatible signed release from RegHub.";
    "query.missing_index_or_budget" => "query:missing-index-or-budget", 422, ValidationFailure, false,
        "Semantic Query Missing Covering Index or Over Budget",
        "Narrow filter predicates using an indexed org_id-leading dimension.";
    "infra.storage_unsafe_fs" => "infra:storage-unsafe-fs", 503, InfraFailure, false,
        "Unsafe Database Filesystem Blocked",
        "Move the SQLite database file to a local non-cloud-synced filesystem (not SMB/NFS/OneDrive).";
    "infra.upstream_unavailable" => "infra:upstream-unavailable", 502, InfraFailure, true,
        "Upstream Gateway Unavailable",
        "External upstream gateway failed closed; retry with the same Idempotency-Key.";
    "infra.rate_limited" => "infra:rate-limited", 429, InfraFailure, true,
        "Rate Limit Exceeded",
        "Back off per Retry-After header and retry with the same Idempotency-Key.";
    "http.payload_too_large" => "http:payload-too-large", 413, ValidationFailure, false,
        "HTTP Request Body Exceeds 4 MiB Cap",
        "Split large payloads or upload binary artifacts via FileCustodyPort streaming endpoint.";
    "http.request_timeout" => "http:request-timeout", 504, InfraFailure, true,
        "Request Deadline Exceeded (25s)",
        "Retry with the same Idempotency-Key or use an async batch endpoint.";
    "http.method_not_allowed" => "http:method-not-allowed", 405, ValidationFailure, false,
        "HTTP Method Not Allowed",
        "Check the Allow header; stateless MCP endpoint accepts POST only.";
    "parser.doctype_forbidden" => "parser:doctype-forbidden", 400, ValidationFailure, false,
        "XML DOCTYPE or ENTITY Forbidden",
        "Remove DTD/ENTITY declarations and UTF-16/NUL bytes from the XML document before upload.";
    "parser.payload_too_large" => "parser:payload-too-large", 413, ValidationFailure, false,
        "Parser Payload Exceeds Size Limit",
        "Use streaming import for documents exceeding 50 MiB XML / 64 MiB IPC frame.";
    "parser.xsd_invalid" => "parser:xsd-invalid", 422, ValidationFailure, false,
        "XML Failed XSD Validation",
        "Fix XML attributes and elements at the reported line and column numbers.";
    "parser.tabular_bomb_rejected" => "parser:tabular-bomb-rejected", 422, ValidationFailure, false,
        "Tabular Bomb or Path Traversal Rejected",
        "Upload a valid spreadsheet within 128 MiB uncompressed, 500,000 cells, and <= 50x ratio.";
    "parser.sandbox_timeout_or_killed" => "parser:sandbox-timeout-or-killed", 504, InfraFailure, false,
        "Parser Sandbox Terminated by Resource or Seccomp Limit",
        "Inspect the uploaded document for cyclic references, excessive nesting, or malformed binary streams.";
    "sys.placement_fenced" => "sys:placement-fenced", 503, InfraFailure, true,
        "Organization Placement Epoch Fenced",
        "Invalidate cached route in PlacementRouter, reload from Control Plane, and retry.";
    "infra.migrations_forbidden" => "infra:migrations-forbidden", 500, InfraFailure, false,
        "Schema Migrations Forbidden on Runtime Pool",
        "Run DDL migrations exclusively via direct :5432 coordinator under the migrator role.";
    "sync.offline_authority_required" => "sync:offline-authority-required", 409, ConflictFailure, false,
        "Server Authority Required in Cloud-Offline Mode",
        "Save the document as a DRAFT and perform posting, numbering, reversal, or period close after reconnecting to the server.";
    "sync.version_conflict" => "sync:version-conflict", 409, ConflictFailure, false,
        "Offline Draft Optimistic Version Conflict",
        "Compare the local copy in sync_conflict_archive with the authoritative server snapshot and choose ACCEPT_SERVER or FORK_NEW_DRAFT.";
    "sys.writer_superseded_by_recovery" => "sys:writer-superseded-by-recovery", 409, ConflictFailure, false,
        "Writer Superseded by Disaster Recovery Promotion",
        "This node's writer authority was invalidated by emergency DR failover; reconnect it as a fresh replica.";
    "cas.chunk_blake3_mismatch" => "cas:chunk-blake3-mismatch", 422, ValidationFailure, true,
        "CAS Chunk BLAKE3 Digest Mismatch",
        "Query the current Upload-Offset via HEAD and re-upload the corrupted chunk.";
    "cas.invalid_chunk_size" => "cas:invalid-chunk-size", 400, ValidationFailure, false,
        "Invalid CAS Chunk Size",
        "Upload non-empty chunks up to 1 MiB (1,048,576 bytes) with matching Upload-Offset.";
    "migration.cutover_aborted" => "migration:cutover-aborted", 503, InfraFailure, true,
        "Online ModeMigration Cutover Aborted",
        "Cutover rolled back safely without changing placement_epoch; retry with the same Idempotency-Key.";
};
