//! Exercise the guest dispatcher with the installed policy, account and coverage fixtures.
use aifina_pack_ru_wasm::{
    dispatch_procedure,
    json::{JObj, JVal, parse_json, req_minor_str, req_obj, req_str, to_jcs_string},
    math::PackErr,
    vat::DeltaOut,
};

pub(super) fn money(value: i64) -> String {
    format!(r#"{{"currency":"RUB","minor":"{value}"}}"#)
}

pub(super) fn run(code: &str, fields: &str) -> Result<Vec<DeltaOut>, PackErr> {
    let JVal::Object(mut batch) = parse_json(&format!("{{{fields}}}"))? else {
        return Err(PackErr::invalid("expected batch object"));
    };
    let catalog = include_str!("../../../atcp/catalogs/catalog_attributes.json");
    batch.insert("catalog_attrs".into(), parse_json(catalog)?);
    let coa = include_str!("../../../atcp/coa_profile.json");
    batch.insert("coa_profile".into(), parse_json(coa)?);
    if code == "RU_TOURIST_TAX" {
        let coverage = include_str!("../../../atcp/catalogs/coverage_registry.json");
        batch.insert("coverage_registry".into(), parse_json(coverage)?);
    }
    dispatch_procedure(code, &to_jcs_string(&JVal::Object(batch)))
}

pub(super) fn metadata(delta: &DeltaOut) -> Result<JObj, PackErr> {
    match parse_json(&delta.metadata_json)? {
        JVal::Object(obj) => Ok(obj),
        _ => Err(PackErr::invalid("expected metadata object")),
    }
}

pub(super) fn minor(row: &JObj, key: &str) -> Result<i64, PackErr> {
    let amount = req_obj(row, key)?;
    assert_eq!(req_str(amount, "currency")?, "RUB", "{key}");
    req_minor_str(amount, "minor")
}
