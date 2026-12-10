//! Operational inventory layers, physical movements and immutable valuation history.
mod reconciliation;
#[cfg(test)]
mod reconciliation_tests;
mod traceability;
#[cfg(test)]
mod traceability_tests;

use crate::{
    ColumnSpec,
    LogicalType::{
        BusinessDate, CanonicalText as Text, MoneyMinorI64 as Minor, PrefixedUlid as Id,
        QtyMicroI64 as Qty, UnixEpochMsI64 as Int,
    },
    MutabilityPolicy::{AppendOnlyWorm, MutableTenant},
    TableSpec,
    dual_db_ddl_generator::{ix, opt, req, tbl},
};

const STATE: &str = "inv_cost_lot_state";
const MOVEMENT: &str = "inv_stock_movement";
const CONSUMPTION: &str = "inv_cost_consumption";
const ADJUSTMENT: &str = "inv_cost_adjustment";
const LINEAGE: &str = "inv_lot_lineage";

fn position() -> Vec<ColumnSpec> {
    const CUSTODY: &str = "custody IN ('OWN','IN_TRANSIT_AGENT','CONSIGNMENT_OFF_BALANCE','CUSTOMER_MATERIALS_OFF_BALANCE')";
    vec![
        req("item_id", Id),
        req("item_variant_id", Id),
        req("warehouse_id", Id),
        req("custody", Text).with_check(CUSTODY),
    ]
}

/// Dependency-ordered operational tables installed after the migration opening register.
pub fn tables() -> Vec<TableSpec> {
    let mut movement = position();
    movement.extend([
        req("basis_id", Id),
        req("qty_micro", Qty).with_check("qty_micro <> 0"),
    ]);
    let mut state = position();
    state.extend([
        req("account_id", Id),
        req("currency", Text).with_check("length(currency) = 3 AND upper(currency) = currency"),
        req("method", Text).with_check("method IN ('FIFO','AVCO')"),
        req("movement_id", Id),
        req("root_lot_id", Id),
        opt("opening_lot_id", Id),
        req("lot_seq", Int).with_check("lot_seq > 0"),
        req("orig_acquisition_date", BusinessDate),
        opt("trace_ref", Text),
        req("orig_qty_micro", Qty).with_check("orig_qty_micro > 0"),
        req("orig_cost_minor", Minor).with_check("orig_cost_minor >= 0"),
        req("orig_reserve_minor", Minor).with_check("orig_reserve_minor >= 0"),
        req("remaining_qty_micro", Qty)
            .with_check("remaining_qty_micro BETWEEN 0 AND orig_qty_micro"),
        req("remaining_cost_minor", Minor).with_check("remaining_cost_minor >= 0"),
        req("remaining_reserve_minor", Minor).with_check("remaining_reserve_minor >= 0"),
    ]);
    let mut tables = vec![
        tbl(MOVEMENT, movement, AppendOnlyWorm, vec![]),
        tbl(
            STATE,
            state,
            MutableTenant {
                allow_delete: false,
            },
            vec![ix(
                "inv_item_layers_idx",
                vec!["org_id", "item_id", "orig_acquisition_date", "lot_seq"],
            )],
        ),
        tbl(
            CONSUMPTION,
            vec![
                req("movement_id", Id),
                req("lot_id", Id),
                req("take_qty_micro", Qty).with_check("take_qty_micro > 0"),
                req("returned_qty_micro", Qty)
                    .with_default("0", "0")
                    .with_check("returned_qty_micro BETWEEN 0 AND take_qty_micro"),
                req("cost_minor", Minor).with_check("cost_minor >= 0"),
                req("reserve_minor", Minor).with_check("reserve_minor >= 0"),
            ],
            AppendOnlyWorm,
            vec![],
        ),
        tbl(
            ADJUSTMENT,
            vec![
                req("movement_id", Id),
                req("lot_id", Id),
                req("kind", Text).with_check("kind = 'AVCO_POOL_REBALANCE'"),
                req("delta_minor", Minor).with_check("delta_minor <> 0"),
            ],
            AppendOnlyWorm,
            vec![],
        ),
        tbl(
            LINEAGE,
            vec![
                req("parent_lot_id", Id),
                req("parent_lot_seq", Int),
                req("child_lot_id", Id),
                req("child_lot_seq", Int),
                req("qty_micro", Qty).with_check("qty_micro > 0"),
            ],
            AppendOnlyWorm,
            vec![],
        ),
    ];
    reconciliation::register_indexes(&mut tables);
    tables.extend(reconciliation::tables());
    tables.extend(traceability::tables());
    tables
}

pub(crate) fn append_constraints(name: &str, ddl: &mut String) {
    reconciliation::constraints(name, ddl);
    traceability::constraints(name, ddl);
    if matches!(
        name,
        MOVEMENT | STATE | reconciliation::SHORT | reconciliation::LINE
    ) {
        ddl.push_str(
            ",
    FOREIGN KEY (org_id,item_id) REFERENCES cst_record(org_id,id),
    FOREIGN KEY (org_id,item_variant_id) REFERENCES cst_record(org_id,id),
    FOREIGN KEY (org_id,warehouse_id) REFERENCES cst_record(org_id,id)",
        );
    }
    ddl.push_str(match name {
        STATE => ",
    UNIQUE (org_id,lot_seq),
    UNIQUE (org_id,id,lot_seq),
    UNIQUE (org_id,opening_lot_id),
    FOREIGN KEY (org_id,opening_lot_id) REFERENCES inv_cost_lot(org_id,id),
    FOREIGN KEY (org_id,root_lot_id) REFERENCES inv_cost_lot_state(org_id,id),
    FOREIGN KEY (org_id,movement_id) REFERENCES inv_stock_movement(org_id,id),
    CHECK (remaining_qty_micro <> 0 OR (remaining_cost_minor = 0 AND remaining_reserve_minor = 0))",
        CONSUMPTION | ADJUSTMENT => ",
    UNIQUE (org_id,movement_id,lot_id),
    FOREIGN KEY (org_id,movement_id) REFERENCES inv_stock_movement(org_id,id),
    FOREIGN KEY (org_id,lot_id) REFERENCES inv_cost_lot_state(org_id,id)",
        LINEAGE => ",
    FOREIGN KEY (org_id,parent_lot_id,parent_lot_seq) REFERENCES inv_cost_lot_state(org_id,id,lot_seq),
    FOREIGN KEY (org_id,child_lot_id,child_lot_seq) REFERENCES inv_cost_lot_state(org_id,id,lot_seq),
    CHECK (parent_lot_seq < child_lot_seq)",
        _ => "",
    });
}

/// Only balances may be updated. Opening identity and origin survive terminal issue.
pub(crate) fn guard_origin(t: &TableSpec, ddl: &mut String, pg: bool) {
    reconciliation::guards(t, ddl, pg);
    if t.name != STATE {
        return;
    }
    let columns = t
        .columns
        .iter()
        .map(|column| column.name)
        .filter(|name| {
            !matches!(
                *name,
                "remaining_qty_micro" | "remaining_cost_minor" | "remaining_reserve_minor"
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    if pg {
        ddl.push_str(&format!("DROP TRIGGER IF EXISTS trg_stock_origin ON public.{STATE};
CREATE TRIGGER trg_stock_origin BEFORE UPDATE OF {columns} OR DELETE ON public.{STATE} FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();\n"));
    } else {
        ddl.push_str(&format!("CREATE TRIGGER IF NOT EXISTS trg_stock_origin BEFORE UPDATE OF {columns} ON {STATE} BEGIN SELECT RAISE(ABORT,'ERR_STOCK_ORIGIN_IMMUTABLE'); END;
CREATE TRIGGER IF NOT EXISTS trg_stock_state_delete BEFORE DELETE ON {STATE} BEGIN SELECT RAISE(ABORT,'ERR_STOCK_ORIGIN_IMMUTABLE'); END;\n"));
    }
}

#[test]
fn stock_schema_parity() -> Result<(), crate::SchemaGenError> {
    use crate::{baseline_table_specs, compile_all_pg19_migration, compile_all_sqlite_migration};
    let specs = baseline_table_specs();
    let pg = compile_all_pg19_migration(&specs)?;
    let sqlite = compile_all_sqlite_migration(&specs)?;
    for (ddl, prefix) in [(&pg, "public."), (&sqlite, "")] {
        for name in ["inv_cost_lot", "inv_availability_slot"] {
            assert_eq!(
                ddl.matches(&format!("CREATE TABLE IF NOT EXISTS {prefix}{name} ("))
                    .count(),
                1
            );
        }
        for constraint in [
            "remaining_qty_micro <> 0 OR (remaining_cost_minor = 0 AND remaining_reserve_minor = 0)",
            "FOREIGN KEY (org_id,parent_lot_id,parent_lot_seq) REFERENCES inv_cost_lot_state(org_id,id,lot_seq)",
            "FOREIGN KEY (org_id,child_lot_id,child_lot_seq) REFERENCES inv_cost_lot_state(org_id,id,lot_seq)",
            "CHECK (parent_lot_seq < child_lot_seq)",
            "UNIQUE (org_id,lot_seq)",
            "UNIQUE (org_id,id,lot_seq)",
            "UNIQUE (org_id,opening_lot_id)",
            "FOREIGN KEY (org_id,opening_lot_id) REFERENCES inv_cost_lot(org_id,id)",
            "returned_qty_micro BETWEEN 0 AND take_qty_micro",
            "slot_no BETWEEN 0 AND 15",
            "BEFORE UPDATE OF id,org_id,item_id",
        ] {
            assert!(ddl.contains(constraint), "{constraint}");
        }
    }
    for name in [MOVEMENT, STATE, CONSUMPTION, ADJUSTMENT, LINEAGE] {
        assert!(pg.contains(&format!(
            "install_paired_force_rls('public', '{name}', 'org_id'"
        )));
        let table = sqlite
            .split_once(&format!("CREATE TABLE IF NOT EXISTS {name} ("))
            .expect("stock table")
            .1
            .split_once(';')
            .expect("table terminator")
            .0;
        assert!(table.ends_with(") STRICT"));
        if name != STATE {
            assert!(pg.contains(&format!("BEFORE UPDATE OR DELETE ON public.{name}")));
            for op in ["UPDATE", "DELETE"] {
                assert!(sqlite.contains(&format!("BEFORE {op} ON {name} ")));
            }
        }
        if name == MOVEMENT {
            let movement = specs.iter().find(|t| t.name == name).expect("movement");
            let columns: Vec<_> = movement.columns.iter().map(|c| c.name).collect();
            assert_eq!(
                columns,
                [
                    "id",
                    "org_id",
                    "item_id",
                    "item_variant_id",
                    "warehouse_id",
                    "custody",
                    "basis_id",
                    "qty_micro"
                ]
            );
        }
    }
    Ok(())
}
