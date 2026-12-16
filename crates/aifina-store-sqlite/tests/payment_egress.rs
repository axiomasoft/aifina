//! Exercise the real draft-only port, including the final proof check before egress.
#![forbid(unsafe_code)]
#[expect(dead_code, reason = "Use the shared saved order and parent accounts")]
#[path = "../../aifina-api/tests/support/bank_day.rs"]
mod bank_day;
use aifina_core::*;
use aifina_ports::{
    BankConnectionId, BankConnectorPort, BoxFuture, EgressPort, EgressRequest, EgressResponse,
    HumanActorProof,
};
use aifina_store_sqlite::{
    adapters::tax,
    engines::bank::{proxyma::*, storage::DRAFT},
};
use aifina_treasury::{
    RefreshLease,
    sync_worker::{Operation, Reservation},
};
use bank_day::{ACCOUNT, Check, order};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering::SeqCst},
};

struct Wire(AtomicUsize, Value);
impl EgressPort for Wire {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        r: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            self.0.fetch_add(1, SeqCst);
            assert!(r.enforce_draft_only_payload_guard);
            let invalid = || ProblemDetails::from_code("aifina.bank.upstream", "invalid wire");
            let body: Value = serde_json::from_slice(r.body_bytes.as_deref().ok_or_else(invalid)?)
                .map_err(|_| invalid())?;
            assert_eq!(body["data"]["status"], "CREATED");
            assert_eq!(
                body["data"]["amount"],
                json!({"minor":"701","currency":"RUB"})
            );
            Ok(EgressResponse {
                status_code: 200,
                headers: Default::default(),
                body_bytes: canonicalize_jcs_bytes(&self.1).map_err(|_| invalid())?,
            })
        })
    }
}
#[tokio::test]
async fn unsigned_connector_and_registry_boundaries() -> Check {
    let mut ctx = TenantCtx {
        org_id: OrgId::generate(),
        tenant_id: TenantId::generate(),
        actor_id: ActorId::generate(),
        session_id: SessionId::generate(),
        actor_kind: ActorKind::Human,
        active_role_id: "standalone_owner".into(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let dir = tempfile::tempdir()?;
    let id = PaymentId::parse("pay_01J00000000000000000000043")?;
    let proof = HumanActorProof {
        actor_user_id: ctx.actor_id.to_owned(),
        session_id: ctx.session_id.to_owned(),
        proof_token: "factor".into(),
        issued_at_epoch_seconds: 1,
        max_age_seconds: 300,
    };
    let ev = aifina_authz::TrustedMfaEvidence {
        actor_user_id: ctx.actor_id.to_owned(),
        session_id: ctx.session_id.to_owned(),
        factor_kind: "totp".into(),
        verified: true,
        issued_at_epoch_seconds: 1,
        payment_scope: Some((ctx.org_id.to_owned(), id.to_owned())),
        bound_operation: Some("bank.draft.push_unsigned".into()),
        bound_amount_minor: Some(701),
        bound_account: Some(ACCOUNT.into()),
    };
    let create = order(false);
    let form = &create.body["form"];
    let mut db = aifina_store_sqlite::rusqlite::Connection::open_in_memory()?;
    let tx = db
        .transaction_with_behavior(aifina_store_sqlite::rusqlite::TransactionBehavior::Immediate)?;
    tx.execute_batch(include_str!(
        "../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"
    ))?;
    tx.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
        VALUES(?1,?2,1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",[ctx.org_id.as_str(),ctx.tenant_id.as_str()])?;
    tx.execute_batch(&bank_day::parents(ctx.org_id.as_str()))?;
    tax::migrate(&tx)?;
    tax::command(&tx, &ctx, create.key, &create.body, "commercial", 1000)?;
    let folder = dir
        .path()
        .join(ctx.org_id.as_str())
        .join(create.body["payeePartyId"].as_str().ok_or("party")?);
    std::fs::create_dir_all(&folder)?;
    let dest = json!({"account":ACCOUNT,"bic":"044525225"});
    std::fs::write(
        folder.join("2026-04-14.json"),
        canonicalize_jcs_bytes(&json!({
            "orgId":ctx.org_id,"payeeId":create.body["payeePartyId"],"paymentDate":"2026-04-14","observedAtMs":2000,"validUntilMs":3000,
            "accountBlocked":false,"redRisk":false,"npdStatus":"NOT_APPLICABLE","activeInn":"7707083893","activeBic":"044525225","owned":dest,"registered":dest
        }))?,
    )?;
    for now in [1999, 3000, 2000, 2999] {
        ctx.correlation_id = CommandReceiptId::generate();
        tx.execute_batch("SAVEPOINT instant")?;
        let approval = Approval {
            registry_dir: dir.path().into(),
            proof: proof.to_owned(),
            evidence: ev.to_owned(),
        };
        let result = DRAFT_APPROVAL.sync_scope(Some(approval), || {
            tax::command(&tx, &ctx, DRAFT, &json!({"orderId":id}), "enqueue", now)
        });
        if matches!(now, 2000 | 2999) {
            assert_eq!(
                result?,
                r#"{"aggregateId":"pay_01J00000000000000000000043","status":"QUEUED"}"#
            );
        } else {
            let e = result.err().ok_or("stale snapshot")?;
            assert_eq!((e.status, e.code.as_str()), (422, bank_day::INVALID));
        }
        tx.execute_batch("ROLLBACK TO instant; RELEASE instant")?;
    }
    tx.commit()?;
    let connection = PaymentId::generate();
    let conn = BankConnectionId(connection.as_prefixed().to_owned());
    let saved: aifina_ports::ValidatedPaymentOrder58n = serde::Deserialize::deserialize(form)?;
    let endpoint = "https://bank.test/drafts";
    let good = "https://bank.test/human/17";
    let pin = "ab".repeat(32);
    let run = async |payload: &Value,
                     url: &str,
                     tls: &str,
                     at: i64,
                     org: &OrgId,
                     ack: (&str, &str, &str),
                     calls|
           -> Check<_> {
        let wire = Arc::new(Wire(
            AtomicUsize::new(0),
            json!({"bankDraftId":ack.0,"bankSignoffUrl":ack.1,"bankStatus":ack.2,"uploadedAtEpochSeconds":1}),
        ));
        let proxy = Proxyma {
            egress: wire.clone(),
            endpoint: url.into(),
            pin: tls.into(),
        };
        let work = Reservation {
            dispatch_fence: 0,
            job: id.to_owned(),
            connection: connection.to_owned(),
            provider: "tbank".into(),
            credential: String::from("sec_01J00000000000000000000001").try_into()?,
            lease: RefreshLease {
                expected_generation: 1,
                fencing_token_seq: 1,
            },
            operation: Operation::Draft {
                order: Box::new(saved.to_owned()),
                form_jcs: canonicalize_jcs_string(payload)?,
            },
        };
        let port = Connector {
            proxy: &proxy,
            ctx: &ctx,
            work: &work,
            evidence: Some(&ev),
            now: at,
        };
        let result = port
            .push_payment_order_draft(org, &conn, &proof, &saved)
            .await;
        assert_eq!(wire.0.load(SeqCst), calls);
        Ok(result)
    };
    let ack = ("draft-17", good, "for-sign");
    let org = &ctx.org_id;
    let denied = |result: Result<_, ProblemDetails>| -> Check {
        let e = result.err().ok_or("accepted unsafe draft")?;
        assert_eq!((e.status, e.code.as_str()), (502, "aifina.bank.upstream"));
        Ok(())
    };
    for key in [
        "digestSignatures",
        "signature",
        "cmsSignature",
        "autoExecute",
        "autoDebit",
        "cadesBes",
    ] {
        let mut bad = order(false).body["form"].take();
        bad["nested"] = json!([{(key):true}]);
        denied(run(&bad, endpoint, &pin, 1000, org, ack, 0).await?)?;
    }
    let mut diverted = order(false).body["form"].take();
    diverted["payeeAccount20"] = json!("40702810200000000002");
    denied(run(&diverted, endpoint, &pin, 1000, org, ack, 0).await?)?;
    for url in [
        "http://bank.test/drafts",
        "https://user@bank.test/drafts",
        "https://bank.test/sign",
        "https://bank.test/execute",
        "https://bank.test/confirm-otp",
        "https://bank.test/%73ign",
        "https://bank.test/drafts?q=1",
    ] {
        denied(run(form, url, &pin, 1000, org, ack, 0).await?)?;
    }
    denied(run(form, endpoint, "", 1000, org, ack, 0).await?)?;
    denied(run(form, endpoint, &pin, 1000, &OrgId::generate(), ack, 0).await?)?;
    let e = run(form, endpoint, &pin, 302000, org, ack, 0)
        .await?
        .err()
        .ok_or("expired")?;
    assert_eq!(
        (e.status, e.code.as_str()),
        (403, "aifina.auth.ai_execution_forbidden")
    );
    for bad in [
        (" ", good, "CREATED"),
        ("17", good, "EXECUTED"),
        ("17", good, "INITIATED"),
        ("17", "http://bank.test/", "for-sign"),
        ("17", "https://bank.test@wrong.test/", "CREATED"),
        ("17", "https://bank.test/#fragment", "CREATED"),
        ("17", "https://bank.test/draft?execute=true", "CREATED"),
    ] {
        denied(run(form, endpoint, &pin, 1000, org, bad, 1).await?)?;
    }
    for (time, status) in [(300000, "CREATED"), (301000, "for-sign")] {
        let result = run(
            form,
            endpoint,
            &pin,
            time,
            org,
            ("draft-17", good, status),
            1,
        )
        .await??;
        assert_eq!(result.bank_draft_id, "draft-17");
        assert_eq!(result.bank_status, status);
    }
    Ok(())
}
