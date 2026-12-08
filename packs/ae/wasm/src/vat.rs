#![forbid(unsafe_code)]
use crate::math::PackErr;
use alloc::{collections::BTreeMap, format, string::String, vec::Vec};

const OUTPUT: [&str; 11] = ["1A", "1B", "1C", "1D", "1E", "1F", "1G", "2", "3", "6", "7"];
const INPUT: [&str; 2] = ["9", "10"];

/// Sums signed VAT201 amounts by statutory box without counting summary tags twice.
pub fn vat_totals(boxes: &BTreeMap<String, i64>) -> Result<(i64, i64, i64), PackErr> {
    let sum = |codes: &[&str]| {
        codes.iter().try_fold(0_i64, |total, code| {
            total
                .checked_add(*boxes.get(&format!("AE:VAT201:BOX{code}:TAX")).unwrap_or(&0))
                .ok_or_else(|| PackErr::invalid("VAT201 total overflow"))
        })
    };
    let output = sum(&OUTPUT)?;
    let input = sum(&INPUT)?;
    Ok((
        output,
        input,
        output
            .checked_sub(input)
            .ok_or_else(|| PackErr::invalid("VAT201 net overflow"))?,
    ))
}

/// Serializes the compact VAT201 filing for the signed return mapping.
pub fn vat201(
    form: &str,
    version: &str,
    period: &str,
    boxes: &BTreeMap<String, i64>,
) -> Result<Vec<u8>, PackErr> {
    if form != "VAT201"
        || version != "1"
        || period.is_empty()
        || !period
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err(PackErr::invalid("invalid VAT201 form, version or period"));
    }
    let (output, input, net) = vat_totals(boxes)?;
    let mut xml = format!("<VAT201 period=\"{period}\">");
    for (tag, amount) in boxes {
        if let Some(code) = tag
            .strip_prefix("AE:VAT201:BOX")
            .and_then(|s| s.strip_suffix(":TAX"))
        {
            if !OUTPUT.contains(&code) && !INPUT.contains(&code) && !["4", "5"].contains(&code) {
                return Err(PackErr::invalid("unknown VAT201 box"));
            }
            xml.push_str(&format!("<Box code=\"{code}\" minor=\"{amount}\"/>"));
        }
    }
    xml.push_str(&format!(
        "<Output>{output}</Output><Input>{input}</Input><Net>{net}</Net></VAT201>"
    ));
    Ok(xml.into_bytes())
}
