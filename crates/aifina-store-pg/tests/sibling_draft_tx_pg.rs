//! Real PostgreSQL 19 integration tests for atomic sibling draft transaction (`C48b`, `Z288`,
//! `Z290`, `Z291`) under non-superuser `NOBYPASSRLS` role `aifina_runtime` with paired `FORCE RLS`.
//!
//! Run with `AIFINA_C48B_PG_URL=postgres://...` pointing at a PostgreSQL 19 instance.

use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId,
    canonicalize_jcs_string, jcs_sha256_hex,
};
use aifina_store_pg::adapters::sibling_basis::{ReserveBasisInput, ensure_schema, find_by_basis};
use aifina_store_pg::adapters::sibling_draft_tx::{
    DraftLeaderMode, PreCommitAdmissionSnapshot, SiblingDraftTxInput, SiblingDraftTxOutcome,
    TxFaultPoint, commit_sibling_draft_tx, guard_legacy_write, guard_legacy_write_for_basis,
};
use serde_json::{Value, json};
use sqlx::postgres::PgPoolOptions;
use sqlx::{PgConnection, PgPool};
use std::pin::Pin;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const DEAL_UUID: &str = "01940000-0000-7000-8000-000000000012";
const SOURCE_X: &str = "01940000-0000-7000-8000-000000000020";
const SOURCE_Y: &str = "01940000-0000-7000-8000-000000000021";
const DIR_ID: &str = "dir_01J00000000000000000000001";
const NOW_MS: i64 = 1_800_000_000_000;

fn make_ctx(org_id: &str, actor_kind: ActorKind, policy_epoch: u64) -> TestResult<TenantCtx> {
    Ok(TenantCtx {
        tenant_id: TenantId::parse("ten_01J00000000000000000000001")?,
        org_id: OrgId::parse(org_id)?,
        actor_id: ActorId::parse("usr_01J00000000000000000000001")?,
        actor_kind,
        active_role_id: "primary_accountant".to_owned(),
        session_id: SessionId::parse("ses_01J00000000000000000000001")?,
        correlation_id: CommandReceiptId::generate(),
        policy_epoch,
        staff_epoch: 1,
        visible_direction_ids: "*".to_owned(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    })
}

fn default_snapshot(
    configured: DraftLeaderMode,
    request: DraftLeaderMode,
    delegation_ref: Option<&str>,
    delegation_ok: bool,
) -> PreCommitAdmissionSnapshot {
    PreCommitAdmissionSnapshot {
        expected_policy_epoch: 7,
        live_policy_epoch: 7,
        draft_ability_active: true,
        expected_seat_epoch: 6,
        live_seat_epoch: 6,
        seat_lease_active: true,
        expected_placement_epoch: 7,
        live_placement_epoch: 7,
        configured_leader_mode: configured,
        request_leader_mode: request,
        delegation_ref: delegation_ref.map(ToOwned::to_owned),
        delegation_approved_and_active: delegation_ok,
        delivery_owner_id: "worker-alpha".to_owned(),
        delivery_fencing_seq: 1,
        live_delivery_owner_id: "worker-alpha".to_owned(),
        live_delivery_fencing_seq: 1,
    }
}

fn snapshot_doc_json(line2_minor: i64) -> TestResult<(String, String, i64)> {
    let line1 = 10_000_i64;
    let total = line1 + line2_minor;
    let val = json!({
        "dealId": DEAL_UUID,
        "directionId": DIR_ID,
        "accountingDirection": "receivable_sale",
        "sourceKind": "commerce.invoice",
        "sourceNumber": "INV-X-4",
        "economicDate": "2026-12-26",
        "currency": "RUB",
        "totals": {
            "net": { "minor": total.to_string(), "currency": "RUB" },
            "vat": { "minor": "0", "currency": "RUB" },
            "gross": { "minor": total.to_string(), "currency": "RUB" }
        },
        "lines": [
            { "lineNo": 1, "grossMinor": line1.to_string() },
            { "lineNo": 2, "grossMinor": line2_minor.to_string() }
        ]
    });
    let jcs = canonicalize_jcs_string(&val)?;
    let digest = jcs_sha256_hex(&val)?;
    Ok((jcs, digest, total))
}

#[expect(
    clippy::too_many_arguments,
    reason = "test fixture builder parameterizes org, basis, revision, amounts, and IDs"
)]
fn make_input(
    org_id: &str,
    basis_hex: &str,
    source_id: &str,
    part: &str,
    rev: i64,
    attempt_key: &str,
    op_id: &str,
    doc_id: &str,
    rcp_id: &str,
    evt_id: &str,
    line2_minor: i64,
) -> TestResult<SiblingDraftTxInput> {
    let (document_jcs, h4, total_gross_minor) = snapshot_doc_json(line2_minor)?;
    Ok(SiblingDraftTxInput {
        basis: ReserveBasisInput {
            org_id: org_id.to_owned(),
            basis_key_sha256: basis_hex.to_owned(),
            external_system: "EXT_DEALS".to_owned(),
            source_kind: "commerce.invoice".to_owned(),
            source_id: source_id.to_owned(),
            target_kind: "commercial_invoice_draft".to_owned(),
            settlement_part_id: part.to_owned(),
            deal_uuid: DEAL_UUID.to_owned(),
            snapshot_revision: rev,
            attempt_key: attempt_key.to_owned(),
            body_digest_sha256: h4,
            operation_id: op_id.to_owned(),
            document_id: doc_id.to_owned(),
            cmd_receipt_id: rcp_id.to_owned(),
        },
        direction_id: DIR_ID.to_owned(),
        economic_date: "2026-12-26".to_owned(),
        currency: "RUB".to_owned(),
        total_gross_minor,
        total_tax_minor: 0,
        document_jcs,
        event_id: evt_id.to_owned(),
    })
}

fn setup_runtime_fn(
    org_id: &'static str,
    placement_epoch: i64,
) -> impl for<'c> FnOnce(
    &'c mut PgConnection,
) -> Pin<
    Box<dyn std::future::Future<Output = Result<(), sqlx::Error>> + Send + 'c>,
> {
    move |conn| {
        Box::pin(async move {
            sqlx::query("SET LOCAL ROLE aifina_runtime")
                .execute(&mut *conn)
                .await?;
            sqlx::query(
                "SELECT set_config('axioma.tenant_id', 'ten_01J00000000000000000000001', true), \
                        set_config('axioma.org_id', $1, true), \
                        set_config('axioma.actor_id', 'usr_01J00000000000000000000001', true), \
                        set_config('axioma.active_persona', 'primary_accountant', true), \
                        set_config('axioma.visible_direction_ids', '*', true), \
                        set_config('axioma.read_sensitive', 'false', true), \
                        set_config('axioma.sandbox', 'false', true), \
                        set_config('axioma.placement_epoch', $2, true)",
            )
            .bind(org_id)
            .bind(placement_epoch.to_string())
            .execute(&mut *conn)
            .await?;
            Ok(())
        })
    }
}

async fn bootstrap_pg19(pool: &PgPool, orgs: &[&str]) -> TestResult {
    let mut conn = pool.acquire().await?;
    sqlx::raw_sql(
        "CREATE SCHEMA IF NOT EXISTS axioma;
         DO $$
         DECLARE r text;
         BEGIN
           FOREACH r IN ARRAY ARRAY['aifina_owner','aifina_migrator','aifina_runtime','aifina_worker','axioma_app','axioma_ledger_guard'] LOOP
             IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = r) THEN
               EXECUTE format('CREATE ROLE %I NOLOGIN NOSUPERUSER NOBYPASSRLS', r);
             END IF;
           END LOOP;
         END $$;
         GRANT axioma_app TO aifina_runtime;
         GRANT USAGE ON SCHEMA axioma TO aifina_runtime;
         CREATE TABLE IF NOT EXISTS public.core_organization (
             id TEXT COLLATE \"C\" PRIMARY KEY,
             status TEXT COLLATE \"C\" NOT NULL DEFAULT 'ACTIVE'
         );
         CREATE TABLE IF NOT EXISTS public.doc_header (
             org_id TEXT COLLATE \"C\" NOT NULL,
             id TEXT COLLATE \"C\" NOT NULL,
             doc_type TEXT COLLATE \"C\" NOT NULL,
             number TEXT COLLATE \"C\",
             economic_date TEXT COLLATE \"C\" NOT NULL,
             currency TEXT COLLATE \"C\" NOT NULL,
             direction_id TEXT COLLATE \"C\" NOT NULL,
             created_at BIGINT NOT NULL,
             doc_date BIGINT NOT NULL,
             status TEXT COLLATE \"C\" NOT NULL,
             total_minor BIGINT NOT NULL,
             total_tax_minor BIGINT NOT NULL,
             origin TEXT COLLATE \"C\" NOT NULL,
             ext TEXT COLLATE \"C\" NOT NULL,
             posted_at BIGINT,
             posted_by TEXT COLLATE \"C\",
             draft_revision BIGINT NOT NULL DEFAULT 0,
             PRIMARY KEY (org_id, id)
         );
         CREATE TABLE IF NOT EXISTS public.ext_identity_link (
             org_id TEXT COLLATE \"C\" NOT NULL,
             id TEXT COLLATE \"C\" NOT NULL,
             external_system TEXT COLLATE \"C\" NOT NULL,
             entity_kind TEXT COLLATE \"C\" NOT NULL,
             external_id TEXT COLLATE \"C\" NOT NULL,
             external_bigint_id BIGINT,
             internal_id TEXT COLLATE \"C\" NOT NULL,
             valid_from BIGINT,
             valid_to BIGINT,
             created_at BIGINT NOT NULL,
             PRIMARY KEY (org_id, id)
         );",
    )
    .execute(&mut *conn)
    .await?;

    sqlx::raw_sql(aifina_store_pg::PG19_8GUC_AND_PAIRED_RLS_DDL_SQL)
        .execute(&mut *conn)
        .await?;
    sqlx::raw_sql(include_str!(
        "../sql/0002_data_plane_cmd_receipt_and_outbox.sql"
    ))
    .execute(&mut *conn)
    .await?;
    ensure_schema(&mut conn).await?;

    sqlx::raw_sql(
        "CALL axioma.install_paired_force_rls('public', 'doc_header', 'org_id', NULL, NULL, false, false, false);
         CALL axioma.install_paired_force_rls('public', 'ext_identity_link', 'org_id', NULL, NULL, false, false, false);
         GRANT SELECT ON public.core_organization TO aifina_runtime;",
    )
    .execute(&mut *conn)
    .await?;

    for (idx, org) in orgs.iter().enumerate() {
        sqlx::query(
            "INSERT INTO public.core_organization(id, status) VALUES ($1, 'ACTIVE') ON CONFLICT DO NOTHING",
        )
        .bind(*org)
        .execute(&mut *conn)
        .await?;

        let deal_link_id = format!("ext_01J000000000000000000000{:02}", idx + 1);
        let internal_deal = format!("dlk_01J000000000000000000000{:02}", idx + 1);
        sqlx::query(
            "INSERT INTO public.ext_identity_link (
                org_id, id, external_system, entity_kind, external_id,
                external_bigint_id, internal_id, valid_from, valid_to, created_at
            ) VALUES ($1, $2, 'EXT_DEALS', 'deal', $3, NULL, $4, 1000, NULL, 1000)
            ON CONFLICT DO NOTHING",
        )
        .bind(*org)
        .bind(&deal_link_id)
        .bind(DEAL_UUID)
        .bind(&internal_deal)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// Returns `(basis_count, draft_count, deal_doc_link_count, receipt_count, outbox_count)`
/// observed under non-superuser `aifina_runtime` scoped to `org_id`.
async fn count_effects(
    pool: &PgPool,
    org_id: &'static str,
) -> TestResult<(i64, i64, i64, i64, i64)> {
    let mut tx = pool.begin().await?;
    setup_runtime_fn(org_id, 7)(&mut tx).await?;
    let basis: i64 = sqlx::query_scalar("SELECT count(*) FROM public.ext_sibling_draft_basis")
        .fetch_one(&mut *tx)
        .await?;
    let drafts: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.doc_header WHERE doc_type = 'commercial_invoice_draft'",
    )
    .fetch_one(&mut *tx)
    .await?;
    let links: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.ext_identity_link WHERE entity_kind = 'deal_document'",
    )
    .fetch_one(&mut *tx)
    .await?;
    let receipts: i64 = sqlx::query_scalar("SELECT count(*) FROM public.cmd_receipt")
        .fetch_one(&mut *tx)
        .await?;
    let outbox: i64 = sqlx::query_scalar("SELECT count(*) FROM public.sys_outbox")
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok((basis, drafts, links, receipts, outbox))
}

#[tokio::test]
async fn pg19_c48b_atomic_draft_z288_z290_z291_revocations_and_rollback() -> TestResult {
    let Ok(url) = std::env::var("AIFINA_C48B_PG_URL") else {
        return Err("AIFINA_C48B_PG_URL must point to PostgreSQL 19".into());
    };
    let pool = PgPoolOptions::new()
        .max_connections(6)
        .connect(&url)
        .await?;

    const ORG_Z288_CMD: &str = "org_01J00000000000000000000011";
    const ORG_Z288_REV: &str = "org_01J00000000000000000000012";
    const ORG_Z288_EVT: &str = "org_01J00000000000000000000013";
    const ORG_Z288_NODEL: &str = "org_01J00000000000000000000014";
    const ORG_Z290: &str = "org_01J00000000000000000000015";
    const ORG_REVOC: &str = "org_01J00000000000000000000016";
    const ORG_Z291: &str = "org_01J00000000000000000000017";

    bootstrap_pg19(
        &pool,
        &[
            ORG_Z288_CMD,
            ORG_Z288_REV,
            ORG_Z288_EVT,
            ORG_Z288_NODEL,
            ORG_Z290,
            ORG_REVOC,
            ORG_Z291,
        ],
    )
    .await?;

    let basis_x_p3 = "0b5712fdc1c0b22dd780aeeb97c79e79029aa00c0cc3abdae655666d18878764";
    let basis_y_p4 = "9999999999999999999999999999999999999999999999999999999999999999";
    let k4 = "1857c4c8f4e30617dd393e9a564e25849fef61d7284134dd7bc6dab9346a66cb";
    let op_1 = "01940000-0000-7000-8000-000000000030";
    let op_2 = "01940000-0000-7000-8000-000000000031";

    // =========================================================================
    // 1. Z288: Two entry points (Command vs Event) in BOTH orders + no delegation
    //    + two-replica replay after commit with new eventId and fresh jti.
    // =========================================================================
    {
        let human_ctx = make_ctx(ORG_Z288_CMD, ActorKind::Human, 7)?;
        let inp_cmd = make_input(
            ORG_Z288_CMD,
            basis_x_p3,
            SOURCE_X,
            "P3",
            4,
            k4,
            op_1,
            "doc_01J00000000000000000000101",
            "rcp_01J00000000000000000000101",
            "evt_01J00000000000000000000101",
            24_050,
        )?;
        let cmd_snap = default_snapshot(
            DraftLeaderMode::Command,
            DraftLeaderMode::Command,
            None,
            false,
        );
        let created = commit_sibling_draft_tx(
            &pool,
            &human_ctx,
            &inp_cmd,
            &cmd_snap,
            setup_runtime_fn(ORG_Z288_CMD, 7),
            || Ok(cmd_snap.clone()),
            TxFaultPoint::None,
            NOW_MS,
        )
        .await?;
        let SiblingDraftTxOutcome::Created {
            record: orig_rec,
            receipt_jcs: orig_jcs,
        } = created
        else {
            return Err("expected Created on leader Command".into());
        };
        assert_eq!(orig_rec.status, "DRAFT");
        let parsed_orig: Value = serde_json::from_str(&orig_jcs)?;
        assert_eq!(
            parsed_orig["totalGross"],
            json!({"minor": "34050", "currency": "RUB"})
        );
        assert_eq!(parsed_orig["idempotencyReplayed"], json!(false));
        assert_eq!(count_effects(&pool, ORG_Z288_CMD).await?, (1, 1, 1, 1, 1));

        // Non-leader Event entry in Command mode is rejected with 409, zero extra effects.
        let evt_snap = default_snapshot(
            DraftLeaderMode::Command,
            DraftLeaderMode::Event,
            Some("del_01"),
            true,
        );
        let Err(non_leader_err) = commit_sibling_draft_tx(
            &pool,
            &human_ctx,
            &inp_cmd,
            &evt_snap,
            setup_runtime_fn(ORG_Z288_CMD, 7),
            || Ok(evt_snap.clone()),
            TxFaultPoint::None,
            NOW_MS + 1,
        )
        .await
        else {
            return Err("non-leader Event must be rejected".into());
        };
        assert_eq!(non_leader_err.status, 409);
        assert_eq!(non_leader_err.code, "aifina.sibling.non_leader_entry");
        assert_eq!(count_effects(&pool, ORG_Z288_CMD).await?, (1, 1, 1, 1, 1));

        // Two-replica replay AFTER commit (Replica A & Replica B, fresh eventId & fresh correlation/jti).
        let replica_a_ctx = make_ctx(ORG_Z288_CMD, ActorKind::Human, 7)?;
        let replica_b_ctx = make_ctx(ORG_Z288_CMD, ActorKind::Human, 7)?;
        let inp_rep_a = make_input(
            ORG_Z288_CMD,
            basis_x_p3,
            SOURCE_X,
            "P3",
            4,
            k4,
            op_2,
            "doc_01J00000000000000000000198",
            "rcp_01J00000000000000000000198",
            "evt_01J00000000000000000000198",
            24_050,
        )?;
        let inp_rep_b = make_input(
            ORG_Z288_CMD,
            basis_x_p3,
            SOURCE_X,
            "P3",
            4,
            k4,
            "01940000-0000-7000-8000-000000000032",
            "doc_01J00000000000000000000199",
            "rcp_01J00000000000000000000199",
            "evt_01J00000000000000000000199",
            24_050,
        )?;
        let (rep_a, rep_b) = tokio::join!(
            commit_sibling_draft_tx(
                &pool,
                &replica_a_ctx,
                &inp_rep_a,
                &cmd_snap,
                setup_runtime_fn(ORG_Z288_CMD, 7),
                || Ok(cmd_snap.clone()),
                TxFaultPoint::None,
                NOW_MS + 2,
            ),
            commit_sibling_draft_tx(
                &pool,
                &replica_b_ctx,
                &inp_rep_b,
                &cmd_snap,
                setup_runtime_fn(ORG_Z288_CMD, 7),
                || Ok(cmd_snap.clone()),
                TxFaultPoint::None,
                NOW_MS + 3,
            )
        );
        for rep in [rep_a?, rep_b?] {
            let SiblingDraftTxOutcome::Replayed {
                record,
                receipt_jcs,
            } = rep
            else {
                return Err("expected Replayed from both replicas".into());
            };
            assert_eq!(record.document_id, orig_rec.document_id);
            assert_eq!(record.cmd_receipt_id, orig_rec.cmd_receipt_id);
            let val: Value = serde_json::from_str(&receipt_jcs)?;
            assert_eq!(val["idempotencyReplayed"], json!(true));
            assert_eq!(val["invoiceId"], json!(orig_rec.document_id));
            assert_eq!(val["cmdReceiptId"], json!(orig_rec.cmd_receipt_id));
        }
        assert_eq!(count_effects(&pool, ORG_Z288_CMD).await?, (1, 1, 1, 1, 1));
    }

    // Reverse order (Event first -> rejected 409, then Command -> 201 Created).
    {
        let human_ctx = make_ctx(ORG_Z288_REV, ActorKind::Human, 7)?;
        let inp = make_input(
            ORG_Z288_REV,
            basis_x_p3,
            SOURCE_X,
            "P3",
            4,
            k4,
            op_1,
            "doc_01J00000000000000000000201",
            "rcp_01J00000000000000000000201",
            "evt_01J00000000000000000000201",
            24_050,
        )?;
        let evt_first = default_snapshot(
            DraftLeaderMode::Command,
            DraftLeaderMode::Event,
            Some("del_01"),
            true,
        );
        assert_eq!(
            commit_sibling_draft_tx(
                &pool,
                &human_ctx,
                &inp,
                &evt_first,
                setup_runtime_fn(ORG_Z288_REV, 7),
                || Ok(evt_first.clone()),
                TxFaultPoint::None,
                NOW_MS,
            )
            .await
            .expect_err("Event first in Command mode must fail")
            .status,
            409
        );
        assert_eq!(count_effects(&pool, ORG_Z288_REV).await?, (0, 0, 0, 0, 0));

        let cmd_second = default_snapshot(
            DraftLeaderMode::Command,
            DraftLeaderMode::Command,
            None,
            false,
        );
        assert!(matches!(
            commit_sibling_draft_tx(
                &pool,
                &human_ctx,
                &inp,
                &cmd_second,
                setup_runtime_fn(ORG_Z288_REV, 7),
                || Ok(cmd_second.clone()),
                TxFaultPoint::None,
                NOW_MS + 1,
            )
            .await?,
            SiblingDraftTxOutcome::Created { .. }
        ));
        assert_eq!(count_effects(&pool, ORG_Z288_REV).await?, (1, 1, 1, 1, 1));
    }

    // Event leader mode WITH approved delegation -> Event succeeds, Command fails.
    {
        let svc_ctx = make_ctx(ORG_Z288_EVT, ActorKind::Service, 7)?;
        let inp = make_input(
            ORG_Z288_EVT,
            basis_x_p3,
            SOURCE_X,
            "P3",
            4,
            k4,
            op_1,
            "doc_01J00000000000000000000301",
            "rcp_01J00000000000000000000301",
            "evt_01J00000000000000000000301",
            24_050,
        )?;
        let evt_ok = default_snapshot(
            DraftLeaderMode::Event,
            DraftLeaderMode::Event,
            Some("del_approved_01"),
            true,
        );
        assert!(matches!(
            commit_sibling_draft_tx(
                &pool,
                &svc_ctx,
                &inp,
                &evt_ok,
                setup_runtime_fn(ORG_Z288_EVT, 7),
                || Ok(evt_ok.clone()),
                TxFaultPoint::None,
                NOW_MS,
            )
            .await?,
            SiblingDraftTxOutcome::Created { .. }
        ));
        assert_eq!(count_effects(&pool, ORG_Z288_EVT).await?, (1, 1, 1, 1, 1));
    }

    // Event leader mode WITHOUT delegation -> 403, zero effects.
    {
        let svc_ctx = make_ctx(ORG_Z288_NODEL, ActorKind::Service, 7)?;
        let inp = make_input(
            ORG_Z288_NODEL,
            basis_x_p3,
            SOURCE_X,
            "P3",
            4,
            k4,
            op_1,
            "doc_01J00000000000000000000401",
            "rcp_01J00000000000000000000401",
            "evt_01J00000000000000000000401",
            24_050,
        )?;
        let no_del = default_snapshot(DraftLeaderMode::Event, DraftLeaderMode::Event, None, false);
        let err = commit_sibling_draft_tx(
            &pool,
            &svc_ctx,
            &inp,
            &no_del,
            setup_runtime_fn(ORG_Z288_NODEL, 7),
            || Ok(no_del.clone()),
            TxFaultPoint::None,
            NOW_MS,
        )
        .await
        .expect_err("Event without delegation must fail with 403");
        assert_eq!(err.status, 403);
        assert_eq!(count_effects(&pool, ORG_Z288_NODEL).await?, (0, 0, 0, 0, 0));
    }

    // =========================================================================
    // 2. Z290: Interrupt before accept, interrupt between doc creation and
    //    receipt commit (rollback -> zero partial records), then 1 retry after
    //    proving absence & fencing old delivery -> 1 complete set.
    // =========================================================================
    {
        let ctx = make_ctx(ORG_Z290, ActorKind::Human, 7)?;
        let inp = make_input(
            ORG_Z290,
            basis_x_p3,
            SOURCE_X,
            "P3",
            4,
            k4,
            op_1,
            "doc_01J00000000000000000000501",
            "rcp_01J00000000000000000000501",
            "evt_01J00000000000000000000501",
            24_050,
        )?;
        let snap = default_snapshot(
            DraftLeaderMode::Command,
            DraftLeaderMode::Command,
            None,
            false,
        );

        // 2a. Interrupt BEFORE acceptance.
        let err_before = commit_sibling_draft_tx(
            &pool,
            &ctx,
            &inp,
            &snap,
            setup_runtime_fn(ORG_Z290, 7),
            || Ok(snap.clone()),
            TxFaultPoint::BeforeAccept,
            NOW_MS,
        )
        .await
        .expect_err("BeforeAccept fault must fail");
        assert_eq!(err_before.status, 503);
        assert_eq!(count_effects(&pool, ORG_Z290).await?, (0, 0, 0, 0, 0));

        // 2b. Interrupt BETWEEN document creation (B + d + D written) and receipt/outbox commit.
        let err_mid = commit_sibling_draft_tx(
            &pool,
            &ctx,
            &inp,
            &snap,
            setup_runtime_fn(ORG_Z290, 7),
            || Ok(snap.clone()),
            TxFaultPoint::BetweenDocAndReceipt,
            NOW_MS + 1,
        )
        .await
        .expect_err("BetweenDocAndReceipt fault must roll back");
        assert_eq!(err_mid.status, 503);
        assert_eq!(
            count_effects(&pool, ORG_Z290).await?,
            (0, 0, 0, 0, 0),
            "rollback between doc and receipt must leave ZERO partial records"
        );

        // 2c. After proving absence (0 rows) and fencing old delivery (fencing_seq 1 -> 2),
        // one retry with k4 and h4 commits one complete set.
        let mut fenced_retry_snap = snap.clone();
        fenced_retry_snap.delivery_owner_id = "worker-beta".to_owned();
        fenced_retry_snap.live_delivery_owner_id = "worker-beta".to_owned();
        fenced_retry_snap.delivery_fencing_seq = 2;
        fenced_retry_snap.live_delivery_fencing_seq = 2;
        assert!(matches!(
            commit_sibling_draft_tx(
                &pool,
                &ctx,
                &inp,
                &fenced_retry_snap,
                setup_runtime_fn(ORG_Z290, 7),
                || Ok(fenced_retry_snap.clone()),
                TxFaultPoint::None,
                NOW_MS + 2,
            )
            .await?,
            SiblingDraftTxOutcome::Created { .. }
        ));
        assert_eq!(count_effects(&pool, ORG_Z290).await?, (1, 1, 1, 1, 1));
    }

    // =========================================================================
    // 3. Adversarial pre-commit checks: change delivery ownership, revoke
    //    doc.primary.draft, bump policy_epoch (p7->p9), revoke S07 seat lease,
    //    and advance placement_epoch (7->8) AFTER entry BEFORE commit -> 0 rows.
    // =========================================================================
    {
        let ctx = make_ctx(ORG_REVOC, ActorKind::Human, 7)?;
        let inp = make_input(
            ORG_REVOC,
            basis_x_p3,
            SOURCE_X,
            "P3",
            4,
            k4,
            op_1,
            "doc_01J00000000000000000000601",
            "rcp_01J00000000000000000000601",
            "evt_01J00000000000000000000601",
            24_050,
        )?;
        let entry = default_snapshot(
            DraftLeaderMode::Command,
            DraftLeaderMode::Command,
            None,
            false,
        );

        // 3a. Delivery ownership transferred between entry and commit.
        let mut owner_changed = entry.clone();
        owner_changed.live_delivery_owner_id = "worker-beta".to_owned();
        owner_changed.live_delivery_fencing_seq = 2;
        let err_owner = commit_sibling_draft_tx(
            &pool,
            &ctx,
            &inp,
            &entry,
            setup_runtime_fn(ORG_REVOC, 7),
            || Ok(owner_changed),
            TxFaultPoint::None,
            NOW_MS,
        )
        .await
        .expect_err("ownership change before commit must fail");
        assert_eq!(err_owner.status, 409);
        assert_eq!(err_owner.code, "aifina.sibling.delivery_ownership_fenced");
        let hint: Value = serde_json::from_str(err_owner.hint.as_deref().ok_or("hint")?)?;
        assert_eq!(hint["phase"], "pre_commit");
        assert_eq!(hint["versions"]["live_delivery_fencing_seq"], 2);
        assert_eq!(hint["effects"]["drafts_written"], 0);
        assert_eq!(count_effects(&pool, ORG_REVOC).await?, (0, 0, 0, 0, 0));

        // 3b. doc.primary.draft revoked after entry before commit.
        let mut ability_revoked = entry.clone();
        ability_revoked.draft_ability_active = false;
        let err_ability = commit_sibling_draft_tx(
            &pool,
            &ctx,
            &inp,
            &entry,
            setup_runtime_fn(ORG_REVOC, 7),
            || Ok(ability_revoked),
            TxFaultPoint::None,
            NOW_MS + 1,
        )
        .await
        .expect_err("revoked draft ability must roll back");
        assert_eq!(err_ability.status, 403);
        assert_eq!(count_effects(&pool, ORG_REVOC).await?, (0, 0, 0, 0, 0));

        // 3c. Policy epoch bumped (p7 -> p9) after entry before commit.
        let mut policy_bumped = entry.clone();
        policy_bumped.live_policy_epoch = 9;
        let err_policy = commit_sibling_draft_tx(
            &pool,
            &ctx,
            &inp,
            &entry,
            setup_runtime_fn(ORG_REVOC, 7),
            || Ok(policy_bumped),
            TxFaultPoint::None,
            NOW_MS + 2,
        )
        .await
        .expect_err("policy epoch bump before commit must roll back");
        assert_eq!(err_policy.status, 409);
        assert_eq!(err_policy.code, "axioma.auth.policy_epoch_stale");
        assert_eq!(count_effects(&pool, ORG_REVOC).await?, (0, 0, 0, 0, 0));

        // 3d. S07 seat lease revoked after entry before commit.
        let mut seat_revoked = entry.clone();
        seat_revoked.seat_lease_active = false;
        let err_seat = commit_sibling_draft_tx(
            &pool,
            &ctx,
            &inp,
            &entry,
            setup_runtime_fn(ORG_REVOC, 7),
            || Ok(seat_revoked),
            TxFaultPoint::None,
            NOW_MS + 3,
        )
        .await
        .expect_err("seat lease revocation before commit must roll back");
        assert_eq!(err_seat.status, 403);
        assert_eq!(err_seat.code, "SEAT_LEASE_INVALID");
        assert_eq!(count_effects(&pool, ORG_REVOC).await?, (0, 0, 0, 0, 0));

        // 3e. Placement epoch advanced (7 -> 8) after entry before commit.
        let mut placement_moved = entry.clone();
        placement_moved.live_placement_epoch = 8;
        let err_place = commit_sibling_draft_tx(
            &pool,
            &ctx,
            &inp,
            &entry,
            setup_runtime_fn(ORG_REVOC, 7),
            || Ok(placement_moved),
            TxFaultPoint::None,
            NOW_MS + 4,
        )
        .await
        .expect_err("placement move before commit must roll back");
        assert_eq!(err_place.status, 409);
        assert_eq!(err_place.code, "aifina.sys.placement_fenced");
        assert_eq!(count_effects(&pool, ORG_REVOC).await?, (0, 0, 0, 0, 0));
    }

    // =========================================================================
    // 4. Z291 + Проверка возврата: pre-existing a & b untouched, altered body
    //    (34050 -> 33550) gets 409, rev 5 gets 409, distinct Y/P4 succeeds,
    //    and legacy write on claimed basis/attempt is forbidden (409).
    // =========================================================================
    {
        // Seed pre-existing invoices a (300000) and b (250000) in deal D.
        let mut seed_tx = pool.begin().await?;
        setup_runtime_fn(ORG_Z291, 7)(&mut seed_tx).await?;
        for (doc_id, total) in [
            ("doc_01J0000000000000000000000A", 300_000_i64),
            ("doc_01J0000000000000000000000B", 250_000_i64),
        ] {
            sqlx::query(
                "INSERT INTO public.doc_header (
                    org_id, id, doc_type, economic_date, currency, direction_id,
                    created_at, doc_date, status, total_minor, total_tax_minor,
                    origin, ext, draft_revision
                ) VALUES ($1, $2, 'UPD_503', '2026-12-01', 'RUB', $3, 1000, 1000, 'POSTED', $4, 0, 'EXTERNAL', '{}', 1)",
            )
            .bind(ORG_Z291)
            .bind(doc_id)
            .bind(DIR_ID)
            .bind(total)
            .execute(&mut *seed_tx)
            .await?;
        }
        seed_tx.commit().await?;

        let ctx = make_ctx(ORG_Z291, ActorKind::Human, 7)?;
        let snap = default_snapshot(
            DraftLeaderMode::Command,
            DraftLeaderMode::Command,
            None,
            false,
        );
        let inp_p3 = make_input(
            ORG_Z291,
            basis_x_p3,
            SOURCE_X,
            "P3",
            4,
            k4,
            op_1,
            "doc_01J00000000000000000000701",
            "rcp_01J00000000000000000000701",
            "evt_01J00000000000000000000701",
            24_050,
        )?;
        assert!(matches!(
            commit_sibling_draft_tx(
                &pool,
                &ctx,
                &inp_p3,
                &snap,
                setup_runtime_fn(ORG_Z291, 7),
                || Ok(snap.clone()),
                TxFaultPoint::None,
                NOW_MS,
            )
            .await?,
            SiblingDraftTxOutcome::Created { .. }
        ));

        // 4a. Same k4 with altered line 24050 -> 23550 (total 33550) -> 409 conflict, d stays 34050.
        let inp_tampered = make_input(
            ORG_Z291,
            basis_x_p3,
            SOURCE_X,
            "P3",
            4,
            k4,
            op_2,
            "doc_01J00000000000000000000702",
            "rcp_01J00000000000000000000702",
            "evt_01J00000000000000000000702",
            23_550,
        )?;
        let err_body = commit_sibling_draft_tx(
            &pool,
            &ctx,
            &inp_tampered,
            &snap,
            setup_runtime_fn(ORG_Z291, 7),
            || Ok(snap.clone()),
            TxFaultPoint::None,
            NOW_MS + 1,
        )
        .await
        .expect_err("altered body 33550 must return 409");
        assert_eq!(err_body.status, 409);
        assert_eq!(err_body.code, "aifina.sibling.basis_body_conflict");

        // 4b. X/5 for P3 -> 409 conflict preserving rev 4 for author comparison.
        let inp_rev5 = make_input(
            ORG_Z291,
            basis_x_p3,
            SOURCE_X,
            "P3",
            5,
            "3333333333333333333333333333333333333333333333333333333333333333",
            "01940000-0000-7000-8000-000000000033",
            "doc_01J00000000000000000000703",
            "rcp_01J00000000000000000000703",
            "evt_01J00000000000000000000703",
            23_550,
        )?;
        let err_rev5 = commit_sibling_draft_tx(
            &pool,
            &ctx,
            &inp_rev5,
            &snap,
            setup_runtime_fn(ORG_Z291, 7),
            || Ok(snap.clone()),
            TxFaultPoint::None,
            NOW_MS + 2,
        )
        .await
        .expect_err("revision 5 on occupied basis must return 409");
        assert_eq!(err_rev5.status, 409);
        assert_eq!(err_rev5.code, "aifina.sibling.basis_revision_conflict");

        // 4c. Distinct basis Y/P4 succeeds independently in same deal D.
        let inp_p4 = make_input(
            ORG_Z291,
            basis_y_p4,
            SOURCE_Y,
            "P4",
            4,
            "4444444444444444444444444444444444444444444444444444444444444444",
            "01940000-0000-7000-8000-000000000034",
            "doc_01J00000000000000000000704",
            "rcp_01J00000000000000000000704",
            "evt_01J00000000000000000000704",
            24_050,
        )?;
        assert!(matches!(
            commit_sibling_draft_tx(
                &pool,
                &ctx,
                &inp_p4,
                &snap,
                setup_runtime_fn(ORG_Z291, 7),
                || Ok(snap.clone()),
                TxFaultPoint::None,
                NOW_MS + 3,
            )
            .await?,
            SiblingDraftTxOutcome::Created { .. }
        ));
        assert_eq!(count_effects(&pool, ORG_Z291).await?, (2, 2, 2, 2, 2));

        // Verify d stays 34050 and pre-existing a (300000) and b (250000) are untouched.
        let mut verify_tx = pool.begin().await?;
        setup_runtime_fn(ORG_Z291, 7)(&mut verify_tx).await?;
        let d_total: i64 = sqlx::query_scalar(
            "SELECT total_minor FROM public.doc_header WHERE id = 'doc_01J00000000000000000000701'",
        )
        .fetch_one(&mut *verify_tx)
        .await?;
        assert_eq!(d_total, 34_050);
        let a_total: i64 = sqlx::query_scalar(
            "SELECT total_minor FROM public.doc_header WHERE id = 'doc_01J0000000000000000000000A'",
        )
        .fetch_one(&mut *verify_tx)
        .await?;
        let b_total: i64 = sqlx::query_scalar(
            "SELECT total_minor FROM public.doc_header WHERE id = 'doc_01J0000000000000000000000B'",
        )
        .fetch_one(&mut *verify_tx)
        .await?;
        assert_eq!((a_total, b_total), (300_000, 250_000));

        // 4d. Проверка возврата: legacy write on claimed k4 or B is forbidden (409),
        // while accepted basis/draft/receipt remain preserved.
        let err_legacy_k4 = guard_legacy_write(&mut verify_tx, &ctx, k4)
            .await
            .expect_err("legacy write on claimed k4 must be rejected");
        assert_eq!(err_legacy_k4.status, 409);
        assert_eq!(err_legacy_k4.code, "aifina.sibling.legacy_write_forbidden");

        let err_legacy_b = guard_legacy_write_for_basis(&mut verify_tx, ORG_Z291, basis_x_p3)
            .await
            .expect_err("legacy write on claimed B must be rejected");
        assert_eq!(err_legacy_b.status, 409);
        assert_eq!(err_legacy_b.code, "aifina.sibling.legacy_write_forbidden");

        let preserved = find_by_basis(&mut verify_tx, ORG_Z291, basis_x_p3)
            .await?
            .ok_or("accepted basis must stay readable after rollback guard")?;
        assert_eq!(preserved.document_id, "doc_01J00000000000000000000701");
        assert_eq!(preserved.snapshot_revision, 4);

        // 4e. Verify real Dispatch::Deal (`adapters::tax::command`) routes v2 payloads through
        // `dispatch_deal_v2_in_tx` (exact replay returns preserved doc) and rejects legacy v1
        // writes on claimed `k4`.
        let (doc_jcs_p3, h4_p3, _) = snapshot_doc_json(24_050)?;
        let doc_val_p3: Value = serde_json::from_str(&doc_jcs_p3)?;
        let v2_dispatch_payload = json!({
            "schemaVersion": "2.0",
            "basisKeySha256": basis_x_p3,
            "basis": {
                "tenantOrgId": ORG_Z291,
                "externalSystem": "EXT_DEALS",
                "sourceKind": "commerce.invoice",
                "sourceId": SOURCE_X,
                "targetKind": "commercial_invoice_draft",
                "settlementPartId": "P3"
            },
            "attempt": {
                "attemptKey": k4,
                "operationId": op_2,
                "snapshotRevision": 4,
                "bodyDigestSha256": h4_p3
            },
            "admission": snap,
            "document": doc_val_p3
        });
        let dispatched = aifina_store_pg::adapters::tax::command(
            &mut verify_tx,
            &ctx,
            "sibling.deal.create_invoice",
            &v2_dispatch_payload,
            k4,
            NOW_MS + 10,
        )
        .await?;
        let dispatched_val: Value = serde_json::from_str(&dispatched)?;
        assert_eq!(
            dispatched_val["invoiceId"],
            json!("doc_01J00000000000000000000701")
        );
        assert_eq!(dispatched_val["idempotencyReplayed"], json!(true));

        let legacy_payload = json!({
            "dealUuid": DEAL_UUID,
            "document": { "header": { "kind": "UPD_503" } }
        });
        let legacy_dispatch_err = aifina_store_pg::adapters::tax::command(
            &mut verify_tx,
            &ctx,
            "sibling.deal.create_invoice",
            &legacy_payload,
            k4,
            NOW_MS + 11,
        )
        .await
        .expect_err("legacy Dispatch::Deal on claimed k4 must be blocked with 409");
        assert_eq!(legacy_dispatch_err.status, 409);
        assert_eq!(
            legacy_dispatch_err.code,
            "aifina.sibling.legacy_write_forbidden"
        );

        verify_tx.commit().await?;
    }

    Ok(())
}
