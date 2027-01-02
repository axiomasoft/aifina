use super::{
    CdcEventRow, PgPool, PgStoreError, Row, TenantTx, TenantTxPrologue, Value,
    apply_pg_digest_state_delta, delete_pg_row, fetch_pg_row_by_pk, migrator_ctx,
    parse_canonical_json, table_meta, upsert_pg_row,
};

pub(crate) async fn poll_cdc_pg(
    migrator_pool: &PgPool,
    tenant_id: &str,
    org_id: &str,
    source_epoch: i64,
    capped: usize,
) -> Result<Vec<CdcEventRow>, PgStoreError> {
    let mut ttx = TenantTx::begin(
        migrator_pool,
        TenantTxPrologue::read(migrator_ctx(tenant_id, org_id, source_epoch)),
    )
    .await?;
    let rows = sqlx::query(
        "SELECT cdc_seq, table_name, op_kind, pk_tuple_jcs, row_payload_jcs, old_row_payload_jcs
         FROM public.sys_migration_cdc_log
         WHERE org_id = $1 AND applied_at IS NULL
         ORDER BY cdc_seq ASC
         LIMIT $2",
    )
    .bind(org_id)
    .bind(capped as i64)
    .fetch_all(ttx.conn())
    .await
    .map_err(|e| PgStoreError::Backend(format!("poll pg cdc failed: {e}")))?;
    ttx.commit().await?;

    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let pk_str: String = r.get("pk_tuple_jcs");
        let new_str: Option<String> = r.get("row_payload_jcs");
        let old_str: Option<String> = r.get("old_row_payload_jcs");
        let table: String = r.get("table_name");
        let parse = |s: &str| super::super::table_io::parse_portable_row(&table, s, false);
        out.push(CdcEventRow {
            cdc_seq: r.get("cdc_seq"),
            table_name: table.clone(),
            op_kind: r.get("op_kind"),
            pk_tuple: parse_canonical_json(&pk_str)?,
            new_row: new_str.as_deref().map(parse).transpose()?,
            old_row: old_str.as_deref().map(parse).transpose()?,
        });
    }
    Ok(out)
}

pub(crate) async fn apply_cdc_pg(
    migrator_pool: &PgPool,
    tenant_id: &str,
    org_id: &str,
    job_id: &str,
    source_epoch: i64,
    batch: &[CdcEventRow],
    now_ms: i64,
) -> Result<Vec<(CdcEventRow, Option<Value>)>, PgStoreError> {
    let mut ttx = TenantTx::begin(
        migrator_pool,
        TenantTxPrologue::write(migrator_ctx(tenant_id, org_id, source_epoch)),
    )
    .await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(ttx.conn())
        .await
        .map_err(|e| PgStoreError::Backend(format!("set replica role on cdc apply: {e}")))?;

    let mut applied_events = Vec::new();
    for ev in batch {
        // Fail closed BEFORE inserting any receipt if the table is not in the canonical catalog!
        if ev.table_name != "sys_tenant_sync_seq" {
            let _ = table_meta(&ev.table_name)?;
        }

        let inserted: Option<i64> = sqlx::query_scalar(
            "INSERT INTO public.sys_migration_cdc_receipt (org_id, job_id, cdc_seq, applied_at_ms)
             VALUES ($1, $2, $3, $4)
             ON CONFLICT (org_id, job_id, cdc_seq) DO NOTHING
             RETURNING cdc_seq",
        )
        .bind(org_id)
        .bind(job_id)
        .bind(ev.cdc_seq)
        .bind(now_ms)
        .fetch_optional(ttx.conn())
        .await
        .map_err(|e| PgStoreError::Backend(format!("insert cdc receipt failed: {e}")))?;
        if inserted.is_none() {
            continue;
        }
        if ev.table_name == "sys_tenant_sync_seq" {
            if let Some(ref nr) = ev.new_row
                && let Some(seq_str) = nr.get("last_commit_seq").and_then(Value::as_str)
                && let Ok(seq_val) = seq_str.parse::<i64>()
            {
                sqlx::query(
                    "INSERT INTO public.sys_tenant_sync_seq (org_id, last_commit_seq) VALUES ($1, $2)
                     ON CONFLICT (org_id) DO UPDATE SET last_commit_seq = GREATEST(public.sys_tenant_sync_seq.last_commit_seq, EXCLUDED.last_commit_seq)",
                )
                .bind(org_id)
                .bind(seq_val)
                .execute(ttx.conn())
                .await
                .map_err(|e| PgStoreError::Backend(e.to_string()))?;
            }
            continue;
        }

        let prev = fetch_pg_row_by_pk(ttx.conn(), org_id, &ev.table_name, &ev.pk_tuple).await?;
        match ev.op_kind.as_str() {
            "I" | "U" => {
                if let Some(ref nr) = ev.new_row {
                    upsert_pg_row(ttx.conn(), &ev.table_name, nr).await?;
                }
            }
            "D" => delete_pg_row(ttx.conn(), org_id, &ev.table_name, &ev.pk_tuple).await?,
            other => return Err(PgStoreError::Backend(format!("unknown CDC op `{other}`"))),
        }
        let next_img = if ev.op_kind == "D" {
            None
        } else {
            ev.new_row.as_ref()
        };
        apply_pg_digest_state_delta(
            ttx.conn(),
            org_id,
            job_id,
            &ev.table_name,
            prev.as_ref(),
            next_img,
            now_ms,
        )
        .await?;
        applied_events.push((ev.clone(), prev));
    }
    super::sdk::advance_sequences(ttx.conn(), org_id, |table| {
        applied_events
            .iter()
            .any(|(event, _)| event.table_name == table && event.op_kind == "I")
    })
    .await?;
    ttx.commit().await?;
    Ok(applied_events)
}

pub(crate) async fn ack_cdc_pg(
    migrator_pool: &PgPool,
    tenant_id: &str,
    org_id: &str,
    source_epoch: i64,
    seqs: &[i64],
    now_ms: i64,
) -> Result<Vec<(String, String, Option<Value>, Option<Value>)>, PgStoreError> {
    let mut ttx = TenantTx::begin(
        migrator_pool,
        TenantTxPrologue::write(migrator_ctx(tenant_id, org_id, source_epoch)),
    )
    .await?;
    let rows = sqlx::query(
        "SELECT table_name, op_kind, old_row_payload_jcs, row_payload_jcs
         FROM axioma.ack_migration_cdc_batch($1, $2, $3)",
    )
    .bind(org_id)
    .bind(seqs)
    .bind(now_ms)
    .fetch_all(ttx.conn())
    .await
    .map_err(|e| PgStoreError::Backend(format!("pg ack_migration_cdc_batch failed: {e}")))?;
    ttx.commit().await?;

    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let tbl: String = r.get("table_name");
        let op: String = r.get("op_kind");
        let old_s: Option<String> = r.get("old_row_payload_jcs");
        let new_s: Option<String> = r.get("row_payload_jcs");
        let parse = |s: &str| super::super::table_io::parse_portable_row(&tbl, s, false);
        out.push((
            tbl.clone(),
            op,
            old_s.as_deref().map(parse).transpose()?,
            new_s.as_deref().map(parse).transpose()?,
        ));
    }
    Ok(out)
}
