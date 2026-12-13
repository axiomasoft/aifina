//! Decisions for shipping individually marked goods from accepted inventory.
pub mod packing;
use crate::gs1::parse_kiz;
use aifina_core::{BusinessDate, PrefixedUlid, ProblemDetails, QtyMicro};
use std::collections::{BTreeMap, BTreeSet};

/// Marketplace fulfilment and withdrawal SLA from the organization's shipping profile.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    /// Agent takes custody on confirmed transfer.
    Fbo,
    /// Seller must withdraw before handing over the shipment.
    OzonFbs,
    /// Seller has three working days following shipment.
    WbFbs,
    /// Same withdrawal window for Yandex Market FBS and DBS.
    YandexSellerFulfilled,
}

/// Effective organization calendar day.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DayKind {
    /// Normal working day.
    Working,
    /// Shortened working day.
    Shortened,
    /// Holiday or other non-working day.
    NonWorking,
}

/// Accepted unit and its current register facts, paired with the shipment scan if supplied.
#[derive(Clone, Copy)]
pub struct AcceptedUnit<'a> {
    /// Working cost lot owning this unit.
    pub lot: &'a PrefixedUlid,
    /// GS1 bytes captured at receipt.
    pub accepted: &'a str,
    /// Stored marking state before shipment.
    pub state: &'a str,
    /// Fresh scan for seller fulfilment.
    pub scanned: Option<&'a str>,
}

/// Outcome for one shipment line. Pending withdrawal carries the seller task's due date.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkingDecision {
    /// Confirmed agent custody without a seller task.
    AgentCustody,
    /// Seller withdrawal task with a mandatory deadline.
    SellerWithdrawal(BusinessDate),
}

impl MarkingDecision {
    /// Stable marking register discriminator.
    pub fn state(self) -> &'static str {
        match self {
            Self::AgentCustody => "FBO_AGENT_00005",
            Self::SellerWithdrawal(_) => "FBS_WITHDRAWAL_PENDING",
        }
    }
}

fn invalid(detail: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", detail).with_status(422)
}

/// Validate the accepted units selected for one lot and decide custody and seller duty.
pub fn prepare_shipment(
    lot: &PrefixedUlid,
    qty: QtyMicro,
    units: &[AcceptedUnit<'_>],
    channel: Channel,
    shipment: BusinessDate,
    calendar: &BTreeMap<BusinessDate, DayKind>,
) -> Result<MarkingDecision, ProblemDetails> {
    if units.iter().any(|u| u.state != "IN_STOCK") {
        return Err(ProblemDetails::from_code(
            "aifina.conflict.revision_mismatch",
            "marked unit is no longer in stock",
        ));
    }
    let mut identities = BTreeSet::new();
    for unit in units {
        let (identity, full) =
            parse_kiz(unit.accepted).ok_or_else(|| invalid("invalid accepted KIZ"))?;
        if unit.lot != lot || !identities.insert(identity) {
            return Err(invalid("foreign lot or duplicate accepted KIZ"));
        }
        if channel != Channel::Fbo && (!full || unit.scanned != Some(unit.accepted)) {
            return Err(aifina_core::problem_from_code(
                "aifina.marking.fbs_kiz_scan_required",
                "full scan must match the accepted KIZ",
            ));
        }
    }
    if qty.0 <= 0
        || i64::try_from(identities.len())
            .ok()
            .and_then(|n| n.checked_mul(QtyMicro::SCALE))
            != Some(qty.0)
    {
        return Err(invalid("quantity must match the number of accepted units"));
    }
    match channel {
        Channel::Fbo => Ok(MarkingDecision::AgentCustody),
        Channel::OzonFbs => Ok(MarkingDecision::SellerWithdrawal(shipment)),
        Channel::WbFbs | Channel::YandexSellerFulfilled => {
            let mut due = shipment;
            let mut days = 0;
            while days < 3 {
                due = due
                    .checked_add_days(1)
                    .map_err(|_| invalid("deadline exceeds date range"))?;
                let kind = calendar
                    .get(&due)
                    .ok_or_else(|| invalid("missing organization calendar day"))?;
                if *kind != DayKind::NonWorking {
                    days += 1;
                }
            }
            Ok(MarkingDecision::SellerWithdrawal(due))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gs1::valid_sscc;

    #[test]
    fn custody_and_scan() {
        let lot = PrefixedUlid::from_parts("lot", 1, 0, 0).expect("lot");
        let shipment = BusinessDate::new(2026, 12, 14).expect("shipment");
        let day = |n| shipment.checked_add_days(n).expect("calendar");
        let calendar = BTreeMap::from([
            (day(1), DayKind::Shortened),
            (day(2), DayKind::NonWorking),
            (day(3), DayKind::Working),
            (day(4), DayKind::Working),
        ]);
        let full = "010001234567890521A91B\x1d91key\x1d92sig";
        let unit = AcceptedUnit {
            lot: &lot,
            accepted: full,
            state: "IN_STOCK",
            scanned: None,
        };
        let prepare = |unit, channel| {
            prepare_shipment(
                &lot,
                QtyMicro(QtyMicro::SCALE),
                &[unit],
                channel,
                shipment,
                &calendar,
            )
        };
        let fbo = prepare(unit, Channel::Fbo).expect("confirmed agent transfer");
        assert_eq!(fbo, MarkingDecision::AgentCustody);
        assert_eq!(fbo.state(), "FBO_AGENT_00005");
        let short = AcceptedUnit {
            scanned: Some("010001234567890521A91B"),
            ..unit
        };
        let err = prepare(short, Channel::OzonFbs).expect_err("missing crypto");
        assert_eq!(
            (err.status, err.code.as_str()),
            (422, "aifina.marking.fbs_kiz_scan_required")
        );
        let exact = AcceptedUnit {
            scanned: Some(full),
            ..unit
        };
        for (channel, due) in [(Channel::OzonFbs, shipment), (Channel::WbFbs, day(4))] {
            let pending = prepare(exact, channel).expect("seller withdrawal");
            assert_eq!(pending.state(), "FBS_WITHDRAWAL_PENDING");
            assert_eq!(pending, MarkingDecision::SellerWithdrawal(due));
        }
        let mut gap = calendar.clone();
        gap.remove(&day(2));
        assert!(
            prepare_shipment(
                &lot,
                QtyMicro(QtyMicro::SCALE),
                &[exact],
                Channel::WbFbs,
                shipment,
                &gap
            )
            .is_err()
        );
        let other_tail = AcceptedUnit {
            accepted: "010001234567890521A91B\x1d91k\x1d92other",
            ..unit
        };
        assert!(
            prepare_shipment(
                &lot,
                QtyMicro(2 * QtyMicro::SCALE),
                &[unit, other_tail],
                Channel::Fbo,
                shipment,
                &calendar
            )
            .is_err()
        );
        let other_lot = PrefixedUlid::from_parts("lot", 2, 0, 0).expect("other lot");
        assert!(
            prepare(
                AcceptedUnit {
                    lot: &other_lot,
                    ..unit
                },
                Channel::Fbo
            )
            .is_err()
        );
        let already_shipped = AcceptedUnit {
            state: fbo.state(),
            ..unit
        };
        assert_eq!(
            prepare(already_shipped, Channel::Fbo)
                .expect_err("repeat shipment")
                .status,
            409
        );
        for qty in [0, -QtyMicro::SCALE, QtyMicro::SCALE / 2] {
            assert!(
                prepare_shipment(
                    &lot,
                    QtyMicro(qty),
                    &[unit],
                    Channel::Fbo,
                    shipment,
                    &calendar
                )
                .is_err()
            );
        }
        let wrong_scan = AcceptedUnit {
            scanned: Some(other_tail.accepted),
            ..unit
        };
        assert_eq!(
            prepare(wrong_scan, Channel::OzonFbs)
                .expect_err("different crypto")
                .code,
            err.code
        );
        assert!(valid_sscc("000123456000000012"));
        assert!(!valid_sscc("000123456000000019"));
    }
}
