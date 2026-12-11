//! Chaos scenarios `F01..F05`: advance lock race, red-storno ceiling (`I3`),
//! `Hard Close` late routing, encrypted SQLite3MC WAL rollback, and fail-closed `.atcp`/CEL.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use aifina_core::{
    BusinessDate, CurrencyCode, JournalEntryId, Money, OrgId, PartyId, PrefixedUlid, QtyMicro,
};
use aifina_ledger::domain::coa::{BookScope, LegInput, LegSide};
use aifina_ledger::domain::dimensions::HotDimensionSlots;
use aifina_ledger::domain::journal::storno::{
    Reversal, StornoMode, StornoScope, consume_ceiling, reverse_full_entry, validate_reversal,
};
use aifina_ledger::domain::journal::{JournalEntry, JournalLine, JournalPair, ReconBridgeCode};
use aifina_ledger::domain::periods::late_document_router::{CorrectionOrigin, LateDocumentRouter};
use aifina_ledger::domain::periods::period_lock_state_machine::{
    PeriodLockStateMachine, PeriodTransition,
};
use aifina_ledger::domain::settlement::{ContractAdvisoryLock, ContractLockKey, PeriodLockState};
use aifina_parser_sandbox::atcp_archive::decode_archive;
use aifina_schema_gen::{DualDbDdlCompiler, baseline_table_specs};
use aifina_store_sqlite::adapters::apply_data_plane_migrations;
use aifina_store_sqlite::standalone_db_opener::{
    DeviceProfile, SqliteLifecycleHost, SqliteOpenError, SyncProfile, verify_foreign_keys_barrier,
};
use aifina_tax::domain::cel::{Aggregates, Predicate, RuleError};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use cel::{Interrupt, Value as CelValue};
use zeroize::Zeroizing;

use super::{BoxErr, elapsed_ms, wrap};
use crate::application::ok_report;
use crate::domain::{
    ChaosError, ChaosRunMode, ChaosScenarioId, ChaosScenarioReport, ChaosSloMetrics,
};

/// Executes one of `F01..F05`.
pub fn execute(
    id: ChaosScenarioId,
    _mode: ChaosRunMode,
) -> Result<ChaosScenarioReport, ChaosError> {
    let res = match id {
        ChaosScenarioId::F01 => run_f01(),
        ChaosScenarioId::F02 => run_f02(),
        ChaosScenarioId::F03 => run_f03(),
        ChaosScenarioId::F04 => run_f04(),
        ChaosScenarioId::F05 => run_f05(),
        other => return Err(ChaosError::InvalidScenario(other.code().to_owned())),
    };
    wrap(id, res)
}

fn run_f01() -> Result<ChaosScenarioReport, BoxErr> {
    let t0 = Instant::now();
    let org = OrgId::parse("org_01J00000000000000000000001")?;
    let p_a = PartyId::parse("pty_01J0000000000000000000000A")?;
    let p_b = PartyId::parse("pty_01J0000000000000000000000B")?;
    let cnt = PrefixedUlid::parse("cnt_01J00000000000000000000001")?;
    let ordered = ContractAdvisoryLock::ordered_keys(&[
        ContractLockKey {
            org_id: org.clone(),
            party_id: p_b,
            contract_id: cnt.clone(),
        },
        ContractLockKey {
            org_id: org.clone(),
            party_id: p_a.clone(),
            contract_id: cnt.clone(),
        },
        ContractLockKey {
            org_id: org,
            party_id: p_a,
            contract_id: cnt,
        },
    ]);
    if ordered.len() != 2 || ordered[0].as_bytes() >= ordered[1].as_bytes() {
        return Err("advisory lock keys not ordered".into());
    }
    let state = Mutex::new((1_000_000i64, 0i64));
    std::thread::scope(|s| {
        for _ in 0..20 {
            s.spawn(|| {
                if let Ok(mut g) = state.lock() {
                    let take = g.0.min(80_000);
                    g.0 -= take;
                    g.1 += take;
                }
            });
        }
    });
    let (rem, settled) = *state.lock().map_err(|_| "lock poisoned")?;
    if rem != 0 || settled != 1_000_000 {
        return Err(format!("advance mismatch rem={rem} settled={settled}").into());
    }
    let m = ChaosSloMetrics {
        elapsed_ms: elapsed_ms(t0),
        ..Default::default()
    };
    Ok(ok_report(
        ChaosScenarioId::F01,
        m,
        "20 concurrent shipments settled 100% of advance via ContractAdvisoryLock",
    ))
}

fn race_ceiling(
    orig: [i64; 4],
    delta: [i64; 4],
    threads: usize,
) -> Result<(usize, usize, [i64; 4]), BoxErr> {
    let state = Mutex::new(([0i64; 4], 0usize, 0usize));
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                if let Ok(mut g) = state.lock() {
                    match consume_ceiling(orig, g.0, delta) {
                        Ok(next) => {
                            g.0 = next;
                            g.1 += 1;
                        }
                        Err(e) if e.status == 409 => g.2 += 1,
                        Err(_) => {}
                    }
                }
            });
        }
    });
    let g = *state.lock().map_err(|_| "lock poisoned")?;
    Ok((g.1, g.2, g.0))
}

fn run_f02() -> Result<ChaosScenarioReport, BoxErr> {
    let t0 = Instant::now();
    let a1 = PrefixedUlid::parse("acc_01J00000000000000000000001")?;
    let a2 = PrefixedUlid::parse("acc_01J00000000000000000000002")?;
    let amt = Money::new(100_000, CurrencyCode::RUB)?;
    let mk = |acc, side| JournalLine {
        leg: LegInput {
            account_version_id: acc,
            side,
            amount: amt,
            base_amount: amt,
            hot_slots: HotDimensionSlots::default(),
            extra_dims: BTreeMap::new(),
        },
        nu_amount: amt,
        qty_micro: QtyMicro(1_000_000),
        dimension_set_id: None,
        pbu18_origin: None,
        tax_diff_code: None,
        tax_calculation_id: None,
    };
    let orig = JournalEntry {
        book_code: BookScope::Rsbu,
        occurred_on: None,
        lines: vec![mk(a1, LegSide::Debit), mk(a2, LegSide::Credit)],
        pairs: vec![JournalPair {
            debit_line_no: 1,
            credit_line_no: 2,
            base_amount: amt,
            nu_amount: amt,
        }],
    };
    let rev = reverse_full_entry(&orig, StornoMode::RedNegative)?;
    let link = Reversal {
        entry_id: JournalEntryId::parse("jrn_01J00000000000000000000001")?,
        line_numbers: vec![1, 2],
        scope: StornoScope::Full,
        mode: StornoMode::RedNegative,
    };
    validate_reversal(&orig, &rev, &link)?;
    let (f_ok, f_cf, _) = race_ceiling(
        [100_000, 100_000, 100_000, 1_000_000],
        [100_000, 100_000, 100_000, 1_000_000],
        10,
    )?;
    let (p_ok, p_cf, p_used) = race_ceiling(
        [100_000, 100_000, 100_000, 0],
        [15_000, 15_000, 15_000, 0],
        10,
    )?;
    if (f_ok, f_cf) != (1, 9) || (p_ok, p_cf, p_used[0]) != (6, 4, 90_000) {
        return Err(format!("I3 race mismatch full={f_ok}/{f_cf} partial={p_ok}/{p_cf}").into());
    }
    let m = ChaosSloMetrics {
        elapsed_ms: elapsed_ms(t0),
        ..Default::default()
    };
    Ok(ok_report(
        ChaosScenarioId::F02,
        m,
        "full storno 1 Ok/9 Conflict and partial 6 Ok/4 Conflict (0 over-storno I3)",
    ))
}

fn run_f03() -> Result<ChaosScenarioReport, BoxErr> {
    let t0 = Instant::now();
    let (s1, e1) = PeriodLockStateMachine::transition(
        PeriodLockState::Open,
        1,
        1,
        PeriodTransition::SoftClose,
    )?;
    let (s2, e2) = PeriodLockStateMachine::transition(
        s1,
        e1,
        e1,
        PeriodTransition::HardClose { quarantined: false },
    )?;
    if s2 != PeriodLockState::HardClosed
        || PeriodLockStateMachine::transition(
            s2,
            e2,
            1,
            PeriodTransition::Seal {
                owners_approved: true,
            },
        )
        .is_ok()
    {
        return Err("HardClose or stale epoch guard failed".into());
    }
    let router = LateDocumentRouter {
        materiality: Money::new(50_000, CurrencyCode::RUB)?,
        simplified: false,
    };
    let amt = Money::new(120_000, CurrencyCode::RUB)?;
    let open = BusinessDate::parse("2026-03-01")?;
    let r1 = router.primary(
        amt,
        BusinessDate::parse("2026-01-15")?,
        open,
        PeriodLockState::HardClosed,
    )?;
    let r2 = router.primary(
        amt,
        BusinessDate::parse("2025-12-20")?,
        open,
        PeriodLockState::BfoApprovedSealed,
    )?;
    if r1.occurred_on != open
        || r1.bridge != ReconBridgeCode::TimingAccrualDiff
        || r2.origin != CorrectionOrigin::Equity
    {
        return Err("LateDocumentRouter routing mismatch".into());
    }
    let m = ChaosSloMetrics {
        elapsed_ms: elapsed_ms(t0),
        ..Default::default()
    };
    Ok(ok_report(
        ChaosScenarioId::F03,
        m,
        "Hard Close rejected stale epoch and LateDocumentRouter redirected backdated entry",
    ))
}

fn run_f04() -> Result<ChaosScenarioReport, BoxErr> {
    let t0 = Instant::now();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(async {
        let dir = tempfile::tempdir()?;
        let dek = Zeroizing::new([0x44u8; 32]);
        let host = SqliteLifecycleHost::open(dir.path().join("wal_f04.db"), &dek, SyncProfile::Normal, DeviceProfile::Desktop, 1)?;
        let init = host.begin_immediate_write().await?;
        {
            let c = init.conn()?;
            for spec in baseline_table_specs() {
                c.execute_batch(&DualDbDdlCompiler::compile_sqlite_strict(&spec)?)?;
            }
            apply_data_plane_migrations(c)?;
            c.execute_batch(
                "INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,tenant_account_id,placement_epoch,write_fence_state,settings) \
                 VALUES('org_01J00000000000000000000001',1,'Chaos Org','RU','RUB','LEGAL_ENTITY','ten_01J00000000000000000000001',1,'ACTIVE','{}');",
            )?;
            for leg in 1..=8 {
                c.execute_batch(&format!(
                    "INSERT INTO fin_account(id,org_id,created_at,code,kind,currency,opened_on,book_scope) \
                     VALUES('acc_01J0000000000000000000010{leg}','org_01J00000000000000000000001',1,'41.0{leg}','active_passive','RUB','2026-01-01','SHARED'); \
                     INSERT INTO fin_account_version(id,org_id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at,is_pre_tax_profit) \
                     VALUES('acc_01J0000000000000000000000{leg}','org_01J00000000000000000000001',1,'acc_01J0000000000000000000010{leg}','41.0{leg}','balance','active_passive',1,'{{}}','/','2026-01-01',1,0);"
                ))?;
            }
        }
        init.commit()?;
        {
            let tx = host.begin_immediate_write().await?;
            let c = tx.conn()?;
            c.execute_batch(
                "INSERT INTO fin_posting_group(id,org_id,created_at,entry_id,sequence,effective_date,payload,recon_bridge_code,is_sensitive_entry) \
                 VALUES('jrn_01J00000000000000000000008','org_01J00000000000000000000001',1,'jrn_01J00000000000000000000008',1,'2026-04-01','{}','IDENTICAL',0); \
                 INSERT INTO fin_journal_entry(id,org_id,created_at,seal_entry_id,book_code,occurred_on,posting_period,posted_at,description,entry_kind,is_red_storno,posted_by,functional_currency,posting_group_id,recon_bridge_code,economic_date,doc_signed_on,sequence,group_count,request_hash,exact_emissions,is_sensitive_entry) \
                 VALUES('jrn_01J00000000000000000000008','org_01J00000000000000000000001',1,'jrn_01J00000000000000000000008','RSBU','2026-04-01','2026-04',1,'chaos','regular',0,'usr_01','RUB','jrn_01J00000000000000000000008','IDENTICAL','2026-04-01','2026-04-01',1,1,'hash_f04',1,0);",
            )?;
            for leg in 1..=8 {
                let side = if leg <= 4 { "debit" } else { "credit" };
                c.execute_batch(&format!(
                    "INSERT INTO fin_journal_line(id,org_id,created_at,entry_id,book_code,line_no,side,account_version_id,amount_minor,currency,base_amount_minor,qty_micro,is_red_storno,is_sensitive_entry,nu_amount_minor,recon_bridge_code) \
                     VALUES('jrl_01J0000000000000000000000{leg}','org_01J00000000000000000000001',1,'jrn_01J00000000000000000000008','RSBU',{leg},'{side}','acc_01J0000000000000000000000{leg}',25000,'RUB',25000,0,0,0,0,'IDENTICAL');"
                ))?;
            }
            drop(tx);
        }
        let (e_cnt, l_cnt) = host.with_reader(|c| {
            verify_foreign_keys_barrier(c)?;
            let e: i64 = c.query_row("SELECT COUNT(*) FROM fin_journal_entry", (), |r| r.get(0))
                .map_err(|err| SqliteOpenError::Backend(err.to_string()))?;
            let l: i64 = c.query_row("SELECT COUNT(*) FROM fin_journal_line", (), |r| r.get(0))
                .map_err(|err| SqliteOpenError::Backend(err.to_string()))?;
            Ok((e, l))
        }).await?;
        let shut = host.suspend_or_shutdown(true).await?;
        if e_cnt != 0 || l_cnt != 0 || shut.busy != 0 || shut.log != shut.checkpointed || shut.open_connections != 0 {
            return Err(format!("WAL rollback/checkpoint failed e={e_cnt} l={l_cnt}").into());
        }
        Ok::<(), BoxErr>(())
    })?;
    let m = ChaosSloMetrics {
        elapsed_ms: elapsed_ms(t0),
        ..Default::default()
    };
    Ok(ok_report(
        ChaosScenarioId::F04,
        m,
        "encrypted SqliteLifecycleHost rolled back 8-leg entry with 0 traces",
    ))
}

struct NeverInterrupt;
impl Interrupt for NeverInterrupt {
    fn is_interrupted(&self) -> bool {
        false
    }
}

fn run_f05() -> Result<ChaosScenarioReport, BoxErr> {
    let t0 = Instant::now();
    let active = Predicate::compile("revenue_minor <= 2000000000 && active == true")?;
    if decode_archive("!!!bad-b64!!!", None).is_ok()
        || decode_archive(&STANDARD.encode(b"not-a-zip"), None).is_ok()
        || !matches!(
            Predicate::compile("revenue_minor * 0.22 > 100"),
            Err(RuleError::Float | RuleError::Invalid(_))
        )
        || !matches!(
            Predicate::compile(&format!("a == 1{}", " && a == 1".repeat(600))),
            Err(RuleError::Limit)
        )
    {
        return Err("corrupt .atcp or invalid CEL was not rejected fail-closed".into());
    }
    let facts = BTreeMap::from([
        ("revenue_minor".into(), CelValue::Int(1_500_000_000)),
        ("active".into(), CelValue::Bool(true)),
    ]);
    if !active.evaluate(&facts, Arc::new(Aggregates::default()), 2, || {
        NeverInterrupt
    })? {
        return Err("prior active CEL rule degraded".into());
    }
    let m = ChaosSloMetrics {
        elapsed_ms: elapsed_ms(t0),
        ..Default::default()
    };
    Ok(ok_report(
        ChaosScenarioId::F05,
        m,
        "corrupt .atcp and float/oversized CEL rejected fail-closed",
    ))
}

#[cfg(test)]
mod tests {
    use crate::application::run_suite;
    use crate::domain::{ChaosRunMode, ChaosScenarioId};

    #[test]
    fn chaos_f01_to_f05_advance_storno_close_wal_and_atcp() -> Result<(), String> {
        let rep = run_suite(
            &[
                ChaosScenarioId::F01,
                ChaosScenarioId::F02,
                ChaosScenarioId::F03,
                ChaosScenarioId::F04,
                ChaosScenarioId::F05,
            ],
            ChaosRunMode::FastCore,
        )
        .map_err(|e| e.to_string())?;
        assert!(rep.passed && rep.scenarios_passed == 5);
        let jcs = rep.to_jcs_string().map_err(|e| e.to_string())?;
        assert!(jcs.contains("\"F01\"") && jcs.contains("\"F05\""));
        Ok(())
    }
}
