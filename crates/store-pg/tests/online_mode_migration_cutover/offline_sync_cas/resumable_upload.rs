use super::*;

pub(super) async fn verify_resumable_upload(
    addr: std::net::SocketAddr,
    bearer: &str,
) -> Result<(), String> {
    let mut blob = vec![0x5Au8; CAS_CHUNK_BYTES + 123];
    blob[CAS_CHUNK_BYTES + 10] = 0x7E;
    let blob_hash = blake3::hash(&blob).to_hex().to_string();
    let chunk1 = &blob[..CAS_CHUNK_BYTES];
    let chunk2 = &blob[CAS_CHUNK_BYTES..];

    let (st_init, _) = send_http_req(
        addr, Method::POST, "/api/v1/cas/uploads", bearer,
        &[("Content-Type", "application/json")],
        serde_json::to_vec(&json!({ "uploadId": "up_1", "expectedBlake3Hex": blob_hash, "totalBytes": blob.len().to_string() })).unwrap_or_default(),
    ).await?;
    assert_eq!(st_init, StatusCode::CREATED);

    // Bad chunk hash -> 422 axioma.cas.chunk_blake3_mismatch (erp-sdk v2 code)
    let (st_bad, bad_body) = send_http_req(
        addr,
        Method::PATCH,
        "/api/v1/cas/uploads/up_1",
        bearer,
        &[("Upload-Offset", "0"), ("X-Chunk-Blake3", &"00".repeat(32))],
        chunk1.to_vec(),
    )
    .await?;
    assert_eq!(st_bad, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        bad_body.get("code").and_then(|v| v.as_str()),
        Some("axioma.cas.chunk_blake3_mismatch")
    );

    let (st_c1, _) = send_http_req(
        addr,
        Method::PATCH,
        "/api/v1/cas/uploads/up_1",
        bearer,
        &[
            ("Upload-Offset", "0"),
            ("X-Chunk-Blake3", blake3::hash(chunk1).to_hex().as_str()),
        ],
        chunk1.to_vec(),
    )
    .await?;
    assert_eq!(st_c1, StatusCode::NO_CONTENT);

    let (st_head, _) = send_http_req(
        addr,
        Method::HEAD,
        "/api/v1/cas/uploads/up_1",
        bearer,
        &[],
        Vec::new(),
    )
    .await?;
    assert_eq!(st_head, StatusCode::OK);

    let (st_c2, _) = send_http_req(
        addr,
        Method::PATCH,
        "/api/v1/cas/uploads/up_1",
        bearer,
        &[
            ("Upload-Offset", &CAS_CHUNK_BYTES.to_string()),
            ("X-Chunk-Blake3", blake3::hash(chunk2).to_hex().as_str()),
        ],
        chunk2.to_vec(),
    )
    .await?;
    assert_eq!(st_c2, StatusCode::NO_CONTENT);

    let (st_rng, rng_body) = send_http_req(
        addr,
        Method::GET,
        &format!("/api/v1/cas/{blob_hash}"),
        bearer,
        &[(
            "Range",
            &format!("bytes={}-{}", CAS_CHUNK_BYTES, blob.len() - 1),
        )],
        Vec::new(),
    )
    .await?;
    assert_eq!(st_rng, StatusCode::PARTIAL_CONTENT);
    assert_eq!(rng_body.get("rawLen").and_then(|v| v.as_u64()), Some(123));

    let (st_416, _) = send_http_req(
        addr,
        Method::GET,
        &format!("/api/v1/cas/{blob_hash}"),
        bearer,
        &[("Range", "bytes=99999999-100000000")],
        Vec::new(),
    )
    .await?;
    assert_eq!(st_416, StatusCode::RANGE_NOT_SATISFIABLE);

    // 5. B10 regression: HTTP CAS path-traversal uploadId and non-BLAKE3 blob path MUST fail with 400!
    let (st_bad_up, _) = send_http_req(
        addr,
        Method::POST,
        "/api/v1/cas/uploads",
        bearer,
        &[("Content-Type", "application/json")],
        serde_json::to_vec(&json!({
            "uploadId": "../escape",
            "expectedBlake3Hex": blob_hash,
            "totalBytes": "10",
        }))
        .unwrap_or_default(),
    )
    .await?;
    assert_eq!(
        st_bad_up,
        StatusCode::BAD_REQUEST,
        "B10: traversal uploadId MUST be rejected with 400"
    );
    let (st_bad_blob, _) = send_http_req(
        addr,
        Method::GET,
        "/api/v1/cas/not-a-valid-blake3-digest",
        bearer,
        &[],
        Vec::new(),
    )
    .await?;
    assert_eq!(
        st_bad_blob,
        StatusCode::BAD_REQUEST,
        "B10: non-BLAKE3 blob digest MUST be rejected with 400"
    );

    Ok(())
}
