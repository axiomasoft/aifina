//! Previous-schema PostgreSQL upgrade verification.
use aifina_store_pg::{
    PG19_8GUC_AND_PAIRED_RLS_DDL_SQL, PgPool, apply_journal_migration, apply_month_close_migration,
    apply_settlement_migration,
};
use aifina_testkit::{
    TestPg19,
    month_close_scenario::{predecessor_p36_schema, seed_p36_journal_and_fx_history_sql},
};
#[path = "../support/authenticated_http.rs"]
mod authenticated_http;
pub(super) use authenticated_http::http_post_as;
pub(super) async fn open_http_host_with_owner(
    pg: &TestPg19,
    db: &str,
    ctx: &aifina_core::TenantCtx,
    placement: impl FnOnce(
        &PgPool,
        &[&aifina_core::TenantCtx],
    ) -> std::sync::Arc<aifina_store_pg::PlacementRouter>,
    handler: std::sync::Arc<dyn aifina_ports::ports::payroll::PayrollCommandHandler>,
) -> Result<(PgPool, axum::Router), String> {
    authenticated_http::open_http_host(
        pg,
        db,
        ctx,
        placement,
        |bus, router| super::licensed_bus(bus.with_payroll_handler(handler), router),
        &[
            ("chief-session", "chief_accountant"),
            ("owner-session", "owner"),
            ("payroll-session", "hr_payroll"),
        ],
        |state| register_payroll_mfa(state, ctx),
    )
    .await
}

fn register_payroll_mfa(state: &aifina_api::ApiState, ctx: &aifina_core::TenantCtx) {
    let now = jiff::Timestamp::now().as_second();
    let token = "payroll-webauthn";
    state.register_human_actor_proof(aifina_ports::HumanActorProof {
        actor_user_id: ctx.actor_id.clone(),
        session_id: ctx.session_id.clone(),
        proof_token: token.into(),
        issued_at_epoch_seconds: now,
        max_age_seconds: 300,
    });
    state.authz.register_verified_mfa(
        token,
        aifina_authz::TrustedMfaEvidence {
            actor_user_id: ctx.actor_id.clone(),
            session_id: ctx.session_id.clone(),
            factor_kind: "webauthn".into(),
            verified: true,
            issued_at_epoch_seconds: now,
            payment_scope: None,
            bound_operation: Some("payroll.run.post".into()),
            bound_amount_minor: None,
            bound_account: None,
        },
    );
}

/// Real P3.6 predecessor PG 19 upgrade (including accepted FX tables + seeded journal & FX history).
pub(super) async fn verify_p36_pg_upgrade(pg: &TestPg19, admin: &PgPool) -> Result<(), String> {
    let up_db = "mc_upgrade_probe";
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS {up_db}"
    )))
    .execute(admin)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!("CREATE DATABASE {up_db}")))
        .execute(admin)
        .await
        .map_err(|e| e.to_string())?;
    let up = PgPool::connect(&pg.dsn(up_db, "postgres", "metadata_admin"))
        .await
        .map_err(|e| e.to_string())?;
    let base_ddl = predecessor_p36_schema(true)?;
    for sql in [
        include_str!("../../../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql")
            .to_owned(),
        PG19_8GUC_AND_PAIRED_RLS_DDL_SQL.to_owned(),
        base_ddl,
        aifina_store_pg::DATA_PLANE_IDEMPOTENCY_DDL_SQL.to_owned(),
        aifina_store_pg::ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL.to_owned(),
        aifina_store_pg::ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL.to_owned(),
        aifina_store_pg::DATA_PLANE_P27_PARTNER_TX2_DDL_SQL.to_owned(),
    ] {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&up)
            .await
            .map_err(|e| e.to_string())?;
    }
    aifina_store_pg::adapters::coa::apply_coa_dimensions_migration(&up)
        .await
        .map_err(|e| e.to_string())?;
    let mut htx = up.begin().await.map_err(|e| e.to_string())?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *htx)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(seed_p36_journal_and_fx_history_sql(
        true,
    )))
    .execute(&mut *htx)
    .await
    .map_err(|e| e.to_string())?;
    htx.commit().await.map_err(|e| e.to_string())?;
    apply_journal_migration(&up)
        .await
        .map_err(|e| e.to_string())?;
    apply_settlement_migration(&up)
        .await
        .map_err(|e| e.to_string())?;

    let pre_mc: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM information_schema.tables WHERE table_schema='public' AND table_name='fin_month_close_run')",
    )
    .fetch_one(&up)
    .await
    .map_err(|e| e.to_string())?;
    assert!(!pre_mc);
    let pre_seal: (String, i64) =
        sqlx::query_as("SELECT entry_id, sealed_at FROM public.fin_entry_seal")
            .fetch_one(&up)
            .await
            .map_err(|e| e.to_string())?;
    let pre_fx: (String, i64) =
        sqlx::query_as("SELECT id, delta_bu_minor FROM public.fin_fx_revaluation")
            .fetch_one(&up)
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(pre_fx.1, 20_000);

    apply_month_close_migration(&up)
        .await
        .map_err(|e| e.to_string())?;
    apply_month_close_migration(&up)
        .await
        .map_err(|e| e.to_string())?;

    let post_mc: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM information_schema.tables WHERE table_schema='public' AND table_name='fin_month_close_run')",
    )
    .fetch_one(&up)
    .await
    .map_err(|e| e.to_string())?;
    assert!(post_mc);
    let post_seal: (String, i64) =
        sqlx::query_as("SELECT entry_id, sealed_at FROM public.fin_entry_seal")
            .fetch_one(&up)
            .await
            .map_err(|e| e.to_string())?;
    let post_fx: (String, i64) =
        sqlx::query_as("SELECT id, delta_bu_minor FROM public.fin_fx_revaluation")
            .fetch_one(&up)
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(post_seal, pre_seal);
    assert_eq!(post_fx, pre_fx);
    up.close().await;
    Ok(())
}
