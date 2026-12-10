//! Document and chart inputs for the signed settlement scenarios.
use aifina_core::jcs_sha256_hex;
use serde_json::{Value, json};

/// Account configuration shared by the settlement and procurement scenarios.
pub const SETTLEMENT_ACCOUNTS: &str = include_str!("settlement_accounts.json");
type DocumentTerms = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    i64,
    i64,
);
/// Create settlement documents for the mixed or zero-VAT shipment.
pub fn documents(
    mixed: bool,
) -> Result<Vec<(aifina_core::DocumentId, DocumentTerms)>, serde_json::Error> {
    let mut rows: Vec<DocumentTerms> =
        serde_json::from_str(include_str!("settlement_documents.json"))?;
    if !mixed {
        let shipment = &mut rows[0];
        shipment.4 = 1;
        shipment.5 = 0;
    }
    Ok(rows
        .into_iter()
        .map(|terms| (aifina_core::DocumentId::generate(), terms))
        .collect())
}
/// Install the baseline chart and settlement dimensions.
pub async fn configure(
    bus: &dyn aifina_ports::CommandBus,
    ctx: &aifina_core::TenantCtx,
) -> Result<(), Box<dyn std::error::Error>> {
    let management = aifina_ledger::domain::coa::MGMT_BASELINE_PROFILE_JCS;
    configure_chart(bus, ctx, management).await
}

/// Install the supplied management chart, statutory chart and settlement roles.
pub async fn configure_chart(
    bus: &dyn aifina_ports::CommandBus,
    ctx: &aifina_core::TenantCtx,
    management: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let accounts: Value = serde_json::from_str(SETTLEMENT_ACCOUNTS)?;
    let profile = |jcs: &str| json!({"profileJcs":jcs,"currency":"RUB","effectiveOn":"2025-01-01"});
    let statutory = include_str!("../../../../../../packs/ru/data/coa/rsbu_94n_baseline.jcs.json");
    let roles = json!({"effectiveOn":"2025-01-01","accounts":accounts});
    let article = json!({"id":"art_01J00000000000000000000002","name":"Services","articleKind":"PNL_REV","nuDeductibleMode":"DEDUCTIBLE_100","isSensitive":false});
    let direction = json!({"id":"dir_01J00000000000000000000002","name":"Services"});
    for (key, payload) in [
        ("coa.profile.bootstrap", profile(statutory)),
        ("coa.profile.bootstrap", profile(management)),
        ("settlement.accounts.configure", roles),
        ("org.direction.create", direction),
        ("org.article.create", article),
    ] {
        let mut request = ctx.clone();
        request.correlation_id = aifina_core::CommandReceiptId::generate();
        bus.dispatch(
            &request,
            aifina_ports::CommandEnvelope {
                command_key: key.into(),
                idempotency_key: jcs_sha256_hex(&(key, &payload))?,
                payload,
            },
        )
        .await?;
    }
    Ok(())
}

/// Bank settlement backing a card capture in the dual-host signed fact examples.
pub fn capture_bank_sql(org: &aifina_core::OrgId, gross: i64) -> String {
    format!(
        include_str!("capture_bank.sql"),
        org = org,
        gross = gross,
        digest = "b".repeat(64)
    )
}
