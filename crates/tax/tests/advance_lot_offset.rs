//! Z172 advance-lot offset, return restoration, replay deduplication, and revocation tests.

use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, Money, OrgId, SessionId,
    TenantCtx, TenantId,
};
use aifina_tax::domain::advance_offset::{
    AdvanceEventKind, AdvanceLotEvent, reconcile_advance_lot, view_advance_lot,
};

type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn rub(minor: i64) -> Res<Money> {
    Ok(Money::new(minor, CurrencyCode::RUB)?)
}

fn d(y: i16, m: i8, day: i8) -> Res<BusinessDate> {
    Ok(BusinessDate::new(y, m, day)?)
}

fn ctx(dirs: &str) -> TenantCtx {
    TenantCtx {
        org_id: OrgId::from_parts(1, 0, 1),
        actor_id: ActorId::from_parts(1, 0, 2),
        actor_kind: ActorKind::Human,
        tenant_id: TenantId::from_parts(1, 0, 3),
        session_id: SessionId::from_parts(1, 0, 4),
        active_role_id: "chief_accountant".into(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::from_parts(1, 0, 5),
        visible_direction_ids: dirs.into(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}

#[test]
fn z172_advance_offset_return_dedup_revocation_and_pause() -> Res {
    let adv = AdvanceLotEvent {
        event_id: "ev_adv_1".into(),
        source_doc_id: "doc_adv_1".into(),
        lot_id: "lot_z172".into(),
        direction_id: "dir_a".into(),
        event_date: d(2026, 12, 1)?,
        amount: rub(10_000)?,
        event_kind: AdvanceEventKind::AdvanceReceived,
    };
    let ship = AdvanceLotEvent {
        event_id: "ev_ship_1".into(),
        source_doc_id: "doc_ship_1".into(),
        lot_id: "lot_z172".into(),
        direction_id: "dir_a".into(),
        event_date: d(2026, 12, 10)?,
        amount: rub(6_000)?,
        event_kind: AdvanceEventKind::ShipmentApplied,
    };
    let ret = AdvanceLotEvent {
        event_id: "ev_ret_1".into(),
        source_doc_id: "doc_ret_1".into(),
        lot_id: "lot_z172".into(),
        direction_id: "dir_a".into(),
        event_date: d(2026, 12, 15)?,
        amount: rub(2_000)?,
        event_kind: AdvanceEventKind::ShipmentReturned,
    };
    let exp = AdvanceLotEvent {
        event_id: "ev_exp_1".into(),
        source_doc_id: "doc_exp_1".into(),
        lot_id: "lot_z172".into(),
        direction_id: "dir_a".into(),
        event_date: d(2026, 12, 20)?,
        amount: rub(4_000)?,
        event_kind: AdvanceEventKind::ExpenseUnrecognized {
            evaluated_on: d(2026, 12, 20)?,
            missing_condition: "primary_acceptance_missing".into(),
        },
    };

    // Include duplicate shipment and return IDs to verify zero double-offset on replay.
    let events = vec![
        adv.clone(),
        ship.clone(),
        ship.clone(),
        ret.clone(),
        ret,
        exp,
    ];
    let ok = view_advance_lot(
        &ctx("dir_a"),
        "lot_z172",
        CurrencyCode::RUB,
        &events,
        true,
        true,
        true,
    )?;
    assert!(!ok.detail_paused);
    assert!(ok.export_allowed);
    let summary = ok.summary.ok_or("missing summary")?;
    assert_eq!(summary.advance_total, rub(10_000)?);
    assert_eq!(summary.gross_applied, rub(6_000)?);
    assert_eq!(summary.returned_total, rub(2_000)?);
    assert_eq!(summary.net_applied, rub(4_000)?);
    assert_eq!(summary.remaining_advance, rub(6_000)?);
    assert_eq!(
        summary.net_applied.checked_add(summary.remaining_advance)?,
        summary.advance_total
    );
    assert_eq!(summary.unrecognized_expenses.len(), 1);
    assert_eq!(
        summary.unrecognized_expenses[0].missing_condition,
        "primary_acceptance_missing"
    );

    // Revoked right before opening document hides lines and export (403).
    let revoked = view_advance_lot(
        &ctx("dir_a"),
        "lot_z172",
        CurrencyCode::RUB,
        &events,
        false,
        false,
        true,
    )
    .err()
    .ok_or("revoked role must be denied")?;
    assert_eq!(
        (revoked.status, revoked.code.as_str()),
        (403, "aifina.authz.access_denied")
    );

    // Foreign direction hides lines and export (403).
    let foreign = view_advance_lot(
        &ctx("dir_b"),
        "lot_z172",
        CurrencyCode::RUB,
        &events,
        true,
        true,
        true,
    )
    .err()
    .ok_or("foreign direction must be denied")?;
    assert_eq!(
        (foreign.status, foreign.code.as_str()),
        (403, "aifina.authz.access_denied")
    );

    // Return check: pausing detail hides rows/export while preserving verifiable audit_ref.
    let paused = view_advance_lot(
        &ctx("dir_a"),
        "lot_z172",
        CurrencyCode::RUB,
        &events,
        true,
        true,
        false,
    )?;
    assert!(paused.detail_paused);
    assert!(!paused.export_allowed);
    assert!(paused.summary.is_none());
    assert!(paused.chain_events.is_empty());
    assert_eq!(paused.audit_ref, ok.audit_ref);

    // Over-offset and over-return fail closed (422).
    let over_ship = AdvanceLotEvent {
        event_id: "ev_ship_over".into(),
        amount: rub(11_000)?,
        ..ship
    };
    let e_over = reconcile_advance_lot("lot_z172", CurrencyCode::RUB, &[adv.clone(), over_ship])
        .err()
        .ok_or("over offset must fail")?;
    assert_eq!(
        (e_over.status, e_over.code.as_str()),
        (422, "aifina.tax.advance_over_offset")
    );

    let over_ret = AdvanceLotEvent {
        event_id: "ev_ret_over".into(),
        amount: rub(3_000)?,
        event_kind: AdvanceEventKind::ShipmentReturned,
        ..adv.clone()
    };
    let e_ret = reconcile_advance_lot("lot_z172", CurrencyCode::RUB, &[adv, over_ret])
        .err()
        .ok_or("over return must fail")?;
    assert_eq!(
        (e_ret.status, e_ret.code.as_str()),
        (422, "aifina.tax.return_exceeds_applied")
    );
    Ok(())
}
