use super::*;
use aifina_core::OrgId;
use aifina_store_sqlite as store;
use serde_json::Value;
#[path = "../../../../aifina-store-sqlite/src/adapters/payroll/benefits/fixture.rs"]
mod case_flow;
use case_flow::{Fixture, NOW};

use aifina_ports::{BoxFuture, EgressRequest, EgressResponse};
use aifina_store_sqlite::{
    adapters::{payroll::delivery_claim::LocalClaims, ru_tks::SqliteDeliveryStore},
    local_authority_anchor::{AuthoritySealPayload, LocalAuthorityAnchor},
};
use sha2::{Digest, Sha256};
use std::sync::{
    RwLock,
    atomic::{AtomicUsize, Ordering},
};

const BYTES: &[u8] = b"\xcf\xee\xe4\xef\xe8\xf1\xfc\r\n";
const CMS: &[u8] =
    include_bytes!("../../../../aifina-client-bridge/tests/fixtures/tax_return_signature.der");
type Error = Box<dyn std::error::Error>;

struct Gateway<'a> {
    ctx: &'a TenantCtx,
    op: &'a str,
    calls: AtomicUsize,
}
fn response(v: Value) -> Result<EgressResponse> {
    Ok(EgressResponse {
        status_code: 200,
        headers: Default::default(),
        body_bytes: canonicalize_jcs_bytes(&v).map_err(invalid)?,
    })
}
impl EgressPort for Gateway<'_> {
    fn lookup_delivery_receipt<'a>(
        &'a self,
        org: &'a OrgId,
        key: &'a str,
    ) -> BoxFuture<'a, Result<Option<EgressResponse>>> {
        Box::pin(async move {
            let challenge = PrefixedUlid::generate("chl").map_err(invalid)?;
            let data = if key == format!("statutory.authority/{}/{}", self.ctx.session_id, self.op)
            {
                json!({"binding":self.op,"actorId":self.ctx.actor_id,"sessionId":self.ctx.session_id,
                    "principal":"7701","authorityCode":"sign","mandateValidated":true,
                    "mandate":{"mchdGuid":"m","principalInn":"7701","representativeInn":"7702","representativeSnils":"s",
                        "validFrom":"2026-01-01","validTo":"2028-12-31","authorityCodes":["sign"]},
                    "certificate":{"thumbprintStribog":"thumb","subjectCn":"Representative","inn":"7702",
                        "validFromEpochSeconds":NOW-5,"validToEpochSeconds":NOW+5,"surface":"desktop_pkcs11_ffi"},
                    "challenge":{"challengeId":challenge,"jwsCompact":"challenge","issuedAtEpochSeconds":NOW,"ttlSeconds":60}})
            } else if key.starts_with(&format!("statutory.signature/{}/", self.op)) {
                json!({"verified":true,"containerSha256":hex::encode(Sha256::digest(BYTES)),"certificate":"thumb",
                    "signature":{"cmsBytes":CMS,"certThumbprintStribog":"thumb","signedAtEpochSeconds":NOW}})
            } else {
                return Ok(None);
            };
            response(json!({"orgId":org,"tenantId":self.ctx.tenant_id,"key":key,"data":data}))
                .map(Some)
        })
    }
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        r: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse>> {
        Box::pin(async move {
            let body: Value =
                serde_json::from_slice(r.body_bytes.as_deref().ok_or_else(forbidden)?)
                    .map_err(invalid)?;
            assert_eq!(body["messageType"], "10110");
            assert_eq!(r.headers["Idempotency-Key"], body["effectKey"]);
            self.calls.fetch_add(1, Ordering::SeqCst);
            response(json!({"effectKey":body["effectKey"]}))
        })
    }
}

#[tokio::test]
async fn signed_reply_requires_bound_human() -> std::result::Result<(), Error> {
    let f = Fixture::open().await?;
    let ctx = f.ctx.clone();
    let proof: HumanActorProof = serde_json::from_value(
        json!({"actorUserId":ctx.actor_id,"sessionId":ctx.session_id,"proofToken":"factor","issuedAtEpochSeconds":NOW,"maxAgeSeconds":60}),
    )?;
    use crate::middleware::pdp_and_rls_prologue::build_validated_8guc_prologue;
    let mut c = PipelineRequestContext {
        rls_prologue: build_validated_8guc_prologue(&ctx, false, 1)?,
        tenant_ctx: ctx.clone(),
        parsed_body: Value::Null,
        traceparent: String::new(),
        idempotency_claim: None,
        human_actor_proof: None,
        held_shared_pod_permit: false,
        partner_binding: None,
        partner_context: None,
        distributed_epochs: None,
    };
    let s = Arc::new(ApiState::new(Default::default(), Default::default()));
    assert_eq!(reply(s.clone(), c.clone()).await.unwrap_err().status, 403);
    c.tenant_ctx.actor_kind = ActorKind::Ai;
    c.human_actor_proof = Some(proof.clone());
    assert_eq!(reply(s, c).await.unwrap_err().status, 403);
    let open = f.inbox(&f.event("certificate.open", "10910")).await?;
    f.inbox(&f.event("request", "10010")).await?;
    let req = ReplyRequest {
        case_id: serde_json::from_value(open["caseId"].clone())?,
        effect_key: PrefixedUlid::generate("eff")?,
        custody_ref: CustodyBlobRef("container".into()),
        mandate: "m".into(),
    };
    let op = approval::operation(&ctx, &req.case_id, &req.effect_key, &req.mandate, BYTES)?;
    let ev = serde_json::from_value(
        json!({"actorUserId":ctx.actor_id,"sessionId":ctx.session_id,"factorKind":"gost_ukep",
        "verified":true,"issuedAtEpochSeconds":NOW,"boundOperation":op}),
    )?;
    let gateway = Gateway {
        ctx: &ctx,
        op: &op,
        calls: AtomicUsize::new(0),
    };
    let factors = (&proof, &ev);
    let altered = sign(&gateway, &ctx, &req, b"altered", &op, factors, NOW).await;
    assert!(altered.is_err());
    let signed = sign(&gateway, &ctx, &req, BYTES, &op, factors, NOW).await?;
    let payload = json!({"caseId":req.case_id,"messageId":req.effect_key,"custodyRef":req.custody_ref,"mandate":req.mandate});
    let admission = Admission::Signed(Arc::new(signed));
    f.apply("payroll.benefit.reply", &payload, admission)
        .await?;
    let db_dir = f._dir.path().join("db");
    let host = &f.host;
    let seal = RwLock::new(LocalAuthorityAnchor::initialize_new(
        f._dir.path().join("seal"),
        &db_dir,
        AuthoritySealPayload {
            origin_lineage_id: "local".into(),
            active_lineage_id: "local".into(),
            expected_writer_epoch: 1,
            high_water_effect_seq: 0,
            high_water_doc_numbers: Default::default(),
        },
        &ed25519_dalek::SigningKey::from_bytes(&[9; 32]),
    )?);
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    db.execute_batch("CREATE TABLE _aifina_authority_state(id INTEGER PRIMARY KEY,writer_epoch INTEGER,active_lineage_id TEXT) STRICT;
        INSERT INTO _aifina_authority_state VALUES(1,1,'local');")?;
    tx.commit()?;
    let store = LocalClaims(SqliteDeliveryStore(host, &seal), &ctx);
    let endpoint = OperatorEndpoint {
        uri: "https://operator.test/inbox".into(),
        pin: "7".repeat(64),
    };
    for _ in 0..2 {
        deliver(&store, &ctx.org_id, &req.effect_key, &endpoint, &gateway).await?;
    }
    assert_eq!(gateway.calls.load(Ordering::SeqCst), 1);
    let mut receipt = f.event("receipt", "10510");
    receipt["accepted"] = json!(true);
    f.inbox(&receipt).await?;
    let tx = host.begin_immediate_write().await?;
    let state: String = tx.conn()?.query_row(
        "SELECT status FROM pay_sedo_eln_case WHERE id=?1",
        [req.case_id.as_str()],
        |r| r.get(0),
    )?;
    assert_eq!(state, "Accepted");
    Ok(())
}
