//! Recursive `Boundary-Free Payload Law` validator (`P2.4 §3.1`) and typed ABAC predicate
//! evaluator (`condition_axf`, `Access 01 §6.3`).

use aifina_core::{ProblemDetails, ProblemViolation};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Boundary keys strictly forbidden in client JSON payloads and query parameters.
pub const FORBIDDEN_BOUNDARY_KEYS: [&str; 14] = [
    "org_id",
    "orgId",
    "tenant_id",
    "tenantId",
    "actor_id",
    "actorId",
    "company_id",
    "companyId",
    "placement_epoch",
    "placementEpoch",
    "policy_epoch",
    "policyEpoch",
    "on_behalf_of",
    "onBehalfOf",
];

// Exact whole-key matching preserves legitimate accounting fields such as cost_account.
static FORBIDDEN_CONTEXT_ARG_RE: std::sync::LazyLock<Result<regex::Regex, regex::Error>> =
    std::sync::LazyLock::new(|| {
        regex::Regex::new(&format!(
            r"(?i-u)\A(?:{})\z",
            FORBIDDEN_BOUNDARY_KEYS.join("|")
        ))
    });

/// Recursive `Boundary-Free Payload Law` validator (`P2.4 §3.1`).
pub struct BoundaryFreePayloadValidator;

impl BoundaryFreePayloadValidator {
    /// True for a server-owned authority or delegation argument.
    pub fn is_context_arg(key: &str) -> bool {
        FORBIDDEN_CONTEXT_ARG_RE
            .as_ref()
            .map_or(true, |pattern| pattern.is_match(key))
    }

    /// Returns `true` for the named ecosystem/switch seam exceptions.
    #[must_use]
    pub fn is_exempt_route(method: &str, path: &str) -> bool {
        (method == "POST" && path == "/api/v1/org/switch")
            || path.starts_with("/api/v1/partner/")
            || path.starts_with("/api/v1/seams/")
    }

    /// Recursively checks JSON objects and arrays at arbitrary nesting depth.
    pub fn validate_json(value: &Value, path_prefix: &str) -> Result<(), ProblemDetails> {
        match value {
            Value::Object(map) => {
                for (k, v) in map {
                    let full_path = if path_prefix.is_empty() {
                        k.clone()
                    } else {
                        format!("{path_prefix}.{k}")
                    };
                    if Self::is_context_arg(k) {
                        return Err(ProblemDetails::from_code(
                            "aifina.validation.boundary_arg_forbidden",
                            format!(
                                "forbidden boundary context field `{full_path}` in client payload"
                            ),
                        )
                        .with_violations(vec![ProblemViolation {
                            field: full_path,
                            code: "boundary_arg_forbidden".to_owned(),
                            message:
                                "tenant/org/actor/epoch context must never be supplied in client payload"
                                    .to_owned(),
                        }]));
                    }
                    Self::validate_json(v, &full_path)?;
                }
                Ok(())
            }
            Value::Array(items) => {
                for (idx, item) in items.iter().enumerate() {
                    let elem_path = format!("{path_prefix}[{idx}]");
                    Self::validate_json(item, &elem_path)?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// Checks URL query parameters for forbidden boundary keys after strict percent-decoding
    /// (preventing `%5F` / hex-encoded key bypasses and bracket/dot nested key bypasses).
    pub fn validate_query(raw_query: Option<&str>) -> Result<(), ProblemDetails> {
        let Some(q) = raw_query else {
            return Ok(());
        };
        for pair in q.split('&') {
            if pair.is_empty() {
                continue;
            }
            let raw_key = pair.split('=').next().unwrap_or("");
            if Self::is_forbidden_query_key(raw_key) {
                return Err(ProblemDetails::from_code(
                    "aifina.validation.boundary_arg_forbidden",
                    format!("forbidden boundary query parameter `{raw_key}`"),
                ));
            }
            let decoded_key = percent_decode_query_component(raw_key)?;
            if Self::is_forbidden_query_key(&decoded_key) {
                return Err(ProblemDetails::from_code(
                    "aifina.validation.boundary_arg_forbidden",
                    format!("forbidden boundary query parameter `{decoded_key}`"),
                ));
            }
        }
        Ok(())
    }

    fn is_forbidden_query_key(key: &str) -> bool {
        let trimmed = key.trim();
        if Self::is_context_arg(trimmed) {
            return true;
        }
        trimmed
            .split(['.', '[', ']'])
            .filter(|seg| !seg.is_empty())
            .any(Self::is_context_arg)
    }
}

fn percent_decode_query_component(raw: &str) -> Result<String, ProblemDetails> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                if i + 2 >= bytes.len() {
                    return Err(ProblemDetails::from_code(
                        "aifina.validation.invalid_payload",
                        format!("malformed percent-encoding in query key `{raw}`"),
                    ));
                }
                let hi = hex_nibble(bytes[i + 1]).ok_or_else(|| {
                    ProblemDetails::from_code(
                        "aifina.validation.invalid_payload",
                        format!("invalid percent-encoding hex in query key `{raw}`"),
                    )
                })?;
                let lo = hex_nibble(bytes[i + 2]).ok_or_else(|| {
                    ProblemDetails::from_code(
                        "aifina.validation.invalid_payload",
                        format!("invalid percent-encoding hex in query key `{raw}`"),
                    )
                })?;
                out.push((hi << 4) | lo);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).map_err(|_| {
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            format!("non-UTF-8 percent-encoded query key `{raw}`"),
        )
    })
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Typed ABAC predicate stored in `authz_role_ability.condition_axf` (`Access 01 §6.3`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AbacCondition {
    /// Always evaluates to `true`.
    Unrestricted,
    /// Monetary limit check (`amount_minor <= max_minor`). Missing limit denies unless `unlimited = true`.
    AmountLimit {
        /// Maximum permitted amount in minor units (`None` denies fail-closed unless `unlimited`).
        max_minor: Option<i64>,
        /// Explicit `'unlimited'` sentinel lifting the monetary cap.
        unlimited: bool,
    },
    /// Restricts access to `resource.direction_id in subject.direction_scope`.
    DirectionScope,
    /// Restricts access to documents authored by the subject (and optional status).
    CreatedBySubject {
        /// Optional required document status (e.g. `"DRAFT"`).
        required_status: Option<String>,
    },
    /// Restricts access to a specific ledger book (`"RSBU"`, `"MGMT"`, `"MGMT_ELIM"`).
    BookCode(String),
    /// Logical conjunction of sub-predicates.
    All(Vec<AbacCondition>),
    /// Logical disjunction of positive grant predicates.
    Any(Vec<AbacCondition>),
}

impl AbacCondition {
    /// Parses a `condition_axf` expression (`"unlimited"`, `"amount_minor <= 50000000"`, etc.).
    pub fn parse_axf(raw: &str) -> Result<Self, ProblemDetails> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Ok(Self::Unrestricted);
        }
        if trimmed == "unlimited" || trimmed == "'unlimited'" {
            return Ok(Self::AmountLimit {
                max_minor: None,
                unlimited: true,
            });
        }
        if trimmed == "amount_limit_missing" {
            return Ok(Self::AmountLimit {
                max_minor: None,
                unlimited: false,
            });
        }
        if let Some(rhs) = trimmed
            .strip_prefix("amount_minor <=")
            .or_else(|| trimmed.strip_prefix("resource.amount_minor <="))
        {
            let val: i64 = rhs.trim().parse().map_err(|e| {
                ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    format!("invalid amount_minor ABAC limit `{trimmed}`: {e}"),
                )
            })?;
            return Ok(Self::AmountLimit {
                max_minor: Some(val),
                unlimited: false,
            });
        }
        if trimmed == "direction_scope"
            || trimmed == "resource.direction_id in subject.direction_scope"
        {
            return Ok(Self::DirectionScope);
        }
        if trimmed == "created_by == subject" || trimmed == "resource.created_by == subject.id" {
            return Ok(Self::CreatedBySubject {
                required_status: None,
            });
        }
        if trimmed == "created_by == subject && status == 'DRAFT'" {
            return Ok(Self::CreatedBySubject {
                required_status: Some("DRAFT".to_owned()),
            });
        }
        if let Some(book) = trimmed
            .strip_prefix("book_code == '")
            .and_then(|s| s.strip_suffix('\''))
        {
            return Ok(Self::BookCode(book.to_owned()));
        }
        if trimmed.starts_with('{') {
            return serde_json::from_str(trimmed).map_err(|e| {
                ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    format!("invalid JSON AbacCondition: {e}"),
                )
            });
        }
        Err(ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            format!("unrecognized ABAC condition_axf expression `{trimmed}`"),
        ))
    }

    /// Evaluates this typed ABAC predicate against `ctx` with zero float arithmetic.
    #[must_use]
    pub fn evaluate(
        &self,
        subject_id: &str,
        direction_scope: &[String],
        ctx: &AbacContext,
    ) -> bool {
        match self {
            Self::Unrestricted => true,
            Self::AmountLimit {
                max_minor,
                unlimited,
            } => {
                if *unlimited {
                    return true;
                }
                let Some(limit) = max_minor else {
                    return false;
                };
                ctx.resource_amount_minor
                    .is_some_and(|amt| amt >= 0 && amt <= *limit)
            }
            Self::DirectionScope => {
                if direction_scope.iter().any(|d| d == "*") {
                    return true;
                }
                let Some(dir) = ctx.resource_direction_id.as_deref() else {
                    return false;
                };
                direction_scope.iter().any(|d| d == dir)
            }
            Self::CreatedBySubject { required_status } => {
                if ctx.resource_created_by.as_deref() != Some(subject_id) {
                    return false;
                }
                if let Some(req_st) = required_status {
                    return ctx.resource_status.as_deref() == Some(req_st.as_str());
                }
                true
            }
            Self::BookCode(expected) => {
                ctx.resource_book_code.as_deref() == Some(expected.as_str())
            }
            Self::All(items) => items
                .iter()
                .all(|c| c.evaluate(subject_id, direction_scope, ctx)),
            Self::Any(items) => items
                .iter()
                .any(|c| c.evaluate(subject_id, direction_scope, ctx)),
        }
    }
}

/// Resource attributes supplied to typed ABAC evaluation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AbacContext {
    /// Target document/payment amount in minor units.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_amount_minor: Option<i64>,
    /// Target department/CFD (`dir_...`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_direction_id: Option<String>,
    /// Document creator user ID (`usr_...`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_created_by: Option<String>,
    /// Document lifecycle status (`DRAFT`, ...).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_status: Option<String>,
    /// Accounting book (`RSBU`, `MGMT`, `MGMT_ELIM`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_book_code: Option<String>,
    /// Resource ID for `authz_resource_grant` checks (executive payroll secrets).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_id: Option<String>,
    /// Whether the target resource is marked `is_executive_secret = true`.
    #[serde(default)]
    pub is_executive_secret: bool,
}
