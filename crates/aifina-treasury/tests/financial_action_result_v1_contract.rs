//! Contract validation for Financial Action Result v1 (`B38`).
//! Validates schema structure, RFC 8785 JCS canonical bytes, Prefixed ULIDs,
//! strict `WireMoney` (zero floats), Z130 arithmetic against live `BddsBudgetGuard`,
//! partial-scope invariants, batch item keys, signer capability gating, and compatibility pairs.

use aifina_core::{
    CurrencyCode, Money, OrgId, PrefixedUlid, canonicalize_jcs_string, jcs_sha256_hex,
};
use aifina_treasury::bdds_guard::{BddsBudgetGuard, LimitPolicy, Reservation};
use serde_json::Value;

const SCHEMA_JSON: &str =
    include_str!("../../../contracts/schemas/financial-action-result.v1.schema.json");
const EXAMPLES_JSON: &str =
    include_str!("../../../contracts/seams/financial_action_result.v1.examples.json");

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn assert_no_floats(v: &Value, path: &str) -> TestResult {
    match v {
        Value::Number(n) if n.is_f64() => {
            return Err(format!("floating-point number forbidden at {path}: {n}").into());
        }
        Value::Array(arr) => {
            for (i, item) in arr.iter().enumerate() {
                assert_no_floats(item, &format!("{path}[{i}]"))?;
            }
        }
        Value::Object(map) => {
            for (k, val) in map {
                assert_no_floats(val, &format!("{path}.{k}"))?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn assert_wire_money(v: &Value, path: &str) -> TestResult {
    let obj = v
        .as_object()
        .ok_or_else(|| format!("{path} must be WireMoney object"))?;
    if obj.len() != 2 {
        return Err(format!("{path} must contain exactly minor + currency").into());
    }
    let minor = obj["minor"]
        .as_str()
        .ok_or_else(|| format!("{path}.minor must be decimal string"))?;
    minor
        .parse::<i64>()
        .map_err(|e| format!("{path}.minor must parse as i64 ({minor}): {e}"))?;
    let ccy = obj["currency"]
        .as_str()
        .ok_or_else(|| format!("{path}.currency must be ISO string"))?;
    if ccy.len() != 3 || !ccy.chars().all(|c| c.is_ascii_uppercase()) {
        return Err(format!("{path}.currency must be 3 uppercase letters: {ccy}").into());
    }
    Ok(())
}

fn assert_valid_id(id: &str, prefix: &'static str) -> TestResult {
    PrefixedUlid::parse_with_prefix(prefix, id)
        .map(|_| ())
        .map_err(|e| format!("invalid {prefix}_ ULID `{id}`: {e}").into())
}

#[test]
fn financial_action_result_v1_schema_and_examples_are_jcs_clean_and_float_free() -> TestResult {
    let schema: Value = serde_json::from_str(SCHEMA_JSON)?;
    let examples: Value = serde_json::from_str(EXAMPLES_JSON)?;

    assert_eq!(schema["properties"]["contractVersion"]["const"], "1");
    assert_eq!(examples["contractVersion"], "1");
    assert_eq!(examples["sharedSdkChanged"], false);

    assert_no_floats(&schema, "schema")?;
    assert_no_floats(&examples, "examples")?;

    // Negative checks: validator must reject floats, non-string money, and malformed ULIDs.
    assert!(assert_no_floats(&serde_json::json!({"minor": 12.5}), "neg_float").is_err());
    assert!(
        assert_wire_money(
            &serde_json::json!({"minor": 100, "currency": "RUB"}),
            "neg_num"
        )
        .is_err()
    );
    assert!(assert_valid_id("pay_BAD", "pay").is_err());

    // Round-trip canonical RFC 8785 JCS and verify digest stability.
    let jcs_a = canonicalize_jcs_string(&examples)?;
    let reparsed: Value = serde_json::from_str(&jcs_a)?;
    let jcs_b = canonicalize_jcs_string(&reparsed)?;
    assert_eq!(jcs_a, jcs_b);
    assert_eq!(jcs_sha256_hex(&examples)?, jcs_sha256_hex(&reparsed)?);

    // Every envelope references valid Prefixed ULIDs for orgId/subjectId/objectId/receiptId.
    let scenarios = examples["scenarios"]
        .as_array()
        .ok_or("missing scenarios array")?;
    assert_eq!(scenarios.len(), 6);

    for sc in scenarios {
        for (k, val) in sc.as_object().ok_or("scenario must be object")? {
            if k == "pairs" {
                for pair in val.as_array().ok_or("pairs must be array")? {
                    check_envelope_ids(pair)?;
                }
            } else if val.is_object() && val.get("contractVersion").is_some() {
                check_envelope_ids(val)?;
            }
        }
    }
    Ok(())
}

fn check_envelope_ids(env: &Value) -> TestResult {
    assert_eq!(env["contractVersion"], "1");
    if let Some(org) = env.get("orgId").and_then(Value::as_str) {
        assert_valid_id(org, "org")?;
    }
    if let Some(sub) = env.get("subjectId").and_then(Value::as_str) {
        assert_valid_id(sub, "usr")?;
    }
    if let Some(obj) = env.get("objectId").and_then(Value::as_str) {
        let prefix = match obj.split('_').next().unwrap_or("") {
            "pay" => "pay",
            "doc" => "doc",
            "org" => "org",
            "usr" => "usr",
            other => return Err(format!("unexpected objectId prefix `{other}`").into()),
        };
        assert_valid_id(obj, prefix)?;
    }
    if let Some(rcpt) = env.get("receiptId").and_then(Value::as_str) {
        assert_valid_id(rcpt, "cmd")?;
    }
    for money_key in ["availableBefore", "over", "reservedDelta", "reservedAfter"] {
        if let Some(m) = env.get(money_key) {
            assert_wire_money(m, money_key)?;
        }
    }
    Ok(())
}

#[test]
fn z130_contract_matches_live_bdds_guard_signal_math_and_revocation() -> TestResult {
    let examples: Value = serde_json::from_str(EXAMPLES_JSON)?;
    let z130 = &examples["scenarios"][0];
    let write = &z130["write"];
    let revoked = &z130["revokedRead"];

    let org = OrgId::parse("org_01J0000000000000000000000A")?;
    let limit_id = PrefixedUlid::parse_with_prefix("bdl", "bdl_01J000000000000000000000Q1")?;
    let limit = Money::new(10_000_000, CurrencyCode::RUB)?;
    let reserved_before = Money::new(9_000_000, CurrencyCode::RUB)?;
    let req_amount = Money::new(2_000_000, CurrencyCode::RUB)?;
    let zero = Money::zero(CurrencyCode::RUB);

    let mut guard = BddsBudgetGuard::new(
        org,
        limit_id,
        limit,
        reserved_before,
        zero,
        LimitPolicy::Signal,
    )?;
    let outcome = guard.reserve(req_amount)?;
    assert_eq!(outcome, Reservation::Signalled);

    let (reserved_after, consumed_after) = guard.balances();
    assert_eq!(consumed_after.minor, 0);
    assert_eq!(reserved_after.minor, 11_000_000);
    assert_eq!(write["availableBefore"]["minor"], "1000000");
    assert_eq!(write["over"]["minor"], "1000000");
    assert_eq!(write["reservedDelta"]["minor"], "2000000");
    assert_eq!(write["reservedAfter"]["minor"], "11000000");
    assert_eq!(write["orderState"], "draft");
    assert_eq!(write["paymentState"], "unconfirmed");
    assert_eq!(write["effects"], 1);

    // Revocation p7 -> p8 hides receipt and financial details even for known attemptKey.
    assert_eq!(revoked["policyEpoch"], 8);
    assert_eq!(revoked["attemptKey"], write["attemptKey"]);
    assert!(revoked["receiptId"].is_null());
    assert!(revoked.get("reservedAfter").is_none());
    assert!(revoked.get("over").is_none());
    assert_eq!(revoked["effects"], 0);
    assert_eq!(revoked["problem"]["status"], 403);
    Ok(())
}

#[test]
fn z137_z143_z147_z152_z155_invariants_hold() -> TestResult {
    let examples: Value = serde_json::from_str(EXAMPLES_JSON)?;
    let sc = examples["scenarios"]
        .as_array()
        .ok_or("missing scenarios")?;

    // Z137: AI blocked, human unknown_outcome closes cancel & retry, late reject has 0 debits.
    let z137 = &sc[1];
    assert_eq!(z137["aiAttempt"]["result"], "rejected_no_effect");
    assert_eq!(z137["aiAttempt"]["effects"], 0);
    assert_eq!(z137["unknownDuringLoss"]["result"], "unknown_outcome");
    assert_eq!(z137["unknownDuringLoss"]["cancelAllowed"], false);
    assert_eq!(z137["unknownDuringLoss"]["retryAllowed"], false);
    assert_eq!(z137["finalExternalReject"]["result"], "external_rejected");
    assert_eq!(z137["finalExternalReject"]["paymentState"], "rejected");

    // Z143: partial scope suppresses total & invalidates cursor; empty != forbidden.
    let z143 = &sc[2];
    assert_eq!(z143["partialScope"]["scope"]["complete"], false);
    assert!(z143["partialScope"]["scope"]["total"].is_null());
    assert_eq!(z143["partialScope"]["scope"]["cursorValid"], false);
    assert_eq!(z143["partialScope"]["scope"]["reason"], "scope_changed");
    assert_eq!(
        z143["confirmedEmpty"]["scope"]["emptyKind"],
        "confirmed_empty"
    );
    assert_eq!(z143["confirmedEmpty"]["scope"]["complete"], true);
    assert_wire_money(&z143["confirmedEmpty"]["scope"]["total"], "empty.total")?;
    assert_eq!(z143["forbiddenGroup"]["scope"]["emptyKind"], "forbidden");
    assert_eq!(z143["forbiddenGroup"]["problem"]["status"], 403);

    // Z147: batch preserves accepted item, stops after revoke, rejects tampered body.
    let z147 = &sc[3];
    let items = z147["batch"]["batch"]["items"].as_array().ok_or("items")?;
    assert_eq!(items.len(), 3);
    assert_eq!(items[0]["result"], "accepted");
    assert_eq!(items[0]["effects"], 1);
    assert_eq!(items[1]["result"], "stopped_permission_revoked");
    assert_eq!(items[1]["effects"], 0);
    assert_eq!(items[2]["result"], "rejected_payload_mismatch");
    assert_eq!(items[2]["effects"], 0);
    assert_eq!(z147["tamperedRetryProblem"]["status"], 409);

    // Z152: browser without signer exposes draftPath & 0 effects; supported install recovers receipt after expiry.
    let z152 = &sc[4];
    assert_eq!(
        z152["browserWithoutSigner"]["result"],
        "restricted_no_signer"
    );
    assert_eq!(
        z152["browserWithoutSigner"]["signer"]["capabilityPresent"],
        false
    );
    assert_eq!(z152["browserWithoutSigner"]["effects"], 0);
    assert_eq!(
        z152["supportedInstallReceiptRead"]["result"],
        "signed_verified"
    );
    assert_eq!(
        z152["supportedInstallReceiptRead"]["signer"]["selectedCertIndex"],
        1
    );
    assert_eq!(
        z152["supportedInstallReceiptRead"]["signer"]["receiptVerified"],
        true
    );
    assert_eq!(
        z152["supportedInstallReceiptRead"]["signer"]["challengeExpired"],
        true
    );

    // Z155: compatibility matrix blocks old/incompatible writes while preserving compatible reads.
    let pairs = sc[5]["pairs"].as_array().ok_or("pairs")?;
    assert_eq!(pairs.len(), 4);
    assert_eq!(pairs[0]["compatibility"]["writeAllowed"], false);
    assert_eq!(pairs[0]["compatibility"]["readAllowed"], true);
    assert_eq!(pairs[1]["compatibility"]["writeAllowed"], false);
    assert_eq!(pairs[1]["compatibility"]["readAllowed"], true);
    assert_eq!(pairs[2]["compatibility"]["writeAllowed"], true);
    assert_eq!(pairs[2]["compatibility"]["readAllowed"], true);
    assert_eq!(pairs[3]["compatibility"]["writeAllowed"], false);
    assert_eq!(pairs[3]["compatibility"]["readAllowed"], false);
    assert_eq!(pairs[3]["problem"]["status"], 426);
    Ok(())
}
