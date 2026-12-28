//! Two account-card pages and a distinguishable foreign journal in one store.
use crate::journal_fixture::{
    CASH_VERSION, JournalFixture, RECEIVABLE_VERSION, cash_and_receivable_accounts,
};
use aifina_core::{JournalEntryId, OrgId};
use serde_json::{Value, json};

/// Seed 81 local debit lines and one foreign debit using the real sealed journal fixture.
pub fn seed(org: &OrgId) -> Result<String, String> {
    let foreign = OrgId::generate();
    let mut sql = String::new();
    for (owner, count, amount) in [(org, 81, 17), (&foreign, 1, 999)] {
        sql.push_str(&cash_and_receivable_accounts(owner.as_str(), "EUR"));
        for _ in 0..count {
            let id = JournalEntryId::generate();
            let mut f = JournalFixture::new(
                owner.as_str(),
                "reader",
                id.as_str(),
                "2026-03-06",
                CASH_VERSION,
                RECEIVABLE_VERSION,
            );
            f.amount = amount;
            f.currency = "EUR";
            sql.push_str(&f.sql()?.complete());
        }
    }
    Ok(sql)
}

/// Complete account-card request for boundary and pagination checks.
pub fn request(limit: u32) -> Value {
    json!({"queryEpoch":7,"limit":limit,"filters":{"accountId":"acc_01J00000000000000000000051","currency":"EUR","bookCode":"MGMT","period":{"start":"2026-03-01","end":"2026-03-31"}}})
}

/// Assert the same exact rows, sort boundary and server footer on each real transport.
pub async fn verify(
    mut fetch: impl AsyncFnMut(Value) -> Result<Value, Box<dyn std::error::Error>>,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut q = request(80);
    let first = fetch(q.clone()).await?;
    q["cursor"] = first["cursor"].clone();
    let second = fetch(q).await?;
    let rows = first["rows"].as_array().ok_or("missing rows")?;
    let tail = second["rows"].as_array().ok_or("missing rows")?;
    assert_eq!((rows.len(), tail.len()), (80, 1));
    assert_eq!(first["cursor"], rows[79]["key"]);
    assert!(rows[79]["key"]["sortKey"].as_str() < tail[0]["key"]["sortKey"].as_str());
    assert!(second["cursor"].is_null());
    for r in rows.iter().chain(tail) {
        assert_eq!(r["cells"]["debit"], json!({"minor":"17","currency":"EUR"}));
    }
    assert_eq!(first["pinnedWatermark"], "81");
    assert_eq!(second["pinnedWatermark"], first["pinnedWatermark"]);
    assert_eq!(
        first["pinnedFooterRows"][0]["debit"],
        json!({"minor":"1377","currency":"EUR"})
    );
    assert_eq!(second["pinnedFooterRows"], first["pinnedFooterRows"]);
    Ok(())
}
