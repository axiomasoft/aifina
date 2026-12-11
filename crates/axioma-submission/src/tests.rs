//! Unit tests for `axioma-submission`.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use aifina_authz::TrustedMfaEvidence;
use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, OrgId, PrefixedUlid, ProblemDetails,
    SessionId, TenantCtx, TenantId,
};
use aifina_ports::{BoxFuture, EgressPort, EgressRequest, EgressResponse, HumanActorProof};
use serde_json::json;

use crate::{
    CalendarDeadlineCalculator, CalendarYear, ComplianceWorkflowFSM, DayKind, DeadlineCalculator,
    DeliveryClaim, DeliveryEndpoint, DeliveryStore, SubmissionApprovalGuard, WorkflowSpec,
    WorkflowTransition, deliver,
};

#[derive(Default)]
struct MockDeliveryStore {
    claims: Mutex<Vec<DeliveryClaim>>,
    acks: Arc<Mutex<Vec<Vec<u8>>>>,
}

impl DeliveryStore for MockDeliveryStore {
    async fn claim(
        &self,
        _org: &OrgId,
        _key: &PrefixedUlid,
    ) -> Result<DeliveryClaim, ProblemDetails> {
        let mut guard = self
            .claims
            .lock()
            .map_err(|_| ProblemDetails::from_code("aifina.storage.error", "lock"))?;
        if guard.is_empty() {
            Ok(DeliveryClaim::Complete)
        } else {
            Ok(guard.remove(0))
        }
    }

    async fn acknowledge(
        &self,
        _org: &OrgId,
        _key: &PrefixedUlid,
        receipt_bytes: &[u8],
    ) -> Result<(), ProblemDetails> {
        if let Ok(mut acks) = self.acks.lock() {
            acks.push(receipt_bytes.to_vec());
        }
        Ok(())
    }
}

struct MockEgress;

impl EgressPort for MockEgress {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        _request: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            Ok(EgressResponse {
                status_code: 200,
                body_bytes: br#"{"receipt":"ok"}"#.to_vec(),
                headers: Default::default(),
            })
        })
    }

    fn lookup_delivery_receipt<'a>(
        &'a self,
        _org_id: &'a OrgId,
        _effect_key: &'a str,
    ) -> BoxFuture<'a, Result<Option<EgressResponse>, ProblemDetails>> {
        Box::pin(async move {
            Ok(Some(EgressResponse {
                status_code: 200,
                body_bytes: br#"{"receipt":"recovered"}"#.to_vec(),
                headers: Default::default(),
            }))
        })
    }
}

#[tokio::test]
async fn approval_guard_binds_human_actor_and_payload() -> Result<(), Box<dyn std::error::Error>> {
    let ctx = TenantCtx {
        tenant_id: TenantId::parse("ten_01J00000000000000000000001")?,
        org_id: OrgId::parse("org_01J00000000000000000000001")?,
        actor_id: ActorId::parse("usr_01J00000000000000000000001")?,
        actor_kind: ActorKind::Human,
        session_id: SessionId::parse("ses_01J00000000000000000000001")?,
        active_role_id: "role_accountant".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::parse("cmd_01J00000000000000000000001")?,
        visible_direction_ids: "*".to_owned(),
        read_sensitive: false,
    };
    let payload = json!({"doc": "inv-1"});
    let proof = HumanActorProof {
        actor_user_id: ctx.actor_id.clone(),
        session_id: ctx.session_id.clone(),
        proof_token: "webauthn-token".to_owned(),
        issued_at_epoch_seconds: 1_000,
        max_age_seconds: 300,
    };
    let evidence = TrustedMfaEvidence {
        actor_user_id: ctx.actor_id.clone(),
        session_id: ctx.session_id.clone(),
        factor_kind: "webauthn_passkey".to_owned(),
        verified: true,
        issued_at_epoch_seconds: 1_000,
        payment_scope: None,
        bound_operation: Some("submission.send".to_owned()),
        bound_amount_minor: None,
        bound_account: None,
    };

    assert!(
        SubmissionApprovalGuard::verify(
            &ctx,
            "submission.send",
            &payload,
            proof.clone(),
            &evidence,
            true,
            1_050
        )
        .is_err()
    );

    let guard = SubmissionApprovalGuard::verify(
        &ctx,
        "submission.send",
        &payload,
        proof,
        &evidence,
        false,
        1_050,
    )?;
    guard
        .run(async {
            assert!(
                SubmissionApprovalGuard::check_current("submission.send", &ctx, &payload, 1_050)
                    .is_ok()
            );
        })
        .await;
    Ok(())
}

#[tokio::test]
async fn crash_safe_deliver_handles_send_lookup_and_complete()
-> Result<(), Box<dyn std::error::Error>> {
    let org = OrgId::parse("org_01J00000000000000000000001")?;
    let key = PrefixedUlid::parse("sub_01J00000000000000000000001")?;
    let endpoint = DeliveryEndpoint {
        uri: "https://gateway.example.org/submit".to_owned(),
        pin: "a".repeat(64),
    };
    let store = MockDeliveryStore {
        claims: Mutex::new(vec![
            DeliveryClaim::Send("{}".to_owned()),
            DeliveryClaim::Lookup,
            DeliveryClaim::Complete,
        ]),
        acks: Arc::new(Mutex::new(Vec::new())),
    };

    let r1 = deliver(&store, &org, &key, "OP", &endpoint, &MockEgress, None).await?;
    assert_eq!(r1, br#"{"receipt":"ok"}"#);
    let r2 = deliver(&store, &org, &key, "OP", &endpoint, &MockEgress, None).await?;
    assert_eq!(r2, br#"{"receipt":"recovered"}"#);
    let r3 = deliver(&store, &org, &key, "OP", &endpoint, &MockEgress, None).await?;
    assert!(r3.is_empty());
    Ok(())
}

#[test]
fn calendar_deadline_and_compliance_workflow_fsm() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("calendar_2026.json"),
        r#"{
            "year": 2026,
            "days": [
                {"date": "2026-05-01", "kind": "HOLIDAY"},
                {"date": "2026-05-02", "kind": "WEEKEND"},
                {"date": "2026-05-03", "kind": "WEEKEND"},
                {"date": "2026-05-04", "kind": "WORKING"},
                {"date": "2026-05-05", "kind": "SHORTENED"},
                {"date": "2026-05-06", "kind": "WORKING"}
            ]
        }"#,
    )?;
    let cal = CalendarYear::load_for_year(dir.path(), 2026)?;
    assert_eq!(
        cal.days.get(&BusinessDate::new(2026, 5, 1)?),
        Some(&DayKind::Holiday)
    );
    let calc = CalendarDeadlineCalculator::new(&cal);
    let due = calc.add_working_days(BusinessDate::new(2026, 4, 30)?, 3)?;
    assert_eq!(due, BusinessDate::new(2026, 5, 6)?);

    let fsm = ComplianceWorkflowFSM::new(WorkflowSpec {
        initial_state: "DRAFT".to_owned(),
        terminal_states: BTreeSet::from(["ACCEPTED".to_owned()]),
        transitions: vec![
            WorkflowTransition {
                from_state: "DRAFT".to_owned(),
                event: "REQUEST_FILING".to_owned(),
                to_state: "REQUESTED".to_owned(),
                requires_approval: false,
                deadline_offset_days: Some(2),
            },
            WorkflowTransition {
                from_state: "REQUESTED".to_owned(),
                event: "SUBMIT".to_owned(),
                to_state: "ACCEPTED".to_owned(),
                requires_approval: true,
                deadline_offset_days: None,
            },
        ],
    })?;
    let mut inst = fsm.start();
    let o1 = fsm.apply(
        &mut inst,
        "REQUEST_FILING",
        false,
        BusinessDate::new(2026, 4, 30)?,
        Some(&cal),
    )?;
    assert_eq!(o1.new_state, "REQUESTED");
    assert_eq!(o1.deadline, Some(BusinessDate::new(2026, 5, 5)?));
    assert!(
        fsm.apply(
            &mut inst,
            "SUBMIT",
            false,
            BusinessDate::new(2026, 5, 4)?,
            None
        )
        .is_err()
    );
    let o2 = fsm.apply(
        &mut inst,
        "SUBMIT",
        true,
        BusinessDate::new(2026, 5, 4)?,
        None,
    )?;
    assert_eq!(o2.new_state, "ACCEPTED");
    Ok(())
}
