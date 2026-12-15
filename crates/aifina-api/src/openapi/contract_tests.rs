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
    assert!(
        schemes.contains("bearerAuth")
            && schemes.contains("bffSessionCookie")
            && schemes.contains("bffCsrfToken")
            && schemes.contains("wireSignature")
    );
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
        serde_json::json!([
            {"bearerAuth": []},
            {"bffSessionCookie": [], "bffCsrfToken": []},
            {"siblingToken": []}
        ])
    );
}
