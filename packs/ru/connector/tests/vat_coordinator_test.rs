//! Fast unit & 1,000-case property tests for `RuAdvanceVat76Coordinator` & PP No. 26 line `5b`/`11a`/`7a`.

#![forbid(unsafe_code)]

mod common;

use aifina_core::{
    BusinessDate, CurrencyCode, DocumentId, JournalEntryId, Money, OrgId, PartyId, PrefixedUlid,
    RationalRate, RoundingMode, TaxId,
};
use aifina_ledger::domain::coa::BookScope;
use aifina_ledger::domain::settlement::{
    AdvanceVatBasis, FxSettlementMode, OpenItem, OpenItemKind, OpenItemStatus,
    SettlementAccountMap, SettlementSide, VatSheetKind,
};
use aifina_ledger::ports::settlement::{AdvanceVatCoordinatorPort, BatchVatClearingRecipient};
use aifina_pack_ru_connector::ports::{AdvanceSfLink, RuVatInvoiceKind, RuVatPackConfig};
use aifina_pack_ru_connector::vat::advance_vat_76_coordinator::{
    AdvanceClearBookInput, AdvanceOpenBookInput, RuAdvanceVat76Coordinator,
    build_col_7a_shipment_ref, build_line_5b_and_col_11a, plan_advance_clear_books,
    plan_advance_open_books,
};
use proptest::prelude::*;

#[expect(clippy::expect_used, reason = "test fixture helper")]
fn ru_accounts(pack: &RuVatPackConfig) -> SettlementAccountMap {
    let c = |r: &str| pack.coa_code(r).expect(r).to_owned();
    let m = |s: &str| s.to_owned();
    SettlementAccountMap {
        statutory_cash_code: c("bank_cash"),
        statutory_ar_code: c("buyer_receivable"),
        statutory_ar_advance_code: c("buyer_advance"),
        statutory_ap_code: c("supplier_payable"),
        statutory_ap_advance_code: c("supplier_advance"),
        statutory_vat_payable_code: c("vat_payable"),
        statutory_ar_advance_vat_code: c("vat_advance_received"),
        statutory_ap_advance_vat_code: c("vat_advance_issued"),
        statutory_revenue_code: c("sales_revenue"),
        statutory_expense_code: c("cogs"),
        mgmt_cash_code: m("M.CASH"),
        mgmt_ar_code: m("M.AR"),
        mgmt_adv_in_code: m("M.ADV_IN"),
        mgmt_ap_code: m("M.AP"),
        mgmt_adv_out_code: m("M.ADV_OUT"),
        mgmt_vat_pay_code: m("M.VAT_PAY"),
        mgmt_vat_rec_code: m("M.VAT_REC"),
        mgmt_revenue_code: m("M.REV"),
        mgmt_expense_code: m("M.EXP"),
    }
}
#[expect(clippy::expect_used, reason = "test fixture helper")]
fn rub(minor: i64) -> Money {
    Money::new(minor, CurrencyCode::RUB).expect("RUB")
}
#[expect(clippy::expect_used, reason = "test fixture helper")]
fn date(s: &str) -> BusinessDate {
    BusinessDate::parse(s).expect("date")
}
fn recip(id: &'static str, minor: i64) -> BatchVatClearingRecipient<'static> {
    BatchVatClearingRecipient {
        recipient_id: id,
        settle_amount: rub(minor),
        occurred_on: date("2026-04-10"),
        vat_period: "2026-Q2".into(),
        vat_sheet_kind: VatSheetKind::Main,
    }
}

#[expect(clippy::expect_used, reason = "test fixture helper")]
fn adv_basis(n: i64, d: i64) -> AdvanceVatBasis {
    AdvanceVatBasis {
        rate: RationalRate::new(n, d).expect("rate"),
        rounding: RoundingMode::HalfUp,
        rate_code: Some(format!("{n}/{d}")),
        advance_vat_invoice_id: None,
        vat_subaccount_code: None,
        tax_exempt: false,
    }
}

#[test]
fn classified_release_validates_all_rates_and_temporal_boundary() {
    let pack = common::candidate_config().expect("pack");
    let vat_n = pack
        .rules
        .iter()
        .filter(|r| r.rule_code.starts_with("ru.vat."))
        .count();
    assert_eq!(
        (vat_n, pack.rules.len(), pack.art170.barrier_ppm),
        (14, 28, 50_000)
    );
    assert_eq!(pack.coa_code("vat_advance_received").expect("76"), "76.АВ");
    assert_eq!(pack.coa_code("vat_payable").expect("68"), "68.02");
    assert_eq!(pack.coa_code("vat_tax_agent_payable").expect("32"), "68.32");

    let (d25, d26) = (date("2025-12-31"), date("2026-01-01"));
    let r20 = pack
        .rules
        .iter()
        .find(|r| r.rule_code == "ru.vat.20.direct.pre2026")
        .expect("20");
    assert!(r20.valid_from <= d25 && r20.valid_to.is_some_and(|t| d25 < t && d26 >= t));
    let r22 = pack
        .rules
        .iter()
        .find(|r| r.rule_code == "ru.vat.22.direct")
        .expect("22");
    assert!((r22.rate_num, r22.rate_den, r22.rounding_mode) == (22, 100, RoundingMode::HalfUp));
    assert!(d25 < r22.valid_from && r22.valid_from <= d26);
}

#[test]
fn e2e_07_advance_12200000_shipment_line5b_col11a_col7a_and_tamper_guard() {
    let pack = common::candidate_config().expect("pack");
    let coord = RuAdvanceVat76Coordinator::from_pack(&pack).expect("coord");
    let (b, d8) = (adv_basis(22, 122), date("2026-04-08"));
    let mut bad = ru_accounts(&pack);
    bad.statutory_ar_advance_vat_code = "99.99".into();
    let te = coord.on_advance_opened(SettlementSide::Ar, rub(12_200_000), d8, Some(&b), &bad);
    assert_eq!(
        te.expect_err("tamper").code,
        "aifina.ledger.account_role_mismatch"
    );

    let acc = ru_accounts(&pack);
    let op = coord
        .on_advance_opened(SettlementSide::Ar, rub(12_200_000), d8, Some(&b), &acc)
        .expect("open");
    let gl = op.gl_delta.expect("gl");
    assert!(op.vat_amount == rub(2_200_000) && gl.statutory_debit_code == "76.АВ");
    assert_eq!(gl.statutory_credit_code, "68.02");

    let (org, fu, buyer) = (OrgId::generate(), TaxId::generate(), PartyId::generate());
    let o_in = AdvanceOpenBookInput {
        open_item_id: None,
        org_id: org.clone(),
        filing_unit_id: fu.clone(),
        tax_event_id: TaxId::generate(),
        buyer_party_id: buyer.clone(),
        source_entry_id: JournalEntryId::generate(),
        invoice_kind: RuVatInvoiceKind::AdvanceAschf,
        number: "А-108".into(),
        invoice_date: d8,
        orig_vat_invoice_id: None,
        gross: rub(12_200_000),
        vat: rub(2_200_000),
        vat_rate_code: "22/122".into(),
        kvo_code: "02".into(),
        allocation_key: "__DIRECT__".into(),
        ip_ogrnip: Some("326774600012345".into()),
        ip_ogrnip_date: Some(date("2026-01-15")),
        now_ms: 1_775_606_400_000,
    };
    let oplan = plan_advance_open_books(&pack, o_in).expect("open plan");
    assert!(
        oplan.invoice.line_5b_advance_sf_jcs == "[]" && oplan.sales_row.vat_22 == rub(2_200_000)
    );
    assert_eq!(oplan.sales_row.filing_unit_id, fu);

    let link = |no: &str, d: &str| AdvanceSfLink {
        advance_sf_no: no.into(),
        advance_sf_date: date(d),
    };
    let clear_input = AdvanceClearBookInput {
        org_id: org,
        filing_unit_id: fu.clone(),
        tax_event_id: TaxId::generate(),
        buyer_party_id: buyer,
        source_entry_id: JournalEntryId::generate(),
        shipment_sf_no: "412".into(),
        shipment_sf_date: date("2026-04-20"),
        shipment_gross: rub(12_200_000),
        shipment_vat: rub(2_200_000),
        shipment_vat_rate_code: "22".into(),
        advance_deducted_vat: rub(2_200_000),
        primary_advance_invoice_id: oplan.invoice.id,
        cleared_advance_refs: vec![link("А-108", "2026-04-08")],
        sales_kvo: "01".into(),
        advance_deduction_kvo: "22".into(),
        allocation_key: "slg_01J00000000000000000000001".into(),
        ip_ogrnip: Some("326774600012345".into()),
        ip_ogrnip_date: Some(date("2026-01-15")),
        now_ms: 1_776_643_200_000,
    };
    let mut bad_ccy = clear_input.clone();
    bad_ccy.advance_deducted_vat = Money::new(2_200_000, CurrencyCode::USD).expect("USD");
    let ce = plan_advance_clear_books(&pack, bad_ccy).expect_err("ccy");
    assert!(ce.status == 422 && ce.code == "aifina.tax.currency_mismatch");

    let cp = plan_advance_clear_books(&pack, clear_input).expect("clear plan");
    let pr = cp.advance_deduction_purchase_row.as_ref().unwrap();
    assert_eq!(pr.filing_unit_id, fu);
    let exp_5b = r#"[{"advanceSfDate":"2026-04-08","advanceSfNo":"А-108"}]"#;
    assert_eq!(cp.shipment_invoice.line_5b_advance_sf_jcs, exp_5b);
    assert_eq!(
        cp.sales_row.col_11a_advance_sf_line5b.as_deref(),
        Some("А-108 от 2026-04-08")
    );
    assert_eq!(
        pr.col_7a_shipment_sf_ref.as_deref(),
        Some("412 от 2026-04-20")
    );
    assert_eq!(
        build_col_7a_shipment_ref("412", date("2026-04-20")),
        "412 от 2026-04-20"
    );

    let (r1, r2) = (
        link("А-2025-15", "2025-12-15"),
        link("КСФ-2026-01", "2026-01-14"),
    );
    let ab = build_line_5b_and_col_11a(&[r1.clone(), r2.clone()]).expect("ab");
    assert_eq!(ab, build_line_5b_and_col_11a(&[r2, r1]).expect("ba"));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1000))]

    #[test]
    fn prop_coordinator_multi_recipient_hamilton_permutation_invariance_and_zero_residual(
        s1 in 100_i64..=10_000_000_i64,
        s2 in 100_i64..=10_000_000_i64,
        s3 in 100_i64..=10_000_000_i64,
        is_ap in any::<bool>(),
        rate_num in prop_oneof![Just(22_i64), Just(20_i64), Just(10_i64), Just(7_i64), Just(5_i64)],
    ) {
        let pack = common::candidate_config().expect("pack");
        let coord = RuAdvanceVat76Coordinator::from_pack(&pack).expect("coord");
        let acc = ru_accounts(&pack);
        let (rate_den, total) = (100 + rate_num, s1 + s2 + s3);
        let side = if is_ap { SettlementSide::Ap } else { SettlementSide::Ar };
        let basis = adv_basis(rate_num, rate_den);
        let opened = coord.on_advance_opened(side, rub(total), date("2026-04-01"), Some(&basis), &acc).expect("open");
        let vat_sub = if is_ap { &acc.statutory_ap_advance_vat_code } else { &acc.statutory_ar_advance_vat_code };
        let adv = OpenItem {
            id: PrefixedUlid::generate("oit").expect("oit"),
            org_id: OrgId::generate(),
            book_code: BookScope::Rsbu,
            item_kind: if is_ap { OpenItemKind::ApAdvance } else { OpenItemKind::ArAdvance },
            party_id: PartyId::generate(),
            contract_id: PrefixedUlid::generate("ctr").expect("ctr"),
            agency_principal_party_id: None,
            source_document_id: DocumentId::generate(),
            source_entry_id: JournalEntryId::generate(),
            vat_entry_id: None,
            economic_date: date("2026-04-01"),
            currency: CurrencyCode::RUB,
            fx_settlement_mode: FxSettlementMode::None,
            orig_amount: rub(total),
            open_amount: rub(total),
            orig_bu_base: rub(total),
            open_bu_base: rub(total),
            orig_nu_base: rub(total),
            open_nu_base: rub(total),
            vat_rate_code: Some(format!("{rate_num}/{rate_den}")),
            vat_rate_num: Some(rate_num),
            vat_rate_den: Some(rate_den),
            vat_rounding_mode: Some(RoundingMode::HalfUp),
            vat_subaccount_code: Some(vat_sub.clone()),
            orig_vat: opened.vat_amount,
            open_vat: opened.vat_amount,
            advance_vat_invoice_id: Some(PrefixedUlid::generate("doc").expect("doc")),
            status: OpenItemStatus::Open,
            created_at_ms: 1000,
            updated_at_ms: 1000,
        };
        let (ra, rb, rc) = (recip("oit_A", s1), recip("oit_B", s2), recip("oit_C", s3));
        let p_abc = coord.on_advance_cleared_batch(&adv, &[ra.clone(), rb.clone(), rc.clone()], RoundingMode::HalfUp, &acc).expect("abc");
        let p_cba = coord.on_advance_cleared_batch(&adv, &[rc, rb, ra], RoundingMode::HalfUp, &acc).expect("cba");
        prop_assert_eq!(p_abc.iter().map(|p| p.vat_amount.minor).sum::<i64>(), opened.vat_amount.minor);
        prop_assert_eq!(p_cba.iter().map(|p| p.vat_amount.minor).sum::<i64>(), opened.vat_amount.minor);
        prop_assert_eq!((p_abc[0].vat_amount, p_abc[1].vat_amount, p_abc[2].vat_amount), (p_cba[2].vat_amount, p_cba[1].vat_amount, p_cba[0].vat_amount));
    }
}
