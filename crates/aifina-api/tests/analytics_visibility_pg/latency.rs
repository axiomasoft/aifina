//! Runtime-role turnover benchmark on a disposable, independently promoted PGDATA.
//! No host-wide cache eviction: discard only the stopped fixture's own clean files.
use super::*;
use aifina_core::jcs_sha256_hex;
use aifina_store_pg::{PerOrgTokenBucket, PgCommandBus, PgSemanticQuery};
use sqlx::Row;
use std::{sync::Arc, time::Instant};

const ROLLUP: &str =
    include_str!("../../../aifina-store-pg/sql/universal_journal/queries/analytics_turnover.sql");
const LOAD:&str="INSERT INTO rpt_bucket_delta(org_id,id,source_id,entry_id,book_code,period_id,
    account_version_id,currency,turnover_dr,turnover_cr,stripe,committed_seq,is_sensitive_entry,direction_id)
    SELECT $1,d.id,d.id,$2,'MGMT',$3,
       CASE WHEN i%2=0 THEN 'acv_01J00000000000000000000051' ELSE 'acv_01J00000000000000000000062' END,
       'USD',1-i%2,i%2,$4::bigint%16,$4,false,$5
    FROM generate_series($6::bigint,$7::bigint) i
    CROSS JOIN LATERAL (SELECT 'jln_'||lpad(i::text,26,'0') AS id) d";

/// The measured input is ten million turnover projection rows.
/// Each real two-leg anchor provides one pair. Extend those directions, accounts,
/// periods and entry policies in deterministic balanced pairs for the load test.
async fn load(admin: &PgPool, pool: &PgPool, c: &TenantCtx) -> Check {
    // Only the disposable promoted cluster gets unlogged projection storage.
    // Sample enough rows for the 0.01% period to be represented reliably.
    sqlx::raw_sql(
        "ALTER TABLE rpt_bucket_delta SET UNLOGGED;
        ALTER TABLE rpt_bucket_delta ALTER COLUMN period_id SET STATISTICS 1000",
    )
    .execute(admin)
    .await?;
    database::seed_pg_org_and_accounts(
        admin,
        c.tenant_id.as_str(),
        c.org_id.as_str(),
        1,
        "ACTIVE",
        false,
    )
    .await?;
    let mut tx = begin_write_tx(admin, &prologue(c)?).await?;
    sqlx::raw_sql(AssertSqlSafe(setup(&c.org_id)?))
        .execute(tx.conn())
        .await?;
    tx.commit().await?;
    let bus = PgCommandBus::new(placement(pool, &[c]), Arc::new(PerOrgTokenBucket::new()));
    let bus = pg_session::SessionBus::new(bus, placement(pool, &[c]))?;
    let small = send(&bus, c, posting(13, 1, 1, 1)?).await?;
    let large = send(&bus, c, posting(14, 1, 1, 1)?).await?;
    let insert = async |from: i64, to: i64| -> Check<u64> {
        let (entry, day, seq) = if from == 0 {
            (&small.0, "2026-03-13", 1_i64)
        } else {
            (&large.0, "2026-03-14", 2)
        };
        let mut tx = begin_write_tx(admin, &prologue(c)?).await?;
        let rows = sqlx::query(LOAD)
            .bind(c.org_id.as_str())
            .bind(entry)
            .bind(day)
            .bind(seq)
            .bind(A)
            .bind(from)
            .bind(to - 1)
            .execute(tx.conn())
            .await?
            .rows_affected();
        tx.commit().await?;
        Ok(rows)
    };
    let start = Instant::now();
    let mut tx = begin_read_tx(pool, &prologue(c)?).await?;
    let mut count: u64 =
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM rpt_bucket_delta WHERE org_id=$1")
            .bind(c.org_id.as_str())
            .fetch_one(tx.conn())
            .await?
            .try_into()?;
    tx.commit().await?;
    assert_eq!(count, 4);
    count += insert(0, 998).await?;
    // Bound the unlogged load to three small transactions in flight. Each
    // writer owns a disjoint range, with both legs of a pair in one batch.
    let range = async |first: i64, end: i64| -> Check<u64> {
        let mut rows = 0;
        for from in (first..end).step_by(10_000) {
            rows += insert(from, (from + 10_000).min(end)).await?;
        }
        Ok(rows)
    };
    for first in (998..9_999_996).step_by(1_000_000) {
        let (left, middle, right) = tokio::try_join!(
            range(first, first + 330_000),
            range(first + 330_000, first + 660_000),
            range(first + 660_000, (first + 1_000_000).min(9_999_996)),
        )?;
        count += left + middle + right;
        eprintln!("seeded {count} at {:?}", start.elapsed());
    }
    assert_eq!(count, 10_000_000);
    // Give the anti-join and restrictive policy subplans fresh statistics too.
    sqlx::raw_sql(
        "VACUUM (ANALYZE) rpt_bucket_delta, rpt_turnover_bucket,
        fin_journal_entry, fin_posting_group, fin_journal_sequence",
    )
    .execute(admin)
    .await?;
    sqlx::raw_sql("CHECKPOINT").execute(admin).await?;
    eprintln!(
        "seeded {count} in {:?}, fixture digest {}",
        start.elapsed(),
        jcs_sha256_hex(&(LOAD, 998, 9_999_996, A))?
    );
    Ok(())
}

fn inspect(node: &serde_json::Value, indexed: &mut bool) {
    if node["Relation Name"] == "rpt_bucket_delta" || node["Relation Name"] == "rpt_turnover_bucket"
    {
        let text = node.to_string();
        assert!(text.contains("org_id"), "unscoped projection scan");
        if node["Relation Name"] == "rpt_bucket_delta" {
            *indexed |= text.contains("rpt_delta_period_idx");
        }
    }
    if let Some(children) = node["Plans"].as_array() {
        for child in children {
            inspect(child, indexed);
        }
    }
}

async fn plans(pool: &PgPool, c: &TenantCtx) -> Check {
    let mut tx = begin_read_tx(pool, &prologue(c)?).await?;
    let settings:Vec<(String,String)>=sqlx::query_as("SELECT name,setting FROM pg_settings WHERE name IN
        ('server_version','shared_buffers','work_mem','jit','max_parallel_workers_per_gather','random_page_cost',
        'effective_cache_size','fsync','synchronous_commit','block_size') ORDER BY name").fetch_all(tx.conn()).await?;
    let indexes: Vec<String> = sqlx::query_scalar(
        "SELECT indexname FROM pg_indexes WHERE schemaname='public' AND tablename IN
        ('rpt_bucket_delta','rpt_turnover_bucket') ORDER BY indexname",
    )
    .fetch_all(tx.conn())
    .await?;
    eprintln!("settings={settings:?} indexes={indexes:?}");
    for grouping in ["ROLLUP", "CUBE"] {
        let sql = ROLLUP.replace("GROUP BY ROLLUP(", &format!("GROUP BY {grouping}("));
        let row = sqlx::query(AssertSqlSafe(format!("EXPLAIN (FORMAT JSON) {sql}")))
            .bind(c.org_id.as_str())
            .bind("MGMT")
            .bind("USD")
            .bind("2026-03-13")
            .bind("2026-03-13")
            .bind(2_i64)
            .fetch_one(tx.conn())
            .await?;
        let plan: serde_json::Value =
            serde_json::from_slice(row.try_get_raw(0)?.as_bytes().map_err(|e| e.to_string())?)?;
        let mut indexed = false;
        inspect(&plan[0]["Plan"], &mut indexed);
        assert!(indexed, "{grouping} missing scoped period index");
        assert!(plan.to_string().contains("Grouping Sets"));
        eprintln!("{grouping} EXPLAIN SHA256 {}", jcs_sha256_hex(&plan)?);
    }
    tx.commit().await?;
    Ok(())
}

async fn sample(q: &PgSemanticQuery, c: &TenantCtx, cube: bool) -> Check<u128> {
    let query = request(13, cube, false);
    let start = Instant::now();
    let page = q.execute(c, query).await?;
    let us = start.elapsed().as_micros();
    full(page, 13, cube, 500)?;
    Ok(us)
}

fn p95(values: &mut [u128]) -> u128 {
    values.sort_unstable();
    values[(values.len() * 95).div_ceil(100) - 1]
}

// Do not start a cold trial during an unrelated I/O storm. Check host pressure
// before timing, never discard or retry a measured observation.
async fn wait_for_quiet_storage() -> Check {
    let path = std::path::Path::new("/proc/pressure/io");
    if path.exists() {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(1));
        tokio::time::timeout(std::time::Duration::from_secs(300), async {
            loop {
                interval.tick().await;
                let pressure = std::fs::read_to_string(path)?;
                let percent = pressure
                    .strip_prefix("some avg10=")
                    .and_then(|v| v.split_once('.'))
                    .ok_or("missing Linux I/O pressure")?
                    .0;
                if percent.parse::<u32>()? == 0 {
                    return Ok::<_, Box<dyn std::error::Error>>(());
                }
            }
        })
        .await??;
    }
    Ok(())
}

pub(super) async fn measure(pg: &TestPg19) -> Check {
    let c = TenantCtx {
        org_id: OrgId::from_parts(1_770_000_000_000, 0, 23),
        ..ctx()
    };
    let port = standby::port(pg)?;
    let runtime = format!("postgres://aifina_runtime:metadata_runtime@127.0.0.1:{port}/{DB}");
    standby::postgres(
        pg,
        "pg_ctl -D /var/lib/postgresql/replay -o '-p 5433 -c jit=off' -l /var/lib/postgresql/replay.log -w start
        pg_ctl -D /var/lib/postgresql/replay -w promote",
    )?;
    let admin = PgPool::connect(&format!(
        "postgres://postgres:metadata_admin@127.0.0.1:{port}/{DB}"
    ))
    .await?;
    let pool = PgPool::connect(&runtime).await?;
    load(&admin, &pool, &c).await?;
    let oid: i64 =
        sqlx::query_scalar("SELECT oid::bigint FROM pg_database WHERE datname=current_database()")
            .fetch_one(&admin)
            .await?;
    admin.close().await;
    plans(&pool, &c).await?;
    let q = PgSemanticQuery::new(placement(&pool, &[&c]));
    problem(
        q.execute(&c, request(14, false, false))
            .await
            .err()
            .ok_or("oversized scan")?,
        422,
        "aifina.analytics.cost_ceiling_exceeded",
    );
    pool.close().await;
    // Stop cleanly to retain the unlogged data. Evict only the disposable
    // cluster's own files before starting a fresh postmaster for each trial.
    standby::postgres(
        pg,
        "pg_ctl -D /var/lib/postgresql/replay -m fast -w stop
        find /var/lib/postgresql/replay -type f -size +0c -exec sync {} +",
    )?;
    let mut cold = Vec::new();
    for i in 0..30 {
        standby::postgres(pg, &format!(
            "find /var/lib/postgresql/replay/base/{oid} -type f -size +0c -exec sh -ec 'for f do dd if=\"$f\" iflag=nocache count=0 status=none; done' sh {{}} +
            pg_ctl -D /var/lib/postgresql/replay -o '-p 5433 -c jit=off' -l /var/lib/postgresql/replay.log -w start"
        ))?;
        if i % 5 == 0 {
            eprintln!("cold reset {i}/30");
        }
        let pool = PgPool::connect(&runtime).await?;
        // A reset itself can take seconds. Require less than 1% host I/O
        // pressure at the point of admission, after the cold pool connects.
        wait_for_quiet_storage().await?;
        cold.push(
            sample(
                &PgSemanticQuery::new(placement(&pool, &[&c])),
                &c,
                i % 2 == 1,
            )
            .await?,
        );
        pool.close().await;
        if i < 29 {
            standby::postgres(pg, "pg_ctl -D /var/lib/postgresql/replay -m fast -w stop")?;
        }
    }
    let pool = PgPool::connect(&runtime).await?;
    let q = PgSemanticQuery::new(placement(&pool, &[&c]));
    for i in 0..5 {
        sample(&q, &c, i % 2 == 1).await?;
    }
    let mut warm = Vec::new();
    for i in 0..100 {
        warm.push(sample(&q, &c, i % 2 == 1).await?);
    }
    pool.close().await;
    standby::postgres(pg, "pg_ctl -D /var/lib/postgresql/replay -m fast -w stop")?;
    eprintln!("cold_us={cold:?} warm_us={warm:?}");
    let (cold, warm) = (p95(&mut cold), p95(&mut warm));
    eprintln!("nearest-rank p95 cold={cold}us warm={warm}us");
    assert!(cold <= 150_000 && warm <= 150_000);
    Ok(())
}
