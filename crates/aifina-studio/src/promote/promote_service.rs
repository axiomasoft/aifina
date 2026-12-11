//! 3-phase online `PromoteToModuleService` (`Phase 1 -> Phase 2 -> Phase 3`) and `< 10 ms` rollback.

use aifina_core::ProblemDetails;

use crate::application::custom_report_compiler::ReportStorageRoute;
use crate::promote::PromoteStoragePort;
use crate::promote::cutover_verifier::{
    BACKFILL_MAX_BATCH_ROWS, CutoverSnapshot, advisory_lock_key_fnv1a32, bad_req,
    verify_cutover_parity,
};
use crate::promote::dual_write_router::{
    DualWriteStorageRouter, PromotionDescriptor, PromotionPhase, ReadFrom, StorageTier,
};
use crate::promote::physical_package_emitter::EmittedEntityTarget;

/// Parameters required to start Phase 1 (`expand + dual-write`) for one entity.
#[derive(Clone, Debug)]
pub struct PromoteStartRequest<'a> {
    /// Run ULID (`cst_01J...`).
    pub run_id: String,
    /// Tenant organization ULID (`org_01J...`).
    pub org_id: String,
    /// Sandbox branch flag.
    pub is_sandbox: bool,
    /// Owning Studio module key.
    pub module_key: &'a str,
    /// Strictly positive module epoch.
    pub promotion_epoch: i64,
    /// Start timestamp (Unix epoch ms).
    pub started_at_ms: i64,
}

/// Summary of Phase 2 cursor backfill (`ORDER BY id ASC COLLATE "C"`, `<= 500` rows/batch).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BackfillReport {
    /// Number of cursor batches processed.
    pub batches_processed: usize,
    /// Total source rows scanned from `cst_*`.
    pub rows_scanned: usize,
    /// Rows newly inserted into `plg_*` (excludes rows already written by Dual-Write).
    pub rows_inserted: usize,
}

/// Phase 2 cursor backfill worker enforcing `BACKFILL_MAX_BATCH_ROWS = 500` (`T07`).
#[derive(Clone, Copy, Debug)]
pub struct PromoteBackfillWorker {
    batch_size: usize,
}
impl PromoteBackfillWorker {
    /// Creates a worker bounded by `1..=BACKFILL_MAX_BATCH_ROWS` (`500`).
    pub fn new(batch_size: usize) -> Result<Self, ProblemDetails> {
        if batch_size == 0 || batch_size > BACKFILL_MAX_BATCH_ROWS {
            return Err(bad_req(
                "aifina.promote.invalid_batch_size",
                format!("batch_size={batch_size} > {BACKFILL_MAX_BATCH_ROWS}"),
                "Use batch_size in 1..=500.",
            ));
        }
        Ok(Self { batch_size })
    }
    /// Scans `cst_*` forward from `desc.backfill_watermark_id` with `ON CONFLICT DO NOTHING`.
    pub fn run_to_watermark<S: PromoteStoragePort>(
        &self,
        store: &mut S,
        desc: &mut PromotionDescriptor,
    ) -> Result<BackfillReport, ProblemDetails> {
        let mut r = BackfillReport::default();
        loop {
            let batch = store.fetch_cst_batch(
                desc,
                desc.backfill_watermark_id.as_deref(),
                self.batch_size,
            )?;
            if batch.is_empty() {
                break;
            }
            if batch.len() > self.batch_size {
                return Err(bad_req(
                    "aifina.promote.batch_limit_violated",
                    "batch > limit",
                    "Honor LIMIT <= 500.",
                ));
            }
            if batch.windows(2).any(|w| w[0].id >= w[1].id) {
                return Err(bad_req(
                    "aifina.promote.unsorted_cursor_batch",
                    "unsorted cursor",
                    "Order by id ASC COLLATE \"C\".",
                ));
            }
            r.rows_inserted += store.backfill_insert_do_nothing(desc, &batch)?;
            desc.backfill_watermark_id = batch.last().map(|row| row.id.clone());
            r.batches_processed += 1;
            r.rows_scanned += batch.len();
        }
        Ok(r)
    }
}

/// Successful Phase 3 cutover outcome with verified triple-parity snapshots and new read route.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CutoverOutcome {
    /// Post-cutover `CustomReport` / `SemanticQuery` route (`PluginPhysical`).
    pub route: ReportStorageRoute,
    /// Verified `cst_*` snapshot (now retained in read-only quarantine).
    pub cst_snapshot: CutoverSnapshot,
    /// Verified `plg_<short>_<uid8>` snapshot.
    pub plg_snapshot: CutoverSnapshot,
}

/// Orchestrates online 3-phase `Promote to Code Module` transitions and `< 10 ms` rollback.
#[derive(Clone, Copy, Debug)]
pub struct PromoteToModuleService {
    batch_size: usize,
}
impl PromoteToModuleService {
    /// Creates the service with a `T07`-safe backfill batch size (`<= 500`).
    pub fn new(batch_size: usize) -> Result<Self, ProblemDetails> {
        let _ = PromoteBackfillWorker::new(batch_size)?;
        Ok(Self { batch_size })
    }
    /// Phase 1: expands `plg_<short>_<uid8>`, activates `dual_write_promoting`, keeps `read_from = cst`.
    pub fn start_phase1_expand<S: PromoteStoragePort>(
        &self,
        store: &mut S,
        req: PromoteStartRequest<'_>,
        target: &EmittedEntityTarget,
    ) -> Result<PromotionDescriptor, ProblemDetails> {
        let desc = PromotionDescriptor {
            run_id: req.run_id,
            org_id: req.org_id,
            is_sandbox: req.is_sandbox,
            module_key: req.module_key.into(),
            entity_key: format!("{}.{}", req.module_key, target.logical_key),
            ir_uid: target.ir_uid.clone(),
            physical_table_name: target.physical_table_name.clone(),
            promotion_epoch: req.promotion_epoch,
            phase: PromotionPhase::Phase1ExpandDualWrite,
            from_tier: StorageTier::ZeroDdlCst,
            to_tier: StorageTier::PluginPhysical,
            read_from: ReadFrom::Cst,
            backfill_watermark_id: None,
            xor_sha256_cst: [0; 32],
            xor_sha256_plg: [0; 32],
            pre_cutover_xor_sha256: None,
            post_cutover_xor_sha256: None,
            started_at_ms: req.started_at_ms,
            cutover_at_ms: None,
        };
        store.expand_physical_table(&desc, &target.ddl)?;
        store.record_promote_state(
            &desc,
            &target.logical_key,
            &target.entity_kind,
            StorageTier::DualWritePromoting,
        )?;
        Ok(desc)
    }
    /// Phase 2: runs cursor backfill (`<= 500`/batch) with `ON CONFLICT DO NOTHING`.
    pub fn run_phase2_backfill<S: PromoteStoragePort>(
        &self,
        store: &mut S,
        desc: &mut PromotionDescriptor,
        target: &EmittedEntityTarget,
    ) -> Result<BackfillReport, ProblemDetails> {
        let report = PromoteBackfillWorker::new(self.batch_size)?.run_to_watermark(store, desc)?;
        desc.phase = PromotionPhase::Phase2BackfillVerified;
        store.record_promote_state(
            desc,
            &target.logical_key,
            &target.entity_kind,
            StorageTier::DualWritePromoting,
        )?;
        Ok(report)
    }
    /// Phase 3: acquires `pg_advisory_xact_lock`, drains tail, verifies triple parity, cuts over or rolls back.
    pub fn execute_phase3_cutover<S: PromoteStoragePort>(
        &self,
        store: &mut S,
        desc: &mut PromotionDescriptor,
        target: &EmittedEntityTarget,
        cutover_at_ms: i64,
    ) -> Result<CutoverOutcome, ProblemDetails> {
        store.acquire_entity_xact_lock(
            &desc.org_id,
            &desc.ir_uid,
            advisory_lock_key_fnv1a32(&desc.org_id, &desc.ir_uid),
        )?;
        let _ = PromoteBackfillWorker::new(self.batch_size)?.run_to_watermark(store, desc)?;
        let (cst, plg) = store.compute_snapshots(desc)?;
        if let Err(err) = verify_cutover_parity(&cst, &plg) {
            let _ = self.abort_and_rollback(store, desc, &err.code, target)?;
            return Err(err);
        }
        desc.phase = PromotionPhase::Phase3CutoverComplete;
        desc.read_from = ReadFrom::Plg;
        desc.xor_sha256_cst = cst.xor_sha256;
        desc.xor_sha256_plg = plg.xor_sha256;
        desc.pre_cutover_xor_sha256 = Some(cst.xor_sha256);
        desc.post_cutover_xor_sha256 = Some(plg.xor_sha256);
        desc.cutover_at_ms = Some(cutover_at_ms);
        store.commit_cutover(desc, &cst, &plg, cutover_at_ms)?;
        Ok(CutoverOutcome {
            route: DualWriteStorageRouter::route_read(desc),
            cst_snapshot: cst,
            plg_snapshot: plg,
        })
    }
    /// Immediately rolls back `storage_tier -> zero_ddl_cst` (`read_from = cst`, `ROLLED_BACK`).
    pub fn abort_and_rollback<S: PromoteStoragePort>(
        &self,
        store: &mut S,
        desc: &mut PromotionDescriptor,
        reason_code: &str,
        target: &EmittedEntityTarget,
    ) -> Result<ReportStorageRoute, ProblemDetails> {
        desc.phase = PromotionPhase::RolledBack;
        desc.read_from = ReadFrom::Cst;
        store.rollback_to_zero_ddl(desc, reason_code)?;
        store.record_promote_state(
            desc,
            &target.logical_key,
            &target.entity_kind,
            StorageTier::ZeroDdlCst,
        )?;
        Ok(DualWriteStorageRouter::route_read(desc))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::{
        bundle_service::{AxiomaIrBundle, IR_SCHEMA},
        custom_report_compiler::CustomReport,
    };
    use crate::promote::{PluginPhysicalPackageEmitter, PromotedRowPayload, xor_accumulate_row};
    use aifina_core::canonicalize_jcs_bytes;
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use ed25519_dalek::{Signer, SigningKey};
    use serde_json::{Value, json};
    use std::{collections::BTreeMap, time::Instant};

    #[derive(Default)]
    struct MockStore {
        cst: BTreeMap<String, PromotedRowPayload>,
        plg: BTreeMap<String, PromotedRowPayload>,
        tier: Option<StorageTier>,
        drift: i64,
    }
    impl PromoteStoragePort for MockStore {
        fn expand_physical_table(
            &mut self,
            _: &PromotionDescriptor,
            _: &aifina_schema_gen::promote_ddl::CompiledPromoteDdl,
        ) -> Result<(), ProblemDetails> {
            Ok(())
        }
        fn record_promote_state(
            &mut self,
            _: &PromotionDescriptor,
            _: &str,
            _: &str,
            t: StorageTier,
        ) -> Result<(), ProblemDetails> {
            self.tier = Some(t);
            Ok(())
        }
        fn dual_write_record(
            &mut self,
            _: &PromotionDescriptor,
            r: &PromotedRowPayload,
        ) -> Result<(), ProblemDetails> {
            self.cst.insert(r.id.clone(), r.clone());
            self.plg.insert(r.id.clone(), r.clone());
            Ok(())
        }
        fn fetch_cst_batch(
            &self,
            _: &PromotionDescriptor,
            after: Option<&str>,
            lim: usize,
        ) -> Result<Vec<PromotedRowPayload>, ProblemDetails> {
            Ok(self
                .cst
                .values()
                .filter(|r| after.is_none_or(|a| r.id.as_str() > a))
                .take(lim)
                .cloned()
                .collect())
        }
        fn backfill_insert_do_nothing(
            &mut self,
            _: &PromotionDescriptor,
            rows: &[PromotedRowPayload],
        ) -> Result<usize, ProblemDetails> {
            let mut n = 0;
            for r in rows {
                if !self.plg.contains_key(&r.id) {
                    self.plg.insert(r.id.clone(), r.clone());
                    n += 1;
                }
            }
            Ok(n)
        }
        fn acquire_entity_xact_lock(
            &mut self,
            _: &str,
            _: &str,
            _: i64,
        ) -> Result<(), ProblemDetails> {
            Ok(())
        }
        fn compute_snapshots(
            &self,
            _: &PromotionDescriptor,
        ) -> Result<(CutoverSnapshot, CutoverSnapshot), ProblemDetails> {
            let snap = |m: &BTreeMap<String, PromotedRowPayload>, d: i64| {
                m.values().fold(
                    CutoverSnapshot {
                        total_amount_minor: i128::from(d),
                        ..Default::default()
                    },
                    |mut s, r| {
                        s.row_count += 1;
                        s.total_amount_minor += i128::from(r.amount_minor);
                        xor_accumulate_row(&mut s.xor_sha256, &r.id, r.data_jcs.as_bytes());
                        s
                    },
                )
            };
            Ok((snap(&self.cst, 0), snap(&self.plg, self.drift)))
        }
        fn commit_cutover(
            &mut self,
            _: &PromotionDescriptor,
            _: &CutoverSnapshot,
            _: &CutoverSnapshot,
            _: i64,
        ) -> Result<(), ProblemDetails> {
            self.tier = Some(StorageTier::PluginPhysical);
            Ok(())
        }
        fn rollback_to_zero_ddl(
            &mut self,
            _: &PromotionDescriptor,
            _: &str,
        ) -> Result<(), ProblemDetails> {
            self.tier = Some(StorageTier::ZeroDdlCst);
            Ok(())
        }
    }

    fn sign_ir(
        mut v: Value,
        key: &SigningKey,
    ) -> Result<AxiomaIrBundle, Box<dyn std::error::Error>> {
        let digest = AxiomaIrBundle::parse(&canonicalize_jcs_bytes(&v)?)?.ast_digest()?;
        let att = &mut v["publishGates"]["attestation"];
        att["bundleAstSha256"] = digest.into();
        att.as_object_mut().ok_or("att")?.remove("signatureEd25519");
        att["signatureEd25519"] = STANDARD
            .encode(key.sign(&canonicalize_jcs_bytes(att)?).to_bytes())
            .into();
        Ok(AxiomaIrBundle::parse(&canonicalize_jcs_bytes(&v)?)?)
    }

    #[test]
    fn promote_3phase_emitter_xor_cutover_and_rollback() -> Result<(), Box<dyn std::error::Error>> {
        let mut base = serde_json::from_str::<Value>(IR_SCHEMA)?["examples"][0].clone();
        base["pages"][0]["visibleRules"] = json!({"available":"doc.fuel_cost_minor > 0"});
        let dep_uid = base["catalogs"][0]["fields"][1]["irUid"]
            .as_str()
            .ok_or("uid")?
            .to_owned();
        base["keyLedger"]["entries"][&dep_uid]["state"] = "deprecated_readonly".into();
        let key = SigningKey::from_bytes(&[23; 32]);
        let trusted = BTreeMap::from([("axioma_ir_gate_v2".into(), key.verifying_key())]);
        let bundle = sign_ir(base.clone(), &key)?;

        let pkg = PluginPhysicalPackageEmitter.emit(&bundle, &trusted, 3)?;
        let doc_t = pkg
            .entities
            .iter()
            .find(|e| e.entity_kind == "document")
            .ok_or("doc")?;
        let cat_t = pkg
            .entities
            .iter()
            .find(|e| e.entity_kind == "catalog")
            .ok_or("cat")?;
        assert_eq!(cat_t.physical_table_name, "plg_acme_fleet_00000001");
        assert!(
            pkg.rust_lib_rs.contains("#![forbid(unsafe_code)]")
                && pkg.rust_lib_rs.contains("INFRA_RETRYABLE")
                && pkg.ui_schema_v2_json.contains("aifina.ui.schema.v2")
                && pkg.ir_keys_json.contains("deprecated_readonly")
                && cat_t.ddl.pg19_sql.contains("dep_")
        );

        let cat_uid = base["catalogs"][0]["irUid"]
            .as_str()
            .ok_or("cat_uid")?
            .to_owned();
        base["catalogs"][0]["key"] = "fleet_unit".into();
        base["keyLedger"]["entries"][&cat_uid]["symbol"] = "fleet_unit".into();
        let r_cat = PluginPhysicalPackageEmitter
            .emit(&sign_ir(base, &key)?, &trusted, 3)?
            .entities
            .into_iter()
            .find(|e| e.ir_uid == cat_uid)
            .ok_or("rc")?;
        assert!(
            r_cat.physical_table_name == cat_t.physical_table_name
                && !r_cat.ddl.pg19_sql.contains("RENAME")
        );

        let (mut a, mut b) = ([0u8; 32], [0u8; 32]);
        xor_accumulate_row(&mut a, "cst_01J9Z8Y7X6W5V4T3S2R1Q0P9N1", br#"{"m":"1"}"#);
        xor_accumulate_row(&mut a, "cst_01J9Z8Y7X6W5V4T3S2R1Q0P9N2", br#"{"m":"2"}"#);
        xor_accumulate_row(&mut b, "cst_01J9Z8Y7X6W5V4T3S2R1Q0P9N2", br#"{"m":"2"}"#);
        xor_accumulate_row(&mut b, "cst_01J9Z8Y7X6W5V4T3S2R1Q0P9N1", br#"{"m":"1"}"#);
        assert_eq!(a, b);
        let s0 = CutoverSnapshot {
            row_count: 2,
            total_amount_minor: 300,
            xor_sha256: a,
        };
        verify_cutover_parity(&s0, &s0)?;
        let mut fl = a;
        fl[0] ^= 1;
        for (bad, code) in [
            (
                CutoverSnapshot {
                    row_count: 1,
                    ..s0.clone()
                },
                "aifina.promote.row_count_mismatch",
            ),
            (
                CutoverSnapshot {
                    total_amount_minor: 301,
                    ..s0.clone()
                },
                "aifina.promote.amount_sum_mismatch",
            ),
            (
                CutoverSnapshot {
                    xor_sha256: fl,
                    ..s0.clone()
                },
                "aifina.promote.xor_digest_mismatch",
            ),
        ] {
            assert_eq!(
                verify_cutover_parity(&s0, &bad).err().ok_or(code)?.code,
                code
            );
        }

        let svc = PromoteToModuleService::new(2)?;
        let mut store = MockStore::default();
        for (s, amt) in [("N1", 100), ("N2", 250), ("N3", 400)] {
            let id = format!("cst_01J9Z8Y7X6W5V4T3S2R1Q0P9{s}");
            store.cst.insert(
                id.clone(),
                PromotedRowPayload {
                    id,
                    entity_key: "acme.fleet.waybill".into(),
                    amount_minor: amt,
                    currency: "USD".into(),
                    data_jcs: format!(
                        r#"{{"fuel_cost_minor":{{"currency":"USD","minor":"{amt}"}}}}"#
                    ),
                    updated_at_ms: 100,
                },
            );
        }
        let req = |s: &str, ep, ts| PromoteStartRequest {
            run_id: format!("cst_01J9Z8Y7X6W5V4T3S2R1Q0P9{s}"),
            org_id: "org_01J9Z8Y7X6W5V4T3S2R1Q0P9A1".into(),
            is_sandbox: false,
            module_key: "acme.fleet",
            promotion_epoch: ep,
            started_at_ms: ts,
        };
        let mut d1 = svc.start_phase1_expand(&mut store, req("A0", 3, 1000), doc_t)?;
        assert!(matches!(
            CustomReport::compile(&bundle, "fleet_fuel_burn_report", true)?
                .with_storage_route(DualWriteStorageRouter::route_read(&d1))
                .storage_route(),
            ReportStorageRoute::ZeroDdlCst { .. }
        ));
        assert_eq!(
            svc.run_phase2_backfill(&mut store, &mut d1, doc_t)?
                .batches_processed,
            2
        );
        let out = svc.execute_phase3_cutover(&mut store, &mut d1, doc_t, 2000)?;
        assert!(matches!(
            CustomReport::compile(&bundle, "fleet_fuel_burn_report", true)?
                .with_storage_route(out.route)
                .storage_route(),
            ReportStorageRoute::PluginPhysical { .. }
        ));

        store.drift = 1;
        let mut d2 = svc.start_phase1_expand(&mut store, req("B0", 4, 3000), doc_t)?;
        let t0 = Instant::now();
        let err = svc
            .execute_phase3_cutover(&mut store, &mut d2, doc_t, 3100)
            .err()
            .ok_or("drift")?;
        assert!(
            t0.elapsed().as_millis() < 10
                && err.code == "aifina.promote.amount_sum_mismatch"
                && d2.phase == PromotionPhase::RolledBack
                && store.tier == Some(StorageTier::ZeroDdlCst)
        );
        Ok(())
    }
}
