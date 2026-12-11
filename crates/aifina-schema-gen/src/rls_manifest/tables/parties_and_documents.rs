use super::*;
use crate::dual_db_ddl_generator::{req, tbl, uq};

pub(in super::super) fn party_doc_ext_imp_tables() -> Vec<TableSpec> {
    let mut_no_del = MutabilityPolicy::MutableTenant {
        allow_delete: false,
    };
    let mut_del = MutabilityPolicy::MutableTenant { allow_delete: true };

    vec![
        std_tenant(
            "party_party",
            vec![
                col("kind", LogicalType::CanonicalText),
                col("name", LogicalType::CanonicalText),
                col("name_sort_key", LogicalType::CanonicalText),
                col("ext", LogicalType::SignedJcsText),
                col("is_active", LogicalType::BoolFlag),
                col("is_folder", LogicalType::BoolFlag),
                opt("parent_id", LogicalType::PrefixedUlid),
                col("hierarchy_path", LogicalType::CanonicalText),
                opt("pii_subject_id", LogicalType::PrefixedUlid),
                opt("dedup_fingerprint", LogicalType::CanonicalText),
            ],
            mut_no_del,
            RlsConfig::tenant(),
            vec![IndexSpec {
                name: "party_party_org_sort_idx",
                columns: vec!["org_id", "name_sort_key", "id"],
                unique: false,
                where_clause: None,
            }],
        ),
        std_global(
            "party_identifier_scheme",
            vec![
                col("scheme_key", LogicalType::CanonicalText),
                col("validation", LogicalType::CanonicalText),
            ],
            vec![IndexSpec {
                name: "party_identifier_scheme_key_uq",
                columns: vec!["scheme_key"],
                unique: true,
                where_clause: None,
            }],
        ),
        std_tenant(
            "party_identifier",
            vec![
                col("party_id", LogicalType::PrefixedUlid),
                col("scheme_id", LogicalType::PrefixedUlid),
                col("value", LogicalType::CanonicalText),
                col("source", LogicalType::CanonicalText),
                col("valid_from", LogicalType::UnixEpochMsI64),
                opt("valid_to", LogicalType::UnixEpochMsI64),
                col("recorded_at", LogicalType::UnixEpochMsI64),
                opt("superseded_by_id", LogicalType::PrefixedUlid),
                opt("superseded_at", LogicalType::UnixEpochMsI64),
            ],
            MutabilityPolicy::TemporalSupersedeOnly {
                scope_key_col: "party_id",
                valid_from_col: "valid_from",
                valid_to_col: "valid_to",
            },
            RlsConfig::tenant(),
            vec![],
        ),
        std_tenant(
            "party_industry_code",
            vec![
                col("party_id", LogicalType::PrefixedUlid),
                col("scheme_id", LogicalType::PrefixedUlid),
                col("code", LogicalType::CanonicalText),
                col("is_primary", LogicalType::BoolFlag),
            ],
            mut_del,
            RlsConfig::tenant(),
            vec![],
        ),
        std_tenant(
            "party_status",
            vec![
                col("party_id", LogicalType::PrefixedUlid),
                col("status_kind_id", LogicalType::PrefixedUlid),
                col("source", LogicalType::CanonicalText),
                col("valid_from", LogicalType::UnixEpochMsI64),
                opt("valid_to", LogicalType::UnixEpochMsI64),
                col("recorded_at", LogicalType::UnixEpochMsI64),
                opt("superseded_by_id", LogicalType::PrefixedUlid),
                opt("superseded_at", LogicalType::UnixEpochMsI64),
            ],
            MutabilityPolicy::TemporalSupersedeOnly {
                scope_key_col: "party_id",
                valid_from_col: "valid_from",
                valid_to_col: "valid_to",
            },
            RlsConfig::tenant(),
            vec![],
        ),
        std_tenant(
            "party_registration",
            vec![
                col("party_id", LogicalType::PrefixedUlid),
                col("jurisdiction_id", LogicalType::PrefixedUlid),
                col("valid_from", LogicalType::UnixEpochMsI64),
                opt("valid_to", LogicalType::UnixEpochMsI64),
                col("recorded_at", LogicalType::UnixEpochMsI64),
                opt("superseded_by_id", LogicalType::PrefixedUlid),
                opt("superseded_at", LogicalType::UnixEpochMsI64),
            ],
            MutabilityPolicy::TemporalSupersedeOnly {
                scope_key_col: "party_id",
                valid_from_col: "valid_from",
                valid_to_col: "valid_to",
            },
            RlsConfig::tenant(),
            vec![],
        ),
        std_tenant(
            "cat_contract",
            vec![
                col("party_id", LogicalType::PrefixedUlid),
                col("contract_number", LogicalType::CanonicalText),
                col("contract_date", LogicalType::BusinessDate),
                col("currency", LogicalType::CanonicalText),
                col("is_active", LogicalType::BoolFlag),
            ],
            mut_no_del,
            RlsConfig::tenant(),
            vec![],
        ),
        std_tenant(
            "ext_identity_link",
            vec![
                col("external_system", LogicalType::CanonicalText),
                col("external_id", LogicalType::CanonicalText),
                col("entity_kind", LogicalType::CanonicalText),
                col("internal_id", LogicalType::PrefixedUlid),
            ],
            mut_del,
            RlsConfig::tenant(),
            vec![IndexSpec {
                name: "ext_identity_link_uq",
                columns: vec!["org_id", "external_system", "external_id", "entity_kind"],
                unique: true,
                where_clause: None,
            }],
        ),
        // --- Documents ---
        std_tenant(
            "doc_document",
            vec![
                col("doc_type", LogicalType::CanonicalText),
                opt("doc_number", LogicalType::CanonicalText),
                col("doc_date", LogicalType::UnixEpochMsI64),
                col("economic_date", LogicalType::BusinessDate),
                opt("party_id", LogicalType::PrefixedUlid),
                opt("contract_id", LogicalType::PrefixedUlid),
                opt("direction_id", LogicalType::PrefixedUlid),
                col("status", LogicalType::CanonicalText),
                col("currency", LogicalType::CanonicalText),
                col("total_minor", LogicalType::MoneyMinorI64),
                col("total_tax_minor", LogicalType::MoneyMinorI64),
                opt("tax_calculation_id", LogicalType::PrefixedUlid),
                col("origin", LogicalType::CanonicalText),
                col("ext", LogicalType::SignedJcsText),
                opt("posted_at", LogicalType::UnixEpochMsI64),
                opt("posted_by", LogicalType::CanonicalText),
            ],
            mut_no_del,
            RlsConfig {
                tenant_scoped: true,
                org_column: "org_id",
                direction_column: Some("direction_id"),
                sensitive_column: None,
                allow_in_sandbox: false,
                shared_nullable_org: false,
                tenant_account_scoped: false,
            },
            vec![IndexSpec {
                name: "doc_document_org_dir_date_idx",
                columns: vec!["org_id", "direction_id", "economic_date", "id"],
                unique: false,
                where_clause: None,
            }],
        ),
        std_tenant(
            "doc_line",
            vec![
                col("document_id", LogicalType::PrefixedUlid),
                col("line_no", LogicalType::UnixEpochMsI64)
                    .with_check("line_no BETWEEN 1 AND 9000"),
                opt("product_ref", LogicalType::CanonicalText),
                col("qty_scaled11", LogicalType::QtyScaled11),
                col("price_minor", LogicalType::MoneyMinorI64),
                col("amount_minor", LogicalType::MoneyMinorI64),
                opt("tax_rule_version_id", LogicalType::PrefixedUlid),
                col("tax_amount_minor", LogicalType::MoneyMinorI64),
                col("ext", LogicalType::SignedJcsText),
            ],
            mut_del,
            RlsConfig::tenant(),
            vec![IndexSpec {
                name: "doc_line_org_document_idx",
                columns: vec!["org_id", "document_id", "line_no", "id"],
                unique: false,
                where_clause: None,
            }],
        ),
        std_tenant(
            "doc_draft_entry",
            vec![
                col("status", LogicalType::CanonicalText),
                col("source", LogicalType::CanonicalText),
                col("proposed_fields", LogicalType::SignedJcsText),
                col("revision", LogicalType::UnixEpochMsI64),
                opt("journal_entry_id", LogicalType::PrefixedUlid),
                opt("deal_fingerprint", LogicalType::CanonicalText),
                col("bec_quarantine_flag", LogicalType::BoolFlag),
            ],
            mut_del,
            RlsConfig::tenant(),
            vec![],
        ),
        std_tenant(
            "doc_attachment",
            vec![
                opt("document_id", LogicalType::PrefixedUlid),
                opt("draft_id", LogicalType::PrefixedUlid),
                col("s3_key", LogicalType::CanonicalText),
                col("sha256", LogicalType::CanonicalText),
                opt("ocr_result", LogicalType::SignedJcsText),
                opt("retention_until", LogicalType::UnixEpochMsI64),
                opt("legal_hold_category", LogicalType::CanonicalText),
                col("litigation_hold", LogicalType::BoolFlag),
            ],
            mut_no_del,
            RlsConfig::tenant(),
            vec![],
        ),
        // --- Ext & Import ---
        std_shared_temporal(
            "ext_field_def",
            vec![
                col("valid_from", LogicalType::UnixEpochMsI64),
                opt("valid_to", LogicalType::UnixEpochMsI64),
                col("recorded_at", LogicalType::UnixEpochMsI64),
                opt("superseded_by_id", LogicalType::PrefixedUlid),
                opt("superseded_at", LogicalType::UnixEpochMsI64),
                col("scope_key", LogicalType::CanonicalText),
                col("entity", LogicalType::CanonicalText),
                col("owner", LogicalType::CanonicalText),
                col("field_key", LogicalType::CanonicalText),
                col("value_type", LogicalType::CanonicalText),
                col("enum_values", LogicalType::SignedJcsText),
                col("indexed", LogicalType::BoolFlag),
                col("required", LogicalType::BoolFlag),
                col("label_i18n", LogicalType::SignedJcsText),
            ],
            "scope_key",
            vec![],
        ),
        std_global(
            "ext_plugin",
            vec![
                col("plugin_key", LogicalType::CanonicalText),
                col("version", LogicalType::CanonicalText),
                col("min_sdk_version", LogicalType::CanonicalText),
                col("manifest", LogicalType::SignedJcsText),
                col("status", LogicalType::CanonicalText),
                col("execution_tier", LogicalType::CanonicalText),
                col("kill_switch_revoked", LogicalType::BoolFlag),
            ],
            vec![],
        ),
        std_global(
            "ext_plugin_schema_version",
            vec![
                col("plugin_key", LogicalType::CanonicalText),
                col("schema_version", LogicalType::UnixEpochMsI64),
                col("applied_at", LogicalType::UnixEpochMsI64),
                col("migration_hash", LogicalType::CanonicalText),
            ],
            vec![],
        ),
        std_tenant(
            "ext_plugin_org",
            vec![
                col("plugin_key", LogicalType::CanonicalText),
                col("enabled", LogicalType::BoolFlag),
                opt("activated_by", LogicalType::CanonicalText),
                opt("config_jcs", LogicalType::SignedJcsText),
            ],
            mut_del,
            RlsConfig::tenant(),
            vec![],
        ),
        std_tenant(
            "imp_batch",
            vec![
                col("source", LogicalType::CanonicalText),
                col("status", LogicalType::CanonicalText),
                opt("archive_vaulter_ref", LogicalType::CanonicalText),
                opt("total_rows", LogicalType::UnixEpochMsI64),
                opt("donor_profile_jcs", LogicalType::SignedJcsText),
            ],
            mut_no_del,
            RlsConfig::tenant(),
            vec![],
        ),
        std_tenant(
            "imp_row",
            vec![
                col("batch_id", LogicalType::PrefixedUlid),
                col("raw", LogicalType::SignedJcsText),
                col("dedup_hash", LogicalType::CanonicalText),
                opt("bank_transaction_id", LogicalType::PrefixedUlid),
                col("is_sensitive", LogicalType::BoolFlag),
            ],
            mut_no_del,
            RlsConfig {
                tenant_scoped: true,
                org_column: "org_id",
                direction_column: None,
                sensitive_column: Some("is_sensitive"),
                allow_in_sandbox: false,
                shared_nullable_org: false,
                tenant_account_scoped: false,
            },
            vec![uq("imp_row_org_dedup_uq", vec!["org_id", "dedup_hash"])],
        ),
    ]
}

impl TableSpec {
    /// Tenant-local supplier aliases. Installed with the primary-document extension.
    pub(crate) fn supplier_item_map() -> Self {
        use LogicalType::{CanonicalText as Text, PrefixedUlid as Id};
        tbl(
            "doc_supplier_item_map",
            vec![
                req("supplier_party_id", Id),
                req("item_id", Id),
                opt("supplier_sku", Text),
                opt("gtin", Text),
                req("raw_name", Text),
                req("raw_name_blake3_hex", Text).with_check("length(raw_name_blake3_hex) = 64"),
                req("okei_group_code", Text).with_check("length(trim(okei_group_code)) > 0"),
            ],
            MutabilityPolicy::MutableTenant { allow_delete: true },
            vec![uq(
                "doc_supplier_item_map_alias_uq",
                vec![
                    "org_id",
                    "supplier_party_id",
                    "raw_name_blake3_hex",
                    "okei_group_code",
                ],
            )],
        )
    }
}

#[cfg(test)]
mod tests {
    use crate::{DualDbDdlCompiler, SchemaGenError};

    #[test]
    fn import_dedup_is_unique_within_the_tenant_on_both_engines() -> Result<(), SchemaGenError> {
        let spec = super::party_doc_ext_imp_tables()
            .into_iter()
            .find(|t| t.name == "imp_row")
            .expect("baseline import row");
        for (ddl, table) in [
            (DualDbDdlCompiler::compile_pg19(&spec)?, "public.imp_row"),
            (DualDbDdlCompiler::compile_sqlite_strict(&spec)?, "imp_row"),
        ] {
            assert!(ddl.contains(&format!("CREATE UNIQUE INDEX IF NOT EXISTS imp_row_org_dedup_uq ON {table} (org_id, dedup_hash)")));
        }
        Ok(())
    }
}
