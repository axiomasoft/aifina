//! Settlement query dispatch and access paths shared by both storage adapters.

use aifina_core::{ProblemDetails, scan_json_strict};

use crate::domain::settlement::invalid_settlement;
pub use crate::ports::fx::FxRevaluationQueryFilter;
pub use crate::ports::pagination::{
    AccountCursor, CreatedCursor, MAX_PAGE_SIZE, OpenItemCursor, PageSize, page_boundary, trim_page,
};
pub use crate::ports::settlement_queries::{
    AllocationsAccess, BalancesAccess, BatchesAccess, OpenItemsAccess, OpenItemsFilter,
    SettlementAccountTurnoverRow, SettlementAllocationViewRow, SettlementAllocationsFilter,
    SettlementBalancesFilter, SettlementBatchesFilter, SettlementQuery,
};

use super::settlement::parse_payload;

/// Parses a registered settlement or FX semantic query selector.
pub fn parse_query(
    key: &str,
    filters_json: &str,
) -> Result<Option<SettlementQuery>, ProblemDetails> {
    if super::settlement::query_ability(key).is_none() {
        return Ok(None);
    }
    scan_json_strict(filters_json.as_bytes()).map_err(|e| {
        invalid_settlement("aifina.validation.invalid_payload", format!("{key}: {e}"))
    })?;
    let q = match key {
        "fin.open_items" => SettlementQuery::OpenItems(parse_payload(filters_json)?),
        "fin.settlement_batches" => SettlementQuery::Batches(parse_payload(filters_json)?),
        "fin.settlement_allocations" => SettlementQuery::Allocations(parse_payload(filters_json)?),
        "fin.settlement_balances" => SettlementQuery::Balances(parse_payload(filters_json)?),
        "fin.fx_revaluations" => SettlementQuery::FxRevaluations(parse_payload(filters_json)?),
        _ => return Ok(None),
    };
    Ok(Some(q))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_dispatch_uses_view_specific_filter_rules() -> Result<(), ProblemDetails> {
        assert_eq!(parse_query("unknown", "{")?, None);
        let extension = r#"{"extra":true}"#;
        assert_eq!(
            parse_query("fin.fx_revaluations", extension)?,
            Some(SettlementQuery::FxRevaluations(
                FxRevaluationQueryFilter::default()
            ))
        );
        for (key, raw) in [
            ("fin.settlement_batches", extension),
            ("fin.fx_revaluations", r#"{"extra":true,"extra":false}"#),
        ] {
            let error = parse_query(key, raw).expect_err("invalid filters");
            assert_eq!(error.status, 422);
        }
        Ok(())
    }

    #[test]
    fn the_most_selective_filter_drives_the_query() -> Result<(), ProblemDetails> {
        let parse = |json: &str| parse_query("fin.open_items", json);
        let Some(SettlementQuery::OpenItems(by_id)) = parse(
            r#"{"openItemId":"oit_01J0000000000000000000000A","partyId":"pty_01J0000000000000000000000A"}"#,
        )?
        else {
            panic!("open items filter");
        };
        assert_eq!(by_id.access(), OpenItemsAccess::ById);
        let Some(SettlementQuery::OpenItems(paged)) =
            parse(r#"{"pageSize":2,"cursor":"2026-03-04|oit_01J0000000000000000000000A"}"#)?
        else {
            panic!("open items filter");
        };
        assert_eq!(paged.access(), OpenItemsAccess::Scan);
        let Some(SettlementQuery::Balances(by_party)) = parse_query(
            "fin.settlement_balances",
            r#"{"bookCode":"RSBU","currency":"RUB","periodId":"2026-03","partyId":"pty_01J0000000000000000000000A"}"#,
        )?
        else {
            panic!("balances filter");
        };
        assert_eq!(by_party.access(), BalancesAccess::ByParty);
        let Some(SettlementQuery::Balances(by_period)) = parse_query(
            "fin.settlement_balances",
            r#"{"bookCode":"RSBU","currency":"RUB","periodId":"2026-03"}"#,
        )?
        else {
            panic!("balances filter");
        };
        assert_eq!(by_period.access(), BalancesAccess::ByPeriod);
        let Some(SettlementQuery::Balances(scan)) = parse_query(
            "fin.settlement_balances",
            r#"{"bookCode":"RSBU","currency":"RUB"}"#,
        )?
        else {
            panic!("balances filter");
        };
        assert_eq!(scan.access(), BalancesAccess::Scan);
        assert!(parse(r#"{"pageSize":0}"#).is_err());
        assert!(parse(r#"{"cursor":"nope"}"#).is_err());
        Ok(())
    }
}
