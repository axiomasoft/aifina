//! Shared signed inputs and policy change for both PG settlement targets.
use super::{
    TestResult,
    finbridge_host::{FixtureDb, Host},
    signed_setup::SetupBus,
};
use aifina_store_sqlite::adapters::finbridge::fixtures::facts::{delivery, second_capture, source};
use aifina_testkit::finbridge::{AccountingSetup, SettlementSetup};
use ed25519_dalek::SigningKey;
use serde_json::{Value, json};

pub(super) fn captures(signer: &SigningKey) -> (Value, Value, [Value; 2]) {
    let small = delivery(signer, 0, |f| f["money"]["amount"] = json!("0.01"));
    let card = second_capture(signer, 10401);
    let refs = [
        json!({"sourceFactRef":source(&small),"docNo":"FB-1","docDate":"2026-04-02","settledGrossMinor":"1","vatRateCode":"VAT_22_122"}),
        json!({"sourceFactRef":source(&card),"docNo":"FB-2","docDate":"2026-04-03","settledGrossMinor":"122","vatRateCode":"VAT_22_122"}),
    ];
    (small, card, refs)
}

pub(super) async fn supersede(host: &Host, pack: &str, at: i64) -> TestResult {
    SettlementSetup
        .install_rounding(
            &FixtureDb::new(&host.owner, &host.ctx),
            &SetupBus(&host.bus),
            &host.ctx,
            at,
            pack,
            "HALF_EVEN",
        )
        .await?;
    let status: String = sqlx::query_scalar(
        "SELECT status FROM tax_pack_install WHERE org_id=$1 AND content_sha256=$2",
    )
    .bind(host.ctx.org_id.as_str())
    .bind(pack)
    .fetch_one(&host.owner)
    .await?;
    assert_eq!(status, "SUPERSEDED");
    Ok(())
}
