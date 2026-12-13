//! Shared approval and post-commit operator transitions for both archive hosts.
use aifina_authz::TrustedMfaEvidence;
use aifina_core::{OrgId, ProblemDetails, TaxId, TenantCtx, canonicalize_jcs_bytes};
use aifina_ports::{
    BoxFuture, EgressPort, EgressRequest, EgressResponse, FileCustodyPort, HumanActorProof,
};
use aifina_store_sqlite::engines::tks::{
    approval::{ABILITY, Approval},
    delivery::*,
};
use aifina_testkit::{archive_evidence_scenario::*, archive_retention_scenario::Res};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

pub(super) fn configured(test: &str) -> Res<bool> {
    if std::env::var_os("AIFINA_ARCHIVE_TEST_CHILD").is_some() {
        return Ok(false);
    }
    let dir = tempfile::tempdir()?;
    std::fs::write(dir.path().join("ON_DOCNPNO_5_03.xsd"), SCHEMA)?;
    let result = std::process::Command::new(std::env::current_exe()?)
        .args(["--exact", test, "--nocapture"])
        .env("AIFINA_ARCHIVE_TEST_CHILD", "1")
        .env_remove("AIFINA_TKS_CSP_VERSION")
        .env(
            "AIFINA_PRIMARY_XSD_DIR",
            std::env::var_os("AIFINA_PRIMARY_XSD_DIR").unwrap_or_else(|| dir.path().into()),
        )
        .status()?;
    assert!(result.success());
    Ok(true)
}

pub(super) fn approved(c: &TenantCtx, body: &Value, at: i64) -> Res<Approval> {
    let issued = at / 1000;
    let proof = HumanActorProof {
        actor_user_id: c.actor_id.to_owned(),
        session_id: c.session_id.to_owned(),
        proof_token: "verified-factor".into(),
        issued_at_epoch_seconds: issued,
        max_age_seconds: 300,
    };
    let evidence = TrustedMfaEvidence {
        actor_user_id: c.actor_id.to_owned(),
        session_id: c.session_id.to_owned(),
        issued_at_epoch_seconds: issued,
        factor_kind: "webauthn_passkey".into(),
        verified: true,
        payment_scope: None,
        bound_operation: Some(ABILITY.into()),
        bound_account: None,
        bound_amount_minor: None,
    };
    Ok(Approval::verify(c, body, proof, &evidence, false, issued)?)
}

pub(super) async fn claim(store: &impl DeliveryStore, c: &TenantCtx, id: &TaxId, now: i64) -> Res {
    let gate = tokio::sync::Barrier::new(2);
    let take = async || {
        gate.wait().await;
        store
            .transition(c, id, Transition::Claim("ASTRAL_PLATFORM"), now)
            .await
    };
    let raw = match tokio::try_join!(take(), take())? {
        (Claim::Send(raw), Claim::Lookup) | (Claim::Lookup, Claim::Send(raw)) => raw,
        _ => return Err("expected one send and one lookup".into()),
    };
    let payload: Value = serde_json::from_str(&raw)?;
    assert_eq!(raw.as_bytes(), canonicalize_jcs_bytes(&payload)?);
    assert_eq!(payload["formKnd"], "1184076");
    assert_eq!(payload["submissionId"], id.as_str());
    assert_eq!(payload["flowKind"], "OUTBOUND_DOCNPNO_503");
    Ok(())
}

struct Journal<'a>(&'a TenantCtx, &'a TaxId, Value, AtomicUsize);
impl EgressPort for Journal<'_> {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        _: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async {
            Err(ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "unexpected resend",
            ))
        })
    }
    fn lookup_delivery_receipt<'a>(
        &'a self,
        org: &'a OrgId,
        key: &'a str,
    ) -> BoxFuture<'a, Result<Option<EgressResponse>, ProblemDetails>> {
        Box::pin(async move {
            assert_eq!(org, &self.0.org_id);
            assert_eq!(key, self.1.as_str());
            self.3.fetch_add(1, SeqCst);
            Ok(Some(EgressResponse {
                status_code: 200,
                headers: Default::default(),
                body_bytes: canonicalize_jcs_bytes(&self.2).map_err(|e| {
                    ProblemDetails::from_code("aifina.tax.invalid_input", e.to_string())
                })?,
            }))
        })
    }
}

/// The operator accepted before the process lost its reply. Recovery is lookup only.
pub(super) async fn reconcile(
    store: &impl DeliveryStore,
    c: &TenantCtx,
    id: &TaxId,
    cas: &dyn FileCustodyPort,
    now: i64,
) -> Res<Value> {
    let ops = Operators {
        astral: None,
        kontur: OperatorEndpoint {
            uri: "https://standby.test/submit".into(),
            pin: "7".repeat(64),
        },
        verification_keys: Default::default(),
    };
    let receipt = |key: &str| json!({"acceptedAtEpochSeconds":now/1000,"docflowId":"archive-accepted","operatorName":"ASTRAL_PLATFORM","submissionId":key});
    let mut journal = Journal(c, id, receipt(PRIOR), AtomicUsize::new(0));
    let err = deliver(store, c, id, &ops, &journal, cas, now)
        .await
        .err()
        .ok_or("accepted unrelated PDO")?;
    assert_eq!(
        (err.status, err.code.as_str()),
        (422, "aifina.tax.invalid_input")
    );
    assert!(matches!(
        store.transition(c, id, Transition::Inspect, now).await?,
        Claim::Lookup
    ));
    journal.2 = receipt(id.as_str());
    for _ in 0..2 {
        deliver(store, c, id, &ops, &journal, cas, now).await?;
    }
    assert_eq!(journal.3.load(SeqCst), 2);
    Ok(journal.2)
}
