use super::*;

pub(super) fn scan_sql_file(
    rel: &str,
    path: &Path,
    patterns: &CompiledPatterns,
    hits: &mut Vec<LintHit>,
) -> Result<(), CiError> {
    let content = read_utf8_file(path)?;
    let is_sqlite = content.contains("STRICT;")
        || content.contains("STRICT, WITHOUT ROWID")
        || rel.contains("0004_");

    let mut tenant_tables: Vec<(usize, String)> = Vec::new();
    let mut current_table: Option<(usize, String, bool, bool)> = None;

    for (idx, raw_line) in content.lines().enumerate() {
        let line_num = idx + 1;
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with("--") {
            continue;
        }
        let code_part = raw_line.split_once("--").map_or(raw_line, |(c, _)| c);

        if patterns.sql_autoincrement.is_match(code_part) {
            hits.push(LintHit {
                line: u32::try_from(line_num).unwrap_or(1),
                relative_file: rel.to_owned(),
                rule_code: "L04".to_owned(),
                message: "AUTOINCREMENT is forbidden; use PrefixedUlid".to_owned(),
            });
        }
        if patterns.sql_temporal_dml.is_match(code_part) {
            hits.push(LintHit {
                line: u32::try_from(line_num).unwrap_or(1),
                relative_file: rel.to_owned(),
                rule_code: "L04".to_owned(),
                message: "direct UPDATE/DELETE on WORM/temporal ledger table is forbidden"
                    .to_owned(),
            });
        }
        if patterns.sql_guard_select_downgrade.is_match(code_part) {
            hits.push(LintHit {
                line: u32::try_from(line_num).unwrap_or(1),
                relative_file: rel.to_owned(),
                rule_code: "L15".to_owned(),
                message: "axioma_ledger_guard policy `axg_guard_scope` MUST be `FOR ALL`, never downgraded (`M13`)".to_owned(),
            });
        }

        if let Some(caps) = patterns.sql_create_table.captures(code_part) {
            let schema = caps.get(1).map(|m| m.as_str().to_ascii_lowercase());
            let tbl = caps
                .get(2)
                .map(|m| m.as_str().to_owned())
                .unwrap_or_default();
            let is_control_plane = schema.as_deref() == Some("aifina_cp");
            current_table = Some((line_num, tbl, false, is_control_plane));
        }
        if let Some((start_line, ref tbl, ref mut has_org_id, is_control_plane)) = current_table {
            let low = code_part.to_ascii_lowercase();
            if tbl.contains("tax_rule") && patterns.sql_rounding_default.is_match(code_part) {
                hits.push(LintHit {
                    line: u32::try_from(line_num).unwrap_or(1),
                    relative_file: rel.to_owned(),
                    rule_code: "L02".to_owned(),
                    message: "`tax_rule.rounding_mode` MUST NOT have a SQL DEFAULT".to_owned(),
                });
            }
            if tbl.starts_with("fin_")
                || tbl.starts_with("tax_")
                || tbl.starts_with("sys_audit_")
                || tbl.starts_with("agt_")
                || tbl.starts_with("imp_")
            {
                let col_region = code_part
                    .split_once('(')
                    .map_or(code_part, |(_, after)| after);
                for seg in col_region.split(',') {
                    let first_tok = seg
                        .split_whitespace()
                        .next()
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    if PII_FIELD_NAMES.contains(&first_tok.as_str()) {
                        hits.push(LintHit {
                            line: u32::try_from(line_num).unwrap_or(1),
                            relative_file: rel.to_owned(),
                            rule_code: "L16".to_owned(),
                            message: format!("PII column `{first_tok}` forbidden in table `{tbl}`"),
                        });
                    }
                }
            }
            if low.contains("org_id") {
                *has_org_id = true;
            }
            if code_part.contains(';') {
                if *has_org_id && !is_sqlite && !is_control_plane {
                    tenant_tables.push((start_line, tbl.clone()));
                }
                current_table = None;
            }
        }
    }

    // L15: Check paired FORCE RLS on PG tenant tables (`org_id`)
    if !is_sqlite {
        let upper_content = content.to_ascii_uppercase();
        let compact_content: String = content.chars().filter(|c| !c.is_whitespace()).collect();
        for (tbl_line, tbl_name) in tenant_tables {
            let tbl_up = tbl_name.to_ascii_uppercase();
            let has_install = compact_content
                .contains(&format!("install_paired_force_rls('{tbl_name}'"))
                || compact_content
                    .contains(&format!("install_paired_force_rls('public','{tbl_name}'"))
                || compact_content.contains(&format!("install_paired_force_rls(\"{tbl_name}\""))
                || ((upper_content
                    .contains(&format!("ALTER TABLE {tbl_up} ENABLE ROW LEVEL SECURITY"))
                    || upper_content.contains(&format!(
                        "ALTER TABLE PUBLIC.{tbl_up} ENABLE ROW LEVEL SECURITY"
                    )))
                    && (upper_content
                        .contains(&format!("ALTER TABLE {tbl_up} FORCE ROW LEVEL SECURITY"))
                        || upper_content.contains(&format!(
                            "ALTER TABLE PUBLIC.{tbl_up} FORCE ROW LEVEL SECURITY"
                        ))));
            if !has_install {
                hits.push(LintHit {
                    line: u32::try_from(tbl_line).unwrap_or(1),
                    relative_file: rel.to_owned(),
                    rule_code: "L15".to_owned(),
                    message: format!(
                        "tenant table `{tbl_name}` lacks paired ENABLE + FORCE ROW LEVEL SECURITY"
                    ),
                });
            }
        }
    }

    Ok(())
}

/// Validates `0001..0004` DDL migrations for `T01..T14` dialect parity (`ddl-parity`).
pub fn run_ddl_parity_check(repo_root: &Path) -> Result<usize, CiError> {
    let mig_dir = repo_root.join("plan/examples/migrations");
    if !mig_dir.is_dir() {
        return Err(CiError::Gate(format!(
            "missing reference migrations dir `{}`",
            mig_dir.display()
        )));
    }
    let mut checked = 0usize;
    let mut sql_files = BTreeSet::new();
    for entry in WalkDir::new(&mig_dir).max_depth(1) {
        let entry = entry.map_err(|e| CiError::Gate(e.to_string()))?;
        let p = entry.path();
        if entry.file_type().is_file() && p.extension().and_then(|e| e.to_str()) == Some("sql") {
            sql_files.insert(p.to_path_buf());
        }
    }
    if sql_files.is_empty() {
        return Err(CiError::Gate(
            "no SQL migration files found for ddl-parity".to_owned(),
        ));
    }

    let patterns = CompiledPatterns::new()?;
    let mut all_hits = Vec::new();
    for path in &sql_files {
        let rel = relative_slash_path(repo_root, path)?;
        scan_sql_file(&rel, path, &patterns, &mut all_hits)?;
        scan_file_for_pooler_tx(repo_root, path, &mut all_hits)?;
        let content = read_utf8_file(path)?;
        let low = content.to_ascii_lowercase();
        for banned_type in [" double precision", " float8", " float4"] {
            if low.contains(banned_type) {
                return Err(CiError::Gate(format!(
                    "DDL parity violation in `{rel}`: floating SQL type `{}` is forbidden",
                    banned_type.trim()
                )));
            }
        }
        if rel.contains("0004_")
            && (!content.contains("STRICT") || !content.contains("fin_entry_seal"))
        {
            return Err(CiError::Gate(format!(
                "SQLite migration `{rel}` missing STRICT or fin_entry_seal invariant"
            )));
        }
        checked += 1;
    }
    if !all_hits.is_empty() {
        return Err(CiError::Gate(format!(
            "DDL parity lint violations: {:?}",
            all_hits
        )));
    }
    Ok(checked)
}
