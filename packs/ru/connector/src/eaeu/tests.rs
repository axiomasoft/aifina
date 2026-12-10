use super::{
    EaeuCompliancePolicy, MISSING_TNVED_OR_WEIGHT_CODE, classify_line,
    statform_xml::{StatFormLineInput, generate_statform_packages},
    submitter::{
        HumanSubmissionApproval, Knd1151088Input, TOPIC_FTS_STATFORM, TOPIC_KND_1151088,
        build_knd1151088_outbox, build_statform_outbox,
    },
};
use crate::{release_candidate::prepare_release, tks::approval::ABILITY};
use aifina_authz::TrustedMfaEvidence;
use aifina_config_marketplaces::{
    compliance::{ComplianceTrack, DayKind, Direction, QueueStatus},
    invalid,
    report::ReportLine,
};
use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, OrgId, PrefixedUlid,
    ProblemDetails, RationalRate, SessionId, TenantCtx, TenantId, WireMoney,
    canonicalize_jcs_string,
};
use aifina_ports::{HumanActorProof, TaxAgency};
use aifina_xml_xsd::Libxml2XsdValidator;
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn setup() -> Result<(EaeuCompliancePolicy, Libxml2XsdValidator), ProblemDetails> {
    let pol = EaeuCompliancePolicy::from_archive(&prepare_release("2026.10.0", vec![])?)?;
    let mut v = Libxml2XsdValidator::new();
    v.register_schema(
        pol.statform_schema_id.clone(),
        pol.statform_xsd.as_bytes().to_vec(),
    );
    Ok((pol, v))
}
fn ctx(kind: ActorKind) -> Result<TenantCtx, ProblemDetails> {
    let v = json!({"orgId":OrgId::from_parts(0,0,1),"tenantId":TenantId::generate(),"actorId":ActorId::generate(),
        "actorKind":kind,"activeRoleId":"accountant","sessionId":SessionId::generate(),
        "correlationId":CommandReceiptId::generate(),"policyEpoch":0,"staffEpoch":0});
    serde_json::from_value(v).map_err(invalid)
}
fn item(cc: &str, tnved: String, mg: i64, inv: i64, fx: RationalRate) -> StatFormLineInput {
    StatFormLineInput {
        country_code: cc.into(),
        currency: CurrencyCode::RUB,
        tnved_10: tnved,
        gross_weight_mg: mg,
        invoice_minor: inv,
        qty_micro: 1_000_000,
        fx_to_usd: fx,
    }
}
#[test]
fn statform_xml_chunking_and_xsd() -> Result<(), ProblemDetails> {
    let (pol, val) = setup()?;
    let fx = RationalRate::new(1, 90).map_err(invalid)?;
    let c = ["112", "398", "051", "417"];
    let items: Vec<_> = (0..1_250usize)
        .map(|i| {
            item(
                c[i % 4],
                format!("{:010}", 6109100000u64 + i as u64),
                1_234_500,
                90_005,
                fx,
            )
        })
        .collect();
    let d = ("7707083893", "OOO Seller");
    let f = ("2026-05", Direction::Export, None);
    let pkgs = generate_statform_packages(&pol, d, f, &items, &val)?;
    assert_eq!(
        (pkgs.len(), pkgs[0].line_count, pkgs[1].line_count),
        (2, 999, 251)
    );
    assert!(pkgs.iter().all(|p| p.validation_report.valid));
    let xml = std::str::from_utf8(&pkgs[0].xml_bytes).map_err(invalid)?;
    assert!(xml.starts_with(r#"<?xml version="1.0" encoding="UTF-8"?>"#));
    assert!(xml.contains(r#"grossWeightKg="1.235""#) && xml.contains(r#"statValueUsd="10.00""#));
    assert_eq!(pkgs[0].total_gross_weight_g, 999 * 1_235);
    for (t, w) in [("610910000", 1_000), ("6109100000", 0)] {
        let e =
            generate_statform_packages(&pol, d, f, &[item("112", t.into(), w, 90_005, fx)], &val)
                .err()
                .ok_or_else(|| invalid("422"))?;
        assert_eq!(
            (e.status, e.code.as_str()),
            (422, MISSING_TNVED_OR_WEIGHT_CODE)
        );
    }
    Ok(())
}
#[test]
fn submitter_human_proof_and_policy_pack() -> Result<(), ProblemDetails> {
    let (pol, val) = setup()?;
    let mut cal = BTreeMap::new();
    for day in 1..=30i8 {
        let k = match day {
            6 | 7 | 12 | 13 | 14 | 20 | 21 | 27 | 28 => DayKind::NonWorking,
            11 => DayKind::Shortened,
            _ => DayKind::Working,
        };
        cal.insert(BusinessDate::new(2026, 6, day).map_err(invalid)?, k);
    }
    assert_eq!(pol.normalize_country("112")?.iso2, "BY");
    assert_eq!(pol.fallback_rate("USN_5")?.num(), 5);
    let mk = |seg: &str, ctry: &str, dir: &str| -> Result<ReportLine, ProblemDetails> {
        let v = json!({"fingerprint":"fp-1","operation":"SALE","buyerSegment":seg,"qtyMicro":"1000000",
            "netForPay":{"currency":"RUB","minor":"100000"},"economicDate":"2026-05-15",
            "notificationDate":"2026-04-26","destinationCountry":ctry,"commodityCode":"6109100000",
            "grossWeightMg":250000,"direction":dir});
        serde_json::from_value(v).map_err(invalid)
    };
    let b2c = classify_line(&pol, &mk("B2C_KVO26", "KZ", "EXPORT")?, None, &cal)?;
    assert_eq!(
        (b2c.track_code(), b2c.kvo_code.as_str()),
        ("DIRECT_EXPORT_B2C_ART147", "49")
    );
    assert!(!b2c.ru_domestic_vat_applicable && !b2c.requires_165nk_tracker);
    assert_eq!(b2c.vat_section.as_deref(), Some("7"));
    let wb2 = classify_line(&pol, &mk("B2B_UPD_KVO01", "BY", "EXPORT")?, Some(2), &cal)?;
    assert_eq!(wb2.routed.track, ComplianceTrack::MarketplaceBuyoutDomestic);
    assert_eq!(wb2.routed.status, QueueStatus::ExemptFiledByMarketplace);
    let b2b = classify_line(&pol, &mk("EAEU_DIRECT_EXPORT", "AM", "EXPORT")?, None, &cal)?;
    assert_eq!(b2b.track_code(), "DIRECT_EXPORT_FTS_STATFORM_0VAT");
    assert!(b2b.zero_rate_applicable && b2b.requires_165nk_tracker);

    let fx = RationalRate::new(1, 90).map_err(invalid)?;
    let one = [item("398", "6109100000".into(), 500_000, 90_000, fx)];
    let pkgs = generate_statform_packages(
        &pol,
        ("7707083893", "OOO Seller"),
        ("2026-05", Direction::Export, None),
        &one,
        &val,
    )?;
    let (hctx, aictx, now) = (
        ctx(ActorKind::Human)?,
        ctx(ActorKind::Ai)?,
        1_780_000_100i64,
    );
    let proof: HumanActorProof = serde_json::from_value(json!({"actorUserId":hctx.actor_id,
        "sessionId":hctx.session_id,"proofToken":"sig","issuedAtEpochSeconds":now-30,"maxAgeSeconds":120})).map_err(invalid)?;
    let ev: TrustedMfaEvidence = serde_json::from_value(json!({"actorUserId":hctx.actor_id,
        "sessionId":hctx.session_id,"factorKind":"webauthn_passkey","verified":true,
        "issuedAtEpochSeconds":now-30,"boundOperation":ABILITY}))
    .map_err(invalid)?;
    let qid = [PrefixedUlid::generate("eae").map_err(invalid)?];
    let ok = HumanSubmissionApproval {
        proof: &proof,
        evidence: &ev,
        delegated_by_ai: false,
    };
    let ai = HumanSubmissionApproval {
        proof: &proof,
        evidence: &ev,
        delegated_by_ai: true,
    };
    let f = ("2026-05", qid.as_slice(), None);
    for res in [
        build_statform_outbox(&hctx, None, now, f, &pkgs[0]),
        build_statform_outbox(&hctx, Some(&ok), now + 400, f, &pkgs[0]),
        build_statform_outbox(&hctx, Some(&ai), now, f, &pkgs[0]),
        build_statform_outbox(&aictx, Some(&ok), now, f, &pkgs[0]),
    ] {
        let e = res.err().ok_or_else(|| invalid("403"))?;
        assert_eq!(
            (e.status, e.code.as_str()),
            (403, "aifina.auth.ai_execution_forbidden")
        );
    }
    let sf = build_statform_outbox(&hctx, Some(&ok), now, f, &pkgs[0])?;
    let sf_v: Value = serde_json::from_str(&sf.payload_jcs).map_err(invalid)?;
    assert_eq!((sf.topic, sf.agency), (TOPIC_FTS_STATFORM, None));
    assert_eq!(
        sf.payload_jcs,
        canonicalize_jcs_string(&sf_v).map_err(invalid)?
    );
    let knd_req = Knd1151088Input {
        reporting_month: "2026-05".into(),
        country_code: "112".into(),
        indirect_tax_base: WireMoney::new(1_000_000, CurrencyCode::RUB),
        indirect_vat: WireMoney::new(220_000, CurrencyCode::RUB),
        due_on: BusinessDate::parse("2026-06-20").map_err(invalid)?,
        import_statement_ref: "IMP-2026-05-01".into(),
    };
    let ke = build_knd1151088_outbox(&hctx, None, now, &pol, &knd_req)
        .err()
        .ok_or_else(|| invalid("403"))?;
    assert_eq!(
        (ke.status, ke.code.as_str()),
        (403, "aifina.auth.ai_execution_forbidden")
    );
    let knd = build_knd1151088_outbox(&hctx, Some(&ok), now, &pol, &knd_req)?;
    let kv: Value = serde_json::from_str(&knd.payload_jcs).map_err(invalid)?;
    assert_eq!(
        (knd.topic, knd.agency),
        (TOPIC_KND_1151088, Some(TaxAgency::Fns))
    );
    assert_eq!(
        knd.payload_jcs,
        canonicalize_jcs_string(&kv).map_err(invalid)?
    );
    assert_eq!(kv["indirectVat"]["minor"], "220000");
    Ok(())
}
