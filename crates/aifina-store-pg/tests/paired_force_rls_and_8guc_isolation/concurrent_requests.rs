use super::*;

pub(super) async fn exercise_concurrent_requests(
    addr: SocketAddr,
    rt_pool: &PgPool,
    ten_id: &TenantId,
    alpha: (&OrgId, &ActorId),
    beta: (&OrgId, &ActorId),
    dir_1: &'static str,
) -> Result<(), String> {
    let (org_alpha, act_alpha) = alpha;
    let (org_beta, act_beta) = beta;
    // 2. Launch 64 concurrent live HTTP + TenantTx flows mixing production reads/writes on fresh
    //    generated `cmd_receipt`, intentional ROLLBACKs, statement_timeout aborts, and cross-org attacks!
    let mut handles = Vec::with_capacity(64);
    for idx in 0..64usize {
        let org_a_str = org_alpha.to_string();
        let org_b_str = org_beta.to_string();
        let ten_str = ten_id.to_string();
        let act_a_str = act_alpha.to_string();
        let act_b_str = act_beta.to_string();
        let pool_c = rt_pool.clone();
        handles.push(tokio::spawn(async move {
            match idx % 4 {
                0 => {
                    // Production HTTP read for Org_Alpha + TenantTx verification of Dir_1 & non-sensitive scope
                    let (st, val) = send_http(
                        addr,
                        Method::GET,
                        "/api/v1/org/current",
                        "tok_alpha_dir1_plain",
                        None,
                        None,
                    )
                    .await?;
                    assert_eq!(st, StatusCode::OK, "flow {idx} alpha HTTP read failed: {val}");
                    assert_eq!(val["data"]["orgId"].as_str(), Some(org_a_str.as_str()));
                    assert_eq!(val["data"]["orgVisible"].as_bool(), Some(true));

                    let mut tx = TenantTx::begin(
                        &pool_c,
                        TenantTxPrologue::read(TenantPrologueCtx {
                            tenant_id: ten_str,
                            org_id: org_a_str.clone(),
                            actor_id: act_a_str,
                            active_persona: "primary_accountant".to_owned(),
                            visible_direction_ids: dir_1.to_owned(),
                            read_sensitive: false,
                            sandbox: false,
                            placement_epoch: 1,
                        }),
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                    let dirs: Vec<(String, String)> =
                        sqlx::query_as("SELECT id, org_id FROM public.ref_direction ORDER BY id")
                            .fetch_all(tx.conn())
                            .await
                            .map_err(|e| e.to_string())?;
                    let arts: Vec<(String, String, bool)> = sqlx::query_as(
                        "SELECT id, org_id, is_sensitive FROM public.ref_article ORDER BY id",
                    )
                    .fetch_all(tx.conn())
                    .await
                    .map_err(|e| e.to_string())?;
                    tx.commit().await.map_err(|e| e.to_string())?;
                    assert_eq!(dirs.len(), 1);
                    assert_eq!(dirs[0].0, dir_1);
                    assert!(
                        arts.iter()
                            .all(|(_, o, sens)| o == &org_a_str && !*sens),
                        "Alpha non-sensitive session leaked foreign or sensitive article: {arts:?}"
                    );
                }
                1 => {
                    // Production HTTP read + fresh generated `cmd_receipt` write for Org_Beta (0 Alpha leaks!)
                    let (st, val) = send_http(
                        addr,
                        Method::GET,
                        "/api/v1/org/current",
                        "tok_beta_full",
                        None,
                        None,
                    )
                    .await?;
                    assert_eq!(st, StatusCode::OK, "flow {idx} beta HTTP read failed: {val}");
                    assert_eq!(val["data"]["orgId"].as_str(), Some(org_b_str.as_str()));

                    let ik = format!("p22_flow_beta_cmd_{idx:04}_01234567");
                    let (st_w, val_w) = send_http(
                        addr,
                        Method::POST,
                        "/api/v1/org/switch",
                        "tok_beta_full",
                        Some(&ik),
                        Some(json!({ "orgId": org_b_str })),
                    )
                    .await?;
                    assert_eq!(
                        st_w,
                        StatusCode::OK,
                        "flow {idx} beta fresh generated cmd_receipt write failed: {val_w}"
                    );
                }
                2 => {
                    // Intentional mid-stream ROLLBACK or statement_timeout abort inside TenantTx
                    let mut tx = TenantTx::begin(
                        &pool_c,
                        TenantTxPrologue::write(TenantPrologueCtx {
                            tenant_id: ten_str,
                            org_id: org_a_str,
                            actor_id: act_a_str,
                            active_persona: "primary_accountant".to_owned(),
                            visible_direction_ids: dir_1.to_owned(),
                            read_sensitive: false,
                            sandbox: false,
                            placement_epoch: 1,
                        })
                        .with_statement_timeout_ms(120),
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                    if idx % 8 == 2 {
                        let err = tx.sleep_ms_in_tx(300).await;
                        assert!(err.is_err(), "statement_timeout must abort slow tx");
                    }
                    let _ = tx.rollback().await;
                }
                _ => {
                    // Cross-org INSERT attack from Alpha targeting Beta -> SQLSTATE 42501!
                    let mut tx = TenantTx::begin(
                        &pool_c,
                        TenantTxPrologue::write(TenantPrologueCtx {
                            tenant_id: ten_str,
                            org_id: org_a_str,
                            actor_id: act_b_str,
                            active_persona: "primary_accountant".to_owned(),
                            visible_direction_ids: "*".to_owned(),
                            read_sensitive: false,
                            sandbox: false,
                            placement_epoch: 1,
                        }),
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                    let art_id = PrefixedUlid::generate("art")
                        .map_err(|e| e.to_string())?
                        .to_string();
                    let res = sqlx::query(
                        "INSERT INTO public.ref_article \
                         (id, org_id, created_at, name, name_sort_key, is_active, parent_path, is_sensitive, article_kind, nu_deductible_mode) \
                         VALUES ($1, $2, 1000, 'EvilCrossOrg', 'evilcrossorg', TRUE, '/', FALSE, 'PNL_EXP', 'DEDUCTIBLE_100')",
                    )
                    .bind(&art_id)
                    .bind(&org_b_str)
                    .execute(tx.conn())
                    .await;
                    let _ = tx.rollback().await;
                    assert!(
                        matches!(res, Err(sqlx::Error::Database(ref d)) if d.code().as_deref() == Some("42501")),
                        "cross-org INSERT must fail with SQLSTATE 42501, got {res:?}"
                    );
                }
            }
            Ok::<(), String>(())
        }));
    }

    for h in handles {
        h.await.map_err(|e| e.to_string())??;
    }
    Ok(())
}
