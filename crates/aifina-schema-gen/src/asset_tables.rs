//! Asset subledger tables in parent-first installation order.
use crate::{
    ColumnSpec,
    LogicalType::{
        BoolFlag, BusinessDate as Date, CanonicalText as Text, MoneyMinorI64 as Minor,
        PrefixedUlid as Id, QtyScaled11, UnixEpochMsI64 as Int,
    },
    MutabilityPolicy::{AppendOnlyWorm, MutableTenant, TemporalSupersedeOnly},
    TableSpec,
    dual_db_ddl_generator::{opt, req, tbl, uq},
};

const ASSET: &str = "fa_asset";
const REVISION: &str = "fa_asset_revision";
const CIP: &str = "cip_cost_item_08";
const POOL: &str = "fa_nu_nonlinear_pool";
const ENTRY: &str = "fa_depreciation_entry";

pub(super) fn currency() -> ColumnSpec {
    req("currency_code", Text)
        .with_check("length(currency_code) = 3 AND upper(currency_code) = currency_code")
}

fn amount(name: &'static str) -> ColumnSpec {
    req(name, Minor)
}

/// Tables for asset identities, dated estimates, capital costs, tax pools and period charges.
pub fn tables() -> Vec<TableSpec> {
    let mutable = MutableTenant {
        allow_delete: false,
    };
    let asset = tbl(
        ASSET,
        vec![
            req("asset_class", Text)
                .with_check("asset_class IN ('FIXED','INTANGIBLE','LEASE_PPA_01_03')"),
            currency(),
            opt("disposed_on", Date),
        ],
        mutable,
        vec![],
    );
    let revision = tbl(
        REVISION,
        vec![
            req("asset_id", Id),
            req("valid_from", Date),
            opt("valid_to", Date),
            req("recorded_at", Int),
            opt("superseded_by_id", Id),
            opt("superseded_at", Int),
            amount("opening_minor"),
            amount("salvage_minor"),
            req("life_months", Int).with_check("life_months > 0"),
            req("method", Text).with_check("method IN ('LINEAR','DIMINISHING','UNITS_OF_PROD')"),
            opt("expected_output", QtyScaled11),
            req("nu_start", Date),
            amount("nu_basis_minor"),
            req("nu_life_months", Int).with_check("nu_life_months > 0"),
            req("nu_amort_bonus_bps", Int).with_check("nu_amort_bonus_bps IN (0,1000,3000)"),
        ],
        TemporalSupersedeOnly {
            scope_key_col: "asset_id",
            valid_from_col: "valid_from",
            valid_to_col: "valid_to",
        },
        vec![],
    );
    let cip = tbl(
        CIP,
        vec![
            req("asset_id", Id),
            req("cost_date", Date),
            req("account_code", Text).with_check("account_code LIKE '08.%'"),
            amount("cost_minor").with_check("cost_minor > 0"),
            req("no_partial_split", BoolFlag).with_check("no_partial_split"),
        ],
        AppendOnlyWorm,
        vec![],
    );
    let pool = tbl(
        POOL,
        vec![
            req("group_code", Text),
            currency(),
            req("period_end", Date),
            req("rate_bps", Int).with_check("rate_bps BETWEEN 1 AND 10000"),
            amount("opening_minor"),
            amount("charge_minor"),
        ],
        AppendOnlyWorm,
        vec![uq(
            "fa_pool_group_period_uq",
            vec!["org_id", "group_code", "currency_code", "period_end"],
        )],
    );
    let entry = tbl(
        ENTRY,
        vec![
            req("asset_id", Id),
            req("revision_id", Id),
            opt("recorded_at", Int),
            req("period_end", Date),
            amount("bu_minor"),
            amount("nu_minor"),
            amount("closing_nbv_minor"),
            amount("closing_nu_minor"),
        ],
        AppendOnlyWorm,
        vec![uq(
            "fa_depreciation_asset_period_uq",
            vec!["org_id", "asset_id", "period_end"],
        )],
    );
    vec![asset, revision, cip, pool, entry]
}

/// Keep tenant and asset identity consistent across the subledger.
pub(crate) fn append_constraints(table: &str, ddl: &mut String, postgres: bool) {
    match table {
        ASSET | POOL => ddl.push_str(",\n    FOREIGN KEY (org_id) REFERENCES core_organization (id)"),
        REVISION | CIP => ddl.push_str(",\n    FOREIGN KEY (org_id, asset_id) REFERENCES fa_asset (org_id, id)"),
        ENTRY => ddl.push_str(",\n    FOREIGN KEY (org_id, asset_id, revision_id) REFERENCES fa_asset_revision (org_id, asset_id, id)"),
        _ => return ddl.push_str(crate::lease_tables::constraints(table)),
    }
    match table {
        ASSET => ddl.push_str(",\n    CHECK (substr(id, 1, 4) = 'ast_'),\n    UNIQUE (org_id, id, currency_code)"),
        REVISION => ddl.push_str(
            ",\n    UNIQUE (org_id, asset_id, id),
    FOREIGN KEY (org_id, asset_id, superseded_by_id)
        REFERENCES fa_asset_revision (org_id, asset_id, id) DEFERRABLE INITIALLY DEFERRED,
    CHECK (superseded_by_id IS NULL OR (superseded_by_id <> id AND superseded_at >= recorded_at)),
    CHECK (opening_minor >= 0 AND salvage_minor >= 0 AND nu_basis_minor >= 0),
    CHECK ((method = 'UNITS_OF_PROD') = (expected_output IS NOT NULL)),
    CHECK (expected_output IS NULL OR substr(CAST(expected_output AS TEXT), 1, 1) BETWEEN '1' AND '9')"
        ),
        POOL => ddl.push_str(",\n    CHECK (opening_minor >= 0 AND charge_minor BETWEEN 0 AND opening_minor)"),
        ENTRY => ddl.push_str(",\n    CHECK (bu_minor >= 0 AND nu_minor >= 0 AND closing_nbv_minor >= 0 AND closing_nu_minor >= 0)"),
        _ => {}
    }
    if matches!(table, POOL | ENTRY) {
        ddl.push_str(if postgres {
            ",\n    CHECK (EXTRACT(DAY FROM (axioma.parse_iso_date(period_end) + 1)) = 1)"
        } else {
            ",\n    CHECK (strftime('%d', period_end, '+1 day') IS '01')"
        });
    }
}
#[cfg(test)]
mod asset_core_smoke {
    use super::*;
    use crate::{DualDbDdlCompiler, SchemaGenError, baseline_table_specs};

    #[test]
    fn schema_gen_five_tables_and_t11_parity() -> Result<(), SchemaGenError> {
        let baseline = baseline_table_specs();
        let specs = tables();
        assert_eq!(
            specs.iter().map(|t| t.name).collect::<Vec<_>>(),
            [ASSET, REVISION, CIP, POOL, ENTRY]
        );
        for table in specs {
            assert_eq!(baseline.iter().filter(|t| t.name == table.name).count(), 1);
            let pg = DualDbDdlCompiler::compile_pg19(&table)?;
            let sqlite = DualDbDdlCompiler::compile_sqlite_strict(&table)?;
            assert!(pg.contains(&format!(
                "CALL axioma.install_paired_force_rls('public', '{}', 'org_id'",
                table.name
            )));
            assert!(sqlite.contains(") STRICT;"));
            for ddl in [&pg, &sqlite] {
                assert!(ddl.contains("PRIMARY KEY (org_id, id)"));
                if matches!(table.name, REVISION | CIP) {
                    assert!(ddl.contains(
                        "FOREIGN KEY (org_id, asset_id) REFERENCES fa_asset (org_id, id)"
                    ));
                }
                if table.name == ENTRY {
                    assert!(ddl.contains(
                        "CREATE UNIQUE INDEX IF NOT EXISTS fa_depreciation_asset_period_uq"
                    ));
                    assert!(ddl.contains("(org_id, asset_id, period_end)"));
                    assert!(ddl.contains("FOREIGN KEY (org_id, asset_id, revision_id)"));
                }
            }
            if table.name == REVISION {
                assert!(
                    pg.contains("EXCLUDE USING gist (org_id WITH =, asset_id WITH =, daterange(")
                );
                assert!(pg.contains("WHERE (superseded_by_id IS NULL)"));
                assert!(sqlite.contains("BEFORE INSERT ON fa_asset_revision"));
                assert!(sqlite.contains("BEFORE UPDATE ON fa_asset_revision"));
                assert!(sqlite.contains("e.org_id = NEW.org_id AND e.asset_id = NEW.asset_id"));
                assert!(sqlite.contains("NEW.valid_from < e.valid_to"));
                assert!(sqlite.contains("NEW.salvage_minor IS NOT OLD.salvage_minor"));
            }
        }
        Ok(())
    }
}
