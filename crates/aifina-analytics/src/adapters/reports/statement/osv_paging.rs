//! Cursor-paged `reports.osv` v2 snapshot binding, validation, and checked totals.
use super::super::{Report, backend, invalid, session_key};
use crate::{
    planner::semantic_query_v2::{AccountingLayer, KeysetCursor},
    reports::{Snapshot, trial_balance_osv::OsvRow},
};
use aifina_core::{AccountId, CurrencyCode, DateRange, PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_ledger::domain::coa::BookScope;
use aifina_ports::QueryPage;
use hmac::{Hmac, Mac};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::Sha256;
use std::collections::BTreeMap;

/// Version identifier for cursor-paged `reports.osv` reads bound to one snapshot.
pub(super) const OSV_PAGE_VERSION: &str = "v2";

/// Checked `i128` snapshot accumulator bound to a single currency.
pub(super) struct OsvSums {
    currency: CurrencyCode,
    opening_dr: i128,
    opening_cr: i128,
    turnover_dr: i128,
    turnover_cr: i128,
    closing_dr: i128,
    closing_cr: i128,
}

impl OsvSums {
    pub(super) fn new(currency: CurrencyCode) -> Self {
        Self {
            currency,
            opening_dr: 0,
            opening_cr: 0,
            turnover_dr: 0,
            turnover_cr: 0,
            closing_dr: 0,
            closing_cr: 0,
        }
    }

    pub(super) fn add(
        &mut self,
        currency: CurrencyCode,
        row: &OsvRow,
    ) -> Result<(), ProblemDetails> {
        if currency != self.currency {
            return Err(invalid("OSV row currency does not match snapshot currency"));
        }
        let acc = |target: &mut i128, delta: i64| {
            *target = target
                .checked_add(i128::from(delta))
                .ok_or_else(|| invalid("OSV total overflow"))?;
            Ok::<_, ProblemDetails>(())
        };
        acc(&mut self.opening_dr, row.opening.dr)?;
        acc(&mut self.opening_cr, row.opening.cr)?;
        acc(&mut self.turnover_dr, row.debit)?;
        acc(&mut self.turnover_cr, row.credit)?;
        acc(&mut self.closing_dr, row.closing.dr)?;
        acc(&mut self.closing_cr, row.closing.cr)
    }

    pub(super) fn json(&self) -> Value {
        let c = self.currency.as_str();
        let m = |v: i128| json!({"minor": v.to_string(), "currency": c});
        json!({
            "openingDr": m(self.opening_dr),
            "openingCr": m(self.opening_cr),
            "turnoverDr": m(self.turnover_dr),
            "turnoverCr": m(self.turnover_cr),
            "closingDr": m(self.closing_dr),
            "closingCr": m(self.closing_cr),
        })
    }
}

#[derive(Serialize)]
struct OsvScopePayload<'a> {
    version: &'static str,
    tenant_id: &'a str,
    org_id: &'a str,
    actor_id: &'a str,
    session_id: &'a str,
    active_role_id: &'a str,
    policy_epoch: String,
    staff_epoch: String,
    visible_direction_ids: &'a str,
    read_sensitive: bool,
    operational_unit_id: &'a Option<String>,
    scope_attrs: &'a BTreeMap<String, String>,
    book: &'a str,
    currency: &'a str,
    layer: &'a str,
    period_start: String,
    period_end: String,
    watermark: String,
}

/// Reject unsupported measure channels for cursor-paged `reports.osv` v2 before scanning.
pub(in crate::adapters::reports) fn validate_osv_v2_compile(
    p: &Report,
) -> Result<(), ProblemDetails> {
    if !p.osv_paged() {
        return Ok(());
    }
    if p.measure()? == AccountingLayer::Cur {
        return Err(invalid(
            "pageVersion \"v2\" does not support layer \"CUR\" with mixed transaction currencies; use BU/NU/PR/VR/CHECK",
        ));
    }
    Ok(())
}

/// Compute a session-keyed HMAC binding an OSV v2 cursor to org, authz scope, layer and snapshot.
pub(super) fn osv_scope_tag(
    ctx: &TenantCtx,
    s: &Snapshot,
    period: DateRange,
    currency: CurrencyCode,
    layer: AccountingLayer,
) -> Result<String, ProblemDetails> {
    let key = session_key(ctx)?;
    let mut mac = Hmac::<Sha256>::new_from_slice(&key).map_err(backend)?;
    let payload = aifina_core::canonicalize_jcs_bytes(&OsvScopePayload {
        version: "reports.osv.v2",
        tenant_id: ctx.tenant_id.as_str(),
        org_id: ctx.org_id.as_str(),
        actor_id: ctx.actor_id.as_str(),
        session_id: ctx.session_id.as_str(),
        active_role_id: &ctx.active_role_id,
        policy_epoch: ctx.policy_epoch.to_string(),
        staff_epoch: ctx.staff_epoch.to_string(),
        visible_direction_ids: &ctx.visible_direction_ids,
        read_sensitive: ctx.read_sensitive,
        operational_unit_id: &ctx.operational_unit_id,
        scope_attrs: &ctx.scope_attrs,
        book: s.book.as_str(),
        currency: currency.as_str(),
        layer: layer.as_str(),
        period_start: period.start().to_string(),
        period_end: period.end().to_string(),
        watermark: s.pinned_watermark.to_string(),
    })
    .map_err(backend)?;
    mac.update(&payload);
    let digest = mac.finalize().into_bytes();
    Ok(hex::encode(&digest[..16]))
}

pub(super) struct OsvCursorParams<'a> {
    pub(super) watermark: u64,
    pub(super) window: DateRange,
    pub(super) off_balance: bool,
    pub(super) book: BookScope,
    pub(super) currency: CurrencyCode,
    pub(super) layer: AccountingLayer,
    pub(super) scope_tag: &'a str,
    pub(super) account: &'a AccountId,
}

pub(super) fn osv_cursor(params: OsvCursorParams<'_>) -> Result<KeysetCursor, ProblemDetails> {
    let off = if params.off_balance { "1" } else { "0" };
    let sort_key = format!(
        "{}/{}/{}/{off}/{}/{}/{}/{}/{}",
        params.watermark,
        params.window.start(),
        params.window.end(),
        params.book.as_str(),
        params.currency.as_str(),
        params.layer.as_str(),
        params.scope_tag,
        params.account.as_str(),
    );
    Ok(KeysetCursor {
        sort_key,
        ulid: PrefixedUlid::parse(params.account.as_str()).map_err(invalid)?,
    })
}

/// Fail-fast validation of `reports.osv` v2 cursor before scanning rows or computing totals.
pub(in crate::adapters::reports) fn validate_osv_cursor_if_paged(
    ctx: &TenantCtx,
    p: &Report,
    s: &Snapshot,
) -> Result<(), ProblemDetails> {
    if !p.osv_paged() {
        return Ok(());
    }
    let layer = p.measure()?;
    if layer == AccountingLayer::Cur {
        return Err(invalid(
            "pageVersion \"v2\" does not support layer \"CUR\" with mixed transaction currencies; use BU/NU/PR/VR/CHECK",
        ));
    }
    let Some(after) = &p.after else {
        return Ok(());
    };
    let expected_tag = osv_scope_tag(ctx, s, p.f.period, p.f.currency, layer)?;
    let parts: Vec<&str> = after.sort_key.split('/').collect();
    if parts.len() != 9 {
        return Err(invalid("invalid OSV cursor format"));
    }
    let wm = s.pinned_watermark.to_string();
    let start = p.f.period.start().to_string();
    let end = p.f.period.end().to_string();
    if parts[0] != wm
        || parts[1] != start
        || parts[2] != end
        || !matches!(parts[3], "0" | "1")
        || parts[4] != s.book.as_str()
        || parts[5] != p.f.currency.as_str()
        || parts[6] != layer.as_str()
        || parts[7] != expected_tag
        || parts[8] != after.ulid.as_str()
        || !after.ulid.as_str().starts_with("acc_")
    {
        return Err(invalid("OSV cursor does not match snapshot scope"));
    }
    Ok(())
}

pub(super) fn finalize_osv_page(
    ctx: &TenantCtx,
    p: &Report,
    s: &Snapshot,
    mut keyed_osv: Vec<(KeysetCursor, Value)>,
    on_balance_sums: &OsvSums,
    off_balance_sums: &OsvSums,
    mut data: Value,
) -> Result<QueryPage, ProblemDetails> {
    validate_osv_cursor_if_paged(ctx, p, s)?;
    keyed_osv.sort_by(|a, b| a.0.cmp(&b.0));
    let total_rows = keyed_osv.len();
    let mut remaining: Vec<_> = keyed_osv
        .into_iter()
        .filter(|(cursor, _)| p.after.as_ref().is_none_or(|after| cursor > after))
        .collect();
    let has_more = remaining.len() > p.request.limit as usize;
    remaining.truncate(p.request.limit as usize);
    let next_cursor = remaining
        .last()
        .filter(|_| has_more)
        .map(|(cursor, _)| cursor.token());
    let rows = remaining.into_iter().map(|(_, value)| value).collect();
    data["pageVersion"] = json!(OSV_PAGE_VERSION);
    data["bookCode"] = json!(s.book.as_str());
    data["currency"] = json!(p.f.currency.as_str());
    data["layer"] = json!(p.measure()?.as_str());
    data["period"] = json!(p.f.period);
    data["totalRows"] = json!(total_rows);
    data["totals"] = on_balance_sums.json();
    data["offBalanceTotals"] = off_balance_sums.json();
    data["rows"] = Value::Array(rows);
    Ok(QueryPage { data, next_cursor })
}
