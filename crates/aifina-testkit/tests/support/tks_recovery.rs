//! Shared integration contract compiled by the two host binaries only.
use aifina_authz::TrustedMfaEvidence;
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, ProblemDetails, SessionId, TaxId, TenantCtx,
    TenantId,
};
use aifina_ports::{
    BoxFuture, CustodyBlobRef, EgressHttpMethod, EgressPort, EgressRequest, EgressResponse,
    FileCustodyPort, HumanActorProof, TksPdoReceipt,
};
use aifina_store_sqlite::engines::tks::{
    approval::{ABILITY, Approval},
    delivery::{Claim, DeliveryStore, OperatorEndpoint, Operators, Transition, deliver},
};
use aifina_testkit::{
    tks_history::{ORG, TENANT},
    tks_receipts::*,
};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::{sync::Barrier, time::timeout};

// Exercise the private post-verification boundary without exporting an unchecked
// sender or replacing the certified verifier in the production delivery engine.
#[path = "../../../aifina-store-sqlite/src/engines/tks/delivery/reservation.rs"]
mod reservation;

pub(super) type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
const WAIT: Duration = Duration::from_secs(15);
pub(super) const QUEUED: &str =
    r#"{"aggregateId":"tax_01J00000000000000000000731","status":"QUEUED"}"#;
pub(super) const FAULTS: [(&str, &str, &str); 3] = [
    ("ru_tks_docflow", "UPDATE", "expected one reserved docflow"),
    ("sys_outbox", "UPDATE", "expected one pending signed event"),
    ("sys_outbox", "INSERT", "expected one PDO event"),
];

pub(super) struct Case {
    pub(super) ctx: TenantCtx,
    id: TaxId,
    journal: ReceiptJournal,
    standby: Operators,
}
impl Case {
    pub(super) fn new() -> TestResult<Self> {
        Ok(Self {
            ctx: TenantCtx {
                org_id: OrgId::parse(ORG)?,
                tenant_id: TenantId::parse(TENANT)?,
                actor_id: ActorId::generate(),
                actor_kind: ActorKind::Human,
                session_id: SessionId::generate(),
                active_role_id: "chief_accountant".into(),
                staff_epoch: 1,
                policy_epoch: 1,
                visible_direction_ids: "*".into(),
                read_sensitive: true,
                correlation_id: CommandReceiptId::generate(),
            },
            id: TaxId::parse(ID)?,
            journal: ReceiptJournal::default(),
            standby: Operators {
                astral: None,
                kontur: OperatorEndpoint {
                    uri: "https://standby.test/submit".into(),
                    pin: "7".repeat(64),
                },
            },
        })
    }

    pub(super) fn approved(&self) -> TestResult<(Approval, Value)> {
        let c = &self.ctx;
        let now = CLAIM_AT / 1000;
        let body = json!({"authorityCode":"7701","returnId":"tax_01J0000000000000000000041M","submissionId":ID,"signatureB64":signature()});
        let proof = HumanActorProof {
            actor_user_id: c.actor_id.to_owned(),
            session_id: c.session_id.to_owned(),
            proof_token: "verified-factor".into(),
            issued_at_epoch_seconds: now,
            max_age_seconds: 300,
        };
        let evidence = TrustedMfaEvidence {
            actor_user_id: c.actor_id.to_owned(),
            session_id: c.session_id.to_owned(),
            issued_at_epoch_seconds: now,
            factor_kind: "webauthn_passkey".into(),
            verified: true,
            payment_scope: None,
            bound_operation: Some(ABILITY.into()),
            bound_account: None,
            bound_amount_minor: None,
        };
        Ok((
            Approval::verify(c, &body, proof, &evidence, false, now)?,
            body,
        ))
    }

    pub(super) async fn race(&self, store: &impl DeliveryStore) -> TestResult<Claim> {
        let step = |change| store.transition(&self.ctx, &self.id, change, CLAIM_AT);
        for _ in 0..2 {
            assert!(matches!(step(Transition::Inspect).await?,Claim::Send(raw) if raw==signed()));
        }
        let gate = Barrier::new(2);
        let claim = async || {
            gate.wait().await;
            step(Transition::Claim("ASTRAL_PLATFORM")).await
        };
        let pair = timeout(WAIT, async { tokio::try_join!(claim(), claim()) }).await??;
        let winner = match pair {
            (won @ Claim::Send(_), Claim::Lookup) | (Claim::Lookup, won @ Claim::Send(_)) => won,
            _ => return Err("expected exactly one Send and one Lookup".into()),
        };
        assert!(matches!(&winner, Claim::Send(raw) if raw == &signed()));
        assert!(matches!(step(Transition::Inspect).await?, Claim::Lookup));
        assert_eq!(self.journal.counts(), (0, 0));
        Ok(winner)
    }

    pub(super) async fn send(
        &self,
        store: &(impl DeliveryStore + Sync),
        claim: Claim,
        status: u16,
        code: &str,
    ) -> TestResult {
        let req = EgressRequest {
            org_id: self.ctx.org_id.to_owned(),
            connector_key: "ASTRAL_PLATFORM".into(),
            method: EgressHttpMethod::Post,
            target_uri: "https://original.test/submit".into(),
            headers: [("Idempotency-Key".into(), ID.into())].into(),
            body_bytes: Some(signed().into_bytes()),
            enforce_draft_only_payload_guard: false,
            tls_pin_sha256: Some("8".repeat(64)),
        };
        let gateway = Gateway {
            case: self,
            store,
            gate: None,
        };
        let result = timeout(
            WAIT,
            reservation::dispatch(
                store,
                &self.ctx,
                &self.id,
                &gateway,
                CLAIM_AT,
                claim,
                Some(req),
            ),
        )
        .await?;
        refusal(result, status, code)?;
        assert_eq!(
            self.journal.counts(),
            (usize::from(code == "aifina.infra.upstream_unavailable"), 0)
        );
        Ok(())
    }

    pub(super) async fn fenced<S: DeliveryStore>(
        &self,
        store: impl Fn() -> S,
        status: u16,
        code: &str,
    ) -> TestResult {
        for change in [Transition::Claim("KONTUR_EXTERN"), ack()?] {
            let err = refusal(
                store()
                    .transition(&self.ctx, &self.id, change, ACK_AT)
                    .await,
                status,
                code,
            )?;
            assert_eq!(err.problem_type, "urn:axioma:problem:sys:placement-fenced");
        }
        Ok(())
    }

    pub(super) async fn invalid_receipts(&self, store: &impl DeliveryStore) -> TestResult {
        for (field, detail) in [
            (
                "submission",
                "PDO does not match the reserved operator and submission",
            ),
            (
                "operator",
                "PDO does not match the reserved operator and submission",
            ),
            (
                "flow",
                "PDO does not match the reserved operator and submission",
            ),
            ("time", "invalid PDO timestamp"),
        ] {
            let mut receipt: TksPdoReceipt = serde_json::from_str(PDO)?;
            match field {
                "submission" => receipt.submission_id = TaxId::generate().as_prefixed().to_owned(),
                "operator" => receipt.operator_name = "KONTUR_EXTERN".into(),
                "flow" => receipt.docflow_id = " \t ".into(),
                _ => receipt.accepted_at_epoch_seconds = i64::MAX,
            }
            self.reject(
                store,
                Transition::Acknowledge(receipt, CUSTODY.into()),
                detail,
            )
            .await?;
        }
        Ok(())
    }

    async fn reject(
        &self,
        store: &impl DeliveryStore,
        change: Transition,
        detail: &str,
    ) -> TestResult {
        let err = refusal(
            store.transition(&self.ctx, &self.id, change, ACK_AT).await,
            422,
            "aifina.tax.invalid_input",
        )?;
        assert_eq!(err.detail, detail);
        Ok(())
    }

    async fn relay(
        &self,
        store: &(impl DeliveryStore + Sync),
        vault: &dyn FileCustodyPort,
        gate: Option<&Barrier>,
    ) -> Result<(), ProblemDetails> {
        let gateway = Gateway {
            case: self,
            store,
            gate,
        };
        deliver(
            store,
            &self.ctx,
            &self.id,
            &self.standby,
            &gateway,
            vault,
            ACK_AT,
        )
        .await
    }

    pub(super) async fn unresolved(
        &self,
        store: &(impl DeliveryStore + Sync),
        vault: &dyn FileCustodyPort,
    ) -> TestResult {
        refusal(
            timeout(WAIT, self.relay(store, vault, None)).await?,
            409,
            "aifina.tks.ack_unresolved",
        )?;
        assert_eq!(self.journal.counts(), (0, 1));
        Ok(())
    }

    pub(super) async fn fault(
        &self,
        store: &(impl DeliveryStore + Sync),
        vault: &dyn FileCustodyPort,
        action: &str,
        detail: &str,
    ) -> TestResult {
        if action == "INSERT" {
            self.interrupted(store, vault).await
        } else {
            self.reject(store, ack()?, detail).await
        }
    }

    async fn interrupted(
        &self,
        store: &(impl DeliveryStore + Sync),
        vault: &dyn FileCustodyPort,
    ) -> TestResult {
        let err = refusal(
            timeout(WAIT, self.relay(store, vault, None)).await?,
            422,
            "aifina.tax.invalid_input",
        )?;
        assert_eq!(err.detail, "expected one PDO event");
        assert_eq!(self.journal.counts(), (1, 1));
        self.custody(vault).await
    }

    pub(super) async fn reconcile(
        &self,
        store: &(impl DeliveryStore + Sync),
        vault: &dyn FileCustodyPort,
    ) -> TestResult {
        self.custody(vault).await?;
        let gate = Barrier::new(2);
        let committed = Barrier::new(3);
        let paused = PauseAfterAck(store, &committed);
        let resume = || Box::pin(self.relay(&paused, vault, Some(&gate)));
        // Drop both workers after their database commits but before either
        // caller can observe success. Recovery must rely on durable evidence.
        timeout(WAIT, async {
            tokio::select! {
                result = resume() => Err(format!("first worker returned early: {result:?}")),
                result = resume() => Err(format!("second worker returned early: {result:?}")),
                _ = committed.wait() => Ok(()),
            }
        })
        .await??;
        assert_eq!(self.journal.counts(), (1, 3));
        Ok(())
    }

    pub(super) async fn replay(
        &self,
        store: &(impl DeliveryStore + Sync),
        vault: &dyn FileCustodyPort,
    ) -> TestResult {
        for change in [
            Transition::Inspect,
            Transition::Claim("KONTUR_EXTERN"),
            ack()?,
        ] {
            assert!(matches!(
                store
                    .transition(&self.ctx, &self.id, change, ACK_AT + 5000)
                    .await?,
                Claim::Complete
            ));
        }
        timeout(WAIT, self.relay(store, vault, None)).await??;
        assert_eq!(self.journal.counts(), (1, 3));
        self.custody(vault).await
    }
    async fn custody(&self, vault: &dyn FileCustodyPort) -> TestResult {
        let bytes = vault
            .get_blob_stream(
                &self.ctx.org_id,
                &CustodyBlobRef(CUSTODY.into()),
                None,
                None,
            )
            .await?;
        assert_eq!(bytes, PDO.as_bytes());
        Ok(())
    }
}

struct PauseAfterAck<'a, S>(&'a S, &'a Barrier);

impl<S: DeliveryStore + Sync> DeliveryStore for PauseAfterAck<'_, S> {
    async fn transition(
        &self,
        ctx: &TenantCtx,
        id: &TaxId,
        change: Transition,
        now: i64,
    ) -> Result<Claim, ProblemDetails> {
        let ack = matches!(change, Transition::Acknowledge(..));
        let result = self.0.transition(ctx, id, change, now).await?;
        if ack {
            assert!(matches!(result, Claim::Complete));
            self.1.wait().await;
            return std::future::pending().await;
        }
        Ok(result)
    }
}

fn ack() -> TestResult<Transition> {
    Ok(Transition::Acknowledge(
        serde_json::from_str(PDO)?,
        CUSTODY.into(),
    ))
}
fn refusal<T>(
    result: Result<T, ProblemDetails>,
    status: u16,
    code: &str,
) -> TestResult<ProblemDetails> {
    let e = result.err().ok_or("unexpected success")?;
    assert_eq!((e.status, e.code.as_str()), (status, code), "{e:?}");
    Ok(e)
}

// Re-enter the actual writer at the network boundary. A retained SQLite writer
// or PG advisory transaction lock would prevent progress within the deadline.
struct Gateway<'a, S> {
    case: &'a Case,
    store: &'a S,
    gate: Option<&'a Barrier>,
}
impl<S: DeliveryStore + Sync> Gateway<'_, S> {
    async fn probe(&self) -> Result<(), ProblemDetails> {
        let seen = self
            .store
            .transition(&self.case.ctx, &self.case.id, Transition::Inspect, ACK_AT)
            .await?;
        assert!(matches!(seen, Claim::Lookup));
        Ok(())
    }
}
impl<S: DeliveryStore + Sync> EgressPort for Gateway<'_, S> {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        r: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            assert!(
                self.probe().await.is_ok(),
                "a stale writer reached the gateway"
            );
            self.case.journal.send_signed_or_pinned_request(r).await
        })
    }
    fn lookup_delivery_receipt<'a>(
        &'a self,
        org: &'a OrgId,
        key: &'a str,
    ) -> BoxFuture<'a, Result<Option<EgressResponse>, ProblemDetails>> {
        Box::pin(async move {
            self.probe().await?;
            let response = self.case.journal.lookup_delivery_receipt(org, key).await?;
            if let Some(gate) = self.gate {
                gate.wait().await;
            }
            Ok(response)
        })
    }
}
