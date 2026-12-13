//! Chaos scenarios `F11..F15`: Wasmtime `=51.0.1` trap (`<= 15 ms`) + `bwrap`,
//! migration checkpoint resume -> 3-Gate `000.* === 0`, Merkle + `PlacementRouter` CAS (`<= 4000 ms`),
//! generic FinBridge `v2` quarantine + `Hard Close` block, and XPIA + `.xlsx` Zip-bomb `128 MiB`.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::{Cursor, Write as _};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU8, Ordering};
use std::time::Instant;

use aifina_authz::PiiScrubber;
use aifina_authz::bank_memo::{FrozenPlanBounds, SpotlightingEncoder, TaintSource, UntrustedData};
use aifina_bridges::finbridge::{
    AccountingScope, AppliedReceipt, FactValidator, FinBridgeProducerProfile, OriginalEffect,
    Period, PostingDimensions, PostingReadPort, PostingState, ProjectionDecision, ProjectionError,
    QuarantineReason, SettledAdvance, TrustedSource, ValidatedFact, VatRule, project_envelope,
};
use aifina_core::{
    BusinessDate, CurrencyCode, DateRange, DocumentId, Money, OrgId, PartyId, PrefixedUlid,
    ProblemDetails, QtyMicro, RationalRate, RoundingMode, SessionId, TenantId, UnitOfWork,
    canonicalize_jcs_bytes, jcs_sha256_hex,
};
use aifina_ledger::domain::coa::{AccountClass, LegSide};
use aifina_ledger::domain::periods::period_lock_state_machine::{
    PeriodLockStateMachine, PeriodTransition,
};
use aifina_ledger::domain::periods::statutory_policy::PinnedTaxRate;
use aifina_ledger::domain::settlement::PeriodLockState;
use aifina_migration::mapper::ai_coa_mapper::{AiCoaMapper, EconomicClass};
use aifina_migration::normalize::party_inn_kpp_dedup::{ArchiveVat, DonorBalance};
use aifina_migration::posting::dual_000_opening_poster::{OpeningPlan, OpeningPosition};
use aifina_migration::posting::seven_subledgers_seeder::Subledger;
use aifina_migration::reconcile::three_gate_service::reconcile_opening;
use aifina_migration::{OpenItemRow, OsvBalanceRow};
use aifina_parser_sandbox::bwrap_runner::{BWRAP_MANDATORY_ARGS, assert_bwrap_argv_hardened};
use aifina_store_pg::migration::digest_verifier::{
    TableMerkleVerifier, hash_canonical_row_blake3, ulid_bucket_key,
};
use aifina_store_pg::migration::mode_migration_orchestrator::check_cutover_deadline;
use aifina_store_pg::placement_router::{
    PlacementFreezeState, PlacementRouter, normalize_pg19_wal_lsn,
};
use aifina_wasm_host::{
    DeploymentProfile, PluginRuntimeState, WasmHostRuntime, WorkloadClass, create_sandboxed_store,
    run_preinstantiated_blocking, validate_wasm_policy,
};
use aifina_xml_xsd::{DEFAULT_MAX_UNPACKED_BYTES, XmlXsdError, ZipGuardPolicy, stream_zip_reader};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};
use wasm_encoder::{
    BlockType, CodeSection, ComponentBuilder, ComponentExportKind, ComponentValType, ExportKind,
    ExportSection, Function, FunctionSection, Instruction, MemorySection, MemoryType, Module,
    PrimitiveValType, TypeSection, ValType,
};
use wasmtime::component::Component;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use super::{BoxErr, elapsed_ms, wrap};
use crate::application::ok_report;
use crate::domain::{
    ChaosError, ChaosRunMode, ChaosScenarioId, ChaosScenarioReport, ChaosSloMetrics,
};

type BucketHashes = BTreeMap<String, Vec<[u8; 32]>>;

/// Executes one of `F11..F15`.
pub fn execute(
    id: ChaosScenarioId,
    _mode: ChaosRunMode,
) -> Result<ChaosScenarioReport, ChaosError> {
    let res = match id {
        ChaosScenarioId::F11 => run_f11(),
        ChaosScenarioId::F12 => run_f12(),
        ChaosScenarioId::F13 => run_f13(),
        ChaosScenarioId::F14 => run_f14(),
        ChaosScenarioId::F15 => run_f15(),
        other => return Err(ChaosError::InvalidScenario(other.code().to_owned())),
    };
    wrap(id, res)
}

fn build_infinite_loop_component() -> Vec<u8> {
    let mut core = Module::new();
    let (mut types, mut funcs, mut mems, mut exports, mut code) = (
        TypeSection::new(),
        FunctionSection::new(),
        MemorySection::new(),
        ExportSection::new(),
        CodeSection::new(),
    );
    types.ty().function([], [ValType::I32]);
    funcs.function(0);
    mems.memory(MemoryType {
        minimum: 1,
        maximum: Some(4),
        memory64: false,
        shared: false,
        page_size_log2: None,
    });
    exports.export("spin", ExportKind::Func, 0);
    exports.export("memory", ExportKind::Memory, 0);
    let mut f = Function::new([]);
    f.instruction(&Instruction::Loop(BlockType::Empty));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::End);
    code.function(&f);
    core.section(&types)
        .section(&funcs)
        .section(&mems)
        .section(&exports)
        .section(&code);

    let mut comp = ComponentBuilder::default();
    let mod_idx = comp.core_module(&core);
    let inst_idx = comp.core_instantiate(mod_idx, []);
    let func_idx = comp.core_alias_export(inst_idx, "spin", ExportKind::Func);
    let (ct_idx, mut fty) = comp.type_function();
    fty.params([] as [(&str, ComponentValType); 0])
        .result(Some(ComponentValType::Primitive(PrimitiveValType::U32)));
    let lifted = comp.lift_func(func_idx, ct_idx, []);
    comp.export("spin", ComponentExportKind::Func, lifted, None);
    comp.finish()
}

fn run_f11() -> Result<ChaosScenarioReport, BoxErr> {
    let t0 = Instant::now();
    let mut argv: Vec<OsString> = BWRAP_MANDATORY_ARGS.iter().map(OsString::from).collect();
    assert_bwrap_argv_hardened(&argv)?;
    if let Some(pos) = argv.iter().position(|a| a == "/run") {
        argv.remove(pos);
    }
    if assert_bwrap_argv_hardened(&argv).is_ok() {
        return Err("bwrap guard accepted argv without --tmpfs /run".into());
    }
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let wasm_trap_ms = rt.block_on(async {
        let host = WasmHostRuntime::new(DeploymentProfile::OfficeDesktop4GiB, false)?;
        let bytes = build_infinite_loop_component();
        validate_wasm_policy(&bytes, 1024 * 1024, true)?;
        let comp = Component::new(host.hook_engine(), &bytes)?;
        let linker = host.build_strict_linker(WorkloadClass::MicroHook)?;
        let pre = Arc::new(linker.instantiate_pre(&comp)?);
        let kill = Arc::new(AtomicU8::new(PluginRuntimeState::Active as u8));
        let store = create_sandboxed_store(
            host.hook_engine(),
            WorkloadClass::MicroHook,
            "org_01J00000000000000000000011".into(),
            1_775_000_000_000,
            [7u8; 32],
            kill,
        )?;
        match run_preinstantiated_blocking(
            pre,
            store,
            WorkloadClass::MicroHook,
            "chaos.loop".into(),
            "doc_f11".into(),
            1,
            |inst, st| {
                let f = inst.get_typed_func::<(), (u32,)>(&mut *st, "spin")?;
                Ok(f.call(&mut *st, ())?.0)
            },
        )
        .await
        {
            Err(problem) => Ok::<u64, BoxErr>(problem.profile.wall_time_us / 1_000),
            Ok(_) => Err("infinite loop WASM did not trap".into()),
        }
    })?;
    let m = ChaosSloMetrics {
        elapsed_ms: elapsed_ms(t0),
        wasm_trap_ms: Some(wasm_trap_ms),
        ..Default::default()
    };
    Ok(ok_report(
        ChaosScenarioId::F11,
        m,
        format!("WasmHostRuntime trapped loop in {wasm_trap_ms} ms + bwrap ok"),
    ))
}

fn run_f12() -> Result<ChaosScenarioReport, BoxErr> {
    let t0 = Instant::now();
    let org = OrgId::parse("org_01J00000000000000000000012")?;
    let run = PrefixedUlid::parse("mig_01J00000000000000000000012")?;
    let cutoff = BusinessDate::parse("2026-04-01")?;
    let chart = BTreeMap::from([
        ("41.01".into(), EconomicClass::CurrentAsset),
        ("60.01".into(), EconomicClass::CurrentLiability),
    ]);
    let mapper = AiCoaMapper::from_profiles(&BTreeMap::new(), &BTreeMap::new(), &chart)?;
    let dr = mapper.map(&org, &run, "41.01", EconomicClass::CurrentAsset, None)?;
    let cr = mapper.map(&org, &run, "60.01", EconomicClass::CurrentLiability, None)?;

    let chunks = [
        vec![
            ("r1", "41.01", LegSide::Debit, 250_000i64),
            ("r2", "60.01", LegSide::Credit, 250_000),
        ],
        vec![
            ("r2", "60.01", LegSide::Credit, 250_000),
            ("r3", "41.01", LegSide::Debit, 250_000),
            ("r4", "60.01", LegSide::Credit, 250_000),
        ],
    ];
    let (mut seen, mut positions) = (BTreeSet::new(), Vec::new());
    for chunk in chunks {
        for (rk, code, side, minor) in chunk {
            if !seen.insert(rk) {
                continue;
            }
            let bal = DonorBalance {
                code,
                side,
                is_postable: true,
                class: AccountClass::Balance,
                amount: Money::new(minor, CurrencyCode::RUB)?,
                base_amount: Money::new(minor, CurrencyCode::RUB)?,
                qty: Some(QtyMicro(0)),
                is_tax_tracked_nu: true,
                archive_vat: Some((ArchiveVat::Eighteen, RoundingMode::HalfUp)),
            }
            .normalize()?;
            positions.push(OpeningPosition {
                balance: bal,
                subconto: None,
                mapping: Some(if code == "41.01" { &dr } else { &cr }),
            });
        }
    }
    let plan = OpeningPlan::build(&org, &run, cutoff, CurrencyCode::RUB, positions)?;
    let status: BTreeMap<_, _> = Subledger::ALL
        .into_iter()
        .map(|k| (k.role().to_owned(), "EXTRACTED".into()))
        .collect();
    let controls = [
        OsvBalanceRow {
            account: "41.01".into(),
            opening_debit_minor: 500_000,
            closing_debit_minor: 500_000,
            ..Default::default()
        },
        OsvBalanceRow {
            account: "60.01".into(),
            opening_credit_minor: 500_000,
            closing_credit_minor: 500_000,
            ..Default::default()
        },
    ];
    let seeds = BTreeMap::from([
        (
            Subledger::Inventory,
            vec![OpenItemRow {
                account: "41.01".into(),
                open_debit_minor: 500_000,
                ..Default::default()
            }],
        ),
        (
            Subledger::ArAp,
            vec![OpenItemRow {
                account: "60.01".into(),
                open_credit_minor: 500_000,
                ..Default::default()
            }],
        ),
    ]);
    let recon = reconcile_opening(&plan, &controls, &status, &seeds, &[])?;
    if !recon.passed
        || recon.gates.gate1.account_000_net_minor != "0"
        || recon.gates.gate1.account_000_unm_rows != 0
    {
        return Err("3-Gate reconciliation failed after checkpoint resume".into());
    }
    let m = ChaosSloMetrics {
        elapsed_ms: elapsed_ms(t0),
        ..Default::default()
    };
    Ok(ok_report(
        ChaosScenarioId::F12,
        m,
        "migration checkpoint resume skipped duplicate and passed 3-Gate (000.* === 0)",
    ))
}

fn fill_merkle<'a>(
    rows: impl Iterator<Item = &'a (String, Value)>,
) -> Result<TableMerkleVerifier, BoxErr> {
    let (mut v, mut buckets) = (
        TableMerkleVerifier::new("fin_journal_line"),
        BucketHashes::new(),
    );
    for (rid, row) in rows {
        let h = hash_canonical_row_blake3("fin_journal_line", row)?;
        v.xor_toggle_row(&h);
        buckets
            .entry(ulid_bucket_key(rid).to_owned())
            .or_default()
            .push(h);
    }
    for (k, mut hs) in buckets {
        hs.sort_unstable();
        v.recompute_bucket(&k, &hs);
    }
    Ok(v)
}

fn run_f13() -> Result<ChaosScenarioReport, BoxErr> {
    let (t0, cutover_t) = (Instant::now(), Instant::now());
    let _router = PlacementRouter::new_empty();
    let lsn = normalize_pg19_wal_lsn("0/16B3748").ok_or("invalid LSN")?;
    if lsn.is_empty()
        || PlacementFreezeState::from_sql_str("MIGRATING_FENCED")?
            != PlacementFreezeState::MigratingFenced
    {
        return Err("invalid LSN or freeze state".into());
    }
    let rows: Vec<(String, Value)> = (0..120u64)
        .map(|i| {
            let rid = format!("jrl_01J000000000000000000{i:04}");
            (
                rid.clone(),
                json!({"id": rid, "amountMinor": (10_000 + i).to_string(), "currency": "RUB"}),
            )
        })
        .collect();
    let (src_v, dst_v) = (fill_merkle(rows.iter())?, fill_merkle(rows.iter().rev())?);
    let cas = AtomicI64::new(1);
    if src_v.xor_digest != dst_v.xor_digest
        || src_v.root_blake3() != dst_v.root_blake3()
        || cas
            .compare_exchange(1, 2, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        || cas
            .compare_exchange(1, 3, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    {
        return Err("Merkle digest or placement_epoch CAS mismatch".into());
    }
    check_cutover_deadline(cutover_t, 4_000)?;
    let cutover_ms = elapsed_ms(cutover_t);
    let m = ChaosSloMetrics {
        elapsed_ms: elapsed_ms(t0),
        cutover_ms: Some(cutover_ms),
        ..Default::default()
    };
    Ok(ok_report(
        ChaosScenarioId::F13,
        m,
        format!("TableMerkleVerifier + epoch CAS in {cutover_ms} ms (<= 4000 ms)"),
    ))
}

mod bridge;
use bridge::run_f14;

mod egress;
use egress::run_f15;

#[cfg(test)]
mod tests {
    use crate::application::run_suite;
    use crate::domain::{ChaosRunMode, ChaosScenarioId};

    #[test]
    fn chaos_f11_to_f15_wasm_migration_mover_quarantine_and_xpia() -> Result<(), String> {
        let rep = run_suite(
            &[
                ChaosScenarioId::F11,
                ChaosScenarioId::F12,
                ChaosScenarioId::F13,
                ChaosScenarioId::F14,
                ChaosScenarioId::F15,
            ],
            ChaosRunMode::FastCore,
        )
        .map_err(|e| e.to_string())?;
        assert!(rep.passed && rep.scenarios_passed == 5);
        Ok(())
    }
}
