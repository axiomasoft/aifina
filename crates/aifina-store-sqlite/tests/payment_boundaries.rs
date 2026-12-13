//! Independent control-digit oracles and canonical wire expectations for both builders.
use aifina_core::{BusinessDate, CurrencyCode, Money, PaymentId, canonicalize_jcs_bytes};
use aifina_pack_ru_wasm::bank::{
    bic_key_515 as guest, order_58n_builder::PaymentHeader as GuestHeader,
    order_58n_loader::PaymentRules as Guest,
};
use aifina_store_sqlite::engines::bank::{
    bic_key_515 as store, order_58n_builder::PaymentHeader, order_58n_loader::PaymentRules,
};
use proptest::prelude::*;
use proptest::test_runner::{Config, RngSeed};
use serde_json::{Value, json};
type Check = Result<(), Box<dyn std::error::Error>>;

fn digit(value: u32) -> char {
    char::from(b'0' + (value % 10) as u8)
}
fn check_pair(s: &str, check: impl Fn(&str) -> bool) {
    assert!(check(s), "{s}");
    let mut bad = s.to_owned();
    if let Some(last) = bad.pop() {
        bad.push(digit(last as u32 - 47));
    }
    assert!(!check(&bad), "{bad}");
}
fn dot(s: &str, weights: impl Iterator<Item = u32>) -> u32 {
    s.bytes()
        .zip(weights)
        .map(|(d, w)| u32::from(d - b'0') * w)
        .sum()
}

proptest! {
    #![proptest_config(Config{cases:1000,rng_seed:RngSeed::Fixed(515058),failure_persistence:None,..Config::default()})]
    #[test]
    fn controls(bic in "[1-9][0-9]{8}", random in "[1-9][0-9]{23}", letter in 0usize..10){
        for (prefix,kind) in [(bic[6..].to_string(),"40702"),(format!("0{}",&bic[4..6]),"30101"),(format!("0{}",&bic[4..6]),"40102")] {
            let body=format!("{kind}{letter}{}",&random[..13]);
            // Last position has weight 1. Its additive inverse completes the checksum.
            let sum=dot(&format!("{prefix}{body}"),[7,1,3].into_iter().cycle());
            let mut account=format!("{body}{}",digit(10-sum%10));
            for _ in 0..2 {
                for validate in if kind=="40702" {
                    [store::valid_customer_account,guest::valid_customer_account]
                }else{ [store::valid_correspondent_account,guest::valid_correspondent_account] } {
                    check_pair(&account,|a|validate(&bic,a));
                }
                account.replace_range(5..6,&"ABCEHKMPTX"[letter..letter+1]);
            }
        }
        let inn=|body:&str,weights:&[u32]|format!("{body}{}",digit(dot(body,weights.iter().copied())%11));
        let short=inn(&random[..9],&[2,4,10,3,5,9,4,6,8]);
        let first=inn(&random[..10],&[7,2,4,10,3,5,9,4,6,8]);
        let long=inn(&first,&[3,7,2,4,10,3,5,9,4,6,8]);
        for validate in [store::valid_inn,guest::valid_inn] {
            check_pair(&short,validate);
            check_pair(&long,validate);
            let mut bad=long.to_owned();
            bad.replace_range(10..11,&digit(u32::from(long.as_bytes()[10]-b'0')+1).to_string());
            assert!(!validate(&bad));
        }
        for body in [&random[..19],random.as_str()] {
            let mut k=dot(body,(1..=10).cycle())%11;
            if k==10 {k=dot(body,(1..=10).cycle().skip(2))%11;}
            let uin=format!("{body}{}",digit(k));
            for validate in [store::valid_uin,guest::valid_uin]{check_pair(&uin,validate);}
        }
    }
}

#[test]
fn forbidden_digits_and_positions() {
    for check in [store::valid_uin, guest::valid_uin] {
        assert!(check("0"));
        for size in [20, 25] {
            assert!(!check(&"0".repeat(size)));
        }
        // First pass 10, shifted pass 9.
        assert!(check("05000000000000000009"));
        // 2+16+3 and 6+32+5 both give remainder 10.
        check_pair("2810000000000000000000000", check);
    }
    for check in [store::valid_inn, guest::valid_inn] {
        for size in [10, 12] {
            assert!(!check(&"0".repeat(size)));
        }
    }
    for check in [
        store::valid_customer_account,
        guest::valid_customer_account,
        store::valid_correspondent_account,
        guest::valid_correspondent_account,
    ] {
        assert!(!check("044500000", "00000000000000000000"));
        assert!(!check("000000000", "10000000000000000003"));
        for n in 0..20 {
            let mut account = "10000000000000000003".to_owned();
            account.replace_range(n..n + 1, if n == 5 { "D" } else { "A" });
            assert!(!check("044500000", &account));
        }
    }
}

const CATALOG: &str = include_str!("../../../packs/ru/atcp/catalogs/payment_58n_rules.json");
#[test]
fn withholding() -> Check {
    let rules = PaymentRules::bundled()?;
    let guest = Guest::from_catalog_jcs(CATALOG).map_err(|e| e.detail)?;
    for (n, text) in [
        (1, "//ВЗС//0-01//"),
        (99, "//ВЗС//0-99//"),
        (100, "//ВЗС//1-00//"),
        (1250000, "//ВЗС//12500-00//"),
        (99999999999, "//ВЗС//999999999-99//"),
    ] {
        assert_eq!(rules.vzs(Money::new(n, CurrencyCode::RUB)?)?, text);
        assert_eq!(
            rules.withheld_amount(text)?,
            Some(Money::new(n, CurrencyCode::RUB)?)
        );
        assert_eq!(guest.vzs(n, "RUB").map_err(|e| e.detail)?, text);
        assert_eq!(guest.withheld_amount(text).map_err(|e| e.detail)?, Some(n));
    }
    for (n, c) in [
        (0, CurrencyCode::RUB),
        (-1, CurrencyCode::RUB),
        (1, CurrencyCode::USD),
        (i64::MAX, CurrencyCode::RUB),
    ] {
        let err = rules
            .vzs(Money {
                minor: n,
                currency: c,
            })
            .err()
            .ok_or("unexpected acceptance")?;
        invalid(err);
        assert_eq!(
            guest
                .vzs(n, c.as_str())
                .err()
                .ok_or("unexpected acceptance")?
                .code,
            "aifina.tax.invalid_input"
        );
    }
    for text in [
        "0-00",
        "-1-00",
        "1-0",
        "1-000",
        "1-",
        "1-02////ВЗС//1-02",
        "10000000000000-00",
        "92233720368547759-99",
    ] {
        let s = format!("//ВЗС//{text}//");
        invalid(
            rules
                .withheld_amount(&s)
                .err()
                .ok_or("unexpected acceptance")?,
        );
        assert_eq!(
            guest
                .withheld_amount(&s)
                .err()
                .ok_or("unexpected acceptance")?
                .code,
            "aifina.tax.invalid_input"
        );
    }
    Ok(())
}
fn invalid(err: aifina_core::ProblemDetails) {
    assert_eq!(
        (err.status, err.code.as_str()),
        (422, "aifina.bank.payment_58n_invalid")
    );
}

#[test]
fn signed_catalog_interval() -> Check {
    use ed25519_dalek::{Signature, Signer, SigningKey};
    use sha2::{Digest, Sha256};
    use std::io::{Cursor, Write};
    let mut catalog: Value = serde_json::from_str(CATALOG)?;
    catalog["validFrom"] = json!("2026-05-01");
    catalog["validTo"] = json!("2026-06-01");
    let bytes = canonicalize_jcs_bytes(&catalog)?;
    let path = "catalogs/payment_58n_rules.json";
    let manifest = canonicalize_jcs_bytes(
        &json!({"contentPackVersion":2,"files":[{"path":path,"size_bytes":bytes.len(),"sha256":hex::encode(Sha256::digest(&bytes))}]}),
    )?;
    let key = SigningKey::from_bytes(&[58; 32]);
    let signature = key.sign(&manifest).to_bytes();
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in [
        (path, bytes.as_slice()),
        ("manifest.jcs.json", &manifest),
        ("manifest.jcs.sig", &signature),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())?;
        zip.write_all(data)?;
    }
    let archive = aifina_parser_sandbox::atcp_archive::read_pack(&zip.finish()?.into_inner())?;
    key.verifying_key().verify_strict(
        &archive.manifest,
        &Signature::from_slice(&archive.signature)?,
    )?;
    let rules = PaymentRules::from_pack(&archive)?;
    let guest = Guest::from_catalog_jcs(std::str::from_utf8(&archive.files[path])?)
        .map_err(|e| e.detail)?;
    for (date, allowed) in [
        ("2026-04-30", false),
        ("2026-05-01", true),
        ("2026-05-31", true),
        ("2026-06-01", false),
    ] {
        let id = "pay_01J00000000000000000000042";
        let a = rules.build_enp(PaymentHeader {
            id: PaymentId::parse(id)?,
            number: "42".into(),
            date: BusinessDate::parse(date)?,
            account: "40702T10200000000001".into(),
            bic: "044525225".into(),
            amount: Money::new(1250050, CurrencyCode::RUB)?,
            vat_code: "NONE".into(),
            priority: 5,
        });
        let b = guest.build_enp(GuestHeader {
            order_id: id.into(),
            number: "42".into(),
            date_iso: date.into(),
            account: "40702T10200000000001".into(),
            bic: "044525225".into(),
            amount_minor: 1250050,
            currency: "RUB".into(),
            vat_code: "NONE".into(),
            priority_58n: 5,
        });
        if !allowed {
            invalid(a.err().ok_or("unexpected acceptance")?);
            assert_eq!(
                b.err().ok_or("unexpected acceptance")?.code,
                "aifina.tax.invalid_input"
            );
            continue;
        }
        let wire = serde_json::to_value(a?)?;
        let mut draft = b.map_err(|e| e.detail)?;
        for (field, got, want) in [
            ("101", &draft.fields.status, "01"),
            ("102", &draft.fields.payer_kpp, "0"),
            ("103", &draft.payee_kpp, "770701001"),
            (
                "payerAccount20",
                &draft.payer_account20,
                "40702T10200000000001",
            ),
            ("purpose", &draft.purpose, "ЕНП"),
        ] {
            assert_eq!(got, want);
            assert_eq!(wire[field], want);
        }
        assert_eq!(wire["amount"], json!({"currency":"RUB","minor":"1250050"}));
        assert_eq!(
            (draft.amount_minor, draft.currency.as_str()),
            (1250050, "RUB")
        );
        for (field, bad) in [
            ("101", "02"),
            ("101", "31"),
            ("102", "770501001"),
            ("103", "770801001"),
            ("15", "40102810445370000058"),
            ("24", "Refund"),
            ("22", ""),
            ("purpose", "Other"),
            ("payeeName", "Edited"),
            ("payeeInn", "7707083893"),
            ("payeeBik9", "044525225"),
            ("payeeAccount20", "40702810200000000001"),
        ] {
            let slot =
                |d: &mut aifina_pack_ru_wasm::bank::order_58n_builder::BudgetPaymentOrder,
                 replacement: String| {
                    let s = match field {
                        "101" => &mut d.fields.status,
                        "102" => &mut d.fields.payer_kpp,
                        "103" => &mut d.payee_kpp,
                        "15" => &mut d.payee_bank_account,
                        "24" => &mut d.fields.purpose,
                        "22" => &mut d.fields.uin,
                        "purpose" => &mut d.purpose,
                        "payeeName" => &mut d.payee_name,
                        "payeeInn" => &mut d.payee_inn,
                        "payeeBik9" => &mut d.payee_bik9,
                        _ => &mut d.payee_account20,
                    };
                    std::mem::replace(s, replacement)
                };
            let original = slot(&mut draft, bad.into());
            assert_eq!(
                guest
                    .validate_enp(&draft)
                    .err()
                    .ok_or("unexpected acceptance")?
                    .code,
                "aifina.tax.invalid_input"
            );
            slot(&mut draft, original);
        }
    }
    Ok(())
}
