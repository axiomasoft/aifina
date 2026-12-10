//! Inject signed payroll statutory XSD schemas, `KsRuleAst` rules, and form mappings into `.atcp`.

use aifina_core::{
    ProblemDetails, canonicalize_jcs_bytes, canonicalize_jcs_string, scan_json_strict,
};
use aifina_tax::domain::pack::Archive;
use serde_json::{Map, Value, json};

use crate::bad_pack;

/// Inventory path of the signed payroll statutory `KsRuleAst` + CEL rule pack.
pub const KS_RULES_PATH: &str = "rules/payroll_statutory_ks_rules.json";
/// Bundled `KsRuleAst` + CEL rule JSON for `6-НДФЛ`, `РСВ 5.08`, `ПСВ`, and `ЕФС-1`.
pub const BUNDLED_KS_RULES_JSON: &str =
    include_str!("../../../release/payroll_statutory_ks_rules.json");

/// Bundled self-contained offline XSD schemas for the four statutory payroll forms.
pub const STATUTORY_SCHEMAS: [(&str, &str, &str, &str); 4] = [
    (
        "1151100",
        "5.05",
        "schemas/ndfl6_5_05.xsd",
        include_str!("../../../atcp/schemas/ndfl6_5_05.xsd"),
    ),
    (
        "1151111",
        "5.08",
        "schemas/rsv_5_08.xsd",
        include_str!("../../../atcp/schemas/rsv_5_08.xsd"),
    ),
    (
        "1151162",
        "5.01",
        "schemas/psv_5_01.xsd",
        include_str!("../../../atcp/schemas/psv_5_01.xsd"),
    ),
    (
        "EFS_1",
        "2026",
        "schemas/efs1_2026.xsd",
        include_str!("../../../atcp/schemas/efs1_2026.xsd"),
    ),
];

/// Injects the 4 payroll statutory XSDs, `KsRuleAst` JSON, catalog rules, and form mappings.
pub(super) fn inject(archive: &mut Archive, attrs: &mut Value) -> Result<(), ProblemDetails> {
    scan_json_strict(BUNDLED_KS_RULES_JSON.as_bytes()).map_err(bad_pack)?;
    let ks_all: Value = serde_json::from_str(BUNDLED_KS_RULES_JSON).map_err(bad_pack)?;
    let ks_obj = ks_all
        .as_object()
        .ok_or_else(|| bad_pack("payroll_statutory_ks_rules must be an object"))?;
    archive.files.insert(
        KS_RULES_PATH.into(),
        canonicalize_jcs_bytes(&ks_all).map_err(bad_pack)?,
    );

    const MAPPINGS: &str = "report_mappings.json";
    let mut mappings: Value = serde_json::from_slice(
        archive
            .files
            .get(MAPPINGS)
            .ok_or_else(|| bad_pack(MAPPINGS))?,
    )
    .map_err(bad_pack)?;
    let map_obj = mappings
        .as_object_mut()
        .ok_or_else(|| bad_pack("report_mappings.json must be an object"))?;

    let mut ks_catalog = Map::new();
    for (form_code, version, schema_path, xsd) in STATUTORY_SCHEMAS {
        archive
            .files
            .insert(schema_path.into(), xsd.as_bytes().to_vec());
        let rules = ks_obj
            .get(form_code)
            .and_then(Value::as_array)
            .ok_or_else(|| bad_pack(format!("missing KS rules for `{form_code}`")))?;
        let mut controls = Map::new();
        for rule in rules {
            let ks_id = rule["ksId"]
                .as_str()
                .ok_or_else(|| bad_pack("missing ksId"))?;
            let cel = rule["cel_expr"]
                .as_str()
                .ok_or_else(|| bad_pack("missing cel_expr"))?;
            controls.insert(ks_id.into(), json!(cel));
        }
        map_obj.insert(
            form_code.into(),
            json!({"procedure": "RU_PAYROLL_KS_EVAL", "version": version, "schema": schema_path, "cells": {}, "controls": controls}),
        );
        ks_catalog.insert(
            form_code.into(),
            json!({"rules": canonicalize_jcs_string(rules).map_err(bad_pack)?}),
        );
    }
    attrs["payroll_statutory_ks_rules"] = Value::Object(ks_catalog);
    archive.files.insert(
        MAPPINGS.into(),
        canonicalize_jcs_bytes(&mappings).map_err(bad_pack)?,
    );
    Ok(())
}
