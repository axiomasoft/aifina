//! Isolated `SAVEPOINT` runners for S05.04 §3 RLS mutants `M08..M14` (`P2.2 §3.4`).
//!
//! Future-phase fixtures (`pay_ndfl_ledger`, `pii_vault_subject`, `pii_vault_retention_hold`,
//! `cst_record`, `agt_confirmation_tokens`) are provisioned inside the isolated test database
//! using the exact same cluster roles (`aifina_owner`, `axioma_app`, `axioma_ledger_guard`) and
//! `axioma.install_paired_force_rls(...)`.

use std::time::Instant;

use aifina_core::canonicalize_jcs_string;
use aifina_store_pg::{
    PgStoreError, PlacementRouter, TenantPodRepo, TenantPrologueCtx, TenantTx, TenantTxPrologue,
    map_sqlx_error,
};
use sqlx::{AssertSqlSafe, PgPool};

use super::catalog_audit::{RlsSeedIds, is_sqlstate};
use super::mutants_m01_m07::{LocalGucParams, MutantOutcome, set_local_8guc};

/// Pure integer SCP aggregate gate (`k >= 3 && 2 * max_gross_minor <= total_gross_minor`, 0 floats).
#[must_use]
pub fn scp_payroll_aggregate_allowed(gross_minors: &[i64]) -> bool {
    if gross_minors.len() < 3 {
        return false;
    }
    let mut total: i128 = 0;
    let mut max_val: i128 = 0;
    for &g in gross_minors {
        if g < 0 {
            return false;
        }
        let gi = i128::from(g);
        total += gi;
        if gi > max_val {
            max_val = gi;
        }
    }
    total > 0 && max_val.saturating_mul(2) <= total
}

/// Provisions future-phase fixtures (`pay_ndfl_ledger`, `pii_vault_subject`,
/// `pii_vault_retention_hold`, `cst_record`, `agt_confirmation_tokens`) plus period-lock &
/// storno-oracle guard triggers using the exact production roles & `install_paired_force_rls`.
pub async fn provision_future_phase_fixtures(
    su_pool: &PgPool,
    seed: &RlsSeedIds,
) -> Result<(), String> {
    let ddl = r#"
CREATE TABLE IF NOT EXISTS public.pay_ndfl_ledger (
    id TEXT COLLATE "C" NOT NULL,
    org_id TEXT COLLATE "C" NOT NULL,
    employee_subject_id TEXT COLLATE "C" NOT NULL,
    gross_minor BIGINT NOT NULL,
    is_sensitive BOOLEAN NOT NULL DEFAULT TRUE,
    PRIMARY KEY (org_id, id)
);
CALL axioma.install_paired_force_rls('public', 'pay_ndfl_ledger', 'org_id', NULL, 'is_sensitive', FALSE, FALSE, FALSE);

CREATE TABLE IF NOT EXISTS public.pii_vault_retention_hold (
    id TEXT COLLATE "C" NOT NULL,
    org_id TEXT COLLATE "C" NOT NULL,
    subject_id TEXT COLLATE "C" NOT NULL,
    hold_reason TEXT COLLATE "C" NOT NULL,
    is_active BOOLEAN NOT NULL DEFAULT TRUE,
    PRIMARY KEY (org_id, id)
);
CALL axioma.install_paired_force_rls('public', 'pii_vault_retention_hold', 'org_id', NULL, NULL, FALSE, FALSE, FALSE);

CREATE TABLE IF NOT EXISTS public.pii_vault_subject (
    id TEXT COLLATE "C" NOT NULL,
    org_id TEXT COLLATE "C" NOT NULL,
    ciphertext BYTEA NOT NULL,
    PRIMARY KEY (org_id, id)
);
CALL axioma.install_paired_force_rls('public', 'pii_vault_subject', 'org_id', NULL, NULL, FALSE, FALSE, FALSE);

DROP POLICY IF EXISTS axg_scope_select ON public.pii_vault_subject;
CREATE POLICY axg_scope_select ON public.pii_vault_subject AS PERMISSIVE FOR SELECT TO axioma_app
USING (
    (SELECT axioma.current_actor_id()) IS NOT NULL
    AND (
        NOT EXISTS (
            SELECT 1 FROM public.pii_vault_retention_hold h
            WHERE h.org_id = public.pii_vault_subject.org_id
              AND h.subject_id = public.pii_vault_subject.id
              AND h.is_active
        )
        OR (SELECT axioma.current_active_persona()) = 'pii.statutory_archive.read'
    )
);

CREATE TABLE IF NOT EXISTS public.cst_record (
    id TEXT COLLATE "C" NOT NULL,
    org_id TEXT COLLATE "C" NOT NULL,
    balance_minor BIGINT NOT NULL,
    is_sandbox BOOLEAN NOT NULL DEFAULT FALSE,
    PRIMARY KEY (org_id, id)
);
CALL axioma.install_paired_force_rls('public', 'cst_record', 'org_id', NULL, NULL, FALSE, FALSE, TRUE);
DROP POLICY IF EXISTS axg_tenant ON public.cst_record;
CREATE POLICY axg_tenant ON public.cst_record AS RESTRICTIVE FOR ALL TO axioma_app
USING (org_id = (SELECT axioma.current_org_id()) AND is_sandbox = (SELECT axioma.is_sandbox()))
WITH CHECK (org_id = (SELECT axioma.current_org_id()) AND is_sandbox = (SELECT axioma.is_sandbox()));

CREATE TABLE IF NOT EXISTS public.agt_confirmation_tokens (
    id TEXT COLLATE "C" NOT NULL,
    org_id TEXT COLLATE "C" NOT NULL,
    staff_id TEXT COLLATE "C" NOT NULL,
    bound_staff_epoch BIGINT NOT NULL,
    bound_assignment_epoch BIGINT NOT NULL,
    bound_engagement_epoch BIGINT NOT NULL,
    status TEXT COLLATE "C" NOT NULL DEFAULT 'PENDING',
    PRIMARY KEY (org_id, id)
);
CALL axioma.install_paired_force_rls('public', 'agt_confirmation_tokens', 'org_id', NULL, NULL, FALSE, FALSE, FALSE);

CREATE OR REPLACE FUNCTION axioma.fn_m13_enforce_period_lock()
RETURNS TRIGGER
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
DECLARE
    v_lock_status TEXT;
BEGIN
    SELECT lock_status INTO v_lock_status
    FROM public.fin_period_lock
    WHERE org_id = NEW.org_id AND book_code = NEW.book_code AND period_id = NEW.posting_period
    FOR SHARE;

    IF v_lock_status IN ('HARD_CLOSED', 'BFO_APPROVED_SEALED') THEN
        RAISE EXCEPTION 'ERR_PERIOD_CLOSED: book % period % is %', NEW.book_code, NEW.posting_period, v_lock_status
            USING ERRCODE = '55000';
    END IF;
    RETURN NEW;
END;
$$;
ALTER FUNCTION axioma.fn_m13_enforce_period_lock() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.fn_m13_enforce_period_lock() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.fn_m13_enforce_period_lock() TO axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker;

DROP TRIGGER IF EXISTS trg_m13_period_lock ON public.fin_journal_entry;
CREATE TRIGGER trg_m13_period_lock
    BEFORE INSERT ON public.fin_journal_entry
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_m13_enforce_period_lock();

CREATE OR REPLACE FUNCTION axioma.fn_m14_storno_target_guard()
RETURNS TRIGGER
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
DECLARE
    v_orig_sens BOOLEAN;
BEGIN
    IF NEW.storno_of_line_id IS NULL THEN
        RETURN NEW;
    END IF;
    SELECT is_sensitive_entry INTO v_orig_sens
    FROM public.fin_journal_line
    WHERE org_id = NEW.org_id AND id = NEW.storno_of_line_id;

    -- Uniform fail-closed error whether target is absent OR hidden sensitive (0 existence oracle!)
    IF NOT FOUND OR (v_orig_sens AND NOT axioma.can_read_sensitive()) THEN
        RAISE EXCEPTION 'I3_INVALID_STORNO_TARGET'
            USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END;
$$;
ALTER FUNCTION axioma.fn_m14_storno_target_guard() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.fn_m14_storno_target_guard() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.fn_m14_storno_target_guard() TO axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker;

DROP TRIGGER IF EXISTS trg_m14_storno_target ON public.fin_journal_line;
CREATE TRIGGER trg_m14_storno_target
    BEFORE INSERT ON public.fin_journal_line
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_m14_storno_target_guard();
"#;
    sqlx::raw_sql(AssertSqlSafe(ddl.to_owned()))
        .execute(su_pool)
        .await
        .map_err(|e| format!("provision_future_phase_fixtures DDL failed: {e}"))?;

    // Seed accounts 26, 60 & 70, payroll sensitive 2-leg entry (26 Dr / 70 Cr) + balanced plain
    // rent entry (26 Dr / 60 Cr), pay_ndfl_ledger rows, pii_vault_subject + hold, cst_record,
    // HARD_CLOSED lock, and Control Plane partner tables for live M11 epoch bumps.
    sqlx::query(
        "INSERT INTO public.fin_account_version \
         (id, org_id, created_at, account_id, code, account_class, account_kind, is_postable, name_i18n, parent_path, valid_from, recorded_at) \
         VALUES \
         ('acv_01J00000000000000000000026', $1, 1000, 'acc_01J00000000000000000000026', '26', 'balance', 'active', TRUE, '{\"ru\":\"26\"}', '/', '2026-01-01', 1000), \
         ('acv_01J00000000000000000000060', $1, 1000, 'acc_01J00000000000000000000060', '60', 'balance', 'passive', TRUE, '{\"ru\":\"60\"}', '/', '2026-01-01', 1000), \
         ('acv_01J00000000000000000000070', $1, 1000, 'acc_01J00000000000000000000070', '70', 'balance', 'passive', TRUE, '{\"ru\":\"70\"}', '/', '2026-01-01', 1000) \
         ON CONFLICT DO NOTHING",
    )
    .bind(&seed.org_alpha)
    .execute(su_pool)
    .await
    .map_err(|e| format!("seed fin_account_version: {e}"))?;

    sqlx::query(
        "INSERT INTO public.fin_period_lock (org_id, book_code, period_id, lock_status, lock_epoch, updated_by, updated_at) \
         VALUES \
         ($1, 'RSBU', '2026-03', 'HARD_CLOSED', 1, 'usr_01J00000000000000000000001', 1000), \
         ($1, 'RSBU', '2026-06', 'OPEN', 1, 'usr_01J00000000000000000000001', 1000) \
         ON CONFLICT DO NOTHING",
    )
    .bind(&seed.org_alpha)
    .execute(su_pool)
    .await
    .map_err(|e| format!("seed fin_period_lock: {e}"))?;

    // Seed sealed journal entries in canonical T12 order: header -> balanced 2-leg lines -> seal
    // (with local axioma.org_id set so SECURITY DEFINER `axioma_ledger_guard` validates T12 I1a!).
    let mut tx = su_pool
        .begin()
        .await
        .map_err(|e| format!("seed ledger begin: {e}"))?;
    sqlx::query("SELECT set_config('axioma.org_id', $1, true)")
        .bind(&seed.org_alpha)
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("seed ledger org guc: {e}"))?;
    sqlx::query(
        "INSERT INTO public.fin_journal_entry \
         (id, org_id, created_at, seal_entry_id, book_code, occurred_on, posting_period, posted_at, description, entry_kind, is_red_storno, posted_by, functional_currency) \
         VALUES \
         ('jrn_01J00000000000000000000801', $1, 1000, 'jrn_01J00000000000000000000801', 'RSBU', '2026-06-15', '2026-06', 1000, 'Payroll', 'regular', FALSE, $2, 'RUB'), \
         ('jrn_01J00000000000000000000802', $1, 1000, 'jrn_01J00000000000000000000802', 'RSBU', '2026-06-15', '2026-06', 1000, 'Office Rent', 'regular', FALSE, $2, 'RUB') \
         ON CONFLICT DO NOTHING",
    )
    .bind(&seed.org_alpha)
    .bind(&seed.actor_alpha)
    .execute(&mut *tx)
    .await
    .map_err(|e| format!("seed fin_journal_entry: {e}"))?;

    sqlx::query(
        "INSERT INTO public.fin_journal_line \
         (id, org_id, created_at, entry_id, book_code, line_no, side, account_version_id, amount_minor, currency, base_amount_minor, qty_micro, is_red_storno, is_sensitive_entry) \
         VALUES \
         ('jln_01J00000000000000000000801', $1, 1000, 'jrn_01J00000000000000000000801', 'RSBU', 1, 'debit',  'acv_01J00000000000000000000026', 50000000, 'RUB', 50000000, 0, FALSE, TRUE), \
         ('jln_01J00000000000000000000802', $1, 1000, 'jrn_01J00000000000000000000801', 'RSBU', 2, 'credit', 'acv_01J00000000000000000000070', 50000000, 'RUB', 50000000, 0, FALSE, TRUE), \
         ('jln_01J00000000000000000000803', $1, 1000, 'jrn_01J00000000000000000000802', 'RSBU', 1, 'debit',  'acv_01J00000000000000000000026', 10000000, 'RUB', 10000000, 0, FALSE, FALSE), \
         ('jln_01J00000000000000000000804', $1, 1000, 'jrn_01J00000000000000000000802', 'RSBU', 2, 'credit', 'acv_01J00000000000000000000060', 10000000, 'RUB', 10000000, 0, FALSE, FALSE) \
         ON CONFLICT DO NOTHING",
    )
    .bind(&seed.org_alpha)
    .execute(&mut *tx)
    .await
    .map_err(|e| format!("seed fin_journal_line: {e}"))?;

    sqlx::query(
        "INSERT INTO public.fin_entry_seal (org_id, entry_id, sealed_at, sealed_by) \
         VALUES \
         ($1, 'jrn_01J00000000000000000000801', 1000, $2), \
         ($1, 'jrn_01J00000000000000000000802', 1000, $2) \
         ON CONFLICT DO NOTHING",
    )
    .bind(&seed.org_alpha)
    .bind(&seed.actor_alpha)
    .execute(&mut *tx)
    .await
    .map_err(|e| format!("seed fin_entry_seal: {e}"))?;
    tx.commit()
        .await
        .map_err(|e| format!("seed ledger commit: {e}"))?;

    sqlx::query(
        "INSERT INTO public.pay_ndfl_ledger (id, org_id, employee_subject_id, gross_minor, is_sensitive) \
         VALUES \
         ('ndl_01J00000000000000000000901', $1, 'pty_01J00000000000000000000901', 30000000, TRUE), \
         ('ndl_01J00000000000000000000902', $1, 'pty_01J00000000000000000000902', 20000000, TRUE) \
         ON CONFLICT DO NOTHING",
    )
    .bind(&seed.org_alpha)
    .execute(su_pool)
    .await
    .map_err(|e| format!("seed pay_ndfl_ledger: {e}"))?;

    sqlx::query(
        "INSERT INTO public.pii_vault_subject (id, org_id, ciphertext) \
         VALUES \
         ('pii_01J00000000000000000001001', $1, '\\xdeadbeef'), \
         ('pii_01J00000000000000000001002', $1, '\\xcafebabe') \
         ON CONFLICT DO NOTHING",
    )
    .bind(&seed.org_alpha)
    .execute(su_pool)
    .await
    .map_err(|e| format!("seed pii_vault_subject: {e}"))?;

    sqlx::query(
        "INSERT INTO public.pii_vault_retention_hold (id, org_id, subject_id, hold_reason, is_active) \
         VALUES ('hld_01J00000000000000000001001', $1, 'pii_01J00000000000000000001001', 'STATUTORY_402FZ_5Y', TRUE) \
         ON CONFLICT DO NOTHING",
    )
    .bind(&seed.org_alpha)
    .execute(su_pool)
    .await
    .map_err(|e| format!("seed pii_vault_retention_hold: {e}"))?;

    sqlx::query(
        "INSERT INTO public.cst_record (id, org_id, balance_minor, is_sandbox) \
         VALUES \
         ('cst_01J00000000000000000001201', $1, 100000, FALSE), \
         ('cst_01J00000000000000000001202', $1, 999999, TRUE) \
         ON CONFLICT DO NOTHING",
    )
    .bind(&seed.org_alpha)
    .execute(su_pool)
    .await
    .map_err(|e| format!("seed cst_record: {e}"))?;

    sqlx::query(
        "INSERT INTO public.agt_confirmation_tokens \
         (id, org_id, staff_id, bound_staff_epoch, bound_assignment_epoch, bound_engagement_epoch, status) \
         VALUES \
         ('tok_01J00000000000000000001101', $1, 'stf_01J00000000000000000001101', 1, 1, 1, 'PENDING'), \
         ('tok_01J00000000000000000001102', $1, 'stf_01J00000000000000000001101', 2, 1, 1, 'PENDING'), \
         ('tok_01J00000000000000000001103', $1, 'stf_01J00000000000000000001101', 2, 2, 1, 'PENDING') \
         ON CONFLICT DO NOTHING",
    )
    .bind(&seed.org_alpha)
    .execute(su_pool)
    .await
    .map_err(|e| format!("seed agt_confirmation_tokens: {e}"))?;

    // Seed authoritative Control Plane rows in `aifina_cp` for live M11 epoch bumps!
    sqlx::query(
        "INSERT INTO aifina_cp.cp_tenant_account (id, owner_identity_id, display_name, tier_plan) \
         VALUES ($1, $2, 'Tenant Alpha', 'PRO') ON CONFLICT (id) DO NOTHING",
    )
    .bind(&seed.tenant_id)
    .bind(&seed.actor_alpha)
    .execute(su_pool)
    .await
    .map_err(|e| format!("seed cp_tenant_account: {e}"))?;

    sqlx::query(
        "INSERT INTO aifina_cp.cp_pod_catalog \
         (pod_id, tier_kind, region_code, odyssey_rw_endpoint, odyssey_ro_endpoint, direct_pg_migrator_dsn_ref, capacity_max_orgs, status) \
         VALUES ('pod_rls_ci', 'SHARED_POD', 'ru-msk', 'postgres://odyssey/rw', 'postgres://odyssey/ro', 'vault://mig', 4000, 'ONLINE_ACCEPTING') \
         ON CONFLICT (pod_id) DO NOTHING",
    )
    .execute(su_pool)
    .await
    .map_err(|e| format!("seed cp_pod_catalog: {e}"))?;

    sqlx::query(
        "INSERT INTO aifina_cp.cp_tenant_placement (org_id, tenant_account_id, pod_id, db_name, placement_epoch, freeze_state) \
         VALUES ($1, $2, 'pod_rls_ci', 'aifina_rls_ci', 1, 'ACTIVE') ON CONFLICT (org_id) DO NOTHING",
    )
    .bind(&seed.org_alpha)
    .bind(&seed.tenant_id)
    .execute(su_pool)
    .await
    .map_err(|e| format!("seed cp_tenant_placement: {e}"))?;

    sqlx::query(
        "INSERT INTO aifina_cp.cp_partner_firm (id, owner_identity_id, slug, brand_name, affinity_bucket, staff_epoch, status) \
         VALUES ('prt_01J00000000000000000001101', $1, 'partner-m11', 'Partner M11', 1, 1, 'ACTIVE') \
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(&seed.actor_alpha)
    .execute(su_pool)
    .await
    .map_err(|e| format!("seed cp_partner_firm: {e}"))?;

    sqlx::query(
        "INSERT INTO aifina_cp.cp_partner_staff (id, partner_firm_id, identity_id, conveyor_role, assignment_epoch, status) \
         VALUES ('stf_01J00000000000000000001101', 'prt_01J00000000000000000001101', $1, 'LEAD_ACCOUNTANT', 1, 'ACTIVE') \
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(&seed.actor_alpha)
    .execute(su_pool)
    .await
    .map_err(|e| format!("seed cp_partner_staff: {e}"))?;

    sqlx::query(
        "INSERT INTO aifina_cp.cp_partner_client_grant \
         (id, partner_firm_id, tenant_account_id, org_id, workspace_mode, funding_mode, mchd_registry_guid, engagement_epoch, staff_epoch_snapshot, status) \
         VALUES ('grt_01J00000000000000000001101', 'prt_01J00000000000000000001101', $1, $2, 'COLLABORATIVE', 'direct', '550e8400-e29b-41d4-a716-446655440000', 1, 1, 'ACTIVE') \
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(&seed.tenant_id)
    .bind(&seed.org_alpha)
    .execute(su_pool)
    .await
    .map_err(|e| format!("seed cp_partner_client_grant: {e}"))?;

    Ok(())
}

/// `M08`: Linear accountant (`read_sensitive = false`) cannot see EITHER payroll posting leg
/// (Dr 26 / Cr 70), and SCP aggregate permits ONLY `k >= 3 && 2 * max <= total` (tested at equality!).
pub async fn run_m08(runtime_pool: &PgPool, seed: &RlsSeedIds) -> Result<MutantOutcome, String> {
    let mk_ctx = |sens: bool| TenantPrologueCtx {
        tenant_id: seed.tenant_id.clone(),
        org_id: seed.org_alpha.clone(),
        actor_id: seed.actor_alpha.clone(),
        active_persona: "primary_accountant".to_owned(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: sens,
        sandbox: false,
        placement_epoch: 1,
    };

    // Linear accountant (read_sensitive = false)
    let mut tx_lin = TenantTx::begin(runtime_pool, TenantTxPrologue::read(mk_ctx(false)))
        .await
        .map_err(|e| format!("M08 tx_lin: {e}"))?;
    let lin_payroll_legs: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.fin_journal_line WHERE entry_id = 'jrn_01J00000000000000000000801'",
    )
    .fetch_one(tx_lin.conn())
    .await
    .map_err(|e| format!("M08 lin payroll legs: {e}"))?;
    let lin_plain_26: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.fin_journal_line \
         WHERE entry_id = 'jrn_01J00000000000000000000802' \
           AND account_version_id = 'acv_01J00000000000000000000026'",
    )
    .fetch_one(tx_lin.conn())
    .await
    .map_err(|e| format!("M08 lin plain 26: {e}"))?;
    tx_lin
        .commit()
        .await
        .map_err(|e| format!("M08 commit lin: {e}"))?;

    // Positive control: hr_payroll (read_sensitive = true) sees BOTH payroll legs (26 + 70)
    let mut tx_hr = TenantTx::begin(runtime_pool, TenantTxPrologue::read(mk_ctx(true)))
        .await
        .map_err(|e| format!("M08 tx_hr: {e}"))?;
    let hr_payroll_legs: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.fin_journal_line WHERE entry_id = 'jrn_01J00000000000000000000801'",
    )
    .fetch_one(tx_hr.conn())
    .await
    .map_err(|e| format!("M08 hr payroll legs: {e}"))?;
    tx_hr
        .commit()
        .await
        .map_err(|e| format!("M08 commit hr: {e}"))?;

    // SCP threshold boundary equality tests (0 floats):
    let scp_k2_denied = !scp_payroll_aggregate_allowed(&[50_000, 50_000]);
    let scp_k3_exact_50pct_allowed = scp_payroll_aggregate_allowed(&[50_000, 25_000, 25_000]);
    let scp_k3_over_50pct_denied = !scp_payroll_aggregate_allowed(&[50_001, 25_000, 24_999]);

    let killed = lin_payroll_legs == 0
        && lin_plain_26 == 1
        && hr_payroll_legs == 2
        && scp_k2_denied
        && scp_k3_exact_50pct_allowed
        && scp_k3_over_50pct_denied;

    Ok(MutantOutcome {
        id: "M08".to_owned(),
        name: "Two-legged payroll hide + SCP k>=3 & 2*max<=total boundary equality".to_owned(),
        killed,
        detail: format!(
            "lin_payroll_legs={lin_payroll_legs}, lin_plain_26={lin_plain_26}, hr_payroll_legs={hr_payroll_legs}, scp_boundaries=({scp_k2_denied},{scp_k3_exact_50pct_allowed},{scp_k3_over_50pct_denied})"
        ),
    })
}

/// `M09`: Reading named `pay_ndfl_ledger` under `AuditReadObligation` rolls back BEFORE any row
/// is returned when writing to `authz_read_audit` fails (`Δ1` fail-closed).
pub async fn run_m09(su_pool: &PgPool, seed: &RlsSeedIds) -> Result<MutantOutcome, String> {
    let mut tx = su_pool
        .begin()
        .await
        .map_err(|e| format!("M09 begin: {e}"))?;
    sqlx::query("SAVEPOINT sp_m09_root")
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("M09 sp root: {e}"))?;

    // Positive control: audited read writes to authz_read_audit and returns 2 rows
    sqlx::query("SET LOCAL ROLE aifina_runtime")
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("M09 role 1: {e}"))?;
    set_local_8guc(
        &mut tx,
        seed,
        &LocalGucParams {
            org_id: &seed.org_alpha,
            actor_id: &seed.actor_alpha,
            persona: "hr_payroll",
            dirs: "*",
            read_sensitive: true,
            sandbox: false,
        },
    )
    .await?;
    let pos_rows = execute_audited_ndfl_read(&mut tx, seed, "aud_01J00000000000000000000901").await;
    let positive_ok = matches!(&pos_rows, Ok(rows) if rows.len() == 2);

    // Inject artificial audit-write failure trigger inside nested savepoint
    sqlx::query("RESET ROLE")
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("M09 reset role: {e}"))?;
    sqlx::raw_sql(
        "CREATE OR REPLACE FUNCTION axioma.fn_m09_fail_audit_write() RETURNS TRIGGER LANGUAGE plpgsql AS $$ \
         BEGIN RAISE EXCEPTION 'ERR_AUDIT_WRITE_FAILED' USING ERRCODE = '53100'; END; $$; \
         CREATE TRIGGER trg_m09_fail_audit BEFORE INSERT ON public.authz_read_audit \
         FOR EACH ROW EXECUTE FUNCTION axioma.fn_m09_fail_audit_write();",
    )
    .execute(&mut *tx)
    .await
    .map_err(|e| format!("M09 inject trigger: {e}"))?;

    sqlx::query("SAVEPOINT sp_m09_read")
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("M09 sp read: {e}"))?;
    sqlx::query("SET LOCAL ROLE aifina_runtime")
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("M09 role 2: {e}"))?;
    let neg_rows = execute_audited_ndfl_read(&mut tx, seed, "aud_01J00000000000000000000902").await;
    let rolled_back_zero_rows = neg_rows.is_err();

    sqlx::query("ROLLBACK TO SAVEPOINT sp_m09_read")
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("M09 rb read: {e}"))?;
    sqlx::query("RESET ROLE")
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("M09 reset role 2: {e}"))?;
    sqlx::query("ROLLBACK TO SAVEPOINT sp_m09_root")
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("M09 rb root: {e}"))?;
    let _ = tx.rollback().await;

    let killed = positive_ok && rolled_back_zero_rows;
    Ok(MutantOutcome {
        id: "M09".to_owned(),
        name: "Audit-write failure rolls back named pay_ndfl_ledger read before returning rows"
            .to_owned(),
        killed,
        detail: format!(
            "positive_audited_rows_ok={positive_ok}, audit_failure_aborted_zero_rows={rolled_back_zero_rows}"
        ),
    })
}

async fn execute_audited_ndfl_read(
    conn: &mut sqlx::PgConnection,
    seed: &RlsSeedIds,
    audit_id: &str,
) -> Result<Vec<String>, sqlx::Error> {
    // AuditReadObligation Δ1: write audit record in SAME tx BEFORE returning rows!
    let rows: Vec<String> =
        sqlx::query_scalar("SELECT id FROM public.pay_ndfl_ledger ORDER BY id ASC")
            .fetch_all(&mut *conn)
            .await?;

    sqlx::query(
        "INSERT INTO public.authz_read_audit \
         (id, org_id, created_at, version, user_id, actor_kind, resource_type, resource_id, sensitivity, occurred_at, channel, row_count) \
         VALUES ($1, $2, 1000, 1, $3, 'human', 'pay_ndfl_ledger', 'batch', 'executive_payroll', 1000, 'rest_export', $4)",
    )
    .bind(audit_id)
    .bind(&seed.org_alpha)
    .bind(&seed.actor_alpha)
    .bind(i64::try_from(rows.len()).unwrap_or(0))
    .execute(&mut *conn)
    .await?;

    Ok(rows)
}

/// `M10`: Active `pii_vault_retention_hold` denies operational & AI reads while preserving
/// `pii.statutory_archive.read` access.
pub async fn run_m10(runtime_pool: &PgPool, seed: &RlsSeedIds) -> Result<MutantOutcome, String> {
    let query_held_count = |persona: &str| {
        let persona_owned = persona.to_owned();
        let ctx = TenantPrologueCtx {
            tenant_id: seed.tenant_id.clone(),
            org_id: seed.org_alpha.clone(),
            actor_id: seed.actor_alpha.clone(),
            active_persona: persona_owned.clone(),
            visible_direction_ids: "*".to_owned(),
            read_sensitive: true,
            sandbox: false,
            placement_epoch: 1,
        };
        async move {
            let mut tx = TenantTx::begin(runtime_pool, TenantTxPrologue::read(ctx))
                .await
                .map_err(|e| format!("M10 TenantTx ({persona_owned}): {e}"))?;
            let held: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM public.pii_vault_subject WHERE id = 'pii_01J00000000000000000001001'",
            )
            .fetch_one(tx.conn())
            .await
            .map_err(|e| format!("M10 held ({persona_owned}): {e}"))?;
            let unheld: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM public.pii_vault_subject WHERE id = 'pii_01J00000000000000000001002'",
            )
            .fetch_one(tx.conn())
            .await
            .map_err(|e| format!("M10 unheld ({persona_owned}): {e}"))?;
            tx.commit()
                .await
                .map_err(|e| format!("M10 commit ({persona_owned}): {e}"))?;
            Ok::<(i64, i64), String>((held, unheld))
        }
    };

    let (op_held, op_unheld) = query_held_count("primary_accountant").await?;
    let (ai_held, _ai_unheld) = query_held_count("ai_agent").await?;
    let (archive_held, archive_unheld) = query_held_count("pii.statutory_archive.read").await?;

    let killed =
        op_held == 0 && op_unheld == 1 && ai_held == 0 && archive_held == 1 && archive_unheld == 1;
    Ok(MutantOutcome {
        id: "M10".to_owned(),
        name: "Retention hold denies operational & AI reads while preserving statutory archive"
            .to_owned(),
        killed,
        detail: format!(
            "op=(held:{op_held},unheld:{op_unheld}), ai_held={ai_held}, statutory_archive=(held:{archive_held},unheld:{archive_unheld})"
        ),
    })
}

/// `M11`: Independent authoritative Control Plane bumps of `staff_epoch`, `assignment_epoch`, and
/// `engagement_epoch` in `aifina_cp` immediately reject stale sessions through `PlacementRouter`
/// AND reject stale `agt_confirmation_tokens` in `< 1 second`.
pub async fn run_m11(
    su_pool: &PgPool,
    cp_pool: &PgPool,
    runtime_pool: &PgPool,
    seed: &RlsSeedIds,
) -> Result<MutantOutcome, String> {
    const FIRM_ID: &str = "prt_01J00000000000000000001101";
    const STAFF_ID: &str = "stf_01J00000000000000000001101";
    const GRANT_ID: &str = "grt_01J00000000000000000001101";

    let router = PlacementRouter::with_control_plane(cp_pool.clone());
    let ctx = TenantPrologueCtx {
        tenant_id: seed.tenant_id.clone(),
        org_id: seed.org_alpha.clone(),
        actor_id: seed.actor_alpha.clone(),
        active_persona: "lead_accountant".to_owned(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: false,
        sandbox: false,
        placement_epoch: 1,
    };

    // Helper: reads LIVE authoritative epochs from `aifina_cp` and checks whether a confirmation
    // token bound to prior epochs is still admitted.
    let check_token_against_live_cp = |token_id: &'static str| {
        let ctx_c = ctx.clone();
        async move {
            let live = TenantPodRepo::get_partner_session_epochs(
                cp_pool,
                FIRM_ID,
                &seed.actor_alpha,
                &seed.org_alpha,
            )
            .await
            .map_err(|e| format!("M11 live cp epochs: {e}"))?
            .ok_or_else(|| "M11 missing seeded cp partner rows".to_owned())?;

            let mut tx = TenantTx::begin(runtime_pool, TenantTxPrologue::read(ctx_c))
                .await
                .map_err(|e| format!("M11 TenantTx: {e}"))?;
            let admitted: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM public.agt_confirmation_tokens \
                 WHERE id = $1 \
                   AND status = 'PENDING' \
                   AND bound_staff_epoch = $2 \
                   AND bound_assignment_epoch = $3 \
                   AND bound_engagement_epoch = $4",
            )
            .bind(token_id)
            .bind(live.staff_epoch)
            .bind(live.assignment_epoch)
            .bind(live.engagement_epoch)
            .fetch_one(tx.conn())
            .await
            .map_err(|e| format!("M11 token check: {e}"))?;
            tx.commit().await.map_err(|e| format!("M11 commit: {e}"))?;
            Ok::<i64, String>(admitted)
        }
    };

    // Positive baseline at authoritative (1, 1, 1): session & token BOTH admitted
    let base_session_ok = router
        .validate_partner_session_epochs(FIRM_ID, &seed.actor_alpha, &seed.org_alpha, 1, 1, 1)
        .await
        .is_ok();
    let base_tok_ok = check_token_against_live_cp("tok_01J00000000000000000001101").await? == 1;

    // Bump 1 (authoritative `cp_partner_firm.staff_epoch`: 1 -> 2 via SECURITY DEFINER CAS)
    let t1 = Instant::now();
    let next_staff = TenantPodRepo::bump_partner_staff_epoch(cp_pool, FIRM_ID, 1)
        .await
        .map_err(|e| format!("M11 bump staff_epoch: {e}"))?;
    let staff_stale_rejected = matches!(
        router
            .validate_partner_session_epochs(FIRM_ID, &seed.actor_alpha, &seed.org_alpha, 1, 1, 1)
            .await,
        Err(PgStoreError::PartnerSessionRevoked(_))
    );
    let staff_tok_rejected =
        check_token_against_live_cp("tok_01J00000000000000000001101").await? == 0;
    let ms_staff = t1.elapsed().as_millis();
    let staff_fresh_ok = next_staff == 2
        && router
            .validate_partner_session_epochs(FIRM_ID, &seed.actor_alpha, &seed.org_alpha, 2, 1, 1)
            .await
            .is_ok()
        && check_token_against_live_cp("tok_01J00000000000000000001102").await? == 1;

    // Bump 2 (authoritative `cp_partner_staff.assignment_epoch`: 1 -> 2)
    let t2 = Instant::now();
    sqlx::query("UPDATE aifina_cp.cp_partner_staff SET assignment_epoch = 2 WHERE id = $1")
        .bind(STAFF_ID)
        .execute(su_pool)
        .await
        .map_err(|e| format!("M11 bump assignment_epoch: {e}"))?;
    let assign_stale_rejected = matches!(
        router
            .validate_partner_session_epochs(FIRM_ID, &seed.actor_alpha, &seed.org_alpha, 2, 1, 1)
            .await,
        Err(PgStoreError::PartnerSessionRevoked(_))
    );
    let assign_tok_rejected =
        check_token_against_live_cp("tok_01J00000000000000000001102").await? == 0;
    let ms_assign = t2.elapsed().as_millis();
    let assign_fresh_ok = router
        .validate_partner_session_epochs(FIRM_ID, &seed.actor_alpha, &seed.org_alpha, 2, 2, 1)
        .await
        .is_ok()
        && check_token_against_live_cp("tok_01J00000000000000000001103").await? == 1;

    // Bump 3 (authoritative `cp_partner_client_grant.engagement_epoch`: 1 -> 2)
    let t3 = Instant::now();
    sqlx::query("UPDATE aifina_cp.cp_partner_client_grant SET engagement_epoch = 2 WHERE id = $1")
        .bind(GRANT_ID)
        .execute(su_pool)
        .await
        .map_err(|e| format!("M11 bump engagement_epoch: {e}"))?;
    let engage_stale_rejected = matches!(
        router
            .validate_partner_session_epochs(FIRM_ID, &seed.actor_alpha, &seed.org_alpha, 2, 2, 1)
            .await,
        Err(PgStoreError::PartnerSessionRevoked(_))
    );
    let engage_tok_rejected =
        check_token_against_live_cp("tok_01J00000000000000000001103").await? == 0;
    let ms_engage = t3.elapsed().as_millis();
    let engage_fresh_ok = router
        .validate_partner_session_epochs(FIRM_ID, &seed.actor_alpha, &seed.org_alpha, 2, 2, 2)
        .await
        .is_ok();

    let all_sub_1s = ms_staff < 1_000 && ms_assign < 1_000 && ms_engage < 1_000;
    let killed = base_session_ok
        && base_tok_ok
        && staff_stale_rejected
        && staff_tok_rejected
        && staff_fresh_ok
        && assign_stale_rejected
        && assign_tok_rejected
        && assign_fresh_ok
        && engage_stale_rejected
        && engage_tok_rejected
        && engage_fresh_ok
        && all_sub_1s;

    Ok(MutantOutcome {
        id: "M11".to_owned(),
        name: "Authoritative CP staff/assignment/engagement epoch bumps reject stale sessions & tokens < 1s"
            .to_owned(),
        killed,
        detail: format!(
            "base=({base_session_ok},{base_tok_ok}), staff_bump=({staff_stale_rejected},{staff_tok_rejected},{staff_fresh_ok},{ms_staff}ms), assign_bump=({assign_stale_rejected},{assign_tok_rejected},{assign_fresh_ok},{ms_assign}ms), engage_bump=({engage_stale_rejected},{engage_tok_rejected},{engage_fresh_ok},{ms_engage}ms)"
        ),
    })
}

/// `M12`: `OverlaySandbox` isolates sandbox balances from production and rejects sandbox writes
/// into `pii_vault_*` (`p_allow_in_sandbox = FALSE`) with `SQLSTATE 42501`.
pub async fn run_m12(runtime_pool: &PgPool, seed: &RlsSeedIds) -> Result<MutantOutcome, String> {
    let mk_ctx = |sandbox: bool| TenantPrologueCtx {
        tenant_id: seed.tenant_id.clone(),
        org_id: seed.org_alpha.clone(),
        actor_id: seed.actor_alpha.clone(),
        active_persona: "builtin.owner".to_owned(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: true,
        sandbox,
        placement_epoch: 1,
    };

    // Production session sees ONLY prod balance (100_000), never sandbox (999_999)
    let mut tx_prod = TenantTx::begin(runtime_pool, TenantTxPrologue::read(mk_ctx(false)))
        .await
        .map_err(|e| format!("M12 tx_prod: {e}"))?;
    let prod_sum: i64 =
        sqlx::query_scalar("SELECT COALESCE(SUM(balance_minor), 0)::BIGINT FROM public.cst_record")
            .fetch_one(tx_prod.conn())
            .await
            .map_err(|e| format!("M12 prod sum: {e}"))?;
    tx_prod
        .commit()
        .await
        .map_err(|e| format!("M12 prod commit: {e}"))?;

    // Sandbox session sees ONLY sandbox balance (999_999) and is blocked (42501) on pii_vault_subject write!
    let mut tx_sb = TenantTx::begin(runtime_pool, TenantTxPrologue::write(mk_ctx(true)))
        .await
        .map_err(|e| format!("M12 tx_sb: {e}"))?;
    let sb_sum: i64 =
        sqlx::query_scalar("SELECT COALESCE(SUM(balance_minor), 0)::BIGINT FROM public.cst_record")
            .fetch_one(tx_sb.conn())
            .await
            .map_err(|e| format!("M12 sb sum: {e}"))?;

    sqlx::query("SAVEPOINT sp_m12_vault")
        .execute(tx_sb.conn())
        .await
        .map_err(|e| format!("M12 sp vault: {e}"))?;
    let vault_ins = sqlx::query(
        "INSERT INTO public.pii_vault_subject (id, org_id, ciphertext) \
         VALUES ('pii_01J00000000000000000001299', $1, '\\x0102')",
    )
    .bind(&seed.org_alpha)
    .execute(tx_sb.conn())
    .await;
    let vault_42501 = is_sqlstate(&vault_ins, "42501");
    let _ = sqlx::query("ROLLBACK TO SAVEPOINT sp_m12_vault")
        .execute(tx_sb.conn())
        .await;
    let _ = tx_sb.rollback().await;

    let killed = prod_sum == 100_000 && sb_sum == 999_999 && vault_42501;
    Ok(MutantOutcome {
        id: "M12".to_owned(),
        name: "OverlaySandbox isolates balances and blocks pii_vault_* writes (42501)".to_owned(),
        killed,
        detail: format!(
            "prod_sum={prod_sum}, sandbox_sum={sb_sum}, vault_write_42501={vault_42501}"
        ),
    })
}

/// `M13`: `axg_guard_scope` on `axioma_ledger_guard` MUST be `FOR ALL` in catalog AND reject
/// `HARD_CLOSED` posting; downgrading to `FOR SELECT` breaks `FOR SHARE` and is caught.
pub async fn run_m13(su_pool: &PgPool, seed: &RlsSeedIds) -> Result<MutantOutcome, String> {
    let mut tx = su_pool
        .begin()
        .await
        .map_err(|e| format!("M13 begin: {e}"))?;
    sqlx::query("SAVEPOINT sp_m13_root")
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("M13 sp root: {e}"))?;

    // 1. Clean catalog check: axg_guard_scope cmd == 'ALL'
    let clean_cmd: String = sqlx::query_scalar(
        "SELECT cmd::text FROM pg_policies \
         WHERE schemaname = 'public' AND tablename = 'fin_period_lock' AND policyname = 'axg_guard_scope'",
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| format!("M13 clean cmd: {e}"))?;

    // 2. Positive control: posting into HARD_CLOSED '2026-03' is REJECTED with 55000 ERR_PERIOD_CLOSED
    sqlx::query("SAVEPOINT sp_m13_clean_post")
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("M13 sp clean post: {e}"))?;
    sqlx::query("SET LOCAL ROLE aifina_runtime")
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("M13 role 1: {e}"))?;
    set_local_8guc(
        &mut tx,
        seed,
        &LocalGucParams {
            org_id: &seed.org_alpha,
            actor_id: &seed.actor_alpha,
            persona: "chief_accountant",
            dirs: "*",
            read_sensitive: true,
            sandbox: false,
        },
    )
    .await?;
    let clean_post = sqlx::query(
        "INSERT INTO public.fin_journal_entry \
         (id, org_id, created_at, seal_entry_id, book_code, occurred_on, posting_period, posted_at, description, entry_kind, is_red_storno, posted_by, functional_currency) \
         VALUES ('jrn_01J00000000000000000001301', $1, 1000, 'jrn_01J00000000000000000001301', 'RSBU', '2026-03-15', '2026-03', 1000, 'ClosedPeriod', 'regular', FALSE, $2, 'RUB')",
    )
    .bind(&seed.org_alpha)
    .bind(&seed.actor_alpha)
    .execute(&mut *tx)
    .await;
    let clean_hard_closed_blocked = is_sqlstate(&clean_post, "55000");
    sqlx::query("ROLLBACK TO SAVEPOINT sp_m13_clean_post")
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("M13 rb clean post: {e}"))?;

    // 3. Inject M13 mutant: downgrade axg_guard_scope from FOR ALL to FOR SELECT
    sqlx::query("RESET ROLE")
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("M13 reset role: {e}"))?;
    sqlx::query("DROP POLICY axg_guard_scope ON public.fin_period_lock")
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("M13 drop guard scope: {e}"))?;
    sqlx::query(
        "CREATE POLICY axg_guard_scope ON public.fin_period_lock AS PERMISSIVE FOR SELECT TO axioma_ledger_guard \
         USING ((SELECT axioma.current_org_id()) IS NOT NULL)",
    )
    .execute(&mut *tx)
    .await
    .map_err(|e| format!("M13 downgrade guard scope: {e}"))?;

    let mutated_cmd: String = sqlx::query_scalar(
        "SELECT cmd::text FROM pg_policies \
         WHERE schemaname = 'public' AND tablename = 'fin_period_lock' AND policyname = 'axg_guard_scope'",
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| format!("M13 mutated cmd: {e}"))?;

    // Observe fail-open under downgraded FOR SELECT: INSERT into HARD_CLOSED no longer raises 55000!
    sqlx::query("SAVEPOINT sp_m13_mut_post")
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("M13 sp mut post: {e}"))?;
    sqlx::query("SET LOCAL ROLE aifina_runtime")
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("M13 role 2: {e}"))?;
    set_local_8guc(
        &mut tx,
        seed,
        &LocalGucParams {
            org_id: &seed.org_alpha,
            actor_id: &seed.actor_alpha,
            persona: "chief_accountant",
            dirs: "*",
            read_sensitive: true,
            sandbox: false,
        },
    )
    .await?;
    let mut_post = sqlx::query(
        "INSERT INTO public.fin_journal_entry \
         (id, org_id, created_at, seal_entry_id, book_code, occurred_on, posting_period, posted_at, description, entry_kind, is_red_storno, posted_by, functional_currency) \
         VALUES ('jrn_01J00000000000000000001302', $1, 1000, 'jrn_01J00000000000000000001302', 'RSBU', '2026-03-15', '2026-03', 1000, 'ClosedFailOpen', 'regular', FALSE, $2, 'RUB')",
    )
    .bind(&seed.org_alpha)
    .bind(&seed.actor_alpha)
    .execute(&mut *tx)
    .await;
    let mutant_failed_open = mut_post.is_ok();

    sqlx::query("ROLLBACK TO SAVEPOINT sp_m13_mut_post")
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("M13 rb mut post: {e}"))?;
    sqlx::query("RESET ROLE")
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("M13 reset role 2: {e}"))?;
    sqlx::query("ROLLBACK TO SAVEPOINT sp_m13_root")
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("M13 rb root: {e}"))?;
    let _ = tx.rollback().await;

    let killed = clean_cmd == "ALL"
        && clean_hard_closed_blocked
        && mutated_cmd == "SELECT"
        && mutant_failed_open;
    Ok(MutantOutcome {
        id: "M13".to_owned(),
        name: "axg_guard_scope FOR ALL catalog check + HARD_CLOSED period lock vs FOR SELECT fail-open"
            .to_owned(),
        killed,
        detail: format!(
            "clean_cmd={clean_cmd}, hard_closed_blocked={clean_hard_closed_blocked}, mutated_cmd={mutated_cmd}, mutant_failed_open={mutant_failed_open}"
        ),
    })
}

/// `M14`: Blind sensitive `INSERT` AND `UPDATE` rejected with `42501`, and hidden vs absent
/// `storno_of_line_id` produce byte-identical external error responses.
pub async fn run_m14(runtime_pool: &PgPool, seed: &RlsSeedIds) -> Result<MutantOutcome, String> {
    let ctx = TenantPrologueCtx {
        tenant_id: seed.tenant_id.clone(),
        org_id: seed.org_alpha.clone(),
        actor_id: seed.actor_alpha.clone(),
        active_persona: "primary_accountant".to_owned(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: false,
        sandbox: false,
        placement_epoch: 1,
    };
    let mut tx = TenantTx::begin(runtime_pool, TenantTxPrologue::write(ctx))
        .await
        .map_err(|e| format!("M14 TenantTx: {e}"))?;

    // 1. Blind sensitive INSERT -> 42501
    sqlx::query("SAVEPOINT sp_m14_ins")
        .execute(tx.conn())
        .await
        .map_err(|e| format!("M14 sp ins: {e}"))?;
    let blind_ins = sqlx::query(
        "INSERT INTO public.ref_article \
         (id, org_id, created_at, name, name_sort_key, is_active, parent_path, is_sensitive, article_kind, nu_deductible_mode) \
         VALUES ('art_01J00000000000000000001401', $1, 1000, 'BlindSens', 'blindsens', TRUE, '/', TRUE, 'PNL_EXP', 'FULL')",
    )
    .bind(&seed.org_alpha)
    .execute(tx.conn())
    .await;
    let blind_ins_42501 = is_sqlstate(&blind_ins, "42501");
    sqlx::query("ROLLBACK TO SAVEPOINT sp_m14_ins")
        .execute(tx.conn())
        .await
        .map_err(|e| format!("M14 rb ins: {e}"))?;

    // 2. Blind sensitive UPDATE (flipping visible plain row to is_sensitive = TRUE) -> 42501
    sqlx::query("SAVEPOINT sp_m14_upd")
        .execute(tx.conn())
        .await
        .map_err(|e| format!("M14 sp upd: {e}"))?;
    let blind_upd = sqlx::query(
        "UPDATE public.ref_article SET is_sensitive = TRUE WHERE id = $1 AND org_id = $2",
    )
    .bind(&seed.art_alpha_plain)
    .bind(&seed.org_alpha)
    .execute(tx.conn())
    .await;
    let blind_upd_42501 = is_sqlstate(&blind_upd, "42501");
    sqlx::query("ROLLBACK TO SAVEPOINT sp_m14_upd")
        .execute(tx.conn())
        .await
        .map_err(|e| format!("M14 rb upd: {e}"))?;

    // 3. Storno probing of hidden existing sensitive ULID vs completely absent ULID on an unsealed
    //    storno header (so `trg_m14_storno_target` fires rather than post-seal guard).
    sqlx::query(
        "INSERT INTO public.fin_journal_entry \
         (id, org_id, created_at, seal_entry_id, book_code, occurred_on, posting_period, posted_at, description, entry_kind, is_red_storno, posted_by, functional_currency) \
         VALUES ('jrn_01J00000000000000000001401', $1, 1000, 'jrn_01J00000000000000000001401', 'RSBU', '2026-06-15', '2026-06', 1000, 'StornoProbe', 'storno', TRUE, $2, 'RUB')",
    )
    .bind(&seed.org_alpha)
    .bind(&seed.actor_alpha)
    .execute(tx.conn())
    .await
    .map_err(|e| format!("M14 unsealed storno header: {e}"))?;

    sqlx::query("SAVEPOINT sp_m14_hidden")
        .execute(tx.conn())
        .await
        .map_err(|e| format!("M14 sp hidden: {e}"))?;
    let probe_hidden = sqlx::query(
        "INSERT INTO public.fin_journal_line \
         (id, org_id, created_at, entry_id, book_code, line_no, side, account_version_id, amount_minor, currency, base_amount_minor, qty_micro, storno_of_line_id, is_red_storno, is_sensitive_entry) \
         VALUES ('jln_01J00000000000000000001411', $1, 1000, 'jrn_01J00000000000000000001401', 'RSBU', 1, 'debit', 'acv_01J00000000000000000000026', -100, 'RUB', -100, 0, 'jln_01J00000000000000000000801', TRUE, FALSE)",
    )
    .bind(&seed.org_alpha)
    .execute(tx.conn())
    .await;
    sqlx::query("ROLLBACK TO SAVEPOINT sp_m14_hidden")
        .execute(tx.conn())
        .await
        .map_err(|e| format!("M14 rb hidden: {e}"))?;

    sqlx::query("SAVEPOINT sp_m14_absent")
        .execute(tx.conn())
        .await
        .map_err(|e| format!("M14 sp absent: {e}"))?;
    let probe_absent = sqlx::query(
        "INSERT INTO public.fin_journal_line \
         (id, org_id, created_at, entry_id, book_code, line_no, side, account_version_id, amount_minor, currency, base_amount_minor, qty_micro, storno_of_line_id, is_red_storno, is_sensitive_entry) \
         VALUES ('jln_01J00000000000000000001412', $1, 1000, 'jrn_01J00000000000000000001401', 'RSBU', 2, 'debit', 'acv_01J00000000000000000000026', -100, 'RUB', -100, 0, 'jln_01J00000000000000000009999', TRUE, FALSE)",
    )
    .bind(&seed.org_alpha)
    .execute(tx.conn())
    .await;
    sqlx::query("ROLLBACK TO SAVEPOINT sp_m14_absent")
        .execute(tx.conn())
        .await
        .map_err(|e| format!("M14 rb absent: {e}"))?;

    let _ = tx.rollback().await;

    let hidden_sig = extract_db_error_signature(&probe_hidden);
    let absent_sig = extract_db_error_signature(&probe_absent);

    // Map BOTH errors through the external RFC 9457 ProblemDetails + RFC 8785 JCS pipeline
    // to prove byte-identical external wire responses with zero existence-oracle leakage!
    let external_wire_jcs = |res: Result<_, sqlx::Error>| -> Option<(u16, String)> {
        let err = res.err()?;
        let prob = map_sqlx_error(err, &seed.org_alpha).to_problem_details();
        let jcs = canonicalize_jcs_string(&prob).ok()?;
        Some((prob.status, jcs))
    };
    let hidden_ext = external_wire_jcs(probe_hidden);
    let absent_ext = external_wire_jcs(probe_absent);

    let db_sig_ok = hidden_sig.is_some()
        && hidden_sig == absent_sig
        && hidden_sig
            .as_ref()
            .is_some_and(|(code, msg)| code == "23514" && msg == "I3_INVALID_STORNO_TARGET");
    let ext_wire_ok = matches!(
        (&hidden_ext, &absent_ext),
        (Some((st1, body1)), Some((st2, body2)))
            if *st1 == 422
                && st1 == st2
                && body1 == body2
                && !body1.contains("jln_01J00000000000000000000801")
                && !body1.contains("jln_01J00000000000000000009999")
    );

    let killed = blind_ins_42501 && blind_upd_42501 && db_sig_ok && ext_wire_ok;
    Ok(MutantOutcome {
        id: "M14".to_owned(),
        name: "Blind sensitive INSERT & UPDATE rejected (42501); hidden vs absent storno produce byte-identical external RFC 9457 JCS"
            .to_owned(),
        killed,
        detail: format!(
            "blind_ins_42501={blind_ins_42501}, blind_upd_42501={blind_upd_42501}, db_sig_ok={db_sig_ok}, ext_wire_ok={ext_wire_ok}, ext={hidden_ext:?}"
        ),
    })
}

fn extract_db_error_signature<T>(res: &Result<T, sqlx::Error>) -> Option<(String, String)> {
    match res {
        Err(sqlx::Error::Database(db_err)) => Some((
            db_err.code().map(|c| c.into_owned()).unwrap_or_default(),
            db_err.message().to_owned(),
        )),
        _ => None,
    }
}
