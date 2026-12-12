//! Exercise the installed policy, real worker and independent CI validator on identical bytes.
use aifina_config_marketplaces::{
    compliance::{DayKind, Direction},
    report::ReportLine,
};
use aifina_core::{BusinessDate, CurrencyCode, ProblemDetails, RationalRate};
use aifina_pack_ru_pack_builder::release_candidate::prepare_release;
use aifina_parser_sandbox::resolve_parser_worker_binary;
use aifina_ports::XsdValidator;
use aifina_store_sqlite::engines::eaeu::{
    EaeuCompliancePolicy, classify_line,
    statform_xml::{StatFormLineInput, StatFormPackage, generate_statform_packages},
};
use proptest::{
    prelude::*,
    test_runner::{Config, RngSeed, TestRunner},
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

#[path = "../src/adapters/seller_reports/eaeu_submit/validation.rs"]
mod validation;
use validation::FilingValidator;
type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
const INVALID: &str = "aifina.validation.invalid_payload";
const SCHEMA: &str = "FTS_STATFORM_PP891";

fn policy() -> Test<EaeuCompliancePolicy> {
    let p = EaeuCompliancePolicy::from_archive(&prepare_release("2026.10.0", vec![])?)?;
    assert_eq!(p.statform_schema_id, SCHEMA);
    assert_eq!(
        p.statform_xsd.as_bytes(),
        include_bytes!("../../../packs/ru/release/fts_statform_pp891.xsd")
    );
    Ok(p)
}

fn error<T>(result: Result<T, ProblemDetails>, status: u16, code: &str) -> Test {
    let e = result.err().ok_or("unexpected acceptance")?;
    assert_eq!((e.status, e.code.as_str()), (status, code), "{e:?}");
    Ok(())
}

#[test]
fn country_aliases_and_required_export_facts() -> Test {
    let p = policy()?;
    let mut cal = BTreeMap::new();
    for d in 1..=10 {
        cal.insert(BusinessDate::new(2026, 6, d)?, DayKind::Working);
    }
    let mut runner = TestRunner::new(Config {
        cases: 500,
        rng_seed: RngSeed::Fixed(0xEAE0_0607),
        failure_persistence: None,
        ..Config::default()
    });
    runner.run(
        &(
            0usize..4,
            any::<bool>(),
            1i64..=1_000_000,
            0u32..1_000_000,
            0usize..4,
        ),
        |(idx, alias, mg, code, segment)| {
            let (iso, oksm, kvo) = [
                ("BY", "112", "48"),
                ("KZ", "398", "49"),
                ("AM", "051", "50"),
                ("KG", "417", "51"),
            ][idx];
            let (buyer, dir, track, expected_kvo, tracker) = [
                (
                    "EAEU_BUYOUT_MP",
                    "EXPORT",
                    "MP_BUYOUT_DOMESTIC_UPD",
                    "01",
                    false,
                ),
                (
                    "B2C_KVO26",
                    "EXPORT",
                    "DIRECT_EXPORT_B2C_ART147",
                    kvo,
                    false,
                ),
                (
                    "EAEU_DIRECT_EXPORT",
                    "EXPORT",
                    "DIRECT_EXPORT_FTS_STATFORM_0VAT",
                    "01",
                    true,
                ),
                (
                    "EAEU_DIRECT_EXPORT",
                    "IMPORT",
                    "EAEU_IMPORT_INDIRECT_TAX_1151088",
                    "01",
                    false,
                ),
            ][segment];
            let mut line: ReportLine = serde_json::from_value(json!({
                "operation":"SALE","fingerprint":"country","buyerSegment":buyer,"direction":dir,
                "destinationCountry":if alias {oksm} else {iso},"economicDate":"2026-05-15",
                "netForPay":{"minor":"900","currency":"RUB"},"qtyMicro":"1000000",
                "commodityCode":format!("{code:010}"),"grossWeightMg":mg
            }))?;
            let classify = |l: &ReportLine| classify_line(&p, l, None, &cal);
            let c = classify(&line)?;
            prop_assert_eq!(
                (
                    c.country.iso2.as_str(),
                    c.country.oksm.as_str(),
                    c.track_code(),
                    c.kvo_code.as_str(),
                    c.requires_165nk_tracker
                ),
                (iso, oksm, track, expected_kvo, tracker)
            );
            prop_assert_eq!(
                c.status_code(),
                if segment == 0 {
                    "EXEMPT_FILED_BY_MP"
                } else {
                    "PENDING"
                }
            );
            prop_assert_eq!(c.import_knd.as_deref(), (segment == 3).then_some("1151088"));
            let reject = |r: Result<_, ProblemDetails>, code: &str| {
                prop_assert_eq!(
                    r.err().map(|e| (e.status, e.code)),
                    Some((422, code.to_string()))
                );
                Ok(())
            };
            line.direction = Some("TRANSIT".into());
            reject(classify(&line), INVALID)?;
            line.direction = Some(dir.into());
            line.destination_country = None;
            reject(classify(&line), INVALID)?;
            line.destination_country = Some(iso.into());
            if segment != 0 {
                for (tn, weight) in [
                    (None, Some(mg)),
                    (Some("123456789X"), Some(mg)),
                    (Some("6109100000"), None),
                    (Some("6109100000"), Some(0)),
                    (Some("6109100000"), Some(-mg)),
                ] {
                    line.commodity_code = tn.map(str::to_owned);
                    line.gross_weight_mg = weight;
                    reject(classify(&line), "aifina.eaeu.missing_tnved_or_weight")?;
                }
            }
            Ok(())
        },
    )?;
    Ok(())
}

fn line(index: usize) -> Test<StatFormLineInput> {
    Ok(StatFormLineInput {
        country_code: "BY".into(),
        currency: CurrencyCode::RUB,
        tnved_10: format!("{index:010}"),
        gross_weight_mg: 1500,
        invoice_minor: 900,
        qty_micro: 1_000_000,
        fx_to_usd: RationalRate::new(1, 90)?,
    })
}

fn packages(
    p: &EaeuCompliancePolicy,
    items: &[StatFormLineInput],
) -> Result<Vec<StatFormPackage>, ProblemDetails> {
    let v = FilingValidator::new(p, resolve_parser_worker_binary())?;
    generate_statform_packages(
        p,
        ("7707083893", "Seller & Co"),
        ("2026-05", Direction::Export, None),
        items,
        &v,
    )
}

#[test]
fn aggregate_before_rounding_and_split_at_limit() -> Test {
    let p = policy()?;
    let mut items = (1..=999).map(line).collect::<Test<Vec<_>>>()?;
    let check = |pkgs: &[StatFormPackage], count, expected: &[(usize, i128, i64, i64)]| -> Test {
        assert_eq!(pkgs.len(), count);
        for (i, pkg) in pkgs.iter().enumerate() {
            assert_eq!((pkg.package_index, pkg.package_count), (i + 1, count));
            assert_eq!(
                (
                    pkg.line_count,
                    pkg.total_gross_weight_g,
                    pkg.total_invoice_minor,
                    pkg.total_stat_value_minor
                ),
                expected[i]
            );
            assert_eq!(pkg.sha256_hex, hex::encode(Sha256::digest(&pkg.xml_bytes)));
            assert_eq!(pkg.validation_report.schema_id, SCHEMA);
            assert!(
                pkg.validation_report.valid && pkg.validation_report.engine.starts_with("libxml2")
            );
            #[cfg(feature = "ci-shadow-uppsala")]
            assert!(
                aifina_xml_xsd::validate_shadow_uppsala(
                    &pkg.xml_bytes,
                    p.statform_xsd.as_bytes(),
                    SCHEMA
                )?
                .valid
            );
        }
        Ok(())
    };
    check(&packages(&p, &items)?, 1, &[(999, 1998, 899100, 9990)])?;
    items.push(line(1000)?);
    let pkgs = packages(&p, &items)?;
    check(&pkgs, 2, &[(999, 1998, 899100, 9990), (1, 2, 900, 10)])?;
    assert_ne!(pkgs[0].sha256_hex, pkgs[1].sha256_hex);
    let mut duplicate = line(1)?;
    duplicate.country_code = "112".into();
    let mut pair = [line(1)?, duplicate];
    let one = packages(&p, &pair)?;
    check(&one, 1, &[(1, 3, 1800, 20)])?;
    let xml = std::str::from_utf8(&one[0].xml_bytes)?;
    assert!(xml.contains(
        r#"grossWeightKg="0.003" invoiceAmount="18.00" statValueUsd="0.20" quantityMicro="2000000""#
    ));
    pair[1].fx_to_usd = RationalRate::new(1, 91)?;
    error(packages(&p, &pair), 422, INVALID)?;
    pair[1].fx_to_usd = RationalRate::new(1, 90)?;
    pair[1].invoice_minor = i64::MAX;
    error(packages(&p, &pair), 422, INVALID)
}

#[test]
fn policy_bound_worker_and_shadow_reject_invalid_documents() -> Test {
    let p = policy()?;
    error(
        FilingValidator::new(&p, None),
        503,
        "aifina.parser.worker_unavailable",
    )?;
    let v = FilingValidator::new(&p, resolve_parser_worker_binary())?;
    let generated = packages(&p, &[line(1)?])?;
    let xml = std::str::from_utf8(&generated[0].xml_bytes)?;
    error(
        v.validate(xml.as_bytes(), "other"),
        422,
        "aifina.parser.xsd_invalid",
    )?;
    for (input, valid) in [
        (xml.to_owned(), true),
        (xml.replace("EXPORT", "TRANSIT"), false),
        (xml.replace("0000000001", "bad"), false),
        ("<StatForm/>".into(), false),
        ("<!DOCTYPE StatForm><StatForm/>".into(), false),
    ] {
        let bytes = input.as_bytes();
        let decision = v.validate(bytes, SCHEMA);
        if input.starts_with("<!DOCTYPE") {
            error(decision, 422, "aifina.parser.doctype_forbidden")?;
        } else {
            assert_eq!(decision?.valid, valid, "{input}");
        }
        #[cfg(feature = "ci-shadow-uppsala")]
        {
            let shadow =
                aifina_xml_xsd::validate_shadow_uppsala(bytes, p.statform_xsd.as_bytes(), SCHEMA);
            if input.starts_with("<!DOCTYPE") {
                assert_eq!(
                    shadow.err().ok_or("DTD accepted")?.code,
                    "aifina.parser.doctype_forbidden"
                );
            } else {
                assert_eq!(shadow?.valid, valid, "{input}");
            }
        }
    }
    Ok(())
}
