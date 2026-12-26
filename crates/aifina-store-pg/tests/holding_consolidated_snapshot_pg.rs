//! Real PostgreSQL 19 `FORCE RLS` integration tests for `holding_snapshot`
//! (Z141, Z142, Z143, `grp_mask` cross-check, RLS isolation, and rollback).
#![forbid(unsafe_code)]

#[path = "support/pg_databases.rs"]
mod pg_databases;
pub mod support;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use aifina_analytics::{
    consolidation_snapshot::{EmptyKind, ExcludedEntity, ExclusionReason, IncompleteReason},
    drilldown::uri_codec::{DrilldownScope, DrilldownToken},
    planner::query_cost_guard::QueryCostGuard,
};
use aifina_core::{
    AccountId, ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, DateRange, OrgId,
    PrefixedUlid, SessionId, TenantCtx, TenantId,
};
use aifina_ledger::domain::coa::BookScope;
use aifina_ports::cqrs::{QueryRequest, SemanticQuery};
use aifina_store_pg::{
    PgSemanticQuery, PlacementFreezeState, PlacementRouter, PodRoute, PodTierKind,
    TenantPrologueCtx,
    adapters::{
        holding::query_consolidated_rollup,
        holding_snapshot::{
            DEFAULT_MAX_SCAN_ROWS, ERR_VIRTUAL_ORG_NOT_VISIBLE, PgConsolidatedSnapshotQuery,
            query_consolidated_snapshot, query_consolidated_snapshot_in_tx,
        },
        tax,
    },
    begin_read_tx, begin_write_tx,
};
use pg_databases::TestDatabases;
use serde_json::json;
use sqlx::PgPool;
use support::metadata_database::{apply_dp_ddl, seed_pg_org_and_accounts};

type Res<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const TENANT_A: &str = "ten_01J00000000000000000000001";
const TENANT_B: &str = "ten_01J00000000000000000000002";

fn id(prefix: &str, n: u64) -> Res<PrefixedUlid> {
    Ok(PrefixedUlid::from_parts(prefix, 26, 0, n)?)
}

fn org(n: u64) -> OrgId {
    OrgId::from_parts(26, 0, n)
}

fn prologue(org_id: &OrgId, tenant_id: &str) -> TenantPrologueCtx {
    TenantPrologueCtx {
        org_id: org_id.to_string(),
        tenant_id: tenant_id.into(),
        actor_id: ActorId::from_parts(26, 0, 1).to_string(),
        active_persona: "builtin.cfo".into(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        sandbox: false,
        placement_epoch: 1,
    }
}

fn req(limit: u32, cursor: Option<String>) -> QueryRequest {
    QueryRequest {
        view_key: "holding.consolidated".into(),
        filters: json!({"period": {"start": "2026-03-01", "end": "2026-03-31"}}),
        cursor,
        limit,
    }
}

fn req_period(start: &str, end: &str, limit: u32, cursor: Option<String>) -> QueryRequest {
    QueryRequest {
        view_key: "holding.consolidated".into(),
        filters: json!({"period": {"start": start, "end": end}}),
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
    admin: PgPool,
    runtime: PgPool,
    virt: OrgId,
    org_a: OrgId,
    org_b: OrgId,
    org_c: OrgId,
    org_foreign: OrgId,
    pair_id: PrefixedUlid,
    line_101: PrefixedUlid,
    line_b1: PrefixedUlid,
    line_a1: PrefixedUlid,
    subtotal_eid: PrefixedUlid,
    actor: ActorId,
    hmac_key: [u8; 32],
}

async fn seed_acc(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    o: &OrgId,
    n: u64,
    code: &str,
    ccy: &str,
) -> Res<(PrefixedUlid, PrefixedUlid)> {
    let (acc, ver) = (id("acc", n)?, id("acc", 1_000 + n)?);
    sqlx::query(
        "INSERT INTO public.fin_account(id,org_id,created_at,code,kind,currency,opened_on,book_scope) \
         VALUES($1,$2,1,$3,'active_passive',$4,'2026-01-01','SHARED')",
    )
    .bind(acc.as_str())
    .bind(o.as_str())
    .bind(code)
    .bind(ccy)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.fin_account_version(id,org_id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at,is_pre_tax_profit) \
         VALUES($1,$2,1,$3,$4,'balance','active_passive',TRUE,'{}','/','2026-01-01',1,FALSE)",
    )
    .bind(ver.as_str())
    .bind(o.as_str())
    .bind(acc.as_str())
    .bind(code)
    .execute(&mut **tx)
    .await?;
    Ok((acc, ver))
}

#[expect(clippy::too_many_arguments, reason = "compact test seeder")]
async fn seed_entry(
    admin: &PgPool,
    o: &OrgId,
    seq: i64,
    eid: &PrefixedUlid,
    lid: &PrefixedUlid,
    offset_lid: &PrefixedUlid,
    book: &str,
    acc_ver: &PrefixedUlid,
    offset_ver: &PrefixedUlid,
    side: &str,
    amt: i64,
    ccy: &str,
    day: &str,
) -> Res {
    let mut tx = admin.begin().await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *tx)
        .await?;
    let pg_id = id("jrn", 90_000 + u64::try_from(seq)?)?;
    let other_side = if side == "debit" { "credit" } else { "debit" };
    sqlx::query(
        "INSERT INTO public.fin_posting_group(id,org_id,created_at,entry_id,sequence,effective_date,payload,is_sensitive_entry) \
         VALUES($1,$2,1,$3,$4,$5,'{}',FALSE)",
    )
    .bind(pg_id.as_str())
    .bind(o.as_str())
    .bind(eid.as_str())
    .bind(seq)
    .bind(day)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.fin_journal_entry(id,org_id,created_at,seal_entry_id,posting_group_id,book_code,occurred_on,posting_period,posted_at,description,entry_kind,is_red_storno,posted_by,functional_currency,recon_bridge_code) \
         VALUES($1,$2,1,$1,$3,$4,$5,'2026-03',1,'seed','regular',FALSE,'usr_01',$6,'IDENTICAL')",
    )
    .bind(eid.as_str())
    .bind(o.as_str())
    .bind(pg_id.as_str())
    .bind(book)
    .bind(day)
    .bind(ccy)
    .execute(&mut *tx)
    .await?;
    for (line_no, line_id, s, ver) in [
        (1_i64, lid, side, acc_ver),
        (2_i64, offset_lid, other_side, offset_ver),
    ] {
        sqlx::query(
            "INSERT INTO public.fin_journal_line(id,org_id,created_at,entry_id,book_code,line_no,side,account_version_id,amount_minor,currency,base_amount_minor,qty_micro,is_red_storno,is_sensitive_entry,nu_amount_minor,recon_bridge_code) \
             VALUES($1,$2,1,$3,$4,$5,$6,$7,$8,$9,$8,0,FALSE,FALSE,0,'IDENTICAL')",
        )
        .bind(line_id.as_str())
        .bind(o.as_str())
        .bind(eid.as_str())
        .bind(book)
        .bind(line_no)
        .bind(s)
        .bind(ver.as_str())
        .bind(amt)
        .bind(ccy)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query(
        "INSERT INTO public.fin_entry_seal(org_id,entry_id,sealed_at,sealed_by) VALUES($1,$2,1,'usr_01')",
    )
    .bind(o.as_str())
    .bind(eid.as_str())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn setup(db_name: &'static str) -> Res<Fixture> {
    let pg = TestDatabases::create("holding-consolidated-pg", db_name, None, async |pool| {
        apply_dp_ddl(pool).await?;
        tax::migrate(pool).await.map_err(|e| e.to_string())?;
        Ok(())
    })
    .await?;
    let admin = pg.superuser(pg.src_db).await?;
    let runtime = PgPool::connect(&pg.dsn(pg.src_db, "aifina_runtime", "aifina_rt_pw")).await?;
    let (virt, org_a, org_b, org_c, org_foreign) = (org(1), org(2), org(3), org(4), org(5));
    for (o, ten) in [
        (&virt, TENANT_A),
        (&org_a, TENANT_A),
        (&org_b, TENANT_A),
        (&org_c, TENANT_A),
        (&org_foreign, TENANT_B),
    ] {
        seed_pg_org_and_accounts(&admin, ten, o.as_str(), 1, "ACTIVE", false).await?;
    }
    let mut stx = admin.begin().await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *stx)
        .await?;
    sqlx::query(
        "UPDATE public.core_organization SET org_kind = 'VIRTUAL_ELIMINATION' WHERE id = $1",
    )
    .bind(virt.as_str())
    .execute(&mut *stx)
    .await?;

    let (jur, pkg, fu_a, fu_b, fu_v) = (
        id("tax", 1)?,
        id("reg", 1)?,
        id("tax", 10)?,
        id("tax", 11)?,
        id("tax", 12)?,
    );
    let sha64 = "0".repeat(64);
    sqlx::query("INSERT INTO public.tax_jurisdiction(id,iso_code,level,name,currency_code,valid_from) VALUES($1,'XX','COUNTRY','J1','RUB','2026-01-01') ON CONFLICT DO NOTHING")
        .bind(jur.as_str()).execute(&mut *stx).await?;
    sqlx::query("INSERT INTO public.regc_package(id,created_at,version,channel,scope,content_schema_version,signature_meta,manifest_hash,pack_kind) VALUES($1,1,'1.0','stable','tax',1,'{}',$2,'tax') ON CONFLICT DO NOTHING")
        .bind(pkg.as_str()).bind(&sha64).execute(&mut *stx).await?;
    for (idx, (o, fu)) in [(&org_a, &fu_a), (&org_b, &fu_b), (&virt, &fu_v)]
        .into_iter()
        .enumerate()
    {
        let inst = id("tax", 200 + u64::try_from(idx)?)?;
        let reg = id("tax", 300 + u64::try_from(idx)?)?;
        sqlx::query("INSERT INTO public.tax_pack_install(id,tenant_id,org_id,pack_code,jurisdiction_id,semver,content_sha256,signature_ed25519,status,installed_at_ms,package_id,manifest_jcs,pack_data_jcs,pack_bytes,trust_state_jcs) VALUES($1,$2,$3,'PACK',$4,'1.0.0',$5,'sig','ACTIVE',1,$6,'{}','{}','\\x00'::bytea,'{}')")
            .bind(inst.as_str()).bind(TENANT_A).bind(o.as_str()).bind(jur.as_str()).bind(&sha64).bind(pkg.as_str()).execute(&mut *stx).await?;
        sqlx::query("INSERT INTO public.tax_regime(id,created_at,code,name_i18n,payer_kinds,compatible_with,org_id,pack_install_id,jurisdiction_id,name,tax_family,accounting_basis,deduction_mode,filing_cadence,valid_from,recorded_at_ms,config_json) VALUES($1,1,'STD','{}','[]','[]',$2,$3,$4,'Std','INDIRECT_VAT_GST','ACCRUAL','FULL_CREDIT','QUARTERLY','2026-01-01',1,'{}')")
            .bind(reg.as_str()).bind(o.as_str()).bind(inst.as_str()).bind(jur.as_str()).execute(&mut *stx).await?;
        sqlx::query("INSERT INTO public.tax_filing_unit(id,tenant_id,org_id,parent_filing_unit_id,jurisdiction_id,regime_id,reporting_currency,reporting_exponent,effective_from,recorded_at_ms,coa_profile_ref) VALUES($1,$2,$3,NULL,$4,$5,'RUB',2,'2026-01-01',1,'prof_default')")
            .bind(fu.as_str()).bind(TENANT_A).bind(o.as_str()).bind(jur.as_str()).bind(reg.as_str()).execute(&mut *stx).await?;
    }

    for (pid, mem, fu, ccy, is_elim) in [
        (1_u64, &org_a, &fu_a, "RUB", false),
        (2_u64, &org_b, &fu_b, "RUB", false),
        (3_u64, &virt, &fu_v, "RUB", true),
    ] {
        sqlx::query("INSERT INTO public.grp_perimeter(id,org_id,member_org_id,root_filing_unit_id,parent_filing_unit_id,functional_currency,is_elimination_entity,effective_from,effective_to) VALUES($1,$2,$3,$4,NULL,$5,$6,'2026-01-01',NULL)")
            .bind(id("grp", pid)?.as_str()).bind(virt.as_str()).bind(mem.as_str()).bind(fu.as_str()).bind(ccy).bind(is_elim).execute(&mut *stx).await?;
    }

    let (_, va_90) = seed_acc(&mut stx, &org_a, 10, "90.01", "RUB").await?;
    let (_, va_off) = seed_acc(&mut stx, &org_a, 11, "62.01", "RUB").await?;
    let (_, va_usd) = seed_acc(&mut stx, &org_a, 12, "90.02", "USD").await?;
    let (_, va_usd_off) = seed_acc(&mut stx, &org_a, 13, "62.02", "USD").await?;
    let (_, vb_90) = seed_acc(&mut stx, &org_b, 20, "90.01", "RUB").await?;
    let (_, vb_off) = seed_acc(&mut stx, &org_b, 21, "62.01", "RUB").await?;
    let (_, vv_90) = seed_acc(&mut stx, &virt, 30, "90.01", "RUB").await?;
    let (_, vv_off) = seed_acc(&mut stx, &virt, 31, "62.01", "RUB").await?;
    stx.commit().await?;

    // Z141: 60 rows on A (1000 each) + 40 rows on B (1000 each) + row 101 on B (5000) = 105000 RUB.
    let mut line_a1 = id("jrn", 1)?;
    for i in 1..=60_u64 {
        let lid = id("jrn", 10_000 + i)?;
        if i == 1 {
            line_a1 = lid.clone();
        }
        seed_entry(
            &admin,
            &org_a,
            i64::try_from(i)?,
            &id("jrn", 20_000 + i)?,
            &lid,
            &id("jrn", 30_000 + i)?,
            "MGMT",
            &va_90,
            &va_off,
            "debit",
            1_000,
            "RUB",
            "2026-03-10",
        )
        .await?;
    }
    let mut line_b1 = id("jrn", 1)?;
    for i in 61..=100_u64 {
        let lid = id("jrn", 10_000 + i)?;
        if i == 61 {
            line_b1 = lid.clone();
        }
        seed_entry(
            &admin,
            &org_b,
            i64::try_from(i)?,
            &id("jrn", 20_000 + i)?,
            &lid,
            &id("jrn", 30_000 + i)?,
            "MGMT",
            &vb_90,
            &vb_off,
            "debit",
            1_000,
            "RUB",
            "2026-03-10",
        )
        .await?;
    }
    let line_101 = id("jrn", 10_101)?;
    seed_entry(
        &admin,
        &org_b,
        101,
        &id("jrn", 20_101)?,
        &line_101,
        &id("jrn", 30_101)?,
        "MGMT",
        &vb_90,
        &vb_off,
        "debit",
        5_000,
        "RUB",
        "2026-03-11",
    )
    .await?;

    // Separate pre-aggregated subtotal entry (100000 RUB) — must be ignored!
    let subtotal_eid = id("jrn", 20_200)?;
    seed_entry(
        &admin,
        &org_a,
        200,
        &subtotal_eid,
        &id("jrn", 10_200)?,
        &id("jrn", 30_200)?,
        "MGMT",
        &va_90,
        &va_off,
        "debit",
        100_000,
        "RUB",
        "2026-03-12",
    )
    .await?;

    // Z142: Separate USD detail line (700 USD) on org A.
    seed_entry(
        &admin,
        &org_a,
        201,
        &id("jrn", 20_201)?,
        &id("jrn", 10_201)?,
        &id("jrn", 30_201)?,
        "MGMT",
        &va_usd,
        &va_usd_off,
        "debit",
        700,
        "USD",
        "2026-03-12",
    )
    .await?;

    // Confirmed MGMT_ELIM pair (-3000 RUB) on virtual org.
    let pair_id = id("grp", 500)?;
    let ic_link = id("grp", 501)?;
    let elim_eid = id("jrn", 20_300)?;
    seed_entry(
        &admin,
        &virt,
        300,
        &elim_eid,
        &id("jrn", 10_300)?,
        &id("jrn", 30_300)?,
        "MGMT_ELIM",
        &vv_90,
        &vv_off,
        "credit",
        3_000,
        "RUB",
        "2026-03-15",
    )
    .await?;
    let mut etx = admin.begin().await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *etx)
        .await?;
    sqlx::query(
        "INSERT INTO public.grp_intercompany_pair(id,org_id,posting_period,ic_link_id,vgo_class,seller_org_id,buyer_org_id,seller_filing_unit_id,buyer_filing_unit_id,currency,seller_net_minor,seller_tax_minor,buyer_net_minor,buyer_deducted_tax_minor,buyer_capitalized_tax_minor,match_status) \
         VALUES($1,$2,'2026-03',$3,'TURNOVER_AND_TAX',$4,$5,$6,$7,'RUB',3000,0,3000,0,0,'MATCHED_EXACT')",
    )
    .bind(pair_id.as_str()).bind(virt.as_str()).bind(ic_link.as_str()).bind(org_a.as_str()).bind(org_b.as_str()).bind(fu_a.as_str()).bind(fu_b.as_str()).execute(&mut *etx).await?;
    sqlx::query(
        "INSERT INTO public.grp_vgo_elimination(id,org_id,snapshot_id,ic_pair_id,posting_period,vgo_class,book_code,eliminated_entry_id,payload_sha256_hex,created_at_ms) \
         VALUES($1,$2,$3,$4,'2026-03','TURNOVER_AND_TAX','MGMT_ELIM',$5,$6,1)",
    )
    .bind(id("grp", 502)?.as_str()).bind(virt.as_str()).bind(id("grp", 503)?.as_str()).bind(pair_id.as_str()).bind(elim_eid.as_str()).bind(&sha64).execute(&mut *etx).await?;
    etx.commit().await?;

    Ok(Fixture {
        admin,
        runtime,
        virt,
        org_a,
        org_b,
        org_c,
        org_foreign,
        pair_id,
        line_101,
        line_b1,
        line_a1,
        subtotal_eid,
        actor: ActorId::from_parts(26, 0, 1),
        hmac_key: [0x5A; 32],
    })
}

fn base_query(f: &Fixture) -> PgConsolidatedSnapshotQuery {
    PgConsolidatedSnapshotQuery {
        virtual_org_id: f.virt.clone(),
        book: BookScope::Mgmt,
        posting_period: "2026-03".into(),
        actor_id: f.actor.clone(),
        policy_epoch: 7,
        direction_ids: BTreeSet::from(["*".into()]),
        authorized_org_ids: None,
        org_directions: BTreeMap::new(),
        excluded_entities: vec![ExcludedEntity {
            org_id: f.org_c.clone(),
            reason: ExclusionReason::OutsideConsolidationPerimeter,
            basis: "policy:perimeter-2026".into(),
        }],
        subtotal_entry_ids: BTreeSet::from([f.subtotal_eid.clone()]),
        snapshot_id: "snp_pg_202603".into(),
        attempt_key: "att_pg_1".into(),
        last_confirmed_version: Some("v0".into()),
        watermark: 1_000,
        hmac_key: f.hmac_key,
        max_scan_rows: DEFAULT_MAX_SCAN_ROWS,
        force_incomplete_read: false,
        unknown_currency_line_ids: BTreeSet::new(),
        pair_source_lines: BTreeMap::from([(f.pair_id.clone(), vec![f.line_101.clone()])]),
        account_codes: Some(BTreeSet::from(["90.01".into(), "90.02".into()])),
    }
}

#[tokio::test]
async fn z141_pg_snapshot_pagination_subtotal_grp_mask_and_pair_bookmark() -> Res {
    let f = setup("holding_z141").await?;
    let p_virt = prologue(&f.virt, TENANT_A);
    let q = base_query(&f);

    // 1. Live proof of PG19 grp_mask + FORCE RLS behavior on single-org query_consolidated_rollup.
    {
        let mut tx = begin_read_tx(&f.runtime, &p_virt).await?;
        let rollup =
            query_consolidated_rollup(&mut tx, &f.virt, "2026-03", CurrencyCode::RUB, false)
                .await?;
        let cube =
            query_consolidated_rollup(&mut tx, &f.virt, "2026-03", CurrencyCode::RUB, true).await?;
        assert!(rollup.iter().all(|r| [0, 1, 3, 7].contains(&r.grp_mask)));
        assert!(cube.iter().all(|r| (0..=7).contains(&r.grp_mask)));
        // Under single-org TenantTx(virtual_org_id), FORCE RLS exposes only virt's MGMT_ELIM rows
        // (and hides member org A/B MGMT rows where org_id != virtual_org_id).
        assert!(rollup.iter().all(|r| r.totals_minor.0 == 0));
        tx.rollback().await?;
    }

    // 2. Reject non-REPEATABLE READ / write transaction and cross-tenant caller.
    {
        let mut wtx = begin_write_tx(&f.runtime, &p_virt).await?;
        let err = query_consolidated_snapshot_in_tx(&mut wtx, &q, &req(50, None), &guard())
            .await
            .expect_err("write tx must be rejected");
        assert_eq!(err.status, 500);
        wtx.rollback().await?;

        let foreign = prologue(&f.org_foreign, TENANT_B);
        let err = query_consolidated_snapshot(&f.runtime, &foreign, &q, &req(50, None), &guard())
            .await
            .expect_err("foreign org must be rejected");
        assert_eq!(
            (err.status, err.code.as_str()),
            (403, ERR_VIRTUAL_ORG_NOT_VISIBLE)
        );
    }

    // 3. Snapshot-pinned read across virtual_org + member orgs A/B under FORCE RLS.
    let mut digest: Option<String> = None;
    for page_size in [50_u32, 100, 101, 200] {
        let mut cursor = None;
        let mut collected = Vec::new();
        let mut first = None;
        loop {
            let snap = query_consolidated_snapshot(
                &f.runtime,
                &p_virt,
                &q,
                &req(page_size, cursor),
                &guard(),
            )
            .await?;
            assert!(snap.virtual_org_visible);
            assert!(!snap.snapshot_txid.is_empty());
            let r = &snap.reconciliation;
            assert!(r.complete && !r.restricted_scope && r.cursor_valid);
            assert_eq!(r.empty_kind, EmptyKind::NotEmpty);
            assert_eq!(r.ignored_subtotal_count, 1);
            assert_eq!(r.explained_exclusions.len(), 1);
            let rub = r.currencies.get(&CurrencyCode::RUB).ok_or("RUB missing")?;
            assert!(rub.complete && rub.rollup_cube_matched);
            assert_eq!(rub.pre_elim_total.map(|m| m.minor), Some(105_000));
            assert_eq!(rub.elim_total.map(|m| m.minor), Some(-3_000));
            assert_eq!(rub.consolidated_total.map(|m| m.minor), Some(102_000));
            let usd = r.currencies.get(&CurrencyCode::USD).ok_or("USD missing")?;
            assert_eq!(usd.consolidated_total.map(|m| m.minor), Some(700));
            assert!(
                rub.rollup_rows
                    .iter()
                    .all(|g| [0, 1, 3, 7].contains(&g.grp_mask))
            );
            assert!(rub.cube_rows.iter().all(|g| (0..=7).contains(&g.grp_mask)));
            if first.is_none() {
                first = Some(snap.clone());
            }
            collected.extend(r.page_rows.iter().map(|row| row.line_id.clone()));
            cursor = r.next_cursor.clone();
            if cursor.is_none() {
                break;
            }
        }
        // 100 + 1 (line 101) + 1 (USD) + 1 (MGMT_ELIM) = 103 unique detail rows (subtotal ignored).
        assert_eq!(collected.len(), 103);
        let uniq: BTreeSet<_> = collected.iter().collect();
        assert_eq!(uniq.len(), 103);
        let first_snap = first.ok_or("missing first page")?;
        let d = first_snap.reconciliation.reconciliation_digest.clone();
        if let Some(ref prev) = digest {
            assert_eq!(prev, &d.clone().ok_or("digest missing")?);
        } else {
            digest = d;
        }
        let bm = &first_snap
            .reconciliation
            .pairs
            .get(&f.pair_id)
            .ok_or("pair missing")?
            .source_bookmarks[0];
        assert_eq!(bm.line_id, f.line_101);
        assert_eq!(bm.position, 101);
        assert_eq!(bm.page_number, 100 / usize::try_from(page_size)? + 1);
        let wire = first_snap.to_wire_envelope(&f.virt, &f.actor, "cfo")?;
        assert_eq!(wire["placement"], "postgres_pg19");
        assert_eq!(
            wire["currencies"]["RUB"]["consolidatedTotal"]["minor"],
            "102000"
        );
        assert_eq!(
            wire["currencies"]["USD"]["consolidatedTotal"]["minor"],
            "700"
        );
    }
    Ok(())
}

#[tokio::test]
async fn z142_pg_unknown_currency_disputed_pair_incomplete_and_empty() -> Res {
    let f = setup("holding_z142").await?;
    let p_virt = prologue(&f.virt, TENANT_A);

    // Unknown currency on line A1 -> complete=false, no total, no RUB substitution.
    let mut q_ccy = base_query(&f);
    q_ccy.unknown_currency_line_ids.insert(f.line_a1.clone());
    let snap =
        query_consolidated_snapshot(&f.runtime, &p_virt, &q_ccy, &req(50, None), &guard()).await?;
    let r = &snap.reconciliation;
    assert!(!r.complete);
    assert_eq!(r.incomplete_reason, Some(IncompleteReason::UnknownCurrency));
    assert_eq!(
        r.currencies
            .get(&CurrencyCode::RUB)
            .and_then(|c| c.consolidated_total),
        None
    );

    // Empty cursor rejected with 422.
    let err = query_consolidated_snapshot(
        &f.runtime,
        &p_virt,
        &base_query(&f),
        &req(50, Some(String::new())),
        &guard(),
    )
    .await
    .expect_err("empty cursor must fail");
    assert_eq!((err.status, err.code.as_str()), (422, "ERR_CURSOR_EMPTY"));

    // Truncated scan -> IncompleteRead, consolidated_total=None.
    let mut q_trunc = base_query(&f);
    q_trunc.max_scan_rows = 10;
    let snap = query_consolidated_snapshot(&f.runtime, &p_virt, &q_trunc, &req(50, None), &guard())
        .await?;
    assert!(!snap.reconciliation.complete);
    assert_eq!(
        snap.reconciliation.incomplete_reason,
        Some(IncompleteReason::IncompleteRead)
    );
    assert!(
        snap.reconciliation
            .currencies
            .values()
            .all(|c| c.consolidated_total.is_none())
    );

    // Disputed pair (UNRESOLVED_DIFF) -> EliminationDisputed, consolidated_total=None.
    let mut utx = f.admin.begin().await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *utx)
        .await?;
    sqlx::query("UPDATE public.grp_intercompany_pair SET match_status = 'UNRESOLVED_DIFF' WHERE org_id = $1 AND id = $2")
        .bind(f.virt.as_str()).bind(f.pair_id.as_str()).execute(&mut *utx).await?;
    utx.commit().await?;
    let snap = query_consolidated_snapshot(
        &f.runtime,
        &p_virt,
        &base_query(&f),
        &req(50, None),
        &guard(),
    )
    .await?;
    assert!(!snap.reconciliation.complete);
    assert_eq!(
        snap.reconciliation.incomplete_reason,
        Some(IncompleteReason::EliminationDisputed)
    );
    assert_eq!(
        snap.reconciliation
            .currencies
            .get(&CurrencyCode::RUB)
            .and_then(|c| c.consolidated_total),
        None
    );

    // Confirmed empty period -> ConfirmedEmpty, currencies empty (no RUB fallback!).
    let mut q_empty = base_query(&f);
    q_empty.posting_period = "2026-04".into();
    let snap = query_consolidated_snapshot(
        &f.runtime,
        &p_virt,
        &q_empty,
        &req_period("2026-04-01", "2026-04-30", 50, None),
        &guard(),
    )
    .await?;
    assert!(snap.reconciliation.complete);
    assert_eq!(snap.reconciliation.empty_kind, EmptyKind::ConfirmedEmpty);
    assert!(snap.reconciliation.currencies.is_empty());
    Ok(())
}

#[tokio::test]
async fn z143_pg_revoked_member_cursor_leak_guard_and_rollback() -> Res {
    let f = setup("holding_z143").await?;
    let p_virt = prologue(&f.virt, TENANT_A);
    let before_entries: i64 = sqlx::query_scalar("SELECT count(*) FROM public.fin_journal_entry")
        .fetch_one(&f.admin)
        .await?;

    // Page 1 at epoch 7 (full perimeter A + B).
    let full_p1 = query_consolidated_snapshot(
        &f.runtime,
        &p_virt,
        &base_query(&f),
        &req(50, None),
        &guard(),
    )
    .await?;
    let cursor_ep7 = full_p1
        .reconciliation
        .next_cursor
        .clone()
        .ok_or("missing cursor")?;

    // Revoke org B (epoch 7 -> 8).
    let mut q_revoked = base_query(&f);
    q_revoked.policy_epoch = 8;
    q_revoked.authorized_org_ids = Some(BTreeSet::from([f.virt.clone(), f.org_a.clone()]));
    let err = query_consolidated_snapshot(
        &f.runtime,
        &p_virt,
        &q_revoked,
        &req(50, Some(cursor_ep7.clone())),
        &guard(),
    )
    .await
    .expect_err("stale cursor after revocation must fail");
    assert_eq!(
        (err.status, err.code.as_str()),
        (409, "ERR_CURSOR_EPOCH_CHANGED")
    );

    // Direct drilldown link to B rejected under narrowed scope.
    let tok_b = DrilldownToken::issue(
        DrilldownScope {
            org: f.org_b.clone(),
            actor: f.actor.clone(),
            book: BookScope::Mgmt,
            account: AccountId::from_parts(26, 0, 20),
            currency: CurrencyCode::RUB,
            period: DateRange::new(
                BusinessDate::parse("2026-03-01")?,
                BusinessDate::parse("2026-03-31")?,
            )?,
        },
        1,
        &[],
        &f.hmac_key,
    )?;
    assert!(
        DrilldownToken::verify(
            &tok_b,
            &DrilldownScope {
                org: f.org_a.clone(),
                actor: f.actor.clone(),
                book: BookScope::Mgmt,
                account: AccountId::from_parts(26, 0, 10),
                currency: CurrencyCode::RUB,
                period: DateRange::new(
                    BusinessDate::parse("2026-03-01")?,
                    BusinessDate::parse("2026-03-31")?
                )?,
            },
            &f.hmac_key
        )
        .is_err()
    );
    let _ = &f.line_b1;

    // Fresh read of A only across BOTH limit=50 (every page to None) and limit=200:
    // restricted, no totals, no pairs, zero MGMT_ELIM / -3000 / org_b leakage anywhere.
    for page_size in [50u32, 200] {
        let mut cursor = None;
        let mut seen_a = 0usize;
        loop {
            let restricted = query_consolidated_snapshot(
                &f.runtime,
                &p_virt,
                &q_revoked,
                &req(page_size, cursor),
                &guard(),
            )
            .await?;
            let r = &restricted.reconciliation;
            assert!(!r.complete && r.restricted_scope);
            assert_eq!(
                r.incomplete_reason,
                Some(IncompleteReason::PermissionRevoked)
            );
            assert!(r.pairs.is_empty());
            assert_eq!(r.deduplicated_pair_count, 0);
            assert!(
                r.page_rows
                    .iter()
                    .all(|row| row.book != BookScope::MgmtElim && row.org_id == f.org_a)
            );
            for rec in r.currencies.values() {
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
            let wire_s = restricted
                .to_wire_envelope(&f.virt, &f.actor, "cfo")?
                .to_string();
            assert!(!wire_s.contains(f.org_b.as_str()));
            assert!(!wire_s.contains(f.pair_id.as_str()));
            assert!(!wire_s.contains("MGMT_ELIM"));
            assert!(!wire_s.contains("-3000"));
            assert!(
                !wire_s.contains("102000")
                    && !wire_s.contains("105000")
                    && !wire_s.contains("45000")
            );
            seen_a += r.page_rows.len();
            cursor = r.next_cursor.clone();
            if cursor.is_none() {
                break;
            }
        }
        // 60 detail lines (1000 RUB) + 1 USD line (700 USD) on org_a; line_101 is on org_b.
        assert_eq!(seen_a, 61);
    }

    // Virtual-org-only authorization on the populated period also yields Forbidden with zero leak.
    let mut q_virt_only = q_revoked.clone();
    q_virt_only.authorized_org_ids = Some(BTreeSet::from([f.virt.clone()]));
    let virt_forb =
        query_consolidated_snapshot(&f.runtime, &p_virt, &q_virt_only, &req(50, None), &guard())
            .await?;
    assert!(!virt_forb.reconciliation.complete);
    assert_eq!(virt_forb.reconciliation.empty_kind, EmptyKind::Forbidden);
    assert!(virt_forb.reconciliation.page_rows.is_empty());
    let virt_wire = virt_forb
        .to_wire_envelope(&f.virt, &f.actor, "cfo")?
        .to_string();
    assert!(!virt_wire.contains("-3000") && !virt_wire.contains(f.org_b.as_str()));

    // Forbidden empty vs ConfirmedEmpty.
    let mut q_forb = q_revoked.clone();
    q_forb.posting_period = "2026-04".into();
    let forb = query_consolidated_snapshot(
        &f.runtime,
        &p_virt,
        &q_forb,
        &req_period("2026-04-01", "2026-04-30", 50, None),
        &guard(),
    )
    .await?;
    assert!(!forb.reconciliation.complete);
    assert_eq!(forb.reconciliation.empty_kind, EmptyKind::Forbidden);

    // Restore rights at epoch 9: epoch 7 cursor STILL rejected; new request succeeds.
    let mut q_restored = base_query(&f);
    q_restored.policy_epoch = 9;
    let err = query_consolidated_snapshot(
        &f.runtime,
        &p_virt,
        &q_restored,
        &req(50, Some(cursor_ep7)),
        &guard(),
    )
    .await
    .expect_err("old epoch 7 cursor must remain invalid at epoch 9");
    assert_eq!(
        (err.status, err.code.as_str()),
        (409, "ERR_CURSOR_EPOCH_CHANGED")
    );
    let restored =
        query_consolidated_snapshot(&f.runtime, &p_virt, &q_restored, &req(200, None), &guard())
            .await?;
    assert!(restored.reconciliation.complete);
    assert_eq!(
        restored
            .reconciliation
            .currencies
            .get(&CurrencyCode::RUB)
            .and_then(|c| c.consolidated_total)
            .map(|m| m.minor),
        Some(102_000)
    );

    // Rollback: close grand total while keeping authorized detail rows intact.
    let closed = restored.close_grand_total();
    assert!(!closed.reconciliation.complete);
    assert_eq!(
        closed.reconciliation.incomplete_reason,
        Some(IncompleteReason::GrandTotalClosed)
    );
    assert!(
        closed
            .reconciliation
            .currencies
            .values()
            .all(|c| c.consolidated_total.is_none())
    );
    assert_eq!(closed.reconciliation.page_rows.len(), 103);

    // Zero write side effects across reads and retries.
    let after_entries: i64 = sqlx::query_scalar("SELECT count(*) FROM public.fin_journal_entry")
        .fetch_one(&f.admin)
        .await?;
    assert_eq!(before_entries, after_entries);
    Ok(())
}

#[tokio::test]
async fn z141_z142_z143_pg_semantic_query_routes_holding_consolidated() -> Res {
    let f = setup("holding_semq").await?;
    let router = Arc::new(PlacementRouter::new_empty());
    router.seed_l1_route(PodRoute {
        org_id: f.virt.to_string(),
        pod_id: "pod-holding-pg".into(),
        tier_kind: PodTierKind::SharedPod,
        db_name: "holding_semq".into(),
        placement_epoch: 1,
        freeze_state: PlacementFreezeState::Active,
        rw_pool: f.runtime.clone(),
        ro_pool: f.runtime.clone(),
    });
    let semq = PgSemanticQuery::new(router).with_holding_hmac_key(f.hmac_key);
    let tenant_id: TenantId = TENANT_A.parse()?;
    let make_ctx = |policy_epoch: u64| TenantCtx {
        org_id: f.virt.clone(),
        tenant_id: tenant_id.clone(),
        actor_id: f.actor.clone(),
        actor_kind: ActorKind::Human,
        session_id: SessionId::from_parts(26, 0, 9),
        active_role_id: "builtin.cfo".into(),
        policy_epoch,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let make_filters = |posting_period: &str, authorized: Option<Vec<String>>| {
        let mut obj = serde_json::json!({
            "postingPeriod": posting_period,
            "excludedEntities": [{
                "orgId": f.org_c.as_str(),
                "reason": "outside_consolidation_perimeter",
                "basis": "policy:perimeter-2026"
            }],
            "subtotalEntryIds": [f.subtotal_eid.as_str()],
            "accountCodes": ["90.01", "90.02"],
            "snapshotId": "snp_pg_semq_202603",
            "attemptKey": "att_pg_semq_1",
            "pairSourceLines": {
                f.pair_id.as_str(): [f.line_101.as_str()]
            }
        });
        if let Some(orgs) = authorized {
            obj["authorizedOrgIds"] = serde_json::json!(orgs);
        }
        obj
    };

    // Z141 via PgSemanticQuery::execute (real REPEATABLE READ READ ONLY TenantTx).
    let ctx7 = make_ctx(7);
    let mut cursor = None;
    let mut seen_rows = 0usize;
    let mut first_cursor = None;
    loop {
        let page = semq
            .execute(
                &ctx7,
                QueryRequest {
                    view_key: "holding.consolidated".into(),
                    filters: make_filters("2026-03", None),
                    cursor,
                    limit: 50,
                },
            )
            .await?;
        assert_eq!(page.data["envelopeKind"], "read_group_result");
        assert_eq!(page.data["placement"], "postgres_pg19");
        assert!(page.data["pgSnapshotTxid"].as_str().is_some());
        assert_eq!(page.data["scope"]["complete"], true);
        assert_eq!(page.data["ignoredSubtotalCount"], 1);
        assert_eq!(
            page.data["currencies"]["RUB"]["preElimTotal"]["minor"],
            "105000"
        );
        assert_eq!(
            page.data["currencies"]["RUB"]["elimTotal"]["minor"],
            "-3000"
        );
        assert_eq!(
            page.data["currencies"]["RUB"]["consolidatedTotal"]["minor"],
            "102000"
        );
        assert_eq!(
            page.data["currencies"]["USD"]["consolidatedTotal"]["minor"],
            "700"
        );
        seen_rows += page.data["rows"].as_array().map_or(0, Vec::len);
        if first_cursor.is_none() {
            first_cursor = page.next_cursor.clone();
        }
        cursor = page.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(seen_rows, 103);
    let old_cursor = first_cursor.ok_or("expected continuation cursor")?;

    // Z142 via PgSemanticQuery: empty cursor rejected (422), empty period has no RUB fallback.
    let empty_cur_err = semq
        .execute(
            &ctx7,
            QueryRequest {
                view_key: "holding.consolidated".into(),
                filters: make_filters("2026-03", None),
                cursor: Some(String::new()),
                limit: 50,
            },
        )
        .await
        .expect_err("empty cursor must fail");
    assert_eq!(
        (empty_cur_err.status, empty_cur_err.code.as_str()),
        (422, "ERR_CURSOR_EMPTY")
    );
    let empty_period = semq
        .execute(
            &ctx7,
            QueryRequest {
                view_key: "holding.consolidated".into(),
                filters: make_filters("2026-04", None),
                cursor: None,
                limit: 50,
            },
        )
        .await?;
    assert_eq!(empty_period.data["scope"]["complete"], true);
    assert_eq!(empty_period.data["scope"]["emptyKind"], "confirmed_empty");
    assert_eq!(
        empty_period.data["currencies"]
            .as_object()
            .map_or(1, serde_json::Map::len),
        0
    );

    // Z143 via PgSemanticQuery: revoked B rejects old cursor (409) and leaks zero -3000 / org_b.
    let ctx8 = make_ctx(8);
    let revoked_orgs = Some(vec![f.virt.to_string(), f.org_a.to_string()]);
    let stale_err = semq
        .execute(
            &ctx8,
            QueryRequest {
                view_key: "holding.consolidated".into(),
                filters: make_filters("2026-03", revoked_orgs.clone()),
                cursor: Some(old_cursor),
                limit: 50,
            },
        )
        .await
        .expect_err("stale cursor must fail after epoch bump");
    assert_eq!(
        (stale_err.status, stale_err.code.as_str()),
        (409, "ERR_CURSOR_EPOCH_CHANGED")
    );
    let mut r_cursor = None;
    let mut seen_a = 0usize;
    loop {
        let page = semq
            .execute(
                &ctx8,
                QueryRequest {
                    view_key: "holding.consolidated".into(),
                    filters: make_filters("2026-03", revoked_orgs.clone()),
                    cursor: r_cursor,
                    limit: 50,
                },
            )
            .await?;
        assert_eq!(page.data["scope"]["complete"], false);
        assert_eq!(page.data["scope"]["restrictedScope"], true);
        assert_eq!(page.data["scope"]["reason"], "permission_revoked");
        let serialized = page.data.to_string();
        assert!(!serialized.contains(f.org_b.as_str()));
        assert!(!serialized.contains(f.pair_id.as_str()));
        assert!(!serialized.contains("-3000"));
        assert!(!serialized.contains("102000"));
        seen_a += page.data["rows"].as_array().map_or(0, Vec::len);
        r_cursor = page.next_cursor;
        if r_cursor.is_none() {
            break;
        }
    }
    assert_eq!(seen_a, 61);
    Ok(())
}
