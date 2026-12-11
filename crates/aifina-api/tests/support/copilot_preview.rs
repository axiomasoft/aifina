//! Authenticated before/after preview shared by both database adapters.
pub(super) async fn copilot_preview(
    app: &axum::Router,
    token: &str,
    mut filters: serde_json::Value,
) -> Result<(), String> {
    use http_body_util::BodyExt;
    use serde_json::{Value, json};
    use tower::ServiceExt;
    let read = async |filters: &Value| -> Result<Value, String> {
        let mut uri =
            reqwest::Url::parse("http://localhost/api/v1/metadata/views/analytics.month_close_osv")
                .map_err(|e| e.to_string())?;
        uri.query_pairs_mut().append_pair(
            "filters",
            &aifina_core::canonicalize_jcs_string(filters).map_err(|e| e.to_string())?,
        );
        let path = uri
            .as_str()
            .strip_prefix("http://localhost")
            .ok_or("invalid test URI")?;
        let request = axum::http::Request::get(path)
            .header("Authorization", format!("Bearer {token}"))
            .body(axum::body::Body::empty())
            .map_err(|e| e.to_string())?;
        let response = app
            .clone()
            .oneshot(request)
            .await
            .map_err(|e| e.to_string())?;
        let status = response.status();
        let body = response
            .into_body()
            .collect()
            .await
            .map_err(|e| e.to_string())?
            .to_bytes();
        let value: Value = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
        if !status.is_success() {
            return Err(format!("copilot preview {status}: {value}"));
        }
        Ok(value["data"].clone())
    };
    let currency = filters["currency"].clone();
    let before = read(&filters).await?;
    let accounts = before["rows"]
        .as_array()
        .ok_or("missing OSV")?
        .iter()
        .filter(|r| r["offBalance"] == false)
        .take(2)
        .collect::<Vec<_>>();
    let [dr, cr] = accounts.as_slice() else {
        return Err("missing two posted accounts".into());
    };
    let base: aifina_core::WireMoney =
        serde_json::from_value(dr["after"].clone()).map_err(|e| e.to_string())?;
    filters["postings"] = json!([{"debit":dr["account"],"credit":cr["account"],"amount":{"minor":"123","currency":currency}}]);
    let preview = read(&filters).await?;
    let row = preview["rows"]
        .as_array()
        .and_then(|rows| rows.iter().find(|r| r["account"] == dr["account"]))
        .ok_or("missing changed row")?;
    assert_eq!(row["before"], dr["after"]);
    assert_eq!(
        row["after"],
        json!({"minor":(base.minor+123).to_string(),"currency":currency})
    );
    filters.as_object_mut().ok_or("filters")?.remove("postings");
    assert_eq!(read(&filters).await?, before);
    Ok(())
}
