use super::*;

pub(super) async fn assert_sticky_suppression(
    state: &ApiState,
    addr: SocketAddr,
    org_a: &OrgId,
) -> Result<(), String> {
    // --- M4: Direction-filtered 2-person payroll request MUST record sticky suppression BEFORE sample guard ---
    state.authz.seed_payroll_accruals(
        org_a,
        vec![
            PayrollAccrualInput {
                org_id: org_a.clone(),
                fiscal_year: 2026,
                direction_id: Some("dir_m4_pair".to_owned()),
                cost_account: "20".to_owned(),
                person_id: "pty_m4_1".to_owned(),
                gross_minor: 100_000,
                is_executive_secret: false,
            },
            PayrollAccrualInput {
                org_id: org_a.clone(),
                fiscal_year: 2026,
                direction_id: Some("dir_m4_pair".to_owned()),
                cost_account: "20".to_owned(),
                person_id: "pty_m4_2".to_owned(),
                gross_minor: 100_000,
                is_executive_secret: false,
            },
        ],
    );
    let (st_two, v_two, _) = send_http(
        addr,
        Method::POST,
        "/mcp/v1",
        &[("MCP-Protocol-Version","2026-07-28"),("Mcp-Method","tools/call"),("Mcp-Name","aifina.payroll.summary"),("Authorization", "Bearer tok_r3_owner")],
        Some(json!({
            "jsonrpc": "2.0",
            "id": 101,
            "method": "tools/call",
            "params": { "name": "aifina.payroll.summary", "arguments": { "directionId": "dir_m4_pair" } }
        })),
    )
    .await?;
    assert_eq!(
        st_two,
        StatusCode::FORBIDDEN,
        "2-person filtered summary must fail k >= 3 sample guard: {v_two}"
    );

    // 3rd person joins `dir_m4_pair` in the SAME fiscal year 2026 (equal salaries, passes dominance!).
    state
        .authz
        .with_lock(|st| {
            st.payroll_rows
                .entry(org_a.as_str().to_owned())
                .or_default()
                .push(PayrollAccrualInput {
                    org_id: org_a.clone(),
                    fiscal_year: 2026,
                    direction_id: Some("dir_m4_pair".to_owned()),
                    cost_account: "20".to_owned(),
                    person_id: "pty_m4_3".to_owned(),
                    gross_minor: 100_000,
                    is_executive_secret: false,
                });
            Ok(())
        })
        .map_err(|e| e.to_string())?;

    let (st_three, v_three, _) = send_http(
        addr,
        Method::POST,
        "/mcp/v1",
        &[("MCP-Protocol-Version","2026-07-28"),("Mcp-Method","tools/call"),("Mcp-Name","aifina.payroll.summary"),("Authorization", "Bearer tok_r3_owner")],
        Some(json!({
            "jsonrpc": "2.0",
            "id": 102,
            "method": "tools/call",
            "params": { "name": "aifina.payroll.summary", "arguments": { "directionId": "dir_m4_pair" } }
        })),
    )
    .await?;
    assert_eq!(st_three, StatusCode::OK, "unexpected: {v_three}");
    let txt = v_three["result"]["content"][0]["text"]
        .as_str()
        .ok_or("missing text")?;
    let buckets: Value = serde_json::from_str(txt).map_err(|e| e.to_string())?;
    assert_eq!(
        buckets[0]["directionId"],
        Value::Null,
        "M4: suppressed direction must stay rolled up through end of fiscal year 2026: {buckets}"
    );
    assert_eq!(buckets[0]["rolledUp"], json!(true));
    assert_eq!(buckets[0]["costAccount"], json!("26"));
    Ok(())
}
