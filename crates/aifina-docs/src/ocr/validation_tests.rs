use super::{
    arithmetic_integrity::{ArithmeticIntegrityChecker, InvoiceOrigin},
    bec_antifraud::BecAntiFraudEngine,
    scan_edo_dedup::{DealIdentity, DedupAction, OriginalSource, ScanEdoDedupEngine},
    supplier_item_matcher::{
        ItemDescription, SupplierItem, SupplierItemMatcher, SupplierItemScope,
    },
};
use crate::model::{Amounts, PrimaryKind};
use aifina_core::{
    BusinessDate, CurrencyCode, Money, OrgId, PartyId, PrefixedUlid, ProblemDetails, QtyScaled11,
    RationalRate, canonicalize_jcs_bytes,
};
use aifina_ports::{OcrCellBox, ocr::BankAccountValidationPort};

struct Catalog<'a>(&'a OrgId, &'a PartyId);
impl BankAccountValidationPort for Catalog<'_> {
    fn is_registered(
        &self,
        org: &OrgId,
        supplier: &PartyId,
        account: &str,
    ) -> Result<bool, ProblemDetails> {
        Ok(org == self.0 && supplier == self.1 && account == "GB82WEST12345698765432")
    }
}

#[test]
fn ocr_validators_sku_dedup_and_wire() {
    let money = |n| Money::new(n, CurrencyCode::RUB).expect("fixture amount");
    let date = |s| BusinessDate::parse(s).expect("fixture date");
    let org = OrgId::from_parts(0, 0, 1);
    let party = PartyId::from_parts(0, 0, 2);
    let mut doc = crate::tests::document();
    doc.header.kind = PrimaryKind::Adjustment;
    doc.header.economic_date = date("2026-01-01");
    let before_cutoff = date("2025-12-31");
    let archival = InvoiceOrigin::ArchivalUkd(before_cutoff);
    let totals = Amounts {
        net: money(101),
        vat: money(20),
        gross: money(121),
    };
    doc.header.totals = totals;
    let line = &mut doc.lines[0];
    line.qty_scaled_11 = QtyScaled11(QtyScaled11::SCALE);
    line.accepted_qty_scaled_11 = Some(line.qty_scaled_11);
    line.price_scaled_11 = QtyScaled11(100_500_000_000);
    line.vat_rate = RationalRate::new(1, 5).expect("one fifth");
    line.totals = totals;
    assert_eq!(
        ArithmeticIntegrityChecker::check(&doc, InvoiceOrigin::Current)
            .expect_err("legacy VAT")
            .detail,
        "LEGACY_VAT_20_IN_2026"
    );
    assert!(ArithmeticIntegrityChecker::check(&doc, archival).is_ok());
    doc.header.totals.gross = money(122);
    assert!(ArithmeticIntegrityChecker::check(&doc, archival).is_err());
    doc.header.totals = totals;
    let wire = canonicalize_jcs_bytes(&doc).expect("JCS");
    let parsed: serde_json::Value = serde_json::from_slice(&wire).expect("wire");
    assert_eq!(parsed["header"]["id"], "doc_01J00000000000000000000001");
    assert_eq!(parsed["lines"][0]["qty_scaled_11"], "100000000000");
    assert_eq!(
        parsed["header"]["totals"]["gross"],
        serde_json::json!({"currency":"RUB","minor":"121"})
    );
    assert_eq!(
        OcrCellBox {
            page_index: 0,
            x_milli: 10,
            y_milli: 20,
            width_milli: 50,
            height_milli: 30
        }
        .ocr_bbox_json()
        .expect("coordinates"),
        r#"{"heightMilli":30,"pageIndex":0,"widthMilli":50,"xMilli":10,"yMilli":20}"#
    );

    let catalog = Catalog(&org, &party);
    assert!(BecAntiFraudEngine::check(&catalog, &org, &party, "GB82WEST12345698765432").is_ok());
    assert_eq!(
        BecAntiFraudEngine::check(&catalog, &org, &party, "GB29NWBK60161331926819")
            .expect_err("changed account")
            .detail,
        "BEC_BANK_ACCOUNT_MISMATCH"
    );

    let scope = |group| SupplierItemScope {
        org: &org,
        supplier: &party,
        okei_group: group,
    };
    let desc = |sku, name| ItemDescription {
        sku,
        gtin: None,
        raw_name: name,
    };
    let item = PrefixedUlid::from_parts("itm", 0, 0, 3).expect("item");
    let other = PrefixedUlid::from_parts("itm", 0, 0, 4).expect("item");
    let candidates = [
        SupplierItem {
            scope: scope("mass"),
            item: &other,
            description: desc(Some("A1"), "Rice"),
        },
        SupplierItem {
            scope: scope("count"),
            item: &item,
            description: desc(Some("A1"), "Rice sack"),
        },
    ];
    let count = scope("count");
    let no_semantic = |_: &str, _: &str| None;
    for printed in [desc(Some("A1"), "unseen alias"), desc(None, "Rice sack")] {
        assert_eq!(
            SupplierItemMatcher::resolve(&count, &printed, &candidates, no_semantic),
            Some(&item)
        );
    }
    assert_eq!(
        SupplierItemMatcher::resolve(
            &count,
            &desc(None, "bag of rice"),
            &candidates,
            |_, alias| {
                assert_eq!(alias, "Rice sack");
                Some(92)
            }
        ),
        Some(&item)
    );
    assert_eq!(
        SupplierItemMatcher::resolve(
            &scope("volume"),
            &desc(Some("A1"), "Rice"),
            &candidates,
            no_semantic
        ),
        None
    );

    let existing = DealIdentity {
        org: &org,
        supplier: &party,
        number: "A-7",
        date: before_cutoff,
        total: money(121),
    };
    let compare = |incoming: &DealIdentity<'_>| {
        ScanEdoDedupEngine::compare(
            incoming,
            OriginalSource::Edo,
            2,
            &existing,
            OriginalSource::Scan,
            &doc.header.id,
        )
    };
    assert_eq!(
        compare(&existing),
        DedupAction::AttachEdoOriginalToExistingRecord(doc.header.id.clone())
    );
    let near = DealIdentity {
        date: date("2026-01-03"),
        total: money(119),
        ..existing
    };
    assert_eq!(
        compare(&near).block_reason(),
        Some("POSSIBLE_DUPLICATE_HARD_BLOCK")
    );
    assert_eq!(
        compare(&DealIdentity {
            total: money(118),
            ..near
        }),
        DedupAction::Distinct
    );
    assert_eq!(
        compare(&DealIdentity {
            date: date("2026-01-04"),
            ..near
        }),
        DedupAction::Distinct
    );
    assert_ne!(
        existing
            .deal_fingerprint_sha256()
            .expect("exact fingerprint"),
        near.deal_fingerprint_sha256().expect("near fingerprint")
    );
}
