//! Closed argument shapes for ephemeral projections.
use super::arguments::ArgumentKind::{Money, Resource};
use serde_json::{Value, json};

fn object(fields: Value) -> Value {
    let required = fields
        .as_object()
        .into_iter()
        .flatten()
        .map(|(key, _)| key)
        .collect::<Vec<_>>();
    json!({"type":"object","additionalProperties":false,"required":required,"properties":fields})
}
pub(super) fn postings() -> Value {
    json!({"type":"array","items":object(json!({"debit":Resource("acc").schema(),"credit":Resource("acc").schema(),"amount":Money.schema()}))})
}
pub(super) fn schema() -> Value {
    let integer = json!({"type":"integer"});
    let count = json!({"type":"integer","minimum":0,"maximum":u32::MAX});
    let rational = object(json!({"num":integer,"den":{"type":"integer","minimum":1}}));
    let rounding =
        json!({"type":"string","enum":["HALF_UP","HALF_EVEN","FLOOR","CEIL","WHOLE_UNIT_HALF_UP"]});
    let text = json!({"type":"string"});
    let boolean = json!({"type":"boolean"});
    let variants = [
        ("hireStaff",json!({"staff":{"type":"integer","minimum":i32::MIN,"maximum":i32::MAX},"months":count,"monthlyWage":Money.schema()})),
        ("priceVolume",json!({"sales":boolean,"unitPrice":Money.schema(),"currentUnits":count,"projectedUnits":count,"change":rational,"rounding":rounding})),
        ("leaseCapex",json!({"lease":boolean,"basis":Money.schema()})),
        ("taxRegime",json!({"basis":Money.schema(),"regimes":{"type":"object","additionalProperties":object(json!({"rate":rational,"rounding":rounding}))},"current":text,"projected":text})),
    ].map(|(kind,mut props)|{
        props["kind"]=json!({"const":kind});
        props["debit"]=Resource("acc").schema();
        props["credit"]=Resource("acc").schema();
        object(props)
    });
    json!({"oneOf":variants})
}
