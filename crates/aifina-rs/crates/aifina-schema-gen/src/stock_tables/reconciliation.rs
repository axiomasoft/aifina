use super::*;
use crate::{LogicalType::SignedJcsText, MutabilityPolicy, dual_db_ddl_generator::uq};

pub(super) const SHORT: &str = "inv_short_position";
const COVER: &str = "inv_short_position_cover";
const UNBILLED: &str = "inv_unbilled_receipt_link";
const ALLOCATION: &str = "inv_cost_adjustment_allocation";
const SEQUENCE: &str = "inv_movement_sequence";
const STOCKTAKE: &str = "inv_stocktake";
pub(super) const LINE: &str = "inv_stocktake_line";
const MUTABLE: MutabilityPolicy = MutableTenant {
    allow_delete: false,
};

fn pool() -> Vec<ColumnSpec> {
    let mut columns = position();
    columns.extend([
        req("account_id", Id),
        req("currency", Text).with_check("length(currency) = 3 AND upper(currency) = currency"),
    ]);
    columns
}

pub(super) fn tables() -> Vec<TableSpec> {
    let mut short = pool();
    short.extend([
        req("basis_id", Id),
        req("sale_economic_date", BusinessDate),
        req("status", Text),
        req("open_qty_micro", Qty),
        req("open_provisional_minor", Minor),
    ]);
    let mut cover = pool();
    cover.extend([
        req("short_position_id", Id),
        req("cost_lot_id", Id),
        req("root_lot_id", Id),
        req("qty_micro", Qty).with_check("qty_micro > 0"),
        req("actual_minor", Minor).with_check("actual_minor >= 0"),
        req("released_minor", Minor).with_check("released_minor >= 0"),
        req("delta_minor", Minor),
        opt("posting_entry_id", Id),
    ]);
    let mut line = position();
    line.extend([
        req("stocktake_id", Id),
        req("book_qty_micro", Qty),
        opt("scan_seq", Int),
        opt("raw_qty_micro", Qty).with_check("raw_qty_micro >= 0"),
        opt("adjusted_qty_micro", Qty),
        opt("variance_qty_micro", Qty),
        opt("recorder_membership_id", Id),
    ]);
    vec![
        tbl(
            SHORT,
            short,
            MUTABLE,
            vec![ix(
                "inv_short_fifo_idx",
                vec!["org_id", "item_id", "status", "sale_economic_date", "id"],
            )],
        ),
        tbl(COVER, cover, AppendOnlyWorm, vec![]),
        tbl(
            UNBILLED,
            vec![
                req("order_id", Id),
                req("cost_lot_id", Id),
                req("account_id", Id),
                req("currency", Text),
                req("provisional_minor", Minor).with_check("provisional_minor >= 0"),
                opt("invoice_id", Id),
                opt("invoice_line_id", Id),
            ],
            MUTABLE,
            vec![],
        ),
        tbl(
            ALLOCATION,
            vec![
                req("document_id", Id),
                req("source_line_no", Int).with_check("source_line_no > 0"),
                req("kind", Text).with_check(
                    "kind IN ('UNBILLED_INVOICE_TRUEUP','LANDED_COST_DELTA','SUPPLIER_UKD_DELTA')",
                ),
                req("cost_lot_id", Id),
                req("terminal_type", Text),
                req("terminal_id", Id),
                opt("consumption_id", Id),
                opt("cover_id", Id),
                req("delta_minor", Minor).with_check("delta_minor <> 0"),
                req("currency", Text),
                req("posting_entry_id", Id),
                req("posting_line_no", Int),
                opt("amendment_id", Id),
            ],
            AppendOnlyWorm,
            vec![],
        ),
        tbl(
            SEQUENCE,
            vec![
                req("movement_id", Id),
                req("seq", Int).with_check("seq > 0"),
            ],
            AppendOnlyWorm,
            vec![],
        ),
        tbl(
            STOCKTAKE,
            vec![
                req("snapshot_seq", Int).with_check("snapshot_seq >= 0"),
                req("commission_members", SignedJcsText),
                req("quorum", Int).with_check("quorum > 0"),
                req("status", Text).with_check("status IN ('OPEN','CLOSED')"),
                opt("approver_membership_id", Id),
                opt("posting_entry_id", Id),
            ],
            MUTABLE,
            vec![],
        ),
        tbl(LINE, line, MUTABLE, vec![]),
    ]
}

const POOL: &str = "item_id,item_variant_id,warehouse_id,custody,account_id,currency";

pub(super) fn constraints(name: &str, ddl: &mut String) {
    if !matches!(
        name,
        SHORT | COVER | UNBILLED | ALLOCATION | SEQUENCE | STOCKTAKE | LINE
    ) {
        return;
    }
    ddl.push_str(",\n    FOREIGN KEY (org_id) REFERENCES core_organization(id)");
    match name {
        SHORT => ddl.push_str(&format!(",
    FOREIGN KEY (org_id,id,basis_id,item_id,item_variant_id,warehouse_id,custody)
        REFERENCES inv_stock_movement(org_id,id,basis_id,item_id,item_variant_id,warehouse_id,custody),
    FOREIGN KEY (org_id,account_id) REFERENCES fin_account(org_id,id),
    UNIQUE (org_id,id,{POOL}),
    CHECK ((status = 'OPEN' AND open_qty_micro > 0 AND open_provisional_minor >= 0)
        OR (status = 'COVERED' AND open_qty_micro = 0 AND open_provisional_minor = 0))")),
        COVER => ddl.push_str(&format!(",
    UNIQUE (org_id,short_position_id,cost_lot_id),
    UNIQUE (org_id,id,cost_lot_id),
    FOREIGN KEY (org_id,short_position_id,{POOL}) REFERENCES inv_short_position(org_id,id,{POOL}),
    FOREIGN KEY (org_id,cost_lot_id,root_lot_id,{POOL}) REFERENCES inv_cost_lot_state(org_id,id,root_lot_id,{POOL}),
    FOREIGN KEY (org_id,posting_entry_id) REFERENCES fin_journal_entry(org_id,id),
    CHECK (delta_minor = actual_minor - released_minor),
    CHECK (delta_minor = 0 OR posting_entry_id IS NOT NULL)")),
        UNBILLED => {
            // doc_line already exists on upgrades. Its PK makes this FK target unique for prior rows.
            ddl.insert_str(0, "CREATE UNIQUE INDEX IF NOT EXISTS inv_invoice_line_doc_uq ON doc_line (org_id,document_id,id);\n");
            ddl.push_str(",
    UNIQUE (org_id,cost_lot_id),
    UNIQUE (org_id,invoice_line_id),
    FOREIGN KEY (org_id,order_id) REFERENCES doc_header(org_id,id),
    FOREIGN KEY (org_id,cost_lot_id,account_id,currency) REFERENCES inv_cost_lot_state(org_id,id,account_id,currency),
    FOREIGN KEY (org_id,invoice_id,invoice_line_id) REFERENCES doc_line(org_id,document_id,id),
    CHECK ((invoice_id IS NULL) = (invoice_line_id IS NULL))");
        }
        ALLOCATION => ddl.push_str(",
    UNIQUE (org_id,document_id,source_line_no,cost_lot_id,terminal_type,terminal_id),
    FOREIGN KEY (org_id,document_id) REFERENCES doc_header(org_id,id),
    FOREIGN KEY (org_id,cost_lot_id,currency) REFERENCES inv_cost_lot_state(org_id,id,currency),
    FOREIGN KEY (org_id,consumption_id,cost_lot_id) REFERENCES inv_cost_consumption(org_id,id,lot_id),
    FOREIGN KEY (org_id,cover_id,cost_lot_id) REFERENCES inv_short_position_cover(org_id,id,cost_lot_id),
    FOREIGN KEY (org_id,posting_entry_id,posting_line_no) REFERENCES fin_journal_line(org_id,entry_id,line_no),
    FOREIGN KEY (org_id,amendment_id) REFERENCES fin_tax_amended_delta(org_id,id),
    CHECK ((terminal_type = 'STOCK' AND terminal_id = cost_lot_id AND consumption_id IS NULL AND cover_id IS NULL)
        OR (terminal_type IN ('SOLD_AT_PERIOD','WRITE_OFF') AND consumption_id IS NOT NULL AND terminal_id = consumption_id AND cover_id IS NULL)
        OR (terminal_type = 'SHORT_COVER' AND cover_id IS NOT NULL AND terminal_id = cover_id AND consumption_id IS NULL))"),
        SEQUENCE => ddl.push_str(",
    UNIQUE (org_id,movement_id),
    UNIQUE (org_id,seq),
    FOREIGN KEY (org_id,movement_id) REFERENCES inv_stock_movement(org_id,id)"),
        STOCKTAKE => ddl.push_str(",
    FOREIGN KEY (org_id,posting_entry_id) REFERENCES fin_journal_entry(org_id,id),
    FOREIGN KEY (org_id,approver_membership_id) REFERENCES core_membership(org_id,id),
    CHECK ((status = 'OPEN' AND approver_membership_id IS NULL AND posting_entry_id IS NULL)
        OR (status = 'CLOSED' AND approver_membership_id IS NOT NULL))"),
        LINE => ddl.push_str(",
    UNIQUE (org_id,stocktake_id,item_id,item_variant_id,warehouse_id,custody),
    FOREIGN KEY (org_id,stocktake_id) REFERENCES inv_stocktake(org_id,id),
    FOREIGN KEY (org_id,recorder_membership_id) REFERENCES core_membership(org_id,id),
    CHECK ((scan_seq IS NULL AND raw_qty_micro IS NULL AND adjusted_qty_micro IS NULL AND variance_qty_micro IS NULL AND recorder_membership_id IS NULL)
        OR (scan_seq IS NOT NULL AND scan_seq >= 0 AND raw_qty_micro IS NOT NULL AND adjusted_qty_micro IS NOT NULL
            AND variance_qty_micro IS NOT NULL AND recorder_membership_id IS NOT NULL AND variance_qty_micro = adjusted_qty_micro - book_qty_micro))"),
        _ => {}
    }
}

/// Additional unique FK targets are indexes so an existing stock register can acquire them in place.
pub(super) fn register_indexes(tables: &mut [TableSpec]) {
    for t in tables {
        let keys: &[(&str, &str)] = match t.name {
            STATE => &[
                (
                    "inv_lot_pool_root_uq",
                    "org_id,id,root_lot_id,item_id,item_variant_id,warehouse_id,custody,account_id,currency",
                ),
                ("inv_lot_account_ccy_uq", "org_id,id,account_id,currency"),
                ("inv_lot_ccy_uq", "org_id,id,currency"),
            ],
            MOVEMENT => &[(
                "inv_movement_basis_pos_uq",
                "org_id,id,basis_id,item_id,item_variant_id,warehouse_id,custody",
            )],
            CONSUMPTION => &[("inv_consumption_lot_uq", "org_id,id,lot_id")],
            _ => continue,
        };
        t.indexes.extend(
            keys.iter()
                .map(|(name, cols)| uq(name, cols.split(',').collect())),
        );
    }
}

/// Preserve snapshot and origin columns; invoice fields may be bound together once.
pub(super) fn guards(t: &TableSpec, ddl: &mut String, pg: bool) {
    let (mutable, frozen): (&[&str], _) = match t.name {
        SHORT => (
            &["open_qty_micro", "open_provisional_minor", "status"],
            "OLD.status = 'COVERED'",
        ),
        UNBILLED => (
            &["invoice_id", "invoice_line_id"],
            "OLD.invoice_id IS NOT NULL",
        ),
        STOCKTAKE => (
            &["status", "approver_membership_id", "posting_entry_id"],
            "OLD.status = 'CLOSED'",
        ),
        LINE => (
            &[
                "scan_seq",
                "raw_qty_micro",
                "adjusted_qty_micro",
                "variance_qty_micro",
                "recorder_membership_id",
            ],
            "OLD.scan_seq IS NOT NULL",
        ),
        _ => return,
    };
    let n = t.name;
    let origin = t
        .columns
        .iter()
        .map(|c| c.name)
        .filter(|c| !mutable.contains(c))
        .collect::<Vec<_>>()
        .join(",");
    if pg {
        ddl.push_str(&format!("DROP TRIGGER IF EXISTS trg_origin ON public.{n};
CREATE TRIGGER trg_origin BEFORE UPDATE OF {origin} OR DELETE ON public.{n} FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
DROP TRIGGER IF EXISTS trg_final ON public.{n};
CREATE TRIGGER trg_final BEFORE UPDATE ON public.{n} FOR EACH ROW WHEN ({frozen}) EXECUTE FUNCTION axioma.fn_worm_append_only_guard();\n"));
    } else {
        for (suffix, event, condition) in [
            ("origin", format!("UPDATE OF {origin}"), String::new()),
            ("del", "DELETE".into(), String::new()),
            ("final", "UPDATE".into(), format!(" WHEN {frozen}")),
        ] {
            ddl.push_str(&format!("CREATE TRIGGER IF NOT EXISTS trg_{n}_{suffix} BEFORE {event} ON {n}{condition} BEGIN SELECT RAISE(ABORT,'ERR_STOCK_IMMUTABLE'); END;\n"));
        }
    }
}
