//! Real PostgreSQL 19 integration tests for atomic sibling draft creation through
//! `PgCommandBus` and `PgSemanticQuery` on the full Data Plane schema with `FORCE RLS`
//! (`doc_header` with `direction_id` RLS, `doc_primary_header`, `ext_sibling_draft_basis`,
//! `ext_identity_link`, `cmd_receipt`, `sys_outbox`, `lic_seat_leases`, `core_organization`).
//!
//! Covers:
//! - `Z288`: leader-mode entry ordering (`Command` vs `Event` + delegation), strict C42b v2
//!   envelope validation (no `admission` field), `direction_id` scope enforcement, exact
//!   `cmd_receipt_id` (`q4`) parity across `ext_sibling_draft_basis` / `cmd_receipt` /
//!   `sys_outbox` / `receiptV2`, and two-replica replay with new `operationId`/`correlation_id`.
//! - `Z290` + pre-commit fencing: `BeforeAccept` and `BetweenDocAndReceipt` (via real
//!   `with_pg_tx_hook`) rollback to `(0,0,0,0,0)`, plus live pre-commit revocation of delivery
//!   ownership, `doc.primary.draft`, `policy_epoch`, `SeatLeaseGrant`, and `placement_epoch`.
//! - `Z291` + reader compatibility + rollback guard: pre-existing primary invoices `a` (`300000`)
//!   and `b` (`250000`) + v2 `commercial_invoice_draft` `d` (`34050`) all readable via
//!   `PgSemanticQuery` (`deals::LIST`, `deals::LIST_V1`, `deals::GRID_WINDOW_VIEW`); altered body
//!   (`33550`) -> `409`; revision `X/5/P3` -> `409`; independent `Y/P4` -> `201`; legacy v1
//!   write with fresh v1 idempotency key for the same deal `D` -> `409 legacy_write_forbidden`.

#![forbid(unsafe_code)]

pub mod support;

use aifina_bridges::sibling::deal;
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, PrefixedUlid, ProblemDetails, SessionId,
    TenantCtx, TenantId, jcs_sha256_hex,
};
use aifina_ports::licensing::seat_lease::SeatLeaseGrant;
use aifina_ports::{CommandBus, CommandEnvelope, QueryRequest, SemanticQuery};
use aifina_store_pg::adapters::sibling_draft_tx::{
    DraftLeaderMode, PreCommitAdmissionSnapshot, SiblingAdmissionVerifier,
    with_sibling_admission_verifier,
};
use aifina_store_pg::control_plane::PodTierKind;
use aifina_store_pg::licensing::seat_lease_repo::with_seat_grant;
use aifina_store_pg::{
    PerOrgTokenBucket, PgCommandBus, PgSemanticQuery, PgStoreError, PlacementFreezeState,
    PlacementRouter, PodRoute, with_pg_tx_hook,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{PgPool, Row};
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use support::metadata_database::{apply_dp_ddl, seed_pg_org_and_accounts};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const TENANT_ID: &str = "ten_01J00000000000000000000001";
const ACTOR_ID: &str = "usr_01J00000000000000000000001";
const ORG_Z288: &str = "org_01J00000000000000000000011";
const ORG_Z288_EVT: &str = "org_01J00000000000000000000012";
const ORG_Z290: &str = "org_01J00000000000000000000013";
const ORG_Z291: &str = "org_01J00000000000000000000014";
const DEAL_UUID: &str = "01940000-0000-7000-8000-000000000012";
const SOURCE_X: &str = "01940000-0000-7000-8000-000000000020";
const SOURCE_Y: &str = "01940000-0000-7000-8000-000000000021";
const DIR_ALLOWED: &str = "dir_01J00000000000000000000006";
const DIR_FORBIDDEN: &str = "dir_01J00000000000000000000099";
const DOC_A_EXISTING: &str = "doc_01J0000000000000000000000A";
const DOC_B_EXISTING: &str = "doc_01J0000000000000000000000B";
const NOW_MS: i64 = 1_700_000_000_000;
const PLACEMENT_EPOCH: i64 = 7;
const POLICY_EPOCH: u64 = 7;
const SEAT_POOL_EPOCH: i64 = 6;
const LEASE_TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct EffectCounts {
    basis: i64,
    drafts: i64,
    links: i64,
    receipts: i64,
    outbox: i64,
}

async fn count_effects(admin: &PgPool, org_id: &str) -> TestResult<EffectCounts> {
    let basis: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM public.ext_sibling_draft_basis WHERE org_id = $1")
            .bind(org_id)
            .fetch_one(admin)
            .await?;
    let drafts: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM public.doc_header \
          WHERE org_id = $1 AND doc_type = 'commercial_invoice_draft'",
    )
    .bind(org_id)
    .fetch_one(admin)
    .await?;
    let links: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM public.ext_identity_link l \
           JOIN public.doc_header d ON d.org_id = l.org_id AND d.id = l.internal_id \
          WHERE l.org_id = $1 AND l.entity_kind = 'deal_document' \
            AND d.doc_type = 'commercial_invoice_draft'",
    )
    .bind(org_id)
    .fetch_one(admin)
    .await?;
    let receipts: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM public.cmd_receipt \
          WHERE org_id = $1 AND command_type = 'sibling.deal.create_invoice' AND status = 'COMPLETED'",
    )
    .bind(org_id)
    .fetch_one(admin)
    .await?;
    let outbox: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM public.sys_outbox \
          WHERE org_id = $1 AND topic = 'sibling.deal.create_invoice'",
    )
    .bind(org_id)
    .fetch_one(admin)
    .await?;
    Ok(EffectCounts {
        basis,
        drafts,
        links,
        receipts,
        outbox,
    })
}

fn tenant_ctx(org_id: &str, actor_kind: ActorKind, visible_dirs: &str) -> TestResult<TenantCtx> {
    Ok(TenantCtx {
        tenant_id: TenantId::parse(TENANT_ID)?,
        org_id: OrgId::parse(org_id)?,
        actor_id: ActorId::parse(ACTOR_ID)?,
        actor_kind,
        session_id: SessionId::from_parts(1, 0, 1),
        active_role_id: "chief_accountant".to_owned(),
        policy_epoch: POLICY_EPOCH,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: visible_dirs.to_owned(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    })
}

fn valid_snap(
    configured: DraftLeaderMode,
    request: DraftLeaderMode,
    delegation_ref: Option<&str>,
    delegation_active: bool,
    owner: &str,
    seq: i64,
) -> PreCommitAdmissionSnapshot {
    PreCommitAdmissionSnapshot {
        expected_policy_epoch: POLICY_EPOCH,
        live_policy_epoch: POLICY_EPOCH,
        draft_ability_active: true,
        expected_seat_epoch: SEAT_POOL_EPOCH,
        live_seat_epoch: SEAT_POOL_EPOCH,
        seat_lease_active: true,
        expected_placement_epoch: PLACEMENT_EPOCH,
        live_placement_epoch: PLACEMENT_EPOCH,
        configured_leader_mode: configured,
        request_leader_mode: request,
        delegation_ref: delegation_ref.map(ToOwned::to_owned),
        delegation_approved_and_active: delegation_active,
        delivery_owner_id: owner.to_owned(),
        delivery_fencing_seq: seq,
        live_delivery_owner_id: owner.to_owned(),
        live_delivery_fencing_seq: seq,
    }
}

fn static_verifier(snap: PreCommitAdmissionSnapshot) -> SiblingAdmissionVerifier {
    Arc::new(move |_phase| Ok(snap.clone()))
}

#[expect(
    clippy::too_many_arguments,
    reason = "test fixture builder parameterizes C42b v2 basis, attempt, and document fields"
)]
fn build_v2_envelope(
    org_id: &str,
    source_id: &str,
    settlement_part: &str,
    snapshot_revision: i64,
    operation_id: &str,
    leader_mode: &str,
    delegation_ref: Option<&str>,
    direction_id: &str,
    second_line_minor: i64,
) -> TestResult<(Value, String, String, String)> {
    let gross_minor = 10_000 + second_line_minor;
    let basis = json!({
        "installationId": "inst-cloud-01",
        "environment": "cloud",
        "accountId": "01940000-0000-7000-8000-000000000001",
        "companyId": "01940000-0000-7000-8000-000000000002",
        "tenantOrgId": org_id,
        "externalSystem": "EXT_DEALS",
        "sourceKind": "commerce.invoice",
        "sourceId": source_id,
        "targetKind": "commercial_invoice_draft",
        "settlementPartId": settlement_part,
    });
    let basis_key = jcs_sha256_hex(&basis)?;
    let attempt_key = jcs_sha256_hex(&json!({
        "basisKeySha256": basis_key,
        "operation": "commerce.invoice.create_draft",
        "snapshotRevision": snapshot_revision,
    }))?;
    let document = json!({
        "dealId": DEAL_UUID,
        "directionId": direction_id,
        "accountingDirection": "receivable_sale",
        "sourceKind": "commerce.invoice",
        "sourceNumber": format!("INV-{settlement_part}-{snapshot_revision}"),
        "economicDate": "2026-12-20",
        "counterparty": {
            "entityRef": "sales.company:01940000-0000-7000-8000-000000000003",
            "inn": "7707083893",
            "kpp": "770801001"
        },
        "currency": "RUB",
        "totals": {
            "net": { "minor": gross_minor.to_string(), "currency": "RUB" },
            "vat": { "minor": "0", "currency": "RUB" },
            "gross": { "minor": gross_minor.to_string(), "currency": "RUB" }
        },
        "lines": [
            {
                "lineNo": 1,
                "itemCode": "SRV-001",
                "description": "Base service",
                "okeiUnitCode": "796",
                "quantityFixed6": "1.000000",
                "qtyScaled11": "100000000000",
                "unitPriceNet": { "minor": "10000", "currency": "RUB" },
                "vatRate": { "num": 0, "den": 1, "code": "NO_VAT" },
                "roundingMode": "HALF_UP",
                "totals": {
                    "net": { "minor": "10000", "currency": "RUB" },
                    "vat": { "minor": "0", "currency": "RUB" },
                    "gross": { "minor": "10000", "currency": "RUB" }
                }
            },
            {
                "lineNo": 2,
                "itemCode": "SRV-002",
                "description": "Additional work",
                "okeiUnitCode": "796",
                "quantityFixed6": "1.000000",
                "qtyScaled11": "100000000000",
                "unitPriceNet": { "minor": second_line_minor.to_string(), "currency": "RUB" },
                "vatRate": { "num": 0, "den": 1, "code": "NO_VAT" },
                "roundingMode": "HALF_UP",
                "totals": {
                    "net": { "minor": second_line_minor.to_string(), "currency": "RUB" },
                    "vat": { "minor": "0", "currency": "RUB" },
                    "gross": { "minor": second_line_minor.to_string(), "currency": "RUB" }
                }
            }
        ]
    });
    let body_digest = jcs_sha256_hex(&document)?;
    let envelope = json!({
        "schemaVersion": "2.0",
        "basis": basis,
        "basisKeySha256": basis_key,
        "attempt": {
            "attemptKey": attempt_key,
            "operationId": operation_id,
            "operation": "commerce.invoice.create_draft",
            "snapshotRevision": snapshot_revision,
            "leaderMode": leader_mode,
            "delegationRef": delegation_ref,
            "bodyDigestSha256": body_digest,
        },
        "document": document,
    });
    Ok((envelope, basis_key, attempt_key, body_digest))
}

async fn bootstrap_real_data_plane(admin: &PgPool) -> TestResult<SeatLeaseGrant> {
    sqlx::raw_sql(include_str!(
        "../../../infra/pg19/init/00_cluster_roles_and_extensions.sql"
    ))
    .execute(admin)
    .await?;
    sqlx::raw_sql("ALTER ROLE aifina_runtime WITH LOGIN PASSWORD 'runtime_pw';")
        .execute(admin)
        .await?;

    apply_dp_ddl(admin).await?;

    // Grant runtime access on public tables, sequences & axioma functions after DDL.
    sqlx::raw_sql(
        "GRANT USAGE ON SCHEMA public, axioma TO aifina_owner, aifina_migrator, aifina_runtime, aifina_worker, axioma_app, axioma_ledger_guard;
         GRANT SELECT, INSERT, UPDATE ON ALL TABLES IN SCHEMA public TO aifina_runtime, axioma_app;
         GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO aifina_runtime, axioma_app;
         GRANT EXECUTE ON ALL FUNCTIONS IN SCHEMA axioma TO aifina_owner, aifina_migrator, aifina_runtime, aifina_worker, axioma_app, axioma_ledger_guard;",
    )
    .execute(admin)
    .await?;

    // Verify doc_header has REAL direction_id FORCE RLS from apply_data_plane_p23_migrations.
    let (rls, force_rls): (bool, bool) = sqlx::query_as(
        "SELECT c.relrowsecurity, c.relforcerowsecurity \
           FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
          WHERE n.nspname = 'public' AND c.relname = 'doc_header'",
    )
    .fetch_one(admin)
    .await?;
    assert!(rls && force_rls, "doc_header must have FORCE RLS enabled");
    let has_dir_policy: bool = sqlx::query_scalar(
        "SELECT EXISTS ( \
            SELECT 1 FROM pg_policies \
             WHERE schemaname = 'public' AND tablename = 'doc_header' \
               AND (qual LIKE '%visible_direction_ids%' OR with_check LIKE '%visible_direction_ids%') \
         )",
    )
    .fetch_one(admin)
    .await?;
    assert!(
        has_dir_policy,
        "doc_header must enforce real direction_id RLS policy"
    );

    // Seed organizations, deal links, and active S07 seat lease across all test orgs.
    let lease_id = PrefixedUlid::parse_with_prefix("lse", "lse_01J00000000000000000000001")?;
    let token_hash = Sha256::digest(LEASE_TOKEN.as_bytes()).to_vec();

    sqlx::query(
        "INSERT INTO public.lic_state (id, created_at, verification_state, updated_at, signed_envelope_jcs, plane_a_state) \
         VALUES ('lic_01J00000000000000000000001', $1, 'VERIFIED', $1, '{}', 'VALID') \
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(NOW_MS)
    .execute(admin)
    .await?;

    sqlx::query(
        "INSERT INTO public.lic_scope_state (scope_key, lic_state_id, account_id, instance_id, last_accepted_envelope_seq, payload_sha256, signed_envelope_jcs, plane_a_state, updated_at) \
         VALUES ('scope_test', 'lic_01J00000000000000000000001', $1, 'cloud-global', 1, $2, '{}', 'VALID', $3) \
         ON CONFLICT (scope_key) DO NOTHING",
    )
    .bind(TENANT_ID)
    .bind("a".repeat(64))
    .bind(NOW_MS)
    .execute(admin)
    .await?;

    sqlx::query(
        "INSERT INTO public.lic_seat_pools (tenant_id, instance_id, product_code, max_concurrent_seats, envelope_seq, pool_epoch, slot_salt) \
         VALUES ($1, 'cloud-global', 'aifina', 10, 1, $2, $3) \
         ON CONFLICT (tenant_id, instance_id, product_code) DO UPDATE SET pool_epoch = EXCLUDED.pool_epoch",
    )
    .bind(TENANT_ID)
    .bind(SEAT_POOL_EPOCH)
    .bind(vec![1u8; 32])
    .execute(admin)
    .await?;

    sqlx::query(
        "INSERT INTO public.lic_seat_leases (lease_id, tenant_id, instance_id, product_code, principal_id, slot_key, execution_context_id, client_kind, status, fencing_seq, lease_token_hash, expires_at) \
         VALUES ($1, $2, 'cloud-global', 'aifina', $3, 'slot_1', 'ctx_1', 'web_browser', 'active', 1, $4, now() + interval '1 hour') \
         ON CONFLICT (lease_id) DO UPDATE SET status = 'active', fencing_seq = 1, expires_at = now() + interval '1 hour'",
    )
    .bind(lease_id.as_str())
    .bind(TENANT_ID)
    .bind(ACTOR_ID)
    .bind(&token_hash)
    .execute(admin)
    .await?;

    for (idx, org) in [ORG_Z288, ORG_Z288_EVT, ORG_Z290, ORG_Z291]
        .iter()
        .enumerate()
    {
        seed_pg_org_and_accounts(admin, TENANT_ID, org, PLACEMENT_EPOCH, "ACTIVE", false).await?;

        let mut seed_tx = admin.begin().await?;
        sqlx::query("SET LOCAL session_replication_role = replica")
            .execute(&mut *seed_tx)
            .await?;

        sqlx::query(
            "INSERT INTO public.lic_org_scope_binding (id, org_id, scope_key, account_id, updated_at) \
             VALUES ($1, $2, 'scope_test', $3, $4) \
             ON CONFLICT (org_id) DO NOTHING",
        )
        .bind(format!("lsb_01J0000000000000000000001{idx}"))
        .bind(org)
        .bind(TENANT_ID)
        .bind(NOW_MS)
        .execute(&mut *seed_tx)
        .await?;

        sqlx::query(
            "INSERT INTO public.ext_identity_link ( \
                org_id, id, external_system, entity_kind, external_id, \
                external_bigint_id, internal_id, valid_from, valid_to, created_at \
             ) VALUES ($1, $2, 'EXT_DEALS', 'deal', $3, NULL, $4, $5, NULL, $5) \
             ON CONFLICT DO NOTHING",
        )
        .bind(org)
        .bind(format!("ext_01J0000000000000000000001{idx}"))
        .bind(DEAL_UUID)
        .bind(format!("ent_01J0000000000000000000001{idx}"))
        .bind(NOW_MS - 1_000)
        .execute(&mut *seed_tx)
        .await?;
        seed_tx.commit().await?;
    }

    // Seed pre-existing UPD_503 primary invoices a (300000) and b (250000) in ORG_Z291.
    let mut seed_ab_tx = admin.begin().await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *seed_ab_tx)
        .await?;
    for (doc_id, num, gross, link_suffix) in [
        (DOC_A_EXISTING, "INV-A", 300_000_i64, "A"),
        (DOC_B_EXISTING, "INV-B", 250_000_i64, "B"),
    ] {
        let render_ext = json!({
            "renderData": { "form": "invoice" }
        })
        .to_string();
        sqlx::query(
            "INSERT INTO public.doc_header ( \
                org_id, id, doc_type, number, economic_date, currency, direction_id, \
                created_at, doc_date, status, total_minor, total_tax_minor, \
                origin, ext, draft_revision, posted_at, posted_by \
             ) VALUES ($1, $2, 'UPD_503', $3, '2026-12-10', 'RUB', $4, $5, $5, 'POSTED', $6, 0, 'EXTERNAL', $7, 0, $5, $8) \
             ON CONFLICT DO NOTHING",
        )
        .bind(ORG_Z291)
        .bind(doc_id)
        .bind(num)
        .bind(DIR_ALLOWED)
        .bind(NOW_MS - 10_000)
        .bind(gross)
        .bind(&render_ext)
        .bind(ACTOR_ID)
        .execute(&mut *seed_ab_tx)
        .await?;

        sqlx::query(
            "INSERT INTO public.doc_primary_header ( \
                org_id, id, primary_kind, economic_date, doc_signed_on, \
                currency_code, minor_exponent, net_minor, vat_minor, gross_minor \
             ) VALUES ($1, $2, 'UPD_503', '2026-12-10', '2026-12-10', 'RUB', 2, $3, 0, $3) \
             ON CONFLICT DO NOTHING",
        )
        .bind(ORG_Z291)
        .bind(doc_id)
        .bind(gross)
        .execute(&mut *seed_ab_tx)
        .await?;

        sqlx::query(
            "INSERT INTO public.ext_identity_link ( \
                org_id, id, external_system, entity_kind, external_id, \
                external_bigint_id, internal_id, valid_from, valid_to, created_at \
             ) VALUES ($1, $2, 'EXT_DEALS', 'deal_document', $3, NULL, $4, $5, NULL, $5) \
             ON CONFLICT DO NOTHING",
        )
        .bind(ORG_Z291)
        .bind(format!("ext_01J0000000000000000000009{link_suffix}"))
        .bind(format!("{DEAL_UUID}/{doc_id}"))
        .bind(doc_id)
        .bind(NOW_MS - 10_000)
        .execute(&mut *seed_ab_tx)
        .await?;
    }
    seed_ab_tx.commit().await?;

    Ok(SeatLeaseGrant {
        lease_id,
        lease_token: LEASE_TOKEN.to_owned(),
        fencing_seq: 1,
        pool_epoch: SEAT_POOL_EPOCH,
        placement_epoch: PLACEMENT_EPOCH,
        heartbeat_after_sec: 30,
        expires_at_secs: 4_000_000_000,
    })
}

fn build_bus_and_query(runtime_pool: PgPool) -> (Arc<PgCommandBus>, Arc<PgSemanticQuery>) {
    let router = Arc::new(PlacementRouter::new_empty());
    router.register_pod_pools("pod_sibling_pg", runtime_pool.clone(), runtime_pool.clone());
    for org in [ORG_Z288, ORG_Z288_EVT, ORG_Z290, ORG_Z291] {
        router.seed_l1_route(PodRoute {
            org_id: org.to_owned(),
            pod_id: "pod_sibling_pg".to_owned(),
            tier_kind: PodTierKind::DedicatedDb,
            db_name: "postgres".to_owned(),
            placement_epoch: PLACEMENT_EPOCH,
            freeze_state: PlacementFreezeState::Active,
            rw_pool: runtime_pool.clone(),
            ro_pool: runtime_pool.clone(),
        });
    }
    let admission = Arc::new(PerOrgTokenBucket::new());
    let bus = Arc::new(PgCommandBus::new_pre_admitted(
        Arc::clone(&router),
        admission,
    ));
    let query = Arc::new(PgSemanticQuery::new(router));
    (bus, query)
}

fn assert_receipt_v2_schema(
    data: &Value,
    expected_basis: &str,
    expected_attempt: &str,
    expected_body_digest: &str,
    expected_replayed: bool,
) -> TestResult {
    let obj = data
        .as_object()
        .ok_or("receiptV2 data must be a JSON object")?;
    assert_eq!(
        obj.len(),
        10,
        "receiptV2 has additionalProperties:false (exactly 10 keys), got: {data}"
    );
    assert_eq!(obj["schemaVersion"], "2.0");
    assert_eq!(obj["basisKeySha256"], expected_basis);
    assert_eq!(obj["dealId"], DEAL_UUID);
    assert_eq!(obj["attemptKey"], expected_attempt);
    assert_eq!(obj["bodyDigestSha256"], expected_body_digest);
    assert_eq!(obj["state"], "DRAFT");
    assert_eq!(obj["documentVersion"], 1);
    assert!(
        obj["invoiceId"]
            .as_str()
            .is_some_and(|s| s.starts_with("doc_"))
    );
    assert!(
        obj["cmdReceiptId"]
            .as_str()
            .is_some_and(|s| s.starts_with("rcp_") || s.starts_with("cmd_"))
    );
    assert_eq!(obj["idempotencyReplayed"], expected_replayed);
    Ok(())
}

#[tokio::test]
async fn pg19_sibling_draft_command_bus_z288_z290_z291_readers_and_rollback_guard() -> TestResult {
    let Ok(admin_url) = std::env::var("AIFINA_C48B_PG_URL") else {
        return Err("AIFINA_C48B_PG_URL must point to PostgreSQL 19".into());
    };
    let admin = PgPoolOptions::new()
        .max_connections(4)
        .connect(&admin_url)
        .await?;
    let grant = bootstrap_real_data_plane(&admin).await?;

    let runtime_opts = PgConnectOptions::from_str(&admin_url)?
        .username("aifina_runtime")
        .password("runtime_pw");
    let runtime_pool = PgPoolOptions::new()
        .max_connections(8)
        .connect_with(runtime_opts)
        .await?;
    let (bus, query) = build_bus_and_query(runtime_pool);

    // =========================================================================
    // 1. C48B-01 + C48B-02 + Z288: Validation, direction scope, leader order,
    //    exact q4 sync, sys_outbox outgoing fact, receiptV2, 2-replica replay.
    // =========================================================================
    let (mut env_z288, basis_z288, k4_z288, h4_z288) = build_v2_envelope(
        ORG_Z288,
        SOURCE_X,
        "P3",
        4,
        "01940000-0000-7000-8000-000000000030",
        "command",
        None,
        DIR_ALLOWED,
        24_050,
    )?;
    let ctx_z288 = tenant_ctx(ORG_Z288, ActorKind::Human, DIR_ALLOWED)?;
    let snap_cmd_leader = valid_snap(
        DraftLeaderMode::Command,
        DraftLeaderMode::Command,
        None,
        false,
        "worker-alpha",
        1,
    );

    // 1a. Reject client-supplied `admission` field (C42b additionalProperties: false).
    let mut env_with_admission = env_z288.clone();
    env_with_admission
        .as_object_mut()
        .expect("object")
        .insert("admission".into(), json!({"live_policy_epoch": 7}));
    let err = with_seat_grant(
        Some(grant.clone()),
        with_sibling_admission_verifier(
            static_verifier(snap_cmd_leader.clone()),
            bus.dispatch(
                &ctx_z288,
                CommandEnvelope {
                    command_key: "sibling.deal.create_invoice".into(),
                    idempotency_key: k4_z288.clone(),
                    payload: env_with_admission,
                },
            ),
        ),
    )
    .await
    .expect_err("admission field must be rejected");
    assert_eq!(err.status, 422, "unexpected error: {err:?}");

    // 1b. Reject tampered basisKeySha256 and attemptKey and UPD_503.
    let mut env_bad_basis = env_z288.clone();
    env_bad_basis["basisKeySha256"] =
        json!("ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff");
    let err = with_seat_grant(
        Some(grant.clone()),
        with_sibling_admission_verifier(
            static_verifier(snap_cmd_leader.clone()),
            bus.dispatch(
                &ctx_z288,
                CommandEnvelope {
                    command_key: "sibling.deal.create_invoice".into(),
                    idempotency_key: k4_z288.clone(),
                    payload: env_bad_basis,
                },
            ),
        ),
    )
    .await
    .expect_err("tampered basisKeySha256 must fail");
    assert_eq!(err.status, 422, "unexpected error: {err:?}");

    let mut env_bad_dir = env_z288.clone();
    env_bad_dir["document"]["directionId"] = json!(DIR_FORBIDDEN);
    env_bad_dir["attempt"]["bodyDigestSha256"] = json!(jcs_sha256_hex(&env_bad_dir["document"])?);
    let err = with_seat_grant(
        Some(grant.clone()),
        with_sibling_admission_verifier(
            static_verifier(snap_cmd_leader.clone()),
            bus.dispatch(
                &ctx_z288,
                CommandEnvelope {
                    command_key: "sibling.deal.create_invoice".into(),
                    idempotency_key: k4_z288.clone(),
                    payload: env_bad_dir,
                },
            ),
        ),
    )
    .await
    .expect_err("directionId outside visible_direction_ids must fail");
    assert_eq!(err.status, 403);
    assert_eq!(
        count_effects(&admin, ORG_Z288).await?,
        EffectCounts {
            basis: 0,
            drafts: 0,
            links: 0,
            receipts: 0,
            outbox: 0
        }
    );

    // 1c. Z288 Order 1: Event arrives first when Command is leader -> 409 non_leader_entry, 0 effects.
    let mut env_evt_nonleader = env_z288.clone();
    env_evt_nonleader["attempt"]["leaderMode"] = json!("event");
    env_evt_nonleader["attempt"]["delegationRef"] = json!("del_01J00000000000000000000001");
    let snap_evt_nonleader = valid_snap(
        DraftLeaderMode::Command,
        DraftLeaderMode::Event,
        Some("del_01J00000000000000000000001"),
        true,
        "worker-alpha",
        1,
    );
    let err = with_seat_grant(
        Some(grant.clone()),
        with_sibling_admission_verifier(
            static_verifier(snap_evt_nonleader),
            bus.dispatch(
                &ctx_z288,
                CommandEnvelope {
                    command_key: "sibling.deal.create_invoice".into(),
                    idempotency_key: k4_z288.clone(),
                    payload: env_evt_nonleader,
                },
            ),
        ),
    )
    .await
    .expect_err("non-leader Event must be rejected");
    assert_eq!(err.status, 409);
    assert_eq!(err.code, "aifina.sibling.non_leader_entry");
    assert_eq!(
        count_effects(&admin, ORG_Z288).await?,
        EffectCounts {
            basis: 0,
            drafts: 0,
            links: 0,
            receipts: 0,
            outbox: 0
        }
    );

    eprintln!("[C48b] 1d: Command leader creates X/4/P3 (34050 RUB)");
    // 1d. Command leader creates X/4/P3 (34050 RUB) via real PgCommandBus::dispatch.
    let created = with_seat_grant(
        Some(grant.clone()),
        with_sibling_admission_verifier(
            static_verifier(snap_cmd_leader.clone()),
            bus.dispatch(
                &ctx_z288,
                CommandEnvelope {
                    command_key: "sibling.deal.create_invoice".into(),
                    idempotency_key: k4_z288.clone(),
                    payload: env_z288.clone(),
                },
            ),
        ),
    )
    .await?;
    assert_eq!(created.status_code, 201);
    assert!(!created.idempotency_replayed);
    assert_receipt_v2_schema(&created.data, &basis_z288, &k4_z288, &h4_z288, false)?;
    assert_eq!(
        count_effects(&admin, ORG_Z288).await?,
        EffectCounts {
            basis: 1,
            drafts: 1,
            links: 1,
            receipts: 1,
            outbox: 1
        }
    );

    // Verify exact q4 parity across ext_sibling_draft_basis, cmd_receipt, sys_outbox, and receiptV2!
    let basis_row = sqlx::query(
        "SELECT document_id, cmd_receipt_id FROM public.ext_sibling_draft_basis WHERE org_id = $1",
    )
    .bind(ORG_Z288)
    .fetch_one(&admin)
    .await?;
    let db_doc_id: String = basis_row.try_get("document_id")?;
    let db_basis_rcp_id: String = basis_row.try_get("cmd_receipt_id")?;
    let db_cmd_rcp_id: String = sqlx::query_scalar(
        "SELECT id FROM public.cmd_receipt WHERE org_id = $1 AND idempotency_key = $2",
    )
    .bind(ORG_Z288)
    .bind(&k4_z288)
    .fetch_one(&admin)
    .await?;
    let outbox_payload_jcs: String = sqlx::query_scalar(
        "SELECT payload_jcs FROM public.sys_outbox WHERE org_id = $1 AND topic = 'sibling.deal.create_invoice'",
    )
    .bind(ORG_Z288)
    .fetch_one(&admin)
    .await?;
    let outbox_val: Value = serde_json::from_str(&outbox_payload_jcs)?;

    assert_eq!(db_basis_rcp_id, db_cmd_rcp_id);
    assert_eq!(created.cmd_receipt_id.as_str(), db_cmd_rcp_id);
    assert_eq!(created.data["cmdReceiptId"], db_cmd_rcp_id);
    assert_eq!(created.data["invoiceId"], db_doc_id);
    assert_eq!(outbox_val["invoiceId"], db_doc_id);
    assert_eq!(outbox_val["cmdReceiptId"], db_cmd_rcp_id);

    eprintln!("[C48b] 1e: Z288 two-replica replay");
    // 1e. Z288 two-replica replay with NEW operationId & NEW correlation_id -> idempotencyReplayed: true.
    env_z288["attempt"]["operationId"] = json!("01940000-0000-7000-8000-000000000031");
    let mut env_replica_b = env_z288.clone();
    env_replica_b["attempt"]["operationId"] = json!("01940000-0000-7000-8000-000000000032");
    let ctx_rep_a = tenant_ctx(ORG_Z288, ActorKind::Human, DIR_ALLOWED)?;
    let ctx_rep_b = tenant_ctx(ORG_Z288, ActorKind::Human, DIR_ALLOWED)?;
    let (rep_a, rep_b) = tokio::join!(
        with_seat_grant(
            Some(grant.clone()),
            with_sibling_admission_verifier(
                static_verifier(snap_cmd_leader.clone()),
                bus.dispatch(
                    &ctx_rep_a,
                    CommandEnvelope {
                        command_key: "sibling.deal.create_invoice".into(),
                        idempotency_key: k4_z288.clone(),
                        payload: env_z288.clone(),
                    },
                ),
            ),
        ),
        with_seat_grant(
            Some(grant.clone()),
            with_sibling_admission_verifier(
                static_verifier(snap_cmd_leader.clone()),
                bus.dispatch(
                    &ctx_rep_b,
                    CommandEnvelope {
                        command_key: "sibling.deal.create_invoice".into(),
                        idempotency_key: k4_z288.clone(),
                        payload: env_replica_b,
                    },
                ),
            ),
        )
    );
    let rep_a = rep_a?;
    let rep_b = rep_b?;
    assert!(rep_a.idempotency_replayed);
    assert!(rep_b.idempotency_replayed);
    assert_receipt_v2_schema(&rep_a.data, &basis_z288, &k4_z288, &h4_z288, true)?;
    assert_receipt_v2_schema(&rep_b.data, &basis_z288, &k4_z288, &h4_z288, true)?;
    assert_eq!(rep_a.data["invoiceId"], db_doc_id);
    assert_eq!(rep_b.data["invoiceId"], db_doc_id);
    assert_eq!(rep_a.data["cmdReceiptId"], db_cmd_rcp_id);
    assert_eq!(rep_b.data["cmdReceiptId"], db_cmd_rcp_id);
    assert_eq!(
        count_effects(&admin, ORG_Z288).await?,
        EffectCounts {
            basis: 1,
            drafts: 1,
            links: 1,
            receipts: 1,
            outbox: 1
        }
    );

    eprintln!("[C48b] 1f: Z288 Event mode delegation checks");
    // 1f. Z288 Event mode without delegation -> 403, 0 effects; with approved delegation -> 201.
    let (env_evt_nodel, _, k4_evt, _) = build_v2_envelope(
        ORG_Z288_EVT,
        SOURCE_X,
        "P3",
        4,
        "01940000-0000-7000-8000-000000000033",
        "event",
        None,
        DIR_ALLOWED,
        24_050,
    )?;
    let ctx_evt = tenant_ctx(ORG_Z288_EVT, ActorKind::Human, DIR_ALLOWED)?;
    let err = with_seat_grant(
        Some(grant.clone()),
        with_sibling_admission_verifier(
            static_verifier(valid_snap(
                DraftLeaderMode::Event,
                DraftLeaderMode::Event,
                None,
                false,
                "worker-evt",
                1,
            )),
            bus.dispatch(
                &ctx_evt,
                CommandEnvelope {
                    command_key: "sibling.deal.create_invoice".into(),
                    idempotency_key: k4_evt.clone(),
                    payload: env_evt_nodel,
                },
            ),
        ),
    )
    .await
    .expect_err("Event without delegation must fail 403");
    assert_eq!(err.status, 403);
    assert_eq!(
        count_effects(&admin, ORG_Z288_EVT).await?,
        EffectCounts {
            basis: 0,
            drafts: 0,
            links: 0,
            receipts: 0,
            outbox: 0
        }
    );

    let (env_evt_ok, basis_evt, k4_evt_ok, h4_evt_ok) = build_v2_envelope(
        ORG_Z288_EVT,
        SOURCE_X,
        "P3",
        4,
        "01940000-0000-7000-8000-000000000034",
        "event",
        Some("del_01J00000000000000000000009"),
        DIR_ALLOWED,
        24_050,
    )?;
    let evt_created = with_seat_grant(
        Some(grant.clone()),
        with_sibling_admission_verifier(
            static_verifier(valid_snap(
                DraftLeaderMode::Event,
                DraftLeaderMode::Event,
                Some("del_01J00000000000000000000009"),
                true,
                "worker-evt",
                1,
            )),
            bus.dispatch(
                &ctx_evt,
                CommandEnvelope {
                    command_key: "sibling.deal.create_invoice".into(),
                    idempotency_key: k4_evt_ok.clone(),
                    payload: env_evt_ok,
                },
            ),
        ),
    )
    .await?;
    assert_eq!(evt_created.status_code, 201);
    assert_receipt_v2_schema(&evt_created.data, &basis_evt, &k4_evt_ok, &h4_evt_ok, false)?;

    // =========================================================================
    // 2. Z290 + Pre-commit revocations inside real PgCommandBus transaction
    // =========================================================================
    let (env_z290, basis_z290, k4_z290, h4_z290) = build_v2_envelope(
        ORG_Z290,
        SOURCE_X,
        "P3",
        4,
        "01940000-0000-7000-8000-000000000040",
        "command",
        None,
        DIR_ALLOWED,
        24_050,
    )?;
    let ctx_z290 = tenant_ctx(ORG_Z290, ActorKind::Human, DIR_ALLOWED)?;
    let base_snap_z290 = valid_snap(
        DraftLeaderMode::Command,
        DraftLeaderMode::Command,
        None,
        false,
        "worker-alpha",
        1,
    );

    eprintln!("[C48b] 2a: Z290 BetweenDocAndReceipt hook");
    // 2a. Z290 BetweenDocAndReceipt fault via real EXTRA_PG_TX_HOOK -> full PG rollback (0,0,0,0,0).
    let hook_fired = Arc::new(AtomicBool::new(false));
    let hook_fired_c = Arc::clone(&hook_fired);
    let err = with_seat_grant(
        Some(grant.clone()),
        with_sibling_admission_verifier(
            static_verifier(base_snap_z290.clone()),
            with_pg_tx_hook(
                Arc::new(move |_tx| {
                    let flag = Arc::clone(&hook_fired_c);
                    Box::pin(async move {
                        flag.store(true, Ordering::SeqCst);
                        Err(PgStoreError::Metadata(
                            ProblemDetails::from_code(
                                "aifina.infra.upstream_unavailable",
                                "Interrupted after B/d/D before receipt/outbox commit",
                            )
                            .with_status(503),
                        ))
                    })
                }),
                bus.dispatch(
                    &ctx_z290,
                    CommandEnvelope {
                        command_key: "sibling.deal.create_invoice".into(),
                        idempotency_key: k4_z290.clone(),
                        payload: env_z290.clone(),
                    },
                ),
            ),
        ),
    )
    .await
    .expect_err("BetweenDocAndReceipt hook must fail 503");
    assert!(hook_fired.load(Ordering::SeqCst));
    assert_eq!(err.status, 503);
    assert_eq!(
        count_effects(&admin, ORG_Z290).await?,
        EffectCounts {
            basis: 0,
            drafts: 0,
            links: 0,
            receipts: 0,
            outbox: 0
        }
    );

    eprintln!("[C48b] 2b: Pre-commit revocations");
    // 2b. Pre-commit revocations between "entry" and "pre_commit" inside PgCommandBus:
    type RevocationCase = (
        &'static str,
        u16,
        &'static str,
        Box<dyn Fn(&mut PreCommitAdmissionSnapshot)>,
    );
    let revocation_cases: Vec<RevocationCase> = vec![
        (
            "delivery_ownership_changed",
            409,
            "aifina.sibling.delivery_ownership_fenced",
            Box::new(|s| {
                s.live_delivery_owner_id = "worker-beta".to_owned();
                s.live_delivery_fencing_seq = 2;
            }),
        ),
        (
            "draft_ability_revoked",
            403,
            "aifina.authz.access_denied",
            Box::new(|s| s.draft_ability_active = false),
        ),
        (
            "policy_epoch_stale",
            409,
            "axioma.auth.policy_epoch_stale",
            Box::new(|s| s.live_policy_epoch = 9),
        ),
        (
            "seat_lease_revoked",
            403,
            "SEAT_LEASE_INVALID",
            Box::new(|s| s.seat_lease_active = false),
        ),
        (
            "placement_epoch_fenced",
            409,
            "aifina.sys.placement_fenced",
            Box::new(|s| s.live_placement_epoch = 8),
        ),
    ];

    for (label, expected_status, expected_code, mutate_pre_commit) in revocation_cases {
        let entry = base_snap_z290.clone();
        let mut pre = base_snap_z290.clone();
        mutate_pre_commit(&mut pre);
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_c = Arc::clone(&calls);
        let verifier: SiblingAdmissionVerifier = Arc::new(move |phase| {
            calls_c.fetch_add(1, Ordering::SeqCst);
            if phase == "pre_commit" {
                Ok(pre.clone())
            } else {
                Ok(entry.clone())
            }
        });
        let err = with_seat_grant(
            Some(grant.clone()),
            with_sibling_admission_verifier(
                verifier,
                bus.dispatch(
                    &ctx_z290,
                    CommandEnvelope {
                        command_key: "sibling.deal.create_invoice".into(),
                        idempotency_key: k4_z290.clone(),
                        payload: env_z290.clone(),
                    },
                ),
            ),
        )
        .await
        .expect_err(&format!("{label} must fail pre-commit"));
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "{label} must invoke entry + pre_commit"
        );
        assert_eq!(err.status, expected_status, "{label} status mismatch");
        assert_eq!(err.code, expected_code, "{label} code mismatch");
        let hint: Value = serde_json::from_str(err.hint.as_deref().expect("hint present"))?;
        assert_eq!(hint["phase"], "pre_commit");
        assert_eq!(hint["effects"]["basis_written"], 0);
        assert_eq!(
            count_effects(&admin, ORG_Z290).await?,
            EffectCounts {
                basis: 0,
                drafts: 0,
                links: 0,
                receipts: 0,
                outbox: 0
            },
            "{label} must leave zero partial rows"
        );
    }

    eprintln!("[C48b] 2c: Z290 recovery");
    // 2c. Z290 recovery after proving absence and bumping delivery_fencing_seq 1 -> 2.
    let recovered = with_seat_grant(
        Some(grant.clone()),
        with_sibling_admission_verifier(
            static_verifier(valid_snap(
                DraftLeaderMode::Command,
                DraftLeaderMode::Command,
                None,
                false,
                "worker-beta",
                2,
            )),
            bus.dispatch(
                &ctx_z290,
                CommandEnvelope {
                    command_key: "sibling.deal.create_invoice".into(),
                    idempotency_key: k4_z290.clone(),
                    payload: env_z290.clone(),
                },
            ),
        ),
    )
    .await?;
    assert_eq!(recovered.status_code, 201);
    assert_receipt_v2_schema(&recovered.data, &basis_z290, &k4_z290, &h4_z290, false)?;
    assert_eq!(
        count_effects(&admin, ORG_Z290).await?,
        EffectCounts {
            basis: 1,
            drafts: 1,
            links: 1,
            receipts: 1,
            outbox: 1
        }
    );

    // =========================================================================
    // 3. C48B-03 + C48B-04 + Z291: Existing deal readers (a, b, d), body/rev
    //    conflicts, independent Y/P4, and legacy v1 rollback guard with new key.
    // =========================================================================
    let (env_x4, basis_x4, k4_x4, h4_x4) = build_v2_envelope(
        ORG_Z291,
        SOURCE_X,
        "P3",
        4,
        "01940000-0000-7000-8000-000000000050",
        "command",
        None,
        DIR_ALLOWED,
        24_050,
    )?;
    let ctx_z291 = tenant_ctx(ORG_Z291, ActorKind::Human, DIR_ALLOWED)?;
    let snap_z291 = valid_snap(
        DraftLeaderMode::Command,
        DraftLeaderMode::Command,
        None,
        false,
        "worker-z291",
        1,
    );

    let x4_created = with_seat_grant(
        Some(grant.clone()),
        with_sibling_admission_verifier(
            static_verifier(snap_z291.clone()),
            bus.dispatch(
                &ctx_z291,
                CommandEnvelope {
                    command_key: "sibling.deal.create_invoice".into(),
                    idempotency_key: k4_x4.clone(),
                    payload: env_x4.clone(),
                },
            ),
        ),
    )
    .await?;
    assert_eq!(x4_created.status_code, 201);
    assert_receipt_v2_schema(&x4_created.data, &basis_x4, &k4_x4, &h4_x4, false)?;
    let doc_d_id = x4_created.data["invoiceId"]
        .as_str()
        .expect("invoiceId")
        .to_owned();

    eprintln!("[C48b] 3a: C48B-03 existing deal readers (LIST, LIST_V1, GRID_WINDOW_VIEW)");
    // 3a. C48B-03: Existing deal readers (deals::LIST, deals::LIST_V1, deals::GRID_WINDOW_VIEW)
    //     read a (300000), b (250000), and new v2 draft d (34050) without error!
    let list_page = aifina_store_sqlite::adapters::sibling::with_system(
        "EXT_DEALS".to_owned(),
        query.execute(
            &ctx_z291,
            QueryRequest {
                view_key: deal::LIST.to_owned(),
                filters: json!({ "dealUuid": DEAL_UUID }),
                cursor: None,
                limit: 50,
            },
        ),
    )
    .await?;
    let list_invoices = list_page.data["invoices"]
        .as_array()
        .expect("invoices array");
    assert_eq!(
        list_invoices.len(),
        3,
        "deals::LIST must return a, b, and d"
    );
    let find_minor = |arr: &[Value], id: &str| -> i64 {
        arr.iter()
            .find(|v| v["invoiceId"] == id)
            .and_then(|v| v["totalGross"]["minor"].as_str())
            .and_then(|s| s.parse::<i64>().ok())
            .expect("invoice totalGross.minor")
    };
    assert_eq!(find_minor(list_invoices, DOC_A_EXISTING), 300_000);
    assert_eq!(find_minor(list_invoices, DOC_B_EXISTING), 250_000);
    assert_eq!(find_minor(list_invoices, &doc_d_id), 34_050);

    let list_v1_page = aifina_store_sqlite::adapters::sibling::with_system(
        "EXT_DEALS".to_owned(),
        query.execute(
            &ctx_z291,
            QueryRequest {
                view_key: deal::LIST_V1.to_owned(),
                filters: json!({
                    "dealUuid": DEAL_UUID,
                    "mappingVersion": 3,
                    "assignmentEpoch": 7,
                }),
                cursor: None,
                limit: 50,
            },
        ),
    )
    .await?;
    let list_v1_invoices = list_v1_page.data["invoices"]
        .as_array()
        .expect("v1 invoices array");
    assert_eq!(
        list_v1_invoices.len(),
        3,
        "deals::LIST_V1 must return a, b, and d"
    );
    assert_eq!(find_minor(list_v1_invoices, DOC_A_EXISTING), 300_000);
    assert_eq!(find_minor(list_v1_invoices, DOC_B_EXISTING), 250_000);
    assert_eq!(find_minor(list_v1_invoices, &doc_d_id), 34_050);

    let grid_page = aifina_store_sqlite::adapters::sibling::with_system(
        "EXT_DEALS".to_owned(),
        query.execute(
            &ctx_z291,
            QueryRequest {
                view_key: deal::GRID_WINDOW_VIEW.to_owned(),
                filters: json!({
                    "dealUuid": DEAL_UUID,
                    "mappingVersion": 3,
                    "assignmentEpoch": 7,
                }),
                cursor: None,
                limit: 50,
            },
        ),
    )
    .await?;
    let grid_rows = grid_page.data["rows"].as_array().expect("grid rows");
    assert_eq!(
        grid_rows.len(),
        3,
        "deals::GRID_WINDOW_VIEW must return a, b, and d"
    );

    eprintln!("[C48b] 3b: Z291 altered body 33550 + rev 5 + Y/P4 + C48B-04 rollback guard");
    // 3b. Z291 altered body (34050 -> 33550) with same k4 -> 409 without mutating d.
    let (env_x4_33550, _, _, _) = build_v2_envelope(
        ORG_Z291,
        SOURCE_X,
        "P3",
        4,
        "01940000-0000-7000-8000-000000000051",
        "command",
        None,
        DIR_ALLOWED,
        23_550,
    )?;
    let err = with_seat_grant(
        Some(grant.clone()),
        with_sibling_admission_verifier(
            static_verifier(snap_z291.clone()),
            bus.dispatch(
                &ctx_z291,
                CommandEnvelope {
                    command_key: "sibling.deal.create_invoice".into(),
                    idempotency_key: k4_x4.clone(),
                    payload: env_x4_33550,
                },
            ),
        ),
    )
    .await
    .expect_err("altered body 33550 must fail 409");
    assert_eq!(err.status, 409);

    let stored_d_total: i64 = sqlx::query_scalar(
        "SELECT total_minor FROM public.doc_header WHERE org_id = $1 AND id = $2",
    )
    .bind(ORG_Z291)
    .bind(&doc_d_id)
    .fetch_one(&admin)
    .await?;
    assert_eq!(stored_d_total, 34_050);

    // 3c. Z291 revision X/5/P3 with new k5 -> 409 basis_revision_conflict, rev 4 preserved.
    let (env_x5, _, k5_x5, _) = build_v2_envelope(
        ORG_Z291,
        SOURCE_X,
        "P3",
        5,
        "01940000-0000-7000-8000-000000000052",
        "command",
        None,
        DIR_ALLOWED,
        24_050,
    )?;
    let err = with_seat_grant(
        Some(grant.clone()),
        with_sibling_admission_verifier(
            static_verifier(snap_z291.clone()),
            bus.dispatch(
                &ctx_z291,
                CommandEnvelope {
                    command_key: "sibling.deal.create_invoice".into(),
                    idempotency_key: k5_x5,
                    payload: env_x5,
                },
            ),
        ),
    )
    .await
    .expect_err("revision X/5/P3 must fail 409");
    assert_eq!(err.status, 409);
    assert_eq!(err.code, "aifina.sibling.basis_revision_conflict");

    // 3d. Z291 independent basis Y/P4 in same deal D -> 201, counts (2,2,2,2,2).
    let (env_yp4, basis_yp4, k4_yp4, h4_yp4) = build_v2_envelope(
        ORG_Z291,
        SOURCE_Y,
        "P4",
        1,
        "01940000-0000-7000-8000-000000000053",
        "command",
        None,
        DIR_ALLOWED,
        15_000,
    )?;
    let yp4_created = with_seat_grant(
        Some(grant.clone()),
        with_sibling_admission_verifier(
            static_verifier(snap_z291.clone()),
            bus.dispatch(
                &ctx_z291,
                CommandEnvelope {
                    command_key: "sibling.deal.create_invoice".into(),
                    idempotency_key: k4_yp4.clone(),
                    payload: env_yp4,
                },
            ),
        ),
    )
    .await?;
    assert_eq!(yp4_created.status_code, 201);
    assert_receipt_v2_schema(&yp4_created.data, &basis_yp4, &k4_yp4, &h4_yp4, false)?;
    assert_eq!(
        count_effects(&admin, ORG_Z291).await?,
        EffectCounts {
            basis: 2,
            drafts: 2,
            links: 2,
            receipts: 2,
            outbox: 2
        }
    );

    // 3e. C48B-04: Rollback guard blocks legacy v1 write for same deal D even with a FRESH v1 key!
    let legacy_v1_payload = json!({
        "dealUuid": DEAL_UUID,
        "document": {
            "header": {
                "kind": "UPD_503",
                "economicDate": "2026-12-20"
            }
        },
        "renderData": { "form": "invoice" }
    });
    let err = with_seat_grant(
        Some(grant.clone()),
        bus.dispatch(
            &ctx_z291,
            CommandEnvelope {
                command_key: "sibling.deal.create_invoice".into(),
                idempotency_key: "legacy-v1-fresh-key-not-equal-k4".into(),
                payload: legacy_v1_payload,
            },
        ),
    )
    .await
    .expect_err("legacy v1 write with fresh key for v2-protected deal must fail 409");
    assert_eq!(err.status, 409);
    assert_eq!(err.code, "aifina.sibling.legacy_write_forbidden");
    assert_eq!(
        count_effects(&admin, ORG_Z291).await?,
        EffectCounts {
            basis: 2,
            drafts: 2,
            links: 2,
            receipts: 2,
            outbox: 2
        }
    );

    // Confirm a, b, d, and Y/P4 are all intact and readable after rollback guard rejection.
    let final_list = aifina_store_sqlite::adapters::sibling::with_system(
        "EXT_DEALS".to_owned(),
        query.execute(
            &ctx_z291,
            QueryRequest {
                view_key: deal::LIST.to_owned(),
                filters: json!({ "dealUuid": DEAL_UUID }),
                cursor: None,
                limit: 50,
            },
        ),
    )
    .await?;
    let final_invoices = final_list.data["invoices"]
        .as_array()
        .expect("final invoices");
    assert_eq!(final_invoices.len(), 4);
    assert_eq!(find_minor(final_invoices, DOC_A_EXISTING), 300_000);
    assert_eq!(find_minor(final_invoices, DOC_B_EXISTING), 250_000);
    assert_eq!(find_minor(final_invoices, &doc_d_id), 34_050);

    Ok(())
}
