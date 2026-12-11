//! Exercise each accumulator independently with a partial red reversal and a counter-entry.
use super::{Call, money, pair, post};
use serde_json::{Value, json};
fn two_lines(manual: &Value) -> Result<Value, String> {
    let mut group = manual.clone();
    for entry in group["entries"].as_array_mut().ok_or("entries")? {
        let lines = &entry["lines"];
        entry["lines"] = json!([lines[0], lines[2]]);
        for (i, l) in entry["lines"]
            .as_array_mut()
            .ok_or("lines")?
            .iter_mut()
            .enumerate()
        {
            l["leg"]["amount"] = money(10);
            l["leg"]["baseAmount"] = money(10);
            l["nuAmount"] = money(if i == 0 && l["nuAmount"]["minor"] != "0" {
                10
            } else {
                0
            });
            l["qtyMicro"] = json!("10");
        }
        entry["pairs"] = json!([pair(1, 2, 10)]);
    }
    Ok(group)
}
fn slice(
    template: &Value,
    measure: usize,
    units: i64,
    counter: bool,
) -> Result<Vec<Value>, String> {
    let sign = if counter { 1 } else { -1 };
    let mut partial = Vec::new();
    for original in template["entries"].as_array().ok_or("entries")? {
        let mut entry = original.clone();
        let statutory = entry["bookCode"] == "RSBU";
        for (i, l) in entry["lines"]
            .as_array_mut()
            .ok_or("lines")?
            .iter_mut()
            .enumerate()
        {
            let mut n = [0; 4];
            if measure == 2 && !(statutory && i == 0) {
                n[3] = sign
            } else {
                n[measure] = sign * units
            }
            l["leg"]["amount"] = money(n[0]);
            l["leg"]["baseAmount"] = money(n[1]);
            l["nuAmount"] = money(n[2]);
            l["qtyMicro"] = json!(n[3].to_string());
            if counter {
                l["leg"]["side"] = json!(if i == 0 { "credit" } else { "debit" })
            }
        }
        let base = if measure == 1 { sign * units } else { 0 };
        entry["pairs"] = json!([if counter {
            pair(2, 1, base)
        } else {
            pair(1, 2, base)
        }]);
        partial.push(json!({"entry":entry,"originalLines":[1,2]}));
    }
    Ok(partial)
}
pub(super) async fn exercise(
    manual: &Value,
    dispatch: &mut impl AsyncFnMut(Call) -> Result<(String, bool), String>,
) -> Result<(), String> {
    let original = two_lines(manual)?;
    for measure in 0..4 {
        let (id, _) = dispatch(post(
            &format!("isolated-ceiling-{measure}"),
            original.clone(),
        ))
        .await?;
        for (wave, units, counter) in [(0, 6, false), (1, 4, true), (2, 1, false)] {
            let parts = slice(&original, measure, units, counter)?;
            let result=dispatch(Call::new("ledger.red_storno",&format!("measure-{measure}-{wave}"),
                json!({"entryId":id,"occurredOn":"2026-03-06","reason":"correction","mode":if counter{"counter_entry"}else{"red_negative"},"partial":parts}))).await;
            if wave == 2 {
                let error = result
                    .err()
                    .ok_or("the other three measures retain capacity")?;
                assert!(
                    error.contains("storno_overflow") || error.contains("I3_STORNO_OVERFLOW"),
                    "{error}"
                );
            } else {
                result?;
            }
        }
    }
    let mut wrong = original.clone();
    wrong["entries"][0]["lines"][0]["qtyMicro"] = json!("-1");
    assert!(dispatch(post("invalid-quantity", wrong)).await.is_err());
    let mut book = original.clone();
    book["entries"][0]["bookCode"] = json!("MGMT_ELIM");
    assert!(dispatch(post("invalid-book", book)).await.is_err());
    let mut bridge = original;
    for line in bridge["entries"][1]["lines"]
        .as_array_mut()
        .ok_or("lines")?
    {
        line["leg"]["baseAmount"] = money(11)
    }
    bridge["entries"][1]["pairs"][0]["baseAmount"] = money(11);
    let error = dispatch(post("unequal-profits", bridge))
        .await
        .err()
        .ok_or("bridge imbalance")?;
    assert!(
        error.contains("recon_bridge_violation") || error.contains("ERR_RECON_BRIDGE_VIOLATION"),
        "{error}"
    );
    Ok(())
}
