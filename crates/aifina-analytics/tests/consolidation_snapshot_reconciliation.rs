//! Integration tests for snapshot-pinned multi-currency consolidation reconciliation.
#![forbid(unsafe_code)]

use std::collections::BTreeSet;

use aifina_analytics::{
    consolidation::PerimeterMember,
    consolidation_snapshot::{
        ConsolidationEntry, DetailLevel, EliminationPairRef, EliminationPairStatus, EmptyKind,
        ExcludedEntity, ExclusionReason, IncompleteReason, SnapshotContext, evaluate_snapshot_page,
    },
    drilldown::uri_codec::{DrilldownScope, DrilldownToken},
    planner::query_cost_guard::QueryCostGuard,
    reports::ReportLine,
};
use aifina_core::{
    AccountId, ActorId, BusinessDate, CurrencyCode, DateRange, Money, OrgId, PrefixedUlid, TaxId,
};
use aifina_ledger::domain::coa::{AccountKind, BookScope, LegSide};
use aifina_ports::cqrs::QueryRequest;
use serde_json::json;

type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn guard() -> QueryCostGuard {
    QueryCostGuard {
        max_scan_rows: 10_000,
        max_cells: 50_000,
    }
}

fn req(limit: u32, cursor: Option<String>) -> QueryRequest {
    QueryRequest {
        view_key: "holding.consolidated".into(),
        filters: json!({
            "period": { "start": "2026-03-01", "end": "2026-03-31" }
        }),
        cursor,
        limit,
    }
}

fn make_line(
    org: &OrgId,
    book: BookScope,
    acc: &AccountId,
    seq: u64,
    minor: i64,
    ccy: CurrencyCode,
) -> Res<ReportLine> {
    let z = Money::zero(ccy);
    let amt = Money::new(minor, ccy)?;
    Ok(ReportLine {
        org: org.clone(),
        book,
        committed_seq: seq,
        occurred_on: BusinessDate::new(2026, 3, 15)?,
        entry_seq: seq,
        line_id: PrefixedUlid::from_parts("jrn", 1, 0, seq)?,
        account: acc.clone(),
        kind: AccountKind::Active,
        side: LegSide::Debit,
        party: None,
        contract: None,
        bu: amt,
        nu: z,
        pr: z,
        vr: z,
        transaction: amt,
        quantity: None,
    })
}

fn fixture_orgs() -> (
    OrgId,
    OrgId,
    OrgId,
    OrgId,
    TaxId,
    TaxId,
    AccountId,
    AccountId,
) {
    (
        OrgId::from_parts(1, 0, 1), // A
        OrgId::from_parts(1, 0, 2), // B
        OrgId::from_parts(1, 0, 3), // C (explicitly excluded)
        OrgId::from_parts(1, 0, 9), // virtual elimination entity
        TaxId::from_parts(2, 0, 1),
        TaxId::from_parts(2, 0, 2),
        AccountId::from_parts(3, 0, 1),
        AccountId::from_parts(3, 0, 2),
    )
}

fn base_ctx(policy_epoch: u64, attempt_key: &str, dirs: &[&str]) -> SnapshotContext {
    let (oa, ob, oc, virt, t1, t2, _, _) = fixture_orgs();
    SnapshotContext {
        org_id: oa.clone(),
        book: BookScope::Mgmt,
        direction_ids: dirs.iter().map(|s| (*s).to_owned()).collect(),
        perimeter: vec![
            PerimeterMember {
                org_id: oa,
                filing_unit_id: t1.clone(),
                parent_filing_unit_id: None,
                is_elimination_entity: false,
            },
            PerimeterMember {
                org_id: ob,
                filing_unit_id: t2,
                parent_filing_unit_id: Some(t1.clone()),
                is_elimination_entity: false,
            },
            PerimeterMember {
                org_id: virt,
                filing_unit_id: t1,
                parent_filing_unit_id: None,
                is_elimination_entity: true,
            },
        ],
        excluded_entities: vec![ExcludedEntity {
            org_id: oc,
            reason: ExclusionReason::OutsideConsolidationPerimeter,
            basis: "board-resolution-2026-01".into(),
        }],
        policy_epoch,
        snapshot_id: "snap-consol-2026-03-r1".into(),
        attempt_key: attempt_key.into(),
        last_confirmed_version: Some("v1-confirmed".into()),
        actor: ActorId::from_parts(4, 0, 1),
        watermark: 500,
        hmac_key: [0x5A_u8; 32],
        read_complete: true,
    }
}

/// Builds Z141 dataset:
/// - 100 detail lines × 1000 RUB (`100_000`)
/// - line 101 × 5000 RUB (`5_000`)
/// - 1 pre-aggregated subtotal row × 100000 RUB (must be IGNORED)
/// - 1 confirmed intercompany elimination adjustment `-3_000` RUB (also duplicated to check dedup)
fn build_z141_entries() -> Res<(Vec<ConsolidationEntry>, PrefixedUlid, PrefixedUlid)> {
    let (oa, ob, _, virt, t1, t2, a1, a2) = fixture_orgs();
    let mut entries = Vec::with_capacity(104);
    for seq in 1..=100_u64 {
        let (org, tax, dir) = if seq <= 60 {
            (&oa, &t1, "dir_a")
        } else {
            (&ob, &t2, "dir_b")
        };
        entries.push(ConsolidationEntry {
            filing_unit_id: tax.clone(),
            direction_id: dir.into(),
            line: make_line(org, BookScope::Mgmt, &a1, seq, 1_000, CurrencyCode::RUB)?,
            currency: Some(CurrencyCode::RUB),
            level: DetailLevel::Detail,
            elimination_pair: None,
            authorized: true,
        });
    }
    let line_101_id = PrefixedUlid::from_parts("jrn", 1, 0, 101)?;
    entries.push(ConsolidationEntry {
        filing_unit_id: t2.clone(),
        direction_id: "dir_b".into(),
        line: make_line(&ob, BookScope::Mgmt, &a1, 101, 5_000, CurrencyCode::RUB)?,
        currency: Some(CurrencyCode::RUB),
        level: DetailLevel::Detail,
        elimination_pair: None,
        authorized: true,
    });
    // Pre-aggregated subtotal row MUST NOT be summed.
    entries.push(ConsolidationEntry {
        filing_unit_id: t1.clone(),
        direction_id: "dir_a".into(),
        line: make_line(&oa, BookScope::Mgmt, &a1, 102, 100_000, CurrencyCode::RUB)?,
        currency: Some(CurrencyCode::RUB),
        level: DetailLevel::Subtotal,
        elimination_pair: None,
        authorized: true,
    });
    let pair_id = PrefixedUlid::from_parts("elm", 1, 0, 1)?;
    let pair_ref = EliminationPairRef {
        pair_id: pair_id.clone(),
        member_a: oa,
        member_b: ob,
        status: EliminationPairStatus::Confirmed,
        source_line_ids: vec![
            PrefixedUlid::from_parts("jrn", 1, 0, 1)?,
            line_101_id.clone(),
        ],
    };
    entries.push(ConsolidationEntry {
        filing_unit_id: t1.clone(),
        direction_id: "dir_a".into(),
        line: make_line(
            &virt,
            BookScope::MgmtElim,
            &a2,
            201,
            -3_000,
            CurrencyCode::RUB,
        )?,
        currency: Some(CurrencyCode::RUB),
        level: DetailLevel::Detail,
        elimination_pair: Some(pair_ref.clone()),
        authorized: true,
    });
    // Duplicate of the same elimination pair (e.g. repeated across pages) counted ONCE.
    entries.push(ConsolidationEntry {
        filing_unit_id: t1,
        direction_id: "dir_a".into(),
        line: make_line(
            &virt,
            BookScope::MgmtElim,
            &a2,
            202,
            -3_000,
            CurrencyCode::RUB,
        )?,
        currency: Some(CurrencyCode::RUB),
        level: DetailLevel::Detail,
        elimination_pair: Some(pair_ref),
        authorized: true,
    });
    Ok((entries, pair_id, line_101_id))
}

#[test]
fn z141_full_perimeter_pagination_invariance_and_pair_return() -> Res {
    let (entries, pair_id, line_101_id) = build_z141_entries()?;
    let ctx = base_ctx(7, "att-z141-full", &["*"]);
    let rub = |m| Money::new(m, CurrencyCode::RUB);

    // Check invariance across page sizes 50, 100, 101, 200.
    let mut digests = BTreeSet::new();
    for page_size in [50_u32, 100, 101, 200] {
        let mut cursor = None;
        let mut collected_ids = BTreeSet::new();
        let last_rep = loop {
            let rep =
                evaluate_snapshot_page(&req(page_size, cursor.clone()), &guard(), &ctx, &entries)?;
            assert!(rep.complete);
            assert!(rep.cursor_valid);
            assert_eq!(rep.ignored_subtotal_count, 1);
            assert_eq!(rep.deduplicated_pair_count, 1);
            let r = &rep.currencies[&CurrencyCode::RUB];
            assert_eq!(r.pre_elim_total, Some(rub(105_000)?));
            assert_eq!(r.elim_total, Some(rub(-3_000)?));
            assert_eq!(r.consolidated_total, Some(rub(102_000)?));
            assert!(r.rollup_cube_matched);
            for row in &rep.page_rows {
                assert!(collected_ids.insert(row.line_id.clone()));
            }
            cursor = rep.next_cursor.clone();
            if cursor.is_none() {
                break rep;
            }
        };
        assert_eq!(collected_ids.len(), 102); // 101 detail rows + 1 unique elimination row
        assert!(collected_ids.contains(&line_101_id));
        let rep = last_rep;
        digests.insert(rep.reconciliation_digest.clone().ok_or("missing digest")?);

        // Open elimination pair and navigate back to line 101.
        let pair = &rep.pairs[&pair_id];
        assert_eq!(pair.adjustment, rub(-3_000)?);
        let back_101 = pair
            .source_bookmarks
            .iter()
            .find(|b| b.line_id == line_101_id)
            .ok_or("missing bookmark to line 101")?;
        assert_eq!(back_101.position, 101);
        assert_eq!(back_101.page_number, 100 / page_size as usize + 1);
    }
    assert_eq!(
        digests.len(),
        1,
        "totals and digest must be page-size invariant"
    );

    // Order invariance: reversing entries yields the exact same digest.
    let mut reversed = entries;
    reversed.reverse();
    let rep_rev = evaluate_snapshot_page(&req(100, None), &guard(), &ctx, &reversed)?;
    assert_eq!(
        rep_rev.reconciliation_digest.as_ref(),
        digests.iter().next()
    );
    Ok(())
}

#[test]
fn z142_multicurrency_excluded_c_and_incomplete_guards() -> Res {
    let (mut entries, _, _) = build_z141_entries()?;
    let (oa, ob, oc, virt, t1, t2, a1, a2) = fixture_orgs();
    // Separate USD group = 700 minor.
    entries.push(ConsolidationEntry {
        filing_unit_id: t1.clone(),
        direction_id: "dir_a".into(),
        line: make_line(&oa, BookScope::Mgmt, &a1, 301, 700, CurrencyCode::USD)?,
        currency: Some(CurrencyCode::USD),
        level: DetailLevel::Detail,
        elimination_pair: None,
        authorized: true,
    });
    // Explicitly excluded company C (explained, not summed).
    entries.push(ConsolidationEntry {
        filing_unit_id: t2.clone(),
        direction_id: "dir_c".into(),
        line: make_line(&oc, BookScope::Mgmt, &a1, 401, 999_999, CurrencyCode::RUB)?,
        currency: Some(CurrencyCode::RUB),
        level: DetailLevel::Detail,
        elimination_pair: None,
        authorized: true,
    });
    let ctx = base_ctx(7, "att-z142-ok", &["*"]);
    let rep = evaluate_snapshot_page(&req(200, None), &guard(), &ctx, &entries)?;
    assert!(rep.complete);
    assert_eq!(rep.currencies.len(), 2);
    assert_eq!(
        rep.currencies[&CurrencyCode::RUB].consolidated_total,
        Some(Money::new(102_000, CurrencyCode::RUB)?)
    );
    assert_eq!(
        rep.currencies[&CurrencyCode::USD].consolidated_total,
        Some(Money::new(700, CurrencyCode::USD)?)
    );
    assert_eq!(rep.explained_exclusions.len(), 1);
    assert_eq!(rep.explained_exclusions[0].org_id, oc);
    assert_eq!(
        rep.explained_exclusions[0].reason,
        ExclusionReason::OutsideConsolidationPerimeter
    );

    // 1) Unknown currency on one line -> no full total, no RUB fallback.
    let mut no_ccy = entries.clone();
    no_ccy[0].currency = None;
    let rep_nc = evaluate_snapshot_page(&req(200, None), &guard(), &ctx, &no_ccy)?;
    assert!(!rep_nc.complete);
    assert_eq!(
        rep_nc.incomplete_reason,
        Some(IncompleteReason::UnknownCurrency)
    );
    assert!(
        rep_nc
            .currencies
            .values()
            .all(|c| c.consolidated_total.is_none())
    );

    // 2) Broken / unconfirmed / disputed elimination pair -> no full total.
    for (status, expected_reason) in [
        (
            EliminationPairStatus::Unconfirmed,
            IncompleteReason::EliminationUnconfirmed,
        ),
        (
            EliminationPairStatus::Broken,
            IncompleteReason::EliminationBroken,
        ),
        (
            EliminationPairStatus::Disputed,
            IncompleteReason::EliminationDisputed,
        ),
    ] {
        let mut bad = entries.clone();
        for e in &mut bad {
            if let Some(p) = &mut e.elimination_pair {
                p.status = status;
            }
        }
        let r = evaluate_snapshot_page(&req(200, None), &guard(), &ctx, &bad)?;
        assert!(!r.complete);
        assert_eq!(r.incomplete_reason, Some(expected_reason));
        assert!(
            r.currencies[&CurrencyCode::RUB]
                .consolidated_total
                .is_none()
        );
    }

    // 3) Conflicting duplicate pair amount -> disputed, no full total.
    let mut conflict = entries.clone();
    let bad_pair = EliminationPairRef {
        pair_id: PrefixedUlid::from_parts("elm", 1, 0, 1)?,
        member_a: oa,
        member_b: ob,
        status: EliminationPairStatus::Confirmed,
        source_line_ids: vec![],
    };
    conflict.push(ConsolidationEntry {
        filing_unit_id: t1,
        direction_id: "dir_a".into(),
        line: make_line(
            &virt,
            BookScope::MgmtElim,
            &a2,
            203,
            -3_100,
            CurrencyCode::RUB,
        )?,
        currency: Some(CurrencyCode::RUB),
        level: DetailLevel::Detail,
        elimination_pair: Some(bad_pair),
        authorized: true,
    });
    let rep_cf = evaluate_snapshot_page(&req(200, None), &guard(), &ctx, &conflict)?;
    assert!(!rep_cf.complete);
    assert_eq!(
        rep_cf.incomplete_reason,
        Some(IncompleteReason::EliminationDisputed)
    );
    assert!(
        rep_cf.currencies[&CurrencyCode::RUB]
            .consolidated_total
            .is_none()
    );

    // 4) Empty continuation string rejected cleanly.
    assert_eq!(
        evaluate_snapshot_page(&req(50, Some(String::new())), &guard(), &ctx, &entries),
        Err("ERR_CURSOR_EMPTY")
    );

    // 5) Incomplete read suppresses grand total.
    let mut inc_ctx = ctx.clone();
    inc_ctx.read_complete = false;
    let rep_inc = evaluate_snapshot_page(&req(200, None), &guard(), &inc_ctx, &entries)?;
    assert!(!rep_inc.complete);
    assert_eq!(
        rep_inc.incomplete_reason,
        Some(IncompleteReason::IncompleteRead)
    );
    assert!(
        rep_inc
            .currencies
            .values()
            .all(|c| c.consolidated_total.is_none())
    );

    // 6) Empty dataset yields ConfirmedEmpty with NO RUB fallback.
    let rep_empty = evaluate_snapshot_page(&req(50, None), &guard(), &ctx, &[])?;
    assert!(rep_empty.complete);
    assert_eq!(rep_empty.empty_kind, EmptyKind::ConfirmedEmpty);
    assert!(rep_empty.currencies.is_empty());
    Ok(())
}

#[test]
fn z143_revoked_member_cursor_invalidation_zero_leak_and_rollback() -> Res {
    let (entries, _, _) = build_z141_entries()?;
    let (oa, ob, _, _, _, _, a1, _) = fixture_orgs();
    let ctx_p7 = base_ctx(7, "att-z143-p7", &["*"]);
    let page1 = evaluate_snapshot_page(&req(50, None), &guard(), &ctx_p7, &entries)?;
    let old_cursor = page1.next_cursor.clone().ok_or("expected page1 cursor")?;

    // Grab a direct drill-down link from a B row under epoch 7.
    let page2_p7 = evaluate_snapshot_page(
        &req(50, Some(old_cursor.clone())),
        &guard(),
        &ctx_p7,
        &entries,
    )?;
    let b_row = page2_p7
        .page_rows
        .iter()
        .find(|r| r.org_id == ob)
        .ok_or("expected row for org B")?;
    let b_direct_link = b_row.drilldown_token.clone();

    // Revoke B at policy_epoch 8.
    let ctx_p8 = base_ctx(8, "att-z143-p8", &["dir_a"]);
    let entries_p8: Vec<ConsolidationEntry> = entries
        .iter()
        .cloned()
        .map(|mut e| {
            if e.line.org == ob || e.direction_id == "dir_b" {
                e.authorized = false;
            }
            e
        })
        .collect();

    // Old continuation cursor is invalid after epoch/scope change.
    assert_eq!(
        evaluate_snapshot_page(
            &req(50, Some(old_cursor.clone())),
            &guard(),
            &ctx_p8,
            &entries_p8
        ),
        Err("ERR_CURSOR_EPOCH_CHANGED")
    );

    // Direct link to B is rejected when checked with caller's current scope (org A).
    let wrong_scope = DrilldownScope {
        org: oa.clone(),
        actor: ctx_p8.actor.clone(),
        book: BookScope::Mgmt,
        account: a1,
        currency: CurrencyCode::RUB,
        period: DateRange::new(
            BusinessDate::new(2026, 3, 1)?,
            BusinessDate::new(2026, 3, 31)?,
        )?,
    };
    assert!(DrilldownToken::verify(&b_direct_link, &wrong_scope, &ctx_p8.hmac_key).is_err());

    // Re-open scoped to authorized direction A only -> restricted, NO full total, ZERO leak of B.
    let rep_a = evaluate_snapshot_page(&req(200, None), &guard(), &ctx_p8, &entries_p8)?;
    assert!(!rep_a.complete);
    assert!(rep_a.restricted_scope);
    assert_eq!(
        rep_a.incomplete_reason,
        Some(IncompleteReason::PermissionRevoked)
    );
    assert_eq!(rep_a.empty_kind, EmptyKind::NotEmpty);
    assert_eq!(
        rep_a.deduplicated_pair_count, 0,
        "hidden pair duplicates must not leak through deduplicated_pair_count"
    );
    assert!(
        rep_a.pairs.is_empty(),
        "pairs referencing revoked org B must not be exposed"
    );
    assert_eq!(
        rep_a.page_rows.len(),
        60,
        "MGMT_ELIM rows referencing revoked org B must not appear in page_rows"
    );
    assert!(
        rep_a.page_rows.iter().all(|r| r.book != BookScope::MgmtElim
            && r.org_id != ob
            && r.linked_pair_ids.is_empty())
    );
    let rub_a = &rep_a.currencies[&CurrencyCode::RUB];
    assert!(rub_a.consolidated_total.is_none());
    assert!(rub_a.pre_elim_total.is_none());
    assert!(rub_a.elim_total.is_none());
    assert!(
        rub_a
            .rollup_rows
            .iter()
            .chain(rub_a.cube_rows.iter())
            .all(|g| g.elim_total.minor == 0 && g.consolidated_total.is_none()),
        "ROLLUP/CUBE rows must not leak elimination total for revoked org B"
    );
    let wire = rep_a.to_wire_envelope(&oa, &ctx_p8.actor, "cfo")?;
    let wire_str = serde_json::to_string(&wire)?;
    assert!(
        !wire_str.contains(ob.as_str()),
        "revoked org B must never appear in wire envelope"
    );
    assert!(
        !wire_str.contains("-3000") && !wire_str.contains("MGMT_ELIM"),
        "wire envelope must not leak hidden elimination row or amount"
    );
    assert!(
        !wire_str.contains("102000") && !wire_str.contains("105000") && !wire_str.contains("45000"),
        "wire envelope must not leak hidden total or residual"
    );

    // Order independence: reversing entries so MGMT_ELIM appears before unauthorized B rows
    // must yield the exact same filtered view with zero leak.
    let mut entries_p8_rev = entries_p8.clone();
    entries_p8_rev.reverse();
    let rep_a_rev = evaluate_snapshot_page(&req(200, None), &guard(), &ctx_p8, &entries_p8_rev)?;
    assert_eq!(rep_a_rev.page_rows.len(), 60);
    assert_eq!(rep_a_rev.deduplicated_pair_count, 0);
    assert!(rep_a_rev.pairs.is_empty());
    assert!(
        rep_a_rev.currencies[&CurrencyCode::RUB]
            .rollup_rows
            .iter()
            .chain(rep_a_rev.currencies[&CurrencyCode::RUB].cube_rows.iter())
            .all(|g| g.elim_total.minor == 0 && g.consolidated_total.is_none())
    );

    // Denied/forbidden empty slice vs confirmed empty slice:
    // include authorized MGMT_ELIM rows of pair (A, B) alongside unauthorized B rows.
    let only_denied_plus_pair: Vec<ConsolidationEntry> = entries_p8
        .iter()
        .filter(|e| !e.authorized || e.line.book == BookScope::MgmtElim)
        .cloned()
        .collect();
    let rep_forbidden =
        evaluate_snapshot_page(&req(50, None), &guard(), &ctx_p8, &only_denied_plus_pair)?;
    assert_eq!(rep_forbidden.empty_kind, EmptyKind::Forbidden);
    assert!(!rep_forbidden.complete);
    assert_eq!(rep_forbidden.deduplicated_pair_count, 0);
    assert!(rep_forbidden.page_rows.is_empty());
    assert!(rep_forbidden.pairs.is_empty());
    assert!(rep_forbidden.currencies.is_empty());

    let rep_confirmed_empty = evaluate_snapshot_page(&req(50, None), &guard(), &ctx_p8, &[])?;
    assert_eq!(rep_confirmed_empty.empty_kind, EmptyKind::ConfirmedEmpty);
    assert!(rep_confirmed_empty.complete);
    assert!(rep_confirmed_empty.currencies.is_empty());

    // Return to full rights at epoch 9: old cursor still invalid, fresh request succeeds.
    let ctx_p9 = base_ctx(9, "att-z143-p9-fresh", &["*"]);
    assert_eq!(
        evaluate_snapshot_page(&req(50, Some(old_cursor)), &guard(), &ctx_p9, &entries),
        Err("ERR_CURSOR_EPOCH_CHANGED")
    );
    let rep_full = evaluate_snapshot_page(&req(200, None), &guard(), &ctx_p9, &entries)?;
    assert!(rep_full.complete);
    assert_eq!(
        rep_full.currencies[&CurrencyCode::RUB].consolidated_total,
        Some(Money::new(102_000, CurrencyCode::RUB)?)
    );

    // Rollback check: close grand total while keeping authorized detail rows accessible.
    let rolled_back = rep_full.close_grand_total();
    assert!(!rolled_back.complete);
    assert_eq!(
        rolled_back.incomplete_reason,
        Some(IncompleteReason::GrandTotalClosed)
    );
    let rolled_back_rub = &rolled_back.currencies[&CurrencyCode::RUB];
    assert!(rolled_back_rub.pre_elim_total.is_none());
    assert!(rolled_back_rub.elim_total.is_none());
    assert!(rolled_back_rub.consolidated_total.is_none());
    assert!(!rolled_back_rub.rollup_cube_matched);
    assert!(
        rolled_back_rub
            .rollup_rows
            .iter()
            .chain(rolled_back_rub.cube_rows.iter())
            .all(|g| g.consolidated_total.is_none())
    );
    assert_eq!(rolled_back.page_rows.len(), rep_full.page_rows.len());
    Ok(())
}
