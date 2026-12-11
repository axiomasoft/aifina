//! Pure `#![no_std]` `aifina:localization@2.0.0` `evaluate-batch` contract and dispatcher.

#![forbid(unsafe_code)]

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use sha2::{Digest, Sha256};

use crate::json::{JObj, JVal, as_obj, jcs_obj, opt_str, parse_json, req_str};
use crate::math::PackErr;

/// Single deterministic batch evaluation request (`aifina:localization@2.0.0`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchEvalRequest {
    /// Stable operation or rule-set code inside the localization pack.
    pub operation_code: String,
    /// Effective business date (`YYYY-MM-DD`).
    pub effective_date: String,
    /// Canonical RFC 8785 JCS policy snapshot loaded from signed `.atcp/2.0` data.
    pub policy_snapshot_json: String,
    /// Canonical RFC 8785 JCS batch of domain facts prefetched by the host.
    pub batch_facts_jcs: String,
}

/// Deterministic output record produced for an evaluated item or aggregate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvalOutputItem {
    /// Logical item or rule identifier.
    pub item_key: String,
    /// Canonical RFC 8785 JCS result payload (all money/quantities encoded as decimal strings).
    pub result_jcs: String,
    /// Deterministic rule trace SHA-256 hex digest for audit provenance.
    pub rule_trace_sha256: String,
}

/// Aggregated batch evaluation response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchEvalResponse {
    /// Pack digest/version stamp echoed for provenance verification.
    pub pack_version: String,
    /// Ordered deterministic evaluation outputs.
    pub items: Vec<EvalOutputItem>,
    /// Canonical RFC 8785 JCS summary envelope.
    pub summary_jcs: String,
}

/// Computes lowercase SHA-256 hex digest for deterministic rule trace provenance.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        use core::fmt::Write;
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Builds one [`EvalOutputItem`] with deterministic `rule_trace_sha256` over `(op, date, key, result)`.
#[must_use]
pub fn trace_item(
    op_code: &str,
    effective_date: &str,
    item_key: impl Into<String>,
    result_jcs: String,
) -> EvalOutputItem {
    let key = item_key.into();
    let trace_input = format!("{op_code}|{effective_date}|{key}|{result_jcs}");
    let rule_trace_sha256 = sha256_hex(trace_input.as_bytes());
    EvalOutputItem {
        item_key: key,
        result_jcs,
        rule_trace_sha256,
    }
}

/// Extracts `pack_version` from `policy_snapshot_json` (supports `version` or `pack_version`).
pub fn extract_pack_version(policy_obj: &JObj) -> Result<String, PackErr> {
    if let Some(v) = opt_str(policy_obj, "version")? {
        return Ok(v.into());
    }
    if let Some(v) = opt_str(policy_obj, "pack_version")? {
        return Ok(v.into());
    }
    Ok("atcp/2.0".into())
}

/// Evaluates a single `aifina:localization@2.0.0` `evaluate-batch` request.
pub fn evaluate_batch(req: &BatchEvalRequest) -> Result<BatchEvalResponse, PackErr> {
    if req.effective_date.len() != 10 {
        return Err(PackErr::invalid("effective_date must be YYYY-MM-DD"));
    }
    let pol_val = parse_json(&req.policy_snapshot_json)?;
    let policy = as_obj(&pol_val, "policy_snapshot_json")?;
    let pack_version = extract_pack_version(policy)?;

    let facts_val = parse_json(&req.batch_facts_jcs)?;
    let facts = as_obj(&facts_val, "batch_facts_jcs")?;

    let (items, summary_jcs) = match req.operation_code.as_str() {
        "ru.vat.advance_open_books" => {
            crate::vat::advance_book_planner::evaluate_open_books(req, policy, facts)?
        }
        "ru.vat.advance_clear_books" => {
            crate::vat::advance_book_planner::evaluate_clear_books(req, policy, facts)?
        }
        "ru.vat.advance_clearing" => {
            crate::vat::advance_clearing::evaluate_clearing(req, policy, facts)?
        }
        "ru.vat.advance_rebooking" => {
            crate::vat::advance_rebooking::evaluate_rebooking(req, policy, facts)?
        }
        "ru.vat.advance_reclassification" => {
            crate::vat::advance_reclassification::evaluate_reclassification(req, policy, facts)?
        }
        "ru.vat.advance_unallocation" => {
            crate::vat::advance_unallocation::evaluate_unallocation(req, policy, facts)?
        }
        "ru.vat.advance_76_line5b" => {
            crate::vat::advance_vat_76_coordinator::evaluate_line5b(req, policy, facts)?
        }
        "ru.vat.rounded_advance" => {
            crate::vat::rounded_advance::evaluate_rounded_advance(req, policy, facts)?
        }
        "ru.vat.books_1137.four_date_cutoff" => {
            crate::vat::vat_books_1137_service::evaluate_four_date_cutoff(req, policy, facts)?
        }
        "ru.vat.books_1137.deduction_claim" => {
            crate::vat::vat_books_1137_service::evaluate_deduction_claim(req, policy, facts)?
        }
        "ru.vat.books_1137.section3_rounding" => {
            crate::vat::vat_books_1137_service::evaluate_section3_rounding(req, policy, facts)?
        }
        "ru.vat.stage_6v_plan" => {
            crate::vat::stage_6v_bridge::evaluate_stage_6v_plan(req, policy, facts)?
        }
        "ru.vat.codec.derive_amounts" => {
            crate::vat::codec::evaluate_derive_amounts(req, policy, facts)?
        }
        "ru.usn.onboarding_eligibility" => {
            crate::usn::onboarding::evaluate_onboarding(req, policy, facts)?
        }
        "ru.usn.cash_split" => crate::usn::cash::evaluate_cash_split(req, policy, facts)?,
        "ru.usn.lot_delta" => crate::usn::lot::evaluate_lot_delta(req, policy, facts)?,
        "ru.usn.asset_quarter" => {
            crate::usn::asset_quarter::evaluate_asset_quarter(req, policy, facts)?
        }
        "ru.osno.stage8_close_plan" => {
            crate::osno::osno_close_adapter::evaluate_stage8_plan(req, policy, facts)?
        }
        "ru.psn.evaluate_summary" => {
            crate::psn::psn_and_local_coordinator::evaluate_psn_summary(req, policy, facts)?
        }
        other => {
            let deltas = crate::dispatch_procedure(other, &req.batch_facts_jcs)?;
            let mut items = Vec::with_capacity(deltas.len());
            for (idx, d) in deltas.iter().enumerate() {
                let tags: Vec<JVal> = d
                    .tags
                    .iter()
                    .map(|(code, sign)| {
                        JVal::Object(JObj::from([
                            ("code".into(), JVal::Str(code.clone())),
                            ("sign".into(), JVal::Str(sign.to_string())),
                        ]))
                    })
                    .collect();
                let res_jcs = jcs_obj(&[
                    ("base_minor", JVal::Str(d.base_minor.to_string())),
                    ("entry_kind", JVal::Str(d.entry_kind.clone())),
                    (
                        "gl_account_code",
                        d.gl_account_code
                            .as_ref()
                            .map_or(JVal::Null, |c| JVal::Str(c.clone())),
                    ),
                    ("metadata_json", JVal::Str(d.metadata_json.clone())),
                    ("sign", JVal::Str(d.sign.to_string())),
                    ("tags", JVal::Array(tags)),
                    ("tax_minor", JVal::Str(d.tax_minor.to_string())),
                ]);
                items.push(trace_item(
                    other,
                    &req.effective_date,
                    format!("delta_{idx}"),
                    res_jcs,
                ));
            }
            let summary = jcs_obj(&[
                ("item_count", JVal::Str(items.len().to_string())),
                ("operation_code", JVal::Str(other.into())),
            ]);
            (items, summary)
        }
    };

    Ok(BatchEvalResponse {
        pack_version,
        items,
        summary_jcs,
    })
}

/// Bridges a JSON envelope `{operation_code, effective_date, policy_snapshot_json, batch_facts_jcs}`
/// into [`evaluate_batch`] for `country-tax-pack` callers.
pub fn dispatch_evaluate_batch_envelope(
    snapshot: &str,
) -> Result<Vec<crate::vat::DeltaOut>, PackErr> {
    let val = parse_json(snapshot)?;
    let obj = as_obj(&val, "localization_request")?;
    let req = BatchEvalRequest {
        operation_code: req_str(obj, "operation_code")?.into(),
        effective_date: req_str(obj, "effective_date")?.into(),
        policy_snapshot_json: req_str(obj, "policy_snapshot_json")?.into(),
        batch_facts_jcs: req_str(obj, "batch_facts_jcs")?.into(),
    };
    let resp = evaluate_batch(&req)?;
    let mut out = Vec::with_capacity(resp.items.len() + 1);
    for item in resp.items {
        let meta = jcs_obj(&[
            ("item_key", JVal::Str(item.item_key)),
            ("pack_version", JVal::Str(resp.pack_version.clone())),
            ("result_jcs", JVal::Str(item.result_jcs)),
            ("rule_trace_sha256", JVal::Str(item.rule_trace_sha256)),
        ]);
        out.push(crate::vat::DeltaOut {
            entry_kind: "LOCALIZATION_EVAL".into(),
            sign: 1,
            base_minor: 0,
            tax_minor: 0,
            gl_account_code: None,
            tags: Vec::new(),
            metadata_json: meta,
        });
    }
    let summary_meta = jcs_obj(&[
        ("pack_version", JVal::Str(resp.pack_version)),
        ("summary_jcs", JVal::Str(resp.summary_jcs)),
    ]);
    out.push(crate::vat::DeltaOut {
        entry_kind: "LOCALIZATION_SUMMARY".into(),
        sign: 1,
        base_minor: 0,
        tax_minor: 0,
        gl_account_code: None,
        tags: Vec::new(),
        metadata_json: summary_meta,
    });
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dispatch_procedure;

    const TAX_POLICIES_JSON: &str = include_str!("../../atcp/tax_policies.json");

    fn eval(op: &str, date: &str, facts: &str) -> Result<BatchEvalResponse, PackErr> {
        evaluate_batch(&BatchEvalRequest {
            operation_code: op.into(),
            effective_date: date.into(),
            policy_snapshot_json: TAX_POLICIES_JSON.into(),
            batch_facts_jcs: facts.into(),
        })
    }

    fn eval_via_bridge(
        op: &str,
        date: &str,
        facts: &str,
    ) -> Result<Vec<crate::vat::DeltaOut>, PackErr> {
        let env = jcs_obj(&[
            ("batch_facts_jcs", JVal::Str(facts.into())),
            ("effective_date", JVal::Str(date.into())),
            ("operation_code", JVal::Str(op.into())),
            ("policy_snapshot_json", JVal::Str(TAX_POLICIES_JSON.into())),
        ]);
        dispatch_procedure("ru.localization.evaluate_batch", &env)
    }

    fn assert_bridge_parity(op: &str, date: &str, facts: &str) {
        let native = eval(op, date, facts).expect("native evaluate_batch");
        let bridged = eval_via_bridge(op, date, facts).expect("bridged evaluate_batch");
        assert_eq!(bridged.len(), native.items.len() + 1);
        for (item, delta) in native.items.iter().zip(bridged.iter()) {
            let meta_val = parse_json(&delta.metadata_json).expect("meta");
            let meta = as_obj(&meta_val, "meta").expect("obj");
            assert_eq!(req_str(meta, "item_key").unwrap(), item.item_key);
            assert_eq!(req_str(meta, "result_jcs").unwrap(), item.result_jcs);
            assert_eq!(
                req_str(meta, "rule_trace_sha256").unwrap(),
                item.rule_trace_sha256
            );
        }
    }

    #[test]
    fn atcp_v2_policy_files_parse_cleanly() {
        for raw in [
            include_str!("../../atcp/manifest.json"),
            include_str!("../../atcp/edo_policy.json"),
            include_str!("../../atcp/demand_deadlines.json"),
            include_str!("../../atcp/official_feeds.json"),
            include_str!("../../atcp/retention_policy.json"),
            TAX_POLICIES_JSON,
        ] {
            parse_json(raw).expect("valid atcp/2.0 json");
        }
        let manifest_val = parse_json(include_str!("../../atcp/manifest.json")).unwrap();
        let manifest = as_obj(&manifest_val, "manifest").unwrap();
        assert_eq!(req_str(manifest, "schemaVersion").unwrap(), "atcp/2.0");
    }

    #[test]
    fn vat_planners_golden_parity() {
        assert_bridge_parity(
            "ru.vat.advance_open_books",
            "2026-03-15",
            r#"{"kvo_code":"02","invoice_kind":"ADVANCE_ASCHF","invoice_date":"2026-03-15","vat_rate_code":"22/122","gross":{"minor":"1220000","currency":"RUB"},"vat":{"minor":"220000","currency":"RUB"}}"#,
        );
        assert_bridge_parity(
            "ru.vat.advance_clear_books",
            "2026-03-20",
            r#"{"sales_kvo":"01","advance_deduction_kvo":"22","shipment_sf_no":"SF-100","shipment_sf_date":"2026-03-20","shipment_vat_rate_code":"22","shipment_gross":{"minor":"2440000","currency":"RUB"},"shipment_vat":{"minor":"440000","currency":"RUB"},"advance_deducted_vat":{"minor":"220000","currency":"RUB"},"primary_advance_invoice_id":"tax_01","cleared_advance_refs":[{"advance_sf_no":"ASF-1","advance_sf_date":"2026-03-15"}]}"#,
        );
        assert_bridge_parity(
            "ru.vat.advance_clearing",
            "2026-03-20",
            r#"{"party_id":"pty_01","currency":"RUB","shipment_date":"2026-03-20","clearing_legs":[{"advance_invoice_id":"tax_01","row_party_id":"pty_01","row_currency":"RUB","open_vat":{"minor":"220000","currency":"RUB"},"clear_vat":{"minor":"110000","currency":"RUB"}}]}"#,
        );
        assert_bridge_parity(
            "ru.vat.advance_rebooking",
            "2026-03-21",
            r#"{"orig_filing_unit_id":"tax_fu1","replacement_filing_unit_id":"tax_fu1","currency":"RUB","party_id":"pty_01","replacement_party_id":"pty_01","replacement_open_vat":{"minor":"220000","currency":"RUB"},"replacement_gross":{"minor":"1220000","currency":"RUB"},"replacement_vat":{"minor":"220000","currency":"RUB"},"vat_rate_code":"22/122"}"#,
        );
        assert_bridge_parity(
            "ru.vat.advance_reclassification",
            "2026-03-22",
            r#"{"restore":false,"currency":"RUB","prior_currency":"RUB","seal_vat_period":"2026-Q1","prior_vat_period":"2026-Q1","delta_vat":{"minor":"-220000","currency":"RUB"},"seal_vat":{"minor":"-220000","currency":"RUB"},"delta_gross":{"minor":"-1220000","currency":"RUB"},"reporting_vat":{"minor":"-220000","currency":"RUB"},"open_vat":{"minor":"220000","currency":"RUB"},"orig_vat":{"minor":"220000","currency":"RUB"},"period_lock_status":"OPEN","seal_sheet_kind":"main"}"#,
        );
        assert_bridge_parity(
            "ru.vat.advance_unallocation",
            "2026-03-23",
            r#"{"vat_period":"2026-Q1","currency":"RUB","period_lock_status":"FILED_LOCKED","financial_lock_status":"OPEN","delta_vat":{"minor":"-110000","currency":"RUB"},"open_vat":{"minor":"110000","currency":"RUB"},"orig_vat":{"minor":"220000","currency":"RUB"}}"#,
        );
        assert_bridge_parity(
            "ru.vat.rounded_advance",
            "2026-03-25",
            r#"{"fact_type":"PaymentCaptured","taxability_class":"STANDARD_TAXABLE","price_includes_vat":true,"gross":{"minor":"1220000","currency":"RUB"},"rate_num":22,"rate_den":122,"rounding_mode":"HALF_UP","rule_code":"ru.vat.22_122.advance","economic_date":"2026-03-25"}"#,
        );
        assert_bridge_parity(
            "ru.vat.books_1137.four_date_cutoff",
            "2026-04-10",
            r#"{"title_transfer_date":"2026-03-31","physical_receipt_date":"2026-03-31","sf_received_at_ms":1775822400000,"org_tz_offset_minutes":180,"is_ukd_decrease":false,"target_vat_period":"2026-Q1","target_sheet_kind":"main","period_lock_status":"OPEN"}"#,
        );
        assert_bridge_parity(
            "ru.vat.books_1137.deduction_claim",
            "2026-04-10",
            r#"{"origin_kind":"STANDARD_PURCHASE","source_period":"2026-Q1","claim_period":"2026-Q1","orig_acceptance_date":"2026-01-15","claim_date":"2026-04-10","no_partial_split":false,"orig_vat":{"minor":"220000","currency":"RUB"},"cum_deducted":{"minor":"0","currency":"RUB"},"claim":{"minor":"110000","currency":"RUB"}}"#,
        );
        assert_bridge_parity(
            "ru.vat.books_1137.section3_rounding",
            "2026-03-31",
            r#"{"net_vat":{"minor":"123456","currency":"RUB"}}"#,
        );
        assert_bridge_parity(
            "ru.vat.stage_6v_plan",
            "2026-03-31",
            r#"{"currency":"RUB","period":"2026-Q1","vat_deducted":{"minor":"180000","currency":"RUB"},"vat_to_cost":{"minor":"20000","currency":"RUB"},"item_splits":[{"input_vat_account":"19.04","target_cost_account":"91.02","deductible":{"minor":"180000","currency":"RUB"},"to_cost":{"minor":"20000","currency":"RUB"}}]}"#,
        );
        assert_bridge_parity(
            "ru.vat.codec.derive_amounts",
            "2026-03-31",
            r#"{"currency":"RUB","rule_code":"ru.vat.22.direct","rate_num":22,"rate_den":100,"base":{"minor":"1000000","currency":"RUB"},"tax":{"minor":"220000","currency":"RUB"}}"#,
        );
    }

    #[test]
    fn usn_osno_psn_golden_parity() {
        assert_bridge_parity(
            "ru.usn.onboarding_eligibility",
            "2026-01-01",
            r#"{"tax_year":2026,"prior_income":{"minor":"2500000000","currency":"RUB"},"current_income":{"minor":"3000000000","currency":"RUB"},"requested_vat_mode":"VAT_5"}"#,
        );
        assert_bridge_parity(
            "ru.usn.cash_split",
            "2026-02-10",
            r#"{"settlement_channel":"bank_wire","gross":{"minor":"105000","currency":"RUB"},"vat":{"minor":"5000","currency":"RUB"}}"#,
        );
        assert_bridge_parity(
            "ru.usn.lot_delta",
            "2026-02-15",
            r#"{"event_kind":"RECEIPT","qty_scaled11":"1000000000000","currency":"RUB","amount":{"minor":"500000","currency":"RUB"},"vat":{"minor":"110000","currency":"RUB"},"current_state":{"received":"0","sold":"0","shortage":"0","net_minor":"0","vat_minor":"0","paid_minor":"0"}}"#,
        );
        assert_bridge_parity(
            "ru.usn.asset_quarter",
            "2026-03-31",
            r#"{"quarter_end":"2026-03-31","operation_date":"2026-03-31","currency":"RUB","paid":{"minor":"1000000","currency":"RUB"},"gross":{"minor":"1000000","currency":"RUB"},"prior_recognized":{"minor":"0","currency":"RUB"},"expense_gr5":{"minor":"250000","currency":"RUB"},"new_recognized":{"minor":"250000","currency":"RUB"}}"#,
        );
        assert_bridge_parity(
            "ru.osno.stage8_close_plan",
            "2026-03-31",
            r#"{"currency":"RUB","period":"2026-03","prior_ytd_current_tax":{"minor":"250000","currency":"RUB"},"new_fb_ytd":{"minor":"160000","currency":"RUB"},"new_rb_ytd":{"minor":"340000","currency":"RUB"}}"#,
        );
        assert_bridge_parity(
            "ru.psn.evaluate_summary",
            "2026-03-31",
            r#"{"patent_number":"PAT-01","oktmo":"45000000","activity_code":"62.01","potential_annual_income":{"minor":"100000000","currency":"RUB"},"calculated_patent_tax":{"minor":"6000000","currency":"RUB"},"pay_1":{"minor":"2000000","currency":"RUB"},"pay_1_due_on":"2026-03-31","pay_2":{"minor":"4000000","currency":"RUB"},"pay_2_due_on":"2026-12-31","insurance_reduction":{"minor":"0","currency":"RUB"},"status":"ACTIVE"}"#,
        );
    }
}
