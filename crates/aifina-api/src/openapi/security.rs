use serde_json::{Value, json};

const SCHEME_BEARER: &str = "bearerAuth";
const SCHEME_BFF_COOKIE: &str = "bffSessionCookie";
const SCHEME_BFF_CSRF: &str = "bffCsrfToken";
const SCHEME_SIBLING: &str = "siblingToken";
const SCHEME_WIRE: &str = "wireSignature";
const SCHEME_PROXYMA: &str = "proxymaSignature";

/// Security schemes that mirror `authenticate_and_verify_persona` and the bank webhook check.
fn security_schemes() -> Value {
    json!({
        SCHEME_BEARER: {
            "type": "http",
            "scheme": "bearer",
            "description": "OIDC Ed25519 (EdDSA) Bearer at+jwt access token (`Authorization: Bearer <token>`)."
        },
        SCHEME_BFF_COOKIE: { "type": "apiKey", "in": "cookie", "name": "__Host-af_sess", "description": "Opaque Web BFF session cookie." },
        SCHEME_BFF_CSRF: { "type": "apiKey", "in": "header", "name": "X-Axioma-CSRF", "description": "CSRF header paired with Sec-Fetch-Site: same-origin and Origin." },
        SCHEME_SIBLING: {
            "type": "apiKey",
            "in": "header",
            "name": "X-Axioma-Sibling-Token",
            "description": "Federated sibling Ed25519 JWS (<= 45s TTL, single-use jti; transitional alias X-Sibling-Token accepted unless conflicting)."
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
fn security_requirements(path: &str, method: &str) -> Value {
    let by = |schemes: &[&str]| -> Value {
        Value::Object(
            schemes
                .iter()
                .map(|name| ((*name).to_owned(), json!([])))
                .collect(),
        )
    };
    if path == "/api/v1/auth/bff/session" {
        json!([by(&[SCHEME_BEARER]), by(&[SCHEME_BFF_COOKIE])])
    } else if path == "/api/v1/auth/bff/logout" {
        json!([by(&[SCHEME_BFF_COOKIE, SCHEME_BFF_CSRF])])
    } else if crate::middleware::is_public_route(path) {
        json!([])
    } else if path == crate::routes::attendance::PATH {
        json!([by(&[SCHEME_WIRE])])
    } else if path.starts_with("/api/v1/seams/sibling/") {
        json!([by(&[SCHEME_SIBLING])])
    } else if (path == crate::routes::construction::KS_PACKAGE_LOOKUP_PATH && method == "get")
        || (path == crate::routes::federated_reads::COUNTERPARTY_BALANCE_PATH && method == "post")
        || (path == crate::routes::federated_reads::RECONCILIATION_COMPARE_PATH
            && matches!(method, "get" | "post"))
        || (path == crate::routes::federated_reads::CONNECTION_STATUS_PATH && method == "get")
    {
        json!([
            by(&[SCHEME_BEARER]),
            by(&[SCHEME_BFF_COOKIE]),
            by(&[SCHEME_SIBLING])
        ])
    } else if path.starts_with("/api/v1/seams/") {
        json!([by(&[SCHEME_WIRE])])
    } else if path == crate::routes::bank_connections::WEBHOOK {
        json!([
            by(&[SCHEME_BEARER, SCHEME_PROXYMA]),
            by(&[SCHEME_SIBLING, SCHEME_PROXYMA])
        ])
    } else {
        let bff = if matches!(method, "get" | "head" | "options") {
            by(&[SCHEME_BFF_COOKIE])
        } else {
            by(&[SCHEME_BFF_COOKIE, SCHEME_BFF_CSRF])
        };
        if path.starts_with("/api/v1/ai/") {
            json!([by(&[SCHEME_BEARER]), bff])
        } else {
            json!([by(&[SCHEME_BEARER]), bff, by(&[SCHEME_SIBLING])])
        }
    }
}

/// Declares the security schemes and attaches the matching requirement to every operation.
pub(crate) fn apply_security(doc: &mut Value) {
    let Some(obj) = doc.as_object_mut() else {
        return;
    };
    if let Some(components) = obj.get_mut("components").and_then(Value::as_object_mut) {
        components.insert("securitySchemes".to_owned(), security_schemes());
    }
    let Some(paths) = obj.get_mut("paths").and_then(Value::as_object_mut) else {
        return;
    };
    let session = json!({"application/json":{"schema":{
        "type":"object","required":["sessionId","csrfToken","expiresAtEpochSeconds"],
        "properties":{"sessionId":{"type":"string"},"csrfToken":{"type":"string"},
            "expiresAtEpochSeconds":{"type":"integer","format":"int64"}}
    }}});
    paths.entry("/api/v1/auth/bff/session").or_insert_with(|| json!({"post":{
        "operationId":"bff_create_session","tags":["auth"],"x-aifina-idempotency":"unary",
        "parameters":[{"in":"header","name":"X-Aifina-Restore","description":"Required with cookie only. Never creates a session.","schema":{"type":"string","const":"1"}}],
        "responses":{
            "200":{"description":"Existing session.","content":session},
            "201":{"description":"BFF cookie set.","content":session},
            "401":{"description":"Sign in again."},"403":{"description":"Origin rejected."},
            "503":{"description":"Session registry unavailable."}
        }
    }}));
    paths.entry("/api/v1/auth/bff/logout").or_insert_with(|| json!({"post": {"operationId": "bff_logout", "tags": ["auth"], "x-aifina-idempotency": "unary", "responses": {"200": {"description": "BFF session cleared."}}}}));
    for (path, item) in paths.iter_mut() {
        let Some(item_obj) = item.as_object_mut() else {
            continue;
        };
        for method in [
            "get", "put", "post", "delete", "options", "head", "patch", "trace",
        ] {
            if let Some(op) = item_obj.get_mut(method).and_then(Value::as_object_mut) {
                op.insert("security".to_owned(), security_requirements(path, method));
            }
        }
    }
}
