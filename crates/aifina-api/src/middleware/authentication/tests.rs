use super::authenticate_and_verify_persona;
use crate::wire::WireSignatureInput;
use crate::{ApiConfig, ApiState};
use aifina_core::{CommandReceiptId, OrgId, TenantId};
use ed25519_dalek::SigningKey;

const NOW: i64 = 1_800_000_000;
const PATH: &str = "/api/v1/seams/construction/ks-packages";

fn signed_parts(kid: &str, nonce: &str, key: &SigningKey) -> axum::http::request::Parts {
    let header = WireSignatureInput {
        method: "POST",
        target: PATH,
        timestamp_secs: NOW,
        nonce,
        jcs_body: b"null",
    }
    .header_value(kid, key);
    axum::http::Request::builder()
        .method("POST")
        .uri(PATH)
        .header("X-Axioma-Wire-Signature", header)
        .body(())
        .expect("wire request")
        .into_parts()
        .0
}

#[tokio::test]
async fn wire_kid_authenticates_only_its_bound_org() {
    let bound_tenant = TenantId::from_parts(1_700_000_000_000, 0, 9);
    let bound_org = OrgId::from_parts(1_700_000_000_000, 0, 9);
    let mut state = ApiState::new(ApiConfig::default(), Default::default());
    assert_ne!(bound_org, state.default_org_id);
    assert_ne!(bound_tenant, state.default_tenant_id);
    let bound_key = SigningKey::from_bytes(&[0x41; 32]);
    state.bind_wire_key(
        "kid-bound",
        bound_key.verifying_key(),
        bound_tenant.clone(),
        bound_org.clone(),
    );
    state.set_policy_epoch(&bound_org, 9);
    let unbound_key = SigningKey::from_bytes(&[0x42; 32]);
    state
        .wire_verifying_keys
        .insert("kid-unbound".to_owned(), unbound_key.verifying_key());

    let mut parts = signed_parts("kid-bound", "bound-org-nonce-0001", &bound_key);
    let (ctx, partner, _) = authenticate_and_verify_persona(
        &state,
        &mut parts,
        PATH,
        b"",
        CommandReceiptId::generate(),
        NOW,
    )
    .await
    .expect("bound kid");
    assert!(partner.is_none());
    assert_eq!(ctx.tenant_id, bound_tenant);
    assert_eq!(ctx.org_id, bound_org);
    assert_ne!(ctx.org_id, state.default_org_id);
    assert_eq!(ctx.policy_epoch, 9);
    assert_ne!(
        ctx.policy_epoch,
        state.current_policy_epoch(&state.default_org_id)
    );

    let mut parts = signed_parts("kid-unbound", "unbound-key-nonce-001", &unbound_key);
    let err = authenticate_and_verify_persona(
        &state,
        &mut parts,
        PATH,
        b"",
        CommandReceiptId::generate(),
        NOW,
    )
    .await
    .expect_err("unbound kid");
    assert_eq!(err.status, 401);
    assert_eq!(err.code, "aifina.auth.unauthenticated");
    assert!(
        err.detail.contains("not bound"),
        "crypto succeeded but the kid must not become the default org: {}",
        err.detail
    );
}
