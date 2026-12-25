use super::*;
use aifina_api::{ApiConfig, ApiState, BearerSession};
use aifina_authz::{PersonaId, SodGovernanceMode, UserRoleAssignment};
use aifina_core::{ActorId, ActorKind, OrgId, PaymentId, SessionId};
use aifina_licensing::TrustedKeyRing;
use aifina_store_pg::{OnPremSealAnchorAdapter, PgSemanticQuery, ServerSealFileAnchor};
use aifina_store_sqlite::{
    local_authority_anchor::AuthoritySealPayload, os_secret_store::InMemoryOsSecretStore,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use ed25519_dalek::{Signer, SigningKey};
use tokio_util::sync::CancellationToken;

const ORDER_PATH: &str = "/api/v1/bank/payment-orders/pay_01J00000000000000000000042";
const PATH: &str = "/api/v1/bank/payment-orders/pay_01J00000000000000000000042/push-draft";
fn signer() -> SigningKey {
    SigningKey::from_bytes(&[23; 32])
}

pub(super) async fn host(
    pool: &PgPool,
    c: &TenantCtx,
    dir: &std::path::Path,
    bank: &Arc<Gateway>,
    vault: Arc<InMemoryOsSecretStore>,
) -> Check<(Arc<ApiState>, axum::Router)> {
    let router = placement(pool, &[c]);
    let admission = Arc::new(PerOrgTokenBucket::new());
    let bus = licensed_bus(
        aifina_store_pg::PgCommandBus::new_pre_admitted(router.clone(), admission.clone()),
        router.clone(),
    )?;
    let mut state = ApiState::with_pg_components(
        ApiConfig::default(),
        router.clone(),
        admission,
        Arc::new(bus),
        Arc::new(PgSemanticQuery::new(router.clone())),
        CancellationToken::new(),
    );
    let mut keys = TrustedKeyRing::empty();
    keys.insert("issuer", signer().verifying_key());
    state.configure_payment_gateway(bank.proxy(), dir.into(), keys)?;
    let history = dir.join("destruction_history.jcs");
    let worm_key = SigningKey::from_bytes(&[3; 32]);
    if !history.exists() {
        aifina_org::pii_vault::SignedWormActHistory::build_signed(0, &[], &worm_key)?
            .save_atomic_jcs(&history)?;
    }
    state
        .pii_vault
        .configure_worm_history_file(history, worm_key);
    let seal_key = SigningKey::from_bytes(&[17; 32]);
    let lineage = format!("lin_orig_{}", c.org_id);
    let seal = dir.join("seal.jcs");
    let anchor = if seal.exists() {
        ServerSealFileAnchor::load_and_verify(
            c.org_id.to_string(),
            seal,
            &dir.join("pgdata"),
            vault,
            seal_key.verifying_key(),
            &lineage,
            1,
            0,
        )?
    } else {
        ServerSealFileAnchor::initialize_new(
            c.org_id.to_string(),
            seal,
            &dir.join("pgdata"),
            vault,
            AuthoritySealPayload {
                origin_lineage_id: lineage.to_owned(),
                active_lineage_id: lineage,
                expected_writer_epoch: 1,
                high_water_effect_seq: 0,
                high_water_doc_numbers: Default::default(),
            },
            &seal_key,
        )?
    };
    state.configure_authority_anchor(
        Arc::new(OnPremSealAnchorAdapter::new(anchor, seal_key)),
        Default::default(),
    );
    state
        .verify_authority_boot_admission(c, 1, None, jiff::Timestamp::now().as_millisecond())
        .await?;
    let role = PersonaId::BankTreasuryOperator;
    state.authz.grant_role(
        UserRoleAssignment {
            id: "asn_bank".into(),
            org_id: c.org_id.to_owned(),
            user_id: c.actor_id.to_string(),
            role_id: role.builtin_role_key().into(),
            valid_from_secs: 0,
            valid_to_secs: None,
            granted_by: "owner".into(),
            grant_reason: "bank operator".into(),
        },
        SodGovernanceMode::SoloFasttrack,
    )?;
    for (token, kind) in [("operator", ActorKind::Human), ("agent", ActorKind::Ai)] {
        crate::authenticated_http::jwt_harness::on(&state).reg(
            token,
            BearerSession {
                tenant_id: c.tenant_id.to_owned(),
                org_id: c.org_id.to_owned(),
                actor_id: c.actor_id.to_owned(),
                session_id: c.session_id.to_owned(),
                actor_kind: kind,
                active_role_id: role.as_str().into(),
                policy_epoch: 1,
                staff_epoch: 1,
                visible_direction_ids: "*".into(),
                read_sensitive: true,
            },
        );
    }
    use crate::authenticated_http::seat_http;
    let state = Arc::new(state);
    Ok((
        state.clone(),
        seat_http::client(
            router,
            c,
            crate::authenticated_http::jwt_harness::router(state),
        )
        .await?,
    ))
}

fn claims(c: &TenantCtx, at: i64) -> Value {
    json!({"ability":"bank.draft.push_unsigned","orgId":c.org_id,"actorId":c.actor_id,"sessionId":c.session_id,"orderId":ENP,"amount":{"minor":"1250050","currency":"RUB"},"payeeAccount20":DEST,"issuedAt":at,"factor":"webauthn_passkey"})
}
fn sign(v: &Value) -> Check<Value> {
    let bytes = canonicalize_jcs_bytes(v)?;
    Ok(
        json!({"humanProofToken":format!("issuer.{}.{}",B64.encode(&bytes),B64.encode(signer().sign(&bytes).to_bytes()))}),
    )
}
pub(super) fn proof(c: &TenantCtx) -> Check<Value> {
    sign(&claims(c, jiff::Timestamp::now().as_second()))
}

pub(super) async fn get_order(app: &axum::Router, who: &str) -> Check<(u16, Value)> {
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    let req = Request::get(ORDER_PATH)
        .header("Authorization", format!("Bearer {who}"))
        .body(Body::empty())?;
    let r = app.clone().oneshot(req).await?;
    let status = r.status().as_u16();
    let raw = r.into_body().collect().await?.to_bytes();
    let response: Value = serde_json::from_slice(&raw)?;
    Ok((status, response))
}

pub(super) async fn post(
    app: &axum::Router,
    who: &str,
    key: &str,
    body: &Value,
) -> Check<(u16, bool, Value)> {
    let (status, replay, raw) = authenticated_http::http_post_as(app, who, PATH, key, body).await?;
    let response: Value = serde_json::from_slice(&raw)?;
    assert_eq!(raw.as_ref(), canonicalize_jcs_bytes(&response)?);
    Ok((status.as_u16(), replay, response))
}
#[track_caller]
fn refused(result: (u16, bool, Value), status: u16, code: &str) {
    let (actual, replay, p) = result;
    assert_eq!((actual, replay), (status, false), "{code} {p}");
    assert_eq!(p["status"], status, "{p}");
    assert_eq!(p["code"], code, "{p}");
    assert_eq!(
        p["type"],
        match code {
            AUTH => "urn:axioma:problem:auth:ai-execution-forbidden",
            INVALID => "urn:aifina:problem:bank:payment-58n-invalid",
            "aifina.bank.bec_account_quarantined" =>
                "urn:aifina:problem:bank:bec-account-quarantined",
            "aifina.idempotency.command_in_progress" =>
                "urn:axioma:problem:idempotency:command-in-progress",
            "aifina.bank.payment_order_conflict" =>
                "urn:axioma:problem:unknown:aifina:bank:payment_order_conflict",
            "aifina.treasury.approval_required" =>
                "urn:axioma:problem:unknown:aifina:treasury:approval_required",
            "aifina.treasury.handoff_already_reserved" =>
                "urn:axioma:problem:unknown:aifina:treasury:handoff_already_reserved",
            "aifina.treasury.handoff_outcome_unknown" =>
                "urn:axioma:problem:unknown:aifina:treasury:handoff_outcome_unknown",
            _ => "urn:axioma:problem:validation:invalid-payload",
        },
        "{p}"
    );
}
pub(super) async fn matrix(
    state: &ApiState,
    app: &axum::Router,
    c: &TenantCtx,
    dir: &std::path::Path,
) -> Check {
    let now = jiff::Timestamp::now().as_second();
    state.set_clock_override_epoch_secs(Some(now));
    let reject = async |body: &Value| -> Check {
        refused(post(app, "operator", KEY, body).await?, 403, AUTH);
        Ok(())
    };
    let body = sign(&claims(c, now))?;
    reject(&json!({})).await?;
    reject(&json!({"humanProofToken":"issuer.forged"})).await?;
    for (field, v) in [
        ("issuedAt", json!(now - 301)),
        ("issuedAt", json!(now + 1)),
        ("factor", json!("sms")),
        ("factor", Value::Null),
        ("actorId", json!(ActorId::generate())),
        ("sessionId", json!(SessionId::generate())),
        ("orgId", json!(OrgId::generate())),
        ("orderId", json!(PaymentId::generate())),
        ("ability", json!("bank.draft.create")),
        ("payeeAccount20", json!(ACCOUNT)),
        ("amount", json!({"minor":"1250049","currency":"RUB"})),
        ("amount", json!({"minor":"1250051","currency":"RUB"})),
        ("amount", json!({"minor":"1250050","currency":"USD"})),
    ] {
        let mut vfy = claims(c, now);
        vfy[field] = v;
        reject(&sign(&vfy)?).await?;
    }
    for (key, bad) in [
        ("orderId", json!(PaymentId::generate())),
        ("bankAccount", json!(ACCOUNT)),
        ("payeeAccount20", json!(ACCOUNT)),
        ("amount", json!({"minor":"1250049","currency":"RUB"})),
    ] {
        let mut edited = sign(&claims(c, now))?;
        edited[key] = bad;
        reject(&edited).await?;
    }
    state
        .authz
        .set_session_ai_delegated(c.session_id.as_str(), true);
    reject(&body).await?;
    state
        .authz
        .set_session_ai_delegated(c.session_id.as_str(), false);
    refused(post(app, "agent", KEY, &body).await?, 403, AUTH);
    // Fail-closed: pushing an unapproved order without an active approval/reserve is rejected (409).
    refused(
        post(app, "operator", "unapproved-pg-key", &body).await?,
        409,
        "aifina.treasury.approval_required",
    );
    // Bind active approval and execution-limit guard through the production ApiState API.
    {
        use aifina_api::ApprovedOrderVersion;
        use aifina_core::{CurrencyCode, Money, PrefixedUlid};
        use aifina_treasury::{
            bdds_guard::LimitPolicy,
            budget_limits::{BudgetKind, BudgetLimitPool},
            execution_limit_guard::ExecutionLimitGuard,
        };
        let guard_key = format!("{}:bdds", c.org_id);
        let mut pool = BudgetLimitPool::new(
            c.org_id.clone(),
            BudgetKind::Bdds,
            "2026-12",
            PrefixedUlid::parse_with_prefix("bgl", "bgl_01J00000000000000000000042")?,
            Money::new(10_000_000, CurrencyCode::RUB)?,
            Money::new(10_000_000, CurrencyCode::RUB)?,
            LimitPolicy::Signal,
        )?;
        pool.set_execution_policy(LimitPolicy::Signal);
        state.register_draft_handoff_guard(&guard_key, ExecutionLimitGuard::new(pool))?;
        state.bind_draft_handoff_approval(
            &guard_key,
            &c.org_id,
            &PaymentId::parse(ENP)?,
            ApprovedOrderVersion {
                order_version: 1,
                amount: Money::new(1_250_050, CurrencyCode::RUB)?,
                payee_account20: DEST.to_owned(),
                payee_verified: true,
                approved: true,
                cancelled: false,
                superseded_by: None,
                replaces_order_id: None,
            },
        )?;
    }
    // Fix the API clock ahead of the transaction clock. Accepted proofs must
    // reach the missing-registry error, even at the last inclusive second.
    state.set_clock_override_epoch_secs(Some(now + 60));
    for age in [299, 300] {
        refused(
            post(app, "operator", KEY, &sign(&claims(c, now + 60 - age))?).await?,
            422,
            INVALID,
        );
    }
    state.set_clock_override_epoch_secs(None);
    let (file, mut snapshot) = registry(dir, &c.org_id)?;
    let invalid = "aifina.validation.invalid_payload";
    for (field, value, status, code) in [
        ("observedAtMs", json!(4000000000000_i64), 422, INVALID),
        ("validUntilMs", json!(1), 422, INVALID),
        ("accountBlocked", json!(true), 422, INVALID),
        ("redRisk", json!(true), 422, INVALID),
        ("npdStatus", json!("INACTIVE"), 422, INVALID),
        ("activeInn", Value::Null, 400, invalid),
        ("activeBic", json!("000000000"), 400, invalid),
        (
            "owned",
            json!({"account":ACCOUNT,"bic":"017003983"}),
            400,
            invalid,
        ),
        (
            "registered",
            Value::Null,
            409,
            "aifina.bank.bec_account_quarantined",
        ),
    ] {
        let (_, mut bad) = registry(dir, &c.org_id)?;
        bad[field] = value;
        std::fs::write(&file, canonicalize_jcs_bytes(&bad)?)?;
        refused(post(app, "operator", KEY, &body).await?, status, code);
    }
    snapshot["registered"] = Value::Null;
    snapshot["confirmed"] = json!({"account":DEST,"bic":"017003983"});
    std::fs::write(file, canonicalize_jcs_bytes(&snapshot)?)?;
    Ok(())
}

pub(super) async fn race(app: &axum::Router, body: &Value) -> Check<(String, Value)> {
    let barrier = tokio::sync::Barrier::new(4);
    let push = async |key: &str| {
        barrier.wait().await;
        post(app, "operator", key, body).await
    };
    let other = "other-unsigned-budget-key";
    let (a, b, c, d) = tokio::try_join!(push(KEY), push(KEY), push(other), push(other))?;
    let mut accepted = Vec::new();
    for (key, r) in [(KEY, a), (KEY, b), (other, c), (other, d)] {
        if r.0 == 202 {
            assert_eq!(r.2["data"]["status"], "QUEUED", "{}", r.2);
            assert_eq!(r.2["data"]["jobId"], ENP, "{}", r.2);
            assert_eq!(r.2["data"]["payment"], "unconfirmed", "{}", r.2);
            if !r.1 {
                accepted.push((key.to_owned(), r.2));
            }
        } else if r.2["code"] == "aifina.idempotency.command_in_progress" {
            refused(r, 409, "aifina.idempotency.command_in_progress");
        } else if r.2["code"] == "aifina.treasury.handoff_already_reserved" {
            refused(r, 409, "aifina.treasury.handoff_already_reserved");
        } else if r.2["code"] == "aifina.treasury.handoff_outcome_unknown" {
            refused(r, 409, "aifina.treasury.handoff_outcome_unknown");
        } else {
            refused(r, 409, "aifina.bank.payment_order_conflict");
        }
    }
    assert_eq!(accepted.len(), 1);
    Ok(accepted.remove(0))
}
