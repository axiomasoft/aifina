//! Policy pinning, fiscal tax-state updates, and WORM amendment snapshot linkage.
use crate::{
    domain::{
        journal::invalid,
        periods::statutory_policy::{
            FiscalYearTaxState, PinnedStatutoryPolicy, require_sha256_hex,
        },
    },
    ports::periods::PeriodRoutingRepository,
};
use aifina_core::{BusinessDate, PrefixedUlid, ProblemDetails, canonicalize_jcs_string};
use serde::{Deserialize, Serialize};

/// Command to pin a statutory policy from its inclusive business date.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PinPolicyCommand {
    /// First business date on which the version applies.
    pub valid_from: BusinessDate,
    /// Complete validated policy document.
    pub policy: PinnedStatutoryPolicy,
}

/// Command to persist taxable profit base and payment date in `tax_payer_state`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecordFiscalTaxStateCommand {
    /// Fiscal-year taxable profit base and payment date.
    pub state: FiscalYearTaxState,
}

/// Command to append an immutable snapshot link for a persisted amendment delta.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LinkAmendedSnapshotCommand {
    /// Existing WORM `fin_tax_amended_delta.id`.
    pub amended_delta_id: PrefixedUlid,
    /// Declaration filing unit identifier (`tax_01J...`).
    pub filing_unit_id: PrefixedUlid,
    /// Verified package SHA-256 hex digest.
    pub pack_sha256: String,
    /// Verified rule snapshot SHA-256 hex digest.
    pub rule_snapshot_hash: String,
}

/// Receipt returned by `link_amended_snapshot`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotLinkReceipt {
    /// Generated WORM link identifier.
    pub link_id: PrefixedUlid,
    /// Linked amendment delta identifier.
    pub amended_delta_id: PrefixedUlid,
    /// Linked filing unit identifier.
    pub filing_unit_id: PrefixedUlid,
}

/// Pin organization policy after validating all parameters and digests.
pub async fn pin_policy<R: PeriodRoutingRepository>(
    repo: &mut R,
    cmd: PinPolicyCommand,
    now_ms: i64,
) -> Result<String, ProblemDetails> {
    cmd.policy.validate()?;
    repo.save_statutory_policy(&cmd.policy, cmd.valid_from, now_ms)
        .await?;
    canonicalize_jcs_string(&serde_json::json!({
        "packSha256": cmd.policy.pack_sha256,
        "ruleSnapshotHash": cmd.policy.rule_snapshot_hash,
    }))
    .map_err(invalid)
}

/// Persist fiscal-year taxable profit base and payment date.
pub async fn record_fiscal_tax_state<R: PeriodRoutingRepository>(
    repo: &mut R,
    cmd: RecordFiscalTaxStateCommand,
    now_ms: i64,
) -> Result<String, ProblemDetails> {
    repo.save_fiscal_year_tax_state(&cmd.state, now_ms).await?;
    canonicalize_jcs_string(&cmd.state).map_err(invalid)
}

/// Append a WORM snapshot linkage preserving `fin_tax_amended_delta` immutability.
pub async fn link_amended_snapshot<R: PeriodRoutingRepository>(
    repo: &mut R,
    cmd: LinkAmendedSnapshotCommand,
    now_ms: i64,
) -> Result<SnapshotLinkReceipt, ProblemDetails> {
    require_sha256_hex("packSha256", &cmd.pack_sha256)?;
    require_sha256_hex("ruleSnapshotHash", &cmd.rule_snapshot_hash)?;
    let link_id = PrefixedUlid::generate("tax").map_err(invalid)?;
    repo.link_amended_delta_snapshot(
        &link_id,
        &cmd.amended_delta_id,
        &cmd.filing_unit_id,
        &cmd.pack_sha256,
        &cmd.rule_snapshot_hash,
        now_ms,
    )
    .await?;
    Ok(SnapshotLinkReceipt {
        link_id,
        amended_delta_id: cmd.amended_delta_id,
        filing_unit_id: cmd.filing_unit_id,
    })
}
