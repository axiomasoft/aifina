//! PG 19 catalog Paired FORCE RLS verification, direct SQL constraint/trigger checks under
//! `axioma_app`, and BLAKE3 digest byte-mismatch collision rollback test.

use aifina_core::{AccountId, PartyId, PrefixedUlid, TenantCtx};
use aifina_ledger::domain::coa::AccountVersion;
use aifina_ledger::domain::dimensions::ExtraDimTypeCode;
use aifina_ledger::ports::dimensions::DimensionSetRepository;
use aifina_store_pg::{
    PgPool, TenantPrologueCtx, TenantTx, TenantTxPrologue, adapters::coa::PgCoaRepository,
};
use sqlx::AssertSqlSafe;
use std::collections::BTreeMap;

pub(super) fn prologue(ctx: &TenantCtx) -> Result<TenantTxPrologue, String> {
    Ok(TenantTxPrologue::write(
        TenantPrologueCtx::from_verified_tenant_ctx(ctx, 1, false).map_err(|e| e.to_string())?,
    ))
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn exercise(
    admin: &PgPool,
    runtime_pool: &PgPool,
    ctx_a: &TenantCtx,
    ctx_b: &TenantCtx,
    sample_account: &AccountVersion,
    dim_set_id_a: &str,
    party_b: &PartyId,
    contract_b: &PrefixedUlid,
) -> Result<(), String> {
    // 1. Verify PG catalog: ENABLE + FORCE RLS and paired axg_tenant + axg_scope_* policies on all 4+1 tables.
    for tbl in [
        "fin_account",
        "fin_account_version",
        "fin_dimension_set",
        "fin_dimension_set_entry",
        "fin_coa_profile",
    ] {
        let (rls, force_rls): (bool, bool) = sqlx::query_as(
            "SELECT relrowsecurity, relforcerowsecurity FROM pg_class c
             JOIN pg_namespace n ON n.oid = c.relnamespace
             WHERE n.nspname = 'public' AND c.relname = $1",
        )
        .bind(tbl)
        .fetch_one(admin)
        .await
        .map_err(|e| format!("catalog lookup {tbl}: {e}"))?;
        assert!(rls && force_rls, "{tbl} must have ENABLE + FORCE RLS");

        let pols: Vec<String> = sqlx::query_scalar(
            "SELECT polname FROM pg_policy p
             JOIN pg_class c ON c.oid = p.polrelid
             WHERE c.relname = $1",
        )
        .bind(tbl)
        .fetch_all(admin)
        .await
        .map_err(|e| format!("policies {tbl}: {e}"))?;
        assert!(
            pols.iter().any(|p| p == "axg_tenant"),
            "{tbl} missing axg_tenant"
        );
        assert!(
            pols.iter().any(|p| p.starts_with("axg_scope_")),
            "{tbl} missing paired axg_scope_* policy"
        );
    }

    // 2. Under `axioma_app` 8-GUC TenantTx: tenant A sees own rows, 0 rows of tenant B; tenant B sees 0 rows of tenant A.
    let mut tx_a = TenantTx::begin(runtime_pool, prologue(ctx_a)?)
        .await
        .map_err(|e| e.to_string())?;
    for tbl in [
        "fin_account",
        "fin_account_version",
        "fin_dimension_set",
        "fin_dimension_set_entry",
    ] {
        let own: i64 = sqlx::query_scalar(AssertSqlSafe(format!(
            "SELECT COUNT(*) FROM public.{tbl} WHERE org_id = $1"
        )))
        .bind(ctx_a.org_id.as_str())
        .fetch_one(tx_a.conn())
        .await
        .map_err(|e| format!("own read {tbl}: {e}"))?;
        assert!(own >= 1, "tenant A must see own rows in {tbl}");
        let foreign: i64 = sqlx::query_scalar(AssertSqlSafe(format!(
            "SELECT COUNT(*) FROM public.{tbl} WHERE org_id = $1"
        )))
        .bind(ctx_b.org_id.as_str())
        .fetch_one(tx_a.conn())
        .await
        .map_err(|e| format!("foreign read {tbl}: {e}"))?;
        assert_eq!(foreign, 0, "tenant A must see 0 rows of tenant B in {tbl}");
    }

    // 2b. Cross-tenant INSERT blocked by RLS WITH CHECK!
    let cross_ins = sqlx::query(
        "INSERT INTO public.fin_account (id, org_id, created_at, code, book_scope, kind, currency, opened_on)
         VALUES ($1, $2, 1000, 'X.99', 'MGMT', 'active', 'USD', '2026-01-01')",
    )
    .bind(AccountId::generate().as_str())
    .bind(ctx_b.org_id.as_str())
    .execute(tx_a.conn())
    .await;
    assert!(cross_ins.is_err(), "cross-tenant INSERT must fail RLS");
    tx_a.rollback().await.map_err(|e| e.to_string())?;

    // 3. Direct SQL negative constraints under `axioma_app`:
    // 3a. Fake off_balance_bridge '000.FAKE' -> chk_fin_account_version_bridge_000ob
    let mut tx = TenantTx::begin(runtime_pool, prologue(ctx_a)?)
        .await
        .map_err(|e| e.to_string())?;
    let fake_acc = AccountId::generate();
    sqlx::query(
        "INSERT INTO public.fin_account (id, org_id, created_at, code, book_scope, kind, currency, opened_on)
         VALUES ($1, $2, 1000, '000.FAKE', 'RSBU', 'off_balance_bridge', 'RUB', '2026-01-01')",
    )
    .bind(fake_acc.as_str())
    .bind(ctx_a.org_id.as_str())
    .execute(tx.conn())
    .await
    .map_err(|e| e.to_string())?;
    let fake_v = sqlx::query(
        "INSERT INTO public.fin_account_version
         (id, org_id, created_at, account_id, code, account_class, account_kind, is_postable, name_i18n, parent_path, valid_from, recorded_at)
         VALUES ($1, $2, 1000, $3, '000.FAKE', 'off_balance', 'off_balance_bridge', TRUE, '{\"en\":\"Fake\"}', '/', '2026-01-01', 1000)",
    )
    .bind(PrefixedUlid::generate("acv").map_err(|e| e.to_string())?.as_str())
    .bind(ctx_a.org_id.as_str())
    .bind(fake_acc.as_str())
    .execute(tx.conn())
    .await;
    assert!(
        fake_v.is_err(),
        "000.FAKE bridge must fail CHECK constraint"
    );
    tx.rollback().await.map_err(|e| e.to_string())?;

    // 3b. GiST overlap on fin_account_version -> 23P01
    let mut tx = TenantTx::begin(runtime_pool, prologue(ctx_a)?)
        .await
        .map_err(|e| e.to_string())?;
    let overlap = sqlx::query(
        "INSERT INTO public.fin_account_version
         (id, org_id, created_at, account_id, code, account_class, account_kind, is_postable, name_i18n, parent_path, valid_from, recorded_at)
         VALUES ($1, $2, 2000, $3, $4, 'balance', 'active', TRUE, '{\"en\":\"Dup\"}', '/', '2026-03-01', 2000)",
    )
    .bind(PrefixedUlid::generate("acv").map_err(|e| e.to_string())?.as_str())
    .bind(ctx_a.org_id.as_str())
    .bind(sample_account.account_id.as_str())
    .bind(&sample_account.code)
    .execute(tx.conn())
    .await;
    assert!(
        overlap.is_err(),
        "overlapping active slice must fail GiST exclusion"
    );
    tx.rollback().await.map_err(|e| e.to_string())?;

    // 3c. Invalid account identity / wrong code link -> fk_fin_account_version_account_code
    let mut tx = TenantTx::begin(runtime_pool, prologue(ctx_a)?)
        .await
        .map_err(|e| e.to_string())?;
    let wrong_code = sqlx::query(
        "INSERT INTO public.fin_account_version
         (id, org_id, created_at, account_id, code, account_class, account_kind, is_postable, name_i18n, parent_path, valid_from, recorded_at)
         VALUES ($1, $2, 2000, $3, '99.WRONG', 'balance', 'active', TRUE, '{\"en\":\"Wrong\"}', '/', '2027-01-01', 2000)",
    )
    .bind(PrefixedUlid::generate("acv").map_err(|e| e.to_string())?.as_str())
    .bind(ctx_a.org_id.as_str())
    .bind(sample_account.account_id.as_str())
    .execute(tx.conn())
    .await;
    assert!(
        wrong_code.is_err(),
        "wrong account code link must fail composite FK"
    );
    tx.rollback().await.map_err(|e| e.to_string())?;

    // 3d. dim_count = 17 rejected by CHECK, and WORM blocks UPDATE/DELETE on fin_dimension_set!
    let mut tx = TenantTx::begin(runtime_pool, prologue(ctx_a)?)
        .await
        .map_err(|e| e.to_string())?;
    let dim17 = sqlx::query(
        "INSERT INTO public.fin_dimension_set (id, org_id, created_at, canonical_blake3_hex, dims_jcs, dim_count)
         VALUES ($1, $2, 1000, $3, '{}', 17)",
    )
    .bind(PrefixedUlid::generate("dim").map_err(|e| e.to_string())?.as_str())
    .bind(ctx_a.org_id.as_str())
    .bind("a".repeat(64))
    .execute(tx.conn())
    .await;
    assert!(dim17.is_err(), "dim_count = 17 must fail CHECK");
    tx.rollback().await.map_err(|e| e.to_string())?;

    let mut tx = TenantTx::begin(runtime_pool, prologue(ctx_a)?)
        .await
        .map_err(|e| e.to_string())?;
    let worm_upd = sqlx::query("UPDATE public.fin_dimension_set SET dims_jcs = '{}' WHERE id = $1")
        .bind(dim_set_id_a)
        .execute(tx.conn())
        .await;
    assert!(
        worm_upd.is_err(),
        "fin_dimension_set must be WORM immutable"
    );
    tx.rollback().await.map_err(|e| e.to_string())?;

    // 3e. Composite FK on fin_journal_line rejects foreign contract_id / party_id from tenant B.
    let mut tx = TenantTx::begin(runtime_pool, prologue(ctx_a)?)
        .await
        .map_err(|e| e.to_string())?;
    let jrn = PrefixedUlid::generate("jrn").map_err(|e| e.to_string())?;
    let mut fixture = aifina_testkit::journal_fixture::JournalFixture::new(
        ctx_a.org_id.as_str(),
        ctx_a.actor_id.as_str(),
        jrn.as_str(),
        "2026-06-01",
        sample_account.id.as_str(),
        sample_account.id.as_str(),
    );
    fixture.statutory = sample_account.book_scope.as_str() != "MGMT";
    let book = if fixture.statutory { "RSBU" } else { "MGMT" };
    let bridge = if fixture.statutory {
        "IDENTICAL"
    } else {
        "SCOPE_MGMT_ONLY"
    };
    sqlx::raw_sql(AssertSqlSafe(fixture.sql()?.headers))
        .execute(tx.conn())
        .await
        .map_err(|e| e.to_string())?;
    let bad_fk = sqlx::query(
        "INSERT INTO public.fin_journal_line
         (id, org_id, created_at, entry_id, book_code, line_no, side, account_version_id, amount_minor, currency, base_amount_minor, qty_micro, party_id, contract_id, is_red_storno, is_sensitive_entry,recon_bridge_code,analytic_slice_blake3)
         VALUES ($1, $2, 1000, $3, $7, 1, 'debit', $4, 100, 'RUB', 100, 0, $5, $6, FALSE, FALSE,$8,repeat('0',64))",
    )
    .bind(PrefixedUlid::generate("jln").map_err(|e| e.to_string())?.as_str())
    .bind(ctx_a.org_id.as_str())
    .bind(jrn.as_str())
    .bind(sample_account.id.as_str())
    .bind(party_b.as_str())
    .bind(contract_b.as_str())
    .bind(book)
    .bind(bridge)
    .execute(tx.conn())
    .await;
    assert!(
        matches!(&bad_fk, Err(sqlx::Error::Database(d)) if d.code().as_deref() == Some("23503")),
        "fin_journal_line composite FK must reject tenant B hot slots: {bad_fk:?}"
    );
    tx.rollback().await.map_err(|e| e.to_string())?;

    // 4. Digest collision / byte mismatch rollback: plant mismatched dims_jcs under same BLAKE3 digest.
    let target_itm = PrefixedUlid::generate("itm").map_err(|e| e.to_string())?;
    let other_itm = PrefixedUlid::generate("itm").map_err(|e| e.to_string())?;
    let mut incoming_map = BTreeMap::new();
    incoming_map.insert(ExtraDimTypeCode::Item, target_itm.clone());
    let canonical = aifina_ledger::domain::dimensions::canonicalize_extra_dimensions(&incoming_map)
        .map_err(|e| e.detail)?
        .ok_or("non-empty")?;
    let tampered_id = PrefixedUlid::generate("dim").map_err(|e| e.to_string())?;
    let tampered_jcs = format!(r#"{{"ITEM":"{other_itm}"}}"#);
    let mut seed_tx = admin.begin().await.map_err(|e| e.to_string())?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *seed_tx)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.fin_dimension_set (id, org_id, created_at, canonical_blake3_hex, dims_jcs, dim_count)
         VALUES ($1, $2, 1000, $3, $4, 1)",
    )
    .bind(tampered_id.as_str())
    .bind(ctx_a.org_id.as_str())
    .bind(&canonical.canonical_blake3_hex)
    .bind(&tampered_jcs)
    .execute(&mut *seed_tx)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.fin_dimension_set_entry (org_id, dimension_set_id, dim_type_code, target_ulid)
         VALUES ($1, $2, 'ITEM', $3)",
    )
    .bind(ctx_a.org_id.as_str())
    .bind(tampered_id.as_str())
    .bind(other_itm.as_str())
    .execute(&mut *seed_tx)
    .await
    .map_err(|e| e.to_string())?;
    seed_tx.commit().await.map_err(|e| e.to_string())?;

    let mut tx = TenantTx::begin(runtime_pool, prologue(ctx_a)?)
        .await
        .map_err(|e| e.to_string())?;
    let cand = PrefixedUlid::generate("dim").map_err(|e| e.to_string())?;
    let collision = PgCoaRepository::new(tx.conn())
        .intern_canonical_set(ctx_a, &canonical, &cand, 2000)
        .await;
    tx.rollback().await.map_err(|e| e.to_string())?;
    let err = collision.err().ok_or("expected digest collision error")?;
    assert_eq!(err.code, "aifina.ledger.dimension_digest_collision");
    Ok(())
}
