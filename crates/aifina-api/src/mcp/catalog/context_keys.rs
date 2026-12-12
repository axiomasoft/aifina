//! MCP reserves complete authority tokens even inside compound argument names.
use aifina_authz::BoundaryFreePayloadValidator;
use aifina_core::ProblemDetails;
use serde_json::Value;

pub(super) fn reserved(key: &str) -> bool {
    BoundaryFreePayloadValidator::is_context_arg(key) || extended(key)
}

fn extended(key: &str) -> bool {
    let mut previous = String::new();
    let mut previous_word = String::new();
    for word in key
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
    {
        // Check the whole segment too, so mixed-case spellings survive camel splitting.
        let lower = word.to_ascii_lowercase();
        if single(&lower) || pair(&previous_word, &lower) {
            return true;
        }
        previous_word = lower;
        let bytes = word.as_bytes();
        let mut start = 0;
        for end in 1..=bytes.len() {
            if end < bytes.len()
                && !(bytes[end].is_ascii_uppercase()
                    && (bytes[end - 1].is_ascii_lowercase()
                        || bytes[end - 1].is_ascii_digit()
                        || bytes.get(end + 1).is_some_and(u8::is_ascii_lowercase)))
            {
                continue;
            }
            let token = word[start..end].to_ascii_lowercase();
            if single(&token) || pair(&previous, &token) {
                return true;
            }
            previous = token;
            start = end;
        }
    }
    false
}

fn pair(first: &str, second: &str) -> bool {
    matches!(
        (first, second),
        ("company" | "account" | "role", "id")
            | ("active", "role")
            | ("on", "behalf")
            | ("placement" | "policy", "epoch")
            | ("caller", "surface")
    )
}

fn single(token: &str) -> bool {
    matches!(
        token,
        "org"
            | "organization"
            | "tenant"
            | "actor"
            | "subject"
            | "persona"
            | "rls"
            | "trusted"
            | "impersonat"
            | "impersonate"
            | "impersonation"
            | "orgid"
            | "organizationid"
            | "tenantid"
            | "actorid"
            | "subjectid"
            | "rlscontext"
            | "companyid"
            | "accountid"
            | "roleid"
            | "activerole"
            | "activeroleid"
            | "onbehalf"
            | "onbehalfof"
            | "placementepoch"
            | "policyepoch"
            | "callersurface"
    )
}

pub(in crate::mcp) fn validate(value: &Value, path: &str) -> Result<(), ProblemDetails> {
    BoundaryFreePayloadValidator::validate_json(value, path)?;
    if contains_reserved(value) {
        return Err(ProblemDetails::from_code(
            "aifina.validation.boundary_arg_forbidden",
            "MCP arguments contain a server-owned context key",
        )
        .with_hint("Remove context fields from the request."));
    }
    Ok(())
}

fn contains_reserved(value: &Value) -> bool {
    match value {
        Value::Object(map) => map.iter().any(|(k, v)| extended(k) || contains_reserved(v)),
        Value::Array(items) => items.iter().any(contains_reserved),
        _ => false,
    }
}
