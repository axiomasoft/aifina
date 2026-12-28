//! PostgreSQL Control Plane repository for `PartnerRadarRepository` (`0` pod SQL).

use aifina_partners::PartnerError;
use aifina_partners::conveyor::ConveyorRole;
use aifina_partners::radar_projector::{
    OrgRadarSignalV1, PartnerRadarRepository, PartnerRadarRow, PrecloseLight, RADAR_MAX_LIMIT,
    RadarUpsertOutcome,
};
use aifina_ports::BoxFuture;
use sqlx::{PgPool, Row};

/// Real PostgreSQL Control Plane implementation of [`PartnerRadarRepository`].
#[derive(Clone)]
pub struct PgPartnerRadarRepository {
    cp_pool: PgPool,
}

impl PgPartnerRadarRepository {
    /// Creates a new [`PgPartnerRadarRepository`] backed by the Control Plane `PgPool`.
    #[must_use]
    pub fn new(cp_pool: PgPool) -> Self {
        Self { cp_pool }
    }
}

impl PartnerRadarRepository for PgPartnerRadarRepository {
    fn upsert_signal<'a>(
        &'a self,
        signal: &'a OrgRadarSignalV1,
    ) -> BoxFuture<'a, Result<RadarUpsertOutcome, PartnerError>> {
        Box::pin(async move {
            // Only project when an ACTIVE firm/org grant exists, and reject older/duplicate (source_hlc, signal_seq).
            let res = sqlx::query(
                "INSERT INTO aifina_cp.cp_partner_client_radar (
                     partner_firm_id, org_id, org_display_name, tax_regime_code,
                     is_archived, urgency_score, source_hlc, signal_seq,
                     bank_statement_lag_days, ens_free_saldo_minor, unposted_edo_ocr_count,
                     payroll_next_ens_due_on, fns_demand_min_workdays, usn_20m_threshold_bps,
                     month_close_step, preclose_light, mtd_uho_count, updated_at
                 )
                 SELECT $1, $2, $3, $4, FALSE, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, now()
                 WHERE EXISTS (
                     SELECT 1 FROM aifina_cp.cp_partner_client_grant g
                     WHERE g.partner_firm_id = $1 AND g.org_id = $2 AND g.status = 'ACTIVE'
                 )
                 ON CONFLICT (partner_firm_id, org_id) DO UPDATE SET
                     org_display_name        = EXCLUDED.org_display_name,
                     tax_regime_code         = EXCLUDED.tax_regime_code,
                     urgency_score           = EXCLUDED.urgency_score,
                     source_hlc              = EXCLUDED.source_hlc,
                     signal_seq              = EXCLUDED.signal_seq,
                     bank_statement_lag_days = EXCLUDED.bank_statement_lag_days,
                     ens_free_saldo_minor    = EXCLUDED.ens_free_saldo_minor,
                     unposted_edo_ocr_count  = EXCLUDED.unposted_edo_ocr_count,
                     payroll_next_ens_due_on = EXCLUDED.payroll_next_ens_due_on,
                     fns_demand_min_workdays = EXCLUDED.fns_demand_min_workdays,
                     usn_20m_threshold_bps   = EXCLUDED.usn_20m_threshold_bps,
                     month_close_step        = EXCLUDED.month_close_step,
                     preclose_light          = EXCLUDED.preclose_light,
                     mtd_uho_count           = EXCLUDED.mtd_uho_count,
                     updated_at              = now()
                 WHERE (aifina_cp.cp_partner_client_radar.source_hlc, aifina_cp.cp_partner_client_radar.signal_seq)
                     < (EXCLUDED.source_hlc, EXCLUDED.signal_seq)",
            )
            .bind(&signal.partner_firm_id)
            .bind(&signal.org_id)
            .bind(&signal.org_display_name)
            .bind(&signal.tax_regime_code)
            .bind(signal.urgency_score)
            .bind(&signal.source_hlc)
            .bind(signal.signal_seq)
            .bind(signal.bank_statement_lag_days)
            .bind(signal.ens_free_saldo_minor)
            .bind(signal.unposted_edo_ocr_count)
            .bind(signal.payroll_next_ens_due_on.as_deref())
            .bind(signal.authority_demand_min_workdays)
            .bind(signal.turnover_threshold_bps)
            .bind(signal.month_close_step)
            .bind(signal.preclose_light.as_str())
            .bind(signal.mtd_uho_count)
            .execute(&self.cp_pool)
            .await
            .map_err(|e| PartnerError::Backend(format!("radar upsert_signal failed: {e}")))?;

            if res.rows_affected() == 0 {
                Ok(RadarUpsertOutcome::IgnoredStaleOrInactive)
            } else {
                Ok(RadarUpsertOutcome::Applied)
            }
        })
    }

    fn query_board<'a>(
        &'a self,
        partner_firm_id: &'a str,
        staff_identity_id: &'a str,
        lane_filter: Option<ConveyorRole>,
        limit: i64,
    ) -> BoxFuture<'a, Result<Vec<PartnerRadarRow>, PartnerError>> {
        Box::pin(async move {
            let safe_limit = limit.clamp(1, RADAR_MAX_LIMIT);
            let lane_str = lane_filter.map(ConveyorRole::as_str);

            // Single indexed CP query (`cp_partner_radar_board_covering_idx`), 0 pod SQL,
            // scoped to organizations assigned to the staff member in an ACTIVE pool assignment.
            let rows = sqlx::query(
                "WITH active_staff AS (
                     SELECT id
                     FROM aifina_cp.cp_partner_staff
                     WHERE partner_firm_id = $1
                       AND identity_id = $2
                       AND status = 'ACTIVE'
                     LIMIT 1
                 )
                 SELECT r.partner_firm_id, r.org_id, r.org_display_name, r.tax_regime_code,
                        r.urgency_score, r.source_hlc, r.signal_seq,
                        r.bank_statement_lag_days, r.ens_free_saldo_minor,
                        r.unposted_edo_ocr_count, r.payroll_next_ens_due_on,
                        r.fns_demand_min_workdays, r.usn_20m_threshold_bps,
                        r.month_close_step, r.preclose_light, r.mtd_uho_count
                 FROM aifina_cp.cp_partner_client_radar r
                 WHERE r.partner_firm_id = $1
                   AND r.is_archived = FALSE
                   AND EXISTS (
                       SELECT 1
                       FROM aifina_cp.cp_partner_client_grant g
                       WHERE g.partner_firm_id = r.partner_firm_id
                         AND g.org_id = r.org_id
                         AND g.status = 'ACTIVE'
                   )
                   AND EXISTS (
                       SELECT 1
                       FROM active_staff s
                       JOIN aifina_cp.cp_partner_pool_assignment pa
                         ON pa.partner_firm_id = $1
                        AND pa.staff_id = s.id
                        AND pa.client_org_id = r.org_id
                        AND pa.is_active = TRUE
                        AND ($3::TEXT IS NULL OR pa.conveyor_role = $3)
                   )
                 ORDER BY r.urgency_score DESC, r.org_id ASC
                 LIMIT $4",
            )
            .bind(partner_firm_id)
            .bind(staff_identity_id)
            .bind(lane_str)
            .bind(safe_limit)
            .fetch_all(&self.cp_pool)
            .await
            .map_err(|e| PartnerError::Backend(format!("radar query_board failed: {e}")))?;

            rows.into_iter()
                .map(|r| {
                    let light_raw: String = r.get(14usize);
                    Ok(PartnerRadarRow {
                        partner_firm_id: r.get(0usize),
                        org_id: r.get(1usize),
                        org_display_name: r.get(2usize),
                        tax_regime_code: r.get(3usize),
                        urgency_score: r.get(4usize),
                        source_hlc: r.get(5usize),
                        signal_seq: r.get(6usize),
                        bank_statement_lag_days: r.get(7usize),
                        ens_free_saldo_minor: r.get(8usize),
                        unposted_edo_ocr_count: r.get(9usize),
                        payroll_next_ens_due_on: r.get(10usize),
                        authority_demand_min_workdays: r.get(11usize),
                        turnover_threshold_bps: r.get(12usize),
                        month_close_step: r.get(13usize),
                        preclose_light: PrecloseLight::parse(&light_raw)?,
                        mtd_uho_count: r.get(15usize),
                    })
                })
                .collect()
        })
    }
}
