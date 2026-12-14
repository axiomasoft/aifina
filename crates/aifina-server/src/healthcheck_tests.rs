use super::*;
use axum::http::{StatusCode, header::LOCATION};
use axum::{Router, routing::get};

#[tokio::test]
async fn healthcheck_accepts_only_http_200() -> Result<(), Box<dyn std::error::Error>> {
    const EXPECT: &[(StatusCode, Option<&str>)] = &[
        (StatusCode::OK, None),
        (
            StatusCode::NO_CONTENT,
            Some("GET /healthz returned 204 No Content"),
        ),
        (StatusCode::FOUND, Some("GET /healthz returned 302 Found")),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Some("GET /healthz returned 503 Service Unavailable"),
        ),
    ];
    for &(status, error) in EXPECT {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let app = if status == StatusCode::OK {
            build_router(Arc::new(ApiState::new(
                ApiConfig::default(),
                CancellationToken::new(),
            )))
        } else {
            Router::new()
                .route(
                    "/healthz",
                    get(move || async move { (status, [(LOCATION, "/ok")]) }),
                )
                .route("/ok", get(|| async { StatusCode::OK }))
        };
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        let result = healthcheck(port).await;
        server.abort();
        assert_eq!(
            result.err().map(|e| e.to_string()).as_deref(),
            error,
            "{status}"
        );
    }
    Ok(())
}
