//! Round 2 PG E2E regression suite (Part 2: Statutory Periods & Hardware Quorum):
//! - Major 2: Real host hardware probe in `new_production_pg` (unchanged -> VALID; 3/5 drift -> HW_DRIFT)
//! - Major 3: Authoritative `fin_journal_entry` period lookup at HTTP Barrier 7 & direct CommandBus

use std::sync::Arc;

use aifina_api::{ApiConfig, ApiState, build_router};
use aifina_core::{ActorId, ActorKind, CommandReceiptId, SessionId, TenantCtx};
use aifina_licensing::{HwTraitKind, build_hw_binding_from_traits, probe_local_hw_traits};
use aifina_ports::CommandEnvelope;
use hyper::{Method, StatusCode};
use serde_json::json;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use super::fixtures::{
    P26PgHarness, http_call, iso_from_epoch, now_utc_secs, register_test_actors,
};
use super::r2_security_suite::build_custom_axlic;

async fn seed_balanced_journal_entry(
    su: &sqlx::PgPool,
    org_id: &str,
    entry_id: &str,
    line_d_id: &str,
    line_c_id: &str,
    occurred_on: &str,
    posting_period: &str,
) -> Result<(), String> {
    let mut tx = su.begin().await.map_err(|e| e.to_string())?;
    sqlx::query(
        "SELECT set_config('axioma.org_id', $1, true), set_config('axioma.placement_epoch', '1', true)",
    )
    .bind(org_id)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.fin_account (id, org_id, created_at, code, kind, currency, opened_on) VALUES
         ('acc_01J00000000000000000000026', $1, 1000, '26', 'active', 'RUB', '2026-01-01'),
         ('acc_01J00000000000000000000051', $1, 1000, '51', 'active', 'RUB', '2026-01-01')
         ON CONFLICT DO NOTHING",
    )
    .bind(org_id)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.fin_account_version
         (id, org_id, created_at, account_id, code, account_class, account_kind, is_postable, name_i18n, parent_path, valid_from, recorded_at) VALUES
         ('acv_01J00000000000000000000026', $1, 1000, 'acc_01J00000000000000000000026', '26', 'balance', 'active', TRUE, '{\"en\":\"26\"}', '/', '2026-01-01', 1000),
         ('acv_01J00000000000000000000051', $1, 1000, 'acc_01J00000000000000000000051', '51', 'balance', 'active', TRUE, '{\"en\":\"51\"}', '/', '2026-01-01', 1000)
         ON CONFLICT DO NOTHING",
    )
    .bind(org_id)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.fin_journal_entry
         (id, org_id, created_at, seal_entry_id, book_code, occurred_on, posting_period, posted_at, description, entry_kind, is_red_storno, posted_by, functional_currency)
         VALUES ($1, $2, 1000, $1, 'RSBU', $3, $4, 1000, 'R2 Period Test', 'regular', FALSE, 'usr_01J00000000000000000000712', 'RUB')",
    )
    .bind(entry_id)
    .bind(org_id)
    .bind(occurred_on)
    .bind(posting_period)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.fin_journal_line
         (id, org_id, created_at, entry_id, book_code, line_no, side, account_version_id, amount_minor, currency, base_amount_minor, qty_micro, is_red_storno, is_sensitive_entry)
         VALUES
         ($1, $2, 1000, $3, 'RSBU', 1, 'debit',  'acv_01J00000000000000000000026', 10000, 'RUB', 10000, 0, FALSE, FALSE),
         ($4, $2, 1000, $3, 'RSBU', 2, 'credit', 'acv_01J00000000000000000000051', 10000, 'RUB', 10000, 0, FALSE, FALSE)",
    )
    .bind(line_d_id)
    .bind(org_id)
    .bind(entry_id)
    .bind(line_c_id)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.fin_entry_seal (org_id, entry_id, sealed_at, sealed_by)
         VALUES ($1, $2, 1000, 'usr_01J00000000000000000000712')",
    )
    .bind(org_id)
    .bind(entry_id)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;
    tx.commit().await.map_err(|e| e.to_string())?;
    Ok(())
}

#[tokio::test]
async fn r2_majors_2_3_authoritative_period_and_production_hw_quorum() -> Result<(), String> {
    let h = P26PgHarness::start("aifina_p26_r2_hw").await?;
    let (state, addr) = h.boot_server().await?;
    let now_s = now_utc_secs();

    // Major 3: Authoritative `fin_journal_entry` period resolution in `LEGACY_STATUTORY_COMPLETION`!
    // Activate seq=1 (expired past 14d grace, `paidThroughPeriod = "2026-10"`, ZERO open close_run).
    let env_legacy = build_custom_axlic(
        h.ten_id.as_str(),
        1,
        10,
        Some(&iso_from_epoch(now_s - 86_400 * 30)),
        Some("2026-10"),
        &["app:accounting"],
        None,
    )?;
    let (st_act, _, raw_act, _) = http_call(
        addr,
        Method::POST,
        "/api/v1/org/entitlements/activate-axlic",
        &[
            ("authorization", "Bearer tok_admin"),
            ("x-human-actor-proof", "proof_hum_p26"),
            ("idempotency-key", "idem_r2_legacy_seq1_0001"),
        ],
        Some(json!({ "envelope": env_legacy })),
    )
    .await?;
    assert_eq!(st_act, StatusCode::OK, "activate legacy seq 1: {raw_act}");

    let ent_paid = "jrn_01J00000000000000000000801";
    let ent_unpaid = "jrn_01J00000000000000000000802";
    seed_balanced_journal_entry(
        &h.su,
        h.org_1.as_str(),
        ent_paid,
        "jln_01J00000000000000000000801",
        "jln_01J00000000000000000000802",
        "2026-10-15",
        "2026-10",
    )
    .await?;
    seed_balanced_journal_entry(
        &h.su,
        h.org_1.as_str(),
        ent_unpaid,
        "jln_01J00000000000000000000803",
        "jln_01J00000000000000000000804",
        "2026-12-01",
        "2026-12",
    )
    .await?;

    // HTTP Barrier 7: Paid-period red-storno succeeds 201 WITHOUT open close_run or payload period hint!
    let (st_paid_http, _, raw_paid_http, _) = http_call(
        addr,
        Method::POST,
        &format!("/api/v1/ledger/entries/{ent_paid}/red-storno"),
        &[
            ("authorization", "Bearer tok_owner"),
            ("idempotency-key", "idem_r2_paid_storno_http"),
        ],
        Some(json!({ "reason": "paid period correction" })),
    )
    .await?;
    assert_eq!(
        st_paid_http,
        StatusCode::CREATED,
        "paid-period HTTP red-storno must succeed in legacy mode: {raw_paid_http}"
    );

    // HTTP Barrier 7: Unpaid-period red-storno MUST fail 402 even with spoofed `periodYm: "2026-01"`!
    let (st_unpaid_http, _, raw_unpaid_http, _) = http_call(
        addr,
        Method::POST,
        &format!("/api/v1/ledger/entries/{ent_unpaid}/red-storno"),
        &[
            ("authorization", "Bearer tok_owner"),
            ("idempotency-key", "idem_r2_unpaid_storno_ht"),
        ],
        Some(json!({ "periodYm": "2026-01", "reason": "spoofed period hint" })),
    )
    .await?;
    assert_eq!(
        st_unpaid_http,
        StatusCode::PAYMENT_REQUIRED,
        "unpaid-period HTTP red-storno must fail 402: {raw_unpaid_http}"
    );

    // Direct CommandBus: paid entry succeeds; unpaid entry with spoofed `periodYm` fails 402;
    // payload-only spoofed `periodYm` without authoritative DB record fails 402!
    let owner_ctx = TenantCtx {
        tenant_id: h.ten_id.clone(),
        org_id: h.org_1.clone(),
        actor_id: ActorId::parse("usr_01J00000000000000000000712").map_err(|e| e.to_string())?,
        actor_kind: ActorKind::Human,
        session_id: SessionId::parse("ses_01J00000000000000000000712")
            .map_err(|e| e.to_string())?,
        active_role_id: "builtin.chief_accountant".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: false,
    };
    state
        .command_bus
        .dispatch(
            &owner_ctx,
            CommandEnvelope {
                command_key: "ledger.red_storno".to_owned(),
                idempotency_key: "idem_r2_direct_paid_0001".to_owned(),
                payload: json!({ "entryId": ent_paid }),
            },
        )
        .await
        .map_err(|e| format!("direct paid red-storno must succeed: {e}"))?;

    let err_spoof = state
        .command_bus
        .dispatch(
            &owner_ctx,
            CommandEnvelope {
                command_key: "ledger.red_storno".to_owned(),
                idempotency_key: "idem_r2_direct_spoof_001".to_owned(),
                payload: json!({ "entryId": ent_unpaid, "periodYm": "2026-01" }),
            },
        )
        .await
        .err()
        .ok_or_else(|| "direct unpaid red-storno with spoofed periodYm must fail 402".to_owned())?;
    assert_eq!(err_spoof.status, 402);

    let err_hint_only = state
        .command_bus
        .dispatch(
            &owner_ctx,
            CommandEnvelope {
                command_key: "ledger.red_storno".to_owned(),
                idempotency_key: "idem_r2_direct_hint_0001".to_owned(),
                payload: json!({ "periodYm": "2026-01" }),
            },
        )
        .await
        .err()
        .ok_or_else(|| "payload-only periodYm hint without DB record must fail 402".to_owned())?;
    assert_eq!(err_hint_only.status, 402);

    // Major 2: Production PG hardware probe (`local_hw_traits: None` -> real host probe) satisfies
    // 3-of-5 quorum on unchanged hardware AND triggers HW_DRIFT when 3 of 5 traits change!
    let probed = probe_local_hw_traits();
    if probed.len() == 5 {
        let memo = json!({
            "description": "Hardware quorum write",
            "debitAccount": "51",
            "creditAccount": "62",
            "amount": { "minor": "1000", "currency": "RUB" }
        });
        let inst_id = "inst_01J00000000000000000000801";
        let binding = build_hw_binding_from_traits("00112233445566778899aabbccddeeff", &probed)
            .map_err(|e| e.to_string())?;
        let env_hw = build_custom_axlic(
            h.ten_id.as_str(),
            2,
            11,
            None,
            Some("2028-12"),
            &["app:accounting"],
            Some((
                inst_id,
                serde_json::to_value(binding).map_err(|e| e.to_string())?,
            )),
        )?;
        let (st_hw_act, _, raw_hw_act, j_hw_act) = http_call(
            addr,
            Method::POST,
            "/api/v1/org/entitlements/activate-axlic",
            &[
                ("authorization", "Bearer tok_admin"),
                ("x-human-actor-proof", "proof_hum_p26"),
                ("idempotency-key", "idem_r2_hw_onprem_act_01"),
            ],
            Some(json!({ "envelope": env_hw })),
        )
        .await?;
        assert_eq!(
            st_hw_act,
            StatusCode::OK,
            "hw-bound activate failed: {raw_hw_act}"
        );
        assert_eq!(j_hw_act["entitlement"]["planeAState"], "VALID");

        let (st_hw_wr, _, raw_hw_wr, _) = http_call(
            addr,
            Method::POST,
            "/api/v1/ledger/manual-operations",
            &[
                ("authorization", "Bearer tok_owner"),
                ("idempotency-key", "idem_r2_hw_unchanged_wr1"),
            ],
            Some(memo.clone()),
        )
        .await?;
        assert_eq!(
            st_hw_wr,
            StatusCode::CREATED,
            "unchanged hardware must allow writes without HW_DRIFT: {raw_hw_wr}"
        );

        // Boot a drifted production server where 3 of 5 traits changed -> HW_DRIFT (402)!
        let mut drifted = probed.clone();
        drifted.insert(HwTraitKind::OsMachineId, "drifted-machine-1".to_owned());
        drifted.insert(HwTraitKind::BootVolumeUuid, "drifted-boot-2".to_owned());
        drifted.insert(HwTraitKind::PrimaryNicPcie, "drifted-nic-3".to_owned());
        let mut drift_cfg = h.pg_config();
        drift_cfg.local_hw_traits = Some(drifted);
        let drift_state = Arc::new(
            ApiState::new_production_pg(ApiConfig::default(), drift_cfg, CancellationToken::new())
                .await
                .map_err(|e| e.to_string())?,
        );
        drift_state.enable_authority_enforcement(false);
        register_test_actors(&drift_state, &h.ten_id, &h.org_1, "")?;
        let drift_app = build_router(Arc::clone(&drift_state));
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| e.to_string())?;
        let drift_addr = listener.local_addr().map_err(|e| e.to_string())?;
        tokio::spawn(async move {
            let _ = axum::serve(listener, drift_app).await;
        });

        let (st_drift_wr, _, raw_drift_wr, _) = http_call(
            drift_addr,
            Method::POST,
            "/api/v1/ledger/manual-operations",
            &[
                ("authorization", "Bearer tok_owner"),
                ("idempotency-key", "idem_r2_hw_drifted_wr_01"),
            ],
            Some(memo),
        )
        .await?;
        assert_eq!(
            st_drift_wr,
            StatusCode::PAYMENT_REQUIRED,
            "3/5 drifted hardware must degrade to HW_DRIFT 402: {raw_drift_wr}"
        );
    }

    Ok(())
}
