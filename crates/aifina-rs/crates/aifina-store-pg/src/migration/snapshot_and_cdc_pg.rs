//! PostgreSQL 19 snapshot/CDC backend helpers for `MigrationEndpoint::Pg`.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;
use sqlx::{PgPool, Row};

use crate::migration::snapshot_and_cdc::{CdcEventRow, MAX_MIGRATION_BATCH_ROWS, SnapshotPackage};
use crate::migration::snapshot_and_cdc_sqlite::parse_canonical_json;
use crate::migration::table_io::{
    MIGRATION_TABLE_DAG, delete_pg_row, fetch_pg_row_by_pk, read_pg_table_canonical_rows,
    upsert_pg_row,
};
use crate::pool_factory::PgStoreError;
use crate::tenant_tx::{TenantPrologueCtx, TenantTx, TenantTxPrologue};

pub(crate) fn migrator_ctx(
    tenant_id: &str,
    org_id: &str,
    placement_epoch: i64,
) -> TenantPrologueCtx {
    TenantPrologueCtx {
        tenant_id: tenant_id.to_owned(),
        org_id: org_id.to_owned(),
        actor_id: "sys:migrator".to_owned(),
        active_persona: "sys.migrator".to_owned(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: true,
        sandbox: false,
        placement_epoch,
    }
}

pub(crate) async fn export_snapshot_pg(
    migrator_pool: &PgPool,
    tenant_id: &str,
    org_id: &str,
    source_epoch: i64,
) -> Result<(BTreeSet<i64>, BTreeMap<String, Vec<Value>>, i64), PgStoreError> {
    let mut covered_cdc_seqs = BTreeSet::new();
    let mut tables = BTreeMap::new();

    let mut ttx = TenantTx::begin(
        migrator_pool,
        TenantTxPrologue::read(migrator_ctx(tenant_id, org_id, source_epoch)),
    )
    .await?;

    let seq_rows: Vec<i64> = sqlx::query_scalar(
        "SELECT cdc_seq FROM public.sys_migration_cdc_log WHERE org_id = $1 ORDER BY cdc_seq ASC",
    )
    .bind(org_id)
    .fetch_all(ttx.conn())
    .await
    .map_err(|e| PgStoreError::Backend(format!("read pg snapshot cdc boundary: {e}")))?;
    covered_cdc_seqs.extend(seq_rows);

    let sync_seq: i64 = sqlx::query_scalar(
        "SELECT COALESCE((SELECT last_commit_seq FROM public.sys_tenant_sync_seq WHERE org_id = $1), 0)",
    )
    .bind(org_id)
    .fetch_one(ttx.conn())
    .await
    .map_err(|e| PgStoreError::Backend(format!("read pg snapshot sync_seq: {e}")))?;

    for &tbl in MIGRATION_TABLE_DAG {
        let rows = read_pg_table_canonical_rows(ttx.conn(), org_id, tbl, None).await?;
        tables.insert(tbl.to_owned(), rows);
    }
    ttx.commit().await?;
    Ok((covered_cdc_seqs, tables, sync_seq))
}

pub(crate) async fn import_snapshot_pg(
    migrator_pool: &PgPool,
    job_id: &str,
    snap: &SnapshotPackage,
    now_ms: i64,
) -> Result<(), PgStoreError> {
    let mut ttx = TenantTx::begin(
        migrator_pool,
        TenantTxPrologue::write(migrator_ctx(
            &snap.tenant_id,
            &snap.org_id,
            snap.source_epoch,
        )),
    )
    .await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(ttx.conn())
        .await
        .map_err(|e| PgStoreError::Backend(format!("set replica role: {e}")))?;

    for &tbl in MIGRATION_TABLE_DAG {
        let Some(rows) = snap.tables.get(tbl) else {
            continue;
        };
        for chunk in rows.chunks(MAX_MIGRATION_BATCH_ROWS) {
            for row in chunk {
                upsert_pg_row(ttx.conn(), tbl, row).await?;
            }
        }
    }

    sqlx::query(
        "INSERT INTO public.sys_tenant_sync_seq (org_id, last_commit_seq) VALUES ($1, $2)
         ON CONFLICT (org_id) DO UPDATE
         SET last_commit_seq = GREATEST(public.sys_tenant_sync_seq.last_commit_seq, EXCLUDED.last_commit_seq)",
    )
    .bind(&snap.org_id)
    .bind(snap.sync_seq)
    .execute(ttx.conn())
    .await
    .map_err(|e| PgStoreError::Backend(format!("sync_seq seed failed: {e}")))?;

    let covered_vec: Vec<i64> = snap.covered_cdc_seqs.iter().copied().collect();
    for chunk in covered_vec.chunks(MAX_MIGRATION_BATCH_ROWS) {
        sqlx::query(
            "INSERT INTO public.sys_migration_cdc_receipt (org_id, job_id, cdc_seq, applied_at_ms)
             SELECT $1, $2, s, $3 FROM UNNEST($4::bigint[]) AS s
             ON CONFLICT (org_id, job_id, cdc_seq) DO NOTHING",
        )
        .bind(&snap.org_id)
        .bind(job_id)
        .bind(now_ms)
        .bind(chunk)
        .execute(ttx.conn())
        .await
        .map_err(|e| PgStoreError::Backend(format!("seed cdc boundary receipts failed: {e}")))?;
    }
    ttx.commit().await
}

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
        out.push(CdcEventRow {
            cdc_seq: r.get("cdc_seq"),
            table_name: r.get("table_name"),
            op_kind: r.get("op_kind"),
            pk_tuple: parse_canonical_json(&pk_str)?,
            new_row: new_str.as_deref().map(parse_canonical_json).transpose()?,
            old_row: old_str.as_deref().map(parse_canonical_json).transpose()?,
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
        if !MIGRATION_TABLE_DAG.contains(&ev.table_name.as_str()) {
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
        applied_events.push((ev.clone(), prev));
    }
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
        out.push((
            tbl,
            op,
            old_s.as_deref().map(parse_canonical_json).transpose()?,
            new_s.as_deref().map(parse_canonical_json).transpose()?,
        ));
    }
    Ok(out)
}
