//! Zero-fan-out Partner Client Radar (`radar_projector.rs`).
//!
//! - Tenant pod workers emit compact `org.radar.signal.v1` events (`i64` minor units,
//!   integer `usn_20m_threshold_bps: i32`, `month_close_step: 0..=11`).
//! - Projector idempotently upserts `aifina_cp.cp_partner_client_radar` comparing
//!   `(source_hlc, signal_seq)` and only updating rows with an `ACTIVE` firm/org grant.
//! - `GET /api/v1/partner/radar` reads a single indexed CP table (`p95 < 80ms`, `0` pod SQL),
//!   with hard ceiling `RADAR_MAX_LIMIT = 500` normalized before SQL.

use std::sync::Arc;

use aifina_ports::BoxFuture;
use serde::{Deserialize, Serialize};

use crate::PartnerError;
use crate::conveyor::ConveyorRole;

/// Hard un-overridable ceiling on radar board page size (`limit <= 500`).
pub const RADAR_MAX_LIMIT: i64 = 500;

/// Normalizes any caller-supplied `limit` to `1..=500` strictly before SQL execution.
#[must_use]
pub fn normalize_radar_limit(requested: Option<i64>) -> i64 {
    match requested {
        Some(v) => v.clamp(1, RADAR_MAX_LIMIT),
        None => RADAR_MAX_LIMIT,
    }
}

/// Preclose traffic-light status in `cp_partner_client_radar`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PrecloseLight {
    /// All pre-close checks green.
    #[serde(rename = "GREEN")]
    Green,
    /// Attention needed.
    #[serde(rename = "YELLOW")]
    Yellow,
    /// Blocking issue / deadline critical.
    #[serde(rename = "RED")]
    Red,
}

impl PrecloseLight {
    /// Canonical DB string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Green => "GREEN",
            Self::Yellow => "YELLOW",
            Self::Red => "RED",
        }
    }

    /// Parses DB string into [`PrecloseLight`].
    pub fn parse(raw: &str) -> Result<Self, PartnerError> {
        match raw {
            "GREEN" => Ok(Self::Green),
            "YELLOW" => Ok(Self::Yellow),
            "RED" => Ok(Self::Red),
            other => Err(PartnerError::Backend(format!(
                "invalid preclose_light `{other}`"
            ))),
        }
    }
}

/// Compact `org.radar.signal.v1` event emitted by tenant pod workers (`0` raw PII, `0` floats).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgRadarSignalV1 {
    /// Partner firm ID owning the active grant.
    pub partner_firm_id: String,
    /// Client organization ID (`org_...`).
    pub org_id: String,
    /// Safe display name (`0` raw PII).
    pub org_display_name: String,
    /// Tax regime code (e.g. `USN_20M`, `OSNO`).
    pub tax_regime_code: String,
    /// Monotonic Hybrid Logical Clock string for idempotent ordering.
    pub source_hlc: String,
    /// Monotonic per-org signal sequence number.
    pub signal_seq: i64,
    /// Free ENS `68.90` balance vs reserve by 25th/28th in `i64` minor units (kopecks).
    pub ens_free_saldo_minor: i64,
    /// Minimum remaining workdays on open FNS demands (`6` workday countdown).
    pub fns_demand_min_workdays: Option<i32>,
    /// Bank statement lag in days.
    pub bank_statement_lag_days: i32,
    /// Unposted EDO/OCR primary document count.
    pub unposted_edo_ocr_count: i32,
    /// Next payroll ENS due date (`YYYY-MM-DD`).
    pub payroll_next_ens_due_on: Option<String>,
    /// Accumulated USN income relative to 20,000,000 RUB threshold in integer basis points (`bps`).
    pub usn_20m_threshold_bps: i32,
    /// `MonthCloseDAG` step (`0..=11`).
    pub month_close_step: i32,
    /// Preclose traffic light.
    pub preclose_light: PrecloseLight,
    /// Month-to-date UHO count.
    pub mtd_uho_count: i32,
    /// Computed urgency score for covering-index sorting (`DESC`).
    pub urgency_score: i32,
}

impl OrgRadarSignalV1 {
    /// Validates integer bounds (`month_close_step` in `0..=11`, non-empty IDs/HLC).
    pub fn validate(&self) -> Result<(), PartnerError> {
        if self.partner_firm_id.trim().is_empty()
            || self.org_id.trim().is_empty()
            || self.source_hlc.trim().is_empty()
        {
            return Err(PartnerError::Backend(
                "org.radar.signal.v1 missing partner_firm_id, org_id, or source_hlc".to_owned(),
            ));
        }
        if !(0..=11).contains(&self.month_close_step) {
            return Err(PartnerError::Backend(format!(
                "month_close_step {} out of 0..=11 range",
                self.month_close_step
            )));
        }
        if self.signal_seq < 0 {
            return Err(PartnerError::Backend(
                "signal_seq must be non-negative".to_owned(),
            ));
        }
        Ok(())
    }
}

/// Radar board row projected from `aifina_cp.cp_partner_client_radar`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PartnerRadarRow {
    /// Partner firm ID.
    pub partner_firm_id: String,
    /// Client organization ID.
    pub org_id: String,
    /// Display name.
    pub org_display_name: String,
    /// Tax regime code.
    pub tax_regime_code: String,
    /// Urgency score.
    pub urgency_score: i32,
    /// Last applied HLC.
    pub source_hlc: String,
    /// Last applied signal sequence.
    pub signal_seq: i64,
    /// Bank statement lag days.
    pub bank_statement_lag_days: i32,
    /// Free ENS saldo in minor units (`i64`).
    pub ens_free_saldo_minor: i64,
    /// Unposted EDO/OCR count.
    pub unposted_edo_ocr_count: i32,
    /// Next payroll ENS due date.
    pub payroll_next_ens_due_on: Option<String>,
    /// Minimum FNS demand workdays remaining.
    pub fns_demand_min_workdays: Option<i32>,
    /// USN 20M threshold in integer basis points.
    pub usn_20m_threshold_bps: i32,
    /// `MonthCloseDAG` step (`0..=11`).
    pub month_close_step: i32,
    /// Preclose traffic light.
    pub preclose_light: PrecloseLight,
    /// MTD UHO count.
    pub mtd_uho_count: i32,
}

/// Outcome of idempotent radar signal upsert.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RadarUpsertOutcome {
    /// Row inserted or updated because `(source_hlc, signal_seq)` was newer and grant is `ACTIVE`.
    Applied,
    /// Ignored because duplicate/stale `(source_hlc, signal_seq)` or no active grant.
    IgnoredStaleOrInactive,
}

/// Outbound port for single-table `aifina_cp.cp_partner_client_radar` projection and querying.
pub trait PartnerRadarRepository: Send + Sync {
    /// Idempotently upserts a radar signal ONLY if `(partner_firm_id, org_id)` has an `ACTIVE`
    /// grant and `(source_hlc, signal_seq)` is strictly newer than the stored row.
    fn upsert_signal<'a>(
        &'a self,
        signal: &'a OrgRadarSignalV1,
    ) -> BoxFuture<'a, Result<RadarUpsertOutcome, PartnerError>>;

    /// Queries the partner radar board from `aifina_cp.cp_partner_client_radar` ONLY
    /// (`0` pod SQL), scoped to `partner_firm_id` and `staff_identity_id`'s active pool/lane,
    /// with `limit` already normalized to `1..=500`.
    fn query_board<'a>(
        &'a self,
        partner_firm_id: &'a str,
        staff_identity_id: &'a str,
        lane_filter: Option<ConveyorRole>,
        limit: i64,
    ) -> BoxFuture<'a, Result<Vec<PartnerRadarRow>, PartnerError>>;
}

/// Application projector & board query service (`0` pod fan-out).
pub struct RadarProjector<R: PartnerRadarRepository> {
    repo: Arc<R>,
}

impl<R: PartnerRadarRepository> RadarProjector<R> {
    /// Creates a new radar projector over a real [`PartnerRadarRepository`].
    #[must_use]
    pub fn new(repo: Arc<R>) -> Self {
        Self { repo }
    }

    /// Validates and idempotently projects `org.radar.signal.v1` into `cp_partner_client_radar`.
    pub async fn project_signal(
        &self,
        signal: &OrgRadarSignalV1,
    ) -> Result<RadarUpsertOutcome, PartnerError> {
        signal.validate()?;
        self.repo.upsert_signal(signal).await
    }

    /// Queries the partner radar board with `limit` clamped to `1..=500` BEFORE SQL.
    pub async fn query_board(
        &self,
        partner_firm_id: &str,
        staff_identity_id: &str,
        lane_filter: Option<ConveyorRole>,
        requested_limit: Option<i64>,
    ) -> Result<(i64, Vec<PartnerRadarRow>), PartnerError> {
        let normalized_limit = normalize_radar_limit(requested_limit);
        let rows = self
            .repo
            .query_board(
                partner_firm_id,
                staff_identity_id,
                lane_filter,
                normalized_limit,
            )
            .await?;
        Ok((normalized_limit, rows))
    }
}
