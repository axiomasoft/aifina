//! Verify pre-transport rejection, exact revision boundaries and durable quarantine.
use aifina_cloud_mcp::{ChunkRedactor, OutboundGate, Revision, Search, catalog, router};
use aifina_core::{BusinessDate, ProblemDetails, canonicalize_jcs_bytes};
use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tower::ServiceExt;
#[tokio::test]
async fn knowledge_boundary() -> Result<(), Box<dyn std::error::Error>> {
    let day = BusinessDate::parse;
    let mut request = Search {
        query: "tax".into(),
        as_of: day("2026-03-01")?,
        known_at: day("2026-04-01")?,
    };
    let key = SigningKey::from_bytes(&[9; 32]);
    let signature = key.sign(&Sha256::digest(canonicalize_jcs_bytes(&catalog())?));
    let gate = OutboundGate::new(key.verifying_key());
    let sends = std::cell::Cell::new(0);
    let send = async |body: Vec<u8>| {
        sends.set(sends.get() + 1);
        Ok::<_, ProblemDetails>(body)
    };
    for raw in [
        "1234567890",
        "Иванов Иван Иванович",
        "john smith",
        "40817810099910004312",
        "tax 125.00 USD",
        "tax １２\u{200b}５",
        "налог ١٥",
    ] {
        request.query = raw.into();
        let e = gate
            .search(&catalog(), &signature, &request, send)
            .await
            .unwrap_err();
        assert_eq!((e.status, e.code.as_str()), (403, "OUTBOUND_PII_BLOCKED"));
    }
    assert_eq!(sends.get(), 0);
    request.query = "tax".into();
    let app = router(vec![
        Revision {
            text: "tax expired".into(),
            valid_from: day("2025-01-01")?,
            valid_to: Some(day("2026-03-01")?),
            recorded_from: day("2025-01-01")?,
            recorded_to: None,
        },
        Revision {
            text: "tax effective".into(),
            valid_from: day("2026-03-01")?,
            valid_to: None,
            recorded_from: day("2026-04-01")?,
            recorded_to: None,
        },
        Revision {
            text: "tax retracted".into(),
            valid_from: day("2026-03-01")?,
            valid_to: None,
            recorded_from: day("2026-03-01")?,
            recorded_to: Some(day("2026-04-01")?),
        },
        Revision {
            text: "tax future".into(),
            valid_from: day("2026-03-01")?,
            valid_to: None,
            recorded_from: day("2026-04-02")?,
            recorded_to: None,
        },
    ]);
    let body = gate.search(&catalog(), &signature, &request, send).await?;
    let response = app
        .oneshot(Request::post("/mcp/v1").body(Body::from(body))?)
        .await?;
    assert_eq!(response.status(), 200);
    let v: Value = serde_json::from_slice(&to_bytes(response.into_body(), 4096).await?)?;
    assert_eq!(
        v["result"],
        json!({"content":[{"type":"text","text":"tax effective"}],"isError":false})
    );
    let mut drift = serde_json::to_value(catalog())?;
    drift["tools"][0]["name"] = json!("knowledge.searCh");
    for list in [drift, serde_json::to_value(catalog())?] {
        let e = gate
            .search(&list, &signature, &request, send)
            .await
            .unwrap_err();
        assert_eq!((e.status, e.code.as_str()), (403, "SECURITY_QUARANTINE"));
    }
    assert_eq!(sends.get(), 1);
    let other = SigningKey::from_bytes(&[8; 32]);
    let e = OutboundGate::new(other.verifying_key())
        .search(&catalog(), &signature, &request, send)
        .await
        .unwrap_err();
    assert_eq!(e.code, "SECURITY_QUARANTINE");
    assert_eq!(sends.get(), 1);
    Ok(())
}

#[test]
fn signed_catalog_lists_three_readonly_tools() -> Result<(), Box<dyn std::error::Error>> {
    let val = serde_json::to_value(catalog())?;
    let tools = val["tools"].as_array().ok_or("tools array")?;
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert_eq!(
        names,
        vec!["knowledge.search", "knowledge.get", "knowledge.cite"]
    );
    for t in tools {
        assert_eq!(t["annotations"]["readOnlyHint"], json!(true));
        assert_eq!(t["inputSchema"]["additionalProperties"], json!(false));
    }
    Ok(())
}

#[test]
fn chunk_redactor_prevents_boundary_pii_leak() {
    let mut redactor = ChunkRedactor::new(32);
    let mut out = String::new();
    out.push_str(&redactor.push("account 4081781009"));
    out.push_str(&redactor.push("9910004312 tax rules apply"));
    out.push_str(&redactor.finish());
    assert!(!out.contains("40817810099910004312"));
    assert!(out.contains("<PII_0>"));
    assert_eq!(
        redactor.restore(&out),
        "account 40817810099910004312 tax rules apply"
    );
}

#[tokio::test]
async fn provider_change_blocks_outbound_and_search_is_fast()
-> Result<(), Box<dyn std::error::Error>> {
    let day = BusinessDate::parse;
    let request = Search {
        query: "tax".into(),
        as_of: day("2026-03-01")?,
        known_at: day("2026-04-01")?,
    };
    let key = SigningKey::from_bytes(&[7; 32]);
    let signature = key.sign(&Sha256::digest(canonicalize_jcs_bytes(&catalog())?));
    let gate = OutboundGate::with_provider(key.verifying_key(), "provider-a");
    let sends = std::cell::Cell::new(0);
    let send = async |body: Vec<u8>| {
        sends.set(sends.get() + 1);
        Ok::<_, ProblemDetails>(body)
    };
    let body = gate
        .search_with_provider("provider-a", &catalog(), &signature, &request, send)
        .await?;
    assert_eq!(sends.get(), 1);
    let err = gate
        .search_with_provider("provider-b", &catalog(), &signature, &request, send)
        .await
        .unwrap_err();
    assert_eq!(
        (err.status, err.code.as_str()),
        (403, "SECURITY_QUARANTINE")
    );
    assert_eq!(sends.get(), 1);
    let corpus: Vec<Revision> = (0..2000)
        .map(|i| Revision {
            text: format!("tax rule revision {i}"),
            valid_from: day("2026-01-01").expect("valid date"),
            valid_to: None,
            recorded_from: day("2026-01-01").expect("valid date"),
            recorded_to: None,
        })
        .collect();
    let app = router(corpus);
    let start = std::time::Instant::now();
    let resp = app
        .oneshot(Request::post("/mcp/v1").body(Body::from(body))?)
        .await?;
    assert_eq!(resp.status(), 200);
    let elapsed = start.elapsed();
    assert!(
        elapsed.as_millis() < 80,
        "search took {} ms (> 80 ms)",
        elapsed.as_millis()
    );
    Ok(())
}
