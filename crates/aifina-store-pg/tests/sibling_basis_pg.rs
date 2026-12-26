//! Real PostgreSQL 19 integration tests for permanent basis `B` uniqueness (`C48a`, `Z288`, `Z291`).
//!
//! Run with `AIFINA_C48A_PG_URL=postgres://...` pointing at a PostgreSQL 19 instance.

use aifina_store_pg::adapters::sibling_basis::{
    BasisReserveOutcome, ReserveBasisInput, ensure_schema, find_by_basis, reserve_or_replay,
    update_with_expected_version,
};
use sqlx::postgres::PgPoolOptions;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const ORG_1: &str = "org_01J00000000000000000000001";
const ORG_2: &str = "org_01J00000000000000000000002";
const BASIS_X_P3: &str = "0b5712fdc1c0b22dd780aeeb97c79e79029aa00c0cc3abdae655666d18878764";
const BASIS_Y_P4: &str = "9999999999999999999999999999999999999999999999999999999999999999";
const K4: &str = "1857c4c8f4e30617dd393e9a564e25849fef61d7284134dd7bc6dab9346a66cb";
const K4_ALT: &str = "2222222222222222222222222222222222222222222222222222222222222222";
const H4_34050: &str = "aa03ae6ee21bebf39f60b65e62db757415fb3965fff8af59e0af985cdec7510a";
const H4_33550: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const DOC_1: &str = "doc_01J00000000000000000000001";
const DOC_2: &str = "doc_01J00000000000000000000002";
const DOC_P4: &str = "doc_01J00000000000000000000003";
const RCP_1: &str = "rcp_01J00000000000000000000001";
const RCP_2: &str = "rcp_01J00000000000000000000002";
const RCP_P4: &str = "rcp_01J00000000000000000000003";
const NOW_MS: i64 = 1_800_000_000_000;

fn base_input(org_id: &str, basis: &str, part: &str) -> ReserveBasisInput {
    ReserveBasisInput {
        org_id: org_id.to_owned(),
        basis_key_sha256: basis.to_owned(),
        external_system: "EXT_DEALS".to_owned(),
        source_kind: "commerce.invoice".to_owned(),
        source_id: "01940000-0000-7000-8000-000000000020".to_owned(),
        target_kind: "commercial_invoice_draft".to_owned(),
        settlement_part_id: part.to_owned(),
        deal_uuid: "01940000-0000-7000-8000-000000000012".to_owned(),
        snapshot_revision: 4,
        attempt_key: K4.to_owned(),
        body_digest_sha256: H4_34050.to_owned(),
        operation_id: "01940000-0000-7000-8000-000000000030".to_owned(),
        document_id: DOC_1.to_owned(),
        cmd_receipt_id: RCP_1.to_owned(),
    }
}

#[test]
fn dual_db_schema_compiles_for_pg19_and_sqlite_strict() -> TestResult {
    let pg_ddl = aifina_schema_gen::sibling_basis::basis_schema(true)?;
    let sqlite_ddl = aifina_schema_gen::sibling_basis::basis_schema(false)?;
    assert!(pg_ddl.contains("CREATE TABLE"));
    assert!(pg_ddl.contains("ext_sibling_draft_basis"));
    assert!(pg_ddl.contains("install_paired_force_rls"));
    assert!(pg_ddl.contains("basis_key_sha256"));
    assert!(sqlite_ddl.contains("STRICT"));
    assert!(sqlite_ddl.contains("ext_sibling_draft_basis"));
    Ok(())
}

#[tokio::test]
async fn pg19_enforces_basis_uniqueness_replay_z291_f06_and_org_isolation() -> TestResult {
    let Ok(url) = std::env::var("AIFINA_C48A_PG_URL") else {
        return Err("AIFINA_C48A_PG_URL must point to PostgreSQL 19".into());
    };
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(&url)
        .await?;

    // Bootstrap schema + standard roles and install real paired FORCE RLS installer.
    let mut setup_conn = pool.acquire().await?;
    sqlx::raw_sql(
        "CREATE SCHEMA IF NOT EXISTS axioma;
         DO $$
         DECLARE r text;
         BEGIN
           FOREACH r IN ARRAY ARRAY['aifina_owner','aifina_migrator','aifina_runtime','aifina_worker','axioma_app','axioma_ledger_guard'] LOOP
             IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = r) THEN
               EXECUTE format('CREATE ROLE %I NOLOGIN', r);
             END IF;
           END LOOP;
         END $$;",
    )
    .execute(&mut *setup_conn)
    .await?;
    sqlx::raw_sql(aifina_store_pg::PG19_8GUC_AND_PAIRED_RLS_DDL_SQL)
        .execute(&mut *setup_conn)
        .await?;
    ensure_schema(&mut setup_conn).await?;

    // Pre-existing legacy link table row stays readable alongside ext_sibling_draft_basis.
    sqlx::raw_sql(
        "CREATE TABLE IF NOT EXISTS public.legacy_ext_identity_probe (org_id text NOT NULL, external_id text NOT NULL, internal_id text NOT NULL);
         INSERT INTO public.legacy_ext_identity_probe VALUES ('org_01J00000000000000000000001', 'deal/doc_old', 'doc_old');",
    )
    .execute(&mut *setup_conn)
    .await?;

    sqlx::query("SELECT set_config('app.current_tenant_id', 'ten_01J00000000000000000000001', false), set_config('app.current_org_id', $1, false)")
        .bind(ORG_1)
        .execute(&mut *setup_conn)
        .await?;

    let legacy_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.legacy_ext_identity_probe WHERE org_id = $1",
    )
    .bind(ORG_1)
    .fetch_one(&mut *setup_conn)
    .await?;
    assert_eq!(legacy_count, 1);

    // 1. Z288: Concurrent race for same basis B with two distinct transport keys (o4_1 vs o4_2).
    let req_1 = base_input(ORG_1, BASIS_X_P3, "P3");
    let mut req_2 = base_input(ORG_1, BASIS_X_P3, "P3");
    req_2.attempt_key = K4_ALT.to_owned();
    req_2.operation_id = "01940000-0000-7000-8000-000000000031".to_owned();
    req_2.document_id = DOC_2.to_owned();
    req_2.cmd_receipt_id = RCP_2.to_owned();

    let p1 = pool.clone();
    let p2 = pool.clone();
    let r1 = req_1.clone();
    let r2 = req_2.clone();
    let (res1, res2) = tokio::join!(
        async move {
            let mut tx = p1.begin().await?;
            sqlx::query("SELECT set_config('app.current_org_id', $1, true)")
                .bind(ORG_1)
                .execute(&mut *tx)
                .await?;
            let out = reserve_or_replay(&mut tx, &r1, NOW_MS).await;
            if out.is_ok() {
                tx.commit().await?;
            }
            Ok::<_, Box<dyn std::error::Error>>(out)
        },
        async move {
            let mut tx = p2.begin().await?;
            sqlx::query("SELECT set_config('app.current_org_id', $1, true)")
                .bind(ORG_1)
                .execute(&mut *tx)
                .await?;
            let out = reserve_or_replay(&mut tx, &r2, NOW_MS).await;
            if out.is_ok() {
                tx.commit().await?;
            }
            Ok::<_, Box<dyn std::error::Error>>(out)
        }
    );
    let o1 = res1?;
    let o2 = res2?;
    let created_count = [&o1, &o2]
        .iter()
        .filter(|r| matches!(r, Ok(BasisReserveOutcome::Created(_))))
        .count();
    let conflict_count = [&o1, &o2]
        .iter()
        .filter(|r| {
            matches!(r, Err(p) if p.status == 409 && p.code == "aifina.sibling.basis_already_claimed")
        })
        .count();
    assert_eq!(created_count, 1, "exactly one concurrent writer wins B");
    assert_eq!(conflict_count, 1, "competing transport key gets 409");

    let winner = match (&o1, &o2) {
        (Ok(BasisReserveOutcome::Created(w)), _) | (_, Ok(BasisReserveOutcome::Created(w))) => {
            w.clone()
        }
        _ => return Err("expected one winner".into()),
    };

    // 2. Z288: Exact replay under a new transport key returns same (d, q4).
    let mut replay_req = base_input(ORG_1, BASIS_X_P3, "P3");
    replay_req.attempt_key = winner.attempt_key.clone();
    replay_req.operation_id = "01940000-0000-7000-8000-000000000099".to_owned();
    replay_req.document_id = "doc_01J00000000000000000000099".to_owned();
    replay_req.cmd_receipt_id = "rcp_01J00000000000000000000099".to_owned();
    let replay_out = reserve_or_replay(&mut setup_conn, &replay_req, NOW_MS + 1).await?;
    assert_eq!(replay_out, BasisReserveOutcome::Replayed(winner.clone()));

    // 3. Z291: Same k4 with modified h4 (34050 -> 33550) returns 409 without modifying winner.
    let mut tampered = replay_req.clone();
    tampered.body_digest_sha256 = H4_33550.to_owned();
    tampered.operation_id = "01940000-0000-7000-8000-000000000100".to_owned();
    tampered.document_id = "doc_01J00000000000000000000100".to_owned();
    tampered.cmd_receipt_id = "rcp_01J00000000000000000000100".to_owned();
    let Err(body_err) = reserve_or_replay(&mut setup_conn, &tampered, NOW_MS + 2).await else {
        return Err("tampered h4 must return 409".into());
    };
    assert_eq!(body_err.status, 409);
    assert_eq!(body_err.code, "aifina.sibling.basis_body_conflict");

    // 4. Z291: Revision 5 for same P3 returns 409 preserving rev 4.
    let mut rev5 = base_input(ORG_1, BASIS_X_P3, "P3");
    rev5.snapshot_revision = 5;
    rev5.attempt_key =
        "3333333333333333333333333333333333333333333333333333333333333333".to_owned();
    rev5.body_digest_sha256 = H4_33550.to_owned();
    rev5.operation_id = "01940000-0000-7000-8000-000000000101".to_owned();
    rev5.document_id = "doc_01J00000000000000000000101".to_owned();
    rev5.cmd_receipt_id = "rcp_01J00000000000000000000101".to_owned();
    let Err(rev_err) = reserve_or_replay(&mut setup_conn, &rev5, NOW_MS + 3).await else {
        return Err("rev 5 on occupied B must return 409".into());
    };
    assert_eq!(rev_err.status, 409);
    assert_eq!(rev_err.code, "aifina.sibling.basis_revision_conflict");

    // 5. F06: Missing expected_version -> 422; stale expected_version -> 409; row unchanged!
    let Err(f06_missing) = update_with_expected_version(
        &mut setup_conn,
        ORG_1,
        BASIS_X_P3,
        None,
        H4_33550,
        5,
        NOW_MS + 4,
    )
    .await
    else {
        return Err("missing expected_version must fail with 422".into());
    };
    assert_eq!(f06_missing.status, 422);
    assert_eq!(f06_missing.code, "aifina.docs.expected_version_required");

    let Err(f06_stale) = update_with_expected_version(
        &mut setup_conn,
        ORG_1,
        BASIS_X_P3,
        Some(99),
        H4_33550,
        5,
        NOW_MS + 5,
    )
    .await
    else {
        return Err("stale expected_version must fail with 409".into());
    };
    assert_eq!(f06_stale.status, 409);
    assert_eq!(f06_stale.code, "aifina.docs.version_conflict");

    let after = find_by_basis(&mut setup_conn, ORG_1, BASIS_X_P3).await?;
    assert_eq!(after.as_ref(), Some(&winner));

    // 6. Z291: Distinct basis Y/P4 succeeds independently in same deal D.
    let mut p4 = base_input(ORG_1, BASIS_Y_P4, "P4");
    p4.attempt_key = "4444444444444444444444444444444444444444444444444444444444444444".to_owned();
    p4.operation_id = "01940000-0000-7000-8000-000000000102".to_owned();
    p4.document_id = DOC_P4.to_owned();
    p4.cmd_receipt_id = RCP_P4.to_owned();
    let p4_out = reserve_or_replay(&mut setup_conn, &p4, NOW_MS + 6).await?;
    assert!(matches!(p4_out, BasisReserveOutcome::Created(_)));

    // 7. Org isolation: ORG_2 can claim the exact same basis_key_sha256 independently.
    let mut org2_req = base_input(ORG_2, BASIS_X_P3, "P3");
    org2_req.operation_id = "01940000-0000-7000-8000-000000000200".to_owned();
    let mut org2_conn = pool.acquire().await?;
    sqlx::query("SELECT set_config('app.current_org_id', $1, false)")
        .bind(ORG_2)
        .execute(&mut *org2_conn)
        .await?;
    let org2_out = reserve_or_replay(&mut org2_conn, &org2_req, NOW_MS + 7).await?;
    assert!(matches!(org2_out, BasisReserveOutcome::Created(_)));

    let org1_count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.ext_sibling_draft_basis WHERE org_id = $1")
            .bind(ORG_1)
            .fetch_one(&mut *setup_conn)
            .await?;
    assert_eq!(org1_count, 2, "ORG_1 has exactly P3 and P4");

    Ok(())
}
