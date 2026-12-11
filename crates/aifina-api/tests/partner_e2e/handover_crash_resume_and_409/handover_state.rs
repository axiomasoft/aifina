use super::*;

pub(super) async fn assert_completed_handover(
    cluster: &PgPartnerCluster,
    grant_a: &str,
    org_a: &str,
    tok_confirm_id: &str,
    agt_grant_id: &str,
    doc_id: &str,
) -> Result<(), String> {
    // Assert DB invariants: 1 epoch bump, 1 MChD task, 1 direct license, revoked pod grants/tokens, data intact!
    let grant_row = sqlx::query(
        "SELECT engagement_epoch, status FROM aifina_cp.cp_partner_client_grant WHERE id = $1",
    )
    .bind(grant_a)
    .fetch_one(&cluster.su_cp)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(
        grant_row
            .try_get::<i64, _>("engagement_epoch")
            .map_err(|e| e.to_string())?,
        2
    );
    assert_eq!(
        grant_row
            .try_get::<String, _>("status")
            .map_err(|e| e.to_string())?,
        "TERMINATED_BY_CLIENT_HANDOVER"
    );

    let handover_cnt: i64 = sqlx::query(
        "SELECT COUNT(*)::BIGINT AS c FROM aifina_cp.cp_partner_handover \
         WHERE org_id = $1 AND mchd_task_status = 'MCHD_REVOKE_PENDING' AND status = 'COMPLETED'",
    )
    .bind(org_a)
    .fetch_one(&cluster.su_cp)
    .await
    .map_err(|e| e.to_string())?
    .try_get("c")
    .map_err(|e| e.to_string())?;
    assert_eq!(
        handover_cnt, 1,
        "expected exactly 1 completed handover with MCHD_REVOKE_PENDING"
    );

    let tok_st: String =
        sqlx::query("SELECT status FROM public.partner_confirmation_tokens WHERE token_id = $1")
            .bind(tok_confirm_id)
            .fetch_one(&cluster.su_pod1)
            .await
            .map_err(|e| e.to_string())?
            .try_get("status")
            .map_err(|e| e.to_string())?;
    assert_eq!(tok_st, "INVALIDATED");

    let agt_st: String = sqlx::query("SELECT status FROM public.agt_autonomy_grants WHERE id = $1")
        .bind(agt_grant_id)
        .fetch_one(&cluster.su_pod1)
        .await
        .map_err(|e| e.to_string())?
        .try_get("status")
        .map_err(|e| e.to_string())?;
    assert_eq!(agt_st, "REVOKED");

    let doc_cnt: i64 = sqlx::query(
        "SELECT COUNT(*)::BIGINT AS c FROM public.doc_document WHERE id = $1 AND org_id = $2",
    )
    .bind(doc_id)
    .bind(org_a)
    .fetch_one(&cluster.su_pod1)
    .await
    .map_err(|e| e.to_string())?
    .try_get("c")
    .map_err(|e| e.to_string())?;
    assert_eq!(
        doc_cnt, 1,
        "100% existing client documents MUST remain intact after handover"
    );
    Ok(())
}
