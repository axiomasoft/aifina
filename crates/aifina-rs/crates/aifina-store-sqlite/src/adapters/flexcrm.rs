//! Standalone sibling admission on the host's persistent writer.
pub mod attendance;
#[cfg(test)]
mod attendance_smoke;
pub mod attendance_sql;
use crate::standalone_db_opener::SqliteLifecycleHost;
use aifina_bridges::flexcrm::{
    Claim, Identity, Placement, RETENTION_MS, VerifiedLaunch, replayed, unavailable,
};
pub mod deals;
pub mod identity;
use aifina_core::{ActorId, ProblemDetails};
use aifina_org::tenancy_hierarchy::ExternalSystemCode;
use rusqlite::{Connection, params};

/// Require an accessible, migrated writer before enabling sibling authentication.
pub async fn check_registry(host: &SqliteLifecycleHost) -> Result<(), ProblemDetails> {
    let tx = host.begin_immediate_write().await.map_err(unavailable)?;
    tx.conn().map_err(unavailable)?.prepare("SELECT jti,expires_at_utc_ms,crm_policy_epoch,correlation_id FROM auth_jti_seen LIMIT 0").map_err(unavailable)?;
    tx.commit().map_err(unavailable)
}

/// Resolve all identity fields from one scoped snapshot.
pub async fn resolve(
    host: &SqliteLifecycleHost,
    scope: &Placement,
    launch: &VerifiedLaunch,
    now: i64,
) -> Result<ActorId, ProblemDetails> {
    let tx = host.begin_immediate_write().await.map_err(unavailable)?;
    if let Identity::Local(_, _, actor) = launch.identity() {
        let placed: bool = tx.conn().map_err(unavailable)?.query_row("SELECT EXISTS(SELECT 1 FROM core_organization WHERE id=?1 AND tenant_account_id=?2 AND deleted_at IS NULL)",
            [scope.org_id.as_str(),scope.tenant_id.as_str()], |row| row.get(0)).map_err(unavailable)?;
        return placed
            .then(|| actor.clone())
            .ok_or_else(aifina_bridges::flexcrm::denied);
    }
    let mut ids = Vec::new();
    {
        let mut stmt = tx
            .conn()
            .map_err(unavailable)?
            .prepare(identity::LINK_SQL)
            .map_err(unavailable)?;
        for (kind, key) in identity::keys(scope, &launch.claims().subject_id) {
            let rows = stmt
                .query_map(
                    params![
                        scope.org_id.as_str(),
                        kind,
                        key,
                        now,
                        ExternalSystemCode::parse("SIBLING")
                            .map_err(unavailable)?
                            .as_sql_str(),
                        scope.tenant_id.as_str()
                    ],
                    |row| {
                        Ok((
                            row.get(0)?,
                            row.get(1)?,
                            row.get(2)?,
                            row.get(3)?,
                            row.get(4)?,
                            row.get(5)?,
                            row.get(6)?,
                        ))
                    },
                )
                .map_err(unavailable)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(unavailable)?;
            ids.push(identity::resolve(scope, rows, kind, key, now)?);
        }
    }
    tx.commit().map_err(unavailable)?;
    identity::actor(scope, &ids)
}

fn claim_in_tx(db: &Connection, claim: &Claim<'_>, now: i64) -> Result<(), ProblemDetails> {
    if db.is_autocommit() {
        return Err(unavailable("sibling claim requires a writer transaction"));
    }
    let expiry = now
        .checked_add(RETENTION_MS)
        .ok_or_else(|| unavailable("clock overflow"))?;
    const UPSERT: &str = "INSERT INTO auth_jti_seen
        (jti,expires_at_utc_ms,crm_policy_epoch,correlation_id) VALUES(?1,?2,?3,?4)
        ON CONFLICT(jti) DO UPDATE SET crm_policy_epoch=excluded.crm_policy_epoch,
        correlation_id=excluded.correlation_id, expires_at_utc_ms=excluded.expires_at_utc_ms
        WHERE auth_jti_seen.expires_at_utc_ms <= ?5";
    let count = db
        .execute(
            UPSERT,
            params![
                claim.jti,
                expiry,
                claim.crm_policy_epoch.to_string(),
                claim.correlation_id.as_str(),
                now
            ],
        )
        .map_err(unavailable)?;
    if count != 1 {
        return Err(replayed());
    }
    db.execute(
        "DELETE FROM auth_jti_seen WHERE jti IN (SELECT jti FROM auth_jti_seen
        WHERE expires_at_utc_ms<=?1 ORDER BY expires_at_utc_ms LIMIT 32)",
        [now],
    )
    .map_err(unavailable)?;
    Ok(())
}

/// Commit before passing the authenticated context to a dispatcher.
pub async fn claim(
    host: &SqliteLifecycleHost,
    claim: &Claim<'_>,
    now: i64,
) -> Result<(), ProblemDetails> {
    let tx = host.begin_immediate_write().await.map_err(unavailable)?;
    claim_in_tx(tx.conn().map_err(unavailable)?, claim, now)?;
    tx.commit().map_err(unavailable)
}

#[cfg(test)]
mod sibling_replay_smoke {
    use super::*;
    #[test]
    fn one_claim_across_two_handles() -> Result<(), Box<dyn std::error::Error>> {
        let file = tempfile::NamedTempFile::new()?;
        let mut first = Connection::open(file.path())?;
        let mut second = Connection::open(file.path())?;
        first.execute_batch(&aifina_schema_gen::flexcrm::replay_schema(false)?)?;
        let correlation = aifina_core::CommandReceiptId::generate();
        let claim = Claim {
            jti: "launch",
            crm_policy_epoch: 7,
            correlation_id: &correlation,
        };
        let attempt = |db: &mut Connection, now| {
            let tx = db
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(unavailable)?;
            claim_in_tx(&tx, &claim, now)?;
            tx.commit().map_err(unavailable)
        };
        attempt(&mut first, 1000)?;
        let err = attempt(&mut second, 60_999).unwrap_err();
        assert_eq!(
            (err.status, err.code.as_str()),
            (401, "aifina.auth.sibling_token_replayed")
        );
        attempt(&mut second, 61_000)?;
        Ok(())
    }
}
