//! SQLite 3.54+ `STRICT` adapter implementing [`RegHubStoragePort`] (`chk_mf2_first_party_only`,
//! monotonic `plg_module_epoch` fencing, and `work_step_log` Barrier-4 parking & reconciliation).

use aifina_core::{OrgId, PrefixedUlid};
use aifina_reghub::{
    KillReason, ModuleEpochRecord, ModuleEpochState, PackageReleaseRecord, RegHubStoragePort,
    RegHubStoreError, WorkStepParkSummary, WorkStepRecord, WorkStepState,
};
use aifina_schema_gen::{DualDbDdlCompiler, reghub_tables};
use rusqlite::{Connection, OptionalExtension, params};

/// Installs all 10 `RegHub` tables on `conn` directly from `aifina-schema-gen` (`STRICT`).
pub fn install_reghub_tables(conn: &Connection) -> Result<(), RegHubStoreError> {
    for spec in reghub_tables::tables() {
        let ddl = DualDbDdlCompiler::compile_sqlite_strict(&spec)
            .map_err(|e| RegHubStoreError::Backend(e.to_string()))?;
        conn.execute_batch(&ddl)
            .map_err(|e| RegHubStoreError::Backend(e.to_string()))?;
    }
    Ok(())
}

/// SQLite `STRICT` implementation of [`RegHubStoragePort`].
pub struct SqliteRegHubStore<'a> {
    conn: &'a Connection,
}
impl<'a> SqliteRegHubStore<'a> {
    /// Wraps an open SQLite connection (`PRAGMA foreign_keys = ON` required).
    #[must_use]
    pub const fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }
}

fn map_err(err: rusqlite::Error) -> RegHubStoreError {
    let m = err.to_string();
    if m.contains("CONSTRAINT") || m.contains("CHECK") || m.contains("UNIQUE") {
        RegHubStoreError::ConstraintViolation(m)
    } else {
        RegHubStoreError::Backend(m)
    }
}

impl RegHubStoragePort for SqliteRegHubStore<'_> {
    fn insert_package_release(
        &self,
        slug: &str,
        vendor: &PrefixedUlid,
        name: &str,
        r: &PackageReleaseRecord,
    ) -> Result<(), RegHubStoreError> {
        self.conn
            .execute(
                "INSERT OR IGNORE INTO reghub_package_catalog (package_id,slug,vendor_id,display_name,tier,created_at_ms) VALUES (?1,?2,?3,?4,?5,?6)",
                params![r.package_id.as_str(), slug, vendor.as_str(), name, r.tier.as_str(), r.created_at_ms],
            )
            .map_err(map_err)?;
        self.conn
            .execute(
                "INSERT INTO reghub_package_release (release_id,package_id,version,tier,sandbox_kind,ui_isolation_mode,status,afpkg_sha256,created_at_ms) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                params![r.release_id.as_str(), r.package_id.as_str(), r.version, r.tier.as_str(), r.sandbox_kind.as_str(), r.ui_isolation_mode.as_str(), r.status.as_str(), r.afpkg_sha256, r.created_at_ms],
            )
            .map_err(map_err)?;
        Ok(())
    }

    fn advance_module_epoch(
        &self,
        module_id: &str,
        min_gen: u64,
        st: ModuleEpochState,
        rsn: Option<KillReason>,
        ts: i64,
    ) -> Result<ModuleEpochRecord, RegHubStoreError> {
        let g = i64::try_from(min_gen.max(1))
            .map_err(|_| RegHubStoreError::ConstraintViolation("generation overflow".into()))?;
        let (gen_out, s, r, t): (i64, String, String, i64) = self
            .conn
            .query_row(
                "INSERT INTO plg_module_epoch (module_id,generation,state,reason,updated_at_ms) VALUES (?1,?2,?3,?4,?5)
                 ON CONFLICT(module_id) DO UPDATE SET
                   generation=max(plg_module_epoch.generation,excluded.generation),
                   state=CASE WHEN plg_module_epoch.state='SECURITY_REVOKED' THEN 'SECURITY_REVOKED' ELSE excluded.state END,
                   reason=CASE WHEN plg_module_epoch.state='SECURITY_REVOKED' THEN 'SECURITY_REVOKED' ELSE excluded.reason END,
                   updated_at_ms=excluded.updated_at_ms
                 RETURNING generation,state,reason,updated_at_ms",
                params![module_id, g, st.as_str(), rsn.map_or("NONE", KillReason::as_str), ts],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .map_err(map_err)?;
        Ok(ModuleEpochRecord {
            module_id: module_id.into(),
            generation: u64::try_from(gen_out).unwrap_or(1),
            state: ModuleEpochState::from_db_str(&s),
            reason: KillReason::from_db_str(&r),
            updated_at_ms: t,
        })
    }

    fn assert_module_epoch_fresh(
        &self,
        module_id: &str,
        exp_gen: u64,
    ) -> Result<ModuleEpochRecord, RegHubStoreError> {
        let (g, st, rsn, ts): (i64, String, String, i64) = self
            .conn
            .query_row(
                "SELECT generation,state,reason,updated_at_ms FROM plg_module_epoch WHERE module_id=?1",
                params![module_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
            .map_err(map_err)?
            .ok_or_else(|| RegHubStoreError::NotFound(module_id.into()))?;
        let (live, state) = (
            u64::try_from(g).unwrap_or(1),
            ModuleEpochState::from_db_str(&st),
        );
        if state != ModuleEpochState::Active || live > exp_gen {
            return Err(RegHubStoreError::ModuleEpochStale(format!(
                "{module_id}: {live}>{exp_gen} ({st})"
            )));
        }
        Ok(ModuleEpochRecord {
            module_id: module_id.into(),
            generation: live,
            state,
            reason: KillReason::from_db_str(&rsn),
            updated_at_ms: ts,
        })
    }

    fn record_work_step(&self, s: &WorkStepRecord) -> Result<(), RegHubStoreError> {
        self.conn
            .execute(
                "INSERT INTO work_step_log (job_id,step_no,org_id,module_id,outbound_idem_key,payload_origin_release_sha,state,attempt_count,updated_at_ms) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                params![s.job_id.as_str(), s.step_no, s.org_id.to_string(), s.module_id, s.outbound_idem_key, s.payload_origin_release_sha, s.state.as_str(), s.attempt_count, s.updated_at_ms],
            )
            .map_err(map_err)?;
        Ok(())
    }

    fn park_module_work_steps(
        &self,
        org: &OrgId,
        mod_id: &str,
        _r: KillReason,
        ts: i64,
    ) -> Result<WorkStepParkSummary, RegHubStoreError> {
        let os = org.to_string();
        let parked_prepared = self.conn.execute("UPDATE work_step_log SET state='PARKED_BY_KILL_SWITCH',updated_at_ms=?3 WHERE org_id=?1 AND module_id=?2 AND state='PREPARED'", params![os, mod_id, ts]).map_err(map_err)? as u64;
        let parked_in_doubt = self.conn.execute("UPDATE work_step_log SET state='PARKED_IN_DOUBT',updated_at_ms=?3 WHERE org_id=?1 AND module_id=?2 AND state='SENT'", params![os, mod_id, ts]).map_err(map_err)? as u64;
        Ok(WorkStepParkSummary {
            parked_prepared,
            parked_in_doubt,
        })
    }

    fn reconcile_work_step_in_doubt(
        &self,
        org: &OrgId,
        idem: &str,
        acked: bool,
        revoked: &[&str],
        ts: i64,
    ) -> Result<WorkStepState, RegHubStoreError> {
        let os = org.to_string();
        let (st, sha): (String, String) = self
            .conn
            .query_row(
                "SELECT state,payload_origin_release_sha FROM work_step_log WHERE org_id=?1 AND outbound_idem_key=?2",
                params![os, idem],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(map_err)?
            .ok_or_else(|| RegHubStoreError::NotFound(idem.into()))?;
        if st != WorkStepState::ParkedInDoubt.as_str() {
            return Err(RegHubStoreError::ReconciliationBlocked(format!(
                "state={st}"
            )));
        }
        if revoked.iter().any(|s| s.eq_ignore_ascii_case(&sha)) {
            return Err(RegHubStoreError::ReconciliationBlocked(format!(
                "revoked {sha}"
            )));
        }
        let next = if acked {
            WorkStepState::Acked
        } else {
            WorkStepState::Prepared
        };
        self.conn
            .execute("UPDATE work_step_log SET state=?3,updated_at_ms=?4 WHERE org_id=?1 AND outbound_idem_key=?2", params![os, idem, next.as_str(), ts])
            .map_err(map_err)?;
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_reghub::{PackageTier, ReleaseStatus, SandboxKind, UiIsolationMode};
    use aifina_schema_gen::baseline_table_specs;

    #[test]
    fn sqlite_reghub_epoch_fence_and_parked_in_doubt() -> Result<(), Box<dyn std::error::Error>> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        let org_s = baseline_table_specs()
            .into_iter()
            .find(|t| t.name == "core_organization")
            .ok_or("org")?;
        conn.execute_batch(&DualDbDdlCompiler::compile_sqlite_strict(&org_s)?)?;
        install_reghub_tables(&conn)?;

        let (org, ten) = (
            OrgId::from_parts(1, 0, 1),
            PrefixedUlid::from_parts("ten", 1, 0, 1)?,
        );
        conn.execute("INSERT INTO core_organization (id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,tenant_account_id,placement_epoch,write_fence_state,settings) VALUES (?1,100,'T','RU','RUB','LEGAL_ENTITY',?2,1,'ACTIVE','{}')", params![org.to_string(), ten.as_str()])?;
        let (st, v, p, sha) = (
            SqliteRegHubStore::new(&conn),
            PrefixedUlid::from_parts("pty", 1, 0, 1)?,
            PrefixedUlid::from_parts("ext", 1, 0, 1)?,
            "b".repeat(64),
        );

        let mut rel = PackageReleaseRecord {
            release_id: PrefixedUlid::from_parts("ext", 1, 0, 2)?,
            package_id: p,
            version: "1.0.0".into(),
            tier: PackageTier::ThirdParty,
            sandbox_kind: SandboxKind::ThirdPartyWasm,
            ui_isolation_mode: UiIsolationMode::FirstPartyMf2,
            status: ReleaseStatus::Submitted,
            afpkg_sha256: sha.clone(),
            created_at_ms: 100,
        };
        assert!(matches!(
            st.insert_package_release("d", &v, "D", &rel),
            Err(RegHubStoreError::ConstraintViolation(_))
        ));
        rel.ui_isolation_mode = UiIsolationMode::Sep1865IframeWebview;
        rel.status = ReleaseStatus::Published;
        st.insert_package_release("d", &v, "D", &rel)?;

        assert_eq!(
            st.advance_module_epoch("ext.d", 1, ModuleEpochState::Active, None, 100)?
                .generation,
            1
        );
        st.assert_module_epoch_fresh("ext.d", 1)?;
        assert_eq!(
            st.advance_module_epoch("ext.d", 3, ModuleEpochState::Active, None, 110)?
                .generation,
            3
        );
        assert!(matches!(
            st.assert_module_epoch_fresh("ext.d", 2),
            Err(RegHubStoreError::ModuleEpochStale(_))
        ));
        let rv = st.advance_module_epoch(
            "ext.d",
            2,
            ModuleEpochState::SecurityRevoked,
            Some(KillReason::SecurityRevoked),
            120,
        )?;
        assert_eq!(
            (rv.generation, rv.state),
            (3, ModuleEpochState::SecurityRevoked)
        );
        assert_eq!(
            st.advance_module_epoch("ext.d", 4, ModuleEpochState::Active, None, 130)?
                .state,
            ModuleEpochState::SecurityRevoked
        );
        assert!(matches!(
            st.assert_module_epoch_fresh("ext.d", 4),
            Err(RegHubStoreError::ModuleEpochStale(_))
        ));

        let jid = PrefixedUlid::from_parts("job", 1, 0, 1)?;
        let mk_step = |step_no, idem: &str, state, attempt_count| WorkStepRecord {
            job_id: jid.clone(),
            step_no,
            org_id: org.clone(),
            module_id: "ext.d".into(),
            outbound_idem_key: idem.into(),
            payload_origin_release_sha: sha.clone(),
            state,
            attempt_count,
            updated_at_ms: 100,
        };
        st.record_work_step(&mk_step(0, "k1", WorkStepState::Prepared, 3))?;
        st.record_work_step(&mk_step(1, "k2", WorkStepState::Sent, 1))?;
        let sum = st.park_module_work_steps(&org, "ext.d", KillReason::SecurityRevoked, 200)?;
        assert_eq!((sum.parked_prepared, sum.parked_in_doubt), (1, 1));
        assert_eq!(
            conn.query_row(
                "SELECT attempt_count FROM work_step_log WHERE outbound_idem_key='k1'",
                [],
                |r| r.get::<_, i64>(0)
            )?,
            3
        );
        assert!(matches!(
            st.reconcile_work_step_in_doubt(&org, "k2", false, &[sha.as_str()], 300),
            Err(RegHubStoreError::ReconciliationBlocked(_))
        ));
        assert_eq!(
            st.reconcile_work_step_in_doubt(&org, "k2", true, &[], 300)?,
            WorkStepState::Acked
        );
        Ok(())
    }
}
