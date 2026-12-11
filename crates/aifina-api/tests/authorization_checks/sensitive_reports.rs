use super::*;

pub(super) async fn assert_visibility_and_audit(
    state: &ApiState,
    addr: SocketAddr,
    org_a: &OrgId,
) -> Result<(), String> {
    // --- B6 + M6: Server-derived audit sensitivity (omitting filter STILL audits!) + L0 Money wire ---
    let huge_minor: i64 = 9_007_199_254_740_993;
    state.authz.seed_journal_lines(
        org_a,
        vec![
            JournalLineRow {
                entry_id: "jrn_s1".to_owned(),
                line_id: "jln_s1".to_owned(),
                account_code: "26".to_owned(),
                direction_id: None,
                debit: Money {
                    minor: huge_minor,
                    currency: CurrencyCode::RUB,
                },
                credit: Money::zero(CurrencyCode::RUB),
                is_sensitive_entry: true,
                is_executive_secret: false,
                executive_resource_id: None,
            },
            JournalLineRow {
                entry_id: "jrn_s1".to_owned(),
                line_id: "jln_s2".to_owned(),
                account_code: "70".to_owned(),
                direction_id: None,
                debit: Money::zero(CurrencyCode::RUB),
                credit: Money {
                    minor: huge_minor,
                    currency: CurrencyCode::RUB,
                },
                is_sensitive_entry: true,
                is_executive_secret: false,
                executive_resource_id: None,
            },
        ],
    );
    let read_aud_before = state
        .authz
        .with_lock(|st| Ok(st.read_audit_log.len()))
        .map_err(|e| e.to_string())?;
    let (st_fls, v_fls, _) = send_http(
        addr,
        Method::GET,
        "/api/v1/reports/fls-ledger?sensitivity=commercial",
        &[("Authorization", "Bearer tok_own")],
        None,
    )
    .await?;
    assert_eq!(st_fls, StatusCode::OK);
    assert_eq!(
        v_fls["data"]["visibleLines"][0]["debit"]["minor"],
        json!(huge_minor.to_string())
    );
    assert_eq!(
        v_fls["data"]["visibleLines"][0]["debit"]["currency"],
        json!("RUB")
    );
    let read_aud_after = state
        .authz
        .with_lock(|st| Ok(st.read_audit_log.clone()))
        .map_err(|e| e.to_string())?;
    assert_eq!(read_aud_after.len(), read_aud_before + 1);
    assert_eq!(
        read_aud_after[read_aud_after.len() - 1]
            .sensitivity
            .as_str(),
        "pii_subject"
    );

    // --- B7 + M4 + M5: MCP payroll authz, ExternalAuditor audit, sticky FY rollup, PII scrubbing ---
    state
        .authz
        .seed_known_pii_names(org_a, vec!["Иванов Иван Петрович".to_owned()]);
    state.authz.seed_payroll_accruals(
        org_a,
        vec![
            PayrollAccrualInput {
                org_id: org_a.clone(),
                fiscal_year: 2026,
                direction_id: Some("dir_small".to_owned()),
                cost_account: "20".to_owned(),
                person_id: "pty_1".to_owned(),
                gross_minor: 100_000,
                is_executive_secret: false,
            },
            PayrollAccrualInput {
                org_id: org_a.clone(),
                fiscal_year: 2026,
                direction_id: Some("dir_small".to_owned()),
                cost_account: "20".to_owned(),
                person_id: "pty_2".to_owned(),
                gross_minor: 100_000,
                is_executive_secret: false,
            },
            PayrollAccrualInput {
                org_id: org_a.clone(),
                fiscal_year: 2026,
                direction_id: Some("dir_big".to_owned()),
                cost_account: "44".to_owned(),
                person_id: "pty_3".to_owned(),
                gross_minor: 100_000,
                is_executive_secret: false,
            },
            PayrollAccrualInput {
                org_id: org_a.clone(),
                fiscal_year: 2026,
                direction_id: Some("dir_big".to_owned()),
                cost_account: "44".to_owned(),
                person_id: "pty_4".to_owned(),
                gross_minor: 100_000,
                is_executive_secret: false,
            },
            PayrollAccrualInput {
                org_id: org_a.clone(),
                fiscal_year: 2026,
                direction_id: Some("dir_big".to_owned()),
                cost_account: "44".to_owned(),
                person_id: "pty_5".to_owned(),
                gross_minor: 100_000,
                is_executive_secret: false,
            },
        ],
    );

    // B7: warehouse_marketplace lacks `payroll.summary.read` -> tools/list hides it AND direct MCP call MUST return 403!
    let (st_wh_list, v_wh_list, _) = send_http(
        addr,
        Method::POST,
        "/mcp/v1",
        &[
            ("MCP-Protocol-Version", "2026-07-28"),
            ("Mcp-Method", "tools/list"),
            ("Mcp-Name", "-"),
            ("Authorization", "Bearer tok_pa"),
        ],
        Some(json!({ "jsonrpc": "2.0", "id": 9, "method": "tools/list", "params": {} })),
    )
    .await?;
    assert_eq!(st_wh_list, StatusCode::OK);
    assert!(v_wh_list["result"]["tools"].as_array().is_some_and(|arr| {
        arr.iter()
            .all(|t| t["name"] != json!("aifina.payroll.summary"))
    }));
    let (st_pa_mcp, v_pa_mcp, _) = send_http(
        addr,
        Method::POST,
        "/mcp/v1",
        &[
            ("MCP-Protocol-Version", "2026-07-28"),
            ("Mcp-Method", "tools/call"),
            ("Mcp-Name", "aifina.payroll.summary"),
            ("Authorization", "Bearer tok_pa"),
        ],
        Some(json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": { "name": "aifina.payroll.summary", "arguments": {} }
        })),
    )
    .await?;
    assert_eq!(st_pa_mcp, StatusCode::FORBIDDEN);
    assert_eq!(v_pa_mcp["code"], json!("aifina.auth.permission_denied"));

    // B7 + M4: two people rolled into overhead are an identifiable pool. ExternalAuditor has
    // `payroll.summary.read` but not `payroll.sensitive.read`, so MCP must refuse the call.
    // `summary_for_egress` still records sticky suppression before that refusal.
    let aud_before_denied = state
        .authz
        .with_lock(|st| Ok(st.read_audit_log.len()))
        .map_err(|e| e.to_string())?;
    let (st_denied, v_denied, _) = send_http(
        addr,
        Method::POST,
        "/mcp/v1",
        &[
            ("MCP-Protocol-Version", "2026-07-28"),
            ("Mcp-Method", "tools/call"),
            ("Mcp-Name", "aifina.payroll.summary"),
            ("Authorization", "Bearer tok_aud"),
        ],
        Some(json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": { "name": "aifina.payroll.summary", "arguments": {} }
        })),
    )
    .await?;
    assert_eq!(
        st_denied,
        StatusCode::FORBIDDEN,
        "identifiable overhead pool must stay unpublished: {v_denied}"
    );
    assert_eq!(v_denied["code"], json!("aifina.auth.permission_denied"));
    let aud_after_denied = state
        .authz
        .with_lock(|st| Ok(st.read_audit_log.len()))
        .map_err(|e| e.to_string())?;
    assert_eq!(aud_after_denied, aud_before_denied);

    // A third suppressed contributor from another direction makes the overhead pool pass
    // k >= 3 and the 50% dominance check. Only then does the auditor read succeed and get audited.
    state
        .authz
        .with_lock(|st| {
            st.payroll_rows
                .entry(org_a.as_str().to_owned())
                .or_default()
                .push(PayrollAccrualInput {
                    org_id: org_a.clone(),
                    fiscal_year: 2026,
                    direction_id: Some("dir_tiny".to_owned()),
                    cost_account: "20".to_owned(),
                    person_id: "pty_pool".to_owned(),
                    gross_minor: 100_000,
                    is_executive_secret: false,
                });
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    let aud_before_mcp = state
        .authz
        .with_lock(|st| Ok(st.read_audit_log.len()))
        .map_err(|e| e.to_string())?;
    let (st_aud_mcp, v_aud_mcp, _) = send_http(
        addr,
        Method::POST,
        "/mcp/v1",
        &[
            ("MCP-Protocol-Version", "2026-07-28"),
            ("Mcp-Method", "tools/call"),
            ("Mcp-Name", "aifina.payroll.summary"),
            ("Authorization", "Bearer tok_aud"),
        ],
        Some(json!({
            "jsonrpc": "2.0",
            "id": 14,
            "method": "tools/call",
            "params": { "name": "aifina.payroll.summary", "arguments": {} }
        })),
    )
    .await?;
    assert_eq!(st_aud_mcp, StatusCode::OK, "aud mcp failed: {v_aud_mcp}");
    let aud_after_mcp = state
        .authz
        .with_lock(|st| Ok(st.read_audit_log.clone()))
        .map_err(|e| e.to_string())?;
    assert_eq!(aud_after_mcp.len(), aud_before_mcp + 1);
    assert_eq!(aud_after_mcp[aud_after_mcp.len() - 1].channel, "mcp_tool");

    // Add 3rd person to dir_small in SAME fiscal year 2026 -> M4 sticky rollup MUST keep dir_small rolled up!
    state
        .authz
        .with_lock(|st| {
            st.payroll_rows
                .entry(org_a.as_str().to_owned())
                .or_default()
                .push(PayrollAccrualInput {
                    org_id: org_a.clone(),
                    fiscal_year: 2026,
                    direction_id: Some("dir_small".to_owned()),
                    cost_account: "20".to_owned(),
                    person_id: "pty_6".to_owned(),
                    gross_minor: 100_000,
                    is_executive_secret: false,
                });
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    let (st_sticky, v_sticky, _) = send_http(
        addr,
        Method::POST,
        "/mcp/v1",
        &[("MCP-Protocol-Version","2026-07-28"),("Mcp-Method","tools/call"),("Mcp-Name","aifina.payroll.summary"),("Authorization", "Bearer tok_own")],
        Some(json!({
            "jsonrpc": "2.0",
            "id": 12,
            "method": "tools/call",
            "params": { "name": "aifina.payroll.summary", "arguments": { "directionId": "dir_small" } }
        })),
    )
    .await?;
    assert_eq!(st_sticky, StatusCode::OK);
    let sticky_text = v_sticky["result"]["content"][0]["text"]
        .as_str()
        .ok_or("missing text")?;
    let sticky_buckets: Value = serde_json::from_str(sticky_text).map_err(|e| e.to_string())?;
    assert_eq!(sticky_buckets[0]["directionId"], Value::Null);
    assert_eq!(sticky_buckets[0]["rolledUp"], json!(true));

    // M5: MCP `aifina.query` scrubs FIO + FL INN + SNILS + 40817* while preserving corporate INN & 40702*!
    let (st_pii, v_pii, _) = send_http(
        addr,
        Method::POST,
        "/mcp/v1",
        &[
            ("MCP-Protocol-Version", "2026-07-28"),
            ("Mcp-Method", "tools/call"),
            ("Mcp-Name", "aifina.query"),
            ("Authorization", "Bearer tok_own"),
        ],
        Some(json!({
            "jsonrpc": "2.0",
            "id": 13,
            "method": "tools/call",
            "params": { "name": "aifina.query", "arguments": { "viewKey": "hr.employee_sample" } }
        })),
    )
    .await?;
    assert_eq!(st_pii, StatusCode::OK);
    let pii_text = v_pii["result"]["content"][0]["text"]
        .as_str()
        .ok_or("missing pii text")?;
    assert!(!pii_text.contains("Иванов Иван Петрович"));
    assert!(!pii_text.contains("500100732259"));
    assert!(!pii_text.contains("112-233-445 95"));
    assert!(!pii_text.contains("40817810099100001234"));
    assert!(pii_text.contains("[[PERSON_01]]"));
    assert!(pii_text.contains("[[INN_FL_01]]"));
    assert!(pii_text.contains("[[SNILS_01]]"));
    assert!(pii_text.contains("[[ACCOUNT_FL_01]]"));
    assert!(pii_text.contains("7707083893"));
    assert!(pii_text.contains("40702810900000001234"));
    Ok(())
}
