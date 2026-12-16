//! Virtual key-only journal scan and deterministic reverse/forward seeks.
#![forbid(unsafe_code)]
#![cfg(test)]
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, CurrencyCode, OrgId, PrefixedUlid, SessionId, TenantCtx,
    TenantId, WireMoney, canonicalize_jcs_string,
};
use aifina_ports::UiSchemaProvider;
use aifina_studio::{
    adapters::AccountCard,
    domain::{catalog_guard::CatalogGuard, grid_window::*},
};
use serde_json::json;
use std::{collections::BTreeMap, time::Instant};

fn key(n: u32) -> GridCursor {
    GridCursor {
        sort_key: format!("7/2026-03-06/{:020}", 1 + n / 3),
        ulid: PrefixedUlid::from_parts("jln", 1, 0, u64::from(n)).expect("fixture id"),
    }
}

fn fields(count: u32) -> GridWindowFields {
    GridWindowFields {
        snapshot: GridSnapshot {
            query_epoch: 1,
            pinned_watermark: 7,
        },
        rows: (0..count)
            .map(|i| GridRow {
                key: key(i),
                cells: BTreeMap::new(),
            })
            .collect(),
        cursor: None,
        pinned_footer_rows: vec![],
    }
}

#[test]
fn rejects_bad_shapes_duplicate_keys_and_invalid_boundaries() {
    let money = GridCell::Money(WireMoney::new(9_007_199_254_740_993, CurrencyCode::EUR));
    let mut page = fields(512);
    page.pinned_footer_rows
        .push(BTreeMap::from([("debit".into(), money)]));
    page.rows[0].cells = (0..200)
        .map(|n| (n.to_string(), GridCell::Text("cell".into())))
        .collect();
    let full = GridWindowDto::try_from(page.clone()).expect("maximum valid page");
    assert_eq!(
        canonicalize_jcs_string(&full.pinned_footer_rows).expect("footer"),
        r#"[{"debit":{"currency":"EUR","minor":"9007199254740993"}}]"#
    );
    page.rows[0]
        .cells
        .insert("overflow".into(), GridCell::Text(String::new()));
    let mut footer = fields(0);
    footer.pinned_footer_rows = vec![BTreeMap::new(); 3];
    for bad in [page, footer, fields(513)] {
        assert_eq!(
            GridWindowDto::try_from(bad).expect_err("oversize"),
            "grid window exceeds its row or column bound"
        );
    }
    let mut dup = fields(2);
    dup.rows[1].key = key(0);
    let mut reversed = fields(2);
    reversed.rows.reverse();
    let mut wrong = fields(2);
    wrong.cursor = Some(key(2));
    let mut negative = fields(0);
    negative.snapshot.pinned_watermark = -1;
    for bad in [dup, reversed, wrong, negative] {
        assert_eq!(
            GridWindowDto::try_from(bad).expect_err("bad order"),
            "invalid snapshot or keyset order"
        );
    }
}

#[test]
fn sparse_journal_anchors_cover_every_boundary_and_seeded_seek() {
    for (count, anchors) in [(100_000u32, 1249), (150_000, 1874), (1_000_000, 12499)] {
        let snapshot = GridSnapshot {
            query_epoch: 1,
            pinned_watermark: 7,
        };
        let stale = GridSnapshot {
            query_epoch: 2,
            ..snapshot
        };
        let mut index = SeekIndex::new(snapshot);
        let mut recorded = 0;
        let mut previous = None;
        for start in (0..count).step_by(80) {
            let end = start + 80;
            let fields = GridWindowFields {
                snapshot,
                rows: (start..end)
                    .map(|n| GridRow {
                        key: key(n),
                        cells: BTreeMap::new(),
                    })
                    .collect(),
                cursor: (end < count).then(|| key(end - 1)),
                pinned_footer_rows: vec![],
            };
            let window = GridWindowDto::try_from(fields).expect("ordered page");
            let first = &window.rows[0].key;
            if let Some(last) = previous {
                assert!(last < *first);
                assert_eq!(index.at_or_before(snapshot, start), Some((start, &last)));
            }
            index.record(start, &window).expect("anchor");
            previous = window.cursor.clone();
            recorded += u32::from(previous.is_some());
        }
        assert_eq!(recorded, anchors);
        assert!(index.at_or_before(stale, count - 1).is_none());
        let mut seed = 0x519b_u32;
        let mut times = Vec::new();
        for step in 0..200 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let target = match step {
                0 => 0,
                1 => 50_000,
                2 => count - 1,
                3 => 79,
                4 => 80,
                _ => seed % count,
            };
            let now = Instant::now();
            let found = index.at_or_before(snapshot, target);
            times.push(now.elapsed());
            let start = target / 80 * 80;
            if start == 0 {
                assert!(found.is_none());
            } else {
                let (at, cursor) = found.expect("preceding anchor");
                assert_eq!(at, start);
                assert_eq!(
                    cursor.sort_key,
                    format!("7/2026-03-06/{:020}", 1 + (start - 1) / 3)
                );
                assert_eq!(
                    cursor.ulid,
                    PrefixedUlid::from_parts("jln", 1, 0, u64::from(start) - 1).expect("exclusive")
                );
            }
        }
        times.sort_unstable();
        eprintln!(
            "key-only rows={count} anchors={recorded} seeks=200 p50={:?} p95={:?} p99={:?}",
            times[99], times[189], times[197]
        );
    }
}

#[tokio::test]
async fn account_card_enforces_catalog_edges_and_binding() -> Result<(), Box<dyn std::error::Error>>
{
    let ctx = TenantCtx {
        org_id: OrgId::generate(),
        tenant_id: TenantId::generate(),
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        correlation_id: CommandReceiptId::generate(),
        active_role_id: "chief_accountant".into(),
        policy_epoch: 1,
        staff_epoch: 1,
        visible_direction_ids: "*".into(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let mut doc = AccountCard
        .get_ui_schema(&ctx, "ledger.manual_memo")
        .await?;
    assert_eq!(doc.form_key, "ledger.manual_memo");
    assert_eq!(doc.version, 1);
    assert_eq!(
        doc.schema_sha256,
        "e954d5d56f88a77e1cfeeaacc66f7d974a630b675aa14fb5fa1e560bc898ca7a"
    );
    let e = AccountCard
        .get_ui_schema(&ctx, "unknown")
        .await
        .expect_err("unknown");
    assert_eq!(
        (e.status, e.code.as_str()),
        (404, "aifina.studio.unknown_schema")
    );
    let catalog = CatalogGuard::from_schema().expect("catalog");
    doc.schema_json["root"]["children"] = json!([{"id":"child","component":"AfField"}]);
    let e = catalog
        .validate_renderer_document(&doc)
        .expect_err("invalid nesting");
    assert_eq!(
        (e.status, e.code.as_str()),
        (422, "axioma.studio.unallowed_child")
    );
    Ok(())
}
