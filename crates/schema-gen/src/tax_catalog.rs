//! Column and index declarations for tax catalog.
use super::*;
pub(super) fn tax_jurisdiction() -> (Vec<C>, Vec<IndexSpec>) {
    let columns = vec![
req("id", Id),
opt("parent_id", Id),
req("iso_code", Text),
req("level", Text).with_check("level IN ( 'SUPRANATIONAL','COUNTRY','STATE_REGION','COUNTY', 'MUNICIPALITY','SPECIAL_DISTRICT','FREE_ZONE' )"),
req("name", Text),
opt("authority_code", Text),
req("currency_code", Text).with_check("length(currency_code) = 3"),
req("valid_from", Date),
opt("valid_to", Date),
    ];
    (columns, vec![])
}
pub(super) fn tax_pack_install() -> (Vec<C>, Vec<IndexSpec>) {
    (
        vec![
            req("id", Id),
            req("tenant_id", Id),
            req("org_id", Id),
            req("pack_code", Text),
            req("jurisdiction_id", Id),
            req("semver", Text),
            req("content_sha256", Text).with_check("length(content_sha256) = 64"),
            req("signature_ed25519", Text),
            opt("plugin_abi_version", Text),
            req("status", Text)
                .with_check("status IN ('STAGED','ACTIVE','SUPERSEDED','ROLLED_BACK')"),
            req("installed_at_ms", Int),
            opt("activated_at_ms", Int),
            req("package_id", Id),
            req("manifest_jcs", Jcs),
            req("pack_data_jcs", Jcs),
            opt("module_bytes", Blob),
            req("pack_bytes", Blob),
            req("trust_state_jcs", Jcs),
        ],
        vec![
            index(
                "uq_tax_pack_install",
                vec!["org_id", "pack_code", "semver"],
                true,
                None,
            ),
            index(
                "tax_active_pack_uq",
                vec!["org_id", "pack_code"],
                true,
                Some("status = 'ACTIVE'"),
            ),
            index(
                "tax_install_jurisdiction_uq",
                vec!["org_id", "id", "jurisdiction_id"],
                true,
                None,
            ),
        ],
    )
}
pub(super) fn tax_regime() -> (Vec<C>, Vec<IndexSpec>) {
    let columns = vec![
opt("id", Id),
opt("org_id", Id),
opt("pack_install_id", Id),
opt("jurisdiction_id", Id),
opt("code", Text),
opt("name", Text),
opt("tax_family", Text).with_check("tax_family IN ( 'INDIRECT_VAT_GST','SALES_USE','TURNOVER_SIMPLIFIED', 'CORPORATE_INCOME','WITHHOLDING','LOCAL_EXCISE','PAYROLL' )"),
opt("accounting_basis", Text).with_check("accounting_basis IN ('ACCRUAL','CASH','HYBRID')"),
opt("deduction_mode", Text).with_check("deduction_mode IN ( 'FULL_CREDIT','PROPORTIONAL_CREDIT','NO_CREDIT','EXPENSE_DEDUCTION','NONE' )"),
opt("filing_cadence", Text).with_check("filing_cadence IN ('MONTHLY','QUARTERLY','ANNUAL','REALTIME')"),
opt("valid_from", Date),
opt("valid_to", Date),
opt("recorded_at_ms", Int),
opt("superseded_at_ms", Int),
opt("superseded_by_id", Id),
opt("config_json", Json),
    ];
    (
        columns,
        vec![
            index(
                "tax_regime_code_uq",
                vec!["code"],
                true,
                Some("org_id IS NULL"),
            ),
            index(
                "tax_regime_version_uq",
                vec!["org_id", "code", "valid_from", "recorded_at_ms"],
                true,
                None,
            ),
        ],
    )
}
pub(super) fn tax_filing_unit() -> (Vec<C>, Vec<IndexSpec>) {
    (
        vec![
            req("id", Id),
            req("tenant_id", Id),
            req("org_id", Id),
            opt("parent_filing_unit_id", Id),
            req("jurisdiction_id", Id),
            req("regime_id", Id),
            opt("tax_registration_no", Text),
            req("reporting_currency", Text).with_check("length(reporting_currency) = 3"),
            req("reporting_exponent", Int).with_check("reporting_exponent BETWEEN 0 AND 6"),
            opt("adapter_ref", Text),
            req("effective_from", Date),
            opt("effective_to", Date),
            req("recorded_at_ms", Int),
            opt("superseded_at_ms", Int),
            opt("superseded_by_id", Id),
            req("coa_profile_ref", Text),
        ],
        vec![],
    )
}
pub(super) fn tax_rule() -> (Vec<C>, Vec<IndexSpec>) {
    let columns = vec![
opt("id", Id),
opt("org_id", Id),
opt("pack_install_id", Id),
opt("jurisdiction_id", Id),
opt("regime_id", Id),
opt("rule_code", Text),
opt("rule_kind", Text).with_check("org_id IS NULL OR (rule_kind IN ( 'TAXABILITY','RATE','THRESHOLD','REPARTITION', 'REPORT_BOX','CONTROL_RATIO','SOURCING','EXEMPTION','PENALTY_TIER' ))"),
opt("priority", Int),
opt("tax_behavior", Text).with_check("tax_behavior IN ( 'EXCLUSIVE','INCLUSIVE','REVERSE_CHARGE','EXEMPT','ZERO_RATED','OUT_OF_SCOPE' )"),
opt("rate_num", Int),
opt("rate_den", Int).with_check("rate_den > 0"),
opt("min_amount_minor", Minor),
opt("max_amount_minor", Minor),
opt("rounding_mode", Text).with_check("rounding_mode IN ( 'HALF_UP','HALF_EVEN','FLOOR','CEIL','WHOLE_UNIT_HALF_UP' )"),
opt("condition_cel", Text),
opt("rule_jcs", Jcs),
opt("gl_account_code", Text),
opt("repartition_json", Json),
opt("legal_source_ref", Text),
opt("valid_from", Date),
opt("valid_to", Date),
opt("recorded_at_ms", Int),
opt("superseded_at_ms", Int),
opt("superseded_by_id", Id),
    ];
    (
        columns,
        vec![index(
            "idx_tax_rule_bitemp",
            vec![
                "org_id",
                "jurisdiction_id",
                "regime_id",
                "rule_kind",
                "valid_from",
                "valid_to",
            ],
            false,
            Some("superseded_at IS NULL"),
        )],
    )
}
