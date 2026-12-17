//! Physical replay in a second PGDATA inside the one disposable container.
use super::*;
use aifina_store_pg::{PgSemanticQuery, PgStoreError, ReadRouteTarget};
use std::process::Command;

pub(super) fn postgres(pg: &TestPg19, script: &str) -> Check {
    let out = Command::new("docker")
        .args([
            "exec",
            "-u",
            "postgres",
            pg.container_name(),
            "sh",
            "-ec",
            script,
        ])
        .output()?;
    if !out.status.success() {
        return Err(format!(
            "pg_ctl: {} {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
        .into());
    }
    Ok(())
}
pub(super) fn port(pg: &TestPg19) -> Check<u16> {
    let out = Command::new("docker")
        .args(["port", pg.container_name(), "5433/tcp"])
        .output()?;
    assert!(out.status.success());
    Ok(String::from_utf8(out.stdout)?
        .trim()
        .parse::<std::net::SocketAddr>()?
        .port())
}

pub(super) async fn exercise(
    pg: &TestPg19,
    pool: &PgPool,
    bus: &crate::pg_session::SessionBus,
    owner: &TenantCtx,
) -> Check<Issued> {
    postgres(pg,"case $(stat -f -c %T /var/lib/postgresql) in tmpfs|ramfs) exit 1;; esac
    pg_basebackup -U postgres -h /var/run/postgresql -D /var/lib/postgresql/replay -R -c fast
    pg_ctl -D /var/lib/postgresql/replay -o '-p 5433 -c jit=off' -l /var/lib/postgresql/replay.log -w start || { cat /var/lib/postgresql/replay.log; exit 1; }")?;
    let port = port(pg)?;
    let connect = async |user, pw| {
        PgPool::connect(&format!("postgres://{user}:{pw}@127.0.0.1:{port}/{DB}")).await
    };
    let control = connect("postgres", "metadata_admin").await?;
    let ro = connect("aifina_runtime", "metadata_runtime").await?;
    let router = placement(pool, &[owner]);
    let mut route = router.resolve(OWNER).await?;
    route.ro_pool = ro.clone();
    router.seed_l1_route(route);
    let q = PgSemanticQuery::new(router.clone());
    let c = reader(owner, A, false);
    let position = async || -> Check<String> {
        Ok(
            sqlx::query_scalar("SELECT pg_current_wal_flush_lsn()::text")
                .fetch_one(pool)
                .await?,
        )
    };
    let prove = async |lsn: &str, target: ReadRouteTarget| -> Check {
        let (recovery, route) = router
            .execute_consistent_read(&c, A, false, Some(lsn), 30000, |tx| {
                Box::pin(async move {
                    sqlx::query_scalar::<_, bool>("SELECT pg_is_in_recovery()")
                        .fetch_one(tx.conn())
                        .await
                        .map_err(|e| PgStoreError::Backend(e.to_string()))
                })
            })
            .await?;
        assert_eq!(route, target);
        assert_eq!(recovery, target == ReadRouteTarget::StandbyReplica);
        Ok(())
    };
    let old = position().await?;
    // A flush position can fall on the first byte of a new WAL page.
    // Publish a real audited read beyond it before waiting for replay.
    full(
        q.execute(owner, request(8, false, false)).await?,
        8,
        false,
        100,
    )?;
    prove(&old, ReadRouteTarget::StandbyReplica).await?;
    sqlx::query("SELECT pg_wal_replay_pause()")
        .execute(&control)
        .await?;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !sqlx::query_scalar::<_, bool>("SELECT pg_get_wal_replay_pause_state()='paused'")
            .fetch_one(&control)
            .await?
        {
            tokio::task::yield_now().await;
        }
        Ok::<_, sqlx::Error>(())
    })
    .await??;
    let last = send(bus, owner, last()?).await?;
    let new = position().await?;
    assert_ne!(old, new);
    full(
        q.execute(owner, request(8, false, false)).await?,
        8,
        false,
        100,
    )?;
    let run = async |lsn: &str, amount| -> Check {
        let mut r = request(10, false, true);
        r.filters["minWalLsn"] = lsn.into();
        sealed(q.execute(&c, r).await?, amount)
    };
    run(&old, None).await?;
    let start = std::time::Instant::now();
    run(&new, Some(100)).await?;
    let elapsed = start.elapsed().as_millis();
    assert!(elapsed >= 450, "skipped WAL barrier: {elapsed}");
    eprintln!("paused standby fallback {elapsed}ms");
    let primary = PgSemanticQuery::new(placement(pool, &[owner]));
    sealed(
        primary.execute(&c, request(10, false, true)).await?,
        Some(100),
    )?;
    let mut strict = request(10, false, false);
    strict.filters["minWalLsn"] = new.as_str().into();
    problem(
        q.execute(&c, strict)
            .await
            .err()
            .ok_or("fallback lost scope")?,
        403,
        PARTIAL,
    );
    sqlx::query("SELECT pg_wal_replay_resume()")
        .execute(&control)
        .await?;
    prove(&new, ReadRouteTarget::StandbyReplica).await?;
    run(&new, Some(100)).await?;
    ro.close().await;
    control.close().await;
    postgres(pg, "pg_ctl -D /var/lib/postgresql/replay -m fast -w stop")?;
    Ok(last)
}
