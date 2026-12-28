//! Product UX constraints applied alongside the SDK component and edge catalog.
use aifina_core::ProblemDetails;
use serde_json::Value;

pub(crate) fn validate(
    schema: &Value,
    rail: &[&str],
    owner: bool,
    lexical_map: &[String],
) -> Result<(), ProblemDetails> {
    let mut nodes = vec![&schema["root"]];
    let mut fields = 0;
    let mut primary = 0;
    let mut rules = [true; 10];
    // Match the maximum live `PersonaSpec::nav_rail_limit` (8 for ChiefAccountant with bank_statements).
    rules[1] = (4..=8).contains(&rail.len()) && !rail.iter().any(|id| id.starts_with("pubhub"));
    while let Some(n) = nodes.pop() {
        for key in ["children", "actions", "columns"] {
            nodes.extend(n[key].as_array().into_iter().flatten());
        }
        fields += usize::from(
            n["component"] == "AfField" && n["disclosureLevel"] != "L2" && n["hidden"] != true,
        );
        rules[0] &= fields <= 8;
        rules[2] &= n["modalDepth"].as_u64().unwrap_or(0) <= 1;
        primary += usize::from(n["emphasis"] == "primary");
        rules[3] &= primary <= 1;
        rules[4] &= n["keyboardAccessible"] != false;
        rules[5] &=
            n["error"].is_null() || n["recoveryAction"].as_str().is_some_and(|s| !s.is_empty());
        rules[6] &= n["rawJson"].is_null() && n["fieldKind"] != "json";
        rules[7] &= n["clicksToAction"].as_u64().unwrap_or(0) <= 3;
        if n["component"] == "AfDataGrid" {
            rules[8] &= n["compactViewportPx"].as_u64().unwrap_or(560) / 28 >= 20;
        }
        for label in [&n["label"], &n["title"], &schema["title"]]
            .into_iter()
            .filter_map(Value::as_str)
        {
            rules[6] &= !label.trim_start().starts_with(['{', '[']);
            rules[9] &= !owner
                || !label.split(|c: char| !c.is_alphanumeric()).any(|word| {
                    lexical_map
                        .iter()
                        .any(|w| w.to_lowercase() == word.to_lowercase())
                });
        }
    }
    if let Some(i) = rules.iter().position(|ok| !ok) {
        return Err(ProblemDetails::from_code(
            "aifina.studio.invalid_schema",
            format!("G-{:02}", i + 1),
        )
        .with_status(422));
    }
    Ok(())
}
