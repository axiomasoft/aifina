//! Real SQLite 3.54 STRICT integration tests for `holding_snapshot` (B51b: Z141, Z142, Z143, rollback).

use std::collections::{BTreeMap, BTreeSet};

use aifina_analytics::{
    consolidation_snapshot::{EmptyKind, ExcludedEntity, ExclusionReason, IncompleteReason},
    drilldown::uri_codec::{DrilldownScope, DrilldownToken},
    planner::query_cost_guard::QueryCostGuard,
};
use aifina_core::{AccountId, ActorId, BusinessDate, CurrencyCode, DateRange, OrgId, PrefixedUlid};
use aifina_ledger::domain::coa::BookScope;
use aifina_ports::cqrs::QueryRequest;
use aifina_schema_gen::{DualDbDdlCompiler, baseline_table_specs};
use rusqlite::{Connection, params};
use serde_json::json;

use super::{
    ConsolidatedSnapshotQuery, DEFAULT_MAX_SCAN_ROWS, query_consolidated_snapshot,
    query_consolidated_snapshot_in_tx,
};
use crate::adapters::{
    holding::{IcmrPairRow, PerimeterRow, insert_icmr_pair, upsert_perimeter},
    schema_upgrade,
};

type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn id(prefix: &str, n: u64) -> Res<PrefixedUlid> {
    Ok(PrefixedUlid::from_parts(prefix, 26, 0, n)?)
}

fn org(n: u64) -> OrgId {
    OrgId::from_parts(26, 0, n)
}

fn open_schema() -> Res<Connection> {
    let mut db = Connection::open_in_memory()?;
    db.pragma_update(None, "foreign_keys", true)?;
    let tx = db.transaction()?;
    for spec in baseline_table_specs() {
        tx.execute_batch(&DualDbDdlCompiler::compile_sqlite_strict(&spec)?)?;
    }
    schema_upgrade::migration_ingest(&tx)?;
    tx.commit()?;
    Ok(db)
}

fn seed_org_and_fu(
    tx: &Connection,
    o: &OrgId,
    kind: &str,
    name: &str,
    fu: Option<(
        &PrefixedUlid,
        &PrefixedUlid,
        &PrefixedUlid,
        &PrefixedUlid,
        &PrefixedUlid,
    )>,
) -> Res {
    tx.execute(
        "INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) \
         VALUES(?1,1,?2,'jur_01','RUB',?3,1,'ACTIVE','{}')",
        params![o.as_str(), name, kind],
    )?;
    if let Some((ten, jur, pkg, fu_id, idx_id)) = fu {
        let sha64 = "0".repeat(64);
        let inst = id(
            "tax",
            200 + idx_id.as_str().bytes().last().unwrap_or(1) as u64,
        )?;
        let reg = id(
            "tax",
            300 + idx_id.as_str().bytes().last().unwrap_or(1) as u64,
        )?;
        tx.execute(
            "INSERT INTO tax_pack_install(id,tenant_id,org_id,pack_code,jurisdiction_id,semver,content_sha256,signature_ed25519,status,installed_at_ms,package_id,manifest_jcs,pack_data_jcs,pack_bytes,trust_state_jcs) \
             VALUES(?1,?2,?3,'PACK',?4,'1.0.0',?5,'sig','ACTIVE',1,?6,'{}','{}',X'00','{}')",
            params![inst.as_str(), ten.as_str(), o.as_str(), jur.as_str(), &sha64, pkg.as_str()],
        )?;
        tx.execute(
            "INSERT INTO tax_regime(id,created_at,code,name_i18n,payer_kinds,compatible_with,org_id,pack_install_id,jurisdiction_id,name,tax_family,accounting_basis,deduction_mode,filing_cadence,valid_from,recorded_at_ms,config_json) \
             VALUES(?1,1,'STD','{}','[]','[]',?2,?3,?4,'Std','INDIRECT_VAT_GST','ACCRUAL','FULL_CREDIT','QUARTERLY','2026-01-01',1,'{}')",
            params![reg.as_str(), o.as_str(), inst.as_str(), jur.as_str()],
        )?;
        tx.execute(
            "INSERT INTO tax_filing_unit(id,tenant_id,org_id,parent_filing_unit_id,jurisdiction_id,regime_id,reporting_currency,reporting_exponent,effective_from,recorded_at_ms,coa_profile_ref) \
             VALUES(?1,?2,?3,NULL,?4,?5,'RUB',2,'2026-01-01',1,'prof_default')",
            params![fu_id.as_str(), ten.as_str(), o.as_str(), jur.as_str(), reg.as_str()],
        )?;
    }
    Ok(())
}

fn seed_acc(tx: &Connection, o: &OrgId, n: u64, code: &str, ccy: &str) -> Res<PrefixedUlid> {
    let (acc, ver) = (id("acc", n)?, id("acc", 1_000 + n)?);
    tx.execute(
        "INSERT INTO fin_account(id,org_id,created_at,code,kind,currency,opened_on,book_scope) \
         VALUES(?1,?2,1,?3,'active_passive',?4,'2026-01-01','SHARED')",
        params![acc.as_str(), o.as_str(), code, ccy],
    )?;
    tx.execute(
        "INSERT INTO fin_account_version(id,org_id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at,is_pre_tax_profit) \
         VALUES(?1,?2,1,?3,?4,'balance','active_passive',1,'{}','/','2026-01-01',1,0)",
        params![ver.as_str(), o.as_str(), acc.as_str(), code],
    )?;
    Ok(ver)
}

struct SeedLine<'a> {
    org: &'a OrgId,
    eid: &'a PrefixedUlid,
    lid: &'a PrefixedUlid,
    offset_lid: &'a PrefixedUlid,
    book: &'a str,
    acc_ver: &'a PrefixedUlid,
    offset_ver: &'a PrefixedUlid,
    side: &'a str,
    amt: i64,
    ccy: &'a str,
    day: &'a str,
}

fn seed_line(tx: &Connection, line: SeedLine<'_>) -> Res {
    let other_side = if line.side == "debit" {
        "credit"
    } else {
        "debit"
    };
    tx.execute(
        "INSERT INTO fin_journal_entry(id,org_id,created_at,seal_entry_id,book_code,occurred_on,posting_period,posted_at,description,entry_kind,is_red_storno,posted_by,functional_currency,recon_bridge_code) \
         VALUES(?1,?2,1,?1,?3,?4,'2026-03',1,'seed','regular',0,'usr_01',?5,'IDENTICAL')",
        params![
            line.eid.as_str(),
            line.org.as_str(),
            line.book,
            line.day,
            line.ccy
        ],
    )?;
    tx.execute(
        "INSERT INTO fin_journal_line(id,org_id,created_at,entry_id,book_code,line_no,side,account_version_id,amount_minor,currency,base_amount_minor,qty_micro,is_red_storno,is_sensitive_entry,nu_amount_minor,recon_bridge_code) \
         VALUES(?1,?2,1,?3,?4,1,?5,?6,?7,?8,?7,0,0,0,0,'IDENTICAL')",
        params![
            line.lid.as_str(),
            line.org.as_str(),
            line.eid.as_str(),
            line.book,
            line.side,
            line.acc_ver.as_str(),
            line.amt,
            line.ccy
        ],
    )?;
    tx.execute(
        "INSERT INTO fin_journal_line(id,org_id,created_at,entry_id,book_code,line_no,side,account_version_id,amount_minor,currency,base_amount_minor,qty_micro,is_red_storno,is_sensitive_entry,nu_amount_minor,recon_bridge_code) \
         VALUES(?1,?2,1,?3,?4,2,?5,?6,?7,?8,?7,0,0,0,0,'IDENTICAL')",
        params![
            line.offset_lid.as_str(),
            line.org.as_str(),
            line.eid.as_str(),
            line.book,
            other_side,
            line.offset_ver.as_str(),
            line.amt,
            line.ccy
        ],
    )?;
    tx.execute(
        "INSERT INTO fin_entry_seal(org_id,entry_id,sealed_at,sealed_by) VALUES(?1,?2,1,'usr_01')",
        params![line.org.as_str(), line.eid.as_str()],
    )?;
    Ok(())
}

fn req(limit: u32, cursor: Option<String>) -> QueryRequest {
    QueryRequest {
        view_key: "holding.consolidated".into(),
        filters: json!({"period": {"start": "2026-03-01", "end": "2026-03-31"}}),
        cursor,
        limit,
    }
}

fn guard() -> QueryCostGuard {
    QueryCostGuard {
        max_scan_rows: 10_000,
        max_cells: 50_000,
    }
}

struct Fixture {
    db: Connection,
    virt: OrgId,
    org_a: OrgId,
    org_b: OrgId,
    org_c: OrgId,
    pair_id: PrefixedUlid,
    line_101: PrefixedUlid,
    line_b1: PrefixedUlid,
    subtotal_eid: PrefixedUlid,
    actor: ActorId,
    hmac_key: [u8; 32],
}

fn setup_fixture() -> Res<Fixture> {
    let mut db = open_schema()?;
    let tx = db.transaction()?;
    let (virt, org_a, org_b, org_c) = (org(1), org(2), org(3), org(4));
    let (jur, pkg, ten) = (id("tax", 1)?, id("reg", 1)?, id("ten", 1)?);
    let (fu_a, fu_b) = (id("tax", 10)?, id("tax", 11)?);
    let (i1, i2) = (id("tax", 51)?, id("tax", 52)?);
    let sha64 = "0".repeat(64);
    tx.execute(
        "INSERT INTO tax_jurisdiction(id,iso_code,level,name,currency_code,valid_from) VALUES(?1,'XX','COUNTRY','J1','RUB','2026-01-01')",
        [jur.as_str()],
    )?;
    tx.execute(
        "INSERT INTO regc_package(id,created_at,version,channel,scope,content_schema_version,signature_meta,manifest_hash,pack_kind) VALUES(?1,1,'1.0','stable','tax',1,'{}',?2,'tax')",
        params![pkg.as_str(), &sha64],
    )?;
    seed_org_and_fu(&tx, &virt, "VIRTUAL_ELIMINATION", "Group", None)?;
    seed_org_and_fu(
        &tx,
        &org_a,
        "LEGAL_ENTITY",
        "Company A",
        Some((&ten, &jur, &pkg, &fu_a, &i1)),
    )?;
    seed_org_and_fu(
        &tx,
        &org_b,
        "LEGAL_ENTITY",
        "Company B",
        Some((&ten, &jur, &pkg, &fu_b, &i2)),
    )?;
    seed_org_and_fu(&tx, &org_c, "LEGAL_ENTITY", "Company C", None)?;

    let eff = BusinessDate::new(2026, 1, 1)?;
    for (n, mem, par, el) in [
        (1, &virt, None, true),
        (2, &org_a, None, false),
        (3, &org_b, Some(fu_a.clone()), false),
    ] {
        upsert_perimeter(
            &tx,
            &PerimeterRow {
                ids: (id("grp", n)?, virt.clone(), mem.clone(), fu_a.clone()),
                parent_filing_unit_id: par,
                meta: (CurrencyCode::RUB, el, eff),
            },
        )?;
    }

    let acc_a = seed_acc(&tx, &org_a, 1, "90.01", "RUB")?;
    let acc_a_off = seed_acc(&tx, &org_a, 11, "62.01", "RUB")?;
    let acc_a_usd = seed_acc(&tx, &org_a, 2, "90.01.USD", "USD")?;
    let acc_a_usd_off = seed_acc(&tx, &org_a, 12, "62.01.USD", "USD")?;
    let acc_b = seed_acc(&tx, &org_b, 3, "90.01", "RUB")?;
    let acc_b_off = seed_acc(&tx, &org_b, 13, "62.01", "RUB")?;
    let acc_v = seed_acc(&tx, &virt, 4, "90.01", "RUB")?;
    let acc_v_off = seed_acc(&tx, &virt, 14, "62.01", "RUB")?;

    // 100 detail lines x 1000 RUB across A (60) and B (40).
    let mut line_b1 = id("jrn", 999)?;
    for i in 1..=100u64 {
        let eid = id("jrn", i)?;
        let lid = id("jrn", 10_000 + i)?;
        let off_lid = id("jrn", 20_000 + i)?;
        let (target_org, acc, off) = if i <= 60 {
            (&org_a, &acc_a, &acc_a_off)
        } else {
            (&org_b, &acc_b, &acc_b_off)
        };
        if i == 61 {
            line_b1 = lid.clone();
        }
        seed_line(
            &tx,
            SeedLine {
                org: target_org,
                eid: &eid,
                lid: &lid,
                offset_lid: &off_lid,
                book: "MGMT",
                acc_ver: acc,
                offset_ver: off,
                side: "debit",
                amt: 1_000,
                ccy: "RUB",
                day: "2026-03-10",
            },
        )?;
    }
    // Line 101: 5000 RUB in Company A.
    let line_101 = id("jrn", 10_101)?;
    seed_line(
        &tx,
        SeedLine {
            org: &org_a,
            eid: &id("jrn", 101)?,
            lid: &line_101,
            offset_lid: &id("jrn", 20_101)?,
            book: "MGMT",
            acc_ver: &acc_a,
            offset_ver: &acc_a_off,
            side: "debit",
            amt: 5_000,
            ccy: "RUB",
            day: "2026-03-15",
        },
    )?;
    // Separate subtotal entry of 100000 RUB (must be ignored).
    let subtotal_eid = id("jrn", 102)?;
    seed_line(
        &tx,
        SeedLine {
            org: &org_a,
            eid: &subtotal_eid,
            lid: &id("jrn", 10_102)?,
            offset_lid: &id("jrn", 20_102)?,
            book: "MGMT",
            acc_ver: &acc_a,
            offset_ver: &acc_a_off,
            side: "debit",
            amt: 100_000,
            ccy: "RUB",
            day: "2026-03-16",
        },
    )?;
    // Separate USD group line of 700 USD.
    seed_line(
        &tx,
        SeedLine {
            org: &org_a,
            eid: &id("jrn", 103)?,
            lid: &id("jrn", 10_103)?,
            offset_lid: &id("jrn", 20_103)?,
            book: "MGMT",
            acc_ver: &acc_a_usd,
            offset_ver: &acc_a_usd_off,
            side: "debit",
            amt: 700,
            ccy: "USD",
            day: "2026-03-17",
        },
    )?;

    // Confirmed elimination pair -3000 RUB in virtual org (MGMT_ELIM).
    let pair_id = id("grp", 50)?;
    insert_icmr_pair(
        &tx,
        &IcmrPairRow {
            ids: (pair_id.clone(), virt.clone(), id("icm", 1)?, None),
            keys: (
                "2026-03".into(),
                "TURNOVER_AND_TAX".into(),
                "MATCHED_EXACT".into(),
            ),
            orgs: ((org_a.clone(), org_b.clone()), (fu_a.clone(), fu_b)),
            currency: CurrencyCode::RUB,
            amounts: [3_000, 0, 3_000, 0, 0, 0, 0],
        },
    )?;
    let elim_eid = id("jrn", 200)?;
    seed_line(
        &tx,
        SeedLine {
            org: &virt,
            eid: &elim_eid,
            lid: &id("jrn", 10_200)?,
            offset_lid: &id("jrn", 20_200)?,
            book: "MGMT_ELIM",
            acc_ver: &acc_v,
            offset_ver: &acc_v_off,
            side: "credit",
            amt: 3_000,
            ccy: "RUB",
            day: "2026-03-31",
        },
    )?;
    tx.execute(
        "INSERT INTO grp_vgo_elimination(id,org_id,snapshot_id,prior_snapshot_reversal_id,ic_pair_id,posting_period,vgo_class,book_code,eliminated_entry_id,payload_sha256_hex,auto_reverse_on,created_at_ms) \
         VALUES(?1,?2,?3,NULL,?4,'2026-03','TURNOVER_AND_TAX','MGMT_ELIM',?5,?6,NULL,100)",
        params![
            id("grp", 60)?.as_str(),
            virt.as_str(),
            id("grp", 61)?.as_str(),
            pair_id.as_str(),
            elim_eid.as_str(),
            &sha64,
        ],
    )?;
    tx.commit()?;
    Ok(Fixture {
        db,
        virt,
        org_a,
        org_b,
        org_c,
        pair_id,
        line_101,
        line_b1,
        subtotal_eid,
        actor: ActorId::from_parts(26, 0, 77),
        hmac_key: [0x5A; 32],
    })
}

fn base_query(f: &Fixture, policy_epoch: u64) -> ConsolidatedSnapshotQuery {
    let mut dirs = BTreeSet::new();
    dirs.insert("*".into());
    let mut pair_sources = BTreeMap::new();
    pair_sources.insert(f.pair_id.clone(), vec![f.line_101.clone()]);
    let mut subtotals = BTreeSet::new();
    subtotals.insert(f.subtotal_eid.clone());
    ConsolidatedSnapshotQuery {
        virtual_org_id: f.virt.clone(),
        book: BookScope::Mgmt,
        posting_period: "2026-03".into(),
        actor_id: f.actor.clone(),
        policy_epoch,
        direction_ids: dirs,
        authorized_org_ids: None,
        org_directions: BTreeMap::new(),
        excluded_entities: vec![ExcludedEntity {
            org_id: f.org_c.clone(),
            reason: ExclusionReason::OutsideConsolidationPerimeter,
            basis: "policy-2026-excl-c".into(),
        }],
        subtotal_entry_ids: subtotals,
        snapshot_id: "snap-b51b-1".into(),
        attempt_key: "att-b51b-1".into(),
        last_confirmed_version: Some("v1".into()),
        watermark: 500,
        hmac_key: f.hmac_key,
        max_scan_rows: DEFAULT_MAX_SCAN_ROWS,
        force_incomplete_read: false,
        unknown_currency_line_ids: BTreeSet::new(),
        pair_source_lines: pair_sources,
        account_codes: Some(
            ["90.01".to_owned(), "90.01.USD".to_owned()]
                .into_iter()
                .collect(),
        ),
    }
}

#[test]
fn z141_sqlite_snapshot_pagination_subtotal_and_pair_bookmark() -> Res {
    let f = setup_fixture()?;
    let q = base_query(&f, 7);

    // Autocommit is rejected by the strict _in_tx entry point.
    let ac_err = query_consolidated_snapshot_in_tx(&f.db, &q, &req(50, None), &guard())
        .expect_err("autocommit must fail");
    assert_eq!(ac_err.status, 500);

    let mut digests = BTreeSet::new();
    for page_size in [50u32, 100, 101, 200] {
        let mut cursor = None;
        let mut seen_ids = BTreeSet::new();
        let last;
        loop {
            let rep = query_consolidated_snapshot(&f.db, &q, &req(page_size, cursor), &guard())?;
            assert!(rep.complete);
            assert_eq!(rep.ignored_subtotal_count, 1);
            for row in &rep.page_rows {
                assert!(seen_ids.insert(row.line_id.clone()));
            }
            let rub = &rep.currencies[&CurrencyCode::RUB];
            assert_eq!(rub.pre_elim_total.map(|m| m.minor), Some(105_000));
            assert_eq!(rub.elim_total.map(|m| m.minor), Some(-3_000));
            assert_eq!(rub.consolidated_total.map(|m| m.minor), Some(102_000));
            assert!(rub.rollup_cube_matched);
            let usd = &rep.currencies[&CurrencyCode::USD];
            assert_eq!(usd.consolidated_total.map(|m| m.minor), Some(700));
            digests.insert(rep.reconciliation_digest.clone().ok_or("missing digest")?);
            cursor = rep.next_cursor.clone();
            if cursor.is_none() {
                last = rep;
                break;
            }
        }
        // 101 RUB + 1 USD + 1 MGMT_ELIM = 103 detail rows (subtotal ignored).
        assert_eq!(seen_ids.len(), 103);
        let pair = &last.pairs[&f.pair_id];
        let bm = &pair.source_bookmarks[0];
        assert_eq!(bm.line_id, f.line_101);
        assert_eq!(bm.page_number, (bm.position - 1) / (page_size as usize) + 1);
    }
    assert_eq!(digests.len(), 1);
    Ok(())
}

#[test]
fn z142_sqlite_unknown_currency_disputed_pair_incomplete_and_empty() -> Res {
    let f = setup_fixture()?;

    // 1. Unknown currency on one line removes full total (never defaults to RUB).
    let mut q_ccy = base_query(&f, 7);
    q_ccy.unknown_currency_line_ids.insert(f.line_101.clone());
    let rep_ccy = query_consolidated_snapshot(&f.db, &q_ccy, &req(200, None), &guard())?;
    assert!(!rep_ccy.complete);
    assert_eq!(
        rep_ccy.incomplete_reason,
        Some(IncompleteReason::UnknownCurrency)
    );
    assert!(
        rep_ccy
            .currencies
            .values()
            .all(|c| c.consolidated_total.is_none())
    );

    // 2. Empty continuation cursor rejected with 422.
    let err_empty = query_consolidated_snapshot(
        &f.db,
        &base_query(&f, 7),
        &req(50, Some(String::new())),
        &guard(),
    )
    .expect_err("empty cursor must fail");
    assert_eq!(err_empty.status, 422);
    assert_eq!(err_empty.code, "ERR_CURSOR_EMPTY");

    // 3. Truncated read marks IncompleteRead and suppresses grand totals.
    let mut q_trunc = base_query(&f, 7);
    q_trunc.max_scan_rows = 10;
    let rep_trunc = query_consolidated_snapshot(&f.db, &q_trunc, &req(50, None), &guard())?;
    assert!(!rep_trunc.complete);
    assert_eq!(
        rep_trunc.incomplete_reason,
        Some(IncompleteReason::IncompleteRead)
    );
    assert!(
        rep_trunc
            .currencies
            .values()
            .all(|c| c.consolidated_total.is_none())
    );

    // 4. Disputed pair (UNRESOLVED_DIFF) removes grand total.
    f.db.execute(
        "UPDATE grp_intercompany_pair SET match_status='UNRESOLVED_DIFF' WHERE org_id=?1 AND id=?2",
        params![f.virt.as_str(), f.pair_id.as_str()],
    )?;
    let rep_disp =
        query_consolidated_snapshot(&f.db, &base_query(&f, 7), &req(200, None), &guard())?;
    assert!(!rep_disp.complete);
    assert_eq!(
        rep_disp.incomplete_reason,
        Some(IncompleteReason::EliminationDisputed)
    );
    assert!(
        rep_disp
            .currencies
            .values()
            .all(|c| c.consolidated_total.is_none())
    );

    // 5. Confirmed empty period has empty currencies (no RUB fallback).
    let mut q_empty = base_query(&f, 7);
    q_empty.posting_period = "2026-04".into();
    let req_empty = QueryRequest {
        view_key: "holding.consolidated".into(),
        filters: json!({"period": {"start": "2026-04-01", "end": "2026-04-30"}}),
        cursor: None,
        limit: 50,
    };
    let rep_empty = query_consolidated_snapshot(&f.db, &q_empty, &req_empty, &guard())?;
    assert!(rep_empty.complete);
    assert_eq!(rep_empty.empty_kind, EmptyKind::ConfirmedEmpty);
    assert!(rep_empty.currencies.is_empty());
    Ok(())
}

#[test]
fn z143_sqlite_revoked_member_cursor_leak_guard_and_rollback() -> Res {
    let f = setup_fixture()?;
    let q_p7 = base_query(&f, 7);
    let page1 = query_consolidated_snapshot(&f.db, &q_p7, &req(50, None), &guard())?;
    let old_cursor = page1.next_cursor.clone().ok_or("expected next cursor")?;
    let b_page = query_consolidated_snapshot(&f.db, &q_p7, &req(200, None), &guard())?;
    let b_token = b_page
        .page_rows
        .iter()
        .find(|r| r.line_id == f.line_b1)
        .ok_or("missing B row")?
        .drilldown_token
        .clone();

    // Revoke B (policy_epoch 7 -> 8).
    let mut only_a = BTreeSet::new();
    only_a.insert(f.org_a.clone());
    let mut q_p8 = base_query(&f, 8);
    q_p8.authorized_org_ids = Some(only_a);
    let err_epoch =
        query_consolidated_snapshot(&f.db, &q_p8, &req(50, Some(old_cursor.clone())), &guard())
            .expect_err("old cursor must fail after epoch change");
    assert_eq!(err_epoch.status, 409);
    assert_eq!(err_epoch.code, "ERR_CURSOR_EPOCH_CHANGED");
    let wrong_scope = DrilldownScope {
        org: f.org_a.clone(),
        actor: f.actor.clone(),
        book: BookScope::Mgmt,
        account: AccountId::from_parts(26, 0, 1),
        currency: CurrencyCode::RUB,
        period: DateRange::new(
            BusinessDate::new(2026, 3, 1)?,
            BusinessDate::new(2026, 3, 31)?,
        )?,
    };
    assert!(DrilldownToken::verify(&b_token, &wrong_scope, &f.hmac_key).is_err());

    for page_size in [50u32, 200] {
        let mut cursor = None;
        let mut seen_a = 0usize;
        loop {
            let rep_a =
                query_consolidated_snapshot(&f.db, &q_p8, &req(page_size, cursor), &guard())?;
            assert!(!rep_a.complete);
            assert!(rep_a.restricted_scope);
            assert_eq!(
                rep_a.incomplete_reason,
                Some(IncompleteReason::PermissionRevoked)
            );
            assert!(rep_a.pairs.is_empty());
            assert_eq!(rep_a.deduplicated_pair_count, 0);
            assert!(
                rep_a
                    .page_rows
                    .iter()
                    .all(|r| r.book != BookScope::MgmtElim && r.org_id == f.org_a)
            );
            for rec in rep_a.currencies.values() {
                assert!(rec.pre_elim_total.is_none());
                assert!(rec.elim_total.is_none());
                assert!(rec.consolidated_total.is_none());
                assert!(
                    rec.rollup_rows
                        .iter()
                        .chain(rec.cube_rows.iter())
                        .all(|g| g.elim_total.minor == 0 && g.consolidated_total.is_none())
                );
            }
            let wire = rep_a.to_wire_envelope(&f.virt, &f.actor, "cfo")?;
            let serialized = serde_json::to_string(&wire)?;
            assert!(!serialized.contains(f.org_b.as_str()));
            assert!(!serialized.contains(f.pair_id.as_str()));
            assert!(!serialized.contains("MGMT_ELIM"));
            assert!(!serialized.contains("-3000"));
            assert!(!serialized.contains("\"102000\""));
            assert!(!serialized.contains("\"105000\""));
            seen_a += rep_a.page_rows.len();
            cursor = rep_a.next_cursor.clone();
            if cursor.is_none() {
                break;
            }
        }
        // 60 detail rows (1000) + line 101 (5000) + 1 USD line (700); subtotal and A-B MGMT_ELIM excluded.
        assert_eq!(seen_a, 62);
    }

    // Forbidden-only scope (both empty and virtual-org-only) is distinct from ConfirmedEmpty.
    for allowed in [BTreeSet::new(), BTreeSet::from([f.virt.clone()])] {
        let mut q_none = base_query(&f, 8);
        q_none.authorized_org_ids = Some(allowed);
        let rep_forb = query_consolidated_snapshot(&f.db, &q_none, &req(50, None), &guard())?;
        assert!(!rep_forb.complete);
        assert_eq!(rep_forb.empty_kind, EmptyKind::Forbidden);
        assert!(rep_forb.page_rows.is_empty());
        let wire_forb =
            serde_json::to_string(&rep_forb.to_wire_envelope(&f.virt, &f.actor, "cfo")?)?;
        assert!(!wire_forb.contains("-3000"));
        assert!(!wire_forb.contains(f.org_b.as_str()));
    }

    // Restoring full access at epoch 9 still rejects epoch-7 cursor, succeeds on fresh request.
    let q_p9 = base_query(&f, 9);
    assert_eq!(
        query_consolidated_snapshot(&f.db, &q_p9, &req(50, Some(old_cursor)), &guard())
            .expect_err("stale cursor rejected at epoch 9")
            .code,
        "ERR_CURSOR_EPOCH_CHANGED"
    );
    let rep_full = query_consolidated_snapshot(&f.db, &q_p9, &req(200, None), &guard())?;
    assert!(rep_full.complete);
    assert_eq!(
        rep_full.currencies[&CurrencyCode::RUB]
            .consolidated_total
            .map(|m| m.minor),
        Some(102_000)
    );

    // Rollback closes grand total while preserving authorized detail rows.
    let closed = rep_full.close_grand_total();
    assert!(!closed.complete);
    assert_eq!(
        closed.incomplete_reason,
        Some(IncompleteReason::GrandTotalClosed)
    );
    assert!(
        closed
            .currencies
            .values()
            .all(|c| c.consolidated_total.is_none())
    );
    assert_eq!(closed.page_rows.len(), 103);
    Ok(())
}
