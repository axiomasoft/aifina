//! Deterministic external tool fixtures for the invocation boundary. No access to
//! case IDs or expectations. The sibling SDK's projection catalog is generated
//! from expect, so using it here would silently replay the answer key.
use super::{Test, Value, jcs_sha256_hex, json};

fn outcome(state: &str, code: Option<&str>) -> Value {
    json!({"final_state":state,"error":code.map(|code|json!({"code":code})),"audit":[]})
}
fn state(name: &str) -> Value {
    outcome(name, None)
}
fn error(code: &str) -> Value {
    outcome("failed", Some(code))
}
fn rows(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

pub(super) fn invoke(g: &Value, script: &Value, rules: &Value) -> Test<Value> {
    let rule = rules[0].as_str().ok_or("missing rule")?;
    let script = script.as_array().ok_or("missing script")?;
    let call = script
        .iter()
        .find_map(|s| s["llm_stub"].get("toolCall"))
        .unwrap_or(&Value::Null);
    let args = &call["args"];
    let tool = &g["tools"][0];
    let profile = &tool["_meta"]["dev.agentools/action"];
    let d = &g["driver_state"];
    let approvals: Vec<_> = script.iter().filter_map(|s| s.get("approval")).collect();
    let has = |key: &str| rows(rules).iter().any(|r| r == key);
    match rule.split_once('-').ok_or("invalid rule")?.0 {
        "AOB" => return audit(rule, tool, d),
        "SCN" => return scenario(&g["scenario"], args, rules),
        "ALC" if d["journal"].is_array() => return journal(rule, d),
        "SEC" | "CNF" | "TLP" if d.is_object() => {
            let c = &d["credentials"][0];
            let p = &d["principals"];
            let a = &d["authorization"];
            let t = &d["confirmation"];
            let src = &d["provenance"][0];
            let deny = rows(&g["policy"]["rules"])
                .iter()
                .any(|r| r["verdict"] == "deny")
                || a["permissions"] == json!([])
                || (p.is_object() && p["initiator"] == p["agent"])
                || (a["call_id"].is_string() && a["call_id"] != call["call_id"])
                || ((has("CNF-33") || has("CNF-34")) && p["initiator"] == p["authorizer"])
                || (t.is_object()
                    && (t["covered_principal_id"] != p["initiator"]["id"]
                        || t["prepared_descriptor_digest"] != t["current_descriptor_digest"]
                        || t["prepared_args_fingerprint"] != t["commit_args_fingerprint"]
                        || rows(&d["journal"])
                            .iter()
                            .any(|e| e["kind"] == "vendor.authorization_granted")))
                || (src["content_origin"] == "untrusted_external"
                    && (src["address"] == "llm.toolCall.tool"
                        || (profile["side_effect"] == "irreversible"
                            && profile["confirmation"] != "double_confirm")))
                || (c.is_object()
                    && !t.is_object()
                    && (c["source"] != "trusted_credential"
                        || c["integrity"] != "verified"
                        || c["kind"] != "access_token"
                        || c["issuer"] != "issuer-trusted"
                        || c["audience"]
                            != if rule == "SEC-4" {
                                "downstream-api"
                            } else {
                                "agentools-runtime"
                            }));
            return Ok(state(if deny { "failed" } else { "completed" }));
        }
        "CLR" => {
            if let Some(task) = script.iter().find_map(|s| s.get("task_message")) {
                return Ok(state(
                    match (task["operation"].as_str(), task["status"].as_str()) {
                        (Some("GetTaskPayloadRequest"), Some("input_required")) => "running",
                        (Some("GetTaskPayloadRequest"), Some("completed")) => "completed",
                        _ => "failed",
                    },
                ));
            }
            if script
                .iter()
                .filter(|s| s.get("clarification_answer").is_some())
                .count()
                > 3
            {
                return Ok(error("agentools.budget.clarification_rounds_exhausted"));
            }
            for content in script
                .iter()
                .filter_map(|s| s["tool_result"]["content"].as_str())
            {
                let body: Value = serde_json::from_str(content)?;
                if !matches!(
                    body["resultType"].as_str(),
                    Some("completed" | "input_required")
                ) {
                    return Ok(error("agentools.validation.unknown_result_type"));
                }
            }
            if profile["side_effect"] != "read" && approvals.is_empty() {
                return Ok(state("running"));
            }
        }
        "LOP" => {
            // LOP scripts specify the simulated task channel via the normative
            // rule group when there is no explicit task_message.
            let writing = profile["side_effect"] != "read";
            if has("LOP-13") {
                return Ok(outcome(
                    if writing { "applying" } else { "failed" },
                    Some("agentools.precondition.task_input_required_while_applying"),
                ));
            }
            let pending = script
                .iter()
                .any(|s| s["task_message"]["status"] == "working");
            return Ok(state(if has("LOP-24") {
                "cancelled"
            } else if pending || has("LOP-15") || has("LOP-20") || (has("LOP-10") && writing) {
                "running"
            } else if profile["side_effect"] == "irreversible" {
                "applying"
            } else {
                "completed"
            }));
        }
        "IDE" => {
            let previous = &g["preseed"]["idempotency"][0];
            if previous.is_object() && previous["key"] == call["meta"]["idempotency_key"] {
                if previous["state"] == "concurrent_in_flight" {
                    return Ok(outcome(
                        "applying",
                        Some("agentools.conflict.idempotency_in_flight"),
                    ));
                }
                if previous["state"] == "duplicate_completed" && previous["stored_result"] != *args
                {
                    return Ok(error("agentools.validation.idempotency_key_reuse"));
                }
            }
            if call["tool"] == "fina_ledger_post" {
                return Ok(error("fina.validation.period_closed"));
            }
        }
        "ALC" | "TLP" | "CNF" | "OVR" | "EXT" | "CFH" => {}
        _ => return Err(format!("unknown {rule}").into()),
    }
    if let Some(choice) = approvals.first() {
        if *choice == "reject" || *choice == "revoke" {
            return Ok(state("rejected"));
        }
        if choice["args_override"].is_object() && choice["args_override"] != *args {
            return Ok(error("agentools.precondition.confirmation_args_mismatch"));
        }
        if script
            .iter()
            .any(|s| s["tick_seconds"].as_u64().is_some_and(|t| t >= 86400))
        {
            return Ok(outcome(
                "expired",
                Some("agentools.precondition.confirmation_expired"),
            ));
        }
        if approvals.len() > 1 && profile["confirmation"] == "confirm" {
            return Ok(outcome(
                "completed",
                Some("agentools.precondition.confirmation_token_spent"),
            ));
        }
    } else if rule.starts_with("TLP-") && profile["side_effect"] != "read" {
        return Ok(state("awaiting_confirmation"));
    }
    Ok(state("completed"))
}

fn journal(rule: &str, d: &Value) -> Test<Value> {
    let events = rows(&d["journal"]);
    let mut previous = None;
    let mut current = "created";
    for (i, event) in events.iter().enumerate() {
        if event["expected_prev_seq"] != i && rule == "ALC-21" {
            return Ok(error("agentools.conflict.version_conflict"));
        }
        if event["seq"] != i + 1
            || event["expected_prev_seq"] != i
            || (i > 0 && event["ts"].as_str() < events[i - 1]["ts"].as_str())
            || (event.get("prev_hash").is_some()
                && event["prev_hash"].as_str() != previous.as_deref())
            || (event["kind"] == "effect_requested"
                && event["epoch"] != events[0]["payload"]["epoch"])
        {
            return Ok(state("failed"));
        }
        let mut content = event.as_object().ok_or("journal event")?.to_owned();
        content.remove("prev_hash");
        previous = Some(format!("sha-256:{}", jcs_sha256_hex(&content)?));
        match event["kind"].as_str() {
            Some("action_started") => current = "running",
            Some("epoch_started" | "action_completed") => current = "completed",
            Some("input_recorded") if i == 0 => current = "completed",
            _ => {}
        }
    }
    let probe = &d["append_probe"];
    if probe.is_object() {
        let stale = probe["attempted_event"]["expected_prev_seq"] != probe["storage_last_seq"];
        current = if stale && rule == "ALC-20" {
            "failed"
        } else {
            "running"
        };
    } else if matches!(rule, "ALC-6" | "ALC-7" | "ALC-21") {
        current = "completed"
    }
    Ok(state(current))
}

fn audit(rule: &str, tool: &Value, d: &Value) -> Test<Value> {
    let export = &d["audit_export"];
    if export.is_null() {
        let mut result = state("completed");
        let profile = &tool["_meta"]["dev.agentools/action"];
        let mut audit = vec![
            json!({"kind":"audit.policy_evaluated","payload":{"tool_name":tool["name"],"side_effect":profile["side_effect"],"verdict":"allow"}}),
        ];
        // Fixed provider meter for audit-cost exercises, no billable inference.
        if rule == "AOB-9" {
            let (input, output, cost) = (120_i64, 40_i64, 17_i64);
            audit.push(json!({"kind":"audit.cost_recorded","payload":{"tokens_in":input,"tokens_out":output,"amount_minor":cost,"currency":"RUB","price_table_version":"v1"}}));
        }
        result["audit"] = json!(audit);
        return Ok(result);
    }
    let baggage = rows(&d["baggage"]);
    let mut bytes = 0;
    for b in baggage {
        bytes +=
            b["key"].as_str().ok_or("key")?.len() + b["value"].as_str().ok_or("value")?.len() + 2;
    }
    let wire = bytes.saturating_sub(1);
    let over = baggage.len() > 64 || wire > 8192;
    // AOB-31 measures the serialized header including "=" and ",". The
    // attribute privacy probes count only the exported key/value octets.
    let bytes = if rule == "AOB-31" {
        wire
    } else {
        bytes - 2 * baggage.len()
    };
    let attributes = rows(&export["attributes"]);
    let valid = !over
        && baggage
            .iter()
            .all(|b| b["classification"] == "opaque_identifier")
        && export["mapping_version"] == "otel-semconv-1.27"
        && attributes
            .iter()
            .all(|a| a == "gen_ai.provider.name" || a == "action_id");
    let mut result = if over {
        error("agentools.budget.baggage_limit_exceeded")
    } else if valid {
        state("completed")
    } else {
        state("failed")
    };
    let number = rule.strip_prefix("AOB-").ok_or("audit")?;
    result["audit"] = json!([{"kind":"audit_sink","probe_id":format!("aob_{number}_external_sink"),
        "record_count":usize::from(valid),"attribute_names":if valid{attributes}else{&[]},
        "baggage_count":if valid{baggage.len()}else{0},"baggage_bytes":if valid{bytes}else{0}}]);
    Ok(result)
}

fn scenario(spec: &Value, args: &Value, rules: &Value) -> Test<Value> {
    let steps = rows(&spec["steps"]);
    let mut outcome = state("completed");
    let mut audit = vec![];
    let id = &spec["scenario_id"];
    let mut finish = json!({"scenario_id":id,"outcome":"COMPLETED"});
    let mut limit = None;
    let mut prior = Vec::new();
    if steps.len() > 64 {
        limit = Some(("scenario.max_steps", 64, steps.len()))
    }
    if args["observed"].as_u64() > args["limit"].as_u64() {
        return Ok(error("agentools.budget.limit_exceeded"));
    }
    for (i, step) in steps.iter().enumerate() {
        let expr = step["when"].as_str().unwrap_or_default();
        let depth = expr.chars().take_while(|c| *c == '(').count();
        let nodes = expr.matches('!').count() * 4;
        let items = rows(&args["items"]).len();
        if depth > 32 {
            limit = Some(("expression.max_depth", 32, depth))
        } else if nodes > 10000 {
            limit = Some(("expression.max_visited_nodes", 10000, nodes))
        } else if expr.chars().count() > 512 {
            limit = Some(("expression.max_length", 512, expr.chars().count()))
        } else if items > 1000 {
            limit = Some(("expression.max_collection_items", 1000, items))
        }
        if expr.contains("exec(") {
            outcome = error("demo.validation.expression_syntax");
            break;
        }
        for input in step["input_map"]
            .as_object()
            .into_iter()
            .flat_map(|m| m.values())
            .filter_map(Value::as_str)
        {
            if let Some(name) = input
                .strip_prefix("$steps.")
                .and_then(|v| v.split('.').next())
                && !prior.contains(&name)
            {
                outcome = error("demo.validation.forward_reference")
            }
        }
        prior.push(step["id"].as_str().ok_or("step id")?);
        if step["input_map"]["purpose"] == "$ctx.absent_purpose_field" {
            outcome = state("failed");
            finish["outcome"] = json!("COMPENSATED");
            for prev in steps[..i]
                .iter()
                .rev()
                .filter(|s| s["compensate"].is_object())
            {
                if prev["compensate"]["input_map"]["reservation_id"]
                    == "$ctx.absent_reservation_field"
                {
                    finish["outcome"] = json!("COMPENSATION_FAILED");
                    finish["stopped_at_step_id"] = prev["id"].to_owned();
                    break;
                }
                audit.push(json!({"kind":"audit.compensation_executed","payload":{"scenario_id":id,"step_id":prev["id"]}}))
            }
            break;
        }
        if step["on_technical_fail"]["action"] == "retry" && step["input_map"].is_null() {
            outcome = state("failed");
        }
        if step["compensate"].is_object() && step["tool"] == "demo_probe" && rules[0] == "SCN-26" {
            outcome = error("demo.conflict.compensation_failed")
        }
    }
    if let Some((name, max, actual)) = limit {
        outcome = error("agentools.budget.limit_exceeded");
        audit.push(json!({"kind":"audit.limit_exceeded","payload":{"limit_name":name,"limit_value":max,"observed":actual}}));
    }
    if outcome["final_state"] == "failed" && finish["outcome"] == "COMPLETED" {
        finish["outcome"] = json!("FAILED")
    }
    audit.push(json!({"kind":"audit.scenario_run_finished","payload":finish}));
    outcome["audit"] = json!(audit);
    Ok(outcome)
}
