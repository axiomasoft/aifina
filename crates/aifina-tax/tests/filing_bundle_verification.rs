//! Adapter verification tests for pre-compilation return bundle reconciliation (`J15b`):
//! `Z168`, `Z173`, `Z183`, duplicate/backdated/missing-part refusals with owner routes,
//! idempotent retry after lost response, substitution guard, and stored-snapshot-only replay.

use std::collections::BTreeMap;
use std::future::{Future, ready};
use std::sync::{Arc, Mutex};

use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, OrgId, PrefixedUlid,
    ProblemDetails, RoundingMode, SessionId, TaxId, TenantCtx, TenantId, WireMoney,
    canonicalize_jcs_string,
};
use aifina_ports::sql::{DualDbSqlTx, SqlParam, SqlRow};
use aifina_tax::adapters::dispatch::{
    InstallRequest, PackHost, check_receipt, command as dispatch_command, command_with_return_gate,
};
use aifina_tax::adapters::filing_bundle::{BundleDiscrepancyKind, verify_bundle_against_batch};
use aifina_tax::adapters::returns::{compile, compile_bound, read_stored_snapshot};
use aifina_tax::domain::pack::Archive;
use aifina_tax::domain::pack_pinning::ReplayPolicy;
use aifina_tax::ports::contracts::{
    AppliedRuleRef, ConstituentMonthInput, LEGACY_CLOSE_ORIGIN_UNKNOWN, PackInputPin,
    RETURN_INPUTS_SCHEMA_V2, ReturnInputBundleV2, ReturnInputOrigin, ReturnInputReceiptV2,
    ReturnOperationKind, ReturnOutcomeKind, ReturnRequest, ShiftHandoffBoundary, SourcePositionRef,
};
use aifina_tax::ports::{CountryTaxPackRunner, Param, TaxStorePort};
use sha2::{Digest, Sha256};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
type Row = BTreeMap<String, String>;

fn block_on<T, F: Future<Output = TestResult<T>>>(fut: F) -> TestResult<T> {
    let mut fut = std::pin::pin!(fut);
    let waker = std::task::Waker::noop();
    let mut cx = std::task::Context::from_waker(waker);
    match fut.as_mut().poll(&mut cx) {
        std::task::Poll::Ready(val) => val,
        std::task::Poll::Pending => Err("unexpected pending future in sync test double".into()),
    }
}

fn sha(ch: char) -> String {
    std::iter::repeat_n(ch, 64).collect()
}

fn rub(minor: i64) -> WireMoney {
    WireMoney {
        currency: CurrencyCode::RUB,
        minor,
    }
}

fn date(raw: &str) -> TestResult<BusinessDate> {
    Ok(BusinessDate::parse(raw)?)
}

fn run_id(raw: &str) -> TestResult<PrefixedUlid> {
    Ok(PrefixedUlid::parse(raw)?)
}

fn ctx(org_id: &OrgId, tenant_id: &TenantId) -> TenantCtx {
    TenantCtx {
        org_id: org_id.clone(),
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Human,
        tenant_id: tenant_id.clone(),
        session_id: SessionId::generate(),
        active_role_id: "chief_accountant".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}

fn leg_row(id: &str, tag: &str, basis_minor: i64, tax_minor: i64) -> Row {
    let mut r = Row::new();
    r.insert("kind".to_owned(), "leg".to_owned());
    r.insert("id".to_owned(), id.to_owned());
    r.insert("tag".to_owned(), tag.to_owned());
    r.insert("currency".to_owned(), "RUB".to_owned());
    r.insert("basis".to_owned(), basis_minor.to_string());
    r.insert("minor".to_owned(), tax_minor.to_string());
    r.insert("sign".to_owned(), "1".to_owned());
    r.insert("category".to_owned(), "TAX_OUTPUT".to_owned());
    r.insert("account".to_owned(), "68".to_owned());
    r
}

/// Matches the real `tax_period_inputs.sql` `'close'` projection where `id` is the
/// `tax_deferred_balance_snap` row ID and `close_run_id` is the `fin_month_close_run` ID.
fn close_row(close_id: &str) -> Row {
    let mut r = Row::new();
    r.insert("kind".to_owned(), "close".to_owned());
    r.insert("id".to_owned(), format!("dbs_{close_id}"));
    r.insert("close_run_id".to_owned(), close_id.to_owned());
    r.insert("period".to_owned(), "2026-12".to_owned());
    r.insert("minor".to_owned(), "0".to_owned());
    r.insert("basis".to_owned(), "0".to_owned());
    r
}

#[derive(Default)]
struct StoreState {
    pack_id: String,
    pack_sha: String,
    rule_hash: String,
    pack_data_jcs: String,
    manifest_jcs: String,
    batch_rows: Vec<Row>,
    snapshots: Vec<StoredSnapshot>,
    live_batch_reads: usize,
    snapshot_writes: usize,
}

#[derive(Clone)]
struct StoredSnapshot {
    id: String,
    org_id: String,
    unit_id: String,
    period: String,
    form_code: String,
    status: String,
    base_snapshot_id: Option<String>,
    rule_hash: String,
    input_jcs: String,
    input_sha: String,
    file_sha: String,
    refusals: i64,
}

/// In-memory `TaxStorePort` test double scoped to `aifina-tax` contract verification.
/// Full dual-DB PostgreSQL/SQLite persistence is verified separately in store crates.
struct FakeTaxStore {
    state: Arc<Mutex<StoreState>>,
}

impl DualDbSqlTx for FakeTaxStore {
    fn lock_entity(
        &mut self,
        _: &str,
        _: &str,
    ) -> impl Future<Output = Result<(), ProblemDetails>> + Send {
        ready(Ok(()))
    }

    fn query_rows(
        &mut self,
        _: &str,
        _: Vec<SqlParam>,
    ) -> impl Future<Output = Result<Vec<SqlRow>, ProblemDetails>> + Send {
        ready(Ok(Vec::new()))
    }

    fn execute(
        &mut self,
        sql: &str,
        args: Vec<Param>,
    ) -> impl Future<Output = Result<u64, ProblemDetails>> + Send {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let text = |i: usize| match args.get(i) {
            Some(Param::Text(s)) => s.clone(),
            _ => String::new(),
        };
        let int = |i: usize| match args.get(i) {
            Some(Param::Int(v)) => *v,
            _ => 0,
        };
        if sql.starts_with("INSERT INTO tax_return_snapshot ") {
            guard.snapshot_writes += 1;
            let cols = sql
                .split_once('(')
                .and_then(|(_, rest)| rest.split_once(')'))
                .map(|(c, _)| c.split(',').collect::<Vec<_>>())
                .unwrap_or_default();
            let pos = |name: &str| cols.iter().position(|&c| c == name);
            let snap = StoredSnapshot {
                id: pos("id").map_or_else(String::new, text),
                org_id: pos("org_id").map_or_else(String::new, text),
                unit_id: pos("filing_unit_id").map_or_else(String::new, text),
                period: pos("reporting_period").map_or_else(String::new, text),
                form_code: pos("form_code").map_or_else(String::new, text),
                status: pos("status").map_or_else(String::new, text),
                base_snapshot_id: pos("base_snapshot_id").map(text).filter(|s| !s.is_empty()),
                rule_hash: pos("rule_snapshot_hash").map_or_else(String::new, text),
                input_jcs: pos("input_snapshot_jcs").map_or_else(String::new, text),
                input_sha: pos("input_snapshot_sha256").map_or_else(String::new, text),
                file_sha: String::new(),
                refusals: pos("cel_critical_refusal_count").map_or(0, int),
            };
            guard.snapshots.push(snap);
        } else if sql.starts_with("INSERT INTO tax_return_file ") {
            let snap_id = text(2);
            let file_sha = text(4);
            if let Some(s) = guard.snapshots.iter_mut().find(|s| s.id == snap_id) {
                s.file_sha = file_sha;
            }
        }
        ready(Ok(1))
    }

    fn verify_org(
        &mut self,
        _: &TenantCtx,
    ) -> impl Future<Output = Result<(), ProblemDetails>> + Send {
        ready(Ok(()))
    }
}

impl TaxStorePort for FakeTaxStore {
    const PERIOD_INPUTS: &'static str = "PERIOD_INPUTS";

    fn rows(
        &mut self,
        sql: &str,
        args: Vec<Param>,
    ) -> impl Future<Output = Result<Vec<Row>, ProblemDetails>> + Send {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let text = |i: usize| match args.get(i) {
            Some(Param::Text(s)) => s.clone(),
            _ => String::new(),
        };
        let out = if sql == Self::PERIOD_INPUTS {
            guard.live_batch_reads += 1;
            guard.batch_rows.clone()
        } else if sql.contains("FROM tax_period_lock") {
            let mut r = Row::new();
            r.insert("id".to_owned(), guard.pack_id.clone());
            r.insert("pack_data_jcs".to_owned(), guard.pack_data_jcs.clone());
            r.insert("manifest_jcs".to_owned(), guard.manifest_jcs.clone());
            r.insert("content_sha256".to_owned(), guard.pack_sha.clone());
            r.insert("rule_snapshot_hash".to_owned(), guard.rule_hash.clone());
            r.insert("reporting_currency".to_owned(), "RUB".to_owned());
            r.insert("exponent".to_owned(), "2".to_owned());
            vec![r]
        } else if sql.contains("FROM tax_return_snapshot s JOIN tax_filing_unit") {
            let snap_id = if args.len() == 4 { text(3) } else { text(2) };
            guard
                .snapshots
                .iter()
                .find(|s| s.id == snap_id && s.org_id == text(0))
                .map(|s| {
                    let mut r = Row::new();
                    r.insert("id".to_owned(), guard.pack_id.clone());
                    r.insert("pack_data_jcs".to_owned(), guard.pack_data_jcs.clone());
                    r.insert("manifest_jcs".to_owned(), guard.manifest_jcs.clone());
                    r.insert("content_sha256".to_owned(), guard.pack_sha.clone());
                    r.insert("rule_snapshot_hash".to_owned(), s.rule_hash.clone());
                    r.insert("reporting_currency".to_owned(), "RUB".to_owned());
                    r.insert("exponent".to_owned(), "2".to_owned());
                    r.insert("input_snapshot_jcs".to_owned(), s.input_jcs.clone());
                    r.insert("input_snapshot_sha256".to_owned(), s.input_sha.clone());
                    r.insert("status".to_owned(), s.status.clone());
                    if let Some(base) = &s.base_snapshot_id {
                        r.insert("base_snapshot_id".to_owned(), base.clone());
                    }
                    r.insert("file_digest".to_owned(), s.file_sha.clone());
                    r.insert("refusals".to_owned(), s.refusals.to_string());
                    r
                })
                .into_iter()
                .collect()
        } else if sql.contains("input_snapshot_sha256=$5 AND s.rule_snapshot_hash=$6") {
            guard
                .snapshots
                .iter()
                .find(|s| {
                    s.org_id == text(0)
                        && s.unit_id == text(1)
                        && s.period == text(2)
                        && s.form_code == text(3)
                        && s.input_sha == text(4)
                        && s.rule_hash == text(5)
                })
                .map(|s| {
                    let mut r = Row::new();
                    r.insert("id".to_owned(), s.id.clone());
                    r.insert("file_digest".to_owned(), s.file_sha.clone());
                    r.insert("refusals".to_owned(), s.refusals.to_string());
                    r
                })
                .into_iter()
                .collect()
        } else {
            vec![]
        };
        ready(Ok(out))
    }

    fn module(
        &mut self,
        _: &str,
        _: &str,
    ) -> impl Future<Output = Result<Vec<u8>, ProblemDetails>> + Send {
        ready(Ok(vec![1, 2, 3]))
    }
}

struct StubRunner;

impl CountryTaxPackRunner for StubRunner {
    fn run_period_procedure(&mut self, _: &str, _: &str) -> Result<String, ProblemDetails> {
        Ok("[]".to_owned())
    }

    fn compile_return(
        &mut self,
        form: &str,
        _version: &str,
        period: &str,
        boxes: &[(String, i64)],
        _batch: &str,
    ) -> Result<Vec<u8>, ProblemDetails> {
        let total: i64 = boxes.iter().map(|(_, v)| *v).sum();
        Ok(format!("<return form=\"{form}\" period=\"{period}\" tax=\"{total}\"/>").into_bytes())
    }
}

struct StubHost;

impl PackHost for StubHost {
    type Runner = StubRunner;

    fn archive(&self, _: &InstallRequest) -> Result<Archive, ProblemDetails> {
        Err(ProblemDetails::from_code(
            "aifina.tax.invalid_context",
            "unused in return dispatch test",
        ))
    }

    fn validate(&self, _: &str, _: &str, _: &[u8]) -> Result<(), ProblemDetails> {
        Ok(())
    }

    fn component(
        &self,
        _: &[u8],
        _: &str,
        _: &str,
        _: i64,
    ) -> Result<Self::Runner, ProblemDetails> {
        Ok(StubRunner)
    }
}

fn build_state() -> TestResult<Arc<Mutex<StoreState>>> {
    let pack_data = serde_json::json!({
        "rules": [],
        "accounts": {},
        "presets": [],
        "forms": {
            "REG_DECL_EXAMPLE": {
                "procedure": "proc_example",
                "version": "1.0",
                "schema": "example.xsd",
                "cells": {},
                "controls": {}
            },
            "REG_DECL_CRITICAL": {
                "procedure": "proc_example",
                "version": "1.0",
                "schema": "example.xsd",
                "cells": {},
                "controls": { "KS_001": "false" }
            }
        },
        "schemas": {
            "example.xsd": "<xs:schema/>"
        },
        "coverage": {}
    });
    let manifest = serde_json::json!({
        "packId": "example-pack",
        "version": "1.0.0",
        "minSdkVersion": "0.1.0",
        "jurisdiction": "XX",
        "channel": "default",
        "packKind": "base",
        "wasm_module_sha256": sha('5')
    });
    Ok(Arc::new(Mutex::new(StoreState {
        pack_id: TaxId::generate().to_string(),
        pack_sha: sha('1'),
        rule_hash: sha('2'),
        pack_data_jcs: canonicalize_jcs_string(&pack_data)?,
        manifest_jcs: canonicalize_jcs_string(&manifest)?,
        batch_rows: vec![],
        snapshots: vec![],
        live_batch_reads: 0,
        snapshot_writes: 0,
    })))
}

struct BundleArgs<'a> {
    org_id: &'a OrgId,
    unit_id: &'a TaxId,
    intent_key: &'a str,
    close_run_id: PrefixedUlid,
    sources: Vec<SourcePositionRef>,
    base_minor: i64,
    tax_minor: i64,
    op: ReturnOperationKind,
    base_snap: Option<TaxId>,
}

fn bundle(args: BundleArgs<'_>) -> TestResult<ReturnInputBundleV2> {
    let BundleArgs {
        org_id,
        unit_id,
        intent_key,
        close_run_id,
        sources,
        base_minor,
        tax_minor,
        op,
        base_snap,
    } = args;
    Ok(ReturnInputBundleV2 {
        schema_version: RETURN_INPUTS_SCHEMA_V2.to_owned(),
        intent_key: intent_key.to_owned(),
        operation_kind: op,
        org_id: org_id.clone(),
        filing_unit_id: unit_id.clone(),
        form_code: "REG_DECL_EXAMPLE".to_owned(),
        form_version: "1.0".to_owned(),
        tax_period: "2026-12".to_owned(),
        constituent_months: vec![ConstituentMonthInput {
            posting_period: "2026-12".to_owned(),
            book_code: "RSBU".to_owned(),
            close_run_id,
            financial_fingerprint: sha('a'),
            expected_predecessor_run_id: None,
            is_complete: true,
            source_positions: sources,
        }],
        reporting_currency: CurrencyCode::RUB,
        effective_date: date("2026-12-31")?,
        knowledge_cutoff_at_ms: 1_798_761_600_000,
        pack_ref: PackInputPin {
            pack_install_id: TaxId::generate(),
            pack_id: "example-pack".to_owned(),
            pack_semver: "1.0.0".to_owned(),
            pack_sha256: sha('1'),
            rule_snapshot_hash: sha('2'),
            xsd_sha256: sha('3'),
            cel_rules_sha256: sha('4'),
            engine_version: "0.1.0".to_owned(),
            wasm_module_sha256: Some(sha('5')),
            rule_trace_sha256: Some(sha('6')),
            replay_policy: ReplayPolicy::StrictHistoricalReplay,
            retroactive_audit_ref: None,
        },
        applied_rules: vec![AppliedRuleRef {
            rule_code: "rate".to_owned(),
            rate_num: 1,
            rate_den: 10,
            rounding_mode: RoundingMode::HalfUp,
            valid_from: date("2026-12-01")?,
            valid_to: Some(date("2027-01-01")?),
            registered_at_date: date("2026-12-01")?,
        }],
        base_snapshot_id: base_snap,
        previous_file_sha256: None,
        amendment_justification: (op == ReturnOperationKind::Amendment)
            .then(|| "late shift S posted on M2".to_owned()),
        expected_base_amount: Some(rub(base_minor)),
        expected_tax_amount: Some(rub(tax_minor)),
        shift_handoff: None,
    })
}

fn src(kind: &str, id: &str, minor: i64, complete: bool) -> SourcePositionRef {
    SourcePositionRef {
        source_kind: kind.to_owned(),
        source_id: id.to_owned(),
        source_version: "v1".to_owned(),
        read_boundary_digest: sha('b'),
        verified_count: 1,
        is_complete: complete,
        source_digest: sha('c'),
        amount: Some(rub(minor)),
    }
}

#[test]
fn z168_complete_shift_once_and_r1_replay_reads_snapshot_without_live_rows() -> TestResult {
    block_on(async {
        let state = build_state()?;
        let org = OrgId::generate();
        let tenant = TenantId::generate();
        let unit = TaxId::generate();
        let c = ctx(&org, &tenant);
        let m1 = run_id("mcr_01J00000000000000000000001")?;
        let m2 = run_id("mcr_01J00000000000000000000002")?;

        // R1 on M1: 900000 -> tax 90000.
        state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .batch_rows = vec![
            leg_row("leg_12_dec", "out", 900_000, 90_000),
            close_row(m1.as_str()),
        ];
        let r1_bundle = bundle(BundleArgs {
            org_id: &org,
            unit_id: &unit,
            intent_key: "R1",
            close_run_id: m1.clone(),
            sources: vec![src("TAX_LEDGER_ENTRY", "leg_12_dec", 900_000, true)],
            base_minor: 900_000,
            tax_minor: 90_000,
            op: ReturnOperationKind::Fresh,
            base_snap: None,
        })?;
        let mut db = FakeTaxStore {
            state: state.clone(),
        };
        let r1 = compile_bound(
            &mut db,
            &c,
            &r1_bundle,
            100,
            |_, _| Ok(StubRunner),
            |_, _, _| Ok(()),
        )
        .await?;
        assert_eq!(r1.outcome, ReturnOutcomeKind::ReadyForSign);
        let r1_file = r1.content_sha256.clone().ok_or("r1 file sha")?;

        // Retry R1 after lost response: must find the SINGLE persisted snapshot.
        let r1_retry = compile_bound(
            &mut db,
            &c,
            &r1_bundle,
            101,
            |_, _| Ok(StubRunner),
            |_, _, _| Ok(()),
        )
        .await?;
        assert_eq!(r1_retry.aggregate_id, r1.aggregate_id);
        assert_eq!(
            state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .snapshot_writes,
            1
        );

        // After D1 + C2, register contains 12 Dec (900000) + shift S (card 100000 + cash 24000 = 124000).
        state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .batch_rows = vec![
            leg_row("leg_12_dec", "out", 900_000, 90_000),
            leg_row("shift_S", "card", 100_000, 10_000),
            leg_row("shift_S", "cash", 24_000, 2_400),
            close_row(m2.as_str()),
        ];
        let r2_bundle = bundle(BundleArgs {
            org_id: &org,
            unit_id: &unit,
            intent_key: "R2",
            close_run_id: m2.clone(),
            sources: vec![
                src("TAX_LEDGER_ENTRY", "leg_12_dec", 900_000, true),
                src("SHIFT_AGGREGATE", "shift_S", 124_000, true),
            ],
            base_minor: 1_024_000,
            tax_minor: 102_400,
            op: ReturnOperationKind::Amendment,
            base_snap: Some(r1.aggregate_id.clone()),
        })?;
        let r2 = compile_bound(
            &mut db,
            &c,
            &r2_bundle,
            200,
            |_, _| Ok(StubRunner),
            |_, _, _| Ok(()),
        )
        .await?;
        assert_eq!(r2.outcome, ReturnOutcomeKind::AmendedDraft);
        assert_ne!(r2.content_sha256, r1.content_sha256);

        // Replay R1: MUST NOT touch live rows, MUST reproduce R1 file digest and stored v2 binding.
        let reads_before = state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .live_batch_reads;
        let mut replay_bundle = bundle(BundleArgs {
            org_id: &org,
            unit_id: &unit,
            intent_key: "R1-replay",
            close_run_id: m1.clone(),
            sources: vec![src("TAX_LEDGER_ENTRY", "leg_12_dec", 900_000, true)],
            base_minor: 900_000,
            tax_minor: 90_000,
            op: ReturnOperationKind::Replay,
            base_snap: Some(r1.aggregate_id.clone()),
        })?;
        replay_bundle.previous_file_sha256 = Some(r1_file.clone());
        let replayed = compile_bound(
            &mut db,
            &c,
            &replay_bundle,
            300,
            |_, _| Ok(StubRunner),
            |_, _, _| Ok(()),
        )
        .await?;
        assert_eq!(replayed.outcome, ReturnOutcomeKind::Replayed);
        assert_eq!(replayed.origin, ReturnInputOrigin::BoundV2);
        assert_eq!(replayed.content_sha256.as_deref(), Some(r1_file.as_str()));
        assert_eq!(replayed.input_bundle_sha256, r1.input_bundle_sha256);
        assert_eq!(replayed.bound_close_run_ids.get("2026-12"), Some(&m1));
        assert_eq!(
            state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .live_batch_reads,
            reads_before,
            "replay must not read live rows"
        );

        // Replay R1 with a mismatched close_run_id (M2 instead of M1) MUST fail with 409.
        let mut wrong_run_replay = replay_bundle.clone();
        wrong_run_replay.constituent_months[0].close_run_id = m2.clone();
        let mismatch_err = compile_bound(
            &mut db,
            &c,
            &wrong_run_replay,
            301,
            |_, _| Ok(StubRunner),
            |_, _, _| Ok(()),
        )
        .await
        .err()
        .ok_or("mismatched close_run_id replay must fail")?;
        assert_eq!(mismatch_err.code, "aifina.tax.return_binding_mismatch");
        assert_eq!(mismatch_err.status, 409);

        // Stored-snapshot-only read on v2 snapshot R1 preserves BOUND_V2 and exact close_run_id.
        let stored = read_stored_snapshot(&mut db, &c, &unit, &r1.aggregate_id).await?;
        assert_eq!(stored.schema_version, RETURN_INPUTS_SCHEMA_V2);
        assert_eq!(stored.origin, ReturnInputOrigin::BoundV2);
        assert_eq!(stored.outcome, ReturnOutcomeKind::ReadyForSign);
        assert_eq!(stored.input_bundle_sha256, r1.input_bundle_sha256);
        assert_eq!(stored.bound_close_run_ids.get("2026-12"), Some(&m1));
        assert!(stored.origin_note.is_none());
        assert_eq!(
            state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .live_batch_reads,
            reads_before
        );

        // Stored-snapshot-only read on a legacy v1 snapshot returns LEGACY_V1_UNKNOWN with empty
        // close_run_id map (never inferred from date), and v2 Replay against it fails with 409.
        let legacy_req = ReturnRequest {
            filing_unit_id: unit.clone(),
            period: "2026-12".to_owned(),
            form_code: "REG_DECL_EXAMPLE".to_owned(),
            base_snapshot_id: None,
        };
        let legacy_saved = compile(
            &mut db,
            &c,
            &legacy_req,
            310,
            |_, _| Ok(StubRunner),
            |_, _, _| Ok(()),
        )
        .await?;
        let legacy_stored =
            read_stored_snapshot(&mut db, &c, &unit, &legacy_saved.aggregate_id).await?;
        assert_eq!(legacy_stored.origin, ReturnInputOrigin::LegacyV1Unknown);
        assert_eq!(legacy_stored.outcome, ReturnOutcomeKind::LegacyReadOnly);
        assert!(legacy_stored.bound_close_run_ids.is_empty());
        assert!(legacy_stored.input_bundle_sha256.is_none());
        assert_eq!(
            legacy_stored.origin_note.as_deref(),
            Some(LEGACY_CLOSE_ORIGIN_UNKNOWN)
        );
        let mut replay_legacy_as_v2 = replay_bundle.clone();
        replay_legacy_as_v2.base_snapshot_id = Some(legacy_saved.aggregate_id.clone());
        replay_legacy_as_v2.previous_file_sha256 = None;
        let legacy_v2_err = compile_bound(
            &mut db,
            &c,
            &replay_legacy_as_v2,
            320,
            |_, _| Ok(StubRunner),
            |_, _, _| Ok(()),
        )
        .await
        .err()
        .ok_or("v2 replay against legacy v1 snapshot without binding must fail")?;
        assert_eq!(legacy_v2_err.code, "aifina.tax.return_binding_mismatch");
        assert_eq!(legacy_v2_err.status, 409);

        // Verify expected tax difference: 102400 - 90000 = 12400.
        assert_eq!(
            r2_bundle
                .expected_tax_amount
                .as_ref()
                .map(|m| m.minor)
                .unwrap_or_default()
                - r1_bundle
                    .expected_tax_amount
                    .as_ref()
                    .map(|m| m.minor)
                    .unwrap_or_default(),
            12_400
        );
        Ok(())
    })
}

#[test]
fn z173_refuses_missing_duplicate_undeclared_wrong_close_and_substitution() -> TestResult {
    block_on(async {
        let state = build_state()?;
        let org = OrgId::generate();
        let tenant = TenantId::generate();
        let unit = TaxId::generate();
        let c = ctx(&org, &tenant);
        let m1 = run_id("mcr_01J00000000000000000000001")?;
        let m2 = run_id("mcr_01J00000000000000000000002")?;

        // 1. Missing part (removed from register), duplicate leg, undeclared backdated row, wrong close run.
        let b = bundle(BundleArgs {
            org_id: &org,
            unit_id: &unit,
            intent_key: "R2-bad",
            close_run_id: m2.clone(),
            sources: vec![
                src("TAX_LEDGER_ENTRY", "leg_12_dec", 900_000, true),
                src("SHIFT_AGGREGATE", "shift_S", 124_000, true),
            ],
            base_minor: 1_024_000,
            tax_minor: 102_400,
            op: ReturnOperationKind::Fresh,
            base_snap: None,
        })?;
        let bad_rows = vec![
            leg_row("leg_12_dec", "out", 900_000, 90_000),
            leg_row("leg_12_dec", "out", 900_000, 90_000), // duplicate payment inclusion
            leg_row("late_undeclared", "out", 50_000, 5_000), // backdated undeclared row
            close_row(m1.as_str()),                        // wrong close run (M1 instead of M2)
        ];
        let report = verify_bundle_against_batch(&b, &bad_rows, CurrencyCode::RUB)?;
        assert!(!report.is_complete());
        let kinds: Vec<_> = report.discrepancies.iter().map(|d| d.kind).collect();
        assert!(kinds.contains(&BundleDiscrepancyKind::DuplicateSource));
        assert!(kinds.contains(&BundleDiscrepancyKind::UndeclaredBackdatedRow));
        assert!(kinds.contains(&BundleDiscrepancyKind::CloseRunMismatch));
        assert!(kinds.contains(&BundleDiscrepancyKind::MissingPart));
        assert!(
            report
                .discrepancies
                .iter()
                .all(|d| !d.owner_route.is_empty())
        );

        // compile_bound rejects incomplete slice with 409 and writes ZERO snapshots.
        state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .batch_rows = bad_rows;
        let mut db = FakeTaxStore {
            state: state.clone(),
        };
        let err = compile_bound(
            &mut db,
            &c,
            &b,
            100,
            |_, _| Ok(StubRunner),
            |_, _, _| Ok(()),
        )
        .await
        .err()
        .ok_or("must refuse incomplete slice")?;
        assert_eq!(err.code, "aifina.tax.return_inputs_incomplete");
        assert_eq!(err.status, 409);
        assert_eq!(
            state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .snapshot_writes,
            0
        );

        // 2. Valid inputs + critical control refusal => CriticalRefused (distinct from 409 incomplete).
        state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .batch_rows = vec![
            leg_row("leg_12_dec", "out", 900_000, 90_000),
            close_row(m1.as_str()),
        ];
        let mut critical = bundle(BundleArgs {
            org_id: &org,
            unit_id: &unit,
            intent_key: "R2-critical",
            close_run_id: m1.clone(),
            sources: vec![src("TAX_LEDGER_ENTRY", "leg_12_dec", 900_000, true)],
            base_minor: 900_000,
            tax_minor: 90_000,
            op: ReturnOperationKind::Fresh,
            base_snap: None,
        })?;
        critical.form_code = "REG_DECL_CRITICAL".to_owned();
        let crit_res = compile_bound(
            &mut db,
            &c,
            &critical,
            120,
            |_, _| Ok(StubRunner),
            |_, _, _| Ok(()),
        )
        .await?;
        assert_eq!(crit_res.outcome, ReturnOutcomeKind::CriticalRefused);

        // 3. Substitution attempt: passing M2's digest while replaying M1 snapshot fails with 409.
        let mut sub = bundle(BundleArgs {
            org_id: &org,
            unit_id: &unit,
            intent_key: "R2-sub",
            close_run_id: m1,
            sources: vec![src("TAX_LEDGER_ENTRY", "leg_12_dec", 900_000, true)],
            base_minor: 900_000,
            tax_minor: 90_000,
            op: ReturnOperationKind::Replay,
            base_snap: Some(crit_res.aggregate_id),
        })?;
        let wrong_digest = hex::encode(Sha256::digest(b"m1-file-pretending-to-be-r2"));
        sub.form_code = "REG_DECL_CRITICAL".to_owned();
        sub.previous_file_sha256 = Some(wrong_digest);
        let sub_err = compile_bound(
            &mut db,
            &c,
            &sub,
            130,
            |_, _| Ok(StubRunner),
            |_, _, _| Ok(()),
        )
        .await
        .err()
        .ok_or("substitution must be blocked")?;
        assert_eq!(sub_err.code, "aifina.tax.return_file_substitution_blocked");
        assert_eq!(sub_err.status, 409);
        Ok(())
    })
}

#[test]
fn z183_shift_card_cash_missing_part_and_997_of_1000_handoff() -> TestResult {
    let org = OrgId::generate();
    let unit = TaxId::generate();
    let m2 = run_id("mcr_01J00000000000000000000002")?;
    let mut b = bundle(BundleArgs {
        org_id: &org,
        unit_id: &unit,
        intent_key: "R2-shift",
        close_run_id: m2.clone(),
        sources: vec![src("SHIFT_AGGREGATE", "shift_S", 124_000, true)],
        base_minor: 124_000,
        tax_minor: 12_400,
        op: ReturnOperationKind::Fresh,
        base_snap: None,
    })?;

    // Full shift S: card 100000 + cash 24000 = 124000 as one source.
    let full_rows = vec![
        leg_row("shift_S", "card", 100_000, 10_000),
        leg_row("shift_S", "cash", 24_000, 2_400),
        close_row(m2.as_str()),
    ];
    let ok_report = verify_bundle_against_batch(&b, &full_rows, CurrencyCode::RUB)?;
    assert!(ok_report.is_complete());
    assert_eq!(ok_report.unique_leg_ids, vec!["shift_S"]);
    assert_eq!(ok_report.verified_base.minor, 124_000);

    // Drop cash part even while Posted => AmountMismatch preserving shift_S owner route.
    let partial_rows = vec![
        leg_row("shift_S", "card", 100_000, 10_000),
        close_row(m2.as_str()),
    ];
    let missing_report = verify_bundle_against_batch(&b, &partial_rows, CurrencyCode::RUB)?;
    assert!(!missing_report.is_complete());
    assert!(
        missing_report
            .discrepancies
            .iter()
            .any(|d| d.kind == BundleDiscrepancyKind::AmountMismatch && d.source_id == "shift_S")
    );

    // Handoff 997/1000 with remaining=3 holds transition incomplete.
    b.shift_handoff = Some(ShiftHandoffBoundary {
        seller_unit_ref: "unit_shift_example".to_owned(),
        expected_count: 1000,
        verified_count: 997,
        prior_recipient_remaining: 3,
        handoff_complete: false,
    });
    let held = verify_bundle_against_batch(&b, &full_rows, CurrencyCode::RUB)?;
    assert!(!held.is_complete());
    assert!(held.discrepancies.iter().any(|d| {
        d.kind == BundleDiscrepancyKind::HandoffRemaining
            && d.owner_route == "shift_handoff:unit_shift_example"
    }));

    // After reconciliation 1000/1000 remaining=0 => complete.
    b.shift_handoff = Some(ShiftHandoffBoundary {
        seller_unit_ref: "unit_shift_example".to_owned(),
        expected_count: 1000,
        verified_count: 1000,
        prior_recipient_remaining: 0,
        handoff_complete: true,
    });
    let reconciled = verify_bundle_against_batch(&b, &full_rows, CurrencyCode::RUB)?;
    assert!(reconciled.is_complete());
    Ok(())
}

#[test]
fn close_projection_rejects_missing_close_run_id_and_empty_close_slice() -> TestResult {
    let org = OrgId::generate();
    let unit = TaxId::generate();
    let m1 = run_id("mcr_01J00000000000000000000001")?;
    let b = bundle(BundleArgs {
        org_id: &org,
        unit_id: &unit,
        intent_key: "R1-close-check",
        close_run_id: m1.clone(),
        sources: vec![src("TAX_LEDGER_ENTRY", "leg_12_dec", 900_000, true)],
        base_minor: 900_000,
        tax_minor: 90_000,
        op: ReturnOperationKind::Fresh,
        base_snap: None,
    })?;

    // 1. Empty close slice (no 'close' row at all) MUST report MissingPart for m1.
    let no_close_rows = vec![leg_row("leg_12_dec", "out", 900_000, 90_000)];
    let empty_report = verify_bundle_against_batch(&b, &no_close_rows, CurrencyCode::RUB)?;
    assert!(!empty_report.is_complete());
    assert!(empty_report.discrepancies.iter().any(|d| {
        d.kind == BundleDiscrepancyKind::MissingPart
            && d.source_kind == "CLOSE_RUN"
            && d.source_id == m1.as_str()
    }));

    // 2. 'close' row lacking close_run_id column MUST NOT fall back to `id` (even if id == m1).
    let mut legacy_close = Row::new();
    legacy_close.insert("kind".to_owned(), "close".to_owned());
    legacy_close.insert("id".to_owned(), m1.to_string());
    legacy_close.insert("period".to_owned(), "2026-12".to_owned());
    let missing_col_rows = vec![leg_row("leg_12_dec", "out", 900_000, 90_000), legacy_close];
    let missing_col_report = verify_bundle_against_batch(&b, &missing_col_rows, CurrencyCode::RUB)?;
    assert!(!missing_col_report.is_complete());
    assert!(
        missing_col_report
            .discrepancies
            .iter()
            .any(|d| d.kind == BundleDiscrepancyKind::CloseRunMismatch)
    );
    assert!(missing_col_report.discrepancies.iter().any(|d| {
        d.kind == BundleDiscrepancyKind::MissingPart
            && d.source_kind == "CLOSE_RUN"
            && d.source_id == m1.as_str()
    }));

    // 3. 'close' row with matching close_run_id but wrong period MUST report CloseRunMismatch.
    let mut wrong_period_close = close_row(m1.as_str());
    wrong_period_close.insert("period".to_owned(), "2026-11".to_owned());
    let wrong_period_rows = vec![
        leg_row("leg_12_dec", "out", 900_000, 90_000),
        wrong_period_close,
    ];
    let wrong_period_report =
        verify_bundle_against_batch(&b, &wrong_period_rows, CurrencyCode::RUB)?;
    assert!(!wrong_period_report.is_complete());
    assert!(
        wrong_period_report
            .discrepancies
            .iter()
            .any(|d| d.kind == BundleDiscrepancyKind::CloseRunMismatch)
    );

    // 4. Real tax_period_inputs.sql shape (distinct snap id `dbs_...`, `close_run_id = m1`,
    //    `period = "2026-12"`) passes cleanly.
    let valid_rows = vec![
        leg_row("leg_12_dec", "out", 900_000, 90_000),
        close_row(m1.as_str()),
    ];
    let ok_report = verify_bundle_against_batch(&b, &valid_rows, CurrencyCode::RUB)?;
    assert!(ok_report.is_complete());
    Ok(())
}

#[test]
fn dispatch_compile_return_routes_v2_refuses_incomplete_and_gates_fresh_v1() -> TestResult {
    block_on(async {
        let state = build_state()?;
        let org = OrgId::generate();
        let tenant = TenantId::generate();
        let unit = TaxId::generate();
        let c = ctx(&org, &tenant);
        let m1 = run_id("mcr_01J00000000000000000000001")?;
        let mut db = FakeTaxStore {
            state: state.clone(),
        };

        // 1. Incomplete v2 request through dispatch::command => 409, zero snapshot writes.
        state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .batch_rows = vec![leg_row("leg_12_dec", "out", 900_000, 90_000)];
        let v2 = bundle(BundleArgs {
            org_id: &org,
            unit_id: &unit,
            intent_key: "R1-dispatch",
            close_run_id: m1.clone(),
            sources: vec![src("TAX_LEDGER_ENTRY", "leg_12_dec", 900_000, true)],
            base_minor: 900_000,
            tax_minor: 90_000,
            op: ReturnOperationKind::Fresh,
            base_snap: None,
        })?;
        let v2_json = serde_json::to_string(&v2)?;
        let inc_err = dispatch_command(
            &mut db,
            &StubHost,
            &c,
            "tax.compile_return",
            &v2_json,
            "idem-inc",
            100,
        )
        .await
        .err()
        .ok_or("dispatch must refuse incomplete v2 slice")?;
        assert_eq!(inc_err.code, "aifina.tax.return_inputs_incomplete");
        assert_eq!(inc_err.status, 409);
        assert_eq!(
            state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .snapshot_writes,
            0
        );

        // 2. Complete v2 request through dispatch::command => BoundV2 receipt with close_run_id.
        state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .batch_rows = vec![
            leg_row("leg_12_dec", "out", 900_000, 90_000),
            close_row(m1.as_str()),
        ];
        let raw_receipt = dispatch_command(
            &mut db,
            &StubHost,
            &c,
            "tax.compile_return",
            &v2_json,
            "idem-ok",
            101,
        )
        .await?;
        let receipt: ReturnInputReceiptV2 = serde_json::from_str(&raw_receipt)?;
        assert_eq!(receipt.origin, ReturnInputOrigin::BoundV2);
        assert_eq!(receipt.outcome, ReturnOutcomeKind::ReadyForSign);
        assert_eq!(receipt.bound_close_run_ids.get("2026-12"), Some(&m1));
        assert_eq!(
            state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .snapshot_writes,
            1
        );

        // 3. Critical refusal v2 receipt is caught by dispatch::check_receipt.
        let mut critical = v2.clone();
        critical.form_code = "REG_DECL_CRITICAL".to_owned();
        critical.intent_key = "R1-dispatch-crit".to_owned();
        let crit_raw = dispatch_command(
            &mut db,
            &StubHost,
            &c,
            "tax.compile_return",
            &serde_json::to_string(&critical)?,
            "idem-crit",
            102,
        )
        .await?;
        let crit_err = check_receipt("tax.compile_return", &crit_raw)
            .err()
            .ok_or("check_receipt must flag CRITICAL_REFUSED")?;
        assert_eq!(crit_err.code, "aifina.tax.ks_critical_refusal");
        assert_eq!(crit_err.status, 422);

        // 4. Unsupported schemaVersion fails closed via dispatch::command.
        let bad_ver = dispatch_command(
            &mut db,
            &StubHost,
            &c,
            "tax.compile_return",
            r#"{"schemaVersion":"99"}"#,
            "idem-ver",
            103,
        )
        .await
        .err()
        .ok_or("unsupported schemaVersion must fail")?;
        assert_eq!(bad_ver.code, "aifina.tax.unsupported_return_schema");
        assert_eq!(bad_ver.status, 422);

        // 5. Rollback gate ON: fresh v1 blocked (422, no extra write), LegacyReplay allowed.
        let writes_before = state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .snapshot_writes;
        let fresh_v1 = format!(
            r#"{{"filingUnitId":"{unit}","period":"2026-12","formCode":"REG_DECL_EXAMPLE"}}"#
        );
        let blocked = command_with_return_gate(
            &mut db,
            &StubHost,
            &c,
            "tax.compile_return",
            &fresh_v1,
            "idem-v1-fresh",
            104,
            false,
        )
        .await
        .err()
        .ok_or("fresh v1 must be blocked when rollback gate is on")?;
        assert_eq!(blocked.code, "aifina.tax.legacy_return_contract_blocked");
        assert_eq!(blocked.status, 422);
        assert_eq!(
            state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .snapshot_writes,
            writes_before
        );

        let replay_v1 = format!(
            r#"{{"filingUnitId":"{unit}","period":"2026-12","formCode":"REG_DECL_EXAMPLE","baseSnapshotId":"{}"}}"#,
            receipt.aggregate_id
        );
        let replayed_raw = command_with_return_gate(
            &mut db,
            &StubHost,
            &c,
            "tax.compile_return",
            &replay_v1,
            "idem-v1-replay",
            105,
            false,
        )
        .await?;
        let replayed_v1: serde_json::Value = serde_json::from_str(&replayed_raw)?;
        assert_eq!(
            replayed_v1["aggregateId"].as_str(),
            Some(receipt.aggregate_id.as_str())
        );
        Ok(())
    })
}
