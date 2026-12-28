//! Shared tax engine acceptance observations on real command and query transports.
use crate::{
    document_scenario::Call,
    tax_bundle::{DOCUMENT, Release},
};
use serde_json::{Value, json};
/// Evidence reused after the store has been fully closed and reopened.
pub struct Evidence {
    /// Exact committed request for loss-of-ack replay.
    pub commit: Call,
    /// Corresponding immutable receipt ID.
    pub event: String,
    /// Refused installation.
    pub refused: Call,
    /// Filing entity.
    pub unit: String,
    /// Originally compiled immutable filing.
    pub snapshot: String,
    /// Historical read cutoff observed after the filing unit and original return were committed.
    initial_cutoff_ms: i64,
}
/// Assert a durable one-minor refusal on either side of restart.
pub async fn refused(
    write: &mut impl AsyncFnMut(Call) -> Result<(String, bool), String>,
    call: Call,
) -> Result<(), String> {
    match write(call).await {
        Err(e) if e.contains("aifina.tax.atcp_golden_dry_run_failed") => Ok(()),
        other => Err(format!("expected golden refusal, got {other:?}")),
    }
}
/// Install a signed release, fail its successor, quote, commit, observe and reverse.
pub async fn exercise(
    write: impl AsyncFn(Call) -> Result<(String, bool), String>,
    mut query: impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    valid: &Release,
    bad: &Release,
    rollback_error: &str,
) -> Result<Evidence, String> {
    let install = |key| Call::new("tax.install_pack", key, valid.request.clone());
    let (first, second) =
        futures_util::future::join(write(install("valid")), write(install("same-release"))).await;
    assert_eq!(first?.0, second?.0);
    let rejected = Call::new("tax.install_pack", "rejected", bad.request.clone());
    refused(&mut async |call| write(call).await, rejected.clone()).await?;
    for preset in ["ineligible", "missing"] {
        let outcome=write(Call::new("tax.provision_filing_unit",preset,json!({"packCode":"general","preset":preset,"period":"2026-03","start":"2026-03-01","end":"2026-03-31"}))).await;
        assert!(outcome.is_err(), "unexpected provisioning for {preset}");
    }
    assert_eq!(
        query("tax.evaluate_thresholds", json!({"asOfDate":"2026-03-31"})).await?,
        json!([]),
        "failed onboarding must leave zero partial filing/threshold rows"
    );
    let started = std::time::Instant::now();
    let (unit,_)=write(Call::new("tax.provision_filing_unit","unit",json!({"packCode":"general","preset":"general","period":"2026-03","start":"2026-03-01","end":"2026-03-31"}))).await?;
    assert!(
        started.elapsed() < std::time::Duration::from_secs(1),
        "local onboarding exceeded one second"
    );
    let refs = json!({"filingUnitId":unit,"sourceDocId":DOCUMENT});
    for (n, expected) in ["900", "900", "918", "880", "930"].into_iter().enumerate() {
        let quote = query(
            "tax.quote",
            json!({"filingUnitId":unit,"sourceDocId":format!("doc_01J0000000000000000000008{n}")}),
        )
        .await?;
        assert_eq!(quote["legs"][0]["reporting_tax"]["minor"], expected);
        assert_eq!(quote["legs"][0]["tax"]["minor"], "10");
    }
    let quote = query("tax.quote", refs.clone()).await?;
    assert_eq!(quote["legs"][0]["entry_kind"], "TAX_OUTPUT");
    assert_eq!(quote["legs"][0]["tax"]["minor"], "101");
    match write(Call::new("tax.commit", "refused-tag", refs.clone())).await {
        Err(e) if e.contains(rollback_error) => (),
        other => return Err(format!("expected transactional rollback, got {other:?}")),
    }
    let commit = Call::new("tax.commit", "post", refs);
    let (first, second) =
        futures_util::future::join(write(commit.clone()), write(commit.clone())).await;
    let (event, first_replay) = first?;
    let (other, second_replay) = second?;
    assert_eq!(event, other);
    assert_ne!(first_replay, second_replay);
    let cutoff = json!({"asOfDate":"2026-03-31"});
    let after = query("tax.evaluate_thresholds", cutoff.clone()).await?;
    assert_eq!(after[0]["gross"]["minor"], "1005");
    assert_eq!(after[0]["status"], "BREACHED");
    write(Call::new("tax.reverse", "storno", json!({"eventId":event}))).await?;
    let after = query("tax.evaluate_thresholds", cutoff).await?;
    assert_eq!(after[0]["gross"]["minor"], "0");
    assert_eq!(after[0]["txCount"], 0);
    crate::tax_reconcile::reconcile_gl_and_roles(&unit, &write, &mut query).await?;
    let ret = |k, form| {
        let body = json!({"filingUnitId":unit,"period":"2026-03","formCode":form});
        Call::new("tax.compile_return", k, body)
    };
    let (snapshot, _) = write(ret("ready", "general")).await?;
    write(ret("book-difference", "adjustment")).await?;
    for (k, f, code) in [
        (
            "blocking-control",
            "critical",
            "aifina.tax.ks_critical_refusal",
        ),
        ("bad-schema", "invalid", "aifina.tax.xsd_validation_failed"),
    ] {
        let res = write(ret(k, f)).await;
        assert!(
            matches!(res, Err(ref e) if e.contains(code)),
            "{k}: {res:?}"
        );
    }
    Ok(Evidence {
        initial_cutoff_ms: jiff::Timestamp::now().as_millisecond(),
        unit,
        snapshot,
        event,
        commit,
        refused: rejected,
    })
}
/// Assert installed digest, trust watermark, failed audit, event/amendment provenance, and tags.
pub const AUDIT: &str = "SELECT (SELECT COUNT(*) FROM tax_pack_install WHERE status='ACTIVE' AND semver='1.0.0' AND trust_state_jcs LIKE '%\"targets\":[1,%') AS active, (SELECT COUNT(*) FROM tax_rule WHERE org_id IS NOT NULL) AS rules, (SELECT COUNT(*) FROM tax_pack_apply_log WHERE NOT golden_passed) AS refused, (SELECT COUNT(*) FROM tax_event WHERE length(context_snapshot_jcs) > 2) AS events, (SELECT COUNT(*) FROM tax_entry_tag) AS tags, (SELECT COUNT(*) FROM tax_amendment_proposal a JOIN tax_event e ON e.org_id=a.org_id AND e.id=a.event_id AND a.pack_sha256=e.pack_sha256 AND a.rule_snapshot_hash=e.rule_snapshot_hash JOIN tax_pack_install i ON i.org_id=e.org_id AND i.content_sha256=e.pack_sha256 AND i.status='ACTIVE') AS prov, (SELECT COUNT(*) FROM tax_ledger_entry e JOIN tax_rule r ON r.org_id=e.org_id AND r.id=e.rule_id WHERE (r.rule_code='standard' AND e.entry_kind='TAX_OUTPUT') OR (r.rule_code='credit_input' AND e.entry_kind='TAX_INPUT') OR (r.rule_code='transit_advance' AND e.entry_kind='TAX_ADVANCE')) AS classified, (SELECT SUM(sign*tax_amount_minor) FROM tax_ledger_entry) AS balance";
/// Exact 15 canonical P4.1 tax tables (`10` core + `5` return/audit/amendment tables).
pub const TAX_TABLES_15: &str = "('tax_jurisdiction','tax_pack_install','tax_regime','tax_filing_unit','tax_rule','tax_period_lock','tax_event','tax_ledger_entry','tax_entry_tag','tax_threshold_state','tax_return_snapshot','tax_return_file','tax_control_finding','tax_pack_apply_log','tax_amendment_proposal')";

impl Evidence {
    /// Correction of a previously posted document after the filing was sealed.
    pub fn late_correction(&self) -> Call {
        Call::new(
            "tax.reverse",
            "late-adjustment",
            json!({"eventId": self.event}),
        )
    }
    /// Compile the exact original input after reopening the host.
    pub fn replay_return(&self) -> Call {
        Call::new(
            "tax.compile_return",
            "pinned-return",
            json!({"filingUnitId":self.unit,"formCode":"general","period":"2026-03","baseSnapshotId":self.snapshot}),
        )
    }
}

/// Late storage fault after writing the event and ledger leg but before inserting its first tag.
pub fn failure_trigger(pg: bool) -> String {
    let condition = "EXISTS(SELECT 1 FROM tax_ledger_entry l JOIN tax_event e ON e.org_id=l.org_id AND e.id=l.event_id WHERE l.org_id=NEW.org_id AND l.id=NEW.ledger_entry_id AND e.idempotency_key='metadata-contract-refused-tag')";
    if pg {
        format!(
            "CREATE FUNCTION public.refuse_test_tag() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF {condition} THEN RAISE EXCEPTION 'injected tag failure'; END IF; RETURN NEW; END $$; CREATE TRIGGER reject_test_tag BEFORE INSERT ON tax_entry_tag FOR EACH ROW EXECUTE FUNCTION public.refuse_test_tag();"
        )
    } else {
        format!(
            "CREATE TRIGGER reject_test_tag BEFORE INSERT ON tax_entry_tag WHEN {condition} BEGIN SELECT RAISE(ABORT,'injected tag failure'); END;"
        )
    }
}

/// Set the final filing state through the existing period-lock table.
pub const SEAL: &str =
    "UPDATE tax_period_lock SET lock_status='FILED_LOCKED' WHERE lock_status='OPEN'";
/// Reproduce the original filing after a successful future amendment, then query both temporal axes.
pub async fn future_amendment(
    e: &Evidence,
    release: &Release,
    write: impl AsyncFn(Call) -> Result<(String, bool), String>,
    read: impl AsyncFn(&str, Value) -> Result<Value, String>,
) -> Result<(), String> {
    write(Call::new(
        "tax.install_pack",
        "future",
        release.request.clone(),
    ))
    .await?;
    assert_eq!(write(e.replay_return()).await?.0, e.snapshot);
    for (n, expected) in [(1, "101"), (2, "201"), (3, "201")] {
        let doc = format!("doc_01J0000000000000000000000{n}");
        let mut args = json!({"filingUnitId":e.unit,"sourceDocId":doc});
        let current = read("tax.quote", args.clone()).await?;
        assert_eq!(current["legs"][0]["tax"]["minor"], expected);
        args["knowledgeCutoffAt"] = json!(e.initial_cutoff_ms);
        let historical = read("tax.quote", args).await?;
        assert_eq!(historical["legs"][0]["tax"]["minor"], "101");
    }
    Ok(())
}

/// Re-sign the existing publisher's test entitlement with expired Plane B and a valid accounting plane.
pub fn expired_entitlement(sk: &ed25519_dalek::SigningKey) -> Result<(String, String), String> {
    let v: Value = serde_json::from_str(&crate::license::signed_license_until(
        sk,
        2,
        "2026-02-01T00:00:00Z",
    )?)
    .map_err(|e| e.to_string())?;
    Ok((
        aifina_core::canonicalize_jcs_string(&v["envelope"]).map_err(|e| e.to_string())?,
        aifina_core::jcs_sha256_hex(&v["envelope"]["payload"]).map_err(|e| e.to_string())?,
    ))
}
/// Exercise the existing verified release and refuse a new one after subscription expiry.
pub async fn expired(
    e: &Evidence,
    new: &Release,
    write: impl AsyncFn(Call) -> Result<(String, bool), String>,
    read: impl AsyncFn(&str, Value) -> Result<Value, String>,
) -> Result<String, String> {
    let exp = write(Call::new(
        "tax.install_pack",
        "expired",
        new.request.clone(),
    ))
    .await;
    assert!(
        matches!(exp, Err(ref m) if m.contains("aifina.tax.subscription_expired")),
        "{exp:?}"
    );
    let q = read(
        "tax.quote",
        json!({"sourceDocId":DOCUMENT,"filingUnitId":e.unit}),
    )
    .await?;
    assert_eq!(q["legs"][0]["tax"]["minor"], "101");
    let body = json!({"formCode":"general","period":"2026-03","filingUnitId":e.unit});
    Ok(write(Call::new("tax.compile_return", "stale-export", body))
        .await?
        .0)
}
