use std::collections::BTreeMap;

use aifina_core::{BusinessDate, RationalRate, RoundingMode};
use aifina_ledger::domain::coa::BookScope;
use aifina_ledger::domain::periods::statutory_policy::{EXTRA_CLOSE_ROLES, REQUIRED_CLOSE_ROLES};
use rusqlite::{Connection, params};

use super::{POLICY_KEY, resolve_policy_from_pack};

const BASELINE_DDL: &str =
    include_str!("../../../../../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql");

fn insert_pack(
    conn: &Connection,
    pkg_id: &str,
    sha: &str,
    regime: &str,
    prio: i64,
    fot_num: i64,
    fot_rnd: &str,
) -> Result<(), String> {
    conn.execute(
        "INSERT INTO regc_package(id,created_at,version,channel,scope,content_schema_version,signature_meta,manifest_hash,pack_kind) \
         VALUES(?1,1000,'2026.1','stable','statutory',2,'{\"alg\":\"Ed25519\"}',?2,'tax_pack')",
        params![pkg_id, sha],
    )
    .map_err(|e| e.to_string())?;
    for (idx, (code, num, den, rnd)) in [
        ("PROFIT_TAX", 25_i64, 100_i64, "HALF_UP"),
        ("PROFIT_TAX_FB", 8, 100, "HALF_UP"),
        ("PROFIT_TAX_RB", 17, 100, "HALF_UP"),
        ("VAT_170_BARRIER", 5, 100, "HALF_UP"),
        ("LOSS_CARRYFORWARD_CAP", 50, 100, "HALF_UP"),
        ("FSBU10_FORCE_PERIOD_COST", 1, 1, "HALF_UP"),
        ("NORMATIVE_4PCT_FOT", fot_num, 100, fot_rnd),
        ("NORMATIVE_1PCT_REV", 1, 100, "HALF_UP"),
    ]
    .into_iter()
    .enumerate()
    {
        let rid = format!("tax_01J00000000000000000{prio:04}{idx:02}");
        let rkey = format!("{regime}.{code}");
        conn.execute(
            "INSERT INTO tax_rule(id,created_at,valid_from,valid_to,recorded_at,superseded_by_id,superseded_at,rule_key,tax_code,regime_code,rule_kind,jurisdiction_id,applicability,date_basis,rate_num,rate_den,rounding_mode,priority,legal_source_id,content_package_id) \
             VALUES(?1,1000,'2025-01-01',NULL,1000,NULL,NULL,?2,?3,?4,'rate','jur_01J00000000000000000000001','all','economic_date',?5,?6,?7,?8,'src_01J00000000000000000000001',?9)",
            params![rid, rkey, code, regime, num, den, rnd, prio, pkg_id],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[test]
fn sqlite_policy_loader_binds_org_regime_and_pack_across_two_valid_packs() -> Result<(), String> {
    let conn = Connection::open_in_memory().map_err(|e| e.to_string())?;
    conn.execute_batch(BASELINE_DDL)
        .map_err(|e| e.to_string())?;
    let org = "org_01J00000000000000000000077";
    conn.execute(
        "INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) \
         VALUES(?1,1000,'Org','ZZ','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
        params![org],
    )
    .map_err(|e| e.to_string())?;
    let roles: BTreeMap<&str, &str> = REQUIRED_CLOSE_ROLES
        .into_iter()
        .chain(EXTRA_CLOSE_ROLES)
        .map(|k| (k, "26"))
        .collect();
    let roles_json = serde_json::to_string(&roles).map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO org_setting(id,org_id,created_at,key,value,value_type,declaration_version,updated_at) \
         VALUES('set_01J00000000000000000000001',?1,1000,'coa.profile.close_roles.RSBU',?2,'json',1,1000)",
        params![org, roles_json],
    )
    .map_err(|e| e.to_string())?;

    let sha_a = "a".repeat(64);
    let sha_b = "b".repeat(64);
    insert_pack(
        &conn,
        "pkg_01J00000000000000000000001",
        &sha_a,
        "OSNO",
        100,
        4,
        "FLOOR",
    )?;
    insert_pack(
        &conn,
        "pkg_01J00000000000000000000002",
        &sha_b,
        "ALT",
        900,
        12,
        "CEIL",
    )?;

    // Unbound org with two simultaneously valid packs fails closed rather than mixing rules.
    conn.execute(
        "INSERT INTO org_setting(id,org_id,created_at,key,value,value_type,declaration_version,updated_at) \
         VALUES('set_01J00000000000000000000002',?1,1000,?2,'{\"directCostingEnabled\":false,\"transitMaxBusinessDays\":3,\"specialTaxRegime\":false}','json',1,1000)",
        params![org, POLICY_KEY],
    )
    .map_err(|e| e.to_string())?;
    let as_of = BusinessDate::parse("2026-03-31").map_err(|e| e.to_string())?;
    let amb = resolve_policy_from_pack(&conn, org, BookScope::Rsbu, as_of)
        .err()
        .ok_or("expected ambiguous_tax_pack")?;
    assert_eq!(amb.code, "aifina.ledger.ambiguous_tax_pack");

    // Binding org statutory policy packSha256 selects Pack A (4%, FLOOR) despite Pack B's priority 900.
    let stat_pol = format!("{{\"packSha256\":\"{sha_a}\"}}");
    conn.execute(
        "INSERT INTO fin_statutory_policy_version(org_id,id,valid_from,recorded_at,policy_jcs) \
         VALUES(?1,'cfg_01J00000000000000000000001','2026-01-01',1000,?2)",
        params![org, stat_pol],
    )
    .map_err(|e| e.to_string())?;
    let resolved =
        resolve_policy_from_pack(&conn, org, BookScope::Rsbu, as_of).map_err(|e| e.detail)?;
    assert_eq!(resolved.pack_sha256, sha_a);
    assert_eq!(
        resolved.normative_fot_cap_rate,
        RationalRate::new(4, 100).map_err(|e| e.to_string())?
    );
    assert_eq!(resolved.normative_fot_rounding, RoundingMode::Floor);
    assert_eq!(resolved.rounding, RoundingMode::HalfUp);
    Ok(())
}
