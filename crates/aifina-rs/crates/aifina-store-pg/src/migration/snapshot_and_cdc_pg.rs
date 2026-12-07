//! PostgreSQL 19 snapshot/CDC backend helpers for `MigrationEndpoint::Pg`,
//! with fail-closed table coverage and crash-atomic `sys_migration_digest_state` co-commit.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;
use sqlx::{PgConnection, PgPool, Row};

use crate::migration::digest_verifier::{
    TableMerkleVerifier, hash_canonical_row_blake3, row_bucket_key,
};
use crate::migration::snapshot_and_cdc::{
    CdcEventRow, MAX_MIGRATION_BATCH_ROWS, PersistedTableDigestState, SnapshotPackage,
};
use crate::migration::snapshot_and_cdc_sqlite::parse_canonical_json;
use crate::migration::table_io::{
    MIGRATION_TABLE_DAG, delete_pg_row, fetch_pg_row_by_pk, read_pg_table_canonical_rows,
    table_meta, upsert_pg_row,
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

pub(crate) fn encode_bucket_digests_json(
    buckets: &BTreeMap<String, [u8; 32]>,
) -> Result<String, PgStoreError> {
    let hex_map: BTreeMap<&str, String> = buckets
        .iter()
        .map(|(k, v)| (k.as_str(), hex::encode(v)))
        .collect();
    serde_json::to_string(&hex_map)
        .map_err(|e| PgStoreError::Backend(format!("encode bucket_digests_json: {e}")))
}

pub(crate) fn decode_bucket_digests_json(
    raw: &str,
) -> Result<BTreeMap<String, [u8; 32]>, PgStoreError> {
    let hex_map: BTreeMap<String, String> = serde_json::from_str(raw)
        .map_err(|e| PgStoreError::Backend(format!("decode bucket_digests_json: {e}")))?;
    let mut out = BTreeMap::new();
    for (bk, h) in hex_map {
        let bytes = hex::decode(&h)
            .map_err(|e| PgStoreError::Backend(format!("bad persisted bucket hex `{bk}`: {e}")))?;
        let arr: [u8; 32] = bytes.try_into().map_err(|_| {
            PgStoreError::Backend(format!("persisted bucket `{bk}` digest must be 32 bytes"))
        })?;
        out.insert(bk, arr);
    }
    Ok(out)
}

pub(crate) fn xor_hex_toggle(
    current_hex: &str,
    row_hash: &[u8; 32],
) -> Result<String, PgStoreError> {
    let raw = hex::decode(current_hex)
        .map_err(|e| PgStoreError::Backend(format!("bad xor_digest_hex: {e}")))?;
    if raw.len() != 32 {
        return Err(PgStoreError::Backend(
            "xor_digest_hex must be 32 bytes".to_owned(),
        ));
    }
    let mut out = [0u8; 32];
    for (i, b) in out.iter_mut().enumerate() {
        *b = raw[i] ^ row_hash[i];
    }
    Ok(hex::encode(out))
}

async fn apply_pg_digest_state_delta(
    conn: &mut PgConnection,
    org_id: &str,
    job_id: &str,
    table_name: &str,
    prev: Option<&Value>,
    next: Option<&Value>,
    now_ms: i64,
) -> Result<(), PgStoreError> {
    let existing = sqlx::query(
        "SELECT row_count, xor_digest_hex, dirty_buckets_json
         FROM public.sys_migration_digest_state
         WHERE org_id = $1 AND job_id = $2 AND table_name = $3
         FOR UPDATE",
    )
    .bind(org_id)
    .bind(job_id)
    .bind(table_name)
    .fetch_optional(&mut *conn)
    .await
    .map_err(|e| PgStoreError::Backend(format!("load pg digest state `{table_name}`: {e}")))?;

    let (mut row_count, mut xor_hex, mut dirty_set) = match existing {
        Some(r) => {
            let cnt: i64 = r.get("row_count");
            let xh: String = r.get("xor_digest_hex");
            let dj: String = r.get("dirty_buckets_json");
            let list: Vec<String> = serde_json::from_str(&dj).unwrap_or_default();
            (cnt, xh, list.into_iter().collect::<BTreeSet<String>>())
        }
        None => (0i64, "00".repeat(32), BTreeSet::new()),
    };

    if let Some(old_row) = prev {
        let h = hash_canonical_row_blake3(table_name, old_row).map_err(PgStoreError::Backend)?;
        xor_hex = xor_hex_toggle(&xor_hex, &h)?;
        row_count = row_count.saturating_sub(1);
        dirty_set.insert(row_bucket_key(table_name, old_row));
    }
    if let Some(new_row) = next {
        let h = hash_canonical_row_blake3(table_name, new_row).map_err(PgStoreError::Backend)?;
        xor_hex = xor_hex_toggle(&xor_hex, &h)?;
        row_count = row_count.saturating_add(1);
        dirty_set.insert(row_bucket_key(table_name, new_row));
    }

    let dirty_json = serde_json::to_string(&dirty_set.into_iter().collect::<Vec<_>>())
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;

    sqlx::query(
        "INSERT INTO public.sys_migration_digest_state
             (org_id, job_id, table_name, row_count, xor_digest_hex, dirty_buckets_json, updated_at_ms)
         VALUES ($1, $2, $3, $4, $5, $6, $7)
         ON CONFLICT (org_id, job_id, table_name) DO UPDATE SET
             row_count          = EXCLUDED.row_count,
             xor_digest_hex     = EXCLUDED.xor_digest_hex,
             dirty_buckets_json = EXCLUDED.dirty_buckets_json,
             updated_at_ms      = EXCLUDED.updated_at_ms",
    )
    .bind(org_id)
    .bind(job_id)
    .bind(table_name)
    .bind(row_count)
    .bind(xor_hex)
    .bind(dirty_json)
    .bind(now_ms)
    .execute(conn)
    .await
    .map_err(|e| PgStoreError::Backend(format!("upsert pg digest state `{table_name}`: {e}")))?;
    Ok(())
}

pub(crate) async fn seed_digest_state_pg(
    migrator_pool: &PgPool,
    tenant_id: &str,
    org_id: &str,
    job_id: &str,
    epoch: i64,
    verifiers: &BTreeMap<String, TableMerkleVerifier>,
    now_ms: i64,
) -> Result<(), PgStoreError> {
    let mut ttx = TenantTx::begin(
        migrator_pool,
        TenantTxPrologue::write(migrator_ctx(tenant_id, org_id, epoch)),
    )
    .await?;
    for (tbl, v) in verifiers {
        let buckets_json = encode_bucket_digests_json(&v.bucket_digests)?;
        sqlx::query(
            "INSERT INTO public.sys_migration_digest_state
                 (org_id, job_id, table_name, row_count, xor_digest_hex, dirty_buckets_json, bucket_digests_json, updated_at_ms)
             VALUES ($1, $2, $3, $4, $5, '[]', $6, $7)
             ON CONFLICT (org_id, job_id, table_name) DO UPDATE SET
                 row_count           = EXCLUDED.row_count,
                 xor_digest_hex      = EXCLUDED.xor_digest_hex,
                 dirty_buckets_json  = '[]',
                 bucket_digests_json = EXCLUDED.bucket_digests_json,
                 updated_at_ms       = EXCLUDED.updated_at_ms",
        )
        .bind(org_id)
        .bind(job_id)
        .bind(tbl)
        .bind(i64::try_from(v.row_count).unwrap_or(i64::MAX))
        .bind(hex::encode(v.xor_digest))
        .bind(&buckets_json)
        .bind(now_ms)
        .execute(ttx.conn())
        .await
        .map_err(|e| PgStoreError::Backend(format!("seed pg digest state `{tbl}`: {e}")))?;
    }
    ttx.commit().await
}

pub(crate) async fn load_digest_state_pg(
    migrator_pool: &PgPool,
    tenant_id: &str,
    org_id: &str,
    job_id: &str,
    epoch: i64,
) -> Result<Vec<PersistedTableDigestState>, PgStoreError> {
    let mut ttx = TenantTx::begin(
        migrator_pool,
        TenantTxPrologue::read(migrator_ctx(tenant_id, org_id, epoch)),
    )
    .await?;
    let rows = sqlx::query(
        "SELECT table_name, row_count, xor_digest_hex, dirty_buckets_json, bucket_digests_json
         FROM public.sys_migration_digest_state
         WHERE org_id = $1 AND job_id = $2
         ORDER BY table_name ASC",
    )
    .bind(org_id)
    .bind(job_id)
    .fetch_all(ttx.conn())
    .await
    .map_err(|e| PgStoreError::Backend(format!("load pg digest state: {e}")))?;
    ttx.commit().await?;

    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let tbl: String = r.get("table_name");
        let cnt: i64 = r.get("row_count");
        let xh: String = r.get("xor_digest_hex");
        let dj: String = r.get("dirty_buckets_json");
        let bj: String = r.get("bucket_digests_json");
        let bytes = hex::decode(&xh)
            .map_err(|e| PgStoreError::Backend(format!("bad persisted xor hex: {e}")))?;
        let arr: [u8; 32] = bytes
            .try_into()
            .map_err(|_| PgStoreError::Backend("persisted xor must be 32 bytes".to_owned()))?;
        let dirty: Vec<String> = serde_json::from_str(&dj).unwrap_or_default();
        let bucket_digests = decode_bucket_digests_json(&bj)?;
        out.push(PersistedTableDigestState {
            table_name: tbl,
            row_count: usize::try_from(cnt).unwrap_or(0),
            xor_digest: arr,
            dirty_buckets: dirty,
            bucket_digests,
        });
    }
    Ok(out)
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
        let table: String = r.get("table_name");
        let parse = |s: &str| super::table_io::parse_portable_row(&table, s, false);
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
        let parse = |s: &str| super::table_io::parse_portable_row(&tbl, s, false);
        out.push((
            tbl.clone(),
            op,
            old_s.as_deref().map(parse).transpose()?,
            new_s.as_deref().map(parse).transpose()?,
        ));
    }
    Ok(out)
}
