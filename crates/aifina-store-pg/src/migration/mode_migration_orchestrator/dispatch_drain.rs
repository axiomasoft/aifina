use super::{
    ExternalEffectGatewayPort, MigrationEndpoint, PgStoreError, TenantTx, TenantTxPrologue,
    Zeroizing, migrator_ctx, open_sqlite_migrator, open_sqlite_migrator_ro,
    set_effect_admission_state,
};

pub(super) async fn drain_or_reconcile_dispatching(
    source: &MigrationEndpoint,
    tenant_id: &str,
    org_id: &str,
    source_epoch: i64,
    gateway: Option<&dyn ExternalEffectGatewayPort>,
    now_ms: i64,
) -> Result<bool, PgStoreError> {
    // STEP 1 (Blocker 8 root invariant): Atomically revoke effect admission FIRST under
    // exclusive org lock / BEGIN IMMEDIATE so zero new DISPATCHING intents can commit
    // between this drain query and the source write fence!
    set_effect_admission_state(source, tenant_id, org_id, source_epoch, false, now_ms).await?;

    // STEP 2: Reconcile every already-committed DISPATCHING intent.
    match source {
        MigrationEndpoint::Pg { migrator_pool } => {
            let mut ttx = TenantTx::begin(
                migrator_pool,
                TenantTxPrologue::write(migrator_ctx(tenant_id, org_id, source_epoch)),
            )
            .await?;
            let rows: Vec<(String, String)> = sqlx::query_as(
                "SELECT cmd_id, idempotency_key
                 FROM public.sys_external_effect_intent
                 WHERE org_id = $1 AND state = 'DISPATCHING'",
            )
            .bind(org_id)
            .fetch_all(ttx.conn())
            .await
            .map_err(|e| PgStoreError::Backend(format!("query DISPATCHING intents: {e}")))?;

            for (cmd_id, idem_key) in rows {
                let Some(gw) = gateway else {
                    return Err(PgStoreError::CutoverAborted(format!(
                        "cannot enter cutover: unresolved DISPATCHING intent `{cmd_id}`"
                    )));
                };
                match gw.query_receipt(&idem_key).await {
                    Ok(Some(receipt)) => {
                        sqlx::query(
                            "UPDATE public.sys_external_effect_intent
                             SET state = 'SENT_EXTERNAL_RECONCILED', external_receipt_ref = $3, updated_at_ms = $4
                             WHERE org_id = $1 AND cmd_id = $2",
                        )
                        .bind(org_id)
                        .bind(&cmd_id)
                        .bind(receipt)
                        .bind(now_ms)
                        .execute(ttx.conn())
                        .await
                        .map_err(|e| PgStoreError::Backend(e.to_string()))?;
                    }
                    Ok(None) | Err(_) => {
                        sqlx::query(
                            "UPDATE public.sys_external_effect_intent
                             SET state = 'QUARANTINED_AMBIGUOUS', updated_at_ms = $3
                             WHERE org_id = $1 AND cmd_id = $2",
                        )
                        .bind(org_id)
                        .bind(&cmd_id)
                        .bind(now_ms)
                        .execute(ttx.conn())
                        .await
                        .map_err(|e| PgStoreError::Backend(e.to_string()))?;
                    }
                }
            }
            ttx.commit().await?;
            Ok(true)
        }
        MigrationEndpoint::Sqlite { db_path, dek } => {
            let path = db_path.clone();
            let dek_c = dek.as_ref().map(|k| Zeroizing::new(**k));
            let org = org_id.to_owned();
            let rows: Vec<(String, String)> = tokio::task::spawn_blocking(move || {
                let conn = open_sqlite_migrator_ro(&path, dek_c.as_ref())?;
                let mut stmt = conn
                    .prepare(
                        "SELECT cmd_id, idempotency_key
                         FROM sys_external_effect_intent
                         WHERE org_id = ?1 AND state = 'DISPATCHING'",
                    )
                    .map_err(|e| PgStoreError::Backend(e.to_string()))?;
                let mapped = stmt
                    .query_map(rusqlite::params![&org], |r| Ok((r.get(0)?, r.get(1)?)))
                    .map_err(|e| PgStoreError::Backend(e.to_string()))?;
                let mut out = Vec::new();
                for item in mapped {
                    out.push(item.map_err(|e| PgStoreError::Backend(e.to_string()))?);
                }
                Ok::<_, PgStoreError>(out)
            })
            .await
            .map_err(|e| PgStoreError::Backend(e.to_string()))??;

            if rows.is_empty() {
                return Ok(true);
            }
            let Some(gw) = gateway else {
                return Err(PgStoreError::CutoverAborted(format!(
                    "cannot enter cutover: {} SQLite DISPATCHING intents active",
                    rows.len()
                )));
            };
            let mut updates = Vec::with_capacity(rows.len());
            for (cmd_id, idem_key) in rows {
                match gw.query_receipt(&idem_key).await {
                    Ok(Some(receipt)) => {
                        updates.push((cmd_id, "SENT_EXTERNAL_RECONCILED", Some(receipt)));
                    }
                    Ok(None) | Err(_) => {
                        updates.push((cmd_id, "QUARANTINED_AMBIGUOUS", None));
                    }
                }
            }
            let path2 = db_path.clone();
            let dek_c2 = dek.as_ref().map(|k| Zeroizing::new(**k));
            let org2 = org_id.to_owned();
            tokio::task::spawn_blocking(move || {
                let guarded = open_sqlite_migrator(&path2, dek_c2.as_ref())?;
                guarded
                    .conn
                    .execute_batch("BEGIN IMMEDIATE;")
                    .map_err(|e| PgStoreError::Backend(e.to_string()))?;
                for (cmd_id, st, receipt) in updates {
                    guarded
                        .conn
                        .execute(
                            "UPDATE sys_external_effect_intent
                             SET state = ?3, external_receipt_ref = COALESCE(?4, external_receipt_ref), updated_at_ms = ?5
                             WHERE org_id = ?1 AND cmd_id = ?2",
                            rusqlite::params![&org2, &cmd_id, st, receipt.as_deref(), now_ms],
                        )
                        .map_err(|e| PgStoreError::Backend(e.to_string()))?;
                }
                guarded
                    .conn
                    .execute_batch("COMMIT;")
                    .map_err(|e| PgStoreError::Backend(e.to_string()))?;
                Ok::<_, PgStoreError>(())
            })
            .await
            .map_err(|e| PgStoreError::Backend(e.to_string()))??;
            Ok(true)
        }
    }
}
