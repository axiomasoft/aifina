//! Read routing and WAL consistency on PostgreSQL standby connections.

use super::{
    AssertSqlSafe, BoxFuture, PgPool, PgStoreError, PlacementRouter, PoolConnection, Postgres,
    ReadRouteTarget, TenantCtx, TenantPrologueCtx, TenantTx, begin_read_tx_on_conn,
};

/// Validates strict PostgreSQL `pg_lsn` syntax (`^[0-9A-Fa-f]{1,8}/[0-9A-Fa-f]{1,8}$`).
#[must_use]
pub fn parse_valid_pg_lsn(lsn: &str) -> Option<(u32, u32)> {
    let (hi_s, lo_s) = lsn.split_once('/')?;
    if !(1..=8).contains(&hi_s.len()) || !(1..=8).contains(&lo_s.len()) {
        return None;
    }
    let hi = u32::from_str_radix(hi_s, 16).ok()?;
    let lo = u32::from_str_radix(lo_s, 16).ok()?;
    Some((hi, lo))
}

pub(super) fn lsn_to_u64(lsn: &str) -> Option<u64> {
    let (hi, lo) = parse_valid_pg_lsn(lsn)?;
    Some((u64::from(hi) << 32) | u64::from(lo))
}

/// Normalizes a PostgreSQL 19.0 WAL LSN against the 8 KiB WAL page-boundary bug (`v2/05 §5.1`).
///
/// If `(lsn % 8192) == 0`, advances the offset by 1 byte so `WAIT FOR LSN` never stalls on an
/// empty page header boundary.
#[must_use]
pub fn normalize_pg19_wal_lsn(lsn: &str) -> Option<String> {
    let (hi, lo) = parse_valid_pg_lsn(lsn)?;
    let full = (u64::from(hi) << 32) | u64::from(lo);
    let adjusted = if full.is_multiple_of(8192) {
        full.saturating_add(1)
    } else {
        full
    };
    let adj_hi = u32::try_from(adjusted >> 32).unwrap_or(hi);
    let adj_lo = u32::try_from(adjusted & 0xFFFF_FFFF).unwrap_or(lo);
    Some(format!("{adj_hi:X}/{adj_lo:X}"))
}

/// Acquires a consistent read connection for `min_commit_lsn`:
/// - On `ro_pool`, issues top-level `WAIT FOR LSN '<lsn>' WITH (MODE 'standby_replay', TIMEOUT '<timeout_ms>ms', NO_THROW);`
///   strictly BEFORE `BEGIN`.
/// - Returns `StandbyReplica` ONLY if `WAIT FOR LSN` returns `'success'`.
/// - On `'timeout'`, `'not in recovery'`, invalid LSN, or RO error, transparently falls back to `rw_pool` (`PrimaryFallback`).
pub async fn acquire_consistent_ro_or_primary(
    ro_pool: &PgPool,
    rw_pool: &PgPool,
    min_commit_lsn: Option<&str>,
    timeout_ms: u32,
) -> Result<(PoolConnection<Postgres>, ReadRouteTarget), PgStoreError> {
    if let Some(raw_lsn) = min_commit_lsn
        && let Some(lsn) = normalize_pg19_wal_lsn(raw_lsn)
        && let Ok(mut ro_conn) = ro_pool.acquire().await
    {
        // Strictly top-level BEFORE BEGIN (PG 19 forbids WAIT FOR LSN inside a transaction block).
        // Use Simple Query Protocol (`raw_sql`) so one-off LSN literals never pollute Odyssey's
        // prepared-statement cache.
        use sqlx::Row as _;
        let wait_sql = format!(
            "WAIT FOR LSN '{lsn}' WITH (MODE 'standby_replay', TIMEOUT '{timeout_ms}ms', NO_THROW);"
        );
        let status = sqlx::raw_sql(AssertSqlSafe(wait_sql))
            .fetch_one(&mut *ro_conn)
            .await
            .ok()
            .and_then(|row| row.try_get::<String, _>(0).ok());
        if status.as_deref() == Some("success") {
            return Ok((ro_conn, ReadRouteTarget::StandbyReplica));
        }
        drop(ro_conn);
    }

    let rw_conn = rw_pool
        .acquire()
        .await
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;
    Ok((rw_conn, ReadRouteTarget::PrimaryFallback))
}

impl PlacementRouter {
    /// Executes a consistent read transaction using `WAIT FOR LSN` (`MODE 'standby_replay'`,
    /// `TIMEOUT '500ms'`, `NO_THROW`) on `ro_pool` with transparent fallback to `rw_pool`.
    ///
    /// If the org's watermark is in `ForcePrimary` state (after a post-commit LSN capture error),
    /// bypasses the standby replica and routes directly to primary (`PrimaryFallback`).
    /// Otherwise takes the monotonic maximum of any explicit `min_commit_lsn` and the org's
    /// cached post-commit watermark (or falls back to primary if neither is valid).
    pub async fn execute_consistent_read<T, F>(
        &self,
        ctx: &TenantCtx,
        visible_direction_ids: &str,
        read_sensitive: bool,
        min_commit_lsn: Option<&str>,
        timeout_ms: u32,
        op: F,
    ) -> Result<(T, ReadRouteTarget), PgStoreError>
    where
        F: for<'tx, 'conn> FnOnce(
            &'tx mut TenantTx<'conn>,
        ) -> BoxFuture<'tx, Result<T, PgStoreError>>,
    {
        let org_id = ctx.org_id.as_str();
        let route = self.resolve(org_id).await?;
        let effective_lsn = if self.is_watermark_force_primary(org_id) {
            None
        } else {
            let cached = self.latest_post_commit_lsn(org_id);
            match min_commit_lsn {
                Some(raw_req) => normalize_pg19_wal_lsn(raw_req).map(|req_norm| match cached {
                    Some(cached_norm)
                        if lsn_to_u64(&cached_norm).unwrap_or(0)
                            > lsn_to_u64(&req_norm).unwrap_or(0) =>
                    {
                        cached_norm
                    }
                    _ => req_norm,
                }),
                None => cached,
            }
        };

        let (mut conn, target) = acquire_consistent_ro_or_primary(
            &route.ro_pool,
            &route.rw_pool,
            effective_lsn.as_deref(),
            timeout_ms,
        )
        .await?;

        let prologue = TenantPrologueCtx::from_tenant_ctx(
            ctx,
            route.placement_epoch,
            visible_direction_ids,
            read_sensitive,
            crate::cqrs_adapters::current_pg_sandbox_mode(),
        )?;
        let mut tx = begin_read_tx_on_conn(&mut conn, &prologue).await?;
        let res = op(&mut tx).await;
        match res {
            Ok(v) => {
                tx.commit().await?;
                Ok((v, target))
            }
            Err(e) => {
                let _ = tx.rollback().await;
                Err(e)
            }
        }
    }
}

#[cfg(test)]
mod failover_tests {
    use super::lsn_to_u64;

    /// Snapshot of a LAN Hub / PostgreSQL node used during confirmed-LSN leader failover checks.
    #[derive(Debug, Clone, PartialEq, Eq)]
    struct NodeReplicaState {
        node_id: String,
        confirmed_lsn: String,
        is_leader: bool,
    }

    /// Active seat-lease grant record tracked across leader failover.
    #[derive(Debug, Clone, PartialEq, Eq)]
    struct FailoverLeaseGrant {
        grant_id: String,
        holder_id: String,
        fencing_epoch: u64,
        confirmed_lsn: String,
    }

    /// Returns `true` only when `node` is the elected leader AND its confirmed WAL LSN
    /// is at least `required_lsn`. A lagging replica can never issue a seat lease grant.
    fn is_node_eligible_for_lease_grant(node: &NodeReplicaState, required_lsn: &str) -> bool {
        if !node.is_leader {
            return false;
        }
        match (lsn_to_u64(&node.confirmed_lsn), lsn_to_u64(required_lsn)) {
            (Some(node_lsn), Some(req_lsn)) => node_lsn >= req_lsn,
            _ => false,
        }
    }

    /// Selects the failover leader from `nodes` whose confirmed LSN is at least
    /// `min_confirmed_lsn`, picking the highest confirmed LSN (tie-break by `node_id`).
    fn select_failover_leader<'a>(
        nodes: &'a [NodeReplicaState],
        min_confirmed_lsn: &str,
    ) -> Option<&'a NodeReplicaState> {
        let min_lsn = lsn_to_u64(min_confirmed_lsn)?;
        nodes
            .iter()
            .filter_map(|n| {
                let lsn = lsn_to_u64(&n.confirmed_lsn)?;
                (lsn >= min_lsn).then_some((lsn, n))
            })
            .max_by(|(a_lsn, a), (b_lsn, b)| {
                a_lsn.cmp(b_lsn).then_with(|| b.node_id.cmp(&a.node_id))
            })
            .map(|(_, node)| node)
    }

    /// Reconciles active seat-lease grants after a lost response and leader switch so that
    /// strictly one grant remains active per `holder_id` (highest `fencing_epoch`, then
    /// highest confirmed LSN).
    fn reconcile_single_active_grant<'a>(
        grants: &'a [FailoverLeaseGrant],
        holder_id: &str,
    ) -> Option<&'a FailoverLeaseGrant> {
        grants
            .iter()
            .filter(|g| g.holder_id == holder_id)
            .filter_map(|g| lsn_to_u64(&g.confirmed_lsn).map(|lsn| (g.fencing_epoch, lsn, g)))
            .max_by(|(a_ep, a_lsn, a), (b_ep, b_lsn, b)| {
                a_ep.cmp(b_ep)
                    .then_with(|| a_lsn.cmp(b_lsn))
                    .then_with(|| b.grant_id.cmp(&a.grant_id))
            })
            .map(|(_, _, grant)| grant)
    }

    #[test]
    fn lagging_replica_cannot_issue_seat_lease_grant() {
        let leader_ok = NodeReplicaState {
            node_id: "hub-a".into(),
            confirmed_lsn: "0/1000200".into(),
            is_leader: true,
        };
        let lagging_leader = NodeReplicaState {
            node_id: "hub-b".into(),
            confirmed_lsn: "0/1000100".into(),
            is_leader: true,
        };
        let replica_caught_up = NodeReplicaState {
            node_id: "hub-c".into(),
            confirmed_lsn: "0/1000300".into(),
            is_leader: false,
        };

        assert!(is_node_eligible_for_lease_grant(&leader_ok, "0/1000200"));
        assert!(!is_node_eligible_for_lease_grant(
            &lagging_leader,
            "0/1000200"
        ));
        assert!(!is_node_eligible_for_lease_grant(
            &replica_caught_up,
            "0/1000200"
        ));
        assert!(!is_node_eligible_for_lease_grant(&leader_ok, "not-an-lsn"));
    }

    #[test]
    fn select_leader_prefers_highest_confirmed_lsn() {
        let nodes = vec![
            NodeReplicaState {
                node_id: "hub-b".into(),
                confirmed_lsn: "0/1000100".into(),
                is_leader: false,
            },
            NodeReplicaState {
                node_id: "hub-a".into(),
                confirmed_lsn: "0/1000400".into(),
                is_leader: false,
            },
            NodeReplicaState {
                node_id: "hub-c".into(),
                confirmed_lsn: "0/1000400".into(),
                is_leader: false,
            },
        ];

        let winner = select_failover_leader(&nodes, "0/1000200");
        assert_eq!(winner.map(|n| n.node_id.as_str()), Some("hub-a"));
        assert!(select_failover_leader(&nodes, "0/2000000").is_none());
    }

    #[test]
    fn single_grant_remains_active_after_lost_response_and_failover() {
        let grants = vec![
            FailoverLeaseGrant {
                grant_id: "gr_1".into(),
                holder_id: "usr_1".into(),
                fencing_epoch: 1,
                confirmed_lsn: "0/1000200".into(),
            },
            FailoverLeaseGrant {
                grant_id: "gr_2".into(),
                holder_id: "usr_1".into(),
                fencing_epoch: 2,
                confirmed_lsn: "0/1000300".into(),
            },
        ];

        let active = reconcile_single_active_grant(&grants, "usr_1");
        assert_eq!(active.map(|g| g.grant_id.as_str()), Some("gr_2"));
        assert!(reconcile_single_active_grant(&grants, "usr_unknown").is_none());
    }
}
