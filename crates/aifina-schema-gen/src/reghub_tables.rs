//! Single-source Dual-DB schema for `RegHub` (`PG 19 FORCE RLS` & `SQLite 3.54+ STRICT`).

use crate::{
    ColumnSpec,
    LogicalType::{
        BoolFlag as Bool, BusinessDate as Date, CanonicalText as Text, MoneyMinorI64 as Minor,
        PrefixedUlid as Id, UnixEpochMsI64 as Int,
    },
    MutabilityPolicy::MutableTenant,
    RlsConfig, TableSpec,
    dual_db_ddl_generator::{ix, opt, req, tbl, uq},
};

/// Ordered names of all 10 `RegHub` catalog, fencing, and MoR billing tables.
pub const REGHUB_TABLES: [&str; 10] = [
    "reghub_package_catalog",
    "reghub_package_release",
    "plg_module_epoch",
    "reghub_vendor_tax_profiles",
    "reghub_org_installation",
    "work_step_log",
    "reghub_mor_order_ledger",
    "reghub_fee_layer",
    "reghub_vendor_settlement",
    "reghub_payout_holdback",
];

/// Tenant-scoped `RegHub` tables protected by Paired `FORCE RLS TO axioma_app`.
pub const REGHUB_TENANT_TABLES: [&str; 6] = [
    "reghub_org_installation",
    "work_step_log",
    "reghub_mor_order_ledger",
    "reghub_fee_layer",
    "reghub_vendor_settlement",
    "reghub_payout_holdback",
];

/// PG 19 Barrier-2 DB fence comparing `plg_module_epoch.generation` vs `axioma.module_epochs`.
pub const PG_MODULE_EPOCH_GUARD_SQL: &str = "\
CREATE OR REPLACE FUNCTION axioma.fn_guard_plg_module_epoch() RETURNS TRIGGER LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, axioma AS $$
DECLARE v_epochs text; v_exp bigint; v_gen bigint; v_st text;
BEGIN
    IF TG_TABLE_NAME = 'work_step_log' AND NEW.state IN ('PARKED_BY_KILL_SWITCH', 'PARKED_IN_DOUBT') THEN RETURN NEW; END IF;
    v_epochs := current_setting('axioma.module_epochs', true);
    IF v_epochs IS NULL OR length(trim(v_epochs)) = 0 THEN RETURN NEW; END IF;
    v_exp := NULLIF((v_epochs::jsonb ->> NEW.module_id), '')::bigint;
    SELECT generation, state INTO v_gen, v_st FROM public.plg_module_epoch WHERE module_id = NEW.module_id;
    IF NOT FOUND THEN RETURN NEW; END IF;
    IF v_st <> 'ACTIVE' OR v_exp IS NULL OR v_gen > v_exp THEN
        RAISE EXCEPTION 'ERR_PLG_MODULE_EPOCH_STALE: module=% live_gen=% expected_gen=% state=%', NEW.module_id, v_gen, v_exp, v_st USING ERRCODE = '55000';
    END IF;
    RETURN NEW;
END; $$;
DROP TRIGGER IF EXISTS trg_work_step_log_module_epoch ON public.work_step_log;
CREATE TRIGGER trg_work_step_log_module_epoch BEFORE INSERT OR UPDATE ON public.work_step_log FOR EACH ROW EXECUTE FUNCTION axioma.fn_guard_plg_module_epoch();
";

const CUR: &str = "length(currency) = 3 AND upper(currency) = currency";
const TIER: &str = "tier IN ('first_party', 'third_party')";
const SBOX: &str = "sandbox_kind IN ('third_party_wasm', 'third_party_isolated_proc')";
const UI_M: &str =
    "ui_isolation_mode IN ('managed_forms_v2', 'sep1865_iframe_webview', 'first_party_mf2')";
const REL_S: &str = "status IN ('SUBMITTED', 'STAGE_A_PASSED', 'PUBLISHED', 'SECURITY_REVOKED')";
const EP_S: &str = "state IN ('ACTIVE', 'PARKED', 'SECURITY_REVOKED')";
const EP_R: &str = "reason IN ('NONE', 'SECURITY_REVOKED', 'COMPAT_GATE', 'ADMIN_PARK')";
const WS_S: &str =
    "state IN ('PREPARED', 'SENT', 'ACKED', 'PARKED_BY_KILL_SWITCH', 'PARKED_IN_DOUBT')";
const HB_S: &str =
    "status IN ('HELD', 'RELEASED', 'HOLD_RECEIPT_ANNULLED', 'ANNULLED_BY_REFUND', 'CLAWED_BACK')";

const fn txt(n: &'static str, c: &'static str) -> ColumnSpec {
    req(n, Text).with_check(c)
}
const fn m0(n: &'static str, c: &'static str) -> ColumnSpec {
    req(n, Minor).with_default("0", "0").with_check(c)
}
const fn m_chk(n: &'static str, c: &'static str) -> ColumnSpec {
    req(n, Minor).with_check(c)
}

/// Dependency-ordered `RegHub` tables shared by baseline generation and migrations.
#[must_use]
pub fn tables() -> Vec<TableSpec> {
    let m = MutableTenant {
        allow_delete: false,
    };
    let g = |name, columns, pk, indexes| TableSpec {
        schema: "public",
        name,
        columns,
        primary_key: pk,
        mutability: m,
        rls: RlsConfig::global_catalog(),
        indexes,
        sync_class: crate::SyncClass::ClassCMasterData,
        dialect_scope: crate::DialectScope::DualDb,
        constraints: vec![],
    };
    let cur = txt("currency", CUR);
    vec![
        g(
            "reghub_package_catalog",
            vec![
                req("package_id", Id),
                txt("slug", "length(trim(slug)) > 0"),
                req("vendor_id", Id),
                txt("display_name", "length(trim(display_name)) > 0"),
                txt("tier", TIER),
                req("created_at_ms", Int),
            ],
            vec!["package_id"],
            vec![uq("reghub_package_catalog_slug_uq", vec!["slug"])],
        ),
        g(
            "reghub_package_release",
            vec![
                req("release_id", Id),
                req("package_id", Id),
                txt("version", "length(trim(version)) > 0"),
                txt("tier", TIER),
                txt("sandbox_kind", SBOX),
                txt("ui_isolation_mode", UI_M),
                txt("status", REL_S),
                txt("afpkg_sha256", "length(afpkg_sha256) = 64"),
                req("created_at_ms", Int),
            ],
            vec!["release_id"],
            vec![uq(
                "reghub_package_release_pkg_ver_uq",
                vec!["package_id", "version"],
            )],
        ),
        g(
            "plg_module_epoch",
            vec![
                txt("module_id", "length(trim(module_id)) > 0"),
                req("generation", Int)
                    .with_default("1", "1")
                    .with_check("generation > 0"),
                txt("state", EP_S),
                txt("reason", EP_R),
                req("updated_at_ms", Int),
            ],
            vec!["module_id"],
            vec![],
        ),
        g(
            "reghub_vendor_tax_profiles",
            vec![
                req("vendor_id", Id),
                txt("vendor_inn", "length(trim(vendor_inn)) > 0"),
                txt("tax_regime", "length(trim(tax_regime)) > 0"),
                req("is_self_employed", Bool).with_default("FALSE", "0"),
                m0("ytd_gross_minor", "ytd_gross_minor >= 0"),
                m0("fee_charged_cum_minor", "fee_charged_cum_minor >= 0"),
                req("updated_at_ms", Int),
            ],
            vec!["vendor_id"],
            vec![],
        ),
        tbl(
            "reghub_org_installation",
            vec![
                req("package_id", Id),
                req("release_id", Id),
                txt("module_id", "length(trim(module_id)) > 0"),
                txt("status", "status IN ('INSTALLED', 'PARKED', 'UNINSTALLED')"),
                req("installed_at_ms", Int),
            ],
            m,
            vec![uq(
                "reghub_org_installation_module_uq",
                vec!["org_id", "module_id"],
            )],
        ),
        TableSpec {
            schema: "public",
            name: "work_step_log",
            mutability: m,
            rls: RlsConfig::tenant(),
            primary_key: vec!["job_id", "step_no"],
            columns: vec![
                req("job_id", Id),
                req("step_no", Int).with_check("step_no >= 0"),
                req("org_id", Id),
                txt("module_id", "length(trim(module_id)) > 0"),
                txt("outbound_idem_key", "length(trim(outbound_idem_key)) > 0"),
                txt(
                    "payload_origin_release_sha",
                    "length(payload_origin_release_sha) = 64",
                ),
                txt("state", WS_S),
                req("attempt_count", Int)
                    .with_default("0", "0")
                    .with_check("attempt_count >= 0"),
                req("updated_at_ms", Int),
            ],
            indexes: vec![ix(
                "work_step_log_org_mod_state_idx",
                vec!["org_id", "module_id", "state"],
            )],
            sync_class: crate::SyncClass::ClassBDocuments,
            dialect_scope: crate::DialectScope::DualDb,
            constraints: vec![],
        },
        tbl(
            "reghub_mor_order_ledger",
            vec![
                req("vendor_id", Id),
                txt("vendor_inn", "length(trim(vendor_inn)) > 0"),
                cur.clone(),
                m_chk("gross_minor", "gross_minor > 0"),
                m_chk("fee_minor", "fee_minor >= 0"),
                m_chk("vat_minor", "vat_minor >= 0"),
                req("order_date", Date),
                opt("receipt_uuid", Text),
                txt(
                    "status",
                    "status IN ('SETTLED', 'REFUNDED', 'PARTIALLY_REFUNDED')",
                ),
                req("created_at_ms", Int),
            ],
            m,
            vec![ix(
                "reghub_mor_order_vendor_date_idx",
                vec!["org_id", "vendor_inn", "order_date"],
            )],
        ),
        tbl(
            "reghub_fee_layer",
            vec![
                req("order_id", Id),
                req("vendor_id", Id),
                req("layer_seq", Int).with_check("layer_seq >= 1"),
                req("agent_upd_id", Id),
                cur.clone(),
                m_chk("fee_minor", "fee_minor >= 0"),
                m_chk("vat_minor", "vat_minor >= 0"),
                m0("unwound_minor", "unwound_minor >= 0"),
                txt("fiscal_quarter", "length(fiscal_quarter) = 7"),
                req("created_at_ms", Int),
            ],
            m,
            vec![ix(
                "reghub_fee_layer_lifo_idx",
                vec!["org_id", "vendor_id", "layer_seq"],
            )],
        ),
        tbl(
            "reghub_vendor_settlement",
            vec![
                req("vendor_id", Id),
                cur.clone(),
                req("balance_minor", Minor).with_default("0", "0"),
                m0("doubtful_debt_minor", "doubtful_debt_minor >= 0"),
                req("updated_at_ms", Int),
            ],
            m,
            vec![uq(
                "reghub_vendor_settlement_org_vendor_cur_uq",
                vec!["org_id", "vendor_id", "currency"],
            )],
        ),
        tbl(
            "reghub_payout_holdback",
            vec![
                req("order_id", Id),
                req("vendor_id", Id),
                cur,
                m_chk("holdback_minor", "holdback_minor >= 0"),
                req("release_on", Date),
                opt("receipt_uuid", Text),
                opt("refund_link_id", Id),
                txt("status", HB_S),
                req("updated_at_ms", Int),
            ],
            m,
            vec![ix(
                "reghub_payout_holdback_vendor_status_idx",
                vec!["org_id", "vendor_id", "status"],
            )],
        ),
    ]
}

pub(crate) fn append_constraints(name: &str, ddl: &mut String) {
    ddl.push_str(match name {
        "reghub_package_release" => ",\n    FOREIGN KEY (package_id) REFERENCES reghub_package_catalog (package_id),\n    CONSTRAINT chk_mf2_first_party_only CHECK (tier = 'first_party' OR ui_isolation_mode <> 'first_party_mf2')",
        "reghub_vendor_tax_profiles" => ",\n    UNIQUE (vendor_inn)",
        "reghub_org_installation" => ",\n    FOREIGN KEY (org_id) REFERENCES core_organization (id),\n    FOREIGN KEY (release_id) REFERENCES reghub_package_release (release_id)",
        "work_step_log" => ",\n    UNIQUE (org_id, outbound_idem_key),\n    FOREIGN KEY (org_id) REFERENCES core_organization (id)",
        "reghub_mor_order_ledger" | "reghub_vendor_settlement" => ",\n    FOREIGN KEY (org_id) REFERENCES core_organization (id),\n    FOREIGN KEY (vendor_id) REFERENCES reghub_vendor_tax_profiles (vendor_id)",
        "reghub_fee_layer" => ",\n    FOREIGN KEY (org_id, order_id) REFERENCES reghub_mor_order_ledger (org_id, id),\n    CHECK (unwound_minor <= fee_minor)",
        "reghub_payout_holdback" => ",\n    FOREIGN KEY (org_id, order_id) REFERENCES reghub_mor_order_ledger (org_id, id)",
        _ => "",
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DualDbDdlCompiler, baseline_table_specs, compile_all_pg19_migration};

    #[test]
    fn reghub_dual_db_ddl_rls_and_mf2_check() -> Result<(), Box<dyn std::error::Error>> {
        let specs = baseline_table_specs();
        let full_pg = compile_all_pg19_migration(&specs)?;
        assert!(full_pg.contains("axioma.fn_guard_plg_module_epoch()"));
        assert!(PG_MODULE_EPOCH_GUARD_SQL.contains("axioma.module_epochs"));
        assert!(PG_MODULE_EPOCH_GUARD_SQL.contains("ERR_PLG_MODULE_EPOCH_STALE"));
        for name in REGHUB_TABLES {
            let spec = specs.iter().find(|s| s.name == name).ok_or(name)?;
            let pg = DualDbDdlCompiler::compile_pg19(spec)?;
            let sq = DualDbDdlCompiler::compile_sqlite_strict(spec)?;
            assert!(sq.contains("STRICT"));
            if REGHUB_TENANT_TABLES.contains(&name) {
                let rls =
                    format!("CALL axioma.install_paired_force_rls('public', '{name}', 'org_id'");
                assert!(pg.contains(&rls) && full_pg.contains(&rls));
            } else {
                assert!(pg.contains("GRANT SELECT ON TABLE"));
            }
            for ddl in [&pg, &sq] {
                match name {
                    "reghub_package_release" => assert!(ddl.contains("chk_mf2_first_party_only CHECK (tier = 'first_party' OR ui_isolation_mode <> 'first_party_mf2')")),
                    "reghub_vendor_tax_profiles" => assert!(ddl.contains("UNIQUE (vendor_inn)")),
                    "work_step_log" => assert!(ddl.contains("UNIQUE (org_id, outbound_idem_key)") && ddl.contains("PARKED_BY_KILL_SWITCH") && ddl.contains("PARKED_IN_DOUBT")),
                    "reghub_vendor_settlement" => assert!(!ddl.contains("balance_minor >= 0")),
                    _ => {}
                }
            }
        }
        Ok(())
    }
}
