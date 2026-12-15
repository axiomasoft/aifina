use serde_json::{Value, json};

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
    } else if path == crate::routes::attendance::PATH {
        json!([by(&[SCHEME_WIRE])])
    } else if path.starts_with("/api/v1/seams/sibling/") {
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
pub(super) fn apply_security(doc: &mut Value) {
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
