use super::*;

/// Join the baseline schedules to their inventory KBKs before hashing the candidate.
pub(super) fn project(
    groups: &mut BTreeMap<String, Value>,
    baseline: &Value,
) -> Result<(), ProblemDetails> {
    let schedules: Value =
        serde_json::from_str(include_str!("../../../atcp/baseline/pit_schedules.json"))
            .map_err(bad_pack)?;
    let rows = groups
        .get_mut("payroll_pit_steps")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| bad_pack("missing PIT groups"))?;
    for row in rows.values_mut() {
        if row.get("brackets").is_some() {
            continue;
        }
        let name = row["schedule"]
            .as_str()
            .ok_or_else(|| bad_pack("missing PIT schedule"))?;
        let mut brackets = schedules[name]
            .as_array()
            .cloned()
            .ok_or_else(|| bad_pack(name))?;
        let keys: Vec<_> = row["kbk_keys"]
            .as_str()
            .ok_or_else(|| bad_pack("missing KBK keys"))?
            .split(',')
            .collect();
        if brackets.len() != keys.len() || brackets.is_empty() {
            return Err(bad_pack("PIT schedule and KBK inventory disagree"));
        }
        for (bracket, key) in brackets.iter_mut().zip(keys) {
            bracket["kbk"] = json!(baseline["kbk"][key].as_str().ok_or_else(|| bad_pack(key))?);
        }
        *row = json!({"brackets":serde_json::to_string(&brackets).map_err(bad_pack)?});
    }
    Ok(())
}
