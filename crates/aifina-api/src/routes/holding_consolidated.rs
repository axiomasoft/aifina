//! Multi-page, multi-currency consolidation aggregation for `POST /api/v1/reports/holding/consolidated`.
//!
//! Enforces B52a invariants:
//! - Never depends on the first page alone: passes through B51 `read_group_result` envelopes or
//!   iterates `SemanticQuery` cursors across the entire authorized slice.
//! - Never invents `RUB` when rows or pages carry no currency.
//! - Never trusts caller-supplied totals (`mgmtTotal`/`elimTotal`).
//! - Never leaks hidden entities, counts, names, or residuals when scope is restricted.
//! - Rejects incompatible consumers lacking completeness or multi-currency support.

use std::collections::{BTreeMap, BTreeSet};

use aifina_analytics::consolidation_snapshot::{EmptyKind, IncompleteReason};
use aifina_core::{CurrencyCode, Money, ProblemDetails, WireMoney, jcs_sha256_hex};
use aifina_ports::{QueryRequest, SemanticQuery};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::{middleware::PipelineRequestContext, routes::action_results::evaluate_compatibility};

pub(super) const MAX_SCAN_PAGES: usize = 100;
const NEW_SNAPSHOT_HINT: &str =
    "stop reading this stream and request a new snapshot with current authorization";
const MISSING_COMPLETENESS_HINT: &str = "upgrade client to support completeness envelope (contractVersion 1) before reading consolidated totals";
const MULTICURRENCY_HINT: &str = "client does not support multi-currency consolidated envelopes; upgrade or query a single-currency scope";

const MGMT_MINOR_KEYS: &[&str] = &["mgmtNetMinor", "mgmt_net_minor"];
const ELIM_MINOR_KEYS: &[&str] = &["elimNetMinor", "elim_net_minor"];

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ConsolidatedReportRequest {
    pub(super) posting_period: String,
    #[serde(default = "default_grouping")]
    pub(super) grouping: String,
    #[serde(default)]
    pub(super) direction_id: Option<String>,
    #[serde(default)]
    pub(super) direction_ids: Option<Vec<String>>,
    #[serde(default)]
    pub(super) page_size: Option<u32>,
    #[serde(default)]
    pub(super) cursor: Option<String>,
    #[serde(default)]
    pub(super) snapshot_id: Option<String>,
    #[serde(default)]
    pub(super) attempt_key: Option<String>,
    #[serde(default)]
    pub(super) last_confirmed_version: Option<String>,
    #[serde(default)]
    pub(super) client_version: Option<String>,
    #[serde(default)]
    pub(super) supports_completeness: Option<bool>,
    #[serde(default)]
    pub(super) supports_multi_currency: Option<bool>,
    /// Accepted so older clients still deserialize. Never copied into the report.
    #[serde(default)]
    #[expect(
        dead_code,
        reason = "kept so an old consolidated body still parses; books supply the totals"
    )]
    pub(super) mgmt_total: Option<WireMoney>,
    /// Accepted so older clients still deserialize. Never copied into the report.
    #[serde(default)]
    #[expect(
        dead_code,
        reason = "kept so an old consolidated body still parses; books supply the totals"
    )]
    pub(super) elim_total: Option<WireMoney>,
}

fn default_grouping() -> String {
    "ROLLUP".to_owned()
}

pub(super) fn bad_req(e: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.holding.invalid_request", e.to_string()).with_status(422)
}

fn scope_err(code: &str, detail: impl ToString, status: u16) -> ProblemDetails {
    ProblemDetails::from_code(code, detail.to_string())
        .with_status(status)
        .with_hint(NEW_SNAPSHOT_HINT)
}

fn compat_err(code: &str, detail: impl ToString, hint: &str) -> ProblemDetails {
    ProblemDetails::from_code(code, detail.to_string())
        .with_status(426)
        .with_hint(hint)
}

fn check_body_client_compat(
    req: &ConsolidatedReportRequest,
    header_client_ver: Option<&str>,
) -> Result<(), ProblemDetails> {
    if req.supports_completeness == Some(false) {
        return Err(compat_err(
            "aifina.holding.client_missing_completeness",
            "legacy consumer cannot process completeness and scope flags",
            MISSING_COMPLETENESS_HINT,
        ));
    }
    let effective_ver = req
        .client_version
        .as_deref()
        .or(header_client_ver)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(raw_ver) = effective_ver {
        let decision = evaluate_compatibility(raw_ver);
        if !decision.write_allowed {
            let prompt = decision
                .action_prompt
                .unwrap_or("use supported client entry for contract v1");
            return Err(compat_err(
                "aifina.contract.incompatible_version",
                format!(
                    "clientVersion '{raw_ver}' is not permitted for consolidated aggregate reads (mode={})",
                    decision.mode
                ),
                prompt,
            ));
        }
        return Ok(());
    }
    if req.supports_completeness == Some(true) {
        return Ok(());
    }
    Err(compat_err(
        "aifina.holding.client_missing_completeness",
        "consolidated aggregate read requires contract v1 version or supportsCompleteness: true",
        MISSING_COMPLETENESS_HINT,
    ))
}

fn reject_multicurrency_if_unsupported(
    supports_multi_currency: Option<bool>,
    currency_count: usize,
) -> Result<(), ProblemDetails> {
    if supports_multi_currency == Some(false) && currency_count > 1 {
        return Err(compat_err(
            "aifina.holding.multicurrency_unsupported",
            format!("result contains {currency_count} currencies but consumer opted out"),
            MULTICURRENCY_HINT,
        ));
    }
    Ok(())
}

fn canonical_i64(text: &str) -> bool {
    let (neg, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return false;
    }
    if digits == "0" {
        return !neg;
    }
    !digits.starts_with('0')
}

fn currency_of(v: &Value) -> Result<Option<CurrencyCode>, ProblemDetails> {
    let Some(raw) = v
        .get("currency")
        .or_else(|| v.get("functionalCurrency"))
        .or_else(|| v.get("functional_currency"))
    else {
        return Ok(None);
    };
    if raw.is_null() {
        return Ok(None);
    }
    let Some(text) = raw.as_str() else {
        return Err(bad_req("currency must be a string"));
    };
    CurrencyCode::parse(text).map(Some).map_err(bad_req)
}

fn parse_minor(v: &Value) -> Result<(i64, Option<CurrencyCode>), ProblemDetails> {
    let (raw, currency) = if let Some(minor) = v.get("minor") {
        if minor.get("minor").is_some() {
            return Err(bad_req("nested minor"));
        }
        (minor, currency_of(v)?)
    } else {
        (v, None)
    };
    if let Some(amount) = raw.as_i64() {
        return Ok((amount, currency));
    }
    if raw.is_number() {
        return Err(bad_req("minor must be an i64, not a float"));
    }
    let Some(text) = raw.as_str() else {
        return Err(bad_req("minor must be a decimal string or i64"));
    };
    if !canonical_i64(text) {
        return Err(bad_req(format!("non-canonical minor `{text}`")));
    }
    Ok((text.parse::<i64>().map_err(bad_req)?, currency))
}

fn minor_sides(v: &Value) -> (bool, bool) {
    let Some(obj) = v.as_object() else {
        return (false, false);
    };
    (
        MGMT_MINOR_KEYS.iter().any(|key| obj.contains_key(*key)),
        ELIM_MINOR_KEYS.iter().any(|key| obj.contains_key(*key)),
    )
}

fn row_minor(row: &Value, keys: &[&str]) -> Result<(i64, Option<CurrencyCode>), ProblemDetails> {
    let obj = row
        .as_object()
        .ok_or_else(|| bad_req("balance row must be an object"))?;
    let value = keys
        .iter()
        .find_map(|key| obj.get(*key))
        .ok_or_else(|| bad_req("missing minor"))?;
    parse_minor(value)
}

fn to_money(minor: i128, currency: CurrencyCode) -> Result<Money, ProblemDetails> {
    Money::new(i64::try_from(minor).map_err(bad_req)?, currency).map_err(bad_req)
}

fn extract_rows(page: &Value) -> Result<Vec<&Value>, ProblemDetails> {
    let Some(list) = page.as_array().or_else(|| {
        page.get("rows")
            .or_else(|| page.get("balances"))
            .and_then(Value::as_array)
    }) else {
        return match minor_sides(page) {
            (false, false) => Ok(Vec::new()),
            (true, true) => Ok(vec![page]),
            _ => Err(bad_req("consolidated row missing mgmt or elim minor")),
        };
    };
    Ok(list.iter().collect())
}

fn is_subtotal_row(row: &Value) -> bool {
    row.get("level")
        .or_else(|| row.get("detailLevel"))
        .and_then(Value::as_str)
        .is_some_and(|s| s.eq_ignore_ascii_case("subtotal"))
}

fn pair_status_reason(status: Option<&str>) -> Option<IncompleteReason> {
    match status {
        None
        | Some(
            "confirmed"
            | "MATCHED_EXACT"
            | "MATCHED_ASYMMETRIC_NON_RECOVERABLE_TAX"
            | "MATCHED_PARTIAL_TAX_CREDIT",
        ) => None,
        Some("disputed" | "UNRESOLVED_DIFF") => Some(IncompleteReason::EliminationDisputed),
        Some("unconfirmed" | "TIMING_CASH_TRANSIT" | "TIMING_GOODS_TRANSIT") => {
            Some(IncompleteReason::EliminationUnconfirmed)
        }
        Some(_) => Some(IncompleteReason::EliminationBroken),
    }
}

fn agree_opt_ccy(
    slot: &mut Option<CurrencyCode>,
    next: Option<CurrencyCode>,
) -> Result<(), ProblemDetails> {
    match (*slot, next) {
        (_, None) => Ok(()),
        (None, Some(code)) => {
            *slot = Some(code);
            Ok(())
        }
        (Some(left), Some(right)) if left == right => Ok(()),
        (Some(left), Some(right)) => {
            Err(bad_req(format!("currency mismatch `{left}` != `{right}`")))
        }
    }
}

/// Safe rollback helper: closes every grand total while keeping authorized detail rows.
pub(crate) fn close_grand_total_envelope(env: &mut Value) {
    let Some(obj) = env.as_object_mut() else {
        return;
    };
    obj.insert("mgmtTotal".into(), Value::Null);
    obj.insert("elimTotal".into(), Value::Null);
    obj.insert("consolidatedTotal".into(), Value::Null);
    obj.insert("reconciliationDigest".into(), Value::Null);
    if let Some(scope) = obj.get_mut("scope").and_then(Value::as_object_mut) {
        scope.insert("complete".into(), Value::Bool(false));
        scope.insert("reason".into(), json!(IncompleteReason::GrandTotalClosed));
    }
    if let Some(currencies) = obj.get_mut("currencies").and_then(Value::as_object_mut) {
        for ccy_val in currencies.values_mut() {
            if let Some(ccy_obj) = ccy_val.as_object_mut() {
                ccy_obj.insert("complete".into(), Value::Bool(false));
                ccy_obj.insert("preElimTotal".into(), Value::Null);
                ccy_obj.insert("elimTotal".into(), Value::Null);
                ccy_obj.insert("consolidatedTotal".into(), Value::Null);
                ccy_obj.insert(
                    "incompleteReason".into(),
                    json!(IncompleteReason::GrandTotalClosed),
                );
            }
        }
    }
}

fn single_currency_top_totals(
    currencies: &Map<String, Value>,
    overall_complete: bool,
) -> (Value, Value, Value) {
    if !overall_complete || currencies.len() != 1 {
        return (Value::Null, Value::Null, Value::Null);
    }
    let Some(only) = currencies.values().next().and_then(Value::as_object) else {
        return (Value::Null, Value::Null, Value::Null);
    };
    if only.get("complete").and_then(Value::as_bool) != Some(true) {
        return (Value::Null, Value::Null, Value::Null);
    }
    (
        only.get("preElimTotal").cloned().unwrap_or(Value::Null),
        only.get("elimTotal").cloned().unwrap_or(Value::Null),
        only.get("consolidatedTotal")
            .cloned()
            .unwrap_or(Value::Null),
    )
}

fn validate_and_wrap_b51_envelope(
    mut env: Value,
    req: &ConsolidatedReportRequest,
    pctx: &PipelineRequestContext,
    attempt_key: &str,
) -> Result<Value, ProblemDetails> {
    let Some(obj) = env.as_object_mut() else {
        return Err(bad_req("read_group_result envelope must be an object"));
    };
    if let Some(epoch) = obj.get("policyEpoch").and_then(Value::as_u64)
        && epoch != pctx.tenant_ctx.policy_epoch
    {
        return Err(scope_err(
            "ERR_CURSOR_EPOCH_CHANGED",
            format!(
                "snapshot policy epoch {epoch} does not match active epoch {}",
                pctx.tenant_ctx.policy_epoch
            ),
            409,
        ));
    }
    let scope_snapshot = obj
        .get("scope")
        .and_then(|s| s.get("snapshotId"))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    if let (Some(expected), Some(actual)) = (req.snapshot_id.as_deref(), scope_snapshot.as_deref())
        && expected != actual
    {
        return Err(scope_err(
            "ERR_SNAPSHOT_CHANGED",
            format!("requested snapshot `{expected}` != returned `{actual}`"),
            409,
        ));
    }
    if req.cursor.is_some()
        && obj
            .get("scope")
            .and_then(|s| s.get("cursorValid"))
            .and_then(Value::as_bool)
            == Some(false)
    {
        return Err(scope_err(
            "ERR_CURSOR_SCOPE_CHANGED",
            "continuation cursor is invalid for the current snapshot or authorization",
            409,
        ));
    }

    let restricted = obj
        .get("scope")
        .and_then(|s| s.get("restrictedScope"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let reason_present = obj
        .get("scope")
        .and_then(|s| s.get("reason"))
        .is_some_and(|v| !v.is_null());
    let complete = obj
        .get("scope")
        .and_then(|s| s.get("complete"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
        && !restricted
        && !reason_present;

    let currencies = obj
        .get_mut("currencies")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| bad_req("read_group_result missing currencies object"))?;
    reject_multicurrency_if_unsupported(req.supports_multi_currency, currencies.len())?;

    if !complete {
        for ccy_val in currencies.values_mut() {
            if let Some(ccy_obj) = ccy_val.as_object_mut() {
                ccy_obj.insert("complete".into(), Value::Bool(false));
                ccy_obj.insert("preElimTotal".into(), Value::Null);
                ccy_obj.insert("elimTotal".into(), Value::Null);
                ccy_obj.insert("consolidatedTotal".into(), Value::Null);
            }
        }
    }
    let (mgmt_top, elim_top, consol_top) = single_currency_top_totals(currencies, complete);
    if !complete {
        obj.insert("reconciliationDigest".into(), Value::Null);
        obj.insert("hint".into(), json!(NEW_SNAPSHOT_HINT));
    }
    if let Some(scope) = obj.get_mut("scope").and_then(Value::as_object_mut) {
        scope.insert("complete".into(), Value::Bool(complete));
    }
    obj.insert("viewKey".into(), json!("holding.consolidated"));
    obj.insert("postingPeriod".into(), json!(req.posting_period));
    obj.insert("grouping".into(), json!(req.grouping));
    obj.insert("attemptKey".into(), json!(attempt_key));
    if req.last_confirmed_version.is_some() {
        obj.insert(
            "lastConfirmedVersion".into(),
            json!(req.last_confirmed_version),
        );
    }
    obj.insert("mgmtTotal".into(), mgmt_top);
    obj.insert("elimTotal".into(), elim_top);
    obj.insert("consolidatedTotal".into(), consol_top);
    if env.get("unconfirmedRoute").and_then(Value::as_bool) == Some(true) {
        close_grand_total_envelope(&mut env);
    }
    Ok(env)
}

#[derive(Default)]
struct RawAggregation {
    per_currency: BTreeMap<CurrencyCode, (i128, i128)>,
    currency_incomplete: BTreeMap<CurrencyCode, IncompleteReason>,
    seen_pairs: BTreeMap<String, (CurrencyCode, i64)>,
    explained_exclusions: Vec<Value>,
    ignored_subtotal_count: usize,
    deduplicated_pair_count: usize,
    saw_unauthorized: bool,
    global_incomplete: Option<IncompleteReason>,
    page_rows: Vec<Value>,
    total_authorized_rows: usize,
}

impl RawAggregation {
    fn ingest_row(
        &mut self,
        row: &Value,
        page_currency: Option<CurrencyCode>,
        page_limit: usize,
    ) -> Result<(), ProblemDetails> {
        if row.get("authorized").and_then(Value::as_bool) == Some(false) {
            self.saw_unauthorized = true;
            self.global_incomplete
                .get_or_insert(IncompleteReason::PermissionRevoked);
            return Ok(());
        }
        if is_subtotal_row(row) {
            self.ignored_subtotal_count += 1;
            return Ok(());
        }
        if let Some(ex) = row.get("excludedEntity") {
            if !ex.is_null() {
                self.explained_exclusions.push(ex.clone());
            }
            return Ok(());
        }
        let sides = minor_sides(row);
        if sides == (false, false) {
            return Ok(());
        }
        if sides != (true, true) {
            return Err(bad_req("consolidated row missing mgmt or elim minor"));
        }

        let (mgmt_minor, mgmt_ccy) = row_minor(row, MGMT_MINOR_KEYS)?;
        let (elim_minor, elim_ccy) = row_minor(row, ELIM_MINOR_KEYS)?;
        let mut ccy = currency_of(row)?;
        agree_opt_ccy(&mut ccy, mgmt_ccy)?;
        agree_opt_ccy(&mut ccy, elim_ccy)?;
        agree_opt_ccy(&mut ccy, page_currency)?;
        let Some(ccy) = ccy else {
            self.global_incomplete
                .get_or_insert(IncompleteReason::UnknownCurrency);
            return Ok(());
        };

        let mut counted_elim = elim_minor;
        if let Some(pair_status) = row
            .get("pairStatus")
            .or_else(|| row.get("matchStatus"))
            .and_then(Value::as_str)
            && let Some(reason) = pair_status_reason(Some(pair_status))
        {
            self.currency_incomplete.entry(ccy).or_insert(reason);
            self.global_incomplete.get_or_insert(reason);
            counted_elim = 0;
        }
        if let Some(pair_id) = row.get("pairId").and_then(Value::as_str)
            && elim_minor != 0
        {
            match self.seen_pairs.get(pair_id) {
                Some(&(seen_ccy, seen_minor)) if seen_ccy == ccy && seen_minor == elim_minor => {
                    self.deduplicated_pair_count += 1;
                    counted_elim = 0;
                }
                Some(_) => {
                    self.currency_incomplete
                        .entry(ccy)
                        .or_insert(IncompleteReason::EliminationDisputed);
                    self.global_incomplete
                        .get_or_insert(IncompleteReason::EliminationDisputed);
                    counted_elim = 0;
                }
                None => {
                    self.seen_pairs
                        .insert(pair_id.to_owned(), (ccy, elim_minor));
                }
            }
        }

        let bucket = self.per_currency.entry(ccy).or_insert((0, 0));
        bucket.0 = bucket
            .0
            .checked_add(i128::from(mgmt_minor))
            .ok_or_else(|| bad_req("mgmt total overflow"))?;
        bucket.1 = bucket
            .1
            .checked_add(i128::from(counted_elim))
            .ok_or_else(|| bad_req("elim total overflow"))?;

        self.total_authorized_rows += 1;
        if self.page_rows.len() < page_limit {
            self.page_rows.push(row.clone());
        }
        Ok(())
    }
}

pub(super) async fn execute_consolidated(
    semantic_query: &dyn SemanticQuery,
    pctx: &PipelineRequestContext,
    req: ConsolidatedReportRequest,
    header_client_ver: Option<&str>,
) -> Result<Value, ProblemDetails> {
    check_body_client_compat(&req, header_client_ver)?;
    if matches!(req.cursor.as_deref(), Some("")) {
        return Err(scope_err(
            "ERR_CURSOR_EMPTY",
            "continuation cursor must not be empty",
            422,
        ));
    }
    let page_size = req.page_size.unwrap_or(100).clamp(1, 500);
    let attempt_key = req
        .attempt_key
        .clone()
        .or_else(|| {
            pctx.idempotency_claim
                .as_ref()
                .map(|c| c.idempotency_key.clone())
        })
        .unwrap_or_else(|| format!("read_{}", req.posting_period));

    let mut filters = json!({
        "postingPeriod": req.posting_period,
        "grouping": req.grouping,
        "attemptKey": attempt_key,
    });
    if let Some(mut ids) = req.direction_ids.clone() {
        if let Some(single) = req.direction_id.as_ref().filter(|s| !s.trim().is_empty())
            && !ids.iter().any(|x| x == single)
        {
            ids.push(single.clone());
        }
        if !ids.is_empty() {
            filters["directionIds"] = json!(ids);
        }
    } else if let Some(single) = req.direction_id.as_ref().filter(|s| !s.trim().is_empty()) {
        filters["directionIds"] = json!([single]);
    }
    if let Some(snap) = req.snapshot_id.as_deref() {
        filters["snapshotId"] = json!(snap);
    }
    if let Some(ver) = req.last_confirmed_version.as_deref() {
        filters["lastConfirmedVersion"] = json!(ver);
    }

    let first_page = semantic_query
        .execute(
            &pctx.tenant_ctx,
            QueryRequest {
                view_key: "holding.consolidated".into(),
                filters: filters.clone(),
                cursor: req.cursor.clone(),
                limit: page_size,
            },
        )
        .await?;

    if first_page.data.get("envelopeKind").and_then(Value::as_str) == Some("read_group_result") {
        return validate_and_wrap_b51_envelope(first_page.data, &req, pctx, &attempt_key);
    }

    let mut agg = RawAggregation::default();
    if req.cursor.is_some() {
        // Non-B51 fallback reads starting mid-stream omit page 1 and cannot certify completeness.
        agg.global_incomplete
            .get_or_insert(IncompleteReason::IncompleteRead);
    }
    let mut seen_cursors: BTreeSet<String> = BTreeSet::new();
    if let Some(c) = req.cursor.as_ref() {
        seen_cursors.insert(c.clone());
    }
    let mut pinned_snapshot = req.snapshot_id.clone().or_else(|| {
        first_page
            .data
            .get("snapshotId")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
    });
    let mut pinned_epoch = first_page
        .data
        .get("policyEpoch")
        .and_then(Value::as_u64)
        .or(Some(pctx.tenant_ctx.policy_epoch));
    let mut current_page = first_page;
    let mut pages_fetched = 0usize;
    let mut next_cursor_out: Option<String> = None;
    let mut unconfirmed_route = false;

    loop {
        pages_fetched += 1;
        let data = &current_page.data;
        if data.get("unconfirmedRoute").and_then(Value::as_bool) == Some(true) {
            unconfirmed_route = true;
        }
        if let Some(epoch) = data.get("policyEpoch").and_then(Value::as_u64) {
            if epoch != pctx.tenant_ctx.policy_epoch
                || pinned_epoch.is_some_and(|expected| expected != epoch)
            {
                return Err(scope_err(
                    "ERR_CURSOR_EPOCH_CHANGED",
                    "policy epoch changed during consolidated read",
                    409,
                ));
            }
            pinned_epoch = Some(epoch);
        }
        if let Some(snap) = data.get("snapshotId").and_then(Value::as_str) {
            if pinned_snapshot
                .as_deref()
                .is_some_and(|expected| expected != snap)
            {
                return Err(scope_err(
                    "ERR_SNAPSHOT_CHANGED",
                    "snapshot changed mid-read",
                    409,
                ));
            }
            pinned_snapshot = Some(snap.to_owned());
        }
        if data.get("complete").and_then(Value::as_bool) == Some(false)
            || data.get("readComplete").and_then(Value::as_bool) == Some(false)
        {
            agg.global_incomplete
                .get_or_insert(IncompleteReason::IncompleteRead);
        }
        if data.get("restrictedScope").and_then(Value::as_bool) == Some(true)
            || data.get("emptyKind").and_then(Value::as_str) == Some("forbidden")
        {
            agg.saw_unauthorized = true;
            agg.global_incomplete
                .get_or_insert(IncompleteReason::PermissionRevoked);
        }
        if let Some(ex_list) = data.get("explainedExclusions").and_then(Value::as_array) {
            for ex in ex_list {
                agg.explained_exclusions.push(ex.clone());
            }
        }
        let page_ccy = currency_of(data)?;
        let rows = extract_rows(data)?;
        if pages_fetched > 1 && rows.is_empty() {
            agg.global_incomplete
                .get_or_insert(IncompleteReason::IncompleteRead);
        }
        for row in rows {
            agg.ingest_row(row, page_ccy, usize::try_from(page_size).unwrap_or(100))?;
        }

        let Some(next) = current_page.next_cursor else {
            break;
        };
        if next_cursor_out.is_none() {
            next_cursor_out = Some(next.clone());
        }
        if next.is_empty() {
            agg.global_incomplete
                .get_or_insert(IncompleteReason::IncompleteRead);
            break;
        }
        if !seen_cursors.insert(next.clone()) {
            return Err(scope_err(
                "ERR_CURSOR_SCOPE_CHANGED",
                "repeated continuation cursor detected during consolidated read",
                409,
            ));
        }
        if pages_fetched >= MAX_SCAN_PAGES {
            agg.global_incomplete
                .get_or_insert(IncompleteReason::IncompleteRead);
            break;
        }
        current_page = semantic_query
            .execute(
                &pctx.tenant_ctx,
                QueryRequest {
                    view_key: "holding.consolidated".into(),
                    filters: filters.clone(),
                    cursor: Some(next),
                    limit: page_size,
                },
            )
            .await?;
    }

    reject_multicurrency_if_unsupported(req.supports_multi_currency, agg.per_currency.len())?;

    let overall_complete = agg.global_incomplete.is_none() && agg.currency_incomplete.is_empty();
    let empty_kind = if agg.total_authorized_rows > 0 {
        EmptyKind::NotEmpty
    } else if agg.saw_unauthorized {
        EmptyKind::Forbidden
    } else {
        EmptyKind::ConfirmedEmpty
    };
    let mut currencies = Map::new();
    let mut digest_parts: BTreeMap<String, WireMoney> = BTreeMap::new();
    for (ccy, (mgmt_sum, elim_sum)) in agg.per_currency {
        let local_reason = agg
            .currency_incomplete
            .get(&ccy)
            .copied()
            .or(agg.global_incomplete);
        let ccy_complete = local_reason.is_none();
        let (pre_elim, elim, consol) = if ccy_complete {
            let m = to_money(mgmt_sum, ccy)?;
            let e = to_money(elim_sum, ccy)?;
            let c = m.checked_add(e).map_err(bad_req)?;
            digest_parts.insert(ccy.as_str().to_owned(), WireMoney::from(c));
            (Some(m), Some(e), Some(c))
        } else {
            (None, None, None)
        };
        currencies.insert(
            ccy.as_str().to_owned(),
            json!({
                "complete": ccy_complete,
                "preElimTotal": pre_elim.map(WireMoney::from),
                "elimTotal": elim.map(WireMoney::from),
                "consolidatedTotal": consol.map(WireMoney::from),
                "rollupCubeMatched": ccy_complete,
                "incompleteReason": local_reason,
            }),
        );
    }

    let (mgmt_top, elim_top, consol_top) =
        single_currency_top_totals(&currencies, overall_complete);
    let reconciliation_digest = overall_complete
        .then(|| jcs_sha256_hex(&digest_parts).map_err(bad_req))
        .transpose()?;
    let primary_reason = agg
        .global_incomplete
        .or_else(|| agg.currency_incomplete.values().next().copied());

    let mut out = json!({
        "contractVersion": "1",
        "envelopeKind": "read_group_result",
        "viewKey": "holding.consolidated",
        "postingPeriod": req.posting_period,
        "grouping": req.grouping,
        "policyEpoch": pinned_epoch,
        "attemptKey": attempt_key,
        "lastConfirmedVersion": req.last_confirmed_version,
        "scope": {
            "period": req.posting_period,
            "snapshotId": pinned_snapshot,
            "cursor": next_cursor_out,
            "cursorValid": true,
            "complete": overall_complete,
            "restrictedScope": agg.saw_unauthorized,
            "emptyKind": empty_kind,
            "reason": primary_reason,
        },
        "ignoredSubtotalCount": agg.ignored_subtotal_count,
        "deduplicatedPairCount": agg.deduplicated_pair_count,
        "explainedExclusions": agg.explained_exclusions,
        "currencies": currencies,
        "rows": agg.page_rows,
        "mgmtTotal": mgmt_top,
        "elimTotal": elim_top,
        "consolidatedTotal": consol_top,
        "reconciliationDigest": reconciliation_digest,
    });
    if !overall_complete && let Some(obj) = out.as_object_mut() {
        obj.insert("hint".into(), json!(NEW_SNAPSHOT_HINT));
    }
    if unconfirmed_route {
        close_grand_total_envelope(&mut out);
    }
    Ok(out)
}
