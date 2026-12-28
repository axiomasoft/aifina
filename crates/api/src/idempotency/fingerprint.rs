use super::*;
use axum::http::HeaderMap;
use aifina_core::{JcsError, canonicalize_jcs_string};

/// Validates `Idempotency-Key` strictly against `^[\x21-\x7E]{16,128}$`.
pub fn validate_idempotency_key(raw: Option<&str>) -> Result<&str, ProblemDetails> {
    let Some(key) = raw else {
        return Err(ProblemDetails::from_code(
            "aifina.idempotency.key_missing",
            "Idempotency-Key header is required on mutating requests",
        ));
    };
    if key.len() < 16 || erp_sdk_api::validate_idempotency_key(key).is_err() {
        return Err(ProblemDetails::from_code(
            "aifina.idempotency.key_missing",
            "Idempotency-Key must be 16..=128 printable ASCII chars without whitespace",
        ));
    }
    Ok(key)
}

/// Canonical 6-component request tuple hashed by RFC 8785 JCS (`S03.01 §4`).
#[derive(Debug, Clone, Serialize)]
pub struct RequestTupleFingerprint<'a> {
    /// Parsed JSON body or `Value::Null`.
    pub b: &'a Value,
    /// HTTP method (`POST`, `PUT`, `PATCH`, `DELETE`).
    pub m: &'a str,
    /// Active organization ID (`org_...`).
    pub o: &'a str,
    /// Route template path (e.g. `"/api/v1/ledger/entries/{entryId}/red-storno"`).
    pub p: &'a str,
    /// Canonical sorted query parameters.
    pub q: BTreeMap<String, Vec<String>>,
    /// Route path parameters (e.g. `{"entryId": "jrn_..."}`).
    pub r: BTreeMap<String, String>,
}

/// Computes lowercase hex SHA-256 over the RFC 8785 JCS encoding of `{"b","m","o","p","q","r"}`.
pub fn compute_request_fingerprint(
    tuple: &RequestTupleFingerprint<'_>,
) -> Result<String, ProblemDetails> {
    jcs_sha256_hex(tuple).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            format!("failed to compute JCS idempotency fingerprint: {e}"),
        )
    })
}

/// Canonicalizes a raw URL query string into a sorted `BTreeMap<String, Vec<String>>`.
#[must_use]
pub fn canonicalize_query_map(raw_query: Option<&str>) -> BTreeMap<String, Vec<String>> {
    let mut map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let Some(q) = raw_query else {
        return map;
    };
    for pair in q.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        map.entry(k.to_owned()).or_default().push(v.to_owned());
    }
    for vals in map.values_mut() {
        vals.sort();
    }
    map
}

// Compatibility path for handlers whose caller may omit the key.
pub(crate) fn key_or_receipt(headers: &HeaderMap) -> String {
    headers
        .get("Idempotency-Key")
        .and_then(|h| h.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| CommandReceiptId::generate().as_str().to_owned())
}

pub(crate) fn required_key(headers: &HeaderMap) -> Result<&str, ProblemDetails> {
    unique_key(headers, || {
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "ambiguous Idempotency-Key",
        )
        .with_status(400)
    })
}

pub(crate) fn unique_key(
    headers: &HeaderMap,
    ambiguous: impl FnOnce() -> ProblemDetails,
) -> Result<&str, ProblemDetails> {
    let mut keys = headers.get_all("Idempotency-Key").iter();
    let key = validate_idempotency_key(keys.next().and_then(|v| v.to_str().ok()))?;
    if keys.next().is_some() {
        return Err(ambiguous());
    }
    Ok(key)
}

#[test]
fn duplicate_keys_and_invalid_first_value_keep_their_error_precedence() {
    let mut h = HeaderMap::new();
    let ambiguous = || ProblemDetails::from_code("aifina.validation.invalid_payload", "duplicate");
    h.append("Idempotency-Key", "short".parse().unwrap());
    h.append("idempotency-key", "abcdefghijklmnop".parse().unwrap());
    assert_eq!(
        unique_key(&h, ambiguous).unwrap_err().code,
        "aifina.idempotency.key_missing"
    );
    assert_eq!(key_or_receipt(&h), "short");
    h.insert("idempotency-key", "abcdefghijklmnop".parse().unwrap());
    assert_eq!(unique_key(&h, ambiguous).unwrap(), "abcdefghijklmnop");
    h.append("Idempotency-Key", "abcdefghijklmnop".parse().unwrap());
    assert_eq!(unique_key(&h, ambiguous).unwrap_err(), ambiguous());
    assert_eq!(required_key(&h).unwrap_err().status, 400);
    for bad in ["123456789012345", "12345678901234 6", &"x".repeat(129)] {
        assert!(validate_idempotency_key(Some(bad)).is_err());
    }
    for n in [16, 128] {
        assert!(validate_idempotency_key(Some(&"x".repeat(n))).is_ok());
    }
}

// -----------------------------------------------------------------------------
// G13b adapter for the G13a `v2-command-identity` (`2.0.0`) contract.
//
// `aifina/Cargo.toml` remains pinned to `erp-sdk` `4f8a044b08d4`, which predates
// G13a (`304bdb26952194c94d195bbbb76036e742b81ed8`). Keeping this crate-private
// adapter inside `fingerprint.rs` avoids altering `Cargo.toml` or adjacent public
// contracts while preserving exact wire/SHA-256 parity with G13a until the next
// `erp-sdk` pin bump replaces it with a direct re-export.
//
// Intentional product difference: AiFina's `validate_idempotency_key` enforces
// `16..=128` printable non-whitespace ASCII bytes (stricter than `axioma-api`'s
// `1..=128`).
// -----------------------------------------------------------------------------

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "G13a v2 adapter is staged inside fingerprint.rs; middleware wiring is outside G13b locked write set"
    )
)]
pub(crate) const IDEMPOTENCY_CONTRACT_VERSION: &str = "2.0.0";
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "G13a v2 adapter is staged inside fingerprint.rs; middleware wiring is outside G13b locked write set"
    )
)]
pub(crate) const IDEMPOTENCY_V1_CONTRACT_ID: &str = "v1-legacy-tuple";
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "G13a v2 adapter is staged inside fingerprint.rs; middleware wiring is outside G13b locked write set"
    )
)]
pub(crate) const IDEMPOTENCY_V2_CONTRACT_ID: &str = "v2-command-identity";
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "G13a v2 adapter is staged inside fingerprint.rs; middleware wiring is outside G13b locked write set"
    )
)]
pub(crate) const MAX_IDENTITY_TOKEN_BYTES: usize = 128;

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "G13a v2 adapter is staged inside fingerprint.rs; middleware wiring is outside G13b locked write set"
    )
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) enum IdempotencyContractVersion {
    #[serde(rename = "v1-legacy-tuple")]
    V1LegacyTuple,
    #[serde(rename = "v2-command-identity")]
    V2CommandIdentity,
}

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "G13a v2 adapter is staged inside fingerprint.rs; middleware wiring is outside G13b locked write set"
    )
)]
impl IdempotencyContractVersion {
    #[must_use]
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::V1LegacyTuple => IDEMPOTENCY_V1_CONTRACT_ID,
            Self::V2CommandIdentity => IDEMPOTENCY_V2_CONTRACT_ID,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct IdempotencyScope {
    pub(crate) client_id: String,
    pub(crate) org_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) venue_id: Option<String>,
    pub(crate) actor_id: String,
}

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "G13a v2 adapter is staged inside fingerprint.rs; middleware wiring is outside G13b locked write set"
    )
)]
impl IdempotencyScope {
    pub(crate) fn validate(&self) -> Result<(), ProblemDetails> {
        validate_identity_token("scope.clientId", &self.client_id)?;
        validate_identity_token("scope.orgId", &self.org_id)?;
        if let Some(venue) = &self.venue_id {
            validate_identity_token("scope.venueId", venue)?;
        }
        validate_identity_token("scope.actorId", &self.actor_id)?;
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CommandTarget {
    pub(crate) kind: String,
    pub(crate) id: String,
}

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "G13a v2 adapter is staged inside fingerprint.rs; middleware wiring is outside G13b locked write set"
    )
)]
impl CommandTarget {
    pub(crate) fn validate(&self) -> Result<(), ProblemDetails> {
        validate_identity_token("target.kind", &self.kind)?;
        validate_identity_token("target.id", &self.id)?;
        if self.id.contains(['{', '}', '<', '>']) || self.id.starts_with(':') {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "target.id must be a concrete entity identifier, not a route template placeholder",
            )
            .with_status(400)
            .with_hint("Resolve the path parameter to a concrete prefixed ULID before hashing."));
        }
        Ok(())
    }
}

/// Extracts and validates the concrete [`CommandTarget`] from legacy route path parameters,
/// discarding unrelated transport/disclosure entries present in `RequestTupleFingerprint.r`.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "G13a v2 adapter is staged inside fingerprint.rs; middleware wiring is outside G13b locked write set"
    )
)]
pub(crate) fn target_from_route_params(
    kind: &str,
    id_param: &str,
    route_params: &BTreeMap<String, String>,
) -> Result<CommandTarget, ProblemDetails> {
    let id = route_params.get(id_param).ok_or_else(|| {
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            format!("missing concrete target route parameter `{id_param}`"),
        )
        .with_status(400)
        .with_hint("Supply the resolved target identifier before computing v2 command identity.")
    })?;
    let target = CommandTarget {
        kind: kind.to_owned(),
        id: id.clone(),
    };
    target.validate()?;
    Ok(target)
}

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "G13a v2 adapter is staged inside fingerprint.rs; middleware wiring is outside G13b locked write set"
    )
)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CommandIdentity {
    pub(crate) idempotency_key: String,
    pub(crate) scope: IdempotencyScope,
    pub(crate) command_key: String,
    pub(crate) command_version: String,
    pub(crate) target: CommandTarget,
    pub(crate) payload: Value,
}

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "G13a v2 adapter is staged inside fingerprint.rs; middleware wiring is outside G13b locked write set"
    )
)]
impl CommandIdentity {
    pub(crate) fn validate(&self) -> Result<(), ProblemDetails> {
        validate_idempotency_key(Some(&self.idempotency_key))?;
        self.scope.validate()?;
        validate_identity_token("commandKey", &self.command_key)?;
        validate_identity_token("commandVersion", &self.command_version)?;
        self.target.validate()?;
        Ok(())
    }
}

/// Logical binding metadata mapping a legacy transport tuple into a G13a `v2-command-identity`.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "G13a v2 adapter is staged inside fingerprint.rs; middleware wiring is outside G13b locked write set"
    )
)]
#[derive(Debug, Clone, Copy)]
pub(crate) struct TupleIdentityBinding<'a> {
    pub(crate) client_id: &'a str,
    pub(crate) venue_id: Option<&'a str>,
    pub(crate) actor_id: &'a str,
    pub(crate) command_key: &'a str,
    pub(crate) command_version: &'a str,
    pub(crate) target_kind: &'a str,
    pub(crate) target_id_param: &'a str,
}

/// Converts a legacy [`RequestTupleFingerprint`] into a transport-independent [`CommandIdentity`],
/// stripping HTTP method, route template, query string, and mutable actor role/disclosure context.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "G13a v2 adapter is staged inside fingerprint.rs; middleware wiring is outside G13b locked write set"
    )
)]
pub(crate) fn command_identity_from_tuple(
    idempotency_key: &str,
    binding: &TupleIdentityBinding<'_>,
    tuple: &RequestTupleFingerprint<'_>,
) -> Result<CommandIdentity, ProblemDetails> {
    let target = target_from_route_params(binding.target_kind, binding.target_id_param, &tuple.r)?;
    let identity = CommandIdentity {
        idempotency_key: idempotency_key.to_owned(),
        scope: IdempotencyScope {
            client_id: binding.client_id.to_owned(),
            org_id: tuple.o.to_owned(),
            venue_id: binding.venue_id.map(str::to_owned),
            actor_id: binding.actor_id.to_owned(),
        },
        command_key: binding.command_key.to_owned(),
        command_version: binding.command_version.to_owned(),
        target,
        payload: tuple.b.clone(),
    };
    identity.validate()?;
    Ok(identity)
}

#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CommandIdentityFingerprint {
    pub(crate) contract_version: String,
    pub(crate) sha256_hex: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CanonicalCommandPreimage<'a> {
    contract: &'static str,
    scope: &'a IdempotencyScope,
    command_key: &'a str,
    command_version: &'a str,
    target: &'a CommandTarget,
    payload: &'a Value,
}

#[cfg_attr(not(test), allow(dead_code))]
fn validate_identity_token(field: &str, raw: &str) -> Result<(), ProblemDetails> {
    if raw.is_empty()
        || raw.len() > MAX_IDENTITY_TOKEN_BYTES
        || raw.bytes().any(|b| b <= 0x20 || b >= 0x7f)
    {
        return Err(ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            format!(
                "{field} must be 1..={MAX_IDENTITY_TOKEN_BYTES} printable non-whitespace ASCII bytes"
            ),
        )
        .with_status(400)
        .with_hint("Provide a non-empty identifier without whitespace or control characters."));
    }
    Ok(())
}

#[cfg_attr(not(test), allow(dead_code))]
fn map_jcs_error(err: JcsError) -> ProblemDetails {
    match err {
        JcsError::UnsafeInteger(msg) => {
            ProblemDetails::from_code("aifina.validation.unsafe_integer", msg).with_status(422)
        }
        other => ProblemDetails::from_code("aifina.validation.invalid_payload", other.to_string())
            .with_status(400),
    }
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn canonical_command_identity_jcs(
    identity: &CommandIdentity,
) -> Result<String, ProblemDetails> {
    identity.validate()?;
    let preimage = CanonicalCommandPreimage {
        contract: IDEMPOTENCY_V2_CONTRACT_ID,
        scope: &identity.scope,
        command_key: &identity.command_key,
        command_version: &identity.command_version,
        target: &identity.target,
        payload: &identity.payload,
    };
    canonicalize_jcs_string(&preimage).map_err(map_jcs_error)
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn compute_command_identity_fingerprint(
    identity: &CommandIdentity,
) -> Result<CommandIdentityFingerprint, ProblemDetails> {
    identity.validate()?;
    let preimage = CanonicalCommandPreimage {
        contract: IDEMPOTENCY_V2_CONTRACT_ID,
        scope: &identity.scope,
        command_key: &identity.command_key,
        command_version: &identity.command_version,
        target: &identity.target,
        payload: &identity.payload,
    };
    let sha256_hex = jcs_sha256_hex(&preimage).map_err(map_jcs_error)?;
    Ok(CommandIdentityFingerprint {
        contract_version: IDEMPOTENCY_V2_CONTRACT_ID.to_owned(),
        sha256_hex,
    })
}

#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StoredFingerprint {
    V1LegacyTuple(String),
    V2CommandIdentity(CommandIdentityFingerprint),
}

#[cfg_attr(not(test), allow(dead_code))]
impl StoredFingerprint {
    #[must_use]
    pub(crate) const fn contract_version(&self) -> IdempotencyContractVersion {
        match self {
            Self::V1LegacyTuple(_) => IdempotencyContractVersion::V1LegacyTuple,
            Self::V2CommandIdentity(_) => IdempotencyContractVersion::V2CommandIdentity,
        }
    }

    #[must_use]
    pub(crate) fn sha256_hex(&self) -> &str {
        match self {
            Self::V1LegacyTuple(hex) => hex,
            Self::V2CommandIdentity(fp) => &fp.sha256_hex,
        }
    }
}

#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ReceiptMatchDecision {
    CompatibleMatch,
    Conflict,
    ReconciliationRequired {
        stored_version: IdempotencyContractVersion,
        incoming_version: IdempotencyContractVersion,
    },
}

#[cfg_attr(not(test), allow(dead_code))]
impl ReceiptMatchDecision {
    #[must_use]
    pub(crate) fn into_problem(self) -> Option<ProblemDetails> {
        match self {
            Self::CompatibleMatch => None,
            Self::Conflict => Some(
                ProblemDetails::from_code(
                    "aifina.idempotency.fingerprint_mismatch",
                    "Idempotency-Key reused with a different canonical target, command, scope, or payload",
                )
                .with_status(422)
                .with_hint(
                    "Keep reading the original receipt via its source channel; generate a fresh Idempotency-Key for a different command or target.",
                ),
            ),
            Self::ReconciliationRequired {
                stored_version,
                incoming_version,
            } => Some(
                ProblemDetails::from_code(
                    "aifina.conflict.revision_mismatch",
                    format!(
                        "Cannot compare stored {} receipt against incoming {} request without reconciliation",
                        stored_version.as_str(),
                        incoming_version.as_str()
                    ),
                )
                .with_status(409)
                .with_hint(
                    "Do not execute a second write; read the receipt via the original channel and reconcile with the owner.",
                ),
            ),
        }
    }
}

#[cfg_attr(not(test), allow(dead_code))]
#[must_use]
pub(crate) fn compare_receipt_identity(
    stored: &StoredFingerprint,
    incoming: &StoredFingerprint,
) -> ReceiptMatchDecision {
    let stored_version = stored.contract_version();
    let incoming_version = incoming.contract_version();
    if stored_version != incoming_version {
        return ReceiptMatchDecision::ReconciliationRequired {
            stored_version,
            incoming_version,
        };
    }
    if stored.sha256_hex() == incoming.sha256_hex() {
        ReceiptMatchDecision::CompatibleMatch
    } else {
        ReceiptMatchDecision::Conflict
    }
}

#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ReceiptAccessGrant {
    pub(crate) has_scope_access: bool,
    pub(crate) can_read_receipt: bool,
    pub(crate) can_read_document: bool,
}

#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReceiptLifecycleStatus {
    InProgress,
    Committing,
    Ambiguous,
    Completed,
}

#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReceiptStatusSummary {
    pub(crate) cmd_receipt_id: CommandReceiptId,
    pub(crate) status: ReceiptLifecycleStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) outcome_status_code: Option<u16>,
}

#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ReceiptReadView {
    FullOutcome {
        cmd_receipt_id: CommandReceiptId,
        outcome: StoredReceiptOutcome,
    },
    StatusOnly(ReceiptStatusSummary),
    HiddenNotFound,
}

#[cfg_attr(not(test), allow(dead_code))]
impl ReceiptReadView {
    #[must_use]
    pub(crate) fn not_found_problem() -> ProblemDetails {
        ProblemDetails::from_code("aifina.resource.not_found", "Resource not found")
            .with_status(404)
            .with_hint("Verify the identifier and active organization/venue access.")
    }
}

#[cfg_attr(not(test), allow(dead_code))]
#[must_use]
pub(crate) fn project_receipt_state(
    cmd_receipt_id: CommandReceiptId,
    state: &ReceiptState,
    access: ReceiptAccessGrant,
) -> ReceiptReadView {
    if !access.has_scope_access || !access.can_read_receipt {
        return ReceiptReadView::HiddenNotFound;
    }
    let (status, outcome) = match state {
        ReceiptState::InProgress { .. } => (ReceiptLifecycleStatus::InProgress, None),
        ReceiptState::Committing { .. } => (ReceiptLifecycleStatus::Committing, None),
        ReceiptState::Ambiguous { .. } => (ReceiptLifecycleStatus::Ambiguous, None),
        ReceiptState::Completed { outcome } => (ReceiptLifecycleStatus::Completed, Some(outcome)),
    };
    let outcome_status_code = outcome.map(|o| match o {
        StoredReceiptOutcome::UnaryJson { status_code, .. } => *status_code,
        StoredReceiptOutcome::StreamingArtifact(_) => 200,
    });
    if access.can_read_document
        && status == ReceiptLifecycleStatus::Completed
        && let Some(completed) = outcome
    {
        return ReceiptReadView::FullOutcome {
            cmd_receipt_id,
            outcome: completed.clone(),
        };
    }
    ReceiptReadView::StatusOnly(ReceiptStatusSummary {
        cmd_receipt_id,
        status,
        outcome_status_code,
    })
}

#[cfg(test)]
mod g13b_tests {
    use super::*;

    const ORG_1: &str = "org_01J00000000000000000000001";
    const VENUE_9: &str = "ven_01J00000000000000000000009";
    const ACTOR_7: &str = "usr_01J00000000000000000000007";
    const ORDER_1: &str = "ord_01J00000000000000000000001";
    const ORDER_2: &str = "ord_01J00000000000000000000002";
    const KEY_1: &str = "k-h17-order-save-0001";
    const KEY_2: &str = "k-h17-order-save-0002";
    const CMD_KEY: &str = "ent.order.save";
    const CMD_VER: &str = "1.0.0";

    fn route_params_with_order(order_id: &str, role: &str) -> BTreeMap<String, String> {
        BTreeMap::from([
            ("orderId".to_owned(), order_id.to_owned()),
            ("role".to_owned(), role.to_owned()),
            ("sensitive".to_owned(), "false".to_owned()),
        ])
    }

    fn order_binding() -> TupleIdentityBinding<'static> {
        TupleIdentityBinding {
            client_id: "cli_web",
            venue_id: Some(VENUE_9),
            actor_id: ACTOR_7,
            command_key: CMD_KEY,
            command_version: CMD_VER,
            target_kind: "order",
            target_id_param: "orderId",
        }
    }

    #[test]
    fn target_conversion_validates_concrete_id_and_rejects_templates() {
        let ok = target_from_route_params(
            "order",
            "orderId",
            &route_params_with_order(ORDER_1, "cashier"),
        );
        assert_eq!(
            ok,
            Ok(CommandTarget {
                kind: "order".to_owned(),
                id: ORDER_1.to_owned(),
            })
        );

        let missing = target_from_route_params("order", "orderId", &BTreeMap::new());
        assert_eq!(missing.err().map(|p| p.status), Some(400));

        for bad_id in [
            "",
            "{orderId}",
            ":orderId",
            "<orderId>",
            "ord 1",
            "ord\x1fsecret",
            &"o".repeat(129),
        ] {
            let err = target_from_route_params(
                "order",
                "orderId",
                &route_params_with_order(bad_id, "cashier"),
            )
            .err();
            assert!(err.is_some(), "expected rejection for target id {bad_id:?}");
            if let Some(prob) = err {
                assert_eq!(prob.status, 400);
                assert!(!prob.detail.contains("secret"));
            }
        }
    }

    #[test]
    fn two_routes_with_same_command_and_target_match_g13a_vectors() -> Result<(), ProblemDetails> {
        let body_a = serde_json::json!({
            "expectedRevision": 7,
            "lines": [{"itemId": "sku_1", "quantity": "125000000000"}]
        });
        let body_b = serde_json::json!({
            "lines": [{"quantity": "125000000000", "itemId": "sku_1"}],
            "expectedRevision": 7
        });

        let tuple_route_a = RequestTupleFingerprint {
            b: &body_a,
            m: "PUT",
            o: ORG_1,
            p: "/api/v1/orders/{orderId}/save",
            q: canonicalize_query_map(Some("b=2&a=1")),
            r: route_params_with_order(ORDER_1, "cashier"),
        };
        let tuple_route_b = RequestTupleFingerprint {
            b: &body_b,
            m: "POST",
            o: ORG_1,
            p: "/api/v2/metadata/commands/ent.order.save",
            q: canonicalize_query_map(Some("a=1&b=2")),
            r: route_params_with_order(ORDER_1, "manager"),
        };

        // Legacy v1 fingerprint differs across routes/methods/roles.
        let v1_a = compute_request_fingerprint(&tuple_route_a)?;
        let v1_b = compute_request_fingerprint(&tuple_route_b)?;
        assert_ne!(v1_a, v1_b);

        assert_eq!(IDEMPOTENCY_CONTRACT_VERSION, "2.0.0");
        let binding = order_binding();
        let id_a = command_identity_from_tuple(KEY_1, &binding, &tuple_route_a)?;
        let id_b = command_identity_from_tuple(KEY_1, &binding, &tuple_route_b)?;

        let jcs_a = canonical_command_identity_jcs(&id_a)?;
        let jcs_b = canonical_command_identity_jcs(&id_b)?;
        assert_eq!(jcs_a, jcs_b);
        assert!(jcs_a.contains("\"contract\":\"v2-command-identity\""));
        assert!(!jcs_a.contains("orderId"));
        assert!(!jcs_a.contains("route"));
        assert!(!jcs_a.contains("method"));
        assert!(!jcs_a.contains("role"));
        assert!(!jcs_a.contains(KEY_1));

        let fp_a = compute_command_identity_fingerprint(&id_a)?;
        let fp_b = compute_command_identity_fingerprint(&id_b)?;
        assert_eq!(fp_a, fp_b);
        assert_eq!(
            fp_a.sha256_hex, "1022205d7a044dea4f34806f97823c7fac977679f3527e44c85ee4d608e52b36",
            "must match G13a independent RFC 8785 JCS SHA-256 vector for order 1"
        );

        let tuple_other_target = RequestTupleFingerprint {
            b: &body_a,
            m: "POST",
            o: ORG_1,
            p: "/api/v2/metadata/commands/ent.order.save",
            q: BTreeMap::new(),
            r: route_params_with_order(ORDER_2, "manager"),
        };
        let id_other = command_identity_from_tuple(KEY_1, &binding, &tuple_other_target)?;
        let fp_other = compute_command_identity_fingerprint(&id_other)?;
        assert_eq!(
            fp_other.sha256_hex, "6770d85025166cb8ed161742149f2cbfaab767b0c0097504f3b39f030adca7bf",
            "must match G13a independent RFC 8785 JCS SHA-256 vector for order 2"
        );

        // Verify legacy v1 vector compatibility against G13a's saved reader hash.
        let v1_g13a_body = serde_json::json!({
            "expectedRevision": 7,
            "totalMinor": "10000",
            "currency": "RUB"
        });
        let v1_g13a_hash = jcs_sha256_hex(&serde_json::json!({
            "b": v1_g13a_body,
            "m": "POST",
            "o": ORG_1,
            "p": "/api/v1/metadata/commands/ent.order.save",
            "q": BTreeMap::<String, Vec<String>>::new(),
            "r": "cashier",
        }))
        .map_err(map_jcs_error)?;
        assert_eq!(
            v1_g13a_hash, "9cb77e924cc95311fe32cb8079a60ac6830618d903643bd1795e3365c60d2d85",
            "must match G13a legacy v1 reader SHA-256 vector"
        );
        Ok(())
    }

    #[test]
    fn h17_coordinator_replay_target_conflict_cross_version_and_revocation()
    -> Result<(), ProblemDetails> {
        let coordinator = IdempotencyCoordinator::new();
        let mut effect_count = 0usize;

        let body_1 = serde_json::json!({
            "expectedRevision": 7,
            "totalMinor": "10000",
            "currency": "RUB"
        });
        let body_1_reordered = serde_json::json!({
            "currency": "RUB",
            "totalMinor": "10000",
            "expectedRevision": 7
        });

        let route_1_tuple = RequestTupleFingerprint {
            b: &body_1,
            m: "PUT",
            o: ORG_1,
            p: "/api/v1/orders/{orderId}/save",
            q: canonicalize_query_map(Some("channel=web")),
            r: route_params_with_order(ORDER_1, "cashier"),
        };
        let binding = order_binding();
        let route_1_id = command_identity_from_tuple(KEY_1, &binding, &route_1_tuple)?;
        let fp_1 = compute_command_identity_fingerprint(&route_1_id)?;

        // Step 1: initial write commits receipt + 1 effect; response lost on wire.
        assert!(matches!(
            coordinator.probe_replay(ORG_1, CMD_KEY, KEY_1, &fp_1.sha256_hex)?,
            ReplayProbeResult::MissOrInProgress
        ));
        let claim = coordinator.claim_lease(ORG_1, CMD_KEY, KEY_1, &fp_1.sha256_hex, 100, 30)?;
        coordinator.begin_commit_cas(ORG_1, CMD_KEY, KEY_1, &claim.lease_token)?;
        let stored_outcome = StoredReceiptOutcome::UnaryJson {
            status_code: 200,
            cached_response_jcs: r#"{"id":"ord_01J00000000000000000000001","revision":8}"#
                .to_owned(),
        };
        let receipt_id = coordinator.commit_cas(
            ORG_1,
            CMD_KEY,
            KEY_1,
            &claim.lease_token,
            stored_outcome.clone(),
        )?;
        effect_count += 1;

        // Step 2: retry via second route (different HTTP method, template, query, key order, role).
        let route_2_tuple = RequestTupleFingerprint {
            b: &body_1_reordered,
            m: "PATCH",
            o: ORG_1,
            p: "/api/v2/metadata/commands/ent.order.save",
            q: canonicalize_query_map(Some("channel=mcp&retry=1")),
            r: route_params_with_order(ORDER_1, "manager"),
        };
        let route_2_id = command_identity_from_tuple(KEY_1, &binding, &route_2_tuple)?;
        let fp_2 = compute_command_identity_fingerprint(&route_2_id)?;
        assert_eq!(
            compare_receipt_identity(
                &StoredFingerprint::V2CommandIdentity(fp_1.clone()),
                &StoredFingerprint::V2CommandIdentity(fp_2.clone()),
            ),
            ReceiptMatchDecision::CompatibleMatch
        );
        match coordinator.probe_replay(ORG_1, CMD_KEY, KEY_1, &fp_2.sha256_hex)? {
            ReplayProbeResult::CompletedReplay {
                cmd_receipt_id,
                outcome,
            } => {
                assert_eq!(cmd_receipt_id, receipt_id);
                assert_eq!(outcome, stored_outcome);
            }
            other => {
                return Err(ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    format!("expected CompletedReplay, got {other:?}"),
                ));
            }
        }
        assert_eq!(effect_count, 1);

        // Step 3: target substitution with the same key -> explicit 422 conflict, 1 effect.
        let other_target_tuple = RequestTupleFingerprint {
            b: &body_1,
            m: "PATCH",
            o: ORG_1,
            p: "/api/v2/metadata/commands/ent.order.save",
            q: BTreeMap::new(),
            r: route_params_with_order(ORDER_2, "manager"),
        };
        let other_target_id = command_identity_from_tuple(KEY_1, &binding, &other_target_tuple)?;
        let fp_other = compute_command_identity_fingerprint(&other_target_id)?;
        assert!(matches!(
            coordinator.probe_replay(ORG_1, CMD_KEY, KEY_1, &fp_other.sha256_hex)?,
            ReplayProbeResult::FingerprintMismatch
        ));
        let claim_err = coordinator
            .claim_lease(ORG_1, CMD_KEY, KEY_1, &fp_other.sha256_hex, 101, 30)
            .err()
            .ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    "target substitution must fail claim_lease",
                )
            })?;
        assert_eq!(claim_err.status, 422);
        assert_eq!(claim_err.code, "aifina.idempotency.fingerprint_mismatch");
        assert!(!claim_err.retryable);
        let decision_conflict = compare_receipt_identity(
            &StoredFingerprint::V2CommandIdentity(fp_1.clone()),
            &StoredFingerprint::V2CommandIdentity(fp_other.clone()),
        );
        assert_eq!(decision_conflict, ReceiptMatchDecision::Conflict);
        let conflict_prob = decision_conflict.into_problem().ok_or_else(|| {
            ProblemDetails::from_code("aifina.validation.invalid_payload", "expected conflict")
        })?;
        assert_eq!(conflict_prob.status, 422);
        assert_eq!(
            conflict_prob.code,
            "aifina.idempotency.fingerprint_mismatch"
        );
        assert!(!conflict_prob.retryable);
        assert_eq!(effect_count, 1);

        // Original receipt remains intact and readable on the original channel after conflict.
        let stored_state = coordinator
            .inspect_state(ORG_1, CMD_KEY, KEY_1)
            .ok_or_else(|| {
                ProblemDetails::from_code("aifina.resource.not_found", "stored receipt missing")
            })?;
        assert_eq!(
            project_receipt_state(
                receipt_id.clone(),
                &stored_state,
                ReceiptAccessGrant {
                    has_scope_access: true,
                    can_read_receipt: true,
                    can_read_document: true,
                },
            ),
            ReceiptReadView::FullOutcome {
                cmd_receipt_id: receipt_id.clone(),
                outcome: stored_outcome,
            }
        );

        // Step 4: revoke document read (receipt + scope kept) -> StatusOnly, no body or target ID.
        let status_view = project_receipt_state(
            receipt_id.clone(),
            &stored_state,
            ReceiptAccessGrant {
                has_scope_access: true,
                can_read_receipt: true,
                can_read_document: false,
            },
        );
        let ReceiptReadView::StatusOnly(summary) = status_view else {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "expected StatusOnly when document read is revoked",
            ));
        };
        assert_eq!(summary.cmd_receipt_id, receipt_id);
        assert_eq!(summary.status, ReceiptLifecycleStatus::Completed);
        assert_eq!(summary.outcome_status_code, Some(200));
        let summary_json = serde_json::to_string(&summary).map_err(|e| {
            ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
        })?;
        assert!(!summary_json.contains(ORDER_1));
        assert!(!summary_json.contains("cachedResponseJcs"));

        // Streaming artifact refs are also hidden when document read is revoked.
        let streaming_state = ReceiptState::Completed {
            outcome: StoredReceiptOutcome::StreamingArtifact(StreamingArtifactDescriptor {
                blob_ref: CustodyBlobRef(format!("vault://sha256/{}", "a".repeat(64))),
                continuation: Vec::new(),
                sha256: "a".repeat(64),
                content_length: 4096,
                content_type: "application/pdf".to_owned(),
                pinned_watermark: "lsn:0/10".to_owned(),
            }),
        };
        let ReceiptReadView::StatusOnly(stream_summary) = project_receipt_state(
            receipt_id.clone(),
            &streaming_state,
            ReceiptAccessGrant {
                has_scope_access: true,
                can_read_receipt: true,
                can_read_document: false,
            },
        ) else {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "expected StatusOnly for streaming artifact without document read",
            ));
        };
        let stream_json = serde_json::to_string(&stream_summary).map_err(|e| {
            ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
        })?;
        assert!(!stream_json.contains("vault://"));
        assert!(!stream_json.contains("blobRef"));

        // Step 5: revoke venue/scope access or separate receipt right -> hidden (404).
        for grant in [
            ReceiptAccessGrant {
                has_scope_access: false,
                can_read_receipt: true,
                can_read_document: true,
            },
            ReceiptAccessGrant {
                has_scope_access: true,
                can_read_receipt: false,
                can_read_document: true,
            },
        ] {
            assert_eq!(
                project_receipt_state(receipt_id.clone(), &stored_state, grant),
                ReceiptReadView::HiddenNotFound
            );
        }
        let not_found = ReceiptReadView::not_found_problem();
        assert_eq!(not_found.status, 404);
        assert_eq!(not_found.code, "aifina.resource.not_found");

        // Non-completed states expose status only even with full rights.
        for non_done in [
            ReceiptState::InProgress {
                lease_token: "t1".to_owned(),
                lease_until_epoch_secs: 200,
            },
            ReceiptState::Committing {
                lease_token: "t1".to_owned(),
            },
            ReceiptState::Ambiguous {
                lease_token: "t1".to_owned(),
            },
        ] {
            let view = project_receipt_state(
                receipt_id.clone(),
                &non_done,
                ReceiptAccessGrant {
                    has_scope_access: true,
                    can_read_receipt: true,
                    can_read_document: true,
                },
            );
            assert!(matches!(
                view,
                ReceiptReadView::StatusOnly(ReceiptStatusSummary {
                    outcome_status_code: None,
                    ..
                })
            ));
        }

        // Step 6: cross-version pair (v1, v2) / (v2, v1) requires reconciliation (409); (v1, v1) matches.
        let v1_fp = StoredFingerprint::V1LegacyTuple(compute_request_fingerprint(&route_1_tuple)?);
        let v2_fp = StoredFingerprint::V2CommandIdentity(fp_1);
        assert_eq!(
            compare_receipt_identity(&v1_fp, &v1_fp),
            ReceiptMatchDecision::CompatibleMatch
        );
        for (stored, incoming, expected_stored, expected_incoming) in [
            (
                &v1_fp,
                &v2_fp,
                IdempotencyContractVersion::V1LegacyTuple,
                IdempotencyContractVersion::V2CommandIdentity,
            ),
            (
                &v2_fp,
                &v1_fp,
                IdempotencyContractVersion::V2CommandIdentity,
                IdempotencyContractVersion::V1LegacyTuple,
            ),
        ] {
            let decision = compare_receipt_identity(stored, incoming);
            assert_eq!(
                decision,
                ReceiptMatchDecision::ReconciliationRequired {
                    stored_version: expected_stored,
                    incoming_version: expected_incoming,
                }
            );
            let prob = decision.into_problem().ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    "expected reconciliation problem",
                )
            })?;
            assert_eq!(prob.status, 409);
            assert_eq!(prob.code, "aifina.conflict.revision_mismatch");
            assert!(!prob.retryable);
        }
        assert_eq!(effect_count, 1);

        // Fresh key for target 2 applies effect #2.
        assert!(matches!(
            coordinator.probe_replay(ORG_1, CMD_KEY, KEY_2, &fp_other.sha256_hex)?,
            ReplayProbeResult::MissOrInProgress
        ));
        let claim_2 =
            coordinator.claim_lease(ORG_1, CMD_KEY, KEY_2, &fp_other.sha256_hex, 102, 30)?;
        coordinator.begin_commit_cas(ORG_1, CMD_KEY, KEY_2, &claim_2.lease_token)?;
        let receipt_2 = coordinator.commit_cas(
            ORG_1,
            CMD_KEY,
            KEY_2,
            &claim_2.lease_token,
            StoredReceiptOutcome::UnaryJson {
                status_code: 200,
                cached_response_jcs: r#"{"id":"ord_01J00000000000000000000002","revision":8}"#
                    .to_owned(),
            },
        )?;
        effect_count += 1;
        assert_ne!(receipt_id, receipt_2);
        assert_eq!(effect_count, 2);
        Ok(())
    }

    #[test]
    fn v2_validation_enforces_aifina_key_bounds_and_unsafe_integers() {
        let base = |key: &str, payload: Value| CommandIdentity {
            idempotency_key: key.to_owned(),
            scope: IdempotencyScope {
                client_id: "cli_web".to_owned(),
                org_id: ORG_1.to_owned(),
                venue_id: None,
                actor_id: ACTOR_7.to_owned(),
            },
            command_key: CMD_KEY.to_owned(),
            command_version: CMD_VER.to_owned(),
            target: CommandTarget {
                kind: "order".to_owned(),
                id: ORDER_1.to_owned(),
            },
            payload,
        };

        let short_err =
            compute_command_identity_fingerprint(&base(&"k".repeat(15), Value::Null)).err();
        assert_eq!(
            short_err.map(|p| p.code),
            Some("aifina.idempotency.key_missing".to_owned())
        );
        assert!(
            compute_command_identity_fingerprint(&base(
                &"k".repeat(16),
                serde_json::json!({"n": 9_007_199_254_740_991_i64})
            ))
            .is_ok()
        );
        assert!(compute_command_identity_fingerprint(&base(&"k".repeat(128), Value::Null)).is_ok());
        assert!(
            compute_command_identity_fingerprint(&base(&"k".repeat(129), Value::Null)).is_err()
        );

        let unsafe_err = compute_command_identity_fingerprint(&base(
            KEY_1,
            serde_json::json!({"n": 9_007_199_254_740_992_i64}),
        ))
        .err();
        assert_eq!(
            unsafe_err.as_ref().map(|p| (p.status, p.code.as_str())),
            Some((422, "aifina.validation.unsafe_integer"))
        );
    }
}
