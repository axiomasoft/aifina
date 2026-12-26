//! Daily settlement and general-ledger balance reconciliation.
use aifina_core::{BusinessDate, MoneyError, WireMoney};

/// Independent statement arithmetic and ledger variances.
#[derive(Debug, PartialEq, Eq)]
pub struct DailyBalance {
    /// Computed closing minus bank closing.
    pub movement_variance: WireMoney,
    /// Bank closing minus GL closing.
    pub gl_variance: WireMoney,
}
impl DailyBalance {
    /// Stable reconciliation outcome.
    pub fn status(&self) -> &'static str {
        if self.movement_variance.minor == 0 && self.gl_variance.minor == 0 {
            "RECONCILED"
        } else {
            "GAP_DETECTED"
        }
    }
}

/// Distinguishes missing pairs, incomplete days, continuity gaps, empty days, and variances.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconciliationStatus {
    /// Complete day with zero movement and GL variances and continuous opening balance.
    Reconciled,
    /// Complete zero-turnover day with matching opening, closing, and GL balances.
    ConfirmedEmptyDay,
    /// Bank opening/closing balance pair is absent for this date.
    MissingPair,
    /// Statement day is partial/incomplete and must not be marked closed.
    IncompleteDay,
    /// Adjacent confirmed day closing differs from current day opening.
    ContinuityGap,
    /// Turnover arithmetic differs from bank closing (`movement_variance != 0`).
    MovementGap,
    /// Bank closing differs from mapped GL closing (`gl_variance != 0`).
    GlGap,
    /// Both turnover arithmetic and bank-to-GL balances diverge.
    BothGaps,
    /// Incoming statement source version is older than the last confirmed version.
    StaleReplay,
}

/// Snapshot of the last verified opening/closing balance pair and its source version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConfirmedPairSnapshot {
    /// Date of the verified balance pair.
    pub date: BusinessDate,
    /// Opening balance in account currency minor units.
    pub opening: WireMoney,
    /// Closing balance in account currency minor units.
    pub closing: WireMoney,
    /// Monotonic source version associated with this confirmed pair.
    pub source_version: u64,
}

/// Discrepancy between consecutive business days' closing and opening balances.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdjacentGap {
    /// Earlier date whose closing was recorded.
    pub prev_date: BusinessDate,
    /// Earlier date closing balance.
    pub prev_closing: WireMoney,
    /// Current date whose opening broke continuity.
    pub curr_date: BusinessDate,
    /// Current date opening balance.
    pub curr_opening: WireMoney,
}

/// Full daily reconciliation assessment preserving independent variances and fallback anchors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DailyReconciliationReport {
    /// Evaluated business date.
    pub date: BusinessDate,
    /// Classification distinguishing empty days, missing pairs, gaps, and variance types.
    pub status: ReconciliationStatus,
    /// Stable machine-readable reason code.
    pub reason_code: &'static str,
    /// `opening + inflow - outflow - closing` when a pair is supplied.
    pub movement_variance: Option<WireMoney>,
    /// `closing - gl_closing` when a pair is supplied.
    pub gl_variance: Option<WireMoney>,
    /// `false` whenever evidence is incomplete, missing, gapped, or unreconciled.
    pub confident_forecast_allowed: bool,
    /// Most recent earlier confirmed date visible separately during gaps/missing pairs.
    pub previous_reconciled_date: Option<BusinessDate>,
    /// Last confirmed balance pair retained across failures and rollback checks.
    pub last_confirmed_pair: Option<ConfirmedPairSnapshot>,
    /// Present when consecutive days break `prev_closing == curr_opening`.
    pub continuity_gap: Option<AdjacentGap>,
    /// Latest confirmed source version retained after this evaluation.
    pub last_confirmed_version: u64,
}

impl DailyReconciliationReport {
    /// Rollback posture: withdraw completeness confirmation while keeping the last verified pair.
    #[must_use]
    pub fn without_completeness_confirmation(&self) -> Self {
        Self {
            date: self.date,
            status: ReconciliationStatus::IncompleteDay,
            reason_code: "COMPLETENESS_UNCONFIRMED",
            movement_variance: self.movement_variance,
            gl_variance: self.gl_variance,
            confident_forecast_allowed: false,
            previous_reconciled_date: self.previous_reconciled_date,
            last_confirmed_pair: self.last_confirmed_pair,
            continuity_gap: self.continuity_gap,
            last_confirmed_version: self.last_confirmed_version,
        }
    }
}

/// Inputs for assessing a single account-day against its GL balance and predecessor pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DayAssessmentInput {
    /// Evaluated business date.
    pub date: BusinessDate,
    /// Bank `[opening, closing]` pair, or `None` when evidence is absent.
    pub pair: Option<[WireMoney; 2]>,
    /// Settled incoming credit turnover for `date`.
    pub inflow: WireMoney,
    /// Settled outgoing debit turnover for `date`.
    pub outflow: WireMoney,
    /// Mapped GL closing balance through `date`.
    pub gl_closing: WireMoney,
    /// `true` only when the full day's settled movements are confirmed present.
    pub day_complete: bool,
    /// Most recent previously confirmed balance pair, if any.
    pub previous_confirmed: Option<ConfirmedPairSnapshot>,
    /// Source version of the incoming statement evidence.
    pub source_version: u64,
}

/// Reconciles the bank's daily flow and closing balance against the GL.
pub struct DailyBalanceReconciler;
impl DailyBalanceReconciler {
    /// Compare exact totals in the account currency, preserving both independent gaps.
    pub fn reconcile(
        opening: WireMoney,
        inflow: WireMoney,
        outflow: WireMoney,
        closing: WireMoney,
        gl_closing: WireMoney,
    ) -> Result<DailyBalance, MoneyError> {
        let ccy = opening.currency;
        let inf = inflow.minor_in(ccy)?;
        let out = outflow.minor_in(ccy)?;
        let close = closing.minor_in(ccy)?;
        let gl = gl_closing.minor_in(ccy)?;
        for movement in [inf, out] {
            if movement < 0 {
                return Err(MoneyError::AmountOutOfRange(movement));
            }
        }
        let difference = |n: i128| {
            i64::try_from(n)
                .map(|minor| WireMoney::new(minor, ccy))
                .map_err(|_| MoneyError::Overflow)
        };
        Ok(DailyBalance {
            movement_variance: difference(
                i128::from(opening.minor) + i128::from(inf) - i128::from(out) - i128::from(close),
            )?,
            gl_variance: difference(i128::from(close) - i128::from(gl))?,
        })
    }

    /// Guard against older statement replays overwriting newer confirmed evidence.
    #[must_use]
    pub fn guard_replay_version(
        existing: Option<&ConfirmedPairSnapshot>,
        incoming_version: u64,
    ) -> bool {
        existing.is_none_or(|prev| incoming_version >= prev.source_version)
    }

    /// Classify a business day across missing pairs, incompleteness, continuity, and variances.
    pub fn assess_day(input: DayAssessmentInput) -> Result<DailyReconciliationReport, MoneyError> {
        let previous_reconciled_date = input.previous_confirmed.map(|p| p.date);
        let last_confirmed_version = input.previous_confirmed.map_or(0, |p| p.source_version);
        let is_stale =
            !Self::guard_replay_version(input.previous_confirmed.as_ref(), input.source_version);
        let Some([opening, closing]) = input.pair else {
            return Ok(DailyReconciliationReport {
                date: input.date,
                status: if is_stale {
                    ReconciliationStatus::StaleReplay
                } else {
                    ReconciliationStatus::MissingPair
                },
                reason_code: if is_stale {
                    "STALE_REPLAY_IGNORED"
                } else {
                    "MISSING_BALANCE_PAIR"
                },
                movement_variance: None,
                gl_variance: None,
                confident_forecast_allowed: false,
                previous_reconciled_date,
                last_confirmed_pair: input.previous_confirmed,
                continuity_gap: None,
                last_confirmed_version,
            });
        };
        let balance = Self::reconcile(
            opening,
            input.inflow,
            input.outflow,
            closing,
            input.gl_closing,
        )?;
        if is_stale {
            return Ok(DailyReconciliationReport {
                date: input.date,
                status: ReconciliationStatus::StaleReplay,
                reason_code: "STALE_REPLAY_IGNORED",
                movement_variance: Some(balance.movement_variance),
                gl_variance: Some(balance.gl_variance),
                confident_forecast_allowed: false,
                previous_reconciled_date,
                last_confirmed_pair: input.previous_confirmed,
                continuity_gap: None,
                last_confirmed_version,
            });
        }
        let mut skipped_date = false;
        let continuity_gap = input.previous_confirmed.and_then(|prev| {
            let next_expected = prev.date.checked_add_days(1).ok()?;
            if next_expected < input.date {
                skipped_date = true;
                return Some(AdjacentGap {
                    prev_date: prev.date,
                    prev_closing: prev.closing,
                    curr_date: input.date,
                    curr_opening: opening,
                });
            }
            (next_expected == input.date && prev.closing != opening).then_some(AdjacentGap {
                prev_date: prev.date,
                prev_closing: prev.closing,
                curr_date: input.date,
                curr_opening: opening,
            })
        });
        if !input.day_complete {
            return Ok(DailyReconciliationReport {
                date: input.date,
                status: ReconciliationStatus::IncompleteDay,
                reason_code: "INCOMPLETE_DAY",
                movement_variance: Some(balance.movement_variance),
                gl_variance: Some(balance.gl_variance),
                confident_forecast_allowed: false,
                previous_reconciled_date,
                last_confirmed_pair: input.previous_confirmed,
                continuity_gap,
                last_confirmed_version,
            });
        }
        if continuity_gap.is_some() {
            return Ok(DailyReconciliationReport {
                date: input.date,
                status: ReconciliationStatus::ContinuityGap,
                reason_code: if skipped_date {
                    "DATE_GAP_MISSING_PAIR"
                } else {
                    "ADJACENT_DAY_GAP"
                },
                movement_variance: Some(balance.movement_variance),
                gl_variance: Some(balance.gl_variance),
                confident_forecast_allowed: false,
                previous_reconciled_date,
                last_confirmed_pair: input.previous_confirmed,
                continuity_gap,
                last_confirmed_version,
            });
        }
        let mov_nz = balance.movement_variance.minor != 0;
        let gl_nz = balance.gl_variance.minor != 0;
        let (status, reason_code, confident, confirmed_pair, confirmed_ver) = match (mov_nz, gl_nz)
        {
            (true, true) => (
                ReconciliationStatus::BothGaps,
                "MOVEMENT_AND_GL_GAP",
                false,
                input.previous_confirmed,
                last_confirmed_version,
            ),
            (true, false) => (
                ReconciliationStatus::MovementGap,
                "MOVEMENT_VARIANCE_NONZERO",
                false,
                input.previous_confirmed,
                last_confirmed_version,
            ),
            (false, true) => (
                ReconciliationStatus::GlGap,
                "GL_VARIANCE_NONZERO",
                false,
                input.previous_confirmed,
                last_confirmed_version,
            ),
            (false, false) => {
                let is_empty =
                    input.inflow.minor == 0 && input.outflow.minor == 0 && opening == closing;
                let snap = ConfirmedPairSnapshot {
                    date: input.date,
                    opening,
                    closing,
                    source_version: input.source_version.max(last_confirmed_version),
                };
                (
                    if is_empty {
                        ReconciliationStatus::ConfirmedEmptyDay
                    } else {
                        ReconciliationStatus::Reconciled
                    },
                    if is_empty {
                        "CONFIRMED_EMPTY_DAY"
                    } else {
                        "RECONCILED"
                    },
                    true,
                    Some(snap),
                    snap.source_version,
                )
            }
        };
        Ok(DailyReconciliationReport {
            date: input.date,
            status,
            reason_code,
            movement_variance: Some(balance.movement_variance),
            gl_variance: Some(balance.gl_variance),
            confident_forecast_allowed: confident,
            previous_reconciled_date,
            last_confirmed_pair: confirmed_pair,
            continuity_gap: None,
            last_confirmed_version: confirmed_ver,
        })
    }
}
