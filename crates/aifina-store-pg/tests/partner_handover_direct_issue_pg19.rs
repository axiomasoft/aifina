//! Live PostgreSQL 19 integration tests for atomic direct `.axlic` handover issuance,
//! single-worker serialization, persisted grace-boundary evidence, crash recovery,
//! disabled-subscription guard, FORCE RLS isolation, and real PG19 restart durability
//! (I42b / Z101 / Z102).

use std::collections::{BTreeMap, BTreeSet};
use std::net::{SocketAddr, TcpStream};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use aifina_core::PrefixedUlid;
use aifina_licensing::{
    AxlicIssueParams, AxlicIssuerService, FundingMode, InstanceContour, LeaseMode, PlaneCQuotasV1,
    TarifflerSignedSnapshotV1, TarifflerSnapshotPayloadV1, TksSubmissionProvider, TrustedKeyRing,
    parse_and_verify_axlic, parse_iso_utc_epoch_secs,
};
use aifina_partners::PartnerError;
use aifina_partners::client_handover::{HandoverRequest, PartnerHandoverRepository as _};
use aifina_store_pg::control_plane::apply_control_plane_migrations;
use aifina_store_pg::{
    DATA_PLANE_P27_PARTNER_TX2_DDL_SQL, DirectAxlicCommitOutcome, DirectAxlicWorkerClaim,
    GRACE_BASIS_GRANTED, GRACE_BASIS_SUSPENDED_NO_BASIS, HandoverIntentBinding,
    PgHandoverTarifflerSnapshotProvider, PgPartnerHandoverRepository, PlacementRouter,
    TenantPrologueCtx, begin_read_tx,
};
use aifina_testkit::TestPg19;
use ed25519_dalek::SigningKey;
use sqlx::postgres::PgPoolOptions;
use sqlx::{PgPool, Row};

const CLUSTER_INIT_SQL: &str =
    include_str!("../../../infra/pg19/init/00_cluster_roles_and_extensions.sql");
const PG19_BOOTSTRAP_SQL: &str = include_str!(
    "../../../plan/examples/migrations/0001_pg19_roles_gucs_and_paired_rls_helpers.sql"
);
const ROLE_PASSWORDS_SQL: &str = "
    ALTER ROLE aifina_migrator   WITH PASSWORD 'aifina_mig_pw';
    ALTER ROLE aifina_runtime    WITH PASSWORD 'aifina_rt_pw';
    ALTER ROLE aifina_worker     WITH PASSWORD 'aifina_wrk_pw';
    ALTER ROLE aifina_cp_runtime WITH PASSWORD 'aifina_cp_pw';
    ALTER ROLE aifina_replicator WITH PASSWORD 'aifina_rep_pw';";

// Z101 canonical UTC timestamps
const Z101_START_SECS: i64 = 1_796_600_000; // 2026-12-06T23:33:20Z
const Z101_PLUS_1D_SECS: i64 = 1_796_686_400; // +1 day
const Z101_GRACE_UNTIL_SECS: i64 = 1_797_809_600; // +14 days (expected)
const Z101_WRONG_RECALC_SECS: i64 = 1_797_896_000; // +15 days (erroneous recompute)
const Z101_PAID_THROUGH_SECS: i64 = 1_799_192_000; // +30 days (E34 paid boundary)

const TENANT_O: &str = "ten_01J00000000000000000000110";
const TENANT_B: &str = "ten_01J00000000000000000000120";
const ACC_O: &str = "acc_01J00000000000000000000110";
const ACC_B: &str = "acc_01J00000000000000000000120";
const ACC_C: &str = "acc_01J00000000000000000000130";
const ACC_D: &str = "acc_01J00000000000000000000140";
const ACC_E: &str = "acc_01J00000000000000000000150";
const ACC_F: &str = "acc_01J00000000000000000000155";
const ACC_G: &str = "acc_01J00000000000000000000156";
const ORG_O: &str = "org_01J00000000000000000000110";
const ORG_B: &str = "org_01J00000000000000000000120";
const ORG_C: &str = "org_01J00000000000000000000130";
const ORG_D: &str = "org_01J00000000000000000000140";
const ORG_E: &str = "org_01J00000000000000000000150";
const ORG_F: &str = "org_01J00000000000000000000155";
const ORG_G: &str = "org_01J00000000000000000000156";
const OWNER_O: &str = "usr_01J00000000000000000000110";
const OWNER_B: &str = "usr_01J00000000000000000000120";
const OWNER_C: &str = "usr_01J00000000000000000000130";
const OWNER_D: &str = "usr_01J00000000000000000000140";
const OWNER_E: &str = "usr_01J00000000000000000000150";
const OWNER_F: &str = "usr_01J00000000000000000000155";
const OWNER_G: &str = "usr_01J00000000000000000000156";
const FIRM_C: &str = "prt_01J00000000000000000000160";
const FIRM_C_OWNER: &str = "usr_01J00000000000000000000161";
const STAFF_C: &str = "pst_01J00000000000000000000162";
const STAFF_C_IDENT: &str = "usr_01J00000000000000000000163";
const GRANT_O: &str = "grt_01J00000000000000000000170";
const GRANT_B: &str = "grt_01J00000000000000000000171";
const GRANT_C: &str = "grt_01J00000000000000000000172";
const GRANT_D: &str = "grt_01J00000000000000000000173";
const GRANT_E: &str = "grt_01J00000000000000000000174";
const GRANT_F: &str = "grt_01J00000000000000000000175";
const GRANT_G: &str = "grt_01J00000000000000000000176";
const POOL_O: &str = "pas_01J00000000000000000000180";
const POOL_B: &str = "pas_01J00000000000000000000181";
const POOL_C: &str = "pas_01J00000000000000000000182";
const POOL_D: &str = "pas_01J00000000000000000000183";
const POOL_E: &str = "pas_01J00000000000000000000184";
const POOL_F: &str = "pas_01J00000000000000000000185";
const POOL_G: &str = "pas_01J00000000000000000000186";
const AGT_O: &str = "agp_01J00000000000000000000190";
const AGT_B: &str = "agp_01J00000000000000000000191";
const TOK_O: &str = "pct_01J00000000000000000000200";
const TOK_B: &str = "pct_01J00000000000000000000201";

fn format_unix_rfc3339(secs: i64) -> Result<String, String> {
    jiff::Timestamp::from_second(secs)
        .map(|ts| ts.to_string())
        .map_err(|e| format!("invalid unix secs {secs}: {e}"))
}

struct TestIssuer {
    service: AxlicIssuerService,
    trusted_keys: TrustedKeyRing,
    trf_sk: SigningKey,
}

impl TestIssuer {
    fn new() -> Self {
        let issuer_sk = SigningKey::from_bytes(&[0x55u8; 32]);
        let trf_sk = SigningKey::from_bytes(&[0x44u8; 32]);
        let mut trf_ring = TrustedKeyRing::empty();
        trf_ring.insert("trf-i42b-2026", trf_sk.verifying_key());
        let mut lic_ring = TrustedKeyRing::empty();
        lic_ring.insert("axioma-lic-ed25519-2026-q4", issuer_sk.verifying_key());
        let service = AxlicIssuerService::new("axioma-lic-ed25519-2026-q4", issuer_sk, trf_ring);
        Self {
            service,
            trusted_keys: lic_ring,
            trf_sk,
        }
    }

    fn signed_snapshot(&self, account_id: &str) -> Result<TarifflerSignedSnapshotV1, String> {
        AxlicIssuerService::sign_tariffler_snapshot(
            "trf-i42b-2026",
            &self.trf_sk,
            TarifflerSnapshotPayloadV1 {
                schema: "entitlement.snapshot.v1".to_owned(),
                product_code: None,
                edition: None,
                account_id: account_id.to_owned(),
                assignment_revision_id: "trf_rev_01J00000000000000000000110".to_owned(),
                policy_epoch: 1,
                funding_mode: FundingMode::SelfPay,
                active_slots: BTreeSet::from(["app:accounting".to_owned()]),
                slot_paid_through: Some(BTreeMap::from([(
                    "app:accounting".to_owned(),
                    "2027-01".to_owned(),
                )])),
                airgap_local_ai_ed25519_pub: None,
                quotas: PlaneCQuotasV1 {
                    max_active_orgs: Some(1),
                    max_concurrent_seats: Some(10),
                    max_active_venues: None,
                    max_storage_bytes: "1073741824".to_owned(),
                    monthly_ai_credits_minor: "100000".to_owned(),
                    extra_quotas: BTreeMap::new(),
                },
                scope_key: None,
                scope_attrs: None,
            },
        )
        .map_err(|e| e.to_string())
    }

    fn issue_direct_axlic(
        &self,
        account_id: &str,
        envelope_id: &str,
        prev_epoch: i64,
        issued_at_secs: i64,
        expires_at_secs: i64,
    ) -> Result<String, String> {
        let snapshot = self.signed_snapshot(account_id)?;
        let issued_at = format_unix_rfc3339(issued_at_secs)?;
        let expires_at = format_unix_rfc3339(expires_at_secs)?;
        let params = AxlicIssueParams {
            product_code: None,
            edition: None,
            envelope_id: envelope_id.to_owned(),
            previous_envelope_seq: prev_epoch,
            issued_at,
            contour: InstanceContour::SmbTeam,
            instance_id: None,
            lease_mode: LeaseMode::MonthlyCloudSlice,
            expires_at: Some(expires_at.clone()),
            paid_through_period: Some("2027-01".to_owned()),
            grace_days: 14,
            warn_before_days: 7,
            monotonic_clock_anchor_epoch_sec: issued_at_secs,
            hw_binding: None,
            hub_identity_pub_key: None,
            online_lease_until: None,
            activation_hold_until: None,
            rebind_lineage_parent: None,
            channels: vec!["stable".to_owned()],
            updates_until: expires_at,
            law_watch_deltas_enabled: true,
            tks_submission_provider: TksSubmissionProvider::OfflineXmlPdf417Only,
            tks_submission_orgs_quota: 1,
        };
        let verified = self
            .service
            .compile_and_sign(&snapshot, &params)
            .map_err(|p| format!("compile_and_sign failed: {} ({})", p.code, p.detail))?;
        aifina_core::canonicalize_jcs_string(&verified.envelope)
            .map_err(|e| format!("axlic JCS failed: {e}"))
    }
}

async fn connect_pool(dsn: &str) -> Result<PgPool, String> {
    PgPoolOptions::new()
        .max_connections(8)
        .connect(dsn)
        .await
        .map_err(|e| format!("connect failed: {e}"))
}

async fn bootstrap_schema_and_fixtures(admin_pool: &PgPool) -> Result<(), String> {
    sqlx::raw_sql(CLUSTER_INIT_SQL)
        .execute(admin_pool)
        .await
        .map_err(|e| format!("cluster init failed: {e}"))?;
    sqlx::raw_sql(ROLE_PASSWORDS_SQL)
        .execute(admin_pool)
        .await
        .map_err(|e| format!("role passwords failed: {e}"))?;
    sqlx::raw_sql(PG19_BOOTSTRAP_SQL)
        .execute(admin_pool)
        .await
        .map_err(|e| format!("pg19 bootstrap failed: {e}"))?;
    apply_control_plane_migrations(admin_pool)
        .await
        .map_err(|e| format!("cp migrations failed: {e}"))?;
    sqlx::raw_sql(DATA_PLANE_P27_PARTNER_TX2_DDL_SQL)
        .execute(admin_pool)
        .await
        .map_err(|e| format!("partner tx2 ddl failed: {e}"))?;

    sqlx::query(
        "INSERT INTO aifina_cp.cp_pod_catalog
             (pod_id, tier_kind, odyssey_rw_endpoint, odyssey_ro_endpoint,
              direct_pg_migrator_dsn_ref, capacity_max_orgs, active_orgs_count, status)
         VALUES ('pod_01', 'SHARED_POD', 'postgres://pod_01/rw', 'postgres://pod_01/ro',
                 'postgres://pod_01/mig', 500, 5, 'ONLINE_ACCEPTING')
         ON CONFLICT (pod_id) DO NOTHING",
    )
    .execute(admin_pool)
    .await
    .map_err(|e| e.to_string())?;

    sqlx::query(
        "INSERT INTO aifina_cp.cp_partner_firm
             (id, owner_identity_id, slug, brand_name, affinity_bucket, status)
         VALUES ($1, $2, 'firm-c', 'Firm C', 10, 'ACTIVE')
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(FIRM_C)
    .bind(FIRM_C_OWNER)
    .execute(admin_pool)
    .await
    .map_err(|e| e.to_string())?;

    sqlx::query(
        "INSERT INTO aifina_cp.cp_partner_staff
             (id, partner_firm_id, identity_id, conveyor_role, status)
         VALUES ($1, $2, $3, 'LEAD_ACCOUNTANT', 'ACTIVE')
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(STAFF_C)
    .bind(FIRM_C)
    .bind(STAFF_C_IDENT)
    .execute(admin_pool)
    .await
    .map_err(|e| e.to_string())?;

    let orgs = [
        (
            ACC_O,
            OWNER_O,
            ORG_O,
            GRANT_O,
            POOL_O,
            "Org O Z101",
            "VALID",
        ),
        (
            ACC_B,
            OWNER_B,
            ORG_B,
            GRANT_B,
            POOL_B,
            "Neighbor B",
            "VALID",
        ),
        (
            ACC_C,
            OWNER_C,
            ORG_C,
            GRANT_C,
            POOL_C,
            "Org C Partial",
            "VALID",
        ),
        (
            ACC_D,
            OWNER_D,
            ORG_D,
            GRANT_D,
            POOL_D,
            "Org D Suspended E60",
            "READ_ONLY_EXPIRED",
        ),
        (
            ACC_E,
            OWNER_E,
            ORG_E,
            GRANT_E,
            POOL_E,
            "Org E Race",
            "VALID",
        ),
        (
            ACC_F,
            OWNER_F,
            ORG_F,
            GRANT_F,
            POOL_F,
            "Org F Legacy Statutory",
            "LEGACY_STATUTORY_COMPLETION",
        ),
        (
            ACC_G,
            OWNER_G,
            ORG_G,
            GRANT_G,
            POOL_G,
            "Org G Reconcile & Lease",
            "VALID",
        ),
    ];
    for (acc, owner, org, grant, pool, name, plane_a_state) in orgs {
        sqlx::query(
            "INSERT INTO aifina_cp.cp_tenant_account (id, owner_identity_id, display_name, tier_plan)
             VALUES ($1, $2, $3, 'PRO')
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(acc)
        .bind(owner)
        .bind(name)
        .execute(admin_pool)
        .await
        .map_err(|e| e.to_string())?;

        sqlx::query(
            "INSERT INTO aifina_cp.cp_tenant_placement (org_id, tenant_account_id, pod_id, db_name, placement_epoch)
             VALUES ($1, $2, 'pod_01', 'aifina_pod_01', 7)
             ON CONFLICT (org_id) DO NOTHING",
        )
        .bind(org)
        .bind(acc)
        .execute(admin_pool)
        .await
        .map_err(|e| e.to_string())?;

        sqlx::query(
            "INSERT INTO aifina_cp.cp_org_eio_verification (org_id, identity_id, egrul_verified)
             VALUES ($1, $2, TRUE)
             ON CONFLICT (org_id, identity_id) DO UPDATE SET egrul_verified = TRUE",
        )
        .bind(org)
        .bind(owner)
        .execute(admin_pool)
        .await
        .map_err(|e| e.to_string())?;

        sqlx::query(
            "INSERT INTO aifina_cp.cp_partner_client_grant
                 (id, partner_firm_id, tenant_account_id, org_id, workspace_mode, funding_mode, engagement_epoch, status)
             VALUES ($1, $2, $3, $4, 'COLLABORATIVE', 'direct', 4, 'ACTIVE')
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(grant)
        .bind(FIRM_C)
        .bind(acc)
        .bind(org)
        .execute(admin_pool)
        .await
        .map_err(|e| e.to_string())?;

        sqlx::query(
            "INSERT INTO aifina_cp.cp_partner_pool_assignment
                 (id, partner_firm_id, staff_id, pool_code, client_org_id, conveyor_role,
                  assignment_epoch, engagement_epoch, is_active)
             VALUES ($1, $2, $3, 'default', $4, 'LEAD_ACCOUNTANT', 1, 4, TRUE)
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(pool)
        .bind(FIRM_C)
        .bind(STAFF_C)
        .bind(org)
        .execute(admin_pool)
        .await
        .map_err(|e| e.to_string())?;

        let sha = "a".repeat(64);
        sqlx::query(
            "INSERT INTO aifina_cp.cp_account_entitlement
                 (tenant_account_id, last_accepted_envelope_seq, payload_sha256, envelope_jcs,
                  ed25519_signature_hex, plane_a_state, paid_through_period)
             VALUES ($1, 1, $2, '{\"paidThroughSecs\":1799192000}', '00', $3, '2027-01')
             ON CONFLICT (tenant_account_id) DO UPDATE SET plane_a_state = EXCLUDED.plane_a_state",
        )
        .bind(acc)
        .bind(&sha)
        .bind(plane_a_state)
        .execute(admin_pool)
        .await
        .map_err(|e| e.to_string())?;
    }

    // Seed Data Plane `core_organization` rows for begin_write_tx / begin_read_tx prologue.
    sqlx::query(
        "INSERT INTO public.ref_currency
             (id, code, numeric_code, minor_exponent, rounding_mode_amount, rounding_mode_price, created_at)
         VALUES ('cur_01J00000000000000000000001', 'RUB', '643', 2, 'HALF_UP', 'HALF_UP', 1796600000)
         ON CONFLICT (code) DO NOTHING",
    )
    .execute(admin_pool)
    .await
    .map_err(|e| e.to_string())?;

    for (org_id, acc_id, name) in [
        (ORG_O, ACC_O, "Client Org O"),
        (ORG_B, ACC_B, "Neighbor Org B"),
    ] {
        sqlx::query(
            "INSERT INTO public.core_organization
                 (id, created_at, name, country_jurisdiction_id, functional_currency,
                  tenant_account_id, placement_epoch, write_fence_state)
             VALUES ($1, 1796600000, $2, 'RU', 'RUB', $3, 7, 'ACTIVE')
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(org_id)
        .bind(name)
        .bind(acc_id)
        .execute(admin_pool)
        .await
        .map_err(|e| e.to_string())?;
    }

    // Seed Data Plane rows for Org O and neighbor Org B to verify FORCE RLS isolation.
    for (tid, org, grant, agt, tok) in [
        (TENANT_O, ORG_O, GRANT_O, AGT_O, TOK_O),
        (TENANT_B, ORG_B, GRANT_B, AGT_B, TOK_B),
    ] {
        sqlx::query(
            "INSERT INTO public.agt_autonomy_grants
                 (id, tenant_id, org_id, issuer_identity_id, issuer_engagement_id,
                  engagement_epoch, status)
             VALUES ($1, $2, $3, $4, $5, 4, 'ACTIVE')
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(agt)
        .bind(tid)
        .bind(org)
        .bind(STAFF_C_IDENT)
        .bind(grant)
        .execute(admin_pool)
        .await
        .map_err(|e| e.to_string())?;

        sqlx::query(
            "INSERT INTO public.partner_confirmation_tokens
                 (token_id, tenant_id, org_id, engagement_epoch, status)
             VALUES ($1, $2, $3, 4, 'PREPARED')
             ON CONFLICT (token_id) DO NOTHING",
        )
        .bind(tok)
        .bind(tid)
        .bind(org)
        .execute(admin_pool)
        .await
        .map_err(|e| e.to_string())?;
    }

    Ok(())
}

fn build_repo(cp_pool: PgPool, runtime_pool: PgPool) -> PgPartnerHandoverRepository {
    let router = Arc::new(PlacementRouter::with_control_plane(cp_pool.clone()));
    router.register_pod_pools("pod_01", runtime_pool.clone(), runtime_pool);
    PgPartnerHandoverRepository::new(cp_pool, router)
}

fn handover_req(org_id: &str, actor_id: &str, key: &str, now_secs: i64) -> HandoverRequest {
    HandoverRequest {
        org_id: org_id.to_owned(),
        actor_id: actor_id.to_owned(),
        is_verified_eio: true,
        is_owner_or_ceo: true,
        idempotency_key: key.to_owned(),
        now_secs,
    }
}

fn binding_v4(grant_id: &str) -> HandoverIntentBinding {
    HandoverIntentBinding {
        expected_partner_firm_id: Some(FIRM_C.to_owned()),
        expected_grant_id: Some(grant_id.to_owned()),
        expected_engagement_epoch: Some(4),
        intent: Some("TERMINATE_PARTNER_HANDOVER".to_owned()),
    }
}

#[tokio::test]
async fn z101_persisted_decision_date_paid_boundary_and_rls_isolation_pg19() -> Result<(), String> {
    let pg = TestPg19::start("handover-z101", "aifina_i42b_z101", "aifina_super_pw")?;
    let admin_pool =
        connect_pool(&pg.dsn("aifina_i42b_z101", "postgres", "aifina_super_pw")).await?;
    bootstrap_schema_and_fixtures(&admin_pool).await?;

    let cp_pool =
        connect_pool(&pg.dsn("aifina_i42b_z101", "aifina_cp_runtime", "aifina_cp_pw")).await?;
    let runtime_pool =
        connect_pool(&pg.dsn("aifina_i42b_z101", "aifina_runtime", "aifina_rt_pw")).await?;
    let repo = build_repo(cp_pool.clone(), runtime_pool.clone());
    let issuer = TestIssuer::new();

    // Persist signed Tariffler snapshot for Org O.
    PgHandoverTarifflerSnapshotProvider::upsert_snapshot(
        &cp_pool,
        ACC_O,
        &issuer.signed_snapshot(ACC_O)?,
    )
    .await
    .map_err(|e| e.to_string())?;

    // Step 1: Initiate handover at Z101_START_SECS (1796600000).
    let init = repo
        .initiate_cp_handover_bound(
            &handover_req(ORG_O, OWNER_O, "h_z101", Z101_START_SECS),
            &binding_v4(GRANT_O),
        )
        .await
        .map_err(|e| format!("initiate_cp_handover_bound failed: {e}"))?;
    assert!(!init.is_idempotent_replay);
    assert_eq!(init.record.old_engagement_epoch, 4);
    assert_eq!(init.record.new_engagement_epoch, 5);

    // Record E34 paid_through_at (30d = 1799192000) without modifying grace_until_at (14d = 1797809600).
    sqlx::query(
        "UPDATE aifina_cp.cp_partner_handover
         SET paid_through_at = to_timestamp($2)
         WHERE handover_id = $1",
    )
    .bind(&init.record.handover_id)
    .bind(Z101_PAID_THROUGH_SECS)
    .execute(&admin_pool)
    .await
    .map_err(|e| e.to_string())?;

    // Execute pod cutover & KEK rewrap.
    repo.execute_pod_cutover(&init.record)
        .await
        .map_err(|e| e.to_string())?;
    repo.rewrap_org_kek(&init.record)
        .await
        .map_err(|e| e.to_string())?;

    // Step 2: Two workers race via tokio::join! to claim single-executor lease for DIRECT_AXLIC_ISSUE.
    let (claim_a, claim_b) = tokio::join!(
        repo.claim_direct_axlic_issue_worker(
            &init.record.handover_id,
            "worker-alpha",
            Z101_START_SECS,
            60,
        ),
        repo.claim_direct_axlic_issue_worker(
            &init.record.handover_id,
            "worker-beta",
            Z101_START_SECS,
            60,
        ),
    );
    let (winner_worker, basis_secs, grace_secs) = match (claim_a, claim_b) {
        (
            Ok(DirectAxlicWorkerClaim::Claimed {
                worker_id,
                basis_started_at_secs,
                grace_until_secs,
                attempt_count,
            }),
            Err(PartnerError::StaleEngagementConflict(_)),
        )
        | (
            Err(PartnerError::StaleEngagementConflict(_)),
            Ok(DirectAxlicWorkerClaim::Claimed {
                worker_id,
                basis_started_at_secs,
                grace_until_secs,
                attempt_count,
            }),
        ) => {
            assert_eq!(attempt_count, 1);
            (worker_id, basis_started_at_secs, grace_until_secs)
        }
        other => {
            return Err(format!(
                "expected exact single worker claim winner + 1 conflict, got: {other:?}"
            ));
        }
    };
    assert_eq!(basis_secs, Z101_START_SECS);
    assert_eq!(grace_secs, Z101_GRACE_UNTIL_SECS);
    assert_ne!(grace_secs, Z101_WRONG_RECALC_SECS);

    // Non-owner worker cannot commit while winner holds lease.
    let loser_worker = if winner_worker == "worker-alpha" {
        "worker-beta"
    } else {
        "worker-alpha"
    };
    let doc_id = PrefixedUlid::generate("lic")
        .map_err(|e| e.to_string())?
        .as_str()
        .to_owned();
    let doc_jcs = issuer.issue_direct_axlic(ACC_O, &doc_id, 4, basis_secs, grace_secs)?;

    let non_holder_err = repo
        .commit_direct_axlic_result(
            &init.record.handover_id,
            Some(loser_worker),
            &doc_id,
            &doc_jcs,
        )
        .await
        .expect_err("non-lease-holder worker must be rejected");
    assert!(matches!(
        non_holder_err,
        PartnerError::StaleEngagementConflict(_)
    ));

    // Winner commits document, reference, and outbox atomically in one PG transaction.
    let commit_outcome = repo
        .commit_direct_axlic_result(
            &init.record.handover_id,
            Some(&winner_worker),
            &doc_id,
            &doc_jcs,
        )
        .await
        .map_err(|e| format!("atomic commit failed: {e}"))?;
    assert_eq!(commit_outcome, DirectAxlicCommitOutcome::Committed);

    // Step 3: Replay +1 day later (1796686400) and post-expiry (1797896000) with SAME key -> exact same doc & 1797809600!
    for retry_now in [Z101_PLUS_1D_SECS, Z101_WRONG_RECALC_SECS] {
        let replay = repo
            .initiate_cp_handover_bound(
                &handover_req(ORG_O, OWNER_O, "h_z101", retry_now),
                &binding_v4(GRANT_O),
            )
            .await
            .map_err(|e| format!("replay at {retry_now} failed: {e}"))?;
        assert!(replay.is_idempotent_replay);
        assert_eq!(replay.record.handover_id, init.record.handover_id);
        assert_eq!(
            replay.record.direct_axlic_id.as_deref(),
            Some(doc_id.as_str())
        );
        assert_eq!(replay.record.status, "COMPLETED");

        let ev = repo
            .read_handover_evidence(&init.record.handover_id)
            .await
            .map_err(|e| e.to_string())?;
        assert_eq!(ev.basis_started_at_secs, Some(Z101_START_SECS));
        assert_eq!(ev.grace_until_secs, Some(Z101_GRACE_UNTIL_SECS));
        assert_ne!(ev.grace_until_secs, Some(Z101_WRONG_RECALC_SECS));
        assert_eq!(ev.paid_through_secs, Some(Z101_PAID_THROUGH_SECS));
        assert_eq!(ev.grace_basis_status, GRACE_BASIS_GRANTED);
        assert_eq!(ev.direct_axlic_id.as_deref(), Some(doc_id.as_str()));
        assert_eq!(ev.direct_axlic_jcs.as_deref(), Some(doc_jcs.as_str()));
        assert_eq!(ev.outbox_step_status, "COMPLETED");
        assert_eq!(ev.outbox_result_jcs, doc_jcs);
        assert_eq!(
            ev.last_confirmed_step.as_deref(),
            Some("DIRECT_AXLIC_ISSUE")
        );

        // Cryptographically verify persisted .axlic matches 1797809600.
        let verified = parse_and_verify_axlic(
            ev.direct_axlic_jcs.as_deref().unwrap_or_default(),
            &issuer.trusted_keys,
            None,
        )
        .map_err(|p| format!("verify persisted axlic failed: {} ({})", p.code, p.detail))?;
        assert_eq!(verified.envelope.payload.envelope_id, doc_id);
        assert_eq!(
            parse_iso_utc_epoch_secs(
                verified
                    .envelope
                    .payload
                    .plane_a_instance
                    .expires_at
                    .as_deref()
                    .unwrap_or("")
            )
            .ok(),
            Some(Z101_GRACE_UNTIL_SECS)
        );
        assert_eq!(
            verified
                .envelope
                .payload
                .plane_a_instance
                .paid_through_period
                .as_deref(),
            Some("2027-01")
        );

        let claim_again = repo
            .claim_direct_axlic_issue_worker(
                &init.record.handover_id,
                "worker-gamma",
                retry_now,
                60,
            )
            .await
            .map_err(|e| e.to_string())?;
        assert_eq!(
            claim_again,
            DirectAxlicWorkerClaim::AlreadyConfirmed {
                direct_axlic_id: doc_id.clone(),
                direct_axlic_jcs: doc_jcs.clone(),
                grace_until_secs: Z101_GRACE_UNTIL_SECS,
            }
        );
    }

    // Idempotent repeat of complete_handover with same doc succeeds; differing doc is rejected without overwrite.
    repo.complete_handover(&init.record.handover_id, &doc_id, &doc_jcs)
        .await
        .map_err(|e| format!("idempotent complete_handover failed: {e}"))?;
    let other_doc_id = PrefixedUlid::generate("lic")
        .map_err(|e| e.to_string())?
        .as_str()
        .to_owned();
    let other_doc_jcs = issuer.issue_direct_axlic(
        ACC_O,
        &other_doc_id,
        4,
        Z101_PLUS_1D_SECS,
        Z101_WRONG_RECALC_SECS,
    )?;
    let overwrite_err = repo
        .complete_handover(&init.record.handover_id, &other_doc_id, &other_doc_jcs)
        .await
        .expect_err("differing document must never overwrite confirmed handover");
    assert!(matches!(
        overwrite_err,
        PartnerError::StaleEngagementConflict(_)
    ));

    // Replay with a NEW idempotency key is rejected (409); total handovers for Org O remains 1.
    let new_key_err = repo
        .initiate_cp_handover_bound(
            &handover_req(ORG_O, OWNER_O, "h_z101_new_key", Z101_PLUS_1D_SECS),
            &binding_v4(GRANT_O),
        )
        .await
        .expect_err("new key after completed handover must be rejected");
    assert!(matches!(
        new_key_err,
        PartnerError::StaleEngagementConflict(_)
    ));
    let handover_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM aifina_cp.cp_partner_handover WHERE org_id = $1")
            .bind(ORG_O)
            .fetch_one(&admin_pool)
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(handover_count, 1);

    // E34 entitlement row for Org O untouched (paid_through_period = 2027-01, plane_a_state = VALID).
    let ent_row = sqlx::query(
        "SELECT plane_a_state, paid_through_period
         FROM aifina_cp.cp_account_entitlement
         WHERE tenant_account_id = $1",
    )
    .bind(ACC_O)
    .fetch_one(&admin_pool)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(ent_row.get::<String, _>("plane_a_state"), "VALID");
    assert_eq!(
        ent_row
            .get::<Option<String>, _>("paid_through_period")
            .as_deref(),
        Some("2027-01")
    );

    // Step 4: Neighbor Org B isolation under Data Plane FORCE RLS (aifina_runtime).
    let b_ctx = TenantPrologueCtx {
        tenant_id: TENANT_B.to_owned(),
        org_id: ORG_B.to_owned(),
        actor_id: OWNER_B.to_owned(),
        active_persona: "OWNER".to_owned(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: false,
        sandbox: false,
        placement_epoch: 7,
    };
    let mut b_tx = begin_read_tx(&runtime_pool, &b_ctx)
        .await
        .map_err(|e| e.to_string())?;
    let b_visible_steps: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM public.partner_handover_step_log")
            .fetch_one(b_tx.conn())
            .await
            .map_err(|e| e.to_string())?;
    let b_active_grants: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM public.agt_autonomy_grants WHERE status = 'ACTIVE'",
    )
    .fetch_one(b_tx.conn())
    .await
    .map_err(|e| e.to_string())?;
    let b_prepared_tokens: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM public.partner_confirmation_tokens WHERE status = 'PREPARED'",
    )
    .fetch_one(b_tx.conn())
    .await
    .map_err(|e| e.to_string())?;
    b_tx.commit().await.map_err(|e| e.to_string())?;
    assert_eq!(
        b_visible_steps, 0,
        "Org B must not see Org O handover step logs"
    );
    assert_eq!(
        b_active_grants, 1,
        "Org B active autonomy grant must stay intact"
    );
    assert_eq!(
        b_prepared_tokens, 1,
        "Org B prepared token must stay intact"
    );

    Ok(())
}

#[tokio::test]
async fn z102_crash_recovery_race_partial_record_and_disabled_subscription_pg19()
-> Result<(), String> {
    let pg = TestPg19::start("handover-z102", "aifina_i42b_z102", "aifina_super_pw")?;
    let admin_pool =
        connect_pool(&pg.dsn("aifina_i42b_z102", "postgres", "aifina_super_pw")).await?;
    bootstrap_schema_and_fixtures(&admin_pool).await?;

    let cp_pool =
        connect_pool(&pg.dsn("aifina_i42b_z102", "aifina_cp_runtime", "aifina_cp_pw")).await?;
    let runtime_pool =
        connect_pool(&pg.dsn("aifina_i42b_z102", "aifina_runtime", "aifina_rt_pw")).await?;
    let repo = build_repo(cp_pool.clone(), runtime_pool.clone());
    let issuer = TestIssuer::new();

    // --- Part A: Pre-commit crash (ROLLBACK) + concurrent commit race with 2 differing docs (ORG_E) ---
    let init_e = repo
        .initiate_cp_handover_bound(
            &handover_req(ORG_E, OWNER_E, "h_z102_race", Z101_START_SECS),
            &binding_v4(GRANT_E),
        )
        .await
        .map_err(|e| e.to_string())?;

    // Crash BEFORE commit (explicit transaction ROLLBACK) leaves handover INITIATED & outbox PENDING.
    {
        let mut rolled_tx = cp_pool.begin().await.map_err(|e| e.to_string())?;
        sqlx::query(
            "UPDATE aifina_cp.cp_partner_handover
             SET direct_axlic_id = 'lic_01J00000000000000000000999',
                 direct_axlic_jcs = '{\"aborted\":true}',
                 status = 'COMPLETED'
             WHERE handover_id = $1",
        )
        .bind(&init_e.record.handover_id)
        .execute(&mut *rolled_tx)
        .await
        .map_err(|e| e.to_string())?;
        rolled_tx.rollback().await.map_err(|e| e.to_string())?;
    }
    let after_rollback = repo
        .read_handover_evidence(&init_e.record.handover_id)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(after_rollback.direct_axlic_id, None);
    assert_eq!(after_rollback.outbox_step_status, "PENDING");

    // Two workers race via tokio::join! to commit two DIFFERENT documents directly.
    let doc_e1 = PrefixedUlid::generate("lic")
        .map_err(|e| e.to_string())?
        .as_str()
        .to_owned();
    let doc_e2 = PrefixedUlid::generate("lic")
        .map_err(|e| e.to_string())?
        .as_str()
        .to_owned();
    let jcs_e1 =
        issuer.issue_direct_axlic(ACC_E, &doc_e1, 4, Z101_START_SECS, Z101_GRACE_UNTIL_SECS)?;
    let jcs_e2 =
        issuer.issue_direct_axlic(ACC_E, &doc_e2, 4, Z101_START_SECS, Z101_GRACE_UNTIL_SECS)?;
    let (res_e1, res_e2) = tokio::join!(
        repo.commit_direct_axlic_result(&init_e.record.handover_id, None, &doc_e1, &jcs_e1),
        repo.commit_direct_axlic_result(&init_e.record.handover_id, None, &doc_e2, &jcs_e2),
    );
    let (winner_id, winner_jcs) = match (res_e1, res_e2) {
        (
            Ok(DirectAxlicCommitOutcome::Committed),
            Err(PartnerError::StaleEngagementConflict(_)),
        ) => (doc_e1, jcs_e1),
        (
            Err(PartnerError::StaleEngagementConflict(_)),
            Ok(DirectAxlicCommitOutcome::Committed),
        ) => (doc_e2, jcs_e2),
        other => {
            return Err(format!(
                "expected 1 Committed + 1 StaleEngagementConflict in direct commit race, got: {other:?}"
            ));
        }
    };
    let ev_e = repo
        .read_handover_evidence(&init_e.record.handover_id)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(ev_e.direct_axlic_id.as_deref(), Some(winner_id.as_str()));
    assert_eq!(ev_e.direct_axlic_jcs.as_deref(), Some(winner_jcs.as_str()));
    assert_eq!(ev_e.outbox_step_status, "COMPLETED");
    assert_eq!(ev_e.outbox_result_jcs, winner_jcs);

    // --- Part B: Crash AFTER saving document BEFORE marking outbox step + two workers resume (ORG_C) ---
    let init_c = repo
        .initiate_cp_handover_bound(
            &handover_req(ORG_C, OWNER_C, "h_z102_partial", Z101_START_SECS),
            &binding_v4(GRANT_C),
        )
        .await
        .map_err(|e| e.to_string())?;
    repo.rewrap_org_kek(&init_c.record)
        .await
        .map_err(|e| e.to_string())?;

    let doc_c = PrefixedUlid::generate("lic")
        .map_err(|e| e.to_string())?
        .as_str()
        .to_owned();
    let jcs_c =
        issuer.issue_direct_axlic(ACC_C, &doc_c, 4, Z101_START_SECS, Z101_GRACE_UNTIL_SECS)?;
    // Simulate legacy crash between saving document in cp_partner_handover and marking outbox step.
    sqlx::query(
        "UPDATE aifina_cp.cp_partner_handover
         SET direct_axlic_id = $2, direct_axlic_jcs = $3
         WHERE handover_id = $1",
    )
    .bind(&init_c.record.handover_id)
    .bind(&doc_c)
    .bind(&jcs_c)
    .execute(&admin_pool)
    .await
    .map_err(|e| e.to_string())?;

    // Two workers resume concurrently -> BOTH detect NeedsReconcile (0 new licenses issued!).
    let (w1, w2) = tokio::join!(
        repo.claim_direct_axlic_issue_worker(
            &init_c.record.handover_id,
            "worker-r1",
            Z101_PLUS_1D_SECS,
            60,
        ),
        repo.claim_direct_axlic_issue_worker(
            &init_c.record.handover_id,
            "worker-r2",
            Z101_PLUS_1D_SECS,
            60,
        ),
    );
    let expected_reconcile = DirectAxlicWorkerClaim::NeedsReconcile {
        direct_axlic_id: doc_c.clone(),
        direct_axlic_jcs: jcs_c.clone(),
        grace_until_secs: Z101_GRACE_UNTIL_SECS,
        last_confirmed_step: "KEK_REWRAP".to_owned(),
    };
    assert_eq!(w1.map_err(|e| e.to_string())?, expected_reconcile);
    assert_eq!(w2.map_err(|e| e.to_string())?, expected_reconcile);

    // Differing document rejected during partial state (never overwrites saved doc_c).
    let wrong_doc_c = PrefixedUlid::generate("lic")
        .map_err(|e| e.to_string())?
        .as_str()
        .to_owned();
    let wrong_jcs_c = issuer.issue_direct_axlic(
        ACC_C,
        &wrong_doc_c,
        4,
        Z101_PLUS_1D_SECS,
        Z101_WRONG_RECALC_SECS,
    )?;
    let diff_err = repo
        .commit_direct_axlic_result(&init_c.record.handover_id, None, &wrong_doc_c, &wrong_jcs_c)
        .await
        .expect_err("differing doc must not overwrite partial handover");
    assert!(matches!(diff_err, PartnerError::StaleEngagementConflict(_)));

    // Reconcile with wrong-expiry document also rejected before touching PG.
    let bad_reconcile = repo
        .reconcile_direct_axlic_step(
            &init_c.record.handover_id,
            &wrong_doc_c,
            &wrong_jcs_c,
            &issuer.trusted_keys,
        )
        .await
        .expect_err("reconcile with mismatched expiry must fail");
    assert!(matches!(
        bad_reconcile,
        PartnerError::StaleEngagementConflict(_)
    ));

    // Recovery ("Проверка возврата"): two workers race on reconcile_direct_axlic_step with verified doc_c ->
    // restores ONLY the missing outbox mark, 1 confirmed document, handover & outbox match 100%.
    let (rec1, rec2) = tokio::join!(
        repo.reconcile_direct_axlic_step(
            &init_c.record.handover_id,
            &doc_c,
            &jcs_c,
            &issuer.trusted_keys,
        ),
        repo.reconcile_direct_axlic_step(
            &init_c.record.handover_id,
            &doc_c,
            &jcs_c,
            &issuer.trusted_keys,
        ),
    );
    match (
        rec1.map_err(|e| e.to_string())?,
        rec2.map_err(|e| e.to_string())?,
    ) {
        (
            DirectAxlicCommitOutcome::RecoveredMissingOutboxMark,
            DirectAxlicCommitOutcome::AlreadyConfirmed,
        )
        | (
            DirectAxlicCommitOutcome::AlreadyConfirmed,
            DirectAxlicCommitOutcome::RecoveredMissingOutboxMark,
        ) => {}
        other => {
            return Err(format!(
                "expected 1 RecoveredMissingOutboxMark + 1 AlreadyConfirmed, got: {other:?}"
            ));
        }
    }
    let ev_c = repo
        .read_handover_evidence(&init_c.record.handover_id)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(ev_c.direct_axlic_id.as_deref(), Some(doc_c.as_str()));
    assert_eq!(ev_c.direct_axlic_jcs.as_deref(), Some(jcs_c.as_str()));
    assert_eq!(ev_c.outbox_step_status, "COMPLETED");
    assert_eq!(ev_c.outbox_result_jcs, jcs_c);
    assert_eq!(
        ev_c.last_confirmed_step.as_deref(),
        Some("DIRECT_AXLIC_ISSUE")
    );

    // --- Part C: Old partial record with direct_axlic_id set and direct_axlic_jcs NULL is HELD ---
    sqlx::query(
        "UPDATE aifina_cp.cp_partner_handover
         SET direct_axlic_jcs = NULL, status = 'INITIATED'
         WHERE handover_id = $1",
    )
    .bind(&init_c.record.handover_id)
    .execute(&admin_pool)
    .await
    .map_err(|e| e.to_string())?;
    let partial_claim_err = repo
        .claim_direct_axlic_issue_worker(
            &init_c.record.handover_id,
            "worker-r3",
            Z101_PLUS_1D_SECS,
            60,
        )
        .await
        .expect_err("partial record without direct_axlic_jcs must be held");
    assert!(matches!(
        partial_claim_err,
        PartnerError::StaleEngagementConflict(_)
    ));

    // --- Part D: Disabled subscription before handover (E60 / Z102, ORG_D) ---
    let init_d = repo
        .initiate_cp_handover_bound(
            &handover_req(ORG_D, OWNER_D, "h_z102_e60", Z101_START_SECS),
            &binding_v4(GRANT_D),
        )
        .await
        .map_err(|e| format!("handover revocation on disabled org must still succeed: {e}"))?;
    assert_eq!(init_d.record.new_engagement_epoch, 5);

    let ev_d = repo
        .read_handover_evidence(&init_d.record.handover_id)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(ev_d.grace_basis_status, GRACE_BASIS_SUSPENDED_NO_BASIS);
    assert_eq!(ev_d.grace_until_secs, None);
    assert_eq!(ev_d.direct_axlic_id, None);
    assert_eq!(ev_d.outbox_step_status, "PENDING");

    let claim_d_err = repo
        .claim_direct_axlic_issue_worker(
            &init_d.record.handover_id,
            "worker-d",
            Z101_START_SECS,
            60,
        )
        .await
        .expect_err("disabled subscription must not open GRACE_FULL write access");
    assert!(matches!(claim_d_err, PartnerError::HandoverRejected(_)));

    let doc_d = PrefixedUlid::generate("lic")
        .map_err(|e| e.to_string())?
        .as_str()
        .to_owned();
    let jcs_d =
        issuer.issue_direct_axlic(ACC_D, &doc_d, 4, Z101_START_SECS, Z101_GRACE_UNTIL_SECS)?;
    let commit_d_err = repo
        .complete_handover(&init_d.record.handover_id, &doc_d, &jcs_d)
        .await
        .expect_err("complete_handover must refuse GRACE_FULL when subscription disabled");
    assert!(matches!(commit_d_err, PartnerError::HandoverRejected(_)));

    let ev_d_after = repo
        .read_handover_evidence(&init_d.record.handover_id)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(ev_d_after.direct_axlic_id, None);
    assert_eq!(ev_d_after.outbox_step_status, "PENDING");

    // --- Part E (I42B-B3): LEGACY_STATUTORY_COMPLETION -> SUSPENDED_NO_BASIS (ORG_F) ---
    let init_f = repo
        .initiate_cp_handover_bound(
            &handover_req(ORG_F, OWNER_F, "h_z102_legacy_stat", Z101_START_SECS),
            &binding_v4(GRANT_F),
        )
        .await
        .map_err(|e| format!("handover on LEGACY_STATUTORY_COMPLETION must still revoke: {e}"))?;
    let ev_f = repo
        .read_handover_evidence(&init_f.record.handover_id)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(ev_f.grace_basis_status, GRACE_BASIS_SUSPENDED_NO_BASIS);
    assert_eq!(ev_f.grace_until_secs, None);
    assert_eq!(ev_f.direct_axlic_id, None);
    assert_eq!(ev_f.outbox_step_status, "PENDING");

    let claim_f_err = repo
        .claim_direct_axlic_issue_worker(
            &init_f.record.handover_id,
            "worker-f",
            Z101_START_SECS,
            60,
        )
        .await
        .expect_err("LEGACY_STATUTORY_COMPLETION must not open GRACE_FULL");
    assert!(matches!(claim_f_err, PartnerError::HandoverRejected(_)));

    let doc_f = PrefixedUlid::generate("lic")
        .map_err(|e| e.to_string())?
        .as_str()
        .to_owned();
    let jcs_f =
        issuer.issue_direct_axlic(ACC_F, &doc_f, 4, Z101_START_SECS, Z101_GRACE_UNTIL_SECS)?;
    let commit_f_err = repo
        .complete_handover(&init_f.record.handover_id, &doc_f, &jcs_f)
        .await
        .expect_err("complete_handover must refuse GRACE_FULL for LEGACY_STATUTORY_COMPLETION");
    assert!(matches!(commit_f_err, PartnerError::HandoverRejected(_)));
    let ev_f_after = repo
        .read_handover_evidence(&init_f.record.handover_id)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(ev_f_after.direct_axlic_id, None);
    assert_eq!(ev_f_after.outbox_step_status, "PENDING");

    // --- Part F (I42B-B1 & I42B-B2): reconcile guards + strict single-worker lease (ORG_G) ---
    let init_g = repo
        .initiate_cp_handover_bound(
            &handover_req(ORG_G, OWNER_G, "h_z102_guards", Z101_START_SECS),
            &binding_v4(GRANT_G),
        )
        .await
        .map_err(|e| e.to_string())?;

    // (I42B-B1-A) Foreign account_id (ACC_B) with matching expires_at=1797809600 rejected (409).
    let doc_foreign = PrefixedUlid::generate("lic")
        .map_err(|e| e.to_string())?
        .as_str()
        .to_owned();
    let jcs_foreign = issuer.issue_direct_axlic(
        ACC_B,
        &doc_foreign,
        4,
        Z101_START_SECS,
        Z101_GRACE_UNTIL_SECS,
    )?;
    let foreign_reconcile_err = repo
        .reconcile_direct_axlic_step(
            &init_g.record.handover_id,
            &doc_foreign,
            &jcs_foreign,
            &issuer.trusted_keys,
        )
        .await
        .expect_err("reconcile with foreign ACC_B document must fail");
    assert!(matches!(
        foreign_reconcile_err,
        PartnerError::StaleEngagementConflict(_)
    ));

    // (I42B-B1-B) Reconcile on INITIATED/PENDING handover with direct_axlic_id IS NULL rejected (409).
    let doc_g1 = PrefixedUlid::generate("lic")
        .map_err(|e| e.to_string())?
        .as_str()
        .to_owned();
    let jcs_g1 =
        issuer.issue_direct_axlic(ACC_G, &doc_g1, 4, Z101_START_SECS, Z101_GRACE_UNTIL_SECS)?;
    let fresh_reconcile_err = repo
        .reconcile_direct_axlic_step(
            &init_g.record.handover_id,
            &doc_g1,
            &jcs_g1,
            &issuer.trusted_keys,
        )
        .await
        .expect_err("reconcile must not perform CommitFresh when direct_axlic_id IS NULL");
    assert!(matches!(
        fresh_reconcile_err,
        PartnerError::StaleEngagementConflict(_)
    ));
    let ev_g_after_rec = repo
        .read_handover_evidence(&init_g.record.handover_id)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(ev_g_after_rec.direct_axlic_id, None);
    assert_eq!(ev_g_after_rec.outbox_step_status, "PENDING");

    // (I42B-B2-B) Unclaimed worker Some("worker-unclaimed") rejected when claimed_by IS NULL.
    let unclaimed_err = repo
        .commit_direct_axlic_result(
            &init_g.record.handover_id,
            Some("worker-unclaimed"),
            &doc_g1,
            &jcs_g1,
        )
        .await
        .expect_err("unclaimed worker must not commit when no lease is held");
    assert!(matches!(
        unclaimed_err,
        PartnerError::StaleEngagementConflict(_)
    ));

    // (I42B-B2-A) worker-alpha claims active lease -> complete_handover (worker_id=None) rejected,
    // lease preserved, and worker-alpha subsequently commits successfully.
    let claim_g = repo
        .claim_direct_axlic_issue_worker(
            &init_g.record.handover_id,
            "worker-alpha",
            Z101_START_SECS,
            60,
        )
        .await
        .map_err(|e| e.to_string())?;
    assert!(matches!(
        claim_g,
        DirectAxlicWorkerClaim::Claimed {
            ref worker_id,
            ..
        } if worker_id == "worker-alpha"
    ));

    let doc_g2 = PrefixedUlid::generate("lic")
        .map_err(|e| e.to_string())?
        .as_str()
        .to_owned();
    let jcs_g2 =
        issuer.issue_direct_axlic(ACC_G, &doc_g2, 4, Z101_START_SECS, Z101_GRACE_UNTIL_SECS)?;
    let bypass_err = repo
        .complete_handover(&init_g.record.handover_id, &doc_g2, &jcs_g2)
        .await
        .expect_err("complete_handover (worker_id=None) must not bypass active worker-alpha lease");
    assert!(matches!(
        bypass_err,
        PartnerError::StaleEngagementConflict(_)
    ));

    // Confirm lease holder is still worker-alpha and no document was written.
    let holder_after_bypass: Option<String> = sqlx::query_scalar(
        "SELECT claimed_by_worker_id
         FROM aifina_cp.cp_partner_handover_outbox
         WHERE handover_id = $1 AND step_name = 'DIRECT_AXLIC_ISSUE'",
    )
    .bind(&init_g.record.handover_id)
    .fetch_one(&admin_pool)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(holder_after_bypass.as_deref(), Some("worker-alpha"));

    // worker-alpha commits doc_g1 successfully.
    let committed_g = repo
        .commit_direct_axlic_result(
            &init_g.record.handover_id,
            Some("worker-alpha"),
            &doc_g1,
            &jcs_g1,
        )
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(committed_g, DirectAxlicCommitOutcome::Committed);
    let ev_g_final = repo
        .read_handover_evidence(&init_g.record.handover_id)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(ev_g_final.direct_axlic_id.as_deref(), Some(doc_g1.as_str()));
    assert_eq!(ev_g_final.outbox_step_status, "COMPLETED");

    Ok(())
}

struct RestartablePg19 {
    container: String,
    port: u16,
    db: String,
    password: String,
}

impl RestartablePg19 {
    fn start() -> Result<Self, String> {
        let suffix = PrefixedUlid::generate("pgi")
            .map_err(|e| e.to_string())?
            .as_str()
            .to_lowercase();
        let container = format!("aifina-i42b-restart-{suffix}");
        let db = "aifina_i42b_restart".to_owned();
        let password = "aifina_super_pw".to_owned();
        let out = Command::new("docker")
            .args([
                "run",
                "-d",
                "--name",
                &container,
                "-e",
                &format!("POSTGRES_DB={db}"),
                "-e",
                &format!("POSTGRES_PASSWORD={password}"),
                "-p",
                "127.0.0.1:0:5432",
                "postgres:19-alpine",
            ])
            .output()
            .map_err(|e| format!("docker run failed: {e}"))?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).into_owned());
        }
        let mut srv = Self {
            container,
            port: 0,
            db,
            password,
        };
        srv.port = srv.wait_ready()?;
        Ok(srv)
    }

    fn restart(&mut self) -> Result<Duration, String> {
        let started = Instant::now();
        let out = Command::new("docker")
            .args(["restart", &self.container])
            .output()
            .map_err(|e| format!("docker restart failed: {e}"))?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).into_owned());
        }
        self.port = self.wait_ready()?;
        Ok(started.elapsed())
    }

    fn wait_ready(&self) -> Result<u16, String> {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let check = Command::new("docker")
                .args([
                    "exec",
                    "-e",
                    &format!("PGPASSWORD={}", self.password),
                    &self.container,
                    "psql",
                    "-h",
                    "127.0.0.1",
                    "-U",
                    "postgres",
                    "-d",
                    &self.db,
                    "-c",
                    "SELECT 1",
                ])
                .output()
                .map_err(|e| e.to_string())?;
            if check.status.success() {
                let port_out = Command::new("docker")
                    .args(["port", &self.container, "5432/tcp"])
                    .output()
                    .map_err(|e| e.to_string())?;
                if port_out.status.success() {
                    let addr: SocketAddr = String::from_utf8_lossy(&port_out.stdout)
                        .trim()
                        .parse()
                        .map_err(|e| format!("bad port: {e}"))?;
                    if TcpStream::connect_timeout(&addr, Duration::from_secs(1)).is_ok() {
                        return Ok(addr.port());
                    }
                }
            }
            if Instant::now() >= deadline {
                return Err(format!("timed out waiting for {}", self.container));
            }
            std::thread::sleep(Duration::from_millis(150));
        }
    }

    fn dsn(&self, user: &str, password: &str) -> String {
        format!(
            "postgres://{user}:{password}@127.0.0.1:{}/{}",
            self.port, self.db
        )
    }
}

impl Drop for RestartablePg19 {
    fn drop(&mut self) {
        let _ = Command::new("docker")
            .args(["rm", "-f", "-v", &self.container])
            .output();
    }
}

#[tokio::test]
async fn direct_issue_survives_pg19_restart_and_forbids_overwrite_pg19() -> Result<(), String> {
    let mut pg = RestartablePg19::start()?;
    let admin_pool = connect_pool(&pg.dsn("postgres", "aifina_super_pw")).await?;
    bootstrap_schema_and_fixtures(&admin_pool).await?;

    let cp_pool = connect_pool(&pg.dsn("aifina_cp_runtime", "aifina_cp_pw")).await?;
    let runtime_pool = connect_pool(&pg.dsn("aifina_runtime", "aifina_rt_pw")).await?;
    let repo = build_repo(cp_pool.clone(), runtime_pool.clone());
    let issuer = TestIssuer::new();

    let init = repo
        .initiate_cp_handover_bound(
            &handover_req(ORG_O, OWNER_O, "h_z101_restart", Z101_START_SECS),
            &binding_v4(GRANT_O),
        )
        .await
        .map_err(|e| e.to_string())?;
    let doc_id = PrefixedUlid::generate("lic")
        .map_err(|e| e.to_string())?
        .as_str()
        .to_owned();
    let doc_jcs =
        issuer.issue_direct_axlic(ACC_O, &doc_id, 4, Z101_START_SECS, Z101_GRACE_UNTIL_SECS)?;
    let committed = repo
        .commit_direct_axlic_result(&init.record.handover_id, None, &doc_id, &doc_jcs)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(committed, DirectAxlicCommitOutcome::Committed);

    drop(repo);
    cp_pool.close().await;
    runtime_pool.close().await;
    admin_pool.close().await;

    let restart_elapsed = pg.restart()?;
    assert!(
        restart_elapsed < Duration::from_secs(30),
        "PG19 restart took unexpectedly long: {restart_elapsed:?}"
    );

    let cp_after = connect_pool(&pg.dsn("aifina_cp_runtime", "aifina_cp_pw")).await?;
    let rt_after = connect_pool(&pg.dsn("aifina_runtime", "aifina_rt_pw")).await?;
    let repo_after = build_repo(cp_after, rt_after);

    let ev_after = repo_after
        .read_handover_evidence(&init.record.handover_id)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(ev_after.basis_started_at_secs, Some(Z101_START_SECS));
    assert_eq!(ev_after.grace_until_secs, Some(Z101_GRACE_UNTIL_SECS));
    assert_eq!(ev_after.direct_axlic_id.as_deref(), Some(doc_id.as_str()));
    assert_eq!(ev_after.direct_axlic_jcs.as_deref(), Some(doc_jcs.as_str()));
    assert_eq!(ev_after.outbox_step_status, "COMPLETED");
    assert_eq!(ev_after.outbox_result_jcs, doc_jcs);

    // Same-key replay after restart returns exact committed record.
    let replayed = repo_after
        .initiate_cp_handover_bound(
            &handover_req(ORG_O, OWNER_O, "h_z101_restart", Z101_PLUS_1D_SECS),
            &binding_v4(GRANT_O),
        )
        .await
        .map_err(|e| e.to_string())?;
    assert!(replayed.is_idempotent_replay);
    assert_eq!(
        replayed.record.direct_axlic_id.as_deref(),
        Some(doc_id.as_str())
    );

    // Overwrite attempt with a different document after restart is rejected.
    let other_id = PrefixedUlid::generate("lic")
        .map_err(|e| e.to_string())?
        .as_str()
        .to_owned();
    let other_jcs = issuer.issue_direct_axlic(
        ACC_O,
        &other_id,
        4,
        Z101_PLUS_1D_SECS,
        Z101_WRONG_RECALC_SECS,
    )?;
    let overwrite_err = repo_after
        .complete_handover(&init.record.handover_id, &other_id, &other_jcs)
        .await
        .expect_err("post-restart overwrite must be rejected");
    assert!(matches!(
        overwrite_err,
        PartnerError::StaleEngagementConflict(_)
    ));

    // New-key replay after restart is rejected.
    let new_key_err = repo_after
        .initiate_cp_handover_bound(
            &handover_req(ORG_O, OWNER_O, "h_z101_restart_new", Z101_PLUS_1D_SECS),
            &binding_v4(GRANT_O),
        )
        .await
        .expect_err("post-restart new key must be rejected");
    assert!(matches!(
        new_key_err,
        PartnerError::StaleEngagementConflict(_)
    ));

    Ok(())
}
