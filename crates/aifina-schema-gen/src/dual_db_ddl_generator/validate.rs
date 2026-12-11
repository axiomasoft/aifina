//! Structural, mutability, RLS, namespace, and parity validation for [`TableSpec`].

use super::namespace::{classify_table_namespace, is_valid_sql_ident};
use super::parity::validate_parity_rules;
use super::{DualDbDdlCompiler, MutabilityPolicy, SchemaGenError, TableSpec};

impl DualDbDdlCompiler {
    /// Validates structural, Clean Core namespace, `SyncClass`, PII Vault, and parity invariants.
    pub fn validate(t: &TableSpec) -> Result<(), SchemaGenError> {
        if t.columns.is_empty() || t.primary_key.is_empty() {
            return Err(SchemaGenError::InvalidTableSpec {
                table: t.name.to_owned(),
                detail: "table must declare at least one column and primary key".to_owned(),
            });
        }
        let has_col = |name: &str| t.columns.iter().any(|c| c.name == name);
        for pk_col in &t.primary_key {
            if !has_col(pk_col) {
                return Err(SchemaGenError::InvalidTableSpec {
                    table: t.name.to_owned(),
                    detail: format!("primary key column `{pk_col}` missing from columns"),
                });
            }
        }
        if t.rls.tenant_scoped && !has_col(t.rls.org_column) {
            return Err(SchemaGenError::InvalidTableSpec {
                table: t.name.to_owned(),
                detail: format!("RLS org column `{}` missing from table", t.rls.org_column),
            });
        }
        if t.rls.shared_nullable_org {
            match t.columns.iter().find(|c| c.name == "org_id") {
                Some(col) if col.nullable => {}
                _ => {
                    return Err(SchemaGenError::InvalidTableSpec {
                        table: t.name.to_owned(),
                        detail: "shared_nullable_org requires nullable `org_id` column".to_owned(),
                    });
                }
            }
        }
        if let Some(dir_col) = t.rls.direction_column
            && !has_col(dir_col)
        {
            return Err(SchemaGenError::InvalidTableSpec {
                table: t.name.to_owned(),
                detail: format!("RLS direction column `{dir_col}` missing from table"),
            });
        }
        if let Some(sens_col) = t.rls.sensitive_column
            && !has_col(sens_col)
        {
            return Err(SchemaGenError::InvalidTableSpec {
                table: t.name.to_owned(),
                detail: format!("RLS sensitive column `{sens_col}` missing from table"),
            });
        }
        match t.mutability {
            MutabilityPolicy::DeferredSealHeader {
                seal_table,
                key_columns,
            } => {
                if !is_valid_sql_ident(seal_table) || key_columns.is_empty() {
                    return Err(SchemaGenError::InvalidTableSpec {
                        table: t.name.to_owned(),
                        detail:
                            "DeferredSealHeader requires valid seal_table and non-empty key_columns"
                                .to_owned(),
                    });
                }
                for key_col in key_columns {
                    let found = t.columns.iter().find(|c| c.name == *key_col);
                    if !matches!(found, Some(c) if !c.nullable) {
                        return Err(SchemaGenError::InvalidTableSpec {
                            table: t.name.to_owned(),
                            detail: format!("DeferredSealHeader requires NOT NULL `{key_col}`"),
                        });
                    }
                }
                if key_columns.contains(&"seal_entry_id")
                    && t.primary_key.as_slice() != ["org_id", "id"]
                {
                    return Err(SchemaGenError::InvalidTableSpec {
                        table: t.name.to_owned(),
                        detail: "DeferredSealHeader with `seal_entry_id` requires PRIMARY KEY (org_id, id)".to_owned(),
                    });
                }
            }
            MutabilityPolicy::LedgerSealedHeader => {
                let seal_col = t.columns.iter().find(|c| c.name == "seal_entry_id");
                if t.primary_key.as_slice() != ["org_id", "id"]
                    || !matches!(seal_col, Some(c) if !c.nullable)
                {
                    return Err(SchemaGenError::InvalidTableSpec {
                        table: t.name.to_owned(),
                        detail: "LedgerSealedHeader requires PRIMARY KEY (org_id, id) and NOT NULL `seal_entry_id`".to_owned(),
                    });
                }
            }
            MutabilityPolicy::TemporalSupersedeOnly {
                scope_key_col,
                valid_from_col,
                valid_to_col,
            } => {
                let scope_cols: Vec<&str> = scope_key_col
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect();
                if !has_col("superseded_by_id")
                    || !has_col("superseded_at")
                    || scope_cols.is_empty()
                    || scope_cols.iter().any(|c| !has_col(c))
                    || !has_col(valid_from_col)
                    || !has_col(valid_to_col)
                {
                    return Err(SchemaGenError::InvalidTableSpec {
                        table: t.name.to_owned(),
                        detail: "TemporalSupersedeOnly requires superseded_by_id, superseded_at, scope_key, valid_from, and valid_to columns".to_owned(),
                    });
                }
                if t.rls.tenant_scoped && t.primary_key.as_slice() != ["org_id", "id"] {
                    return Err(SchemaGenError::InvalidTableSpec {
                        table: t.name.to_owned(),
                        detail: "tenant TemporalSupersedeOnly requires composite PRIMARY KEY (org_id, id)".to_owned(),
                    });
                }
            }
            MutabilityPolicy::AppendOnlyWorm | MutabilityPolicy::MutableTenant { .. } => {}
        }
        classify_table_namespace(t.name)?;
        validate_parity_rules(t)?;
        Ok(())
    }
}
