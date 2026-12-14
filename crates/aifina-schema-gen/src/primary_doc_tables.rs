//! Primary-document extension of the ledger document identity.
use crate::{
    ColumnSpec,
    LogicalType::{
        BusinessDate as Date, CanonicalText as Text, MoneyMinorI64 as Minor, PrefixedUlid as Id,
        QtyScaled11 as Scaled, UnixEpochMsI64 as Int,
    },
    MutabilityPolicy, TableSpec,
    dual_db_ddl_generator::{ix, opt, req, tbl, uq},
};

const HEADER: &str = "doc_primary_header";
const CASH: &str = "doc_primary_cash";
const LINE: &str = "doc_primary_line";
const ADVANCE: &str = "doc_advance_invoice_link";
const DEDUP: &str = "doc_primary_dedup_idx";
const TRACE: &str = "doc_line_marking_trace";

/// Compile the primary extension for a fresh or previously initialized data plane.
pub fn upgrade_sql(pg: bool) -> Result<String, crate::SchemaGenError> {
    tables()
        .iter()
        .map(if pg {
            crate::DualDbDdlCompiler::compile_pg19
        } else {
            crate::DualDbDdlCompiler::compile_sqlite_strict
        })
        .collect()
}

fn amounts(columns: &mut Vec<ColumnSpec>) {
    columns.extend([
        req("net_minor", Minor)
            .with_check("net_minor BETWEEN -999999999999999 AND 999999999999999"),
        req("vat_minor", Minor)
            .with_check("vat_minor BETWEEN -999999999999999 AND 999999999999999"),
        req("gross_minor", Minor)
            .with_check("gross_minor BETWEEN -999999999999999 AND 999999999999999"),
    ]);
}

pub(crate) fn tables() -> Vec<TableSpec> {
    let mut header = vec![
        req("primary_kind", Text).with_check("primary_kind IN ('UPD_503','UKD_502','ETRN')"),
        req("economic_date", Date),
        req("doc_signed_on", Date),
        opt("edo_received_on", Date).with_check("edo_received_on >= doc_signed_on"),
        opt("accepted_on", Date).with_check("accepted_on >= economic_date"),
        opt("buyer_accept_code", Text).with_check("buyer_accept_code IS NULL OR (buyer_accept_code IN ('1','2') AND accepted_on IS NOT NULL)"),
        req("currency_code", Text),
        req("minor_exponent", Int).with_check("minor_exponent BETWEEN 0 AND 4"),
    ];
    amounts(&mut header);
    let mut line = vec![
        req("document_id", Id),
        req("line_no", Int).with_check("line_no > 0"),
        req("qty_scaled_11", Scaled),
        req("price_scaled_11", Scaled).with_check("price_scaled_11 >= '0'"),
        opt("accepted_qty_scaled_11", Scaled),
        req("rate_num", Int).with_check("rate_num >= 0"),
        req("rate_den", Int).with_check("rate_den > 0"),
        req("rounding_mode", Text).with_check(
            "rounding_mode IN ('HALF_UP','HALF_EVEN','FLOOR','CEIL','WHOLE_UNIT_HALF_UP')",
        ),
    ];
    amounts(&mut line);
    let policy = MutabilityPolicy::MutableTenant { allow_delete: true };
    vec![
        tbl(HEADER, header, policy, vec![]),
        tbl(
            CASH,
            vec![
                req("agreement_id", Id),
                opt("paid_minor", Minor).with_check("paid_minor > 0"),
            ],
            MutabilityPolicy::MutableTenant {
                allow_delete: false,
            },
            vec![ix(
                "doc_primary_cash_agreement_idx",
                vec!["org_id", "agreement_id"],
            )],
        ),
        crate::rls_manifest::tables::parties_and_documents::supplier_item_map(),
        tbl(
            DEDUP,
            vec![
                req("supplier_party_id", Id),
                req("document_number", Text).with_check("length(trim(document_number)) > 0"),
                req("document_date", Date),
                req("currency_code", Text),
                req("gross_minor", Minor),
                req("line_count", Int).with_check("line_count >= 0"),
                req("original_source", Text).with_check("original_source IN ('SCAN','EDO')"),
                req("deal_fingerprint_sha256", Text)
                    .with_check("length(deal_fingerprint_sha256) = 64"),
            ],
            policy,
            vec![
                ix(
                    "doc_primary_fingerprint_idx",
                    vec!["org_id", "deal_fingerprint_sha256"],
                ),
                ix(
                    "doc_primary_supplier_date_idx",
                    vec![
                        "org_id",
                        "supplier_party_id",
                        "document_number",
                        "currency_code",
                        "document_date",
                    ],
                ),
            ],
        ),
        tbl(
            LINE,
            line,
            policy,
            vec![uq(
                "doc_primary_line_no_uq",
                vec!["org_id", "document_id", "line_no"],
            )],
        ),
        tbl(
            ADVANCE,
            vec![
                req("document_id", Id),
                req("advance_invoice_id", Id).with_check("advance_invoice_id <> document_id"),
                req("link_no", Int).with_check("link_no > 0"),
                req("invoice_number", Text).with_check("length(trim(invoice_number)) > 0"),
                req("invoice_date", Date),
            ],
            policy,
            vec![
                uq(
                    "doc_advance_invoice_uq",
                    vec!["org_id", "document_id", "advance_invoice_id"],
                ),
                uq(
                    "doc_advance_link_no_uq",
                    vec!["org_id", "document_id", "link_no"],
                ),
            ],
        ),
        tbl(
            TRACE,
            vec![
                req("line_id", Id),
                req("trace_no", Int).with_check("trace_no > 0"),
                req("code", Text).with_check("length(trim(code)) > 0"),
            ],
            policy,
            vec![uq(
                "doc_marking_no_uq",
                vec!["org_id", "line_id", "trace_no"],
            )],
        ),
    ]
}

pub(crate) fn append_constraints(table: &str, ddl: &mut String) {
    let parent = match table {
        "doc_supplier_item_map" | DEDUP => {
            "FOREIGN KEY (org_id, supplier_party_id) REFERENCES party_party (org_id, id)"
        }
        CASH => {
            "FOREIGN KEY (org_id, id) REFERENCES doc_primary_header (org_id, id),
    FOREIGN KEY (org_id, agreement_id) REFERENCES cat_contract (org_id, id)"
        }
        HEADER => "FOREIGN KEY (org_id, id) REFERENCES doc_header (org_id, id)",
        LINE | ADVANCE => {
            "FOREIGN KEY (org_id, document_id) REFERENCES doc_primary_header (org_id, id)"
        }
        TRACE => "FOREIGN KEY (org_id, line_id) REFERENCES doc_primary_line (org_id, id)",
        _ => return,
    };
    ddl.push_str(",\n    FOREIGN KEY (org_id) REFERENCES core_organization (id),\n    ");
    ddl.push_str(parent);
    if table == DEDUP {
        ddl.push_str(",\n    FOREIGN KEY (org_id, id) REFERENCES doc_primary_header (org_id, id)");
    }
    if matches!(table, HEADER | DEDUP) {
        ddl.push_str(",\n    FOREIGN KEY (currency_code) REFERENCES ref_currency (code)");
    }
    if table == ADVANCE {
        ddl.push_str(
            ",\n    FOREIGN KEY (org_id, advance_invoice_id) REFERENCES doc_header (org_id, id)",
        );
    }
    if matches!(table, HEADER | LINE) {
        ddl.push_str(",\n    CHECK (net_minor + vat_minor = gross_minor)");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DualDbDdlCompiler, SchemaGenError, baseline_table_specs};

    #[test]
    fn ocr_schema_gen_supplier_map_and_dedup_ddl() -> Result<(), SchemaGenError> {
        let baseline = baseline_table_specs();
        for table in ["doc_supplier_item_map", DEDUP] {
            let spec = baseline
                .iter()
                .find(|t| t.name == table)
                .expect("registered OCR table");
            let pg = DualDbDdlCompiler::compile_pg19(spec)?;
            let sqlite = DualDbDdlCompiler::compile_sqlite_strict(spec)?;
            assert!(sqlite.contains(") STRICT;"));
            assert!(pg.contains(&format!(
                "CALL axioma.install_paired_force_rls('public', '{table}', 'org_id'"
            )));
            for ddl in [pg, sqlite] {
                assert!(ddl.contains(
                    "FOREIGN KEY (org_id, supplier_party_id) REFERENCES party_party (org_id, id)"
                ));
                if table == DEDUP {
                    assert!(ddl.contains("doc_primary_fingerprint_idx"));
                    assert!(ddl.contains("(org_id, deal_fingerprint_sha256)"));
                } else {
                    assert!(ddl.contains(
                        "CREATE UNIQUE INDEX IF NOT EXISTS doc_supplier_item_map_alias_uq"
                    ));
                    assert!(ddl.contains(
                        "(org_id, supplier_party_id, raw_name_blake3_hex, okei_group_code)"
                    ));
                }
            }
        }
        let installer = include_str!(
            "../../../infra/pg19/migrations/0002_8guc_initplan_helpers_and_paired_rls_installer.sql"
        );
        assert!(installer.contains("AS RESTRICTIVE FOR ALL TO axioma_app"));
        assert!(installer.contains("AS PERMISSIVE FOR INSERT TO axioma_app"));
        assert!(installer.contains("ALTER TABLE %s FORCE ROW LEVEL SECURITY"));
        Ok(())
    }

    #[test]
    fn primary_doc_ddl_and_rls_smoke() -> Result<(), SchemaGenError> {
        let baseline = baseline_table_specs();
        for (table, parent) in [
            (
                HEADER,
                "FOREIGN KEY (org_id, id) REFERENCES doc_header (org_id, id)",
            ),
            (
                CASH,
                "FOREIGN KEY (org_id, id) REFERENCES doc_primary_header (org_id, id)",
            ),
            (
                LINE,
                "FOREIGN KEY (org_id, document_id) REFERENCES doc_primary_header (org_id, id)",
            ),
            (
                ADVANCE,
                "FOREIGN KEY (org_id, document_id) REFERENCES doc_primary_header (org_id, id)",
            ),
            (
                TRACE,
                "FOREIGN KEY (org_id, line_id) REFERENCES doc_primary_line (org_id, id)",
            ),
        ] {
            let spec = baseline
                .iter()
                .find(|t| t.name == table)
                .expect("registered primary-document table");
            let pg = DualDbDdlCompiler::compile_pg19(spec)?;
            let sqlite = DualDbDdlCompiler::compile_sqlite_strict(spec)?;
            for ddl in [&pg, &sqlite] {
                assert!(ddl.contains("FOREIGN KEY (org_id) REFERENCES core_organization (id)"));
                assert!(ddl.contains(parent));
                if table == CASH {
                    assert!(ddl.contains(
                        "FOREIGN KEY (org_id, agreement_id) REFERENCES cat_contract (org_id, id)"
                    ));
                }
                if matches!(table, HEADER | LINE) {
                    assert!(ddl.contains("CHECK (net_minor + vat_minor = gross_minor)"));
                }
                if table == ADVANCE {
                    assert!(ddl.contains("FOREIGN KEY (org_id, advance_invoice_id) REFERENCES doc_header (org_id, id)"));
                }
            }
            assert!(sqlite.contains(") STRICT;"));
            assert!(pg.contains(&format!(
                "CALL axioma.install_paired_force_rls('public', '{table}', 'org_id'"
            )));
            // The forward cash extension is absent from both published baselines.
            // Check its contract independently of the compiler used by the installer.
            if table == CASH {
                for (ddl, prefix, amount) in [(&pg, "public.", "BIGINT"), (&sqlite, "", "INTEGER")]
                {
                    assert!(ddl.contains(&format!("paid_minor {amount} CHECK (paid_minor > 0)")));
                    assert!(ddl.contains(&format!(
                        "CREATE INDEX IF NOT EXISTS doc_primary_cash_agreement_idx ON {prefix}doc_primary_cash (org_id, agreement_id);"
                    )));
                }
                assert!(pg.contains(
                    "install_paired_force_rls('public', 'doc_primary_cash', 'org_id', NULL, NULL, false, false, false)"
                ));
            }
            if table == LINE {
                for col in ["qty_scaled_11", "price_scaled_11"] {
                    assert!(pg.contains(&format!("{col} NUMERIC(28, 0) NOT NULL")));
                    assert!(sqlite.contains(&format!("{col} TEXT NOT NULL COLLATE BINARY")));
                    assert!(sqlite.contains(&format!("length({col}) BETWEEN 1 AND 28")));
                }
            }
        }
        let installer = include_str!(
            "../../../infra/pg19/migrations/0002_8guc_initplan_helpers_and_paired_rls_installer.sql"
        );
        for policy in [
            "ALTER TABLE %s FORCE ROW LEVEL SECURITY",
            "AS RESTRICTIVE FOR ALL TO axioma_app",
            "AS PERMISSIVE FOR SELECT TO axioma_app",
            "AS PERMISSIVE FOR INSERT TO axioma_app",
        ] {
            assert!(installer.contains(policy));
        }
        Ok(())
    }
}
