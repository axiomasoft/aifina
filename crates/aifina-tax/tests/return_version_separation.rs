//! Version separation tests for J18a: Replay vs Amendment, substitution guard, control protocol,
//! idempotent retry after lost response, and creation rollback gate.

use std::collections::BTreeMap;
use std::future::{Future, ready};

use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, OrgId, PrefixedUlid,
    ProblemDetails, RoundingMode, SessionId, TaxId, TenantCtx, TenantId, WireMoney,
    canonicalize_jcs_string,
};
use aifina_ports::sql::{DualDbSqlTx, SqlParam, SqlRow};
use aifina_tax::adapters::returns::{
    compile_bound, compile_bound_with_gate, read_control_protocol, read_stored_snapshot,
};
use aifina_tax::domain::pack_pinning::ReplayPolicy;
use aifina_tax::ports::contracts::{
    AppliedRuleRef, ConstituentMonthInput, PackInputPin, RETURN_INPUTS_SCHEMA_V2,
    ReturnInputBundleV2, ReturnOperationKind, ReturnOutcomeKind, SourcePositionRef,
};
use aifina_tax::ports::{CountryTaxPackRunner, Param, TaxStorePort};
use sha2::{Digest, Sha256};

type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;
type Row = BTreeMap<String, String>;

fn block_on<T, F: Future<Output = Res<T>>>(fut: F) -> Res<T> {
    let mut fut = std::pin::pin!(fut);
    let waker = std::task::Waker::noop();
    let mut cx = std::task::Context::from_waker(waker);
    match fut.as_mut().poll(&mut cx) {
        std::task::Poll::Ready(val) => val,
        std::task::Poll::Pending => Err("unexpected pending future in sync test double".into()),
    }
}

fn p_text(args: &[Param], idx: usize) -> String {
    match args.get(idx) {
        Some(Param::Text(s)) => s.clone(),
        Some(Param::Json(s)) => s.clone(),
        Some(Param::Int(i)) => i.to_string(),
        Some(Param::Bool(b)) => b.to_string(),
        _ => String::new(),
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

struct StubRunner;
impl CountryTaxPackRunner for StubRunner {
    fn run_period_procedure(&mut self, _: &str, _: &str) -> Result<String, ProblemDetails> {
        Ok("[]".into())
    }
    fn compile_return(
        &mut self,
        form: &str,
        ver: &str,
        period: &str,
        tags: &[(String, i64)],
        _: &str,
    ) -> Result<Vec<u8>, ProblemDetails> {
        let total: i64 = tags.iter().map(|(_, m)| *m).sum();
        Ok(
            format!("<ret form=\"{form}\" ver=\"{ver}\" period=\"{period}\" total=\"{total}\"/>")
                .into_bytes(),
        )
    }
}

struct VersionStore {
    pack_data_jcs: String,
    manifest_jcs: String,
    pack_sha: String,
    pack_id: String,
    rule_hash: String,
    period_rows: Vec<Row>,
    snapshots: Vec<Row>,
    files: Vec<Row>,
    findings: Vec<Row>,
    live_reads: usize,
}

impl DualDbSqlTx for VersionStore {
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
        if sql.starts_with("INSERT INTO tax_return_snapshot ") {
            let mut row = BTreeMap::from([
                ("id".into(), p_text(&args, 0)),
                ("org_id".into(), p_text(&args, 1)),
                ("filing_unit_id".into(), p_text(&args, 2)),
                ("form_code".into(), p_text(&args, 3)),
                ("reporting_period".into(), p_text(&args, 4)),
                ("status".into(), p_text(&args, 5)),
                ("refusals".into(), p_text(&args, 6)),
                ("pack_id".into(), p_text(&args, 7)),
                ("pack_sha256".into(), p_text(&args, 8)),
                ("rule_snapshot_hash".into(), p_text(&args, 9)),
                ("input_snapshot_sha256".into(), p_text(&args, 15)),
                ("input_snapshot_jcs".into(), p_text(&args, 16)),
                ("pack_data_jcs".into(), self.pack_data_jcs.clone()),
            ]);
            if sql.contains("base_snapshot_id") {
                row.insert("base_snapshot_id".into(), p_text(&args, 18));
            }
            self.snapshots.push(row);
        } else if sql.starts_with("INSERT INTO tax_return_file ") {
            self.files.push(BTreeMap::from([
                ("snapshot_id".into(), p_text(&args, 2)),
                ("file_digest".into(), p_text(&args, 4)),
            ]));
        } else if sql.starts_with("INSERT INTO tax_control_finding ") {
            self.findings.push(BTreeMap::from([
                ("snapshot_id".into(), p_text(&args, 2)),
                ("rule_code".into(), p_text(&args, 3)),
                ("severity".into(), p_text(&args, 4)),
                ("detail".into(), p_text(&args, 5)),
            ]));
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

impl TaxStorePort for VersionStore {
    const PERIOD_INPUTS: &'static str = "PERIOD_INPUTS";

    fn rows(
        &mut self,
        sql: &str,
        args: Vec<Param>,
    ) -> impl Future<Output = Result<Vec<Row>, ProblemDetails>> + Send {
        let out = if sql == Self::PERIOD_INPUTS {
            self.live_reads += 1;
            self.period_rows.clone()
        } else if sql.contains("FROM lic_scope_state") {
            let env = serde_json::json!({
                "payload": {
                    "planeBRegcontent": {
                        "updatesUntil": "2028-01-01T00:00:00Z",
                        "channels": ["stable"]
                    }
                }
            })
            .to_string();
            vec![BTreeMap::from([("signed_envelope_jcs".into(), env)])]
        } else if sql.contains("FROM tax_control_finding") {
            let snap_id = p_text(&args, 2);
            self.findings
                .iter()
                .filter(|f| f.get("snapshot_id") == Some(&snap_id))
                .cloned()
                .collect()
        } else if sql.contains("FROM tax_period_lock") {
            vec![BTreeMap::from([
                ("id".into(), self.pack_id.clone()),
                ("pack_data_jcs".into(), self.pack_data_jcs.clone()),
                ("manifest_jcs".into(), self.manifest_jcs.clone()),
                ("content_sha256".into(), self.pack_sha.clone()),
                ("rule_snapshot_hash".into(), self.rule_hash.clone()),
                ("reporting_currency".into(), "RUB".into()),
                ("exponent".into(), "2".into()),
            ])]
        } else if sql.contains("FROM tax_return_snapshot s")
            && sql.contains("AND s.input_snapshot_sha256=$5")
        {
            let sha_in = p_text(&args, 4);
            let rh = p_text(&args, 5);
            self.snapshots
                .iter()
                .filter(|s| {
                    s.get("input_snapshot_sha256") == Some(&sha_in)
                        && s.get("rule_snapshot_hash") == Some(&rh)
                })
                .filter_map(|s| {
                    let id = s.get("id")?;
                    let fd = self
                        .files
                        .iter()
                        .find(|f| f.get("snapshot_id") == Some(id))?
                        .get("file_digest")?
                        .clone();
                    Some(BTreeMap::from([
                        ("id".into(), id.clone()),
                        ("file_digest".into(), fd),
                        ("refusals".into(), s.get("refusals")?.clone()),
                    ]))
                })
                .collect()
        } else if sql.contains("FROM tax_return_snapshot s") {
            let target_id = if sql.contains("s.id=$4") {
                p_text(&args, 3)
            } else {
                p_text(&args, 2)
            };
            self.snapshots
                .iter()
                .filter(|s| s.get("id") == Some(&target_id))
                .filter_map(|s| {
                    let id = s.get("id")?;
                    let fd = self
                        .files
                        .iter()
                        .find(|f| f.get("snapshot_id") == Some(id))?
                        .get("file_digest")?
                        .clone();
                    let mut out = s.clone();
                    out.insert("id".into(), self.pack_id.clone());
                    out.entry("pack_data_jcs".into())
                        .or_insert_with(|| self.pack_data_jcs.clone());
                    out.insert("manifest_jcs".into(), self.manifest_jcs.clone());
                    out.insert("content_sha256".into(), self.pack_sha.clone());
                    out.insert("reporting_currency".into(), "RUB".into());
                    out.insert("exponent".into(), "2".into());
                    out.insert("file_digest".into(), fd);
                    Some(out)
                })
                .collect()
        } else {
            Vec::new()
        };
        ready(Ok(out))
    }

    fn module(
        &mut self,
        _: &str,
        _: &str,
    ) -> impl Future<Output = Result<Vec<u8>, ProblemDetails>> + Send {
        ready(Ok(vec![0u8]))
    }
}

fn make_store(control_expr: &str, leg_tax: i64, close_run: &str) -> Res<VersionStore> {
    let pack_id = TaxId::generate().to_string();
    let pack_data = serde_json::json!({
        "rules": [],
        "accounts": {"tax_payable": "68"},
        "presets": [],
        "forms": {
            "monthly": {
                "procedure": "proc_monthly",
                "version": "1.0",
                "schema": "monthly.xsd",
                "cells": {},
                "controls": {"KS_01": control_expr}
            }
        },
        "schemas": {"monthly.xsd": "<xs:schema/>"},
        "coverage": {}
    });
    let manifest = serde_json::json!({
        "packId": "base-xx",
        "version": "1.0.0",
        "minSdkVersion": "0.1.0",
        "jurisdiction": "XX",
        "channel": "stable",
        "packKind": "federal_base",
        "wasm_module_sha256": sha('5')
    });
    let leg = BTreeMap::from([
        ("kind".into(), "leg".into()),
        ("id".into(), "ev_01".into()),
        ("tag".into(), "out".into()),
        ("currency".into(), "RUB".into()),
        ("basis".into(), "900000".into()),
        ("minor".into(), leg_tax.to_string()),
        ("sign".into(), "1".into()),
        ("category".into(), "TAX_OUTPUT".into()),
        ("account".into(), "68".into()),
    ]);
    let close = BTreeMap::from([
        ("kind".into(), "close".into()),
        ("id".into(), format!("dbs_{close_run}")),
        ("close_run_id".into(), close_run.into()),
        ("period".into(), "2026-12".into()),
        ("currency".into(), "RUB".into()),
        ("minor".into(), "0".into()),
    ]);
    Ok(VersionStore {
        pack_data_jcs: canonicalize_jcs_string(&pack_data)?,
        manifest_jcs: canonicalize_jcs_string(&manifest)?,
        pack_sha: sha('1'),
        pack_id,
        rule_hash: sha('2'),
        period_rows: vec![leg, close],
        snapshots: Vec::new(),
        files: Vec::new(),
        findings: Vec::new(),
        live_reads: 0,
    })
}

struct ReqSpec<'a> {
    op: ReturnOperationKind,
    close_run: &'a str,
    intent: &'a str,
    base_snapshot_id: Option<TaxId>,
    prev_file: Option<String>,
    base_amt: i64,
    tax_amt: i64,
}

fn bundle(ctx: &TenantCtx, unit: &TaxId, spec: ReqSpec<'_>) -> Res<ReturnInputBundleV2> {
    let ReqSpec {
        op,
        close_run,
        intent,
        base_snapshot_id,
        prev_file,
        base_amt,
        tax_amt,
    } = spec;
    Ok(ReturnInputBundleV2 {
        schema_version: RETURN_INPUTS_SCHEMA_V2.into(),
        intent_key: intent.into(),
        operation_kind: op,
        org_id: ctx.org_id.clone(),
        filing_unit_id: unit.clone(),
        form_code: "monthly".into(),
        form_version: "1.0".into(),
        tax_period: "2026-12".into(),
        constituent_months: vec![ConstituentMonthInput {
            posting_period: "2026-12".into(),
            book_code: "RSBU".into(),
            close_run_id: PrefixedUlid::parse(close_run)?,
            financial_fingerprint: sha('a'),
            expected_predecessor_run_id: None,
            is_complete: true,
            source_positions: vec![SourcePositionRef {
                source_kind: "TAX_LEDGER_ENTRY".into(),
                source_id: "ev_01".into(),
                source_version: "v1".into(),
                read_boundary_digest: sha('b'),
                verified_count: 1,
                is_complete: true,
                source_digest: sha('c'),
                amount: Some(rub(base_amt)),
            }],
        }],
        reporting_currency: CurrencyCode::RUB,
        effective_date: BusinessDate::new(2026, 12, 31)?,
        knowledge_cutoff_at_ms: 1_799_020_800_000,
        pack_ref: PackInputPin {
            pack_install_id: TaxId::generate(),
            pack_id: "base-xx".into(),
            pack_semver: "1.0.0".into(),
            pack_sha256: sha('1'),
            rule_snapshot_hash: sha('2'),
            xsd_sha256: sha('3'),
            cel_rules_sha256: sha('4'),
            engine_version: "0.1.0".into(),
            wasm_module_sha256: Some(sha('5')),
            rule_trace_sha256: Some(sha('6')),
            replay_policy: ReplayPolicy::StrictHistoricalReplay,
            retroactive_audit_ref: None,
        },
        applied_rules: vec![AppliedRuleRef {
            rule_code: "sales".into(),
            rate_num: 1,
            rate_den: 10,
            rounding_mode: RoundingMode::HalfUp,
            valid_from: BusinessDate::new(2026, 12, 1)?,
            valid_to: Some(BusinessDate::new(2027, 1, 1)?),
            registered_at_date: BusinessDate::new(2026, 12, 1)?,
        }],
        base_snapshot_id,
        previous_file_sha256: prev_file,
        amendment_justification: (op == ReturnOperationKind::Amendment)
            .then(|| "Amended filing alongside prior R1".into()),
        expected_base_amount: Some(rub(base_amt)),
        expected_tax_amount: Some(rub(tax_amt)),
        shift_handoff: None,
    })
}

#[test]
fn j18a_replay_adds_no_snapshot_amendment_is_separate_control_and_gate() -> Res {
    block_on(async {
        let ctx = TenantCtx {
            org_id: OrgId::from_parts(1, 0, 1),
            actor_id: ActorId::from_parts(1, 0, 2),
            actor_kind: ActorKind::Human,
            tenant_id: TenantId::from_parts(1, 0, 3),
            session_id: SessionId::from_parts(1, 0, 4),
            active_role_id: "chief_accountant".into(),
            policy_epoch: 1,
            staff_epoch: 1,
            correlation_id: CommandReceiptId::from_parts(1, 0, 5),
            visible_direction_ids: "*".into(),
            read_sensitive: false,
            operational_unit_id: None,
            scope_attrs: Default::default(),
        };
        let unit = TaxId::generate();
        let m1 = "mcr_01J00000000000000000000001";
        let m2 = "mcr_01J00000000000000000000002";
        let mut store = make_store("true", 90_000, m1)?;

        // 1. Fresh R1 on M1 -> 1 snapshot, ReadyForSign.
        let r1_req = bundle(
            &ctx,
            &unit,
            ReqSpec {
                op: ReturnOperationKind::Fresh,
                close_run: m1,
                intent: "q1",
                base_snapshot_id: None,
                prev_file: None,
                base_amt: 900_000,
                tax_amt: 90_000,
            },
        )?;
        let r1 = compile_bound(
            &mut store,
            &ctx,
            &r1_req,
            100,
            |_, _| Ok(StubRunner),
            |_, _, _| Ok(()),
        )
        .await?;
        assert_eq!(r1.outcome, ReturnOutcomeKind::ReadyForSign);
        let r1_digest = r1.content_sha256.clone().ok_or("missing R1 digest")?;
        assert_eq!(store.snapshots.len(), 1);
        let live_after_r1 = store.live_reads;

        // 2. Replay R1 adds NO snapshot and performs NO live reads.
        let r1_replay_req = bundle(
            &ctx,
            &unit,
            ReqSpec {
                op: ReturnOperationKind::Replay,
                close_run: m1,
                intent: "q1-replay",
                base_snapshot_id: Some(r1.aggregate_id.clone()),
                prev_file: Some(r1_digest.clone()),
                base_amt: 900_000,
                tax_amt: 90_000,
            },
        )?;
        let r1_rep = compile_bound(
            &mut store,
            &ctx,
            &r1_replay_req,
            105,
            |_, _| Ok(StubRunner),
            |_, _, _| Ok(()),
        )
        .await?;
        assert_eq!(r1_rep.outcome, ReturnOutcomeKind::Replayed);
        assert_eq!(r1_rep.aggregate_id, r1.aggregate_id);
        assert_eq!(r1_rep.content_sha256.as_deref(), Some(r1_digest.as_str()));
        assert_eq!(store.snapshots.len(), 1);
        assert_eq!(store.live_reads, live_after_r1);

        // 3. Separate Amendment R2 on M2 creates a NEW snapshot alongside untouched R1.
        store.period_rows[0].insert("basis".into(), "1024000".into());
        store.period_rows[0].insert("minor".into(), "102400".into());
        store.period_rows[1].insert("id".into(), format!("dbs_{m2}"));
        store.period_rows[1].insert("close_run_id".into(), m2.into());
        store.rule_hash = sha('9');
        let r2_req = bundle(
            &ctx,
            &unit,
            ReqSpec {
                op: ReturnOperationKind::Amendment,
                close_run: m2,
                intent: "q2",
                base_snapshot_id: Some(r1.aggregate_id.clone()),
                prev_file: None,
                base_amt: 1_024_000,
                tax_amt: 102_400,
            },
        )?;
        let r2 = compile_bound(
            &mut store,
            &ctx,
            &r2_req,
            200,
            |_, _| Ok(StubRunner),
            |_, _, _| Ok(()),
        )
        .await?;
        assert_eq!(r2.outcome, ReturnOutcomeKind::AmendedDraft);
        assert_ne!(r2.aggregate_id, r1.aggregate_id);
        assert_eq!(r2.base_snapshot_id, Some(r1.aggregate_id.clone()));
        assert_eq!(store.snapshots.len(), 2);

        // Idempotent retry after lost response returns same R2 ID without adding a 3rd row.
        let r2_retry = compile_bound(
            &mut store,
            &ctx,
            &r2_req,
            201,
            |_, _| Ok(StubRunner),
            |_, _, _| Ok(()),
        )
        .await?;
        assert_eq!(r2_retry.aggregate_id, r2.aggregate_id);
        assert_eq!(store.snapshots.len(), 2);

        // 4. Substitution attack: Replay R2 claiming R1's digest -> 409 blocked.
        let spoof_req = bundle(
            &ctx,
            &unit,
            ReqSpec {
                op: ReturnOperationKind::Replay,
                close_run: m2,
                intent: "q2-spoof",
                base_snapshot_id: Some(r2.aggregate_id.clone()),
                prev_file: Some(r1_digest.clone()),
                base_amt: 1_024_000,
                tax_amt: 102_400,
            },
        )?;
        let spoof = compile_bound(
            &mut store,
            &ctx,
            &spoof_req,
            202,
            |_, _| Ok(StubRunner),
            |_, _, _| Ok(()),
        )
        .await
        .err()
        .ok_or("substitution must fail")?;
        assert_eq!(
            (spoof.status, spoof.code.as_str()),
            (409, "aifina.tax.return_file_substitution_blocked")
        );

        // 5. Critical control refusal (Z173) records control protocol without signing readiness.
        store.pack_data_jcs = canonicalize_jcs_string(&serde_json::json!({
            "rules": [],
            "accounts": {"tax_payable": "68"},
            "presets": [],
            "forms": {
                "monthly": {
                    "procedure": "proc_monthly",
                    "version": "1.0",
                    "schema": "monthly.xsd",
                    "cells": {},
                    "controls": {"KS_BAD": "false"}
                }
            },
            "schemas": {"monthly.xsd": "<xs:schema/>"},
            "coverage": {}
        }))?;
        store.rule_hash = sha('8');
        let bad_req = bundle(
            &ctx,
            &unit,
            ReqSpec {
                op: ReturnOperationKind::Fresh,
                close_run: m2,
                intent: "q-bad",
                base_snapshot_id: None,
                prev_file: None,
                base_amt: 1_024_000,
                tax_amt: 102_400,
            },
        )?;
        let bad = compile_bound(
            &mut store,
            &ctx,
            &bad_req,
            210,
            |_, _| Ok(StubRunner),
            |_, _, _| Ok(()),
        )
        .await?;
        assert_eq!(bad.outcome, ReturnOutcomeKind::CriticalRefused);
        assert_eq!(store.snapshots.len(), 3);
        let protocol = read_control_protocol(&mut store, &ctx, &bad.aggregate_id).await?;
        assert_eq!(protocol.len(), 1);
        assert_eq!(protocol[0].rule_code, "KS_BAD");
        assert_eq!(protocol[0].severity, "CRITICAL");

        // 6. Return check: close version creation -> Fresh & Amendment return 503; Replay & refusal read stay open.
        let closed_fresh = compile_bound_with_gate(
            &mut store,
            &ctx,
            &r1_req,
            220,
            false,
            |_, _| Ok(StubRunner),
            |_, _, _| Ok(()),
        )
        .await
        .err()
        .ok_or("fresh creation must be closed")?;
        assert_eq!(
            (closed_fresh.status, closed_fresh.code.as_str()),
            (503, "aifina.tax.return_creation_disabled")
        );
        let closed_amend = compile_bound_with_gate(
            &mut store,
            &ctx,
            &r2_req,
            221,
            false,
            |_, _| Ok(StubRunner),
            |_, _, _| Ok(()),
        )
        .await
        .err()
        .ok_or("amendment creation must be closed")?;
        assert_eq!(
            (closed_amend.status, closed_amend.code.as_str()),
            (503, "aifina.tax.return_creation_disabled")
        );
        assert_eq!(store.snapshots.len(), 3);

        // Replay of R1 and reading refusal snapshot both succeed while creation is closed.
        let r1_after_close = compile_bound_with_gate(
            &mut store,
            &ctx,
            &r1_replay_req,
            222,
            false,
            |_, _| Ok(StubRunner),
            |_, _, _| Ok(()),
        )
        .await?;
        assert_eq!(r1_after_close.outcome, ReturnOutcomeKind::Replayed);
        assert_eq!(
            r1_after_close.content_sha256.as_deref(),
            Some(r1_digest.as_str())
        );

        let read_bad = read_stored_snapshot(&mut store, &ctx, &unit, &bad.aggregate_id).await?;
        assert_eq!(read_bad.outcome, ReturnOutcomeKind::CriticalRefused);
        let _ = Sha256::digest(b"ok");
        Ok(())
    })
}
