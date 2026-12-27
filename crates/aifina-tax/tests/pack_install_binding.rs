//! Installation basis binding, interval single-version uniqueness, noop retry, and pointer recovery tests.

use std::collections::BTreeMap;
use std::future::{Future, ready};

use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, OrgId, ProblemDetails, SessionId,
    TenantCtx, TenantId,
};
use aifina_ports::sql::{DualDbSqlTx, SqlParam, SqlRow};
use aifina_tax::adapters::install::{InstallBasisExpectation, install_with_basis};
use aifina_tax::adapters::pack_recovery::{
    ActiveRuleInterval, check_projection_integrity, ensure_single_active_rule_per_date,
    recover_active_pointer_from_log,
};
use aifina_tax::application::trust::BundleMetadata;
use aifina_tax::domain::pack::Archive;
use aifina_tax::ports::{Param, TaxStorePort};
use ed25519_dalek::Signer;
use serde_json::json;

#[expect(dead_code, reason = "reused testkit signing helpers")]
#[path = "../../aifina-testkit/src/tax_bundle/signing.rs"]
pub mod signing;
use signing::*;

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

#[derive(Default, Clone)]
struct StoreState {
    installs: Vec<Row>,
    rules: Vec<Row>,
    apply_logs: Vec<Row>,
    subscription_until: String,
    subscription_channels: Vec<String>,
    root_jcs: String,
    packages: BTreeMap<String, String>,
    jurisdictions: BTreeMap<String, String>,
}

#[derive(Default)]
struct InMemoryInstallStore {
    state: StoreState,
    savepoint: Option<StoreState>,
    deletes: usize,
}

impl InMemoryInstallStore {
    fn new(root_jcs: String, updates_until: &str, channels: &[&str]) -> Self {
        Self {
            state: StoreState {
                subscription_until: updates_until.to_owned(),
                subscription_channels: channels.iter().map(|s| (*s).to_owned()).collect(),
                root_jcs,
                jurisdictions: BTreeMap::from([(
                    "XX".into(),
                    "jur_01J00000000000000000000001".into(),
                )]),
                ..Default::default()
            },
            savepoint: None,
            deletes: 0,
        }
    }

    fn register_package(&mut self, archive_sha: &str, pkg_id: &str) {
        self.state
            .packages
            .insert(archive_sha.to_owned(), pkg_id.to_owned());
    }
}

impl DualDbSqlTx for InMemoryInstallStore {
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
        if sql.starts_with("SAVEPOINT") {
            self.savepoint = Some(self.state.clone());
        } else if sql.starts_with("ROLLBACK TO SAVEPOINT") {
            if let Some(snap) = self.savepoint.clone() {
                self.state = snap;
            }
        } else if sql.starts_with("RELEASE SAVEPOINT") {
            self.savepoint = None;
        } else if sql.starts_with("DELETE ") {
            self.deletes += 1;
        } else if sql.starts_with("INSERT INTO tax_pack_install") {
            self.state.installs.push(BTreeMap::from([
                ("id".into(), p_text(&args, 0)),
                ("org_id".into(), p_text(&args, 1)),
                ("pack_code".into(), p_text(&args, 3)),
                ("semver".into(), p_text(&args, 5)),
                ("content_sha256".into(), p_text(&args, 6)),
                ("status".into(), p_text(&args, 8)),
                ("installed_at_ms".into(), p_text(&args, 9)),
                ("manifest_jcs".into(), p_text(&args, 11)),
                ("trust_state_jcs".into(), p_text(&args, 12)),
                ("activated_at_ms".into(), p_text(&args, 9)),
            ]));
        } else if sql.starts_with("INSERT INTO tax_rule(") {
            // Retain left/right slice from existing rule row.
            let org = p_text(&args, 0);
            let old_id = p_text(&args, 1);
            let new_id = p_text(&args, 2);
            let now = p_text(&args, 3);
            let from = p_text(&args, 4);
            let to = p_text(&args, 5);
            if let Some(old) = self
                .state
                .rules
                .iter()
                .find(|r| r.get("org_id") == Some(&org) && r.get("id") == Some(&old_id))
                .cloned()
            {
                let mut retained = old;
                retained.insert("id".into(), new_id);
                retained.insert("recorded_at_ms".into(), now);
                retained.insert("valid_from".into(), from);
                if to.is_empty() {
                    retained.remove("valid_to");
                } else {
                    retained.insert("valid_to".into(), to);
                }
                retained.remove("superseded_at");
                retained.remove("superseded_by_id");
                self.state.rules.push(retained);
            }
        } else if sql.starts_with("INSERT INTO tax_rule ") {
            let mut row = BTreeMap::from([
                ("id".into(), p_text(&args, 0)),
                ("org_id".into(), p_text(&args, 1)),
                ("rule_code".into(), p_text(&args, 3)),
                ("rule_key".into(), p_text(&args, 4)),
                ("rate_num".into(), p_text(&args, 12)),
                ("rate_den".into(), p_text(&args, 13)),
                ("valid_from".into(), p_text(&args, 20)),
                ("recorded_at_ms".into(), p_text(&args, 8)),
            ]);
            if args.len() > 25 && !p_text(&args, 25).is_empty() {
                row.insert("valid_to".into(), p_text(&args, 25));
            }
            self.state.rules.push(row);
        } else if sql.starts_with("UPDATE tax_rule SET superseded_at=") {
            let org = p_text(&args, 0);
            let old_id = p_text(&args, 1);
            let by_id = p_text(&args, 2);
            let now = p_text(&args, 3);
            for r in &mut self.state.rules {
                if r.get("org_id") == Some(&org) && r.get("id") == Some(&old_id) {
                    r.insert("superseded_at".into(), now.clone());
                    r.insert("superseded_by_id".into(), by_id.clone());
                }
            }
        } else if sql.starts_with("INSERT INTO tax_pack_apply_log") {
            let passed = matches!(args.get(5), Some(Param::Bool(true)));
            self.state.apply_logs.push(BTreeMap::from([
                ("id".into(), p_text(&args, 0)),
                ("org_id".into(), p_text(&args, 1)),
                ("pack_code".into(), p_text(&args, 2)),
                ("semver".into(), p_text(&args, 3)),
                ("content_sha256".into(), p_text(&args, 4)),
                ("golden_passed".into(), passed.to_string()),
                ("recorded_at_ms".into(), p_text(&args, 6)),
            ]));
        } else if sql.contains("UPDATE tax_pack_install SET status='SUPERSEDED'") {
            let org = p_text(&args, 0);
            let code = p_text(&args, 1);
            for r in &mut self.state.installs {
                if r.get("org_id") == Some(&org)
                    && r.get("pack_code") == Some(&code)
                    && r.get("status").map(String::as_str) == Some("ACTIVE")
                {
                    r.insert("status".into(), "SUPERSEDED".into());
                }
            }
        } else if sql.contains("UPDATE tax_pack_install SET status='ACTIVE'") {
            let org = p_text(&args, 0);
            let id = p_text(&args, 1);
            let now = p_text(&args, 2);
            for r in &mut self.state.installs {
                if r.get("org_id") == Some(&org) && r.get("id") == Some(&id) {
                    r.insert("status".into(), "ACTIVE".into());
                    r.insert("activated_at_ms".into(), now.clone());
                }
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

impl TaxStorePort for InMemoryInstallStore {
    const PERIOD_INPUTS: &'static str = "";

    fn rows(
        &mut self,
        sql: &str,
        args: Vec<Param>,
    ) -> impl Future<Output = Result<Vec<Row>, ProblemDetails>> + Send {
        let out = if sql.contains("FROM regc_package") {
            let h = p_text(&args, 0);
            self.state
                .packages
                .get(&h)
                .map(|id| {
                    let meta = json!({"trustedRootJcs": self.state.root_jcs}).to_string();
                    vec![BTreeMap::from([
                        ("id".into(), id.clone()),
                        ("signature_meta".into(), meta),
                    ])]
                })
                .unwrap_or_default()
        } else if sql.contains("SELECT trust_state_jcs FROM tax_pack_install") {
            let org = p_text(&args, 0);
            self.state
                .installs
                .iter()
                .rev()
                .find(|r| r.get("org_id") == Some(&org))
                .cloned()
                .into_iter()
                .collect()
        } else if sql.contains("FROM lic_scope_state") {
            if self.state.subscription_until.is_empty() {
                Vec::new()
            } else {
                let env = json!({
                    "payload": {
                        "planeBRegcontent": {
                            "updatesUntil": self.state.subscription_until,
                            "channels": self.state.subscription_channels,
                        }
                    }
                })
                .to_string();
                vec![BTreeMap::from([("signed_envelope_jcs".into(), env)])]
            }
        } else if sql.contains("FROM tax_jurisdiction") {
            let iso = p_text(&args, 0);
            self.state
                .jurisdictions
                .get(&iso)
                .map(|id| vec![BTreeMap::from([("id".into(), id.clone())])])
                .unwrap_or_default()
        } else if sql.contains("FROM tax_pack_install") && sql.contains("status='ACTIVE'") {
            let org = p_text(&args, 0);
            let code = p_text(&args, 1);
            self.state
                .installs
                .iter()
                .filter(|r| {
                    r.get("org_id") == Some(&org)
                        && r.get("pack_code") == Some(&code)
                        && r.get("status").map(String::as_str) == Some("ACTIVE")
                })
                .cloned()
                .collect()
        } else if sql.contains("FROM tax_pack_install") && sql.contains("content_sha256=$3") {
            let org = p_text(&args, 0);
            let code = p_text(&args, 1);
            let h = p_text(&args, 2);
            self.state
                .installs
                .iter()
                .rev()
                .filter(|r| {
                    r.get("org_id") == Some(&org)
                        && r.get("pack_code") == Some(&code)
                        && r.get("content_sha256") == Some(&h)
                })
                .cloned()
                .collect()
        } else if sql.contains("FROM tax_pack_apply_log") {
            let org = p_text(&args, 0);
            let code = p_text(&args, 1);
            let mut rows: Vec<Row> = self
                .state
                .apply_logs
                .iter()
                .filter(|r| {
                    r.get("org_id") == Some(&org)
                        && r.get("pack_code") == Some(&code)
                        && r.get("golden_passed").map(String::as_str) == Some("true")
                })
                .cloned()
                .collect();
            rows.sort_by(|a, b| b.get("recorded_at_ms").cmp(&a.get("recorded_at_ms")));
            rows.truncate(1);
            rows
        } else if sql.contains("FROM tax_rule") && sql.contains("rule_key=$2") {
            let org = p_text(&args, 0);
            let rk = p_text(&args, 1);
            let from = p_text(&args, 2);
            let to = p_text(&args, 3);
            self.state
                .rules
                .iter()
                .filter(|r| {
                    r.get("org_id") == Some(&org)
                        && r.get("rule_key") == Some(&rk)
                        && !r.contains_key("superseded_at")
                        && r.get("valid_to")
                            .is_none_or(|vt| vt.as_str() > from.as_str())
                        && (to.is_empty()
                            || r.get("valid_from")
                                .is_some_and(|vf| vf.as_str() < to.as_str()))
                })
                .cloned()
                .collect()
        } else if sql.contains("FROM tax_rule") {
            let org = p_text(&args, 0);
            self.state
                .rules
                .iter()
                .filter(|r| r.get("org_id") == Some(&org) && !r.contains_key("superseded_at"))
                .cloned()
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
        ready(Ok(Vec::new()))
    }
}

fn ctx() -> TenantCtx {
    TenantCtx {
        org_id: OrgId::from_parts(1, 0, 10),
        actor_id: ActorId::from_parts(1, 0, 11),
        actor_kind: ActorKind::Human,
        tenant_id: TenantId::from_parts(1, 0, 12),
        session_id: SessionId::from_parts(1, 0, 13),
        active_role_id: "org_admin".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::from_parts(1, 0, 14),
        visible_direction_ids: "*".into(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}

fn root_envelope(expires: &str) -> Res<String> {
    let mut keys = json!({});
    for (name, n) in [("a", 11), ("b", 12), ("c", 13)] {
        keys[name] = json!({"keytype":"ed25519","scheme":"ed25519","keyval":{"public":public(n)}});
    }
    let one = json!({"threshold":1,"keyids":["a"]});
    let body = json!({
        "_type": "root",
        "version": 1,
        "expires": expires,
        "keys": keys,
        "roles": {"root": {"threshold": 2, "keyids": ["a", "b", "c"]}, "timestamp": one, "snapshot": one, "targets": one}
    });
    Ok(envelope(body, &[("a", &key(11)), ("b", &key(12))])?)
}

struct BundleSpec<'a> {
    version: u32,
    semver: &'a str,
    rule_from: &'a str,
    rule_to: &'a str,
    rate_num: i64,
    rate_den: i64,
    golden_expected: i64,
    golden_date: &'a str,
    at: jiff::Timestamp,
}

fn make_bundle(spec: BundleSpec<'_>) -> Res<(Archive, BundleMetadata, String)> {
    let BundleSpec {
        version,
        semver,
        rule_from,
        rule_to,
        rate_num,
        rate_den,
        golden_expected,
        golden_date,
        at,
    } = spec;
    let exported = (at - jiff::SignedDuration::from_secs(60)).to_string();
    let expires = (at + jiff::SignedDuration::from_secs(86_400)).to_string();
    let manifest_val = json!({
        "packId": "base-xx",
        "version": semver,
        "minSdkVersion": "0.1.0",
        "jurisdiction": "XX",
        "channel": "stable",
        "packKind": "federal_base",
        "extensionSlots": [],
        "populatedSlots": []
    });
    let manifest = canonical(&manifest_val)?.into_bytes();
    let rules = json!([{
        "rule_code": "sales",
        "valid_from": rule_from,
        "valid_to": rule_to,
        "rate_num": rate_num,
        "rate_den": rate_den,
        "rounding_mode": aifina_core::RoundingMode::HalfUp,
        "condition_cel": "true",
        "minimum": null,
        "maximum": null,
        "repartition": {"sales_out": 1},
        "gl_role": "tax_payable",
        "entry_kind": aifina_tax::domain::entry_kind::EntryKind::TaxOutput,
        "legal_source_ref": "synthetic-ref"
    }]);
    let golden = json!([{
        "basis": {
            "amount": {"minor": "1000", "currency": "RUB"},
            "reporting_amount": {"minor": "1000", "currency": "RUB"},
            "exponent": 2,
            "reporting_exponent": 2
        },
        "date": golden_date,
        "expected": {"minor": golden_expected.to_string(), "currency": "RUB"},
        "doc_type": "SALE"
    }]);
    let bytes = format!("archive-{semver}-{rate_num}-{rate_den}-{golden_expected}").into_bytes();
    let digest = sha(&bytes);
    let sig = key(11).sign(&manifest).to_bytes().to_vec();
    let files = BTreeMap::from([
        ("rules.json".into(), rules.to_string().into_bytes()),
        (
            "coa_profile.json".into(),
            json!({"tax_payable": "68"}).to_string().into_bytes(),
        ),
        (
            "onboarding_presets.json".into(),
            json!([]).to_string().into_bytes(),
        ),
        (
            "report_mappings.json".into(),
            json!({}).to_string().into_bytes(),
        ),
        (
            "coverage_registry.json".into(),
            json!({"XX": "VerifiedRateActive"}).to_string().into_bytes(),
        ),
        (
            "golden_tests/basic.json".into(),
            golden.to_string().into_bytes(),
        ),
    ]);
    let signers = [("a", &key(11))];
    let export = envelope(
        json!({"exportedAtUtc": exported, "targetSha256": digest}),
        &signers,
    )?;
    let targets = envelope(
        json!({"_type": "targets", "version": version, "expires": expires,
            "targets": {"base-xx": {"length": bytes.len(), "hashes": {"sha256": digest}}}}),
        &signers,
    )?;
    let snapshot = envelope(
        json!({"_type": "snapshot", "version": version, "expires": expires,
            "meta": {"targets.json": link(&targets, version)}}),
        &signers,
    )?;
    let timestamp = envelope(
        json!({"_type": "timestamp", "version": version, "expires": expires,
            "meta": {"snapshot.json": link(&snapshot, version)}}),
        &signers,
    )?;
    Ok((
        Archive {
            bytes,
            manifest,
            signature: sig,
            files,
            module: None,
        },
        BundleMetadata {
            roots: vec![],
            timestamp,
            snapshot,
            targets,
            delegated: None,
            export,
        },
        digest,
    ))
}

#[test]
fn basis_binding_interval_split_noop_rollback_and_pointer_recovery() -> Res {
    block_on(async {
        let now = jiff::Timestamp::now();
        let now_ms = now.as_millisecond();
        let root_exp = (now + jiff::SignedDuration::from_secs(30 * 86_400)).to_string();
        let sub_until = (now + jiff::SignedDuration::from_secs(30 * 86_400)).to_string();
        let ctx = ctx();
        let mut store =
            InMemoryInstallStore::new(root_envelope(&root_exp)?, &sub_until, &["stable"]);

        // 1. Install r1 (1/10) covering [2026-12-01, 2027-01-01).
        let (a1, m1, h1) = make_bundle(BundleSpec {
            version: 1,
            semver: "1.0.0",
            rule_from: "2026-12-01",
            rule_to: "2027-01-01",
            rate_num: 1,
            rate_den: 10,
            golden_expected: 100,
            golden_date: "2026-12-15",
            at: now,
        })?;
        store.register_package(&h1, "pkg_01J00000000000000000000001");
        let r1 = install_with_basis(
            &mut store,
            &ctx,
            a1,
            &m1,
            "base-xx",
            InstallBasisExpectation::default(),
            now_ms,
            |_, _, _| Ok(()),
        )
        .await?;
        assert_eq!(r1.outcome, "Activated");
        assert_eq!(
            check_projection_integrity(&mut store, &ctx, "base-xx")
                .await?
                .active_content_sha256,
            h1
        );

        // 2. Basis drift between preview and install fails closed without modifying r1.
        let (a2_drift, m2_drift, h2) = make_bundle(BundleSpec {
            version: 2,
            semver: "1.1.0",
            rule_from: "2026-12-29",
            rule_to: "2026-12-31",
            rate_num: 1,
            rate_den: 8,
            golden_expected: 125,
            golden_date: "2026-12-29",
            at: now,
        })?;
        store.register_package(&h2, "pkg_01J00000000000000000000002");
        let drift = install_with_basis(
            &mut store,
            &ctx,
            a2_drift,
            &m2_drift,
            "base-xx",
            InstallBasisExpectation {
                expected_active_sha256: Some("f".repeat(64)),
                expected_parent_sha256: None,
            },
            now_ms,
            |_, _, _| Ok(()),
        )
        .await
        .err()
        .ok_or("expected install_basis_changed")?;
        assert_eq!(
            (drift.status, drift.code.as_str()),
            (409, "aifina.tax.install_basis_changed")
        );
        assert_eq!(store.state.rules.len(), 1);

        // 3. Install r2 (1/8) on [2026-12-29, 2026-12-31) with verified basis -> splits both sides!
        let (a2, m2, _) = make_bundle(BundleSpec {
            version: 2,
            semver: "1.1.0",
            rule_from: "2026-12-29",
            rule_to: "2026-12-31",
            rate_num: 1,
            rate_den: 8,
            golden_expected: 125,
            golden_date: "2026-12-29",
            at: now,
        })?;
        let r2 = install_with_basis(
            &mut store,
            &ctx,
            a2,
            &m2,
            "base-xx",
            InstallBasisExpectation {
                expected_active_sha256: Some(h1.clone()),
                expected_parent_sha256: None,
            },
            now_ms + 1,
            |_, _, _| Ok(()),
        )
        .await?;
        assert_eq!(r2.outcome, "Activated");

        let active_rules: Vec<(&str, &str, &str)> = store
            .state
            .rules
            .iter()
            .filter(|r| !r.contains_key("superseded_at"))
            .map(|r| {
                (
                    r.get("valid_from").map(String::as_str).unwrap_or(""),
                    r.get("valid_to").map(String::as_str).unwrap_or(""),
                    r.get("rate_den").map(String::as_str).unwrap_or(""),
                )
            })
            .collect();
        assert_eq!(active_rules.len(), 3);
        assert!(active_rules.contains(&("2026-12-01", "2026-12-29", "10")));
        assert!(active_rules.contains(&("2026-12-29", "2026-12-31", "8")));
        assert!(active_rules.contains(&("2026-12-31", "2027-01-01", "10")));
        assert_eq!(
            check_projection_integrity(&mut store, &ctx, "base-xx")
                .await?
                .checked_rule_count,
            3
        );
        // Original r1 row preserved with superseded_at (never deleted).
        assert_eq!(
            store
                .state
                .rules
                .iter()
                .filter(|r| r.contains_key("superseded_at"))
                .count(),
            1
        );
        assert_eq!(store.deletes, 0);

        // 4. Repeat already-installed r2 returns NoopAlreadyInstalled even after subscription expires!
        store.state.subscription_until = (now - jiff::SignedDuration::from_secs(60)).to_string();
        let (a2_rep, m2_rep, _) = make_bundle(BundleSpec {
            version: 2,
            semver: "1.1.0",
            rule_from: "2026-12-29",
            rule_to: "2026-12-31",
            rate_num: 1,
            rate_den: 8,
            golden_expected: 125,
            golden_date: "2026-12-29",
            at: now,
        })?;
        let noop = install_with_basis(
            &mut store,
            &ctx,
            a2_rep,
            &m2_rep,
            "base-xx",
            InstallBasisExpectation {
                expected_active_sha256: Some(h1.clone()),
                expected_parent_sha256: None,
            },
            now_ms + 2,
            |_, _, _| Ok(()),
        )
        .await?;
        assert_eq!(noop.outcome, "NoopAlreadyInstalled");
        assert_eq!(noop.aggregate_id, r2.aggregate_id);

        // 5. Golden failure rolls back savepoint, logs refusal, keeps r2 active.
        store.state.subscription_until =
            (now + jiff::SignedDuration::from_secs(30 * 86_400)).to_string();
        let (a3_bad, m3_bad, h3_bad) = make_bundle(BundleSpec {
            version: 3,
            semver: "1.2.0",
            rule_from: "2026-12-29",
            rule_to: "2026-12-31",
            rate_num: 1,
            rate_den: 5,
            golden_expected: 999,
            golden_date: "2026-12-29",
            at: now,
        })?;
        store.register_package(&h3_bad, "pkg_01J00000000000000000000003");
        let rules_before = store.state.rules.len();
        let refused = install_with_basis(
            &mut store,
            &ctx,
            a3_bad,
            &m3_bad,
            "base-xx",
            InstallBasisExpectation::default(),
            now_ms + 3,
            |_, _, _| Ok(()),
        )
        .await?;
        assert_eq!(refused.outcome, "GoldenRefused");
        assert_eq!(store.state.rules.len(), rules_before);
        assert_eq!(
            check_projection_integrity(&mut store, &ctx, "base-xx")
                .await?
                .active_content_sha256,
            h2
        );

        // 6. Simulate interrupted active-pointer update -> calculation held, recovery restores pointer without deletes.
        for r in &mut store.state.installs {
            if r.get("content_sha256") == Some(&h2) {
                r.insert("status".into(), "STAGED".into());
            } else if r.get("content_sha256") == Some(&h1) {
                r.insert("status".into(), "ACTIVE".into());
            }
        }
        let incomplete = check_projection_integrity(&mut store, &ctx, "base-xx")
            .await
            .err()
            .ok_or("expected pack_projection_incomplete")?;
        assert_eq!(
            (incomplete.status, incomplete.code.as_str()),
            (409, "aifina.tax.pack_projection_incomplete")
        );
        let recovered =
            recover_active_pointer_from_log(&mut store, &ctx, "base-xx", now_ms + 4).await?;
        assert_eq!(recovered.outcome, "PointerRecovered");
        assert_eq!(recovered.aggregate_id, r2.aggregate_id);
        assert_eq!(store.deletes, 0);
        let aligned =
            recover_active_pointer_from_log(&mut store, &ctx, "base-xx", now_ms + 5).await?;
        assert_eq!(aligned.outcome, "NoopAlreadyAligned");

        // 7. Overlap detector rejects conflicting active intervals for the same rule key.
        let overlap = ensure_single_active_rule_per_date(&[
            ActiveRuleInterval {
                id: "r1".into(),
                rule_key: "base-xx/sales".into(),
                valid_from: BusinessDate::new(2026, 12, 1)?,
                valid_to: Some(BusinessDate::new(2026, 12, 30)?),
            },
            ActiveRuleInterval {
                id: "r2".into(),
                rule_key: "base-xx/sales".into(),
                valid_from: BusinessDate::new(2026, 12, 29)?,
                valid_to: Some(BusinessDate::new(2026, 12, 31)?),
            },
        ])
        .err()
        .ok_or("expected overlap conflict")?;
        assert_eq!(
            (overlap.status, overlap.code.as_str()),
            (409, "aifina.tax.overlapping_active_rules")
        );
        Ok(())
    })
}
