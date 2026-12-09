//! Public SDK discovery resources.
use axum::{Router, routing::get};
const INDEX: &str = include_str!("../../../../../docs/llms.txt");
const FULL: &str = include_str!("../../../../../docs/llms-full.txt");
const SKILL: &str = include_str!("../../../../../docs/skills/aifina-sdk/SKILL.md");
const CATALOG: &str = r#"{"linkset":[{"anchor":"/api/v1/","describedby":[{"href":"/llms.txt","type":"text/plain"},{"href":"/skills/aifina-sdk/SKILL.md","type":"text/markdown"}],"service-desc":[{"href":"/api/v1/openapi.json","type":"application/json"}],"service-meta":[{"href":"/mcp/v1","type":"application/json"}]}]}"#;
pub(crate) fn routes<S: Clone + Send + Sync + 'static>() -> Router<S> {
    Router::new()
        .route("/llms.txt", get(async || INDEX))
        .route("/llms-full.txt", get(async || FULL))
        .route(
            "/skills/aifina-sdk/SKILL.md",
            get(async || ([("content-type", "text/markdown; charset=utf-8")], SKILL)),
        )
        .route(
            "/.well-known/api-catalog",
            get(async || ([("content-type", "application/linkset+json")], CATALOG)),
        )
}
#[test]
fn hitl_discovery_links_resolve() {
    let v: serde_json::Value = serde_json::from_str(CATALOG).expect("catalog JSON");
    assert_eq!(
        v["linkset"][0]["service-desc"][0]["href"],
        "/api/v1/openapi.json"
    );
    assert!(INDEX.len() < 50000 && FULL.contains("requestState"));
}
