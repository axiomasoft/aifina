//! Dated fiscal evidence and the independent host and localization decisions.
#![forbid(unsafe_code)]
#[path = "../src/adapters/catering/fixtures.rs"]
pub mod fixtures;
#[path = "catering_calendar/valuation_transition.rs"]
mod valuation_transition;
use aifina_bridges::shift_close::project;
use aifina_core::{
    CurrencyCode, Money, OrgTimeZone, WireMoney, canonicalize_jcs_bytes, canonicalize_jcs_string,
};
use aifina_pack_ru_pack_builder::release_candidate::{prepare_catering_region, prepare_release};
use aifina_pack_ru_wasm::{
    LocalizationBatchRequest, catering::eligibility as guest, evaluate_localization_batch,
};
use aifina_store_sqlite::engines::catering::{eligibility as host, posting::*};
use ed25519_dalek::Signer;
use fixtures::*;
use serde_json::{Value, json};
use std::path::Path;
const RUB: CurrencyCode = CurrencyCode::RUB;
const REGION: &str = "RU-30";
fn money(n: i64) -> WireMoney {
    WireMoney::new(n, RUB)
}

#[test]
fn prior_year_refunds_corrected_wages_and_crossings() -> Result<(), Error> {
    let base = prepare_release("2026.10.0", vec![])?;
    let (manifest, data) = base.parse()?;
    let region = prepare_catering_region(
        &manifest,
        REGION,
        2025,
        Money::new(6000000, RUB)?,
        "fixture",
    )?;
    let signer = aifina_testkit::license::test_signing_key();
    let digest = |raw: &[u8]| -> Result<String, Error> {
        let signature = signer.sign(raw);
        signer.verifying_key().verify_strict(raw, &signature)?;
        assert!(
            ed25519_dalek::SigningKey::from_bytes(&[19; 32])
                .verifying_key()
                .verify_strict(raw, &signature)
                .is_err()
        );
        Ok(aifina_core::jcs_sha256_hex(&serde_json::from_slice::<
            Value,
        >(raw)?)?)
    };
    let base_digest = digest(&base.manifest)?;
    let region_digest = digest(&region.manifest)?;
    let m = serde_json::from_slice(&region.manifest)?;
    let data=region.compose(&m,data,serde_json::from_value(json!({"install_id":"tax_00000000000000000000000001","digest":base_digest,"component_digest":null}))?)?;
    let date = "2026-12-31".parse()?;
    let org: aifina_core::OrgId = ORG.parse()?;
    for wrong in ["", "RU-31"] {
        assert!(host::Policy::resolve(&m, &data, &region_digest, date, wrong).is_none());
    }
    let p = host::Policy::resolve(&m, &data, &region_digest, date, REGION).ok_or("policy")?;
    let limits = guest::Policy {
        base_digest,
        region_digest,
        year: 2026,
        region: REGION.into(),
        income_limit_minor: 300000000000,
        minimum_share_nano: 700000000,
        usn_limit_minor: 2000000000,
        wage_limit_minor: 6000000,
    };
    for i in 0..502_i64 {
        // At the income limit a one-minor decrease rounds back to 70%. At
        // 1e9 minor the same decrease is one whole nano and fails.
        let small = i % 2 == 0;
        let income = if i >= 500 {
            500 - i
        } else if small {
            1000000000
        } else {
            300000000000 + i / 2 % 3 - 1
        };
        let refund = i % 19;
        let mix = i / 6 % 3 - 1;
        let gross = if small { 700000000 } else { 210000000000 } + mix + refund;
        let wage = 6000000 + i / 18 % 3 - 1;
        let turnover = 300000000000 + i / 54 % 3 - 1;
        let usn = 2000000000 + i / 162 % 3 - 1;
        let missing = i % 29 == 0;
        let at = if i % 5 == 0 {
            "2026-12-30"
        } else {
            "2026-06-30"
        };
        let sources = [
            "annual".to_string(),
            if missing {
                String::new()
            } else {
                format!("correction-{i}")
            },
        ];
        let mut h = host::AnnualEvidence {
            org: org.clone(),
            year: 2025,
            region: REGION.into(),
            income: money(income),
            own_net: money(gross - refund),
            wage: money(wage),
            sources: sources.clone(),
        };
        let g = guest::AnnualEvidence {
            org_id: ORG.into(),
            year: 2025,
            region: REGION.into(),
            income_minor: income,
            own_net_minor: gross - refund,
            wage_minor: wage,
            sources,
        };
        if i == 500 {
            assert_eq!(
                host::decide(&org, date, None, Some(&h), None)?.digests,
                None
            );
            assert_eq!(
                guest::decide(ORG, "2026-12-31", None, Some(&g), None)
                    .map_err(|e| format!("{e:?}"))?
                    .eligible,
                None
            );
            h.income = WireMoney::new(0, CurrencyCode::EUR);
            let error = host::decide(&org, date, Some(&p), Some(&h), None)
                .err()
                .ok_or("currency mismatch")?;
            assert_eq!(
                (error.status, error.code.as_str()),
                (422, "aifina.tax.invalid_pack_data")
            );
            h.income = money(income);
        }
        let hd = host::decide(
            &org,
            date,
            Some(&p),
            Some(&h),
            Some(&host::Turnover {
                income: money(turnover),
                usn_crossing: Some((at.parse()?, money(usn))),
            }),
        )?;
        let gd = guest::decide(
            ORG,
            "2026-12-31",
            Some(&limits),
            Some(&g),
            Some(&guest::Turnover {
                income_minor: turnover,
                usn_crossing: Some((at.into(), usn)),
            }),
        )
        .map_err(|e| format!("{e:?}"))?;
        let ok = (!missing && income > 0)
            .then_some(income <= 300000000000 && (!small || mix >= 0) && wage >= 6000000);
        let through = (ok == Some(true)).then_some("2026-12-31");
        let forecast = (through.is_some() && turnover > 300000000000).then_some("2027-01-01");
        let switch = (ok == Some(false) && usn > 2000000000).then_some(if i % 5 == 0 {
            "2027-01-01"
        } else {
            "2026-07-01"
        });
        let expected = (ok, through, forecast, switch);
        assert_eq!(
            (
                gd.eligible,
                gd.valid_through.as_deref(),
                gd.forecast.as_deref(),
                gd.switch_on.as_deref()
            ),
            expected,
            "guest {i}"
        );
        let fmt = |d: Option<aifina_core::BusinessDate>| d.map(|v| v.to_string());
        assert_eq!(
            (
                hd.eligible,
                fmt(hd.valid_through).as_deref(),
                fmt(hd.forecast).as_deref(),
                fmt(hd.switch).as_deref()
            ),
            expected,
            "host {i}"
        );
        for digests in [hd.digests, gd.digests] {
            let [b, r] = digests.ok_or("provenance")?;
            assert_eq!((&b, &r), (&limits.base_digest, &limits.region_digest));
        }
    }
    let books = Books::from_pack(&data, date).ok_or("book roles")?;
    let rub = |n| Money::new(n, RUB);
    for (employee, account) in [(true, "73.02"), (false, "91.02")] {
        let sheet = Inventory {
            surplus: rub(80000)?,
            shortage: rub(110000)?,
            surplus_group: Some(("2026-06", "chef", "fruit")),
            shortage_group: Some(("2026-06", "chef", "fruit")),
            norm: "documented_allowance",
            norm_basis: rub(25000)?,
            employee_liable: employee,
        };
        let rows = books.inventory(Some(&sheet))?.ok_or("inventory")?;
        assert_eq!(
            rows.iter()
                .map(|e| (e.accounts, e.amounts))
                .collect::<Vec<_>>(),
            [
                (["10.01", "10.01"], [80000, 0]),
                (["10.01", "91.01"], [0, 80000]),
                (["94", "10.01"], [30000, 110000]),
                (["20.01", "94"], [25000, 25000]),
                ([account, "94"], [5000, 0])
            ]
        );
    }
    Ok(())
}

#[test]
fn local_midnight_receipts() -> Result<(), Error> {
    let zone = OrgTimeZone::parse("Europe/Moscow")?;
    for i in 0..500 {
        let (before, after) = [
            ("2026-06-14", "2026-06-15"),
            ("2026-05-31", "2026-06-01"),
            ("2026-06-30", "2026-07-01"),
            ("2026-12-31", "2027-01-01"),
        ][i % 4];
        let opening = format!("{before}T20:59:59Z");
        let closing = format!("{before}T21:00:00Z");
        let row = |scale: usize| json!({"salesCateringOwnMinor":((150+i)*scale).to_string(),"salesRetailResaleMinor":"0","tenders":{"cashMinor":((50+i)*scale).to_string(),"cardAcquiringMinor":(40*scale).to_string(),"sbpMinor":(30*scale).to_string()},"ffd12Settlements":{"prepaymentOffset1215Minor":(20*scale).to_string(),"creditTransfer1216Minor":(10*scale).to_string()},"refunds":[],"slips":[]});
        let mut v = shift();
        v.as_object_mut()
            .ok_or("shift")?
            .extend(row(2).as_object().ok_or("total")?.to_owned());
        v["closedAt"] = json!(closing);
        v["economicDate"] = json!(after);
        let mut lines = [row(1), row(1)];
        for (j, ts) in [&opening, &closing].iter().enumerate() {
            lines[j]["timestamp"] = json!(ts);
            lines[j]["receiptUlid"] = json!(format!("ext_{j:026}"));
        }
        v["receipts"] = json!(lines);
        let read = |v: &Value| -> Result<_, Error> {
            Ok(project(
                &canonicalize_jcs_bytes(v)?,
                opening.parse()?,
                &zone,
                RUB,
            )?)
        };
        let result = read(&v)?;
        assert_eq!(result.parts.len(), 2);
        for day in [before, after] {
            let [r] = result.parts[&day.parse()?].as_slice() else {
                return Err("receipt count".into());
            };
            assert_eq!(
                (r.sales, r.net, r.settlements),
                ([150 + i as i64, 0, 0], [50 + i as i64, 40, 30], [20, 10])
            );
        }
        v["economicDate"] = json!(before);
        let err = read(&v).err().ok_or("wrong register day accepted")?;
        let p = err
            .downcast_ref::<aifina_core::ProblemDetails>()
            .ok_or("fiscal error")?;
        assert_eq!(
            (p.status, p.code.as_str()),
            (422, "aifina.validation.invalid_payload")
        );
    }
    Ok(())
}

#[test]
fn acquiring_calendar() -> Result<(), Error> {
    let rules: Vec<Value> =
        serde_json::from_str(include_str!("../../../packs/ru/atcp/rules/rules.json"))?;
    let mut policy = rules
        .into_iter()
        .find(|r| r["entry_kind"] == "TAX_INPUT" && r["gl_role"] == "vat_input_goods")
        .ok_or("input")?;
    let run = |facts: &Value, rule: &Value| -> Result<Value, Error> {
        let r = evaluate_localization_batch(&LocalizationBatchRequest {
            operation_code: "ru.bank.acquiring_5703.settle".into(),
            effective_date: "2026-06-15".into(),
            policy_snapshot_json: canonicalize_jcs_string(rule)?,
            batch_facts_jcs: canonicalize_jcs_string(facts)?,
        })
        .map_err(|e| format!("{e:?}"))?;
        assert_eq!(r.items.len(), 1);
        Ok(serde_json::from_str(&r.items[0].result_jcs)?)
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tools/statutory_harness/vectors/09_acquiring_57_03_vat22_sbp");
    for i in 0..18 {
        let id = format!("ACQUIRING-SETTLE-{i:03}");
        let v: Value = serde_json::from_slice(&std::fs::read(root.join(format!("{id}.json")))?)?;
        assert_eq!(v["id"], id);
        let actual = run(&v["commands"][0]["facts"], &policy)?;
        for key in ["bank_receipt", "input_vat", "kudir_income"] {
            assert_eq!(actual[key], v["expected_registers"][key], "{id} {key}");
        }
    }
    let taxable = run(
        &json!({"gross":money(20000000),"method":"CARD","fee_exclusive":money(300000),"refund":money(50000)}),
        &policy,
    )?;
    for (field, n) in [
        ("input_vat", 66000),
        ("expense", 300000),
        ("bank_receipt", 19634000),
        ("refund_storno", -50000),
        ("kudir_income", 19950000),
    ] {
        assert_eq!(taxable[field], json!(money(n)));
    }
    let id = "pay_01J00000000000000000000011";
    let card = json!({"method":"BUSINESS_CARD","paymentId":id,"gross":money(50000)});
    assert_eq!(run(&card, &json!({}))?["expense"], json!(money(0)));
    let proof = json!({"documentKind":"UPD_503","approved":true,"accepted":true,"receiptValidated":false,"gross":money(50000),"recognizedOn":"2026-04-13","paymentId":id});
    assert_eq!(run(&card, &proof)?["expense"], json!(money(0)));
    let mut proof = proof;
    proof["recognizedOn"] = json!("2026-06-15");
    let approved = run(&card, &proof)?;
    assert_eq!(approved["expense"], json!(money(50000)));
    assert_eq!(approved["kudir_income"], json!(money(0)));
    policy["deduction_mode"] = json!("NO_CREDIT");
    let result = run(
        &json!({"gross":money(20000000),"method":"CARD","fee_exclusive":money(300000)}),
        &policy,
    )?;
    for (key, n) in [
        ("expense", 366000),
        ("input_vat", 0),
        ("bank_receipt", 19634000),
        ("kudir_income", 20000000),
    ] {
        assert_eq!(result[key], json!(money(n)));
    }
    Ok(())
}

#[test]
fn retained_payout_and_negative_carry() -> Result<(), Error> {
    use aifina_treasury::acquiring::{AcquiringError, reconciliation_engine::payout};
    for (gross, fee, adjustments, expected) in [
        (
            20000000,
            366000,
            [50000, 0, 0, 1000000, 0, 0, 0],
            (18584000, 0),
        ),
        (0, 0, [0, 0, 0, 0, 1000000, 0, 0], (1000000, 0)),
        (3000, 100, [4000, 0, 0, 0, 0, 0, 0], (0, -1100)),
        (5000, 100, [0, 0, 0, 0, 0, -1100, 0], (3800, 0)),
    ] {
        assert_eq!(payout(gross, fee, adjustments)?, expected);
    }
    assert!(matches!(
        payout(0, 0, [0, 0, 0, -1, 0, 0, 0]),
        Err(AcquiringError::InvalidSlip)
    ));
    Ok(())
}
