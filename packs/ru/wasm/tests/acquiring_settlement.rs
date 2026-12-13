//! Statutory registers through the same localization entry point as the guest.
#![forbid(unsafe_code)]
use aifina_core::canonicalize_jcs_string;
use aifina_pack_ru_wasm::{LocalizationBatchRequest, evaluate_localization_batch};
use proptest::{prelude::*, test_runner::RngSeed};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::Path;

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
fn policy() -> Test<String> {
    let bytes = include_bytes!("../../atcp/rules/rules.json");
    let manifest: Value = serde_json::from_slice(include_bytes!("../../atcp/manifest.jcs.json"))?;
    let item = manifest["files"]
        .as_array()
        .ok_or("files")?
        .iter()
        .find(|f| f["path"] == "rules/rules.json")
        .ok_or("rules")?;
    assert_eq!(item["sha256"], format!("{:x}", Sha256::digest(bytes)));
    let rules: Vec<Value> = serde_json::from_slice(bytes)?;
    let rule = rules
        .iter()
        .find(|r| r["entry_kind"] == "TAX_INPUT" && r["gl_role"] == "vat_input_goods")
        .ok_or("input rule")?;
    assert_eq!(rule["rounding_mode"], "HALF_UP");
    Ok(canonicalize_jcs_string(rule)?)
}
fn run(facts: &Value, rule: &str) -> Test<Value> {
    let out = evaluate_localization_batch(&LocalizationBatchRequest {
        operation_code: "ru.bank.acquiring_5703.settle".into(),
        effective_date: "2026-04-13".into(),
        policy_snapshot_json: rule.into(),
        batch_facts_jcs: canonicalize_jcs_string(facts)?,
    })
    .map_err(|e| format!("{e:?}"))?;
    assert_eq!(out.items.len(), 1);
    Ok(serde_json::from_str(&out.items[0].result_jcs)?)
}
fn money(n: i64) -> Value {
    json!({"minor":n.to_string(),"currency":"RUB"})
}
#[test]
fn statutory_acquiring_registers() -> Test {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../tools/statutory_harness/vectors/09_acquiring_57_03_vat22_sbp");
    let rule = policy()?;
    let mut cases = std::collections::BTreeSet::new();
    for i in 0..18 {
        let id = format!("ACQUIRING-SETTLE-{i:03}");
        let v: Value = serde_json::from_slice(&std::fs::read(dir.join(format!("{id}.json")))?)?;
        assert_eq!(v["id"], id);
        let [cmd] = v["commands"].as_array().ok_or("commands")?.as_slice() else {
            return Err("command count".into());
        };
        assert_eq!(cmd["op"], "acquiring.settle");
        assert!(cases.insert(canonicalize_jcs_string(cmd)?));
        let out = run(&cmd["facts"], &rule)?;
        let registers = v["expected_registers"].as_object().ok_or("registers")?;
        assert_eq!(registers.len(), 3);
        for (key, expected) in registers {
            assert_eq!(&out[key], expected, "{id} {key}");
        }
        if i == 3 {
            assert_eq!(out["kudir_income"], money(15_000_000));
            assert_eq!(out["bank_receipt"], money(14_817_000));
            assert_eq!(out["input_vat"], money(33_000));
        }
    }
    assert_eq!(cases.len(), 18);
    Ok(())
}

#[test]
fn charged_guest_requires_exact_signed_basis() -> Test {
    let rule = policy()?;
    let mut facts = json!({"currency":"RUB","grossMinor":"10000000","feeMinor":"183000","isSbp":false,"fee_exclusive":money(150000)});
    let out = run(&facts, &rule)?;
    assert_eq!(out["bank_receipt"], money(9_817_000));
    assert_eq!(out["input_vat"], money(33_000));
    facts["feeMinor"] = json!("183001");
    assert!(run(&facts, &rule).is_err());
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig {cases:1000,rng_seed:RngSeed::Fixed(0xB006),failure_persistence:None,..Default::default()})]
    #[test]
    fn cash_and_clearing_conserve_minor_units(shifts in prop::collection::vec((1_000_000_i64..50_000_000,1_i64..100_000,0_i64..800_000,0_i64..200_000,0_usize..4),1..7)) {
        let rule=policy().map_err(|e|TestCaseError::fail(e.to_string()))?;
        let (mut balance,mut income,mut expected)=(0,0,0);
        for (gross,base,refund,output,rail) in shifts {
            let facts=json!({"method":(["CARD","SBP","BNPL","SBP_PSP"][rail]),"gross":money(gross),"fee_exclusive":money(base),"refund":money(refund),"output_vat":money(output)});
            let out=run(&facts,&rule).map_err(|e|TestCaseError::fail(e.to_string()))?;
            let minor=|k:&str|out[k]["minor"].as_str().and_then(|s|s.parse::<i64>().ok()).ok_or_else(||TestCaseError::fail("missing money"));
            prop_assert_eq!(minor("expense")?,base);
            prop_assert_eq!(minor("refund_storno")?,-refund);
            let vat=if rail==1 {0}else{(base*22+50)/100};
            prop_assert_eq!(minor("input_vat")?,vat);
            prop_assert_eq!(minor("kudir_expense")?,if rail==2{0}else{base});
            let fee=base+vat;
            let paid=minor("bank_receipt")?-refund;
            balance+=gross-refund-paid-fee;
            income+=minor("kudir_income")?;
            expected+=gross-refund-output;
        }
        prop_assert_eq!(balance,0);
        prop_assert_eq!(income,expected);
    }
}

#[test]
fn no_credit_and_accountable_card_cash() -> Test {
    let mut rule: Value = serde_json::from_str(&policy()?)?;
    rule["deduction_mode"] = json!("NO_CREDIT");
    for method in ["CARD", "SBP_PSP", "BNPL"] {
        let v = run(
            &json!({"method":method,"gross":money(100000),"fee_exclusive":money(10000)}),
            &canonicalize_jcs_string(&rule)?,
        )?;
        assert_eq!(v["expense"], money(12200));
        assert_eq!(v["input_vat"], money(0));
        assert_eq!(v["bank_receipt"], money(87800));
    }
    let id = "pay_01J00000000000000000000011";
    let card = json!({"method":"BUSINESS_CARD","paymentId":id,"gross":money(50000)});
    assert_eq!(run(&card, "{}")?["expense"], money(0));
    for (kind, approved, receipt, expected) in [
        ("AO_1", false, true, 0),
        ("AO_1", true, false, 0),
        ("AO_1", true, true, 50000),
        ("UPD_503", true, false, 50000),
    ] {
        let proof = json!({"documentKind":kind,"approved":approved,"accepted":approved,"receiptValidated":receipt,"gross":money(50000),"recognizedOn":"2026-04-13","paymentId":id});
        let v = run(&card, &canonicalize_jcs_string(&proof)?)?;
        assert_eq!(v["expense"], money(expected));
        assert_eq!(v["credit"], "55.04");
        assert_eq!(v["debit"], "71.01");
        assert_eq!(v["kudir_income"], money(0));
    }
    Ok(())
}
