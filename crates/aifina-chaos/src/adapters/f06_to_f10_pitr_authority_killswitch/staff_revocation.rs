use super::*;

struct ChaosPartnerRepo;
impl PartnerEpochRepository for ChaosPartnerRepo {
    fn revoke_staff_instant<'a>(
        &'a self,
        firm: &'a str,
        sid: &'a str,
        _: &'a str,
        _: &'a str,
    ) -> BoxFuture<'a, Result<StaffRevocationRecord, PartnerError>> {
        let (f, s) = (firm.to_owned(), sid.to_owned());
        Box::pin(async move {
            Ok(StaffRevocationRecord {
                revocation_id: "prv_01J00000000000000000000008".into(),
                partner_firm_id: f,
                staff_id: s,
                staff_identity_id: "usr_01J00000000000000000000008".into(),
                new_staff_epoch: 2,
                new_assignment_epoch: 2,
                revoked_at_ms: 1_775_000_000_500,
            })
        })
    }
    fn get_live_epochs<'a>(
        &'a self,
        _: &'a str,
        _: &'a str,
        _: &'a str,
    ) -> BoxFuture<'a, Result<Option<LivePartnerEpochs>, PartnerError>> {
        Box::pin(async { Ok(None) })
    }
    fn load_trusted_revision<'a>(
        &'a self,
    ) -> BoxFuture<'a, Result<Vec<TrustedStaffRevision>, PartnerError>> {
        Box::pin(async { Ok(Vec::new()) })
    }
}

pub(super) fn run_f08() -> Result<ChaosScenarioReport, BoxErr> {
    let t0 = Instant::now();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let staff_revoke_ms = rt.block_on(async {
        let cache = Arc::new(PartnerStaffEpochCache::new(500));
        cache.set_subscription_healthy(true);
        let rx = cache.subscribe_revocations();
        let (now_ms, firm, uid) = (
            1_775_000_000_000i64,
            "pfm_01J00000000000000000000008",
            "usr_01J00000000000000000000008",
        );
        let orgs: Vec<String> = (1..=20)
            .map(|i| format!("org_01J000000000000000000000{i:02}"))
            .collect();
        for oid in &orgs {
            cache.record_live_observation(
                &LivePartnerEpochs {
                    partner_firm_id: firm.into(),
                    staff_id: "pst_01J00000000000000000000008".into(),
                    staff_identity_id: uid.into(),
                    org_id: oid.clone(),
                    staff_epoch: 1,
                    firm_status: "ACTIVE".into(),
                    assignment_epoch: 1,
                    staff_status: "ACTIVE".into(),
                    engagement_epoch: 1,
                    grant_status: "ACTIVE".into(),
                    active_lane_role: Some(ConveyorRole::PrimaryDocsOperator),
                    pool_assignment_active: true,
                    pool_assignment_epoch: Some(1),
                    pool_engagement_epoch: Some(1),
                },
                now_ms,
            );
        }
        let revoker = StaffEpochRevoker::new(Arc::new(ChaosPartnerRepo), Arc::clone(&cache));
        let rev_t = Instant::now();
        revoker
            .revoke_instant(
                firm,
                "pst_01J00000000000000000000008",
                "usr_admin",
                "chaos",
                now_ms + 10,
            )
            .await?;
        if !rx.has_changed()? {
            return Err("revocation watch did not fire".into());
        }
        for oid in &orgs {
            let chk = cache.check_cached_fresh(
                firm,
                uid,
                oid,
                1,
                1,
                1,
                Some(ConveyorRole::PrimaryDocsOperator),
                now_ms + 10,
            );
            if !matches!(chk, Some(Err(PartnerError::Revoked(_)))) {
                return Err(format!("org {oid} not revoked").into());
            }
        }
        Ok::<u64, BoxErr>(elapsed_ms(rev_t))
    })?;
    let m = ChaosSloMetrics {
        elapsed_ms: elapsed_ms(t0),
        staff_revoke_ms: Some(staff_revoke_ms),
        ..Default::default()
    };
    Ok(ok_report(
        ChaosScenarioId::F08,
        m,
        format!("staff_epoch + 1 revoked across 20 orgs in {staff_revoke_ms} ms"),
    ))
}
