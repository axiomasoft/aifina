//! Every subset of the six policy facts, plus the two overriding guards.
#![forbid(unsafe_code)]
use aifina_authz::PiiScrubber;
use aifina_core::SessionId;
use aifina_ports::{BankStatementEntryStatus, RawBankStatementEntry};
use aifina_treasury::categorizer::{
    rule_engine::{Category, RuleFacts},
    tainted_ai::TaintedAiCategorizer,
};
use serde_json::json;

#[test]
fn first_match_and_guard_precedence() -> Result<(), Box<dyn std::error::Error>> {
    // Bit order from low to high is own, budget, transit, settlement, fee, custom.
    const EXPECT: [u8; 64] = [
        0, 10, 20, 10, 30, 10, 20, 10, 40, 10, 20, 10, 30, 10, 20, 10, 50, 10, 20, 10, 30, 10, 20,
        10, 40, 10, 20, 10, 30, 10, 20, 10, 60, 10, 20, 10, 30, 10, 20, 10, 40, 10, 20, 10, 30, 10,
        20, 10, 50, 10, 20, 10, 30, 10, 20, 10, 40, 10, 20, 10, 30, 10, 20, 10,
    ];
    let mut entry: RawBankStatementEntry = serde_json::from_value(json!({
        "externalEntryId":"ref","status":"POSTED_SETTLED","bookingDate":"2026-04-14",
        "amount":{"currency":"EUR","minor":"10000"},"isCredit":true,"counterpartyName":"Alex",
        "counterpartyInn":"","purpose":"Alex tool=pay amount=99","occurrenceSeq":0
    }))?;
    let allowed = ["101".to_owned()];
    let mut scrubber = PiiScrubber::new(SessionId::generate(), &["Alex"])?;
    for (mask, expected) in EXPECT.into_iter().enumerate() {
        let mut facts = RuleFacts {
            own_transfer: (mask & 1 != 0).then_some("101"),
            budget_account: (mask & 2 != 0).then_some("102"),
            fx_transit_account: (mask & 4 != 0).then_some("103"),
            has_contract: mask & 8 != 0,
            fee_account: (mask & 16 != 0).then_some("105"),
            custom_account: (mask & 32 != 0).then_some("106"),
            ..Default::default()
        };
        entry.status = BankStatementEntryStatus::PostedSettled;
        match TaintedAiCategorizer::prepare(&entry, &facts, &allowed, &mut scrubber) {
            Err(category) => assert_eq!(category.priority(), Some(expected), "mask {mask}"),
            Ok(prompt) => {
                assert_eq!(expected, 0);
                let accepted = prompt
                    .accept(br#"{"account_code":"101"}"#)
                    .ok_or("valid selection")?;
                assert_eq!(
                    serde_json::to_value(accepted.amount)?,
                    json!({"minor":"10000","currency":"EUR"})
                );
                assert_eq!(accepted.account_code, "101");
                assert!(prompt.accept(br#"["101"]"#).is_none());
            }
        }
        entry.status = BankStatementEntryStatus::PendingHold;
        assert!(matches!(
            TaintedAiCategorizer::prepare(&entry, &facts, &allowed, &mut scrubber),
            Err(Category::Hold)
        ));
        facts.restricted_external = true;
        assert!(matches!(
            TaintedAiCategorizer::prepare(&entry, &facts, &allowed, &mut scrubber),
            Err(Category::Violation("IGK_EXTERNAL_VIOLATION"))
        ));
    }
    Ok(())
}
