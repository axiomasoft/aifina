use super::{BTreeMap, StreamBinding, TestResult};
use aifina_bridges::finbridge::{FactValidator, TrustedSource, ValidatedFact};
use aifina_core::*;
use rusqlite::{Connection, params};
pub(super) fn ctx() -> TenantCtx {
    TenantCtx {
        org_id: OrgId::generate(),
        tenant_id: TenantId::generate(),
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Service,
        session_id: SessionId::generate(),
        active_role_id: "owner".into(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
    }
}
pub(super) fn organization(db: &Connection, c: &TenantCtx) -> rusqlite::Result<usize> {
    db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
        VALUES(?1,?2,0,'Books','EU','EUR','LEGAL_ENTITY',1,'ACTIVE','{}')",params![c.org_id.as_str(),c.tenant_id.as_str()])
}
pub(super) fn signed_fact(
    c: &TenantCtx,
    index: usize,
) -> TestResult<(ValidatedFact, &'static str, &'static str)> {
    let source = TrustedSource {
        org_id: c.org_id.clone(),
        installation_ref: "inst_cloud_ru1".into(),
        environment: "prod".into(),
        seller_ref: "seller_example_ooo".into(),
        keys: BTreeMap::from([(
            "billing".into(),
            ed25519_dalek::SigningKey::from_bytes(&[13; 32]).verifying_key(),
        )]),
    };
    let mut lines = include_str!("../../../../../aifina-bridges/src/finbridge/signed_facts.txt")
        .lines()
        .skip(3 * index);
    let sig = lines.next().unwrap();
    let raw = lines.nth(1).unwrap();
    Ok((
        FactValidator::new()?.validate(&source, raw.as_bytes(), sig)?,
        sig,
        raw,
    ))
}
pub(super) fn money(n: i64) -> Money {
    Money::new(n, CurrencyCode::RUB).unwrap()
}
pub(super) fn binding() -> StreamBinding<'static> {
    StreamBinding {
        tenant_ref: "tenant",
        installation: "inst_cloud_ru1",
        environment: "prod",
        seller: "seller_example_ooo",
        subscriber: "registered-subscriber",
    }
}
