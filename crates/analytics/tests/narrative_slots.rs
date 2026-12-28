//! Literal validation and trace-bound narrative assembly.
#![forbid(unsafe_code)]
use aifina_analytics::{
    cfo_whatif::verified_narrative_assembler::{
        NarrativePart::{Slot, Text},
        NumberSlot, VerifiedNarrative, VerifiedPart, ZeroRawNumberValidator,
    },
    drilldown::uri_codec::{DrilldownScope, DrilldownToken},
};
use aifina_core::{
    AccountId, ActorId, BusinessDate, CurrencyCode, DateRange, OrgId, ProblemDetails, WireMoney,
};
use aifina_ledger::domain::coa::BookScope;
use std::collections::BTreeMap;

const RAW: &str = "aifina.ai.raw_number_forbidden";
const UNKNOWN: &str = "aifina.ai.unknown_number_slot";

fn refused<T>(result: Result<T, ProblemDetails>, expected: &str) {
    assert!(
        matches!(result,Err(error) if error.code==expected && error.status==422 && error.hint.is_some()),
        "expected {expected}"
    );
}

#[test]
fn literal_numbers_and_unresolved_delimiters_never_reach_the_renderer() {
    let slots = BTreeMap::new();
    for (text, code) in [
        ("+1,500.00", RAW),
        ("−٤٥٪", RAW),
        ("９%", RAW),
        ("€\u{a0}७", RAW),
        ("1\u{202f}234", RAW),
        ("⅓", RAW),
        ("²", RAW),
        (r"\u0035", RAW),
        ("&#49;", RAW),
        ("{{slot:3}}", RAW),
        ("{{slot:wages}}", UNKNOWN),
        (r"\{\{slot:wages\}\}", UNKNOWN),
        ("{{slot:{{slot:x}}}}", UNKNOWN),
        ("{{slot:}}", UNKNOWN),
    ] {
        refused(ZeroRawNumberValidator::validate(text), code);
        refused(VerifiedNarrative::assemble(&[Text(text)], &slots), code);
    }
    for parts in [
        [Text("{"), Text("{slot:wages}}")],
        [Text("{{slot:"), Text("wages}}")],
        [Slot("wa"), Slot("ges")],
        [Text("cost"), Slot("unknown")],
    ] {
        refused(VerifiedNarrative::assemble(&parts, &slots), UNKNOWN);
    }
    refused(
        VerifiedNarrative::assemble(&[Slot("unknown"), Text("5%")], &slots),
        RAW,
    );
}

#[test]
fn only_traced_registered_slots_render_in_order() -> Result<(), Box<dyn std::error::Error>> {
    let day = BusinessDate::parse("2026-03-31")?;
    let mut scope = DrilldownScope {
        org: OrgId::generate(),
        actor: ActorId::generate(),
        book: BookScope::Mgmt,
        account: AccountId::generate(),
        currency: CurrencyCode::EUR,
        period: DateRange::new(day, day)?,
    };
    let key = [42; 32];
    let issue = |seq| DrilldownToken::issue(scope.clone(), seq, &[], &key);
    let money = |n| WireMoney::new(n, CurrencyCode::EUR);
    let mut slots = BTreeMap::new();
    for (name, n, seq) in [
        ("gross", 1250, 17),
        ("delta", -25, 18),
        ("", 1, 19),
        (" ", 1, 20),
        ("{{gross}}", 1, 21),
    ] {
        slots.insert(
            name.into(),
            NumberSlot::from_trace(money(n), issue(seq)?, &scope, &key)?,
        );
    }
    for id in ["", " ", "{{gross}}", "Gross", "gross\u{200b}"] {
        refused(VerifiedNarrative::assemble(&[Slot(id)], &slots), UNKNOWN);
    }
    refused(
        VerifiedNarrative::assemble(&[Text("{{"), Slot("gross"), Text("}}")], &slots),
        UNKNOWN,
    );
    let result = VerifiedNarrative::assemble(
        &[
            Text("€\u{a0}"),
            Slot("gross"),
            Text(" change "),
            Slot("delta"),
        ],
        &slots,
    )?;
    let [
        VerifiedPart::Text("€\u{a0}"),
        VerifiedPart::Number(gross),
        VerifiedPart::Text(" change "),
        VerifiedPart::Number(delta),
    ] = result.parts()
    else {
        return Err("unexpected narrative".into());
    };
    for (slot, n, seq) in [(gross, 1250, 17), (delta, -25, 18)] {
        assert_eq!(slot.amount, money(n));
        assert_eq!(
            DrilldownToken::verify(slot.drilldown_uri(), &scope, &key)?.pinned_watermark(),
            seq
        );
    }
    assert_eq!(
        NumberSlot::from_trace(
            WireMoney::new(1, CurrencyCode::USD),
            issue(17)?,
            &scope,
            &key
        )
        .err(),
        Some("incompatible trace currency")
    );
    assert_eq!(
        NumberSlot::from_trace(money(1), issue(17)?, &scope, &[43; 32]).err(),
        Some("ERR_DRILLDOWN_TOKEN")
    );
    let uri = issue(17)?;
    scope.org = OrgId::generate();
    assert_eq!(
        NumberSlot::from_trace(money(1), uri, &scope, &key).err(),
        Some("ERR_DRILLDOWN_SCOPE")
    );
    Ok(())
}
