//! Single-source PG 19 & SQLite STRICT table definitions for RU VAT 2026 operational books (`PP No. 26`).

use crate::{
    ColumnSpec as C, DualDbDdlCompiler, IndexSpec, LogicalType as T, MutabilityPolicy as Policy,
    RlsConfig, SchemaGenError, TableSpec,
};
use T::{
    BoolFlag as Bool, BusinessDate as Date, CanonicalText as Text, MoneyMinorI64 as Minor,
    PrefixedUlid as Id, SignedJcsText as Jcs, UnixEpochMsI64 as Int,
};

// The same named predicate is installed in fresh stores and by the PG forward upgrade.
macro_rules! advance_original_constraint {
    () => {
        "CONSTRAINT ru_vat_advance_original_check CHECK (orig_vat_minor > 0 OR (orig_vat_minor = 0 AND ledger_kind = 'RECEIVED_76AV' AND open_item_id IS NOT NULL))"
    };
}

/// Exact linked-received CHECK expected in an installed advance ledger.
pub const ADVANCE_ORIGINAL_CONSTRAINT: &str = advance_original_constraint!();

pub(crate) const fn req(n: &'static str, ty: T) -> C {
    C::not_null(n, ty)
}
pub(crate) const fn opt(n: &'static str, ty: T) -> C {
    C::nullable(n, ty)
}
const fn zmin(n: &'static str) -> C {
    C::not_null(n, Minor).with_default("0", "0")
}
pub(crate) const fn ccy() -> C {
    C::not_null("currency_code", Text)
        .with_default("'RUB'", "'RUB'")
        .with_check("length(currency_code) = 3")
}
fn idx(
    name: &'static str,
    columns: Vec<&'static str>,
    unique: bool,
    where_clause: Option<&'static str>,
) -> IndexSpec {
    IndexSpec {
        name,
        columns,
        unique,
        where_clause,
    }
}
pub(crate) fn uq(n: &'static str, c: Vec<&'static str>) -> IndexSpec {
    idx(n, c, true, None)
}
pub(crate) fn ix(n: &'static str, c: Vec<&'static str>) -> IndexSpec {
    idx(n, c, false, None)
}
pub(crate) fn uqw(n: &'static str, c: Vec<&'static str>, w: &'static str) -> IndexSpec {
    idx(n, c, true, Some(w))
}
pub(crate) fn tbl(
    name: &'static str,
    rest: Vec<C>,
    mutability: Policy,
    indexes: Vec<IndexSpec>,
) -> TableSpec {
    let mut columns = vec![req("id", Id), req("org_id", Id)];
    columns.extend(rest);
    TableSpec {
        schema: "public",
        name,
        columns,
        primary_key: vec!["org_id", "id"],
        mutability,
        rls: RlsConfig::tenant(),
        indexes,
    }
}

fn book_tbl(
    name: &'static str,
    idem_ix: &'static str,
    period_ix: &'static str,
    mid_cols: Vec<C>,
    lookup_indexes: Vec<IndexSpec>,
) -> TableSpec {
    let mut cols = vec![
        req("filing_unit_id", Id),
        req("vat_period", Text).with_check("length(vat_period) = 7"),
        req("sheet_kind", Text)
            .with_default("'main'", "'main'")
            .with_check("sheet_kind IN ('main', 'additional_sheet')"),
        req("supplement_no", Int)
            .with_default("0", "0")
            .with_check("supplement_no >= 0"),
        req("kvo_code", Text),
    ];
    cols.extend(mid_cols);
    cols.extend([
        req("source_entry_id", Id),
        req("allocation_key", Text).with_default("'__DIRECT__'", "'__DIRECT__'"),
        opt("corrects_row_id", Id),
        req("created_at_ms", Int),
    ]);
    let idem_cols = vec![
        "org_id",
        "filing_unit_id",
        "vat_period",
        "sheet_kind",
        "supplement_no",
        "source_entry_id",
        "allocation_key",
        "kvo_code",
    ];
    let p_cols = vec!["org_id", "filing_unit_id", "vat_period", "sheet_kind", "id"];
    let mut indexes = vec![uq(idem_ix, idem_cols), ix(period_ix, p_cols)];
    indexes.extend(lookup_indexes);
    tbl(name, cols, Policy::AppendOnlyWorm, indexes)
}

/// Ordered PostgreSQL 19 guards for `ru_vat_*` tables.
pub const PG_GUARDS: &str = concat!(include_str!("../sql/ru_vat_pg_guards.sql"), "\n");
/// Ordered SQLite STRICT guards for `ru_vat_*` tables.
pub const SQLITE_GUARDS: &str = concat!(include_str!("../sql/ru_vat_sqlite_guards.sql"), "\n");

/// Returns the operational VAT tables in FK dependency order.
#[must_use]
pub fn new_tables() -> Vec<TableSpec> {
    let mut_no_del = Policy::MutableTenant {
        allow_delete: false,
    };
    vec![
        tbl(
            "ru_vat_invoice",
            vec![
                req("tax_event_id", Id),
                req("direction", Text).with_check("direction IN ('ISSUED', 'RECEIVED')"),
                req("invoice_kind", Text).with_check(
                    "invoice_kind IN ('SHIPMENT_UPD1', 'ADVANCE_ASCHF', 'RATE_TOPUP_KSF', 'UKD_502', 'KSF', 'ISF', 'TAX_AGENT_161')",
                ),
                req("number", Text),
                req("invoice_date", Date),
                req("correction_no", Int).with_default("0", "0").with_check("correction_no >= 0"),
                opt("correction_date", Date),
                opt("orig_vat_invoice_id", Id),
                opt("tax_point_date_override", Date),
                req("counterparty_id", Id),
                opt("ip_ogrnip", Text),
                opt("ip_ogrnip_date", Date),
                req("line_5_payment_docs_jcs", Jcs).with_default("'[]'", "'[]'"),
                req("line_5a_shipping_docs_jcs", Jcs).with_default("'[]'", "'[]'"),
                req("line_5b_advance_sf_jcs", Jcs).with_default("'[]'", "'[]'"),
                ccy(),
                req("net_minor", Minor),
                req("vat_minor", Minor),
                req("gross_minor", Minor),
                req("no_partial_split", Bool).with_default("FALSE", "0"),
                req("created_at_ms", Int),
            ],
            Policy::AppendOnlyWorm,
            vec![
                uq("ru_vat_invoice_org_doc_uq", vec!["org_id", "direction", "counterparty_id", "number", "invoice_date", "correction_no"]),
                ix("ru_vat_invoice_org_date_idx", vec!["org_id", "direction", "invoice_date", "id"]),
            ],
        ),
        book_tbl(
            "ru_vat_purchase_book",
            "ru_vat_purchase_book_idem_uq",
            "ru_vat_purchase_book_period_idx",
            vec![
                req("vat_invoice_id", Id),
                opt("col_7a_shipment_sf_ref", Text),
                req("seller_party_id", Id),
                req("accepted_on_date", Date),
                ccy(),
                req("purchase_gross_minor", Minor),
                req("deductible_vat_minor", Minor),
                req("rnpt_trace_jcs", Jcs).with_default("'[]'", "'[]'"),
            ],
            vec![
                ix("ru_vat_purchase_book_invoice_idx", vec!["org_id", "vat_invoice_id"]),
                ix("ru_vat_purchase_book_source_idx", vec!["org_id", "source_entry_id"]),
            ],
        ),
        book_tbl(
            "ru_vat_sales_book",
            "ru_vat_sales_book_idem_uq",
            "ru_vat_sales_book_period_idx",
            [
                opt("vat_invoice_id", Id),
                opt("col_11a_advance_sf_line5b", Text),
                opt("buyer_party_id", Id),
                ccy(),
                req("sales_gross_minor", Minor),
            ]
            .into_iter()
            .chain(
                [
                    "base_22_minor", "vat_22_minor", "base_10_minor", "vat_10_minor",
                    "base_7_minor", "vat_7_minor", "base_5_minor", "vat_5_minor",
                    "base_0_minor", "col_14a_pre2026_base_minor", "col_17a_pre2026_vat20_minor",
                    "rnpt_trace_cost_minor",
                ]
                .into_iter()
                .map(zmin),
            )
            .collect(),
            vec![],
        ),
        tbl(
            "ru_vat_book_line_rate",
            vec![
                req("book_kind", Text).with_check("book_kind IN ('SALES', 'PURCHASE')"),
                opt("sales_book_id", Id),
                opt("purchase_book_id", Id),
                req("vat_rate_code", Text).with_check(
                    "vat_rate_code IN ('22', '22/122', '20', '20/120', '10', '10/110', '7', '7/107', '5', '5/105', '0', 'WITHOUT_VAT')",
                ),
                ccy(),
                req("base_minor", Minor),
                req("vat_minor", Minor),
                req("created_at_ms", Int),
            ],
            Policy::AppendOnlyWorm,
            vec![
                uqw("ru_vat_book_line_rate_sales_uq", vec!["org_id", "sales_book_id", "vat_rate_code"], "sales_book_id IS NOT NULL"),
                uqw("ru_vat_book_line_rate_purch_uq", vec!["org_id", "purchase_book_id", "vat_rate_code"], "purchase_book_id IS NOT NULL"),
            ],
        ),
        tbl(
            "ru_vat_deduction_cap",
            vec![
                req("vat_invoice_id", Id),
                ccy(),
                req("orig_vat_minor", Minor).with_check("orig_vat_minor > 0"),
                zmin("cum_deducted_minor").with_check("cum_deducted_minor >= 0"),
                req("window_expires_on", Date),
                req("no_partial_split", Bool).with_default("FALSE", "0"),
                req("updated_at_ms", Int),
            ],
            mut_no_del,
            vec![uq("ru_vat_deduction_cap_invoice_uq", vec!["org_id", "vat_invoice_id"])],
        ),
        tbl(
            "ru_vat_advance_ledger",
            vec![
                req("ledger_kind", Text).with_check("ledger_kind IN ('RECEIVED_76AV', 'ISSUED_76VA')"),
                req("vat_invoice_id", Id),
                opt("open_item_id", Id),
                req("party_id", Id),
                ccy(),
                req("orig_vat_minor", Minor),
                req("open_vat_minor", Minor).with_check("open_vat_minor >= 0"),
                req("updated_at_ms", Int),
            ],
            mut_no_del,
            vec![
                uq("ru_vat_advance_ledger_inv_uq", vec!["org_id", "ledger_kind", "vat_invoice_id"]),
                uqw("ru_vat_advance_item_uq", vec!["org_id", "ledger_kind", "open_item_id"], "open_item_id IS NOT NULL"),
                ix("ru_vat_advance_ledger_party_idx", vec!["org_id", "ledger_kind", "party_id", "open_vat_minor"]),
            ],
        ),
        // The row id is the consumed settlement leg. One leg can fund one purchase-book deduction.
        tbl(
            "ru_vat_advance_clear",
            vec![req("purchase_book_id", Id)],
            Policy::AppendOnlyWorm,
            vec![uq("ru_vat_advance_clear_purchase_uq", vec!["org_id", "purchase_book_id"])],
        ),
        tbl(
            "ru_vat_separate_prop",
            vec![
                req("vat_period", Text).with_check("length(vat_period) = 7"),
                opt("stage_6v_snap_id", Id),
                ccy(),
                req("exp_total_minor", Minor).with_check("exp_total_minor >= 0"),
                req("exp_exempt_minor", Minor).with_check("exp_exempt_minor >= 0"),
                req("ratio_exempt_ppm", Int).with_check("ratio_exempt_ppm BETWEEN 0 AND 1000000"),
                req("is_within_5pct_barrier", Bool),
                req("deductible_share_nano", Int).with_check("deductible_share_nano BETWEEN 0 AND 1000000000"),
                req("pool_19_total_minor", Minor).with_check("pool_19_total_minor >= 0"),
                req("vat_deducted_minor", Minor).with_check("vat_deducted_minor >= 0"),
                req("vat_to_cost_minor", Minor).with_check("vat_to_cost_minor >= 0"),
                opt("adjustment_entry_id", Id),
                req("created_at_ms", Int),
            ],
            Policy::AppendOnlyWorm,
            vec![ix("ru_vat_separate_prop_period_idx", vec!["org_id", "vat_period", "created_at_ms", "id"])],
        ),
    ]
}

pub(crate) fn extend(specs: &mut Vec<TableSpec>) {
    specs.extend(new_tables());
}

pub(crate) fn foreign_keys(table: &str) -> &'static str {
    match table {
        "ru_vat_invoice" => {
            ",\n    FOREIGN KEY (org_id, tax_event_id) REFERENCES tax_event (org_id, id) ON DELETE RESTRICT,\n    FOREIGN KEY (org_id, counterparty_id) REFERENCES party_party (org_id, id) ON DELETE RESTRICT,\n    FOREIGN KEY (org_id, orig_vat_invoice_id) REFERENCES ru_vat_invoice (org_id, id) ON DELETE RESTRICT"
        }
        "ru_vat_purchase_book" => {
            ",\n    FOREIGN KEY (org_id, filing_unit_id) REFERENCES tax_filing_unit (org_id, id) ON DELETE RESTRICT,\n    FOREIGN KEY (org_id, vat_invoice_id) REFERENCES ru_vat_invoice (org_id, id) ON DELETE RESTRICT,\n    FOREIGN KEY (org_id, seller_party_id) REFERENCES party_party (org_id, id) ON DELETE RESTRICT,\n    FOREIGN KEY (org_id, source_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT,\n    FOREIGN KEY (org_id, corrects_row_id) REFERENCES ru_vat_purchase_book (org_id, id) ON DELETE RESTRICT"
        }
        "ru_vat_sales_book" => {
            ",\n    FOREIGN KEY (org_id, filing_unit_id) REFERENCES tax_filing_unit (org_id, id) ON DELETE RESTRICT,\n    FOREIGN KEY (org_id, vat_invoice_id) REFERENCES ru_vat_invoice (org_id, id) ON DELETE RESTRICT,\n    FOREIGN KEY (org_id, buyer_party_id) REFERENCES party_party (org_id, id) ON DELETE RESTRICT,\n    FOREIGN KEY (org_id, source_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT,\n    FOREIGN KEY (org_id, corrects_row_id) REFERENCES ru_vat_sales_book (org_id, id) ON DELETE RESTRICT"
        }
        "ru_vat_book_line_rate" => {
            ",\n    FOREIGN KEY (org_id, sales_book_id) REFERENCES ru_vat_sales_book (org_id, id) ON DELETE RESTRICT,\n    FOREIGN KEY (org_id, purchase_book_id) REFERENCES ru_vat_purchase_book (org_id, id) ON DELETE RESTRICT"
        }
        "ru_vat_deduction_cap" => {
            ",\n    FOREIGN KEY (org_id, vat_invoice_id) REFERENCES ru_vat_invoice (org_id, id) ON DELETE RESTRICT"
        }
        "ru_vat_advance_ledger" => {
            ",\n    FOREIGN KEY (org_id, vat_invoice_id) REFERENCES ru_vat_invoice (org_id, id) ON DELETE RESTRICT,\n    FOREIGN KEY (org_id, party_id) REFERENCES party_party (org_id, id) ON DELETE RESTRICT,\n    FOREIGN KEY (org_id, open_item_id) REFERENCES fin_open_item (org_id, id) ON DELETE RESTRICT"
        }
        "ru_vat_advance_clear" => {
            ",\n    FOREIGN KEY (org_id, id) REFERENCES fin_settlement_leg (org_id, id) ON DELETE RESTRICT,\n    FOREIGN KEY (org_id, purchase_book_id) REFERENCES ru_vat_purchase_book (org_id, id) ON DELETE RESTRICT"
        }
        "ru_vat_separate_prop" => {
            ",\n    FOREIGN KEY (org_id, stage_6v_snap_id) REFERENCES tax_vat_170_proportion_snap (org_id, id) ON DELETE RESTRICT,\n    FOREIGN KEY (org_id, adjustment_entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT"
        }
        _ => "",
    }
}

pub(crate) fn pg_table_checks(table: &str) -> &'static str {
    match table {
        "ru_vat_invoice" => ",\n    CHECK (net_minor + vat_minor = gross_minor)",
        "ru_vat_purchase_book" | "ru_vat_sales_book" => {
            ",\n    CHECK ((sheet_kind = 'main' AND supplement_no = 0) OR (sheet_kind = 'additional_sheet' AND supplement_no >= 1))"
        }
        "ru_vat_book_line_rate" => {
            ",\n    CHECK ((book_kind = 'SALES' AND sales_book_id IS NOT NULL AND purchase_book_id IS NULL) OR (book_kind = 'PURCHASE' AND purchase_book_id IS NOT NULL AND sales_book_id IS NULL))"
        }
        "ru_vat_deduction_cap" => {
            ",\n    CHECK (cum_deducted_minor <= orig_vat_minor),\n    CHECK (NOT no_partial_split OR cum_deducted_minor = 0 OR cum_deducted_minor = orig_vat_minor)"
        }
        "ru_vat_advance_ledger" => concat!(
            ",\n    CHECK (open_vat_minor <= orig_vat_minor),\n    ",
            advance_original_constraint!()
        ),
        "ru_vat_separate_prop" => {
            ",\n    CHECK (exp_exempt_minor <= exp_total_minor),\n    CHECK (vat_deducted_minor + vat_to_cost_minor = pool_19_total_minor)"
        }
        _ => "",
    }
}

pub(crate) fn sqlite_table_checks(table: &str) -> &'static str {
    if table == "ru_vat_deduction_cap" {
        ",\n    CHECK (cum_deducted_minor <= orig_vat_minor),\n    CHECK (no_partial_split = 0 OR cum_deducted_minor = 0 OR cum_deducted_minor = orig_vat_minor)"
    } else {
        pg_table_checks(table)
    }
}

/// Returns true iff `name` is a RU VAT operational table.
#[must_use]
pub fn is_ru_vat_table(name: &str) -> bool {
    !foreign_keys(name).is_empty()
}

/// Migration target and the on-disk SQLite objects to restore when replacing the snapshot CHECK.
pub enum UpgradeTarget<'a> {
    /// Alter the existing PostgreSQL constraint under the migration transaction lock.
    Postgres,
    /// SQLite has no ALTER CHECK. Supply the snapshot table's indexes and triggers
    /// only when its DDL predates the elected barrier constraint.
    Sqlite {
        /// Existing index and trigger declarations in catalog order, or `None` on current stores.
        legacy_snapshot_objects: Option<&'a [String]>,
        /// Existing objects of the deployed positive-only advance ledger.
        legacy_advance_objects: Option<&'a [String]>,
    },
}

fn rebuild_sqlite_table(table: &TableSpec, objects: &[String]) -> Result<String, SchemaGenError> {
    let name = table.name;
    let cols = table
        .columns
        .iter()
        .map(|c| c.name)
        .collect::<Vec<_>>()
        .join(", ");
    // Copy before restoring any triggers: replaying rows must not advance CDC.
    let mut ddl = format!(
        "PRAGMA defer_foreign_keys=ON;\n\
         CREATE TABLE {name}_saved AS SELECT {cols} FROM {name};\n\
         DROP TABLE {name};\n{}\
         INSERT INTO {name} ({cols}) SELECT {cols} FROM {name}_saved;\n\
         DROP TABLE {name}_saved;\n",
        DualDbDdlCompiler::sqlite_table(table)?
    );
    for object in objects {
        ddl.push_str(object);
        ddl.push_str(";\n");
    }
    Ok(ddl)
}

/// Emits the snapshot constraint upgrade, operational tables, RLS and guards.
pub fn upgrade_sql(target: UpgradeTarget<'_>) -> Result<String, SchemaGenError> {
    let postgres = matches!(target, UpgradeTarget::Postgres);
    let mut sql = match target {
        UpgradeTarget::Postgres => format!(
            "DO $vat$ BEGIN
             IF EXISTS (SELECT 1 FROM pg_constraint
                 WHERE conrelid='public.tax_vat_170_proportion_snap'::regclass
                   AND conname='tax_vat_170_proportion_snap_check' AND contype='c'
                   AND pg_get_constraintdef(oid) LIKE '%direct_exempt_cost_minor%'
                   AND pg_get_constraintdef(oid) LIKE '%barrier_5pct_passed%') THEN
                 ALTER TABLE public.tax_vat_170_proportion_snap
                     DROP CONSTRAINT tax_vat_170_proportion_snap_check, ADD {};
             END IF; END $vat$;\n{}",
            crate::month_close_tables::VAT_BARRIER_CHECK,
            format_args!(
                include_str!("../sql/ru_vat_pg_advance_upgrade.sql"),
                ADVANCE_ORIGINAL_CONSTRAINT
            )
        ),
        UpgradeTarget::Sqlite {
            legacy_snapshot_objects: Some(objects),
            ..
        } => rebuild_sqlite_table(&crate::month_close_tables::vat_snapshot(), objects)?,
        UpgradeTarget::Sqlite { .. } => String::new(),
    };
    for table in new_tables() {
        if table.name == "ru_vat_advance_ledger"
            && let UpgradeTarget::Sqlite {
                legacy_advance_objects: Some(objects),
                ..
            } = target
        {
            sql.push_str(&rebuild_sqlite_table(&table, objects)?);
        }
        let ddl = if postgres {
            DualDbDdlCompiler::compile_pg19(&table)?
        } else {
            DualDbDdlCompiler::compile_sqlite_strict(&table)?
        };
        if postgres && table.name == "ru_vat_advance_ledger" {
            // The baseline installer resets ACLs and policies. An installed ledger
            // keeps its relation and grants through the constraint-only upgrade.
            sql.push_str(
                "DO $install$ BEGIN IF to_regclass('public.ru_vat_advance_ledger') IS NULL THEN\n",
            );
            sql.push_str(&ddl);
            sql.push_str("END IF; END $install$;\n");
        } else {
            sql.push_str(&ddl);
            sql.push('\n');
        }
    }
    sql.push_str(if postgres { PG_GUARDS } else { SQLITE_GUARDS });
    Ok(sql)
}
