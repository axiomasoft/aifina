//! Transactional `reg_period_pack_pins` loader wired to [`PackPinResolver`].

use aifina_core::{BusinessDate, OrgId, PrefixedUlid, ProblemDetails, TenantCtx};

use super::storage::{amount, field, missing};
use crate::domain::pack_pinning::{
    PackPinRecord, PackPinResolver, PinResolutionError, PinResolutionRequest, ReplayPolicy,
    ResolvedPackPin,
};
use crate::ports::TaxStorePort;

const SELECT_PINS_SQL: &str = "SELECT id, org_id, jurisdiction_code, pack_family, pack_id, \
    pack_semver, pinned_pack_sha256, calc_wasm_sha256, rule_trace_sha256, \
    retroactive_amendment_of, replay_policy, valid_from, valid_to, \
    CAST(recorded_at AS TEXT) AS recorded_at, superseded_by_id, \
    CAST(superseded_at AS TEXT) AS superseded_at \
    FROM reg_period_pack_pins \
    WHERE org_id = $1 AND jurisdiction_code = $2 AND deleted_at IS NULL \
    ORDER BY recorded_at ASC, id ASC";

/// Loads `reg_period_pack_pins` for `(ctx, jurisdiction_code)` and resolves the active or
/// historical pin via [`PackPinResolver`].
pub async fn resolve_period_pack_pin(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    req: &PinResolutionRequest,
) -> Result<ResolvedPackPin, ProblemDetails> {
    if req.tenant_id != ctx.tenant_id {
        return Err(ProblemDetails::from_code(
            "aifina.authz.tenant_mismatch",
            "pack pin request tenant_id does not match authenticated TenantCtx",
        )
        .with_status(403));
    }

    let rows = db
        .rows(
            SELECT_PINS_SQL,
            vec![
                ctx.org_id.as_str().into(),
                req.jurisdiction_code.as_str().into(),
            ],
        )
        .await?;

    let mut pins = Vec::with_capacity(rows.len());
    for row in &rows {
        let parse_opt_ulid = |col: &str| -> Result<Option<PrefixedUlid>, ProblemDetails> {
            match row.get(col).map(String::as_str) {
                None | Some("") => Ok(None),
                Some(raw) => PrefixedUlid::parse(raw).map(Some).map_err(missing),
            }
        };
        let parse_opt_str =
            |col: &str| -> Option<String> { row.get(col).filter(|s| !s.is_empty()).cloned() };
        let valid_to = match parse_opt_str("valid_to") {
            Some(raw) => Some(BusinessDate::parse(&raw).map_err(missing)?),
            None => None,
        };
        let superseded_at_ms = match parse_opt_str("superseded_at") {
            Some(raw) => Some(raw.parse::<i64>().map_err(missing)?),
            None => None,
        };
        pins.push(PackPinRecord {
            id: PrefixedUlid::parse(field(row, "id")?).map_err(missing)?,
            tenant_id: ctx.tenant_id.clone(),
            org_id: OrgId::parse(field(row, "org_id")?).map_err(missing)?,
            jurisdiction_code: field(row, "jurisdiction_code")?.to_owned(),
            pack_family: field(row, "pack_family")?.to_owned(),
            pack_id: field(row, "pack_id")?.to_owned(),
            pack_semver: field(row, "pack_semver")?.to_owned(),
            pinned_pack_sha256: field(row, "pinned_pack_sha256")?.to_owned(),
            calc_wasm_sha256: parse_opt_str("calc_wasm_sha256"),
            rule_trace_sha256: parse_opt_str("rule_trace_sha256"),
            retroactive_amendment_of: parse_opt_ulid("retroactive_amendment_of")?,
            replay_policy: ReplayPolicy::parse_sql(field(row, "replay_policy")?)
                .map_err(PinResolutionError::problem)?,
            valid_from: BusinessDate::parse(field(row, "valid_from")?).map_err(missing)?,
            valid_to,
            recorded_at_ms: amount(row, "recorded_at")?,
            superseded_by_id: parse_opt_ulid("superseded_by_id")?,
            superseded_at_ms,
        });
    }

    PackPinResolver::resolve(&pins, req).map_err(PinResolutionError::problem)
}
