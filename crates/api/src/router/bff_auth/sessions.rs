//! CP-only session registry. Never persist bearer tokens or the browser cookie.
use super::*;

fn denied() -> P {
    pr(
        "aifina.auth.unauthenticated",
        "BFF session unavailable",
        401,
    )
}
fn unavailable<E>(_: E) -> P {
    u503("BFF session registry unavailable")
}

fn pool(st: &ApiState) -> Res<&PgPool> {
    st.bff_sessions.0.as_ref().ok_or_else(|| unavailable(()))
}

pub(super) fn origin(h: &H) -> Res<String> {
    let host = hdr(h, "Host").ok_or_else(denied)?;
    let value = format!("https://{host}");
    let list = std::env::var(BFF_ALLOWED_ORIGINS_ENV).ok();
    bff_origin_allowed_with_list(Some(&value), list.as_deref())
        .then_some(value)
        .ok_or_else(denied)
}

async fn live_epoch<'e, E>(exec: E, kind: &str, id: &str, expected: Ep) -> Res<()>
where
    E: sqlx::PgExecutor<'e>,
{
    const Q: &str = "SELECT generation,counter FROM aifina_cp.auth_policy_epochs WHERE scope_kind=$1 AND scope_id=$2";
    let row: Option<(i64, i64)> = sqlx::query_as(Q)
        .bind(kind)
        .bind(id)
        .fetch_optional(exec)
        .await
        .map_err(unavailable)?;
    let actual = row.map_or_else(Ep::default, |(g, c)| {
        Ep::new(g.try_into().unwrap_or(1), c.try_into().unwrap_or(1))
    });
    if actual != expected {
        return Err(denied());
    }
    Ok(())
}

async fn live(cp: &PgPool, (s, pol, staff, _, _): &BffRec) -> Res<()> {
    live_epoch(cp, "policy", s.org_id.as_str(), *pol).await?;
    live_epoch(cp, "staff", s.actor_id.as_str(), *staff).await?;
    Ok(())
}

async fn live_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    (s, pol, staff, _, _): &BffRec,
) -> Res<()> {
    live_epoch(&mut **tx, "policy", s.org_id.as_str(), *pol).await?;
    live_epoch(&mut **tx, "staff", s.actor_id.as_str(), *staff).await?;
    Ok(())
}

pub(super) async fn replace(
    st: &ApiState,
    h: &H,
    prev_cookie: Option<&str>,
    cid: &str,
    rec: &BffRec,
    now: i64,
) -> Res<Option<String>> {
    let cp = pool(st)?;
    let origin = origin(h)?;
    let (s, _, _, _, exp) = rec;
    let claims = aifina_core::canonicalize_jcs_string(rec).map_err(unavailable)?;
    let mut tx = cp.begin().await.map_err(unavailable)?;
    live_tx(&mut tx, rec).await?;
    // A verified OIDC sid can be exchanged only once, including after logout.
    let result = sqlx::query(
        "INSERT INTO aifina_cp.bff_session
      (session_id,cookie_digest,origin,org_id,tenant_id,pod_id,placement_epoch,claims,expires_at)
      SELECT $1,$2,$3,org_id,tenant_account_id,pod_id,placement_epoch,$4,$5
      FROM aifina_cp.cp_tenant_placement
      WHERE org_id=$6 AND tenant_account_id=$7 AND freeze_state='ACTIVE'
      ON CONFLICT DO NOTHING",
    )
    .bind(s.session_id.as_str())
    .bind(Sha256::digest(cid).to_vec())
    .bind(&origin)
    .bind(claims)
    .bind(*exp)
    .bind(s.org_id.as_str())
    .bind(s.tenant_id.as_str())
    .execute(&mut *tx)
    .await
    .map_err(unavailable)?;
    if result.rows_affected() != 1 {
        return Err(denied());
    }
    let replaced_sid = if let Some(old_cid) = prev_cookie {
        sqlx::query_scalar(
            "UPDATE aifina_cp.bff_session SET revoked_at=$1
          WHERE cookie_digest=$2 AND origin=$3 AND revoked_at IS NULL
          RETURNING session_id",
        )
        .bind(now)
        .bind(Sha256::digest(old_cid).to_vec())
        .bind(&origin)
        .fetch_optional(&mut *tx)
        .await
        .map_err(unavailable)?
    } else {
        None
    };
    tx.commit().await.map_err(unavailable)?;
    Ok(replaced_sid)
}

pub(super) async fn read(st: &ApiState, h: &H, cid: &str, now: i64) -> Res<BffRec> {
    let cp = pool(st)?;
    let claims: String = sqlx::query_scalar(
        "SELECT s.claims FROM aifina_cp.bff_session s
      JOIN aifina_cp.cp_tenant_placement p ON p.org_id=s.org_id AND p.tenant_account_id=s.tenant_id
      AND p.pod_id=s.pod_id AND p.placement_epoch=s.placement_epoch AND p.freeze_state='ACTIVE'
      WHERE s.cookie_digest=$1 AND s.origin=$2 AND s.expires_at>$3 AND s.revoked_at IS NULL
      AND NOT pg_is_in_recovery()",
    )
    .bind(Sha256::digest(cid).to_vec())
    .bind(origin(h)?)
    .bind(now)
    .fetch_optional(cp)
    .await
    .map_err(unavailable)?
    .ok_or_else(denied)?;
    let rec: BffRec = serde_json::from_str(&claims).map_err(unavailable)?;
    live(cp, &rec).await?;
    Ok(rec)
}

pub(super) async fn revoke(st: &ApiState, h: &H) -> Res<Option<String>> {
    // Bearer authentication bypasses the cookie CSRF check in the general pipeline.
    if h.contains_key(header::AUTHORIZATION)
        || h.contains_key("X-Axioma-Sibling-Token")
        || h.contains_key("X-Sibling-Token")
    {
        return Err(denied());
    }
    let cid = parse_host_session_cookie(h)?.ok_or_else(denied)?;
    let revoked_sid = sqlx::query_scalar(
        "UPDATE aifina_cp.bff_session SET revoked_at=$1
      WHERE cookie_digest=$2 AND origin=$3 AND revoked_at IS NULL
      RETURNING session_id",
    )
    .bind(current_epoch_secs(st))
    .bind(Sha256::digest(cid).to_vec())
    .bind(origin(h)?)
    .fetch_optional(pool(st)?)
    .await
    .map_err(unavailable)?;
    Ok(revoked_sid)
}
