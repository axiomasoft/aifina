//! Seeding & `.axlic` / `Tariffler` helpers for [`PgPartnerCluster`].

use std::collections::BTreeSet;

use aifina_api::ApiState;
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId,
    canonicalize_jcs_string,
};
use aifina_licensing::{
    AxlicIssuerService, FundingMode, PlaneCQuotasV1, TarifflerSnapshotPayloadV1,
};
use aifina_store_pg::PgHandoverTarifflerSnapshotProvider;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64_STD;
use ed25519_dalek::{Signer as _, SigningKey};
use serde_json::json;

use super::cluster::PgPartnerCluster;
use super::{
    TEST_AXLIC_ISSUER_SEED, TEST_AXLIC_KEY_ID, TEST_TARIFFLER_KEY_ID, TEST_TARIFFLER_SEED, now_secs,
};

impl PgPartnerCluster {
    pub(crate) async fn seed_org_on_pod(
        &self,
        pod_id: &str,
        acc_id: &str,
        org_id: &str,
        owner_id: &str,
        egrul_verified: bool,
    ) -> Result<(), String> {
        sqlx::query(
            "INSERT INTO aifina_cp.cp_tenant_account (id, owner_identity_id, display_name, tier_plan) \
             VALUES ($1, $2, $3, 'PRO') ON CONFLICT (id) DO NOTHING",
        )
        .bind(acc_id)
        .bind(owner_id)
        .bind(format!("Account {org_id}"))
        .execute(&self.su_cp)
        .await
        .map_err(|e| e.to_string())?;

        sqlx::query(
            "INSERT INTO aifina_cp.cp_tenant_placement \
             (org_id, tenant_account_id, pod_id, db_name, affinity_bucket, quota_rank, placement_epoch, freeze_state) \
             VALUES ($1, $2, $3, $3, 0, 1, 1, 'ACTIVE') ON CONFLICT (org_id) DO NOTHING",
        )
        .bind(org_id)
        .bind(acc_id)
        .bind(pod_id)
        .execute(&self.su_cp)
        .await
        .map_err(|e| e.to_string())?;

        if egrul_verified {
            sqlx::query(
                "INSERT INTO aifina_cp.cp_org_eio_verification (org_id, identity_id, egrul_verified) \
                 VALUES ($1, $2, TRUE) ON CONFLICT (org_id, identity_id) DO UPDATE SET egrul_verified = TRUE",
            )
            .bind(org_id)
            .bind(owner_id)
            .execute(&self.su_cp)
            .await
            .map_err(|e| e.to_string())?;
        }

        let pod_su = self.pod_su(pod_id);
        sqlx::query(
            "INSERT INTO public.core_organization \
             (id, created_at, name, country_jurisdiction_id, functional_currency, org_kind, tenant_account_id, placement_epoch, write_fence_state, settings) \
             VALUES ($1, 1000, $2, 'RU', 'RUB', 'LEGAL_ENTITY', $3, 1, 'ACTIVE', '{}') ON CONFLICT (id) DO NOTHING",
        )
        .bind(org_id)
        .bind(format!("Org {org_id}"))
        .bind(acc_id)
        .execute(pod_su)
        .await
        .map_err(|e| e.to_string())?;

        sqlx::query(
            "INSERT INTO public.sys_org_local_epoch \
             (org_id, active_epoch, write_fenced, cdc_capture_on, effect_admission_open, updated_at) \
             VALUES ($1, 1, FALSE, FALSE, TRUE, 1000) ON CONFLICT (org_id) DO NOTHING",
        )
        .bind(org_id)
        .execute(pod_su)
        .await
        .map_err(|e| e.to_string())?;

        sqlx::query(
            "INSERT INTO public.sys_runtime_lineage \
             (org_id, origin_lineage_id, lineage_id, db_writer_epoch, last_external_effect_seq, high_water_hlc, fenced_read_only, reconciliation_status, updated_at) \
             VALUES ($1, 'lin_p27', 'lin_p27', 1, 0, 'hlc_1', FALSE, 'CLEAN', 1000) ON CONFLICT (org_id) DO NOTHING",
        )
        .bind(org_id)
        .execute(pod_su)
        .await
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub(crate) async fn seed_partner_firm(
        &self,
        firm_id: &str,
        owner_id: &str,
        slug: &str,
        brand_name: &str,
    ) -> Result<(), String> {
        sqlx::query(
            "INSERT INTO aifina_cp.cp_partner_firm \
             (id, owner_identity_id, slug, brand_name, affinity_bucket, staff_epoch, status) \
             VALUES ($1, $2, $3, $4, 1, 1, 'ACTIVE')",
        )
        .bind(firm_id)
        .bind(owner_id)
        .bind(slug)
        .bind(brand_name)
        .execute(&self.su_cp)
        .await
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub(crate) async fn seed_partner_staff(
        &self,
        staff_id: &str,
        firm_id: &str,
        identity_id: &str,
        conveyor_role: &str,
    ) -> Result<(), String> {
        sqlx::query(
            "INSERT INTO aifina_cp.cp_partner_staff \
             (id, partner_firm_id, identity_id, conveyor_role, assignment_epoch, status) \
             VALUES ($1, $2, $3, $4, 1, 'ACTIVE')",
        )
        .bind(staff_id)
        .bind(firm_id)
        .bind(identity_id)
        .bind(conveyor_role)
        .execute(&self.su_cp)
        .await
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub(crate) async fn seed_client_grant(
        &self,
        grant_id: &str,
        firm_id: &str,
        acc_id: &str,
        org_id: &str,
        mchd_guid: Option<&str>,
    ) -> Result<(), String> {
        sqlx::query(
            "INSERT INTO aifina_cp.cp_partner_client_grant \
             (id, partner_firm_id, tenant_account_id, org_id, workspace_mode, funding_mode, \
              mchd_registry_guid, engagement_epoch, staff_epoch_snapshot, status) \
             VALUES ($1, $2, $3, $4, 'COLLABORATIVE', 'direct', $5, 1, 1, 'ACTIVE')",
        )
        .bind(grant_id)
        .bind(firm_id)
        .bind(acc_id)
        .bind(org_id)
        .bind(mchd_guid)
        .execute(&self.su_cp)
        .await
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub(crate) async fn seed_pool_assignment(
        &self,
        assign_id: &str,
        firm_id: &str,
        staff_id: &str,
        org_id: &str,
        conveyor_role: &str,
    ) -> Result<(), String> {
        sqlx::query(
            "INSERT INTO aifina_cp.cp_partner_pool_assignment \
             (id, partner_firm_id, staff_id, pool_code, client_org_id, conveyor_role, \
              assignment_epoch, engagement_epoch, is_active) \
             VALUES ($1, $2, $3, 'pool_main', $4, $5, 1, 1, TRUE)",
        )
        .bind(assign_id)
        .bind(firm_id)
        .bind(staff_id)
        .bind(org_id)
        .bind(conveyor_role)
        .execute(&self.su_cp)
        .await
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub(crate) async fn activate_direct_license(
        &self,
        state: &ApiState,
        tenant_id: &str,
        acc_id: &str,
        org_id: &str,
        actor_id: &str,
    ) -> Result<(), String> {
        let sk = SigningKey::from_bytes(&TEST_AXLIC_ISSUER_SEED);
        let payload = json!({
            "schema": "axioma.entitlement.envelope.v1",
            "productCode": aifina_licensing::PRODUCT_CODE,
            "envelopeId": format!("env_{}", &acc_id[4..]),
            "envelopeSeq": 1,
            "accountId": acc_id,
            "issuedAt": "2026-01-01T00:00:00Z",
            "planeAInstance": {
                "contour": "smb_team",
                "instanceId": null,
                "leaseMode": "perpetual",
                "expiresAt": null,
                "paidThroughPeriod": null,
                "graceDays": 14,
                "warnBeforeDays": 14,
                "monotonicClockAnchorEpochSec": 1_700_000_000i64,
                "hwBinding": null
            },
            "planeBRegcontent": {
                "channels": ["stable"],
                "updatesUntil": "2029-12-31T23:59:59Z",
                "lawWatchDeltasEnabled": true,
                "tksSubmissionProvider": "astral_oem_primary",
                "tksSubmissionOrgsQuota": 500,
                "stalePackReadWriteAllowed": true
            },
            "planeCTariffler": {
                "assignmentRevisionId": format!("trf_rev_{}", &acc_id[4..]),
                "tarifflerPolicyEpoch": 1,
                "fundingMode": "direct",
                "activeSlots": ["app:accounting", "conf:payroll_zup"],
                "airgapLocalAiEd25519Pub": null,
                "quotas": {
                    "maxActiveOrgs": 500,
                    "maxConcurrentSeats": 50,
                    "maxStorageBytes": "10737418240",
                    "monthlyAiCreditsMinor": "500000"
                }
            }
        });
        let jcs = canonicalize_jcs_string(&payload).map_err(|e| e.to_string())?;
        let sig = B64_STD.encode(sk.sign(jcs.as_bytes()).to_bytes());
        let env_str = canonicalize_jcs_string(&json!({
            "envelopeVersion": 1,
            "keyId": TEST_AXLIC_KEY_ID,
            "payload": payload,
            "signatureEd25519": sig
        }))
        .map_err(|e| e.to_string())?;

        let ctx = TenantCtx {
            tenant_id: TenantId::parse(tenant_id).map_err(|e| e.to_string())?,
            org_id: OrgId::parse(org_id).map_err(|e| e.to_string())?,
            actor_id: ActorId::parse(actor_id).map_err(|e| e.to_string())?,
            actor_kind: ActorKind::Human,
            session_id: SessionId::generate(),
            active_role_id: "builtin.owner".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            correlation_id: CommandReceiptId::generate(),
            visible_direction_ids: "*".to_owned(),
            read_sensitive: true,
            operational_unit_id: None,
            scope_attrs: Default::default(),
        };
        let store = state
            .entitlement_store
            .as_ref()
            .ok_or_else(|| "entitlement_store missing".to_owned())?;
        store
            .activate_axlic_for_ctx(&ctx, &env_str, now_secs())
            .await
            .map_err(|p| format!("activate_axlic: {} ({})", p.code, p.detail))?;
        Ok(())
    }

    pub(crate) async fn seed_handover_tariffler_snapshot(
        &self,
        org_id: &str,
        acc_id: &str,
    ) -> Result<(), String> {
        let trf_sk = SigningKey::from_bytes(&TEST_TARIFFLER_SEED);
        let payload = TarifflerSnapshotPayloadV1 {
            schema: "entitlement.snapshot.v1".to_owned(),
            product_code: None,
            edition: None,
            account_id: acc_id.to_owned(),
            assignment_revision_id: format!("trf_rev_{}", &org_id[4..]),
            policy_epoch: 1,
            funding_mode: FundingMode::Direct,
            active_slots: BTreeSet::from([
                "app:accounting".to_owned(),
                "conf:payroll_zup".to_owned(),
            ]),
            slot_paid_through: None,
            airgap_local_ai_ed25519_pub: None,
            quotas: PlaneCQuotasV1 {
                max_active_orgs: Some(5),
                max_concurrent_seats: Some(10),
                max_active_venues: None,
                max_storage_bytes: "1000000000".to_owned(),
                monthly_ai_credits_minor: "50000".to_owned(),
                extra_quotas: Default::default(),
            },
            scope_key: None,
            scope_attrs: None,
        };
        let signed =
            AxlicIssuerService::sign_tariffler_snapshot(TEST_TARIFFLER_KEY_ID, &trf_sk, payload)
                .map_err(|p| format!("sign snapshot: {} ({})", p.code, p.detail))?;
        PgHandoverTarifflerSnapshotProvider::upsert_snapshot(&self.cp_pool, acc_id, &signed)
            .await
            .map_err(|e| e.to_string())
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn seed_handover_pod_fixtures(
        &self,
        tenant_id: &str,
        org_id: &str,
        doc_id: &str,
        tok_confirm_id: &str,
        agt_grant_id: &str,
        staff_ident: &str,
        grant_id: &str,
    ) -> Result<(), String> {
        let mut seed_tx = self.su_pod1.begin().await.map_err(|e| e.to_string())?;
        sqlx::query(
            "SELECT set_config('axioma.tenant_id', $1, true), \
                    set_config('axioma.org_id', $2, true), \
                    set_config('axioma.placement_epoch', '1', true)",
        )
        .bind(tenant_id)
        .bind(org_id)
        .execute(&mut *seed_tx)
        .await
        .map_err(|e| e.to_string())?;
        sqlx::query(
            "INSERT INTO public.doc_document \
             (id, org_id, created_at, doc_type, doc_number, doc_date, economic_date, status, \
              currency, total_minor, total_tax_minor, origin, ext, posted_at, posted_by) \
             VALUES ($1, $2, 1000, 'UPD', 'UPD-0001', 1000, '2026-11-01', 'POSTED', \
                     'RUB', 120000, 20000, 'MANUAL', '{}', 1000, 'usr_01J00000000000000000000001')",
        )
        .bind(doc_id)
        .bind(org_id)
        .execute(&mut *seed_tx)
        .await
        .map_err(|e| e.to_string())?;

        sqlx::query(
            "INSERT INTO public.partner_confirmation_tokens \
             (token_id, tenant_id, org_id, engagement_epoch, status) \
             VALUES ($1, $2, $3, 1, 'PREPARED')",
        )
        .bind(tok_confirm_id)
        .bind(tenant_id)
        .bind(org_id)
        .execute(&mut *seed_tx)
        .await
        .map_err(|e| e.to_string())?;

        sqlx::query(
            "INSERT INTO public.agt_autonomy_grants \
             (id, tenant_id, org_id, issuer_identity_id, issuer_engagement_id, engagement_epoch, status) \
             VALUES ($1, $2, $3, $4, $5, 1, 'ACTIVE')",
        )
        .bind(agt_grant_id)
        .bind(tenant_id)
        .bind(org_id)
        .bind(staff_ident)
        .bind(grant_id)
        .execute(&mut *seed_tx)
        .await
        .map_err(|e| e.to_string())?;
        seed_tx.commit().await.map_err(|e| e.to_string())?;
        Ok(())
    }
}
