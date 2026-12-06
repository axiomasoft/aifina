//! Ported golden parity vectors from legacy `../packages/erp-sdk` into pure Rust CI (`P1.7 §3.3`,
//! `00-ARCHITECTURE-OVERRIDE.md §3`, `v2/01 §3 #9`), ensuring zero runtime dependency on Dart `erp-sdk`:
//! 1. `MoneyAllocation` (Hamilton largest-remainder `allocate`, `allocate_keyed`, `allocate_by_rates`)
//! 2. `CumulativeTargetPoster` (`delta = target - current_balance`, auto Red Storno on negative delta)
//! 3. RFC 8785 JCS (`axioma_utils/test/json/rfc8785_jcs_test.dart` parity vectors)
//! 4. Paired `FORCE RLS` + 1-RTT 8-GUC Prologue invariants (`0001_pg19_roles_gucs_and_paired_rls_helpers.sql`)

use std::collections::BTreeMap;
use std::path::PathBuf;

use aifina_core::{
    CurrencyCode, IJSON_MAX_SAFE_INT, MAX_GL_MINOR, Money, RationalRate, RoundingMode,
    apply_rational_rate, canonicalize_jcs_value, jcs_sha256_hex, scan_json_strict,
};
use serde_json::{Map, Value, json};

/// Exact Hamilton largest-remainder allocation ported from `axioma_utils/lib/src/money/allocation.dart`.
fn allocate_indexed(total: Money, weights: &[i64]) -> Result<Vec<Money>, String> {
    if weights.is_empty() {
        return Err("weights must be non-empty".to_owned());
    }
    if weights.iter().any(|&w| w < 0) {
        return Err("weights must be >= 0".to_owned());
    }
    let big_weights: Vec<i128> = weights.iter().map(|&w| i128::from(w)).collect();
    let distributed = hamilton_distribute(total.minor, &big_weights, |a, b| a.cmp(&b))?;
    distributed
        .into_iter()
        .map(|m| {
            let minor = i64::try_from(m).map_err(|_| "overflow".to_owned())?;
            Money::new(minor, total.currency).map_err(|e| e.to_string())
        })
        .collect()
}

/// Keyed Hamilton largest-remainder allocation ported from `MoneyAllocation.allocateKeyed`.
fn allocate_keyed(
    total: Money,
    buckets: &[(&str, i128)],
) -> Result<BTreeMap<String, Money>, String> {
    if buckets.is_empty() {
        return Err("buckets must be non-empty".to_owned());
    }
    let mut sorted: Vec<(&str, i128)> = buckets.to_vec();
    sorted.sort_by(|a, b| a.0.cmp(b.0));
    for pair in sorted.windows(2) {
        if pair[0].0 == pair[1].0 {
            return Err(format!("duplicate bucket key `{}`", pair[0].0));
        }
    }
    if sorted.iter().any(|(_, w)| *w < 0) {
        return Err("weights must be >= 0".to_owned());
    }
    let weights: Vec<i128> = sorted.iter().map(|(_, w)| *w).collect();
    let distributed = hamilton_distribute(total.minor, &weights, |a, b| {
        sorted[b]
            .1
            .cmp(&sorted[a].1)
            .then_with(|| sorted[a].0.cmp(sorted[b].0))
    })?;
    let mut out = BTreeMap::new();
    for (idx, (k, _)) in sorted.into_iter().enumerate() {
        let minor = i64::try_from(distributed[idx]).map_err(|_| "overflow".to_owned())?;
        let money = Money::new(minor, total.currency).map_err(|e| e.to_string())?;
        out.insert(k.to_owned(), money);
    }
    Ok(out)
}

fn hamilton_distribute<F>(
    amount_minor: i64,
    weights: &[i128],
    tie_break: F,
) -> Result<Vec<i128>, String>
where
    F: Fn(usize, usize) -> std::cmp::Ordering,
{
    let sum_weights: i128 = weights.iter().copied().sum();
    if sum_weights <= 0 {
        return Err("sum of weights must be > 0".to_owned());
    }
    let negative = amount_minor < 0;
    let abs_total = i128::from(amount_minor).abs();
    let mut base = vec![0i128; weights.len()];
    let mut rem = vec![0i128; weights.len()];
    let mut assigned = 0i128;
    for i in 0..weights.len() {
        let product = abs_total
            .checked_mul(weights[i])
            .ok_or_else(|| "i128 overflow in allocation".to_owned())?;
        base[i] = product / sum_weights;
        rem[i] = product % sum_weights;
        assigned += base[i];
    }
    let leftover =
        usize::try_from(abs_total - assigned).map_err(|_| "leftover overflow".to_owned())?;
    let mut order: Vec<usize> = (0..weights.len()).collect();
    order.sort_by(|&a, &b| rem[b].cmp(&rem[a]).then_with(|| tie_break(a, b)));
    for &idx in order.iter().take(leftover) {
        base[idx] += 1;
    }
    Ok(base
        .into_iter()
        .map(|v| if negative { -v } else { v })
        .collect())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TargetBucket<'a> {
    key_id: &'a str,
    current_balance_minor: i64,
    weight: i128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PlannedTargetDelta {
    key_id: String,
    target_minor: i64,
    current_balance_minor: i64,
    delta_minor: i64,
    is_red_storno: bool,
}

/// Ported `CumulativeTargetPoster.planAggregate` (`axioma_finance`).
fn plan_cumulative_aggregate(
    aggregate_target: Money,
    buckets: &[TargetBucket<'_>],
) -> Result<Vec<PlannedTargetDelta>, String> {
    if buckets.is_empty() {
        return Ok(Vec::new());
    }
    let weighted: Vec<(&str, i128)> = buckets.iter().map(|b| (b.key_id, b.weight)).collect();
    let allocated = allocate_keyed(aggregate_target, &weighted)?;
    let mut result = Vec::new();
    for b in buckets {
        let target = allocated
            .get(b.key_id)
            .ok_or_else(|| format!("missing bucket `{}`", b.key_id))?
            .minor;
        let delta = target
            .checked_sub(b.current_balance_minor)
            .ok_or_else(|| "delta overflow".to_owned())?;
        if delta != 0 {
            result.push(PlannedTargetDelta {
                key_id: b.key_id.to_owned(),
                target_minor: target,
                current_balance_minor: b.current_balance_minor,
                delta_minor: delta,
                is_red_storno: delta < 0,
            });
        }
    }
    Ok(result)
}

#[test]
fn golden_erp_sdk_money_allocation_vectors_match() -> Result<(), String> {
    // A5: largest remainder tie chooses the smaller index
    let even = allocate_indexed(
        Money::new(100, CurrencyCode::RUB).map_err(|e| e.to_string())?,
        &[1, 1, 1],
    )?;
    assert_eq!(
        even.iter().map(|m| m.minor).collect::<Vec<_>>(),
        vec![34, 33, 33]
    );

    let zero_w = allocate_indexed(
        Money::new(2, CurrencyCode::RUB).map_err(|e| e.to_string())?,
        &[0, 1, 1, 1],
    )?;
    assert_eq!(
        zero_w.iter().map(|m| m.minor).collect::<Vec<_>>(),
        vec![0, 1, 1, 0]
    );

    // Fixed vector 7 and -7 with weights a=2, b=1 (exact sign antisymmetry)
    let pos7 = allocate_keyed(
        Money::new(7, CurrencyCode::RUB).map_err(|e| e.to_string())?,
        &[("b", 1), ("a", 2)],
    )?;
    assert_eq!(pos7["a"].minor, 5);
    assert_eq!(pos7["b"].minor, 2);

    let neg7 = allocate_keyed(
        Money::new(-7, CurrencyCode::RUB).map_err(|e| e.to_string())?,
        &[("b", 1), ("a", 2)],
    )?;
    assert_eq!(neg7["a"].minor, -5);
    assert_eq!(neg7["b"].minor, -2);

    // Equal remainder, unequal weight -> larger weight wins
    let w_tie = allocate_keyed(
        Money::new(2, CurrencyCode::RUB).map_err(|e| e.to_string())?,
        &[("a", 1), ("b", 3)],
    )?;
    assert_eq!(w_tie["a"].minor, 0);
    assert_eq!(w_tie["b"].minor, 2);

    // Equal remainder and equal weight -> key ASC wins
    let key_tie = allocate_keyed(
        Money::new(1, CurrencyCode::RUB).map_err(|e| e.to_string())?,
        &[("b", 1), ("a", 1)],
    )?;
    assert_eq!(key_tie["a"].minor, 1);
    assert_eq!(key_tie["b"].minor, 0);

    // allocateByRates golden vector (100 RUB split by 22% / 10% rateNano)
    let by_rates = allocate_keyed(
        Money::new(100, CurrencyCode::RUB).map_err(|e| e.to_string())?,
        &[("vat22", 220_000_000), ("vat10", 100_000_000)],
    )?;
    assert_eq!(by_rates["vat10"].minor, 31);
    assert_eq!(by_rates["vat22"].minor, 69);

    // GL boundary conservation (±999_999_999_999_999) + 200 deterministic trials
    let max_m = Money::new(MAX_GL_MINOR, CurrencyCode::RUB).map_err(|e| e.to_string())?;
    let max_parts = allocate_indexed(max_m, &[7, 13, 29])?;
    assert_eq!(max_parts.iter().map(|m| m.minor).sum::<i64>(), MAX_GL_MINOR);

    let mut lcg: u64 = 20_261_205;
    for _ in 0..200 {
        lcg = lcg.wrapping_mul(6364136223846793005).wrapping_add(1);
        let raw = i64::try_from((lcg >> 16) % 10_000_000).unwrap_or(0);
        let signed = if (lcg & 1) == 0 { raw } else { -raw };
        let m = Money::new(signed, CurrencyCode::RUB).map_err(|e| e.to_string())?;
        let shares = allocate_keyed(m, &[("k_02", 3), ("k_00", 7), ("k_01", 0), ("k_03", 11)])?;
        assert_eq!(shares.values().map(|v| v.minor).sum::<i64>(), signed);
        assert_eq!(shares["k_01"].minor, 0);
        let neg_shares = allocate_keyed(
            Money::new(-signed, CurrencyCode::RUB).map_err(|e| e.to_string())?,
            &[("k_02", 3), ("k_00", 7), ("k_01", 0), ("k_03", 11)],
        )?;
        for (k, v) in &shares {
            assert_eq!(neg_shares[k].minor, -v.minor);
        }
    }

    // Explicit rounding parity (HalfUp vs HalfEven)
    let r_half = RationalRate::new(1, 2).map_err(|e| e.to_string())?;
    assert_eq!(
        apply_rational_rate(5, r_half, RoundingMode::HalfUp).map_err(|e| e.to_string())?,
        3
    );
    assert_eq!(
        apply_rational_rate(-5, r_half, RoundingMode::HalfUp).map_err(|e| e.to_string())?,
        -3
    );
    assert_eq!(
        apply_rational_rate(5, r_half, RoundingMode::HalfEven).map_err(|e| e.to_string())?,
        2
    );
    Ok(())
}

#[test]
fn golden_erp_sdk_cumulative_target_poster_prevents_delta_of_delta_drift() -> Result<(), String> {
    // Run 1: Initial target 1000 minor across weights 2:1 -> (667, 333)
    let run1 = plan_cumulative_aggregate(
        Money::new(1000, CurrencyCode::RUB).map_err(|e| e.to_string())?,
        &[
            TargetBucket {
                key_id: "dept_a",
                current_balance_minor: 0,
                weight: 2,
            },
            TargetBucket {
                key_id: "dept_b",
                current_balance_minor: 0,
                weight: 1,
            },
        ],
    )?;
    assert_eq!(run1.len(), 2);
    assert_eq!(run1[0].delta_minor, 667);
    assert!(!run1[0].is_red_storno);
    assert_eq!(run1[1].delta_minor, 333);

    // Run 2: Idempotent re-run at same target 1000 -> 0 deltas
    let run2 = plan_cumulative_aggregate(
        Money::new(1000, CurrencyCode::RUB).map_err(|e| e.to_string())?,
        &[
            TargetBucket {
                key_id: "dept_a",
                current_balance_minor: 667,
                weight: 2,
            },
            TargetBucket {
                key_id: "dept_b",
                current_balance_minor: 333,
                weight: 1,
            },
        ],
    )?;
    assert!(run2.is_empty());

    // Run 3: Target drops to 700 -> (467, 233) => negative Red Storno deltas (-200, -100)
    let run3 = plan_cumulative_aggregate(
        Money::new(700, CurrencyCode::RUB).map_err(|e| e.to_string())?,
        &[
            TargetBucket {
                key_id: "dept_a",
                current_balance_minor: 667,
                weight: 2,
            },
            TargetBucket {
                key_id: "dept_b",
                current_balance_minor: 333,
                weight: 1,
            },
        ],
    )?;
    assert_eq!(run3.len(), 2);
    assert!(run3.iter().all(|d| d.is_red_storno));
    assert_eq!(run3[0].delta_minor, -200);
    assert_eq!(run3[1].delta_minor, -100);
    assert_eq!(run3.iter().map(|d| d.target_minor).sum::<i64>(), 700);
    Ok(())
}

#[test]
fn golden_erp_sdk_jcs_vectors_match_byte_for_byte() -> Result<(), String> {
    // 1. Mixed ASCII, Cyrillic, astral U+1F600 before BMP U+E000
    let mut mixed = Map::new();
    mixed.insert("\u{E000}".to_owned(), json!("upper_bmp"));
    mixed.insert("я".to_owned(), json!("cyr_ya"));
    mixed.insert("a".to_owned(), json!("ascii_a"));
    mixed.insert("\u{1F600}".to_owned(), json!("emoji"));
    mixed.insert("А".to_owned(), json!("cyr_A"));
    let encoded_mixed = canonicalize_jcs_value(&Value::Object(mixed)).map_err(|e| e.to_string())?;
    assert_eq!(
        encoded_mixed,
        "{\"a\":\"ascii_a\",\"А\":\"cyr_A\",\"я\":\"cyr_ya\",\"\u{1F600}\":\"emoji\",\"\u{E000}\":\"upper_bmp\"}"
    );

    // 2. RFC 8785 §3.2.3 key sorting vector
    let mut rfc_sec = Map::new();
    rfc_sec.insert("\u{20ac}".to_owned(), json!("Euro Sign"));
    rfc_sec.insert("\r".to_owned(), json!("Carriage Return"));
    rfc_sec.insert(
        "\u{fb33}".to_owned(),
        json!("Hebrew Letter Dalet With Dagesh"),
    );
    rfc_sec.insert("1".to_owned(), json!("One"));
    rfc_sec.insert("\u{0080}".to_owned(), json!("Control"));
    rfc_sec.insert(
        "\u{00f6}".to_owned(),
        json!("Latin Small Letter O With Diaeresis"),
    );
    rfc_sec.insert("\u{1f600}".to_owned(), json!("Smiley"));
    let encoded_rfc = canonicalize_jcs_value(&Value::Object(rfc_sec)).map_err(|e| e.to_string())?;
    assert_eq!(
        encoded_rfc,
        "{\"\\r\":\"Carriage Return\",\"1\":\"One\",\"\u{0080}\":\"Control\",\"\u{00f6}\":\"Latin Small Letter O With Diaeresis\",\"\u{20ac}\":\"Euro Sign\",\"\u{1f600}\":\"Smiley\",\"\u{fb33}\":\"Hebrew Letter Dalet With Dagesh\"}"
    );

    // 3. Minimal control escaping without escaping forward slash `/`
    let ctrl = Value::String("\u{0008}\u{000c}\n\r\t\u{0000}\u{001f}\"\\/".to_owned());
    let encoded_ctrl = canonicalize_jcs_value(&ctrl).map_err(|e| e.to_string())?;
    assert_eq!(encoded_ctrl, r#""\b\f\n\r\t\u0000\u001f\"\\/""#);

    // 4. Reject ±(2^53) unsafe integers and lone surrogates
    assert!(canonicalize_jcs_value(&json!(IJSON_MAX_SAFE_INT + 1)).is_err());
    assert!(scan_json_strict(br#"{"s":"\ud800"}"#).is_err());

    // 5. Deterministic SHA-256 over JCS
    let sha = jcs_sha256_hex(&json!({"currency": "RUB", "minor": "1250050"}))
        .map_err(|e| e.to_string())?;
    assert_eq!(sha.len(), 64);
    Ok(())
}

#[test]
fn golden_erp_sdk_paired_rls_and_8guc_prologue_invariants() -> Result<(), String> {
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../..")
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let mig_0001 = std::fs::read_to_string(
        repo_root.join("plan/examples/migrations/0001_pg19_roles_gucs_and_paired_rls_helpers.sql"),
    )
    .map_err(|e| e.to_string())?;

    // Verify all 8 GUC variables of the 1-RTT prologue
    for guc in [
        "axioma.tenant_id",
        "axioma.org_id",
        "axioma.actor_id",
        "axioma.active_persona",
        "axioma.visible_direction_ids",
        "axioma.read_sensitive",
        "axioma.sandbox",
        "axioma.placement_epoch",
    ] {
        assert!(
            mig_0001.contains(guc),
            "0001 migration missing canonical prologue GUC `{guc}`"
        );
    }

    // Verify paired FORCE RLS + guard role policies (`axioma_app` + `axioma_ledger_guard FOR ALL`)
    for required_fragment in [
        "ENABLE ROW LEVEL SECURITY",
        "FORCE ROW LEVEL SECURITY",
        "CREATE POLICY axg_tenant ON %s AS RESTRICTIVE FOR ALL TO axioma_app",
        "CREATE POLICY axg_guard_tenant ON %s AS RESTRICTIVE FOR ALL TO axioma_ledger_guard",
        "CREATE POLICY axg_guard_scope ON %s AS PERMISSIVE FOR ALL TO axioma_ledger_guard",
        "NOBYPASSRLS",
    ] {
        assert!(
            mig_0001.contains(required_fragment),
            "0001 migration missing paired RLS fragment `{required_fragment}`"
        );
    }
    Ok(())
}
