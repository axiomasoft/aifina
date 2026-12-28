use super::*;

pub(super) fn scan_dart_file(
    rel: &str,
    path: &Path,
    patterns: &CompiledPatterns,
    hits: &mut Vec<LintHit>,
) -> Result<(), CiError> {
    let content = read_utf8_file(path)?;
    for (idx, raw_line) in content.lines().enumerate() {
        let line_num = u32::try_from(idx + 1).unwrap_or(1);
        let trimmed = raw_line.trim();
        if trimmed.starts_with("//") {
            continue;
        }
        if patterns.dart_money_float.is_match(raw_line) {
            hits.push(LintHit {
                line: line_num,
                relative_file: rel.to_owned(),
                rule_code: "L01".to_owned(),
                message: "Dart `double`/`num` forbidden for monetary fields".to_owned(),
            });
        }
        if trimmed.contains("package:sqlite3")
            || trimmed.contains("package:drift")
            || trimmed.contains("package:postgres")
            || trimmed.contains("package:serverpod")
            || trimmed.contains("package:local_auth")
        {
            hits.push(LintHit {
                line: line_num,
                relative_file: rel.to_owned(),
                rule_code: "L07".to_owned(),
                message: "direct database/serverpod/local_auth import forbidden in Thin Flutter UI"
                    .to_owned(),
            });
        }
        if trimmed.contains("package:trina_grid") || trimmed.contains("trina_grid_lean") {
            hits.push(LintHit {
                line: line_num,
                relative_file: rel.to_owned(),
                rule_code: "L11".to_owned(),
                message: "trina_grid forbidden; use two_dimensional_scrollables behind AxDataGrid"
                    .to_owned(),
            });
        }
        if trimmed.contains("dart:js")
            || trimmed.contains("dart:html")
            || trimmed.contains("package:js")
            || trimmed.contains("package:web/")
            || trimmed.contains("windowManager.destroy(")
        {
            hits.push(LintHit {
                line: line_num,
                relative_file: rel.to_owned(),
                rule_code: "L12".to_owned(),
                message: "Flutter Web / JS interop / windowManager.destroy() forbidden in Thin Native Flutter UI".to_owned(),
            });
        }
    }
    Ok(())
}

pub(super) fn scan_ts_file(
    rel: &str,
    path: &Path,
    patterns: &CompiledPatterns,
    hits: &mut Vec<LintHit>,
) -> Result<(), CiError> {
    let content = read_utf8_file(path)?;
    for (idx, raw_line) in content.lines().enumerate() {
        let line_num = u32::try_from(idx + 1).unwrap_or(1);
        let trimmed = raw_line.trim();
        if trimmed.starts_with("//") {
            continue;
        }
        if patterns.ts_money_number.is_match(raw_line) {
            hits.push(LintHit {
                line: line_num,
                relative_file: rel.to_owned(),
                rule_code: "L01".to_owned(),
                message: "TS `number` forbidden for monetary fields; use decimal string".to_owned(),
            });
        }
        if patterns.ts_any.is_match(raw_line) {
            hits.push(LintHit {
                line: line_num,
                relative_file: rel.to_owned(),
                rule_code: "L10".to_owned(),
                message: "TS `any` forbidden in Thin React 19 UI".to_owned(),
            });
        }
        if raw_line.contains("ag-grid-community")
            || raw_line.contains("ag-grid-enterprise")
            || raw_line.contains("AgGridReact")
        {
            hits.push(LintHit {
                line: line_num,
                relative_file: rel.to_owned(),
                rule_code: "L11".to_owned(),
                message: "AG Grid forbidden; use @tanstack/react-table + @tanstack/react-virtual"
                    .to_owned(),
            });
        }
        if raw_line.contains("better-sqlite3") || raw_line.contains("from 'pg'") {
            hits.push(LintHit {
                line: line_num,
                relative_file: rel.to_owned(),
                rule_code: "L07".to_owned(),
                message: "direct DB client forbidden in Thin React 19 UI".to_owned(),
            });
        }
    }
    Ok(())
}

pub(super) fn scan_pubspec_yaml(
    rel: &str,
    path: &Path,
    hits: &mut Vec<LintHit>,
) -> Result<(), CiError> {
    let content = read_utf8_file(path)?;
    for (idx, raw_line) in content.lines().enumerate() {
        let trimmed = raw_line.trim();
        if trimmed.starts_with('#') {
            continue;
        }
        let key = trimmed.split(':').next().unwrap_or("").trim();
        if matches!(
            key,
            "sqlite3" | "drift" | "postgres" | "serverpod" | "build_runner"
        ) {
            hits.push(LintHit {
                line: u32::try_from(idx + 1).unwrap_or(1),
                relative_file: rel.to_owned(),
                rule_code: "L07".to_owned(),
                message: format!("banned dependency `{key}` in Thin Flutter UI pubspec.yaml"),
            });
        }
        if matches!(key, "trina_grid" | "trina_grid_lean") {
            hits.push(LintHit {
                line: u32::try_from(idx + 1).unwrap_or(1),
                relative_file: rel.to_owned(),
                rule_code: "L11".to_owned(),
                message: format!("banned grid dependency `{key}` in pubspec.yaml"),
            });
        }
    }
    Ok(())
}

pub(super) fn scan_package_json(
    rel: &str,
    path: &Path,
    hits: &mut Vec<LintHit>,
) -> Result<(), CiError> {
    let content = read_utf8_file(path)?;
    for (idx, raw_line) in content.lines().enumerate() {
        if raw_line.contains("ag-grid-community") || raw_line.contains("ag-grid-enterprise") {
            hits.push(LintHit {
                line: u32::try_from(idx + 1).unwrap_or(1),
                relative_file: rel.to_owned(),
                rule_code: "L11".to_owned(),
                message: "banned AG Grid dependency in apps/aifina-web/package.json".to_owned(),
            });
        }
    }
    Ok(())
}

pub(super) fn scan_canary_cargo_toml(
    rel: &str,
    path: &Path,
    hits: &mut Vec<LintHit>,
) -> Result<(), CiError> {
    let content = read_utf8_file(path)?;
    let parsed: toml::Value = toml::from_str(&content).map_err(|e| CiError::TomlParse {
        path: rel.to_owned(),
        detail: e.to_string(),
    })?;
    if let Some(deps) = parsed.get("dependencies").and_then(toml::Value::as_table) {
        for dep in deps.keys() {
            if matches!(
                dep.as_str(),
                "chrono" | "duckdb" | "serde_jcs" | "gost3410" | "sea-orm"
            ) {
                hits.push(LintHit {
                    line: 1,
                    relative_file: rel.to_owned(),
                    rule_code: "L09".to_owned(),
                    message: format!("banned dependency `{dep}` in Cargo.toml"),
                });
            }
        }
    }
    Ok(())
}
