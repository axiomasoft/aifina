//! Primary-document accounting facts, validation and application ports.
#![forbid(unsafe_code)]

pub mod adapters;
pub mod application;
pub mod archive;
pub mod commands;
pub mod handoff;
pub mod model;
pub mod ocr;
pub mod ports;
pub mod posting;
pub mod posting_pipeline;
pub mod posting_sandbox;
pub mod scaled_qty_price;
pub mod storage;
pub mod transaction;
pub mod workbench;

use aifina_core::ProblemDetails;

fn invalid(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", detail.to_string())
}

#[cfg(test)]
mod tests {
    use super::{model::*, posting::*, scaled_qty_price::*};
    use aifina_core::{
        BusinessDate, CurrencyCode, DocumentId, Money, PrefixedUlid, QtyScaled11, RationalRate,
        RoundingMode, WireMoney, canonicalize_jcs_bytes,
    };
    use aifina_ledger::domain::settlement::TaxPeriodLockState;

    fn date(s: &str) -> BusinessDate {
        BusinessDate::parse(s).expect("fixture date")
    }
    fn money(n: i64) -> Money {
        Money::new(n, CurrencyCode::RUB).expect("fixture amount")
    }

    pub(super) fn document() -> PrimaryDocument {
        let totals = Amounts {
            net: money(12_200),
            vat: money(2_684),
            gross: money(14_884),
        };
        let id = DocumentId::parse("doc_01J00000000000000000000001").expect("document identity");
        let line = DocPrimaryLine {
            id: PrefixedUlid::from_parts("lin", 0, 0, 2).expect("line identity"),
            qty_scaled_11: QtyScaled11(2 * QtyScaled11::SCALE),
            price_scaled_11: QtyScaled11(61 * QtyScaled11::SCALE),
            accepted_qty_scaled_11: Some(QtyScaled11(2 * QtyScaled11::SCALE)),
            vat_rate: RationalRate::new(22, 100).expect("fixture rate"),
            rounding: RoundingMode::HalfUp,
            totals,
            traces: vec![LineMarkingTrace {
                id: PrefixedUlid::from_parts("trc", 0, 0, 3).expect("trace identity"),
                code: "LOT-73".into(),
            }],
        };
        PrimaryDocument {
            header: DocPrimaryHeader {
                id,
                kind: PrimaryKind::Transfer,
                economic_date: date("2026-03-29"),
                doc_signed_on: date("2026-03-30"),
                accepted_on: Some(date("2026-03-31")),
                edo_received_on: Some(date("2026-04-01")),
                buyer_accept_code: Some(BuyerAcceptCode::Full),
                minor_exponent: 2,
                totals,
            },
            lines: vec![line],
            advance_invoices: vec![AdvanceInvoiceLink {
                id: PrefixedUlid::from_parts("lnk", 0, 0, 4).expect("link identity"),
                advance_invoice_id: DocumentId::from_parts(0, 0, 5),
                invoice_date: date("2026-02-13"),
                invoice_number: "A-7".into(),
            }],
        }
    }

    #[test]
    fn primary_doc_scaled_qty_and_wire_smoke() {
        let mut doc = document();
        let qty = doc.lines[0].qty_scaled_11;
        let price = doc.lines[0].price_scaled_11;
        assert_eq!(calc_net_minor(qty, price, RoundingMode::HalfUp), Ok(12_200));
        assert_eq!(
            doc.lines[0].amounts_for(qty, CurrencyCode::RUB, 2),
            Ok(doc.header.totals)
        );
        assert_eq!(
            doc.lines[0]
                .amounts_for(qty, CurrencyCode::parse("JPY").expect("JPY"), 0)
                .expect("whole units")
                .net
                .minor,
            122
        );
        let mut whole = doc.lines[0].clone();
        whole.rounding = RoundingMode::WholeUnitHalfUp;
        let yen = whole
            .amounts_for(qty, CurrencyCode::parse("JPY").expect("JPY"), 0)
            .expect("whole yen");
        assert_eq!(
            (yen.net.minor, yen.vat.minor, yen.gross.minor),
            (122, 27, 149)
        );
        assert!(validate_document(&doc).is_ok());
        let bytes = canonicalize_jcs_bytes(&doc).expect("canonical aggregate");
        let wire: serde_json::Value = serde_json::from_slice(&bytes).expect("wire");
        let header = &wire["header"];
        assert_eq!(
            header["totals"]["gross"],
            serde_json::json!({"minor":"14884","currency":"RUB"})
        );
        assert_eq!(header["economic_date"], "2026-03-29");
        assert_eq!(header["doc_signed_on"], "2026-03-30");
        assert_eq!(header["accepted_on"], "2026-03-31");
        assert_eq!(header["edo_received_on"], "2026-04-01");
        assert_eq!(wire["lines"][0]["qty_scaled_11"], "200000000000");
        assert_eq!(wire["lines"][0]["price_scaled_11"], "6100000000000");
        assert_eq!(
            serde_json::from_slice::<PrimaryDocument>(&bytes).expect("round trip"),
            doc
        );
        assert_eq!(WireMoney::from(doc.header.totals.vat).minor, 2_684);
        assert!(serde_json::from_str::<QtyScaled11>("200000000000").is_err());
        assert!(DocumentId::parse("pty_01J00000000000000000000001").is_err());

        let too_wide = QtyScaled11(10_i128.pow(28));
        assert!(calc_net_minor(too_wide, QtyScaled11(0), RoundingMode::Floor).is_err());
        let big = QtyScaled11(too_wide.raw() - 1);
        assert!(calc_net_minor(big, big, RoundingMode::HalfUp).is_err());
        let half_cent = QtyScaled11(QtyScaled11::SCALE / 200);
        assert_eq!(
            calc_net_minor(
                QtyScaled11(QtyScaled11::SCALE),
                half_cent,
                RoundingMode::HalfUp
            ),
            Ok(1)
        );
        assert_eq!(
            calc_net_minor(
                QtyScaled11(QtyScaled11::SCALE),
                half_cent,
                RoundingMode::HalfEven
            ),
            Ok(0)
        );
        doc.header.totals.gross = money(14_885);
        assert!(validate_document(&doc).is_err());
        doc.header.totals.gross = doc.lines[0].totals.gross;
        doc.lines[0].totals.vat.currency = CurrencyCode::USD;
        assert!(validate_document(&doc).is_err());
    }

    #[test]
    fn primary_doc_partial_receipt_quarter_and_cash_limit() {
        let mut doc = document();
        doc.header.buyer_accept_code = Some(BuyerAcceptCode::Partial);
        doc.lines[0].accepted_qty_scaled_11 = Some(QtyScaled11(QtyScaled11::SCALE));
        let mut policy = ReceiptPolicy {
            registration: date("2026-04-02"),
            original_state: TaxPeriodLockState::Open,
            receipt_cutoff_day: 25,
            deduction_years: 3,
            credit: CreditMode::FullCredit,
        };
        let receipt = PrimaryDocRecorder::receipt(&doc, &policy).expect("accepted half");
        assert_eq!(receipt.cost, money(6_100));
        assert!(
            matches!(receipt.vat, ReceiptVat::Deductible(row) if row.period == "2026-Q1" && row.amount == money(1_342))
        );
        doc.header.accepted_on = Some(date("2026-04-01"));
        let receipt = PrimaryDocRecorder::receipt(&doc, &policy).expect("later acceptance");
        assert!(matches!(receipt.vat, ReceiptVat::Deductible(row) if row.period == "2026-Q2"));
        policy.registration = date("2026-03-31");
        assert!(PrimaryDocRecorder::receipt(&doc, &policy).is_err());
        policy.registration = date("2026-04-02");
        policy.credit = CreditMode::NoCredit;
        let receipt = PrimaryDocRecorder::receipt(&doc, &policy).expect("capitalize tax");
        assert_eq!(receipt.cost, money(7_442));
        assert_eq!(
            receipt.lines,
            vec![ReceiptLine {
                line_id: doc.lines[0].id.clone(),
                quantity: QtyScaled11(QtyScaled11::SCALE),
                cost: money(7_442),
            }]
        );
        assert_eq!(receipt.vat, ReceiptVat::IncludedInCost(money(1_342)));
        doc.header.buyer_accept_code = Some(BuyerAcceptCode::Full);
        assert!(PrimaryDocRecorder::receipt(&doc, &policy).is_err());
        assert!(PrimaryDocRecorder::check_cash_limit(money(9_000_000), money(1_000_000)).is_ok());
        assert!(PrimaryDocRecorder::check_cash_limit(money(9_000_001), money(1_000_000)).is_err());
    }
}

pub mod legal_rag;

/// Re-exported pure document lifecycle/derivation engine from `aifina-sdk-documents`.
pub use aifina_sdk_documents as sdk_documents;
