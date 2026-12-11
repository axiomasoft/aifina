use super::{
    CpPartnerClientGrantRow, CpPartnerEpochs, PgStoreError, PlacementRouter, TenantPodRepo,
};

impl PlacementRouter {
    /// Reads the live `ACTIVE` `aifina_cp.cp_partner_client_grant` row from Control Plane DB.
    pub async fn lookup_active_partner_client_grant(
        &self,
        partner_firm_id: &str,
        org_id: &str,
    ) -> Result<Option<CpPartnerClientGrantRow>, PgStoreError> {
        let Some(cp) = &self.cp_pool else {
            return Ok(None);
        };
        TenantPodRepo::get_active_partner_client_grant(cp, partner_firm_id, org_id).await
    }

    /// Returns `true` iff Control Plane DB has an `ACTIVE` `cp_partner_client_grant` for `org_id`.
    pub async fn has_active_partner_grant_for_org(
        &self,
        org_id: &str,
    ) -> Result<bool, PgStoreError> {
        let Some(cp) = &self.cp_pool else {
            return Ok(false);
        };
        TenantPodRepo::has_active_partner_grant_for_org(cp, org_id).await
    }

    /// Validates a partner session's `(staff_epoch, assignment_epoch, engagement_epoch)` and active
    /// pool/lane assignment against live authoritative Control Plane tables (`M11` instant `< 1s` revocation).
    #[allow(clippy::too_many_arguments)]
    pub async fn validate_partner_session_epochs(
        &self,
        partner_firm_id: &str,
        staff_identity_id: &str,
        org_id: &str,
        session_staff_epoch: i64,
        session_assignment_epoch: i64,
        session_engagement_epoch: i64,
        expected_lane_role: Option<&str>,
    ) -> Result<CpPartnerEpochs, PgStoreError> {
        let Some(cp) = &self.cp_pool else {
            return Err(PgStoreError::PartnerSessionRevoked(
                "Control Plane pool unavailable for partner epoch validation".to_owned(),
            ));
        };
        let Some(live) = TenantPodRepo::get_partner_session_epochs(
            cp,
            partner_firm_id,
            staff_identity_id,
            org_id,
        )
        .await?
        else {
            return Err(PgStoreError::PartnerSessionRevoked(format!(
                "no active partner firm/staff/grant binding for ({partner_firm_id}, {staff_identity_id}, {org_id})"
            )));
        };
        if live.firm_status != "ACTIVE"
            || live.staff_status != "ACTIVE"
            || live.grant_status != "ACTIVE"
        {
            return Err(PgStoreError::PartnerSessionRevoked(format!(
                "partner binding revoked (firm={}, staff={}, grant={})",
                live.firm_status, live.staff_status, live.grant_status
            )));
        }
        if !live.pool_assignment_active {
            return Err(PgStoreError::PartnerSessionRevoked(format!(
                "no active pool assignment for ({partner_firm_id}, {staff_identity_id}, {org_id})"
            )));
        }
        if let Some(expected_lane) = expected_lane_role
            && live.active_lane_role.as_deref() != Some(expected_lane)
        {
            return Err(PgStoreError::InvalidPrologue(format!(
                "active pool lane {:?} does not match expected `{expected_lane}`",
                live.active_lane_role
            )));
        }
        if session_staff_epoch != live.staff_epoch {
            return Err(PgStoreError::PartnerSessionRevoked(format!(
                "stale staff_epoch {session_staff_epoch} != authoritative {}",
                live.staff_epoch
            )));
        }
        if session_assignment_epoch != live.assignment_epoch {
            return Err(PgStoreError::PartnerSessionRevoked(format!(
                "stale assignment_epoch {session_assignment_epoch} != authoritative {}",
                live.assignment_epoch
            )));
        }
        if session_engagement_epoch != live.engagement_epoch {
            return Err(PgStoreError::PartnerSessionRevoked(format!(
                "stale engagement_epoch {session_engagement_epoch} != authoritative {}",
                live.engagement_epoch
            )));
        }
        if let Some(pool_assign_ep) = live.pool_assignment_epoch
            && session_assignment_epoch != pool_assign_ep
        {
            return Err(PgStoreError::PartnerSessionRevoked(format!(
                "stale pool assignment_epoch {session_assignment_epoch} != {pool_assign_ep}"
            )));
        }
        if let Some(pool_eng_ep) = live.pool_engagement_epoch
            && session_engagement_epoch != pool_eng_ep
        {
            return Err(PgStoreError::PartnerSessionRevoked(format!(
                "stale pool engagement_epoch {session_engagement_epoch} != {pool_eng_ep}"
            )));
        }
        Ok(live)
    }
}
