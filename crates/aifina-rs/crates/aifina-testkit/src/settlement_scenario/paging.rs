//! Keyset pagination contract of the settlement lists, shared by the PostgreSQL and SQLite hosts:
//! walking `pageSize` pages by cursor returns exactly the unpaged list, in the same order.

use aifina_ledger::adapters::settlement_queries::{CreatedCursor, OpenItemCursor};
use aifina_ledger::domain::settlement::{OpenItem, SettlementBatchWithLegs};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

const PAGE: usize = 2;

/// Pages `fin.open_items` and `fin.settlement_batches` two rows at a time and compares the
/// concatenation with the unpaged read.
pub(super) async fn verify_keyset_pages(
    query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
) -> Result<(), String> {
    walk::<OpenItem>(query, "fin.open_items", |i| {
        String::from(OpenItemCursor::new(i.economic_date, i.id.clone()))
    })
    .await?;
    walk::<SettlementBatchWithLegs>(query, "fin.settlement_batches", |b| {
        String::from(CreatedCursor::new(
            b.batch.created_at_ms,
            b.batch.id.clone(),
        ))
    })
    .await
}

async fn walk<T: DeserializeOwned + PartialEq + std::fmt::Debug>(
    query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    key: &str,
    cursor_of: impl Fn(&T) -> String,
) -> Result<(), String> {
    let rows = |v: Value| serde_json::from_value::<Vec<T>>(v).map_err(|e| format!("{key}: {e}"));
    let all = rows(query(key, json!({})).await?)?;
    if all.len() <= PAGE {
        return Err(format!(
            "{key}: scenario must leave more than {PAGE} rows to page"
        ));
    }
    let mut paged = Vec::with_capacity(all.len());
    let mut filters = json!({"pageSize": PAGE});
    for _ in 0..=all.len() {
        let page = rows(query(key, filters.clone()).await?)?;
        if page.len() > PAGE {
            return Err(format!(
                "{key}: page of {} rows exceeds pageSize",
                page.len()
            ));
        }
        let Some(last) = page.last() else { break };
        filters["cursor"] = cursor_of(last).into();
        let done = page.len() < PAGE;
        paged.extend(page);
        if done {
            break;
        }
    }
    if paged != all {
        return Err(format!("{key}: keyset pages differ from the unpaged list"));
    }
    Ok(())
}
