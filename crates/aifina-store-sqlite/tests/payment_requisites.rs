//! Signed account directory through the native pack, command adapter and sealed queue.
#![forbid(unsafe_code)]
#[expect(
    dead_code,
    reason = "Use the shared bank setup and edited ENP scenarios"
)]
#[path = "../../aifina-api/tests/support/bank_day.rs"]
mod bank_day;
#[path = "support/payment_catalog.rs"]
mod payment_catalog;
use aifina_core::*;
use aifina_pack_ru_wasm::bank::{
    order_58n_builder::PaymentHeader as GuestHeader, order_58n_loader::PaymentRules as Guest,
};
use aifina_store_sqlite::{
    adapters::tax,
    engines::bank::{
        budget_requisites::Instruction::{self, *},
        order_58n_builder::PaymentHeader,
        order_58n_loader::PaymentRules,
        payment_orders::CREATE,
    },
    local_authority_anchor::{AuthoritySealPayload, LocalAuthorityAnchor},
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
    treasury::SqliteBankStore,
};
use aifina_treasury::sync_worker::{BankWorkStore, Operation, Progress, Transition};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::{Arc, RwLock};
type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
const SFR: &str = "BUDGET_SFR_TRAUMA_6911";
const FSSP: &str = "FSSP_GARNISHMENT";
const OTHER: &str = "BUDGET_OTHER_UIN";
const UIN: &str = "10000000000000000001";
const LONG: &str = "2810000000000000000000000";
const DATE: &str = "2026-04-14";
const ID: &str = "pay_01J00000000000000000000041";

fn catalog() -> Test<Value> {
    let mut c: Value = serde_json::from_str(include_str!(
        "../../../packs/ru/atcp/catalogs/payment_58n_rules.json"
    ))?;
    let profile = |kind: &str, status: &str, kbk: &str| {
        json!({
        "kind":kind,"status":status,"kbk":kbk,"validFrom":DATE,"validTo":"2026-05-01",
        "account":"40702810200000000001","bic":"044525225","payerInn":"7707083893","payerKpp":"770501001",
        "municipality":"45382000","recipient":{"account":"03100643000000018600","bic":"017003983",
        "bank_account":"40102810445370000059","inn":"7707083893","kpp":"770601001","name":"Региональное управление"}})
    };
    c["profiles"] = json!([
        profile(SFR, "08", "79710212000061000160"),
        profile(OTHER, "01", "18810807141011000110"),
        profile(FSSP, "19", "32200000000000000150")
    ]);
    c["profiles"][0]["registration"] = json!("087123456789");
    Ok(c)
}
fn header() -> Test<PaymentHeader> {
    Ok(PaymentHeader {
        id: PaymentId::parse(ID)?,
        number: "41".into(),
        date: BusinessDate::parse(DATE)?,
        account: bank_day::ACCOUNT.into(),
        bic: "044525225".into(),
        amount: Money::new(1250050, CurrencyCode::RUB)?,
        vat_code: "NONE".into(),
        priority: 5,
    })
}
fn guest() -> GuestHeader {
    GuestHeader {
        order_id: ID.into(),
        number: "41".into(),
        date_iso: DATE.into(),
        account: bank_day::ACCOUNT.into(),
        bic: "044525225".into(),
        amount_minor: 1250050,
        currency: "RUB".into(),
        vat_code: "NONE".into(),
        priority_58n: 5,
    }
}
fn invalid(e: ProblemDetails) {
    assert_eq!(
        (e.status, e.code.as_str()),
        (422, "aifina.bank.payment_58n_invalid"),
        "{e}"
    );
}
fn pair(c: &Value) -> Test<(PaymentRules, Guest)> {
    let (_, archive) = payment_catalog::signed(c)?;
    Ok((
        PaymentRules::from_pack(&archive)?,
        Guest::from_catalog_jcs(std::str::from_utf8(&archive.files[payment_catalog::PATH])?)
            .map_err(|e| e.detail)?,
    ))
}

#[test]
fn signed_overrides_and_edited_requisites() -> Test {
    let (a, b) = pair(&catalog()?)?;
    for (req, kind, status, kpp, municipality, kbk, uin, purpose) in [
        (
            SocialFund,
            SFR,
            "08",
            "770501001",
            "45382000",
            "79710212000061000160",
            "0",
            "087123456789",
        ),
        (
            Other(UIN, "Пошлина"),
            OTHER,
            "01",
            "770501001",
            "45382000",
            "18810807141011000110",
            UIN,
            "Пошлина",
        ),
        (
            Garnishment(LONG, "3", 1205, "Выплата"),
            FSSP,
            "19",
            "770501001",
            "45382000",
            "32200000000000000150",
            LONG,
            "//ВЗС//12-05//Выплата",
        ),
        (
            ThirdParty("7707083893", "0", "Плательщик"),
            "BUDGET_THIRD_PARTY_ENP",
            "01",
            "0",
            "0",
            "18201061201010000510",
            "0",
            "7707083893//0//Плательщик // ЕНП",
        ),
    ] {
        let d = a.build_budget(header()?, req)?;
        let g = b.build_budget(guest(), req).map_err(|e| e.detail)?;
        let wire = serde_json::to_value(&d)?;
        for (field, got, want) in [
            ("kind", &g.kind, kind),
            ("101", &g.fields.status, status),
            ("102", &g.fields.payer_kpp, kpp),
            ("104", &g.fields.kbk, kbk),
            ("105", &g.fields.municipality, municipality),
            ("22", &g.fields.uin, uin),
            ("24", &g.fields.purpose, purpose),
            ("purpose", &g.purpose, purpose),
        ] {
            assert_eq!(wire[field], want);
            assert_eq!(got, want);
        }
        for field in ["106", "107", "108", "109"] {
            assert_eq!(wire[field], "0");
        }
        for (key, bad) in [
            ("101", "31"),
            ("102", "770501002"),
            ("105", "45382001"),
            ("103", "770801001"),
            ("22", ""),
            ("24", " "),
            ("106", "1"),
            ("payeeName", "Edited"),
            ("payerBic", "044525220"),
        ] {
            let mut edited = serde_json::to_value(&d)?;
            edited[key] = json!(bad);
            invalid(
                a.validate_budget(&serde_json::from_value(edited)?)
                    .expect_err(key),
            );
        }
    }
    invalid(
        PaymentRules::bundled()?
            .build_budget(header()?, SocialFund)
            .expect_err("missing directory"),
    );
    let mut ip = catalog()?;
    ip["profiles"][0]["payerInn"] = json!("500100732259");
    ip["profiles"][0]["payerKpp"] = json!("0");
    ip["profiles"][1]["primaryCourtOrderId"] = json!(ID);
    let (rules, guest_rules) = pair(&ip)?;
    assert_eq!(
        rules.build_budget(header()?, SocialFund)?.fields.payer_kpp,
        "0"
    );
    assert_eq!(
        guest_rules
            .build_budget(guest(), Other("0", "Иск"))
            .map_err(|e| e.detail)?
            .fields
            .uin,
        "0"
    );
    assert_eq!(
        rules.build_budget(header()?, Other("0", "Иск"))?.fields.uin,
        "0"
    );
    invalid(
        rules
            .build_budget(
                PaymentHeader {
                    id: PaymentId::from_parts(1, 0, 9),
                    ..header()?
                },
                Other("0", "Иск"),
            )
            .expect_err("wrong primary claim"),
    );
    for (field, value) in [
        ("validTo", "2026-04-15"),
        ("kbk", "18201061201010000510"),
        ("account", "40702810200000000014"),
    ] {
        let mut c = catalog()?;
        c["profiles"][0][field] = json!(value);
        let (r, g) = pair(&c)?;
        let mut h = header()?;
        h.date = BusinessDate::parse("2026-04-15")?;
        invalid(r.build_budget(h, SocialFund).expect_err(field));
        assert_eq!(
            g.build_budget(
                GuestHeader {
                    date_iso: "2026-04-15".into(),
                    ..guest()
                },
                SocialFund
            )
            .expect_err(field)
            .code,
            "aifina.tax.invalid_input"
        );
    }
    for (i, key, value) in [
        (0, "payerKpp", "0"),
        (0, "municipality", "00000000"),
        (0, "registration", ""),
        (1, "status", "31"),
        (0, "kbk", "7971021200006100016１"),
    ] {
        let mut c = catalog()?;
        c["profiles"][i][key] = json!(value);
        let raw = canonicalize_jcs_string(&c)?;
        invalid(
            PaymentRules::from_catalog(raw.as_bytes())
                .err()
                .ok_or("invalid evidence accepted")?,
        );
        assert_eq!(
            Guest::from_catalog_jcs(&raw).expect_err(key).code,
            "aifina.tax.invalid_input"
        );
    }
    Ok(())
}

#[test]
fn prefix_amount_and_unicode_limits() -> Test {
    let (a, b) = pair(&catalog()?)?;
    let rejected = |req: Instruction<'_>| -> Test {
        invalid(a.build_budget(header()?, req).expect_err("invalid request"));
        assert_eq!(
            b.build_budget(guest(), req)
                .expect_err("invalid request")
                .code,
            "aifina.tax.invalid_input"
        );
        Ok(())
    };
    for bad in [
        "",
        "0",
        " ",
        "10000000000000000002",
        "2810000000000000000000001",
        "１000000000000000001",
        "00000000000000000000",
    ] {
        rejected(Other(bad, "Сбор"))?;
        rejected(Garnishment(bad, "1", 1, "Сбор"))?;
    }
    for req in [
        ThirdParty("7707083894", "0", "Плательщик"),
        ThirdParty("7707083893", "1", "А"),
        ThirdParty("7707083893", "0", "  "),
        Garnishment(UIN, "2", 1, "X"),
        Garnishment(UIN, "1", 0, "X"),
        Garnishment(UIN, "5", i64::MAX, "X"),
        Other(UIN, "　"),
    ] {
        rejected(req)?;
    }
    for text in [
        "x//ВЗС//1-02//",
        "//ВЗС//1-02////ВЗС//1-02//",
        "//ВЗС//1-02//ВЗС//1-02//",
        "//ВЗС//0-00//",
        "//ВЗС//+1-01//",
        "//ВЗС//-1-01//",
        "//ВЗС//1.02//",
        "//ВЗС//1-000//",
        "//ВЗС//1-7//",
        "//ВЗС//92233720368547759-99//",
        "//ВЗС//01-10//",
        "//ВЗС//１-12//",
        "//ВЗС//1-01/",
    ] {
        invalid(a.withheld_amount(text).expect_err(text));
        assert_eq!(
            b.withheld_amount(text).expect_err(text).code,
            "aifina.tax.invalid_input"
        );
    }
    for n in [0, 1, 209, 210, 211] {
        let text = "🧾".repeat(n);
        if matches!(n, 0 | 211) {
            rejected(Other(UIN, &text))?;
        } else {
            assert_eq!(
                a.build_budget(header()?, Other(UIN, &text))?
                    .order
                    .purpose
                    .chars()
                    .count(),
                n
            );
            assert_eq!(
                b.build_budget(guest(), Other(UIN, &text))
                    .map_err(|e| e.detail)?
                    .purpose
                    .chars()
                    .count(),
                n
            );
        }
    }
    for code in ["1", "3", "5"] {
        for n in [196, 197, 198] {
            let text = "Ж".repeat(n);
            let req = Garnishment(UIN, code, 1, &text);
            if n == 198 {
                rejected(req)?;
            } else {
                let want = format!("//ВЗС//0-01//{text}");
                assert_eq!(a.build_budget(header()?, req)?.order.purpose, want);
                assert_eq!(
                    b.build_budget(guest(), req).map_err(|e| e.detail)?.purpose,
                    want
                );
            }
        }
    }
    Ok(())
}

#[path = "payment_requisites/queue.rs"]
mod queue;
